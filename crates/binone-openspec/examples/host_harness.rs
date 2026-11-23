//! Test helper: stands in for the binone process. Starts the mock as a child (and a
//! grandchild of it), prints `<child pid> <grandchild pid>` on stdout, then sleeps.
//! The test SIGKILLs this process and checks that neither outlives it.
//! usage: host-harness <mock-openspec> <openspec-reaper>
use binone_openspec::{OpenspecConfig, OpenspecService, ServiceStatus};

#[tokio::main]
async fn main() {
    let mut a = std::env::args().skip(1);
    let (mock, reaper) = (a.next().expect("mock"), a.next().expect("reaper"));
    let mut cfg = OpenspecConfig::custom(mock, vec![], std::env::temp_dir());
    cfg.reaper = Some(reaper.into());
    let svc = OpenspecService::new(cfg);
    svc.start().await.expect("start");
    let ServiceStatus::Running { pid } = svc.status().await else {
        panic!("not running")
    };
    let out = svc
        .new_change(&["spawn-grandchild"])
        .await
        .expect("grandchild");
    let g = out.text.strip_prefix("grandchild=").expect("pid");
    println!("{pid} {g}");
    tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
}
