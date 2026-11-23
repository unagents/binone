//! Test helper: stands in for the binone process. Starts the mock as a child,
//! prints `<child pid>` on stdout, then sleeps. The test SIGKILLs this process
//! and checks that the child does not outlive it.
use binone_openspec::{OpenspecConfig, OpenspecService, ServiceStatus};

#[tokio::main]
async fn main() {
    let mock = std::env::args().nth(1).expect("path of mock-openspec");
    let svc = OpenspecService::new(OpenspecConfig::custom(mock, vec![], std::env::temp_dir()));
    svc.start().await.expect("start");
    let ServiceStatus::Running { pid } = svc.status().await else { panic!("not running") };
    println!("{pid}");
    tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
}
