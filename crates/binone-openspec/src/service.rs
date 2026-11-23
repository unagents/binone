//! Owns the child and the rmcp client. Every failure comes back as an
//! `OpenspecError`; nothing here panics. The state lock is only held for short,
//! non-blocking steps (never across a start, a stop or a tool call), so
//! `status()`, `shutdown()` and other calls are never stuck behind a slow start.

use std::time::{Duration, Instant};

use rmcp::model::{CallToolRequestParams, ClientConfig, InitializeRequestParams, ProtocolVersion};
use rmcp::service::{Peer, RoleClient, RunningService, ServiceExt};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use serde_json::{json, Value};
use std::sync::Mutex;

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
    Starting,
    Running {
        pid: u32,
    },
    Failed(OpenspecError),
    /// `shutdown()` was called.
    Stopped,
}

type Client = RunningService<RoleClient, InitializeRequestParams>;

struct Running {
    gen: u64,
    child: ChildProcess,
    client: Client,
}

#[allow(clippy::large_enum_variant)] // one value per service; boxing buys nothing
enum State {
    NotStarted,
    /// A start is running outside the lock; other callers get `Starting` at once.
    Starting,
    Running(Running),
    Failed {
        error: OpenspecError,
        at: Instant,
    },
    Stopped,
}

pub struct OpenspecService {
    cfg: OpenspecConfig,
    /// Never held across an await (a std mutex, so a guard can restore it in `Drop`).
    state: Mutex<State>,
    next_gen: std::sync::atomic::AtomicU64,
}

fn starting() -> OpenspecError {
    OpenspecError::unavailable(UnavailableReason::Starting, "openspec-mcp is starting")
}

fn shut_down() -> OpenspecError {
    OpenspecError::unavailable(UnavailableReason::ShutDown, "openspec-mcp was shut down")
}

impl OpenspecService {
    pub fn new(cfg: OpenspecConfig) -> Self {
        Self {
            cfg,
            state: Mutex::new(State::NotStarted),
            next_gen: 1.into(),
        }
    }

    /// Start the child and connect. A failure is recorded (see `status`) and returned;
    /// the next tool call retries once `restart_backoff` has passed.
    /// If another caller is already starting it, this returns `Starting` at once.
    pub async fn start(&self) -> Result<(), OpenspecError> {
        {
            let mut st = self.state.lock().unwrap();
            reap(&mut st);
            match &*st {
                State::Running(_) => return Ok(()),
                State::Starting => return Err(starting()),
                State::Stopped => return Err(shut_down()),
                _ => *st = State::Starting,
            }
        }
        self.do_start().await.map(|_| ())
    }

    pub async fn status(&self) -> ServiceStatus {
        let mut st = self.state.lock().unwrap();
        reap(&mut st);
        match &*st {
            State::NotStarted => ServiceStatus::NotStarted,
            State::Starting => ServiceStatus::Starting,
            State::Running(r) => ServiceStatus::Running { pid: r.child.pid() },
            State::Failed { error, .. } => ServiceStatus::Failed(error.clone()),
            State::Stopped => ServiceStatus::Stopped,
        }
    }

    /// Stop the child and everything it started. Idempotent. A start in progress is
    /// cancelled: what it brings up is stopped as soon as it is ready.
    pub async fn shutdown(&self) {
        let old = std::mem::replace(&mut *self.state.lock().unwrap(), State::Stopped);
        if let State::Running(mut r) = old {
            let _ = r.client.close().await;
            r.child.stop().await;
        }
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
        let (peer, gen) = self.acquire().await?;
        let arguments = json!({ "store": self.cfg.store, "args": args });
        let Value::Object(arguments) = arguments else {
            unreachable!()
        };
        let request = peer.call_tool(CallToolRequestParams::new(tool).with_arguments(arguments));

        // The transport can keep a call waiting after the child is gone (it retries the
        // connection), so also watch the child itself.
        let outcome = tokio::select! {
            r = tokio::time::timeout(self.cfg.call_timeout, request) => r,
            gone = self.watch_gone(gen) => return Err(gone),
        };
        match outcome {
            Err(_) => {
                let detail = format!(
                    "`{tool}` did not answer within {:?}; child killed",
                    self.cfg.call_timeout
                );
                Err(self.fail(gen, UnavailableReason::Timeout, detail).await)
            }
            Ok(Err(e)) => Err(self.after_call_error(gen, e.to_string()).await),
            Ok(Ok(res)) => {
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
        }
    }

    /// A usable client, starting the child if the state allows it.
    async fn acquire(&self) -> Result<(Peer<RoleClient>, u64), OpenspecError> {
        {
            let mut st = self.state.lock().unwrap();
            reap(&mut st);
            match &*st {
                State::Running(r) => return Ok((r.client.peer().clone(), r.gen)),
                State::Starting => return Err(starting()),
                State::Stopped => return Err(shut_down()),
                State::Failed { error, at } if at.elapsed() < self.cfg.restart_backoff => {
                    return Err(error.clone())
                }
                State::NotStarted | State::Failed { .. } => *st = State::Starting,
            }
        }
        self.do_start().await
    }

    /// Runs with the state already set to `Starting`; the lock is not held while starting.
    async fn do_start(&self) -> Result<(Peer<RoleClient>, u64), OpenspecError> {
        // If this future is dropped while connecting (the caller was cancelled), the guard puts
        // the state back so the next call can start; what was spawned is torn down by the
        // sidecar when its pipe is dropped with the future.
        let mut guard = StartGuard {
            svc: self,
            armed: true,
        };
        let started = self.connect().await;
        guard.armed = false;
        #[allow(clippy::large_enum_variant)] // short-lived local value
        enum Outcome {
            Done(Result<(Peer<RoleClient>, u64), OpenspecError>),
            Cancelled(Option<Running>),
        }
        let outcome = {
            let mut st = self.state.lock().unwrap();
            if !matches!(&*st, State::Starting) {
                // shutdown() ran meanwhile: do not keep what was just brought up.
                Outcome::Cancelled(started.ok())
            } else {
                match started {
                    Ok(run) => {
                        let out = (run.client.peer().clone(), run.gen);
                        *st = State::Running(run);
                        Outcome::Done(Ok(out))
                    }
                    Err(error) => {
                        tracing::warn!("openspec-mcp start failed: {error}");
                        *st = State::Failed {
                            error: error.clone(),
                            at: Instant::now(),
                        };
                        Outcome::Done(Err(error))
                    }
                }
            }
        };
        match outcome {
            Outcome::Done(r) => r,
            Outcome::Cancelled(run) => {
                if let Some(mut r) = run {
                    let _ = r.client.close().await;
                    r.child.stop().await;
                }
                Err(shut_down())
            }
        }
    }

    async fn connect(&self) -> Result<Running, OpenspecError> {
        let mut child = ChildProcess::start(&self.cfg).await?;
        let transport = StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(child.url()),
        );
        let connected = tokio::time::timeout(
            self.cfg.ready_timeout,
            ClientConfig::default()
                .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
                .serve(transport),
        )
        .await;
        let gen = self
            .next_gen
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match connected {
            Ok(Ok(client)) => Ok(Running { gen, child, client }),
            Ok(Err(e)) => {
                child.stop().await;
                Err(OpenspecError::unavailable(
                    UnavailableReason::ConnectFailed,
                    e.to_string(),
                ))
            }
            Err(_) => {
                child.stop().await;
                Err(OpenspecError::unavailable(
                    UnavailableReason::ConnectFailed,
                    "MCP initialize timed out",
                ))
            }
        }
    }

    /// Mark generation `gen` failed and stop it (outside the lock). A newer generation is left alone.
    async fn fail(&self, gen: u64, reason: UnavailableReason, detail: String) -> OpenspecError {
        let error = OpenspecError::unavailable(reason, detail);
        let dead = {
            let mut st = self.state.lock().unwrap();
            match &*st {
                State::Running(r) if r.gen == gen => std::mem::replace(
                    &mut *st,
                    State::Failed {
                        error: error.clone(),
                        at: Instant::now(),
                    },
                ),
                _ => return error,
            }
        };
        if let State::Running(mut r) = dead {
            let _ = r.client.close().await;
            r.child.stop().await;
        }
        error
    }

    /// Resolves with the recorded error once generation `gen` is no longer running.
    async fn watch_gone(&self, gen: u64) -> OpenspecError {
        loop {
            {
                let mut st = self.state.lock().unwrap();
                reap(&mut st);
                match &*st {
                    State::Running(r) if r.gen == gen => {}
                    State::Failed { error, .. } => return error.clone(),
                    State::Stopped => return shut_down(),
                    _ => {
                        return OpenspecError::unavailable(
                            UnavailableReason::CallFailed,
                            "child was replaced during the call",
                        )
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// The call failed below the tool level. If the child is on its way out, report that
    /// (`Crashed`, or `ShutDown`); otherwise the call itself failed.
    async fn after_call_error(&self, gen: u64, detail: String) -> OpenspecError {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            {
                let mut st = self.state.lock().unwrap();
                reap(&mut st);
                match &*st {
                    State::Running(r) if r.gen == gen => {}
                    State::Failed { error, .. } => return error.clone(),
                    State::Stopped => return shut_down(),
                    _ => break,
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        OpenspecError::unavailable(UnavailableReason::CallFailed, detail)
    }
}

/// Restores `NotStarted` when a start is cancelled before it reached a result.
struct StartGuard<'a> {
    svc: &'a OpenspecService,
    armed: bool,
}

impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut st = self.svc.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(&*st, State::Starting) {
                tracing::warn!("openspec-mcp start was cancelled");
                *st = State::NotStarted;
            }
        }
    }
}

/// If the child exited behind our back, record it. Never blocks. (The sidecar already
/// killed whatever the program left in its group when the program exited.)
fn reap(st: &mut State) {
    let State::Running(r) = st else { return };
    if let Some(status) = r.child.exited() {
        let error = OpenspecError::unavailable(
            UnavailableReason::Crashed,
            format!("child exited: {status}"),
        );
        tracing::warn!("openspec-mcp: {error}");
        *st = State::Failed {
            error,
            at: Instant::now(),
        };
    }
}
