//! Minimal server process for the core: loads the config, opens the store and
//! runs the scheduler and the HTTP entry points (key issuance, GraphQL) until
//! Ctrl-C. MCP is added later.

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
    let addr = service.config().listen_addr();
    let router = binone::api::router(service.clone());
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let handle = Scheduler::from_service(service.clone())?.spawn();
    tracing::info!(%addr, "binone-server listening");
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    handle.stop().await;
    Ok(())
}
