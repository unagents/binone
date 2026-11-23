//! Owns the child and the rmcp client. Every failure comes back as an
//! `OpenspecError`; nothing here panics or blocks the rest of binone.

use std::time::Instant;

use rmcp::model::{CallToolRequestParams, ClientConfig, InitializeRequestParams, ProtocolVersion};
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::transport::streamable_http_client::{StreamableHttpClientTransport, StreamableHttpClientTransportConfig};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::child::ChildProcess;
use crate::config::OpenspecConfig;
use crate::error::{OpenspecError, UnavailableReason};
use crate::unsupported::Operation;

/// Text of a successful tool call (the openspec CLI output).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceStatus {
    NotStarted,
    Running { pid: u32 },
    Failed(OpenspecError),
    Stopped,
}

type Client = RunningService<RoleClient, InitializeRequestParams>;

struct Running {
    child: ChildProcess,
    client: Client,
}

enum State {
    NotStarted,
    Running(Running),
    Failed { error: OpenspecError, at: Instant },
    Stopped,
}

pub struct OpenspecService {
    cfg: OpenspecConfig,
    state: Mutex<State>,
}

impl OpenspecService {
    pub fn new(cfg: OpenspecConfig) -> Self {
        Self { cfg, state: Mutex::new(State::NotStarted) }
    }

    /// Start the child and connect. A failure is recorded (see `status`) and returned;
    /// the next tool call retries once `restart_backoff` has passed.
    pub async fn start(&self) -> Result<(), OpenspecError> {
        let mut st = self.state.lock().await;
        self.start_locked(&mut st).await
    }

    pub async fn status(&self) -> ServiceStatus {
        let mut st = self.state.lock().await;
        self.reap_if_dead(&mut st).await;
        match &*st {
            State::NotStarted => ServiceStatus::NotStarted,
            State::Running(r) => ServiceStatus::Running { pid: r.child.pid() },
            State::Failed { error, .. } => ServiceStatus::Failed(error.clone()),
            State::Stopped => ServiceStatus::Stopped,
        }
    }

    /// Stop the child (and its process group). Idempotent. Dropping the service also kills it.
    pub async fn shutdown(&self) {
        let mut st = self.state.lock().await;
        if let State::Running(mut r) = std::mem::replace(&mut *st, State::Stopped) {
            let _ = r.client.close().await;
            r.child.stop().await;
        }
        *st = State::Stopped;
    }

    /// `openspec list <args>` through the child.
    pub async fn list(&self, args: &[&str]) -> Result<ToolOutput, OpenspecError> {
        self.call("list", args).await
    }

    /// `openspec new change <args>`: the change name, then options.
    pub async fn new_change(&self, args: &[&str]) -> Result<ToolOutput, OpenspecError> {
        self.call("new", args).await
    }

    /// `openspec status <args>`.
    pub async fn status_of(&self, args: &[&str]) -> Result<ToolOutput, OpenspecError> {
        self.call("status", args).await
    }

    /// Operations openspec-mcp cannot do always fail with `Unsupported`.
    pub fn unsupported(&self, op: Operation) -> Result<ToolOutput, OpenspecError> {
        Err(op.error())
    }

    async fn call(&self, tool: &'static str, args: &[&str]) -> Result<ToolOutput, OpenspecError> {
        let peer = {
            let mut st = self.state.lock().await;
            self.reap_if_dead(&mut st).await;
            match &*st {
                State::Running(_) => {}
                State::Stopped => {
                    return Err(OpenspecError::unavailable(UnavailableReason::Crashed, "service was shut down"))
                }
                State::NotStarted => self.start_locked(&mut st).await?,
                State::Failed { error, at } => {
                    if at.elapsed() < self.cfg.restart_backoff {
                        return Err(error.clone());
                    }
                    self.start_locked(&mut st).await?;
                }
            }
            match &*st {
                State::Running(r) => r.client.peer().clone(),
                _ => unreachable!("start_locked leaves Running or returns Err"),
            }
        };

        let arguments = json!({ "store": self.cfg.store, "args": args });
        let Value::Object(arguments) = arguments else { unreachable!() };
        let result = peer.call_tool(CallToolRequestParams::new(tool).with_arguments(arguments)).await;

        match result {
            Ok(res) => {
                let text = res
                    .content
                    .iter()
                    .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n");
                if res.is_error == Some(true) {
                    Err(OpenspecError::ToolFailed(text))
                } else {
                    Ok(ToolOutput { text })
                }
            }
            Err(e) => {
                // Transport / protocol failure: find out whether the child is gone.
                let mut st = self.state.lock().await;
                self.reap_if_dead(&mut st).await;
                match &*st {
                    State::Failed { error, .. } => Err(error.clone()),
                    _ => Err(OpenspecError::unavailable(UnavailableReason::CallFailed, e.to_string())),
                }
            }
        }
    }

    async fn start_locked(&self, st: &mut State) -> Result<(), OpenspecError> {
        match self.connect().await {
            Ok(running) => {
                *st = State::Running(running);
                Ok(())
            }
            Err(error) => {
                tracing::warn!("openspec-mcp start failed: {error}");
                *st = State::Failed { error: error.clone(), at: Instant::now() };
                Err(error)
            }
        }
    }

    async fn connect(&self) -> Result<Running, OpenspecError> {
        let mut child = ChildProcess::start(&self.cfg).await?;
        let transport = StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(child.url()));
        let connected = tokio::time::timeout(
            self.cfg.ready_timeout,
            ClientConfig::default().with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE).serve(transport),
        )
        .await;
        match connected {
            Ok(Ok(client)) => Ok(Running { child, client }),
            Ok(Err(e)) => {
                child.stop().await;
                Err(OpenspecError::unavailable(UnavailableReason::ConnectFailed, e.to_string()))
            }
            Err(_) => {
                child.stop().await;
                Err(OpenspecError::unavailable(UnavailableReason::ConnectFailed, "MCP initialize timed out"))
            }
        }
    }

    /// If the child exited behind our back, record it and clean up.
    async fn reap_if_dead(&self, st: &mut State) {
        let State::Running(r) = st else { return };
        if let Some(status) = r.child.exited() {
            let error = OpenspecError::unavailable(UnavailableReason::Crashed, format!("child exited: {status}"));
            tracing::warn!("openspec-mcp: {error}");
            if let State::Running(mut dead) = std::mem::replace(st, State::Failed { error, at: Instant::now() }) {
                dead.child.stop().await; // kills leftovers in the group
            }
        }
    }
}
