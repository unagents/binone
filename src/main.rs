//! Minimal server process for the core: loads the config, opens the store and
//! runs the scheduler until Ctrl-C. The HTTP entry points (key issuance,
//! GraphQL, MCP) are added by the api layer.

use binone::boundary::Boundaries;
use binone::config::Config;
use binone::scheduler::Scheduler;
use binone::service::Service;
use binone::store::Store;
use std::path::PathBuf;
use std::sync::Arc;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("BINONE_CONFIG").map(PathBuf::from));
    let config = match path {
        Some(p) => Config::load(&p)?,
        None => Config::default(),
    };
    let store = Arc::new(Store::open(&config.storage.db_path)?);
    let service = Arc::new(Service::new(
        store,
        Arc::new(config),
        Boundaries::unconnected(),
    )?);
    let handle = Scheduler::from_service(service.clone())?.spawn();
    tracing::info!(
        port = service.config().server.port,
        "binone core started (no HTTP entry yet)"
    );
    tokio::signal::ctrl_c().await?;
    handle.stop().await;
    Ok(())
}
