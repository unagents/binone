//! Periodic processing. Runs independently of connected clients (a tokio task
//! that can be stopped). Only requirements in `todo` are candidates (read by
//! `list`); nothing is handed to bantou.

use crate::model::*;
use crate::progression::{evaluate, Verdict};
use crate::service::Service;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TickReport {
    pub examined: usize,
    pub dispatched: usize,
    /// bantou could not be used (request kept as is).
    pub unavailable: usize,
    /// Sent but the outcome is unknown (held; never resent).
    pub unknown: usize,
    pub held: usize,
    pub waiting: usize,
}

pub struct Scheduler {
    service: Arc<Service>,
    interval: Duration,
}

pub struct SchedulerHandle {
    stop_tx: watch::Sender<bool>,
    join: JoinHandle<()>,
}

impl SchedulerHandle {
    /// Ask the task to stop and wait for it.
    pub async fn stop(self) {
        let _ = self.stop_tx.send(true);
        let _ = self.join.await;
    }
}

impl Scheduler {
    pub fn new(service: Arc<Service>, interval: Duration) -> Self {
        Scheduler { service, interval }
    }

    /// Interval from the persisted settings.
    pub fn from_service(service: Arc<Service>) -> crate::error::Result<Self> {
        let secs = service.settings()?.scheduler_interval_secs;
        Ok(Self::new(service, Duration::from_secs(secs)))
    }

    pub fn spawn(self) -> SchedulerHandle {
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let join = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(self.interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        if let Err(e) = self.tick().await {
                            tracing::warn!(error = %e, "scheduler cycle failed");
                        }
                    }
                    _ = stop_rx.changed() => break,
                }
            }
        });
        SchedulerHandle { stop_tx, join }
    }

    /// One cycle. Public so tests and callers can run a cycle on demand.
    /// The candidates are the requirements listed with the lane `todo` (no
    /// `show`); nothing is handed to bantou. A cycle in which any store
    /// cannot be listed changes nothing and is logged.
    pub async fn tick(&self) -> crate::error::Result<TickReport> {
        let store = self.service.store();
        let mut report = TickReport::default();
        let now = now_ms();
        let lanes = match self.service.list_request_lanes().await {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(error = %e, "scheduler cycle skipped: requirements could not be listed");
                return Ok(report);
            }
        };
        for row in lanes.into_iter().filter(|r| r.lane.is(Lane::TODO)) {
            report.examined += 1;
            let req = Request {
                id: row.id,
                title: row.title,
                project: String::new(),
                kind: String::new(),
                tags: Vec::new(),
                protocol: None,
                change_ref: row.change,
                lane: row.lane,
                body: String::new(),
                version: row.version,
                created_ms: row.updated_ms,
                updated_ms: row.updated_ms,
                body_missing: true,
            };
            let waits = store.waits(&req.id)?;
            let intakes = store.intakes(&req.id)?;
            match evaluate(&req, &waits, &intakes, now) {
                Verdict::Inactive | Verdict::Idle | Verdict::InFlight => {}
                Verdict::HoldUnknownIntake { .. } => report.held += 1,
                Verdict::WaitingApproval { .. }
                | Verdict::WaitingAnswer { .. }
                | Verdict::WaitingUntil { .. } => report.waiting += 1,
                Verdict::Dispatch { .. } => {
                    // The body of a requirement cannot be read and nothing is
                    // handed to bantou: say so, once.
                    store.note_external(
                        &req.id,
                        "openspec",
                        "body_unreadable",
                        "the body of this request lives in openspec-mcp and cannot be read; nothing was handed to bantou",
                        now,
                    )?;
                    report.unavailable += 1;
                }
            }
        }
        Ok(report)
    }
}
