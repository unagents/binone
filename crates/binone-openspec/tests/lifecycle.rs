//! (h) the child starts and binone can call its tools, (i) a child that cannot
//! start or dies gives a distinguishable error while everything else keeps
//! running, (j) no child outlives binone. The child is the mock MCP server.

use std::path::PathBuf;
use std::time::Duration;

use binone_openspec::{
    Launch, Operation, OpenspecConfig, OpenspecError, OpenspecService, ServiceStatus, UnavailableReason,
    UNSUPPORTED_OPERATIONS,
};

fn mock() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mock-openspec"))
}

fn cfg(args: &[&str]) -> OpenspecConfig {
    let mut c = OpenspecConfig::custom(mock(), args.iter().map(|s| s.to_string()).collect(), std::env::temp_dir());
    c.ready_timeout = Duration::from_secs(5);
    c.restart_backoff = Duration::from_millis(300);
    c
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks existence.
    let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
    // A zombie still answers; read the state to tell it from a live process.
    r == 0
        && std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|s| !s.rsplit(") ").next().unwrap_or("").starts_with('Z'))
            .unwrap_or(false)
}

async fn gone_within(pid: u32, secs: u64) -> bool {
    for _ in 0..secs * 20 {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

fn pid_of(s: ServiceStatus) -> u32 {
    match s {
        ServiceStatus::Running { pid } => pid,
        other => panic!("not running: {other:?}"),
    }
}

#[tokio::test]
async fn h_child_starts_and_tools_work() {
    let svc = OpenspecService::new(cfg(&[]));
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);
    assert!(alive(pid));

    assert_eq!(svc.new_change(&["add-login", "--description", "x"]).await.unwrap().text, "created add-login");
    assert_eq!(svc.list(&["--json"]).await.unwrap().text, "store=default changes=add-login");
    assert_eq!(svc.status_of(&["--change", "add-login"]).await.unwrap().text, "status args=[\"--change\", \"add-login\"]");

    // A CLI failure is ToolFailed, not an empty success.
    let err = svc.new_change(&["add-login"]).await.unwrap_err();
    assert!(matches!(err, OpenspecError::ToolFailed(ref m) if m.contains("already exists")), "{err:?}");
    svc.shutdown().await;
}

#[tokio::test]
async fn h_lazy_start_on_first_call() {
    let svc = OpenspecService::new(cfg(&[]));
    assert_eq!(svc.status().await, ServiceStatus::NotStarted);
    svc.list(&[]).await.unwrap();
    assert!(matches!(svc.status().await, ServiceStatus::Running { .. }));
    svc.shutdown().await;
}

#[tokio::test]
async fn i_cannot_start_is_distinguishable_and_others_keep_running() {
    // Exits before listening.
    let svc = OpenspecService::new(cfg(&["--exit-immediately"]));
    let err = svc.start().await.unwrap_err();
    assert!(matches!(err, OpenspecError::Unavailable { reason: UnavailableReason::ExitedEarly, .. }), "{err:?}");
    assert_eq!(err.kind(), "external_unavailable");
    assert!(matches!(svc.status().await, ServiceStatus::Failed(_)));

    // Alive but never listens.
    let mut c = cfg(&["--never-listen"]);
    c.ready_timeout = Duration::from_millis(400);
    let err = OpenspecService::new(c).start().await.unwrap_err();
    assert!(matches!(err, OpenspecError::Unavailable { reason: UnavailableReason::NotReady, .. }), "{err:?}");

    // Program missing.
    let c = OpenspecConfig::custom("/nonexistent/openspec-mcp", vec![], std::env::temp_dir());
    let err = OpenspecService::new(c).start().await.unwrap_err();
    assert!(matches!(err, OpenspecError::Unavailable { reason: UnavailableReason::SpawnFailed, .. }), "{err:?}");

    // The real launch on this host: node 22 < 24 (or a missing build) is reported, not hidden.
    let c = OpenspecConfig::pinned("node", "/nonexistent/openspec-mcp", std::env::temp_dir());
    let err = OpenspecService::new(c).start().await.unwrap_err();
    assert!(matches!(err, OpenspecError::Unavailable { .. }), "{err:?}");

    // Other work in the same runtime is unaffected while the child is down:
    // calls fail fast with the error, and an unrelated task completes.
    let other = tokio::spawn(async { 40 + 2 });
    let call = svc.list(&[]).await.unwrap_err();
    assert!(matches!(call, OpenspecError::Unavailable { .. }));
    assert_eq!(other.await.unwrap(), 42);
}

#[tokio::test]
async fn i_crash_is_reported_then_recovers_after_backoff() {
    let svc = OpenspecService::new(cfg(&["--crash-after-ms=700"]));
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);
    svc.list(&[]).await.unwrap();

    assert!(gone_within(pid, 5).await, "mock should have crashed");
    let err = svc.list(&[]).await.unwrap_err();
    assert!(matches!(err, OpenspecError::Unavailable { reason: UnavailableReason::Crashed, .. }), "{err:?}");
    // Within the backoff the same error comes back without a restart.
    let err2 = svc.list(&[]).await.unwrap_err();
    assert!(matches!(err2, OpenspecError::Unavailable { reason: UnavailableReason::Crashed, .. }), "{err2:?}");

    tokio::time::sleep(Duration::from_millis(400)).await;
    // After the backoff the next call restarts the child (it will crash again later; not awaited).
    let out = svc.list(&[]).await.unwrap();
    assert_eq!(out.text, "store=default changes=");
    let new_pid = pid_of(svc.status().await);
    assert_ne!(new_pid, pid);
    svc.shutdown().await;
}

#[tokio::test]
async fn unsupported_operations_are_distinct_errors() {
    let svc = OpenspecService::new(cfg(&[]));
    for op in UNSUPPORTED_OPERATIONS {
        let err = svc.unsupported(op).unwrap_err();
        assert_eq!(err.kind(), "unsupported_by_openspec_mcp");
        assert!(matches!(err, OpenspecError::Unsupported { operation, .. } if operation == op.name()));
        assert!(!op.missing().is_empty());
    }
    // It does not even need the child.
    assert_eq!(svc.status().await, ServiceStatus::NotStarted);
    assert!(matches!(Operation::InstructionGet.error(), OpenspecError::Unsupported { .. }));
}

#[tokio::test]
async fn j_shutdown_and_drop_leave_no_child() {
    let svc = OpenspecService::new(cfg(&[]));
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);
    svc.shutdown().await;
    assert!(gone_within(pid, 5).await, "child alive after shutdown");
    assert_eq!(svc.status().await, ServiceStatus::Stopped);
    svc.shutdown().await; // idempotent

    let svc = OpenspecService::new(cfg(&[]));
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);
    drop(svc);
    assert!(gone_within(pid, 5).await, "child alive after drop");
}

#[tokio::test]
async fn j_child_dies_when_the_host_is_killed() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let mut host = Command::new(env!("CARGO_BIN_EXE_host-harness"))
        .arg(mock())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(host.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let pid: u32 = line.trim().parse().unwrap();
    assert!(alive(pid));
    host.kill().unwrap(); // SIGKILL: no cleanup code runs in the host
    host.wait().unwrap();
    assert!(gone_within(pid, 5).await, "child outlived a killed host");
}

#[test]
fn pin_file_matches_the_constant() {
    let pin = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/openspec-mcp.pin")).unwrap();
    assert!(pin.lines().any(|l| l == format!("commit={}", binone_openspec::PINNED_COMMIT)));
    assert!(pin.lines().any(|l| l == format!("node_min={}", binone_openspec::PINNED_NODE_MIN)));
    let _ = Launch::Custom { program: "x".into(), args: vec![], cwd: None };
}
