//! (h) the child starts and binone can call its tools, (i) a child that cannot
//! start, hangs or dies gives a distinguishable error while the rest keeps running,
//! (j) no child, grandchild included, outlives binone. The child is the mock MCP server.
//! Waits poll with generous deadlines (no fixed sleeps that decide a result).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use binone_openspec::{
    OpenspecConfig, OpenspecError, OpenspecService, ServiceStatus, UnavailableReason,
    UNSUPPORTED_OPERATIONS,
};

/// Examples are built by `cargo test` into target/<profile>/examples.
fn example(name: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples")
        .join(name)
}

fn cfg(args: &[&str]) -> OpenspecConfig {
    let mut c = OpenspecConfig::custom(
        example("mock-openspec"),
        args.iter().map(|s| s.to_string()).collect(),
        std::env::temp_dir(),
    );
    c.reaper = Some(PathBuf::from(env!("CARGO_BIN_EXE_openspec-reaper")));
    c.ready_timeout = Duration::from_secs(10);
    c.restart_backoff = Duration::from_secs(3600); // tests that want a restart set ZERO
    c.call_timeout = Duration::from_secs(30);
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

async fn gone(pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

fn pid_of(s: ServiceStatus) -> u32 {
    match s {
        ServiceStatus::Running { pid } => pid,
        other => panic!("not running: {other:?}"),
    }
}

fn reason(e: &OpenspecError) -> UnavailableReason {
    match e {
        OpenspecError::Unavailable { reason, .. } => *reason,
        other => panic!("not Unavailable: {other:?}"),
    }
}

fn grandchild(text: &str) -> u32 {
    text.strip_prefix("grandchild=").unwrap().parse().unwrap()
}

#[tokio::test]
async fn h_child_starts_and_tools_work() {
    let svc = OpenspecService::new(cfg(&[]));
    svc.start().await.unwrap();
    assert!(alive(pid_of(svc.status().await)));

    assert_eq!(
        svc.new_change(&["add-login", "--description", "x"])
            .await
            .unwrap()
            .text,
        "created add-login"
    );
    assert_eq!(
        svc.list(&["--json"]).await.unwrap().text,
        "store=default changes=add-login"
    );
    assert_eq!(
        svc.status_of(&["--change", "add-login"])
            .await
            .unwrap()
            .text,
        "status args=[\"--change\", \"add-login\"]"
    );

    // A CLI failure is ToolFailed, not an empty success.
    let err = svc.new_change(&["add-login"]).await.unwrap_err();
    assert!(
        matches!(err, OpenspecError::ToolFailed(ref m) if m.contains("already exists")),
        "{err:?}"
    );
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
async fn h_child_gets_a_cleared_environment() {
    std::env::set_var("BINONE_SECRET_FOR_TEST", "leak");
    let mut c = cfg(&[]);
    c.extra_env.push(("OPENSPEC_EXTRA".into(), "1".into()));
    let svc = OpenspecService::new(c);
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);
    // The sidecar's environment is what the program inherits.
    let env = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
    let env = String::from_utf8_lossy(&env);
    assert!(!env.contains("BINONE_SECRET_FOR_TEST"), "{env}");
    assert!(env.contains("OPENSPEC_EXTRA=1") && env.contains("PORT="));
    svc.shutdown().await;
}

#[tokio::test]
async fn i_cannot_start_is_distinguishable() {
    // Exits before listening.
    let svc = OpenspecService::new(cfg(&["--exit-immediately"]));
    let err = svc.start().await.unwrap_err();
    assert_eq!(reason(&err), UnavailableReason::ExitedEarly, "{err:?}");
    assert_eq!(err.kind(), "external_unavailable");
    assert!(matches!(svc.status().await, ServiceStatus::Failed(_)));
    // Within the backoff the recorded error is returned without another start.
    assert_eq!(
        reason(&svc.list(&[]).await.unwrap_err()),
        UnavailableReason::ExitedEarly
    );

    // Alive but never listens.
    let mut c = cfg(&["--never-listen"]);
    c.ready_timeout = Duration::from_millis(500);
    let err = OpenspecService::new(c).start().await.unwrap_err();
    assert_eq!(reason(&err), UnavailableReason::NotReady, "{err:?}");

    // Program missing (the sidecar reports it as an exit before listening).
    let mut c = OpenspecConfig::custom("/nonexistent/openspec-mcp", vec![], std::env::temp_dir());
    c.reaper = Some(PathBuf::from(env!("CARGO_BIN_EXE_openspec-reaper")));
    let err = OpenspecService::new(c).start().await.unwrap_err();
    assert_eq!(reason(&err), UnavailableReason::ExitedEarly, "{err:?}");

    // Sidecar missing.
    let mut c = cfg(&[]);
    c.reaper = Some("/nonexistent/openspec-reaper".into());
    let err = OpenspecService::new(c).start().await.unwrap_err();
    assert_eq!(reason(&err), UnavailableReason::ReaperMissing, "{err:?}");
    assert_eq!(err.kind(), "external_unavailable");

    // The real launch on this host: node 22 < 24 (or a missing build) is reported, not hidden.
    let c = OpenspecConfig::pinned("node", "/nonexistent/openspec-mcp", std::env::temp_dir());
    let err = OpenspecService::new(c).start().await.unwrap_err();
    assert!(
        matches!(
            reason(&err),
            UnavailableReason::NodeTooOld
                | UnavailableReason::NodeMissing
                | UnavailableReason::PinMismatch
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn i_crash_mid_call_is_crashed_and_restarts_after_backoff() {
    let mut c = cfg(&[]);
    c.restart_backoff = Duration::from_secs(3600);
    let svc = OpenspecService::new(c);
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);

    let err = svc.new_change(&["die"]).await.unwrap_err();
    assert_eq!(reason(&err), UnavailableReason::Crashed, "{err:?}");
    assert!(gone(pid).await);
    // Within the backoff: the same error, no restart.
    assert_eq!(
        reason(&svc.list(&[]).await.unwrap_err()),
        UnavailableReason::Crashed
    );
    assert!(matches!(svc.status().await, ServiceStatus::Failed(_)));

    let mut c = cfg(&[]);
    c.restart_backoff = Duration::ZERO;
    let svc = OpenspecService::new(c);
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);
    assert_eq!(
        reason(&svc.new_change(&["die"]).await.unwrap_err()),
        UnavailableReason::Crashed
    );
    // No backoff: the next call starts a new child.
    assert_eq!(svc.list(&[]).await.unwrap().text, "store=default changes=");
    assert_ne!(pid_of(svc.status().await), pid);
    svc.shutdown().await;
}

#[tokio::test]
async fn m1_hung_call_times_out_kills_the_child_and_is_restartable() {
    let mut c = cfg(&[]);
    c.call_timeout = Duration::from_millis(500);
    c.restart_backoff = Duration::ZERO;
    let svc = OpenspecService::new(c);
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);

    let err = svc.status_of(&["hang"]).await.unwrap_err();
    assert_eq!(reason(&err), UnavailableReason::Timeout, "{err:?}");
    assert_eq!(err.kind(), "external_unavailable");
    assert!(gone(pid).await, "hung child still alive");
    assert!(matches!(svc.status().await, ServiceStatus::Failed(_)));

    // Restartable: the next call brings up a new child.
    assert_eq!(svc.list(&[]).await.unwrap().text, "store=default changes=");
    assert_ne!(pid_of(svc.status().await), pid);
    svc.shutdown().await;
}

#[tokio::test]
async fn m2_status_and_other_calls_are_not_stuck_while_starting() {
    // The child takes 1.5 s to start listening.
    let svc = Arc::new(OpenspecService::new(cfg(&["--listen-after-ms=1500"])));
    let starter = tokio::spawn({
        let svc = svc.clone();
        async move { svc.list(&[]).await }
    });
    // Wait (polling) until the start is in progress.
    let deadline = Instant::now() + Duration::from_secs(10);
    while svc.status().await != ServiceStatus::Starting {
        assert!(Instant::now() < deadline, "never saw Starting");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // While it starts: status() answers, another call fails at once with `Starting`.
    let t = Instant::now();
    assert_eq!(svc.status().await, ServiceStatus::Starting);
    let err = svc.list(&[]).await.unwrap_err();
    assert_eq!(reason(&err), UnavailableReason::Starting, "{err:?}");
    assert_eq!(
        reason(&svc.start().await.unwrap_err()),
        UnavailableReason::Starting
    );
    assert!(
        t.elapsed() < Duration::from_millis(1000),
        "blocked by the start: {:?}",
        t.elapsed()
    );
    // The first call finishes normally.
    assert_eq!(
        starter.await.unwrap().unwrap().text,
        "store=default changes="
    );
    svc.shutdown().await;
}

#[tokio::test]
async fn m2_shutdown_during_start_leaves_nothing_running() {
    let svc = Arc::new(OpenspecService::new(cfg(&["--listen-after-ms=1500"])));
    let starter = tokio::spawn({
        let svc = svc.clone();
        async move { svc.list(&[]).await }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while svc.status().await != ServiceStatus::Starting {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    svc.shutdown().await; // returns at once, not after the start
    let err = starter.await.unwrap().unwrap_err();
    assert_eq!(reason(&err), UnavailableReason::ShutDown, "{err:?}");
    assert_eq!(svc.status().await, ServiceStatus::Stopped);
}

#[tokio::test]
async fn h1_cancelled_start_does_not_leave_the_service_in_starting() {
    // Backoff and everything else at their defaults: recovery must not depend on `restart_backoff`.
    let svc = Arc::new(OpenspecService::new(cfg(&["--listen-after-ms=1500"])));
    let starter = tokio::spawn({
        let svc = svc.clone();
        async move { svc.list(&[]).await }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while svc.status().await != ServiceStatus::Starting {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    starter.abort();
    assert!(starter.await.unwrap_err().is_cancelled());

    assert_eq!(svc.status().await, ServiceStatus::NotStarted);
    // The next call starts normally (it is not told `Starting`).
    assert_eq!(svc.list(&[]).await.unwrap().text, "store=default changes=");
    let pid = pid_of(svc.status().await);
    svc.shutdown().await;
    assert!(gone(pid).await);
}

#[tokio::test]
async fn h1_cancelled_start_call_via_timeout_and_start_api() {
    let svc = OpenspecService::new(cfg(&["--listen-after-ms=1500"]));
    assert!(
        tokio::time::timeout(Duration::from_millis(300), svc.start())
            .await
            .is_err()
    );
    assert_eq!(svc.status().await, ServiceStatus::NotStarted);
    svc.start().await.unwrap();
    assert!(matches!(svc.status().await, ServiceStatus::Running { .. }));
    svc.shutdown().await;
}

#[tokio::test]
async fn m_a_start_after_shutdown_is_shut_down() {
    let svc = OpenspecService::new(cfg(&[]));
    svc.start().await.unwrap();
    svc.shutdown().await;
    let err = svc.start().await.unwrap_err();
    assert_eq!(reason(&err), UnavailableReason::ShutDown, "{err:?}");
    assert_eq!(svc.status().await, ServiceStatus::Stopped);
}

#[tokio::test]
async fn l_a_proxy_and_cert_variables_are_passed_but_secrets_are_not() {
    std::env::set_var("HTTPS_PROXY", "http://proxy.invalid:3128");
    std::env::set_var("NODE_EXTRA_CA_CERTS", "/etc/ssl/ca.pem");
    std::env::set_var("BINONE_API_KEY", "secret");
    let svc = OpenspecService::new(cfg(&[]));
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);
    let env = String::from_utf8_lossy(&std::fs::read(format!("/proc/{pid}/environ")).unwrap())
        .into_owned();
    assert!(
        env.contains("HTTPS_PROXY=http://proxy.invalid:3128")
            && env.contains("NODE_EXTRA_CA_CERTS=/etc/ssl/ca.pem"),
        "{env}"
    );
    assert!(!env.contains("BINONE_API_KEY"), "{env}");
    svc.shutdown().await;
}

#[tokio::test]
async fn l3_after_shutdown_the_reason_is_not_crashed() {
    let svc = OpenspecService::new(cfg(&[]));
    svc.start().await.unwrap();
    svc.shutdown().await;
    let err = svc.list(&[]).await.unwrap_err();
    assert_eq!(reason(&err), UnavailableReason::ShutDown, "{err:?}");
    assert_eq!(svc.status().await, ServiceStatus::Stopped);
}

#[tokio::test]
async fn unsupported_operations_are_distinct_errors() {
    let svc = OpenspecService::new(cfg(&[]));
    for op in UNSUPPORTED_OPERATIONS {
        let err = svc.unsupported(op).unwrap_err();
        assert_eq!(err.kind(), "unsupported_by_openspec_mcp");
        assert!(
            matches!(err, OpenspecError::Unsupported { operation, .. } if operation == op.name())
        );
        assert!(!op.missing().is_empty());
    }
    // It does not even need the child.
    assert_eq!(svc.status().await, ServiceStatus::NotStarted);
}

#[tokio::test]
async fn j_shutdown_leaves_no_child_and_no_grandchild() {
    let svc = OpenspecService::new(cfg(&[]));
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);
    let g = grandchild(&svc.new_change(&["spawn-grandchild"]).await.unwrap().text);
    assert!(alive(pid) && alive(g));
    svc.shutdown().await;
    assert!(gone(pid).await, "child alive after shutdown");
    assert!(gone(g).await, "grandchild alive after shutdown");
    svc.shutdown().await; // idempotent
}

#[tokio::test]
async fn j_drop_leaves_no_child_and_no_grandchild() {
    let svc = OpenspecService::new(cfg(&[]));
    svc.start().await.unwrap();
    let pid = pid_of(svc.status().await);
    let g = grandchild(&svc.new_change(&["spawn-grandchild"]).await.unwrap().text);
    drop(svc);
    assert!(gone(pid).await, "child alive after drop");
    assert!(gone(g).await, "grandchild alive after drop");
}

#[tokio::test]
async fn j_host_killed_leaves_no_child_and_no_grandchild() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let mut host = Command::new(example("host-harness"))
        .arg(example("mock-openspec"))
        .arg(env!("CARGO_BIN_EXE_openspec-reaper"))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(host.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let pids: Vec<u32> = line
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect();
    let (child, g) = (pids[0], pids[1]);
    assert!(alive(child) && alive(g));
    host.kill().unwrap(); // SIGKILL: no cleanup code runs in the host
    host.wait().unwrap();
    assert!(gone(child).await, "child outlived a killed host");
    assert!(gone(g).await, "grandchild outlived a killed host");
}

#[test]
fn pin_file_matches_the_constant() {
    let pin =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/openspec-mcp.pin")).unwrap();
    assert!(pin
        .lines()
        .any(|l| l == format!("commit={}", binone_openspec::PINNED_COMMIT)));
    assert!(pin
        .lines()
        .any(|l| l == format!("node_min={}", binone_openspec::PINNED_NODE_MIN)));
}
