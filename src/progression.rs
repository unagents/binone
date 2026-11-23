//! Progression rules: one judgment shared by GraphQL, MCP and the scheduler.
//! Pure functions over a snapshot (request + waits + intakes); no I/O.

use crate::model::*;

/// Operations a request may allow at a given moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    SaveDraft,
    SubmitRequest,
    DecideApproval,
    AnswerQuestion,
}

/// What the scheduler should do with a request in this cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// draft / done / archive / custom lanes: the scheduler does nothing.
    Inactive,
    /// Hand work to bantou. `wait_id` is the wait this dispatch satisfies.
    Dispatch {
        step: String,
        run_no: u32,
        wait_id: Option<i64>,
    },
    /// A previous send has an unknown outcome: never resend automatically.
    HoldUnknownIntake {
        step: String,
        run_no: u32,
    },
    /// Work has been handed over (or is being); do not hand it over again.
    InFlight,
    WaitingApproval {
        wait_id: i64,
    },
    WaitingAnswer {
        wait_id: i64,
    },
    WaitingUntil {
        wait_id: i64,
        due_ms: i64,
    },
    /// Nothing to do.
    Idle,
}

pub fn allowed_operations(req: &Request, waits: &[Wait]) -> Vec<Operation> {
    let mut ops = Vec::new();
    if req.lane.is(Lane::DRAFT) {
        ops.push(Operation::SaveDraft);
        ops.push(Operation::SubmitRequest);
    }
    let open = |w: &&Wait| w.state == WaitState::Open;
    if waits
        .iter()
        .filter(open)
        .any(|w| matches!(w.kind, WaitKind::Approval { .. }))
    {
        ops.push(Operation::DecideApproval);
    }
    if waits
        .iter()
        .filter(open)
        .any(|w| matches!(w.kind, WaitKind::Answer { .. }))
    {
        ops.push(Operation::AnswerQuestion);
    }
    ops
}

fn has_intake(intakes: &[Intake], step: &str, run_no: u32) -> bool {
    intakes.iter().any(|i| i.step == step && i.run_no == run_no)
}

pub fn evaluate(req: &Request, waits: &[Wait], intakes: &[Intake], now_ms: i64) -> Verdict {
    let active = req.lane.is(Lane::TODO) || req.lane.is(Lane::PREPARE) || req.lane.is(Lane::DOING);
    if !active {
        return Verdict::Inactive;
    }
    if let Some(i) = intakes.iter().find(|i| i.state == IntakeState::Unknown) {
        return Verdict::HoldUnknownIntake {
            step: i.step.clone(),
            run_no: i.run_no,
        };
    }
    for w in waits {
        let next_run = w.run_no + 1;
        match (&w.kind, w.state) {
            (WaitKind::Approval { .. }, WaitState::Open) => {
                return Verdict::WaitingApproval { wait_id: w.id }
            }
            (WaitKind::Answer { .. }, WaitState::Open) => {
                return Verdict::WaitingAnswer { wait_id: w.id }
            }
            (WaitKind::Time { due_ms }, WaitState::Open) => {
                if *due_ms > now_ms {
                    return Verdict::WaitingUntil {
                        wait_id: w.id,
                        due_ms: *due_ms,
                    };
                }
                return if has_intake(intakes, &w.step, next_run) {
                    Verdict::InFlight
                } else {
                    Verdict::Dispatch {
                        step: w.step.clone(),
                        run_no: next_run,
                        wait_id: Some(w.id),
                    }
                };
            }
            (_, WaitState::RevisionRequested) => {
                return if has_intake(intakes, &w.step, next_run) {
                    Verdict::InFlight
                } else {
                    Verdict::Dispatch {
                        step: w.step.clone(),
                        run_no: next_run,
                        wait_id: Some(w.id),
                    }
                };
            }
            _ => {}
        }
    }
    if intakes.is_empty() {
        if req.lane.is(Lane::TODO) {
            return Verdict::Dispatch {
                step: FIRST_STEP.into(),
                run_no: 1,
                wait_id: None,
            };
        }
        return Verdict::Idle;
    }
    Verdict::InFlight
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(lane: &str) -> Request {
        Request {
            id: RequestId::new("r1"),
            title: "t".into(),
            project: "p".into(),
            kind: "k".into(),
            tags: vec![],
            protocol: Some("spec-driven".into()),
            change_ref: None,
            lane: Lane::new(lane),
            body: String::new(),
            version: Version(1),
            created_ms: 0,
            updated_ms: 0,
            body_missing: false,
        }
    }

    fn intake(state: IntakeState, run: u32) -> Intake {
        Intake {
            request_id: RequestId::new("r1"),
            step: FIRST_STEP.into(),
            run_no: run,
            state,
            detail: None,
            updated_ms: 0,
        }
    }

    fn wait(kind: WaitKind, state: WaitState) -> Wait {
        Wait {
            id: 7,
            request_id: RequestId::new("r1"),
            step: "proposal".into(),
            run_no: 1,
            kind,
            state,
            note: None,
            created_ms: 0,
        }
    }

    #[test]
    fn draft_and_terminal_lanes_are_never_acted_on() {
        for l in ["draft", "done", "archive", "custom"] {
            assert_eq!(evaluate(&req(l), &[], &[], 0), Verdict::Inactive);
        }
    }

    #[test]
    fn todo_without_intake_dispatches_first_step_once() {
        assert_eq!(
            evaluate(&req("todo"), &[], &[], 0),
            Verdict::Dispatch {
                step: FIRST_STEP.into(),
                run_no: 1,
                wait_id: None
            }
        );
        assert_eq!(
            evaluate(&req("todo"), &[], &[intake(IntakeState::Accepted, 1)], 0),
            Verdict::InFlight
        );
    }

    #[test]
    fn unknown_intake_holds_and_never_redispatches() {
        assert!(matches!(
            evaluate(&req("todo"), &[], &[intake(IntakeState::Unknown, 1)], 0),
            Verdict::HoldUnknownIntake { .. }
        ));
    }

    #[test]
    fn waits_block_or_release() {
        let appr = wait(
            WaitKind::Approval {
                proposal_ref: "p".into(),
                proposal_version: 2,
            },
            WaitState::Open,
        );
        assert_eq!(
            evaluate(&req("prepare"), &[appr], &[], 0),
            Verdict::WaitingApproval { wait_id: 7 }
        );
        let t = wait(WaitKind::Time { due_ms: 100 }, WaitState::Open);
        assert_eq!(
            evaluate(&req("doing"), std::slice::from_ref(&t), &[], 50),
            Verdict::WaitingUntil {
                wait_id: 7,
                due_ms: 100
            }
        );
        assert_eq!(
            evaluate(&req("doing"), &[t], &[], 100),
            Verdict::Dispatch {
                step: "proposal".into(),
                run_no: 2,
                wait_id: Some(7)
            }
        );
        let rev = wait(
            WaitKind::Approval {
                proposal_ref: "p".into(),
                proposal_version: 2,
            },
            WaitState::RevisionRequested,
        );
        assert!(matches!(
            evaluate(&req("prepare"), &[rev], &[], 0),
            Verdict::Dispatch { run_no: 2, .. }
        ));
    }

    #[test]
    fn allowed_operations_follow_state() {
        assert_eq!(
            allowed_operations(&req("draft"), &[]),
            vec![Operation::SaveDraft, Operation::SubmitRequest]
        );
        let appr = wait(
            WaitKind::Approval {
                proposal_ref: "p".into(),
                proposal_version: 2,
            },
            WaitState::Open,
        );
        assert_eq!(
            allowed_operations(&req("prepare"), &[appr]),
            vec![Operation::DecideApproval]
        );
        assert!(allowed_operations(&req("todo"), &[]).is_empty());
    }
}
