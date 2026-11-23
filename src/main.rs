//! Server process: loads the config, opens the store, runs the scheduler and
//! the HTTP entry points (`/key`, `/graphql`, `/mcp`) until Ctrl-C / SIGTERM.

use binone::boundary::Boundaries;
use binone::config::Config;
use binone::scheduler::Scheduler;
use binone::service::Service;
use binone::store::Store;
use std::path::PathBuf;
use std::sync::Arc;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // rmcp logs "worker quit with fatal" at ERROR on every call that cannot
    // reach openspec-mcp. binone already reports that failure per call
    // (`external_unavailable`), so the transport's own line is dropped.
    use tracing_subscriber::{
        filter::{LevelFilter, Targets},
        layer::SubscriberExt,
        util::SubscriberInitExt,
        Layer,
    };
    let targets = Targets::new()
        .with_default(LevelFilter::INFO)
        .with_target("rmcp::transport::worker", LevelFilter::OFF);
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(targets),
        )
        .init();
    let path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("BINONE_CONFIG").map(PathBuf::from));
    let config = match path {
        Some(p) => Config::load(&p)?,
        None => Config::default(),
    };
    if config.keys.allowed_ranges.is_empty() {
        tracing::warn!(
            "[keys] allowed_ranges is empty: no source address can obtain a key (POST /key answers 403)"
        );
    }
    let store = Arc::new(Store::open(&config.storage.db_path)?);
    let mut boundaries = Boundaries::unconnected();
    let openspec_remote = binone::openspec::from_config(&config);
    if let Some(remote) = &openspec_remote {
        boundaries.openspec = remote.clone();
        boundaries.requirements = remote.clone();
    }
    let service = Arc::new(Service::new(store, Arc::new(config), boundaries)?);
    let addr = service.config().listen_addr();
    let router = binone::api::router(service.clone());
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let handle = Scheduler::from_service(service.clone())?.spawn();
    tracing::info!(%addr, "binone-server listening");
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    handle.stop().await;
    if let Some(remote) = openspec_remote {
        remote.shutdown().await;
    }
    Ok(())
}

/// Ctrl-C (SIGINT) or SIGTERM.
async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}
