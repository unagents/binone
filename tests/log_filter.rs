//! The server's log filter drops rmcp's `worker quit with fatal` line and keeps
//! the other lines of the same transport.

use binone::logging::DropTransportFatal;
use std::io::Write;
use std::sync::{Arc, Mutex};
use tracing_subscriber::{layer::SubscriberExt, Layer};

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn only_the_fatal_line_of_the_transport_is_dropped() {
    let buf = Buf::default();
    let sink = buf.clone();
    let sub = tracing_subscriber::registry().with(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(move || sink.clone())
            .with_filter(DropTransportFatal),
    );
    tracing::subscriber::with_default(sub, || {
        let ctx = "calling tool";
        tracing::error!(target: "rmcp::transport::worker", "worker quit with fatal: connect refused, when {ctx}");
        tracing::error!(target: "rmcp::transport::worker", "worker quit with join error: {:?}", "boom");
        tracing::error!(target: "other::place", "worker quit with fatal: elsewhere");
        tracing::info!("plain info");
        tracing::debug!("too fine");
    });
    let out = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(!out.contains("connect refused"), "{out}");
    assert!(out.contains("worker quit with join error"), "{out}");
    assert!(out.contains("elsewhere"), "{out}");
    assert!(out.contains("plain info"), "{out}");
    assert!(!out.contains("too fine"), "{out}");
}
