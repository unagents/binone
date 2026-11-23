//! Periodic processing. Runs independently of connected clients (a tokio task
//! that can be stopped). Drafts are never touched. For `todo` requests it
//! tries to hand work to bantou; while bantou is not connected the request
//! stays in `todo` and the fact is recorded once (not once per cycle).

use crate::boundary::DispatchRequest;
use crate::error::{CoreError, ErrorKind};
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
    pub async fn tick(&self) -> crate::error::Result<TickReport> {
        let store = self.service.store();
        let bantou = &self.service.boundaries().bantou;
        let mut report = TickReport::default();
        let now = now_ms();
        let mut candidates = Vec::new();
        for lane in [Lane::TODO, Lane::PREPARE, Lane::DOING] {
            candidates.extend(store.requests_in_lane(lane)?);
        }
        for req in candidates {
            report.examined += 1;
            let waits = store.waits(&req.id)?;
            let intakes = store.intakes(&req.id)?;
            match evaluate(&req, &waits, &intakes, now) {
                Verdict::Inactive | Verdict::Idle | Verdict::InFlight => {}
                Verdict::HoldUnknownIntake { .. } => report.held += 1,
                Verdict::WaitingApproval { .. }
                | Verdict::WaitingAnswer { .. }
                | Verdict::WaitingUntil { .. } => report.waiting += 1,
                Verdict::Dispatch {
                    step,
                    run_no,
                    wait_id,
                } => {
                    // The body of a request kept as a requirement cannot be read
                    // (openspec-mcp has no tool for it): do not send an empty one.
                    if store.content_store(&req.id)?.is_some() {
                        store.note_external(
                            &req.id,
                            "openspec",
                            "body_unreadable",
                            "the body of this request lives in openspec-mcp and cannot be read; nothing was handed to bantou",
                            now,
                        )?;
                        report.unavailable += 1;
                        continue;
                    }
                    // Record the run before sending; only one holder per run.
                    if !store.claim_intake(&req.id, &step, run_no, now)? {
                        continue;
                    }
                    let dr = DispatchRequest {
                        request_id: req.id.clone(),
                        project: req.project.clone(),
                        step: step.clone(),
                        run_no,
                        title: req.title.clone(),
                        body: req.body.clone(),
                        protocol: req.protocol.clone(),
                    };
                    match bantou.dispatch(&dr).await {
                        Ok(receipt) => {
                            store.set_intake_state(
                                &req.id,
                                &step,
                                run_no,
                                IntakeState::Accepted,
                                receipt.remote_ref.as_deref(),
                                now,
                            )?;
                            if let Some(w) = wait_id {
                                store.set_wait_state(w, WaitState::Satisfied)?;
                            }
                            store.clear_external_note(&req.id, "bantou", "not_connected")?;
                            if req.lane.is(Lane::TODO) {
                                let next = Request {
                                    lane: Lane::new(Lane::PREPARE),
                                    version: Version(req.version.0 + 1),
                                    updated_ms: now.max(req.updated_ms),
                                    ..req.clone()
                                };
                                store.update_request_cas(&next, req.version, None)?;
                            }
                            report.dispatched += 1;
                        }
                        Err(CoreError::ExternalUnavailable { reason, detail, .. }) => {
                            // Not accepted: drop the claim, keep the request as is.
                            store.release_claim(&req.id, &step, run_no)?;
                            store.note_external(
                                &req.id,
                                "bantou",
                                reason.as_str(),
                                &detail,
                                now,
                            )?;
                            report.unavailable += 1;
                        }
                        Err(CoreError::ExternalOutcomeUnknown { detail, .. }) => {
                            store.set_intake_state(
                                &req.id,
                                &step,
                                run_no,
                                IntakeState::Unknown,
                                Some(&detail),
                                now,
                            )?;
                            store.note_external(
                                &req.id,
                                "bantou",
                                "outcome_unknown",
                                &detail,
                                now,
                            )?;
                            report.unknown += 1;
                        }
                        Err(e) => {
                            store.release_claim(&req.id, &step, run_no)?;
                            tracing::warn!(kind = ?e.kind(), "dispatch failed unexpectedly");
                            if e.kind() == ErrorKind::Internal {
                                return Err(e);
                            }
                        }
                    }
                }
            }
        }
        Ok(report)
    }
}
