//! Test double for openspec-mcp: same launch contract (env HOST/PORT, MCP over
//! Streamable HTTP at /mcp, tools list/new/status with `{store, args}`),
//! in-memory changes. Failure modes are chosen by argument:
//!   --exit-immediately        exit 3 before listening
//!   --never-listen            stay alive, never open the port
//!   --listen-after-ms=N       wait N ms before opening the port (a slow start)
//! Tool behaviours chosen by the change name: `new die` exits the process (a crash mid-call),
//! `new spawn-grandchild` starts a `sleep` in the same group and returns its pid,
//! `status hang` never answers.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use rmcp::{schemars, tool, tool_handler, tool_router, ServerHandler};

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct CallArgs {
    store: String,
    args: Option<Vec<String>>,
}

#[derive(Clone)]
#[allow(dead_code)] // read by #[tool_handler]
struct Mock {
    changes: Arc<Mutex<Vec<String>>>,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl Mock {
    #[tool(description = "list changes")]
    fn list(&self, Parameters(a): Parameters<CallArgs>) -> String {
        let c = self.changes.lock().unwrap();
        format!("store={} changes={}", a.store, c.join(","))
    }

    #[allow(clippy::wrong_self_convention, clippy::new_ret_no_self)] // the MCP tool is named `new`
    #[tool(description = "new change")]
    fn new(&self, Parameters(a): Parameters<CallArgs>) -> Result<String, String> {
        let name = a
            .args
            .unwrap_or_default()
            .into_iter()
            .next()
            .ok_or("change name required")?;
        if name == "die" {
            std::process::exit(9);
        }
        if name == "spawn-grandchild" {
            let g = std::process::Command::new("sleep")
                .arg("600")
                .spawn()
                .map_err(|e| e.to_string())?;
            return Ok(format!("grandchild={}", g.id()));
        }
        let mut c = self.changes.lock().unwrap();
        if c.contains(&name) {
            return Err(format!("change '{name}' already exists"));
        }
        c.push(name.clone());
        Ok(format!("created {name}"))
    }

    #[tool(description = "status")]
    async fn status(&self, Parameters(a): Parameters<CallArgs>) -> String {
        let args = a.args.unwrap_or_default();
        if args.first().map(String::as_str) == Some("hang") {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        format!("status args={args:?}")
    }
}

#[tool_handler]
impl ServerHandler for Mock {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--exit-immediately") {
        std::process::exit(3);
    }
    if args.iter().any(|a| a == "--never-listen") {
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
    if let Some(ms) = args
        .iter()
        .find_map(|a| a.strip_prefix("--listen-after-ms="))
    {
        tokio::time::sleep(Duration::from_millis(ms.parse().expect("ms"))).await;
    }
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("PORT").expect("PORT");
    let changes = Arc::new(Mutex::new(Vec::new()));
    let service: StreamableHttpService<Mock, LocalSessionManager> = StreamableHttpService::new(
        move || {
            Ok(Mock {
                changes: changes.clone(),
                tool_router: Mock::tool_router(),
            })
        },
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    let router = axum::Router::new().nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind(format!("{host}:{port}"))
        .await
        .expect("bind");
    axum::serve(listener, router).await.expect("serve");
}
