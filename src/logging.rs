//! The log filter of the server binary.
//!
//! rmcp logs `worker quit with fatal: ..` at ERROR on every call that cannot
//! reach openspec-mcp. binone already reports that failure per call
//! (`external_unavailable`), so that one line is dropped. Other lines of the
//! same transport (for example `worker quit with join error`) are kept.

use tracing::{
    field::{Field, Visit},
    Event, Level, Metadata,
};
use tracing_subscriber::{
    layer::{Context, Filter},
    registry::LookupSpan,
};

/// The target of rmcp's worker transport.
const WORKER_TARGET: &str = "rmcp::transport::worker";
/// How the message of the dropped line begins.
const FATAL_PREFIX: &str = "worker quit with fatal";

/// Passes events at INFO and above, except the transport's `fatal` line.
#[derive(Clone, Copy, Debug, Default)]
pub struct DropTransportFatal;

struct StartsWithFatal(bool);

impl Visit for StartsWithFatal {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}").starts_with(FATAL_PREFIX);
        }
    }
}

impl<S> Filter<S> for DropTransportFatal
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    fn enabled(&self, meta: &Metadata<'_>, _: &Context<'_, S>) -> bool {
        *meta.level() <= Level::INFO
    }

    fn event_enabled(&self, event: &Event<'_>, _: &Context<'_, S>) -> bool {
        if event.metadata().target() != WORKER_TARGET {
            return true;
        }
        let mut v = StartsWithFatal(false);
        event.record(&mut v);
        !v.0
    }
}
