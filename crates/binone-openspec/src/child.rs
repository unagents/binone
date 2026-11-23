//! The openspec-mcp child process: start, wait until it listens, stop.
//! The program runs under the `openspec-reaper` sidecar (own process group). The sidecar holds a pipe
//! to binone: when binone stops, drops or dies (even SIGKILL) the pipe closes and the sidecar kills the
//! program's whole group, grandchildren included.

use std::net::SocketAddr;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

use crate::config::{Launch, OpenspecConfig, PINNED_COMMIT, PINNED_NODE_MIN, PIN_MARKER};
use crate::error::{OpenspecError, UnavailableReason};

/// The only variables of binone's own environment the child gets (no secrets: nothing like API keys).
pub const PASS_ENV: [&str; 22] = [
    "PATH",
    "HOME",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "TZ",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
];

pub struct ChildProcess {
    child: Child,
    /// Our end of the sidecar's lifeline. Dropping it tears the program down.
    stdin: Option<ChildStdin>,
    pid: u32,
    addr: SocketAddr,
}

impl ChildProcess {
    /// Start the child and wait until its port accepts connections.
    pub async fn start(cfg: &OpenspecConfig) -> Result<Self, OpenspecError> {
        let (program, args, cwd) = match &cfg.launch {
            Launch::Pinned { node, package_dir } => {
                preflight(node, package_dir).await?;
                let script = package_dir.join("bin").join("openspec-mcp.mjs");
                (
                    node.clone(),
                    vec![
                        script.display().to_string(),
                        format!("--data-dir={}", cfg.data_dir.display()),
                    ],
                    Some(package_dir.clone()),
                )
            }
            Launch::Custom { program, args, cwd } => (program.clone(), args.clone(), cwd.clone()),
        };
        let port = match cfg.port {
            Some(p) => p,
            None => free_port(&cfg.host).await?,
        };
        let addr: SocketAddr = format!("{}:{}", cfg.host, port).parse().map_err(|e| {
            OpenspecError::unavailable(
                UnavailableReason::SpawnFailed,
                format!("bad host/port: {e}"),
            )
        })?;

        let reaper = match &cfg.reaper {
            Some(p) => p.clone(),
            None => std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join("openspec-reaper")))
                .unwrap_or_else(|| "openspec-reaper".into()),
        };
        if !reaper.is_file() {
            return Err(OpenspecError::unavailable(
                UnavailableReason::ReaperMissing,
                format!("{} not found: put openspec-reaper next to the server binary or set OpenspecConfig::reaper", reaper.display()),
            ));
        }
        let mut cmd = Command::new(&reaper);
        cmd.arg("--").arg(&program).args(&args).env_clear();
        for k in PASS_ENV {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        cmd.env("HOST", &cfg.host)
            .env("PORT", port.to_string())
            .env("NITRO_HOST", &cfg.host)
            .env("NITRO_PORT", port.to_string())
            .envs(cfg.extra_env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false); // the sidecar tears the group down when it sees the pipe close
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|e| {
            OpenspecError::unavailable(
                UnavailableReason::SpawnFailed,
                format!("{}: {e}", reaper.display()),
            )
        })?;
        let pid = child.id().unwrap_or(0);
        forward_output(&mut child);

        let stdin = child.stdin.take();
        let mut this = Self {
            child,
            stdin,
            pid,
            addr,
        };
        if let Err(e) = this.wait_ready(cfg.ready_timeout).await {
            this.stop().await;
            return Err(e);
        }
        Ok(this)
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    /// `Some` once the child has exited.
    pub fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    async fn wait_ready(&mut self, timeout: Duration) -> Result<(), OpenspecError> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.exited() {
                return Err(OpenspecError::unavailable(
                    UnavailableReason::ExitedEarly,
                    format!("child exited before listening: {status}"),
                ));
            }
            if tokio::net::TcpStream::connect(self.addr).await.is_ok() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(OpenspecError::unavailable(
                    UnavailableReason::NotReady,
                    format!("{} did not listen within {timeout:?}", self.addr),
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Close the lifeline: the sidecar TERMs the program's group (KILL after 2 s) and exits.
    /// Falls back to killing the sidecar's group if it does not exit. Always reaps.
    pub async fn stop(&mut self) {
        self.stdin.take();
        if tokio::time::timeout(Duration::from_secs(6), self.child.wait())
            .await
            .is_err()
        {
            signal_group(self.pid, libc::SIGKILL);
            let _ = self.child.kill().await;
        }
    }
}

fn signal_group(pid: u32, sig: libc::c_int) {
    if pid > 0 {
        // SAFETY: plain kill(2) on the process group we created.
        unsafe { libc::kill(-(pid as libc::pid_t), sig) };
    }
}

fn forward_output(child: &mut Child) {
    if let Some(out) = child.stdout.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                tracing::info!(target: "openspec-mcp", "{l}");
            }
        });
    }
    if let Some(err) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                tracing::warn!(target: "openspec-mcp", "{l}");
            }
        });
    }
}

/// Bind port 0 and release it. A small race remains between release and the
/// child's bind; a lost race shows up as `ExitedEarly`/`NotReady` and is retried.
async fn free_port(host: &str) -> Result<u16, OpenspecError> {
    let l = tokio::net::TcpListener::bind((host, 0))
        .await
        .map_err(|e| {
            OpenspecError::unavailable(UnavailableReason::SpawnFailed, format!("no free port: {e}"))
        })?;
    l.local_addr().map(|a| a.port()).map_err(|e| {
        OpenspecError::unavailable(UnavailableReason::SpawnFailed, format!("no free port: {e}"))
    })
}

async fn preflight(
    node: &std::path::Path,
    package_dir: &std::path::Path,
) -> Result<(), OpenspecError> {
    let out = Command::new(node)
        .arg("--version")
        .output()
        .await
        .map_err(|e| {
            OpenspecError::unavailable(
                UnavailableReason::NodeMissing,
                format!("{}: {e}", node.display()),
            )
        })?;
    let text = String::from_utf8_lossy(&out.stdout);
    let major = parse_node_major(&text).ok_or_else(|| {
        OpenspecError::unavailable(
            UnavailableReason::NodeMissing,
            format!("unreadable node version: {text:?}"),
        )
    })?;
    if major < PINNED_NODE_MIN {
        return Err(OpenspecError::unavailable(
            UnavailableReason::NodeTooOld,
            format!(
                "node {} found, openspec-mcp needs >= {PINNED_NODE_MIN}",
                text.trim()
            ),
        ));
    }
    let marker = package_dir.join(PIN_MARKER);
    match std::fs::read_to_string(&marker) {
        Ok(c) if c.trim() == PINNED_COMMIT => verify_checkout(package_dir),
        Ok(c) => Err(OpenspecError::unavailable(
            UnavailableReason::PinMismatch,
            format!(
                "{} is {}, binone pins {PINNED_COMMIT}",
                package_dir.display(),
                c.trim()
            ),
        )),
        Err(e) => Err(OpenspecError::unavailable(
            UnavailableReason::PinMismatch,
            format!(
                "{}: {e} (run scripts/fetch-openspec-mcp.sh)",
                marker.display()
            ),
        )),
    }
}

/// The marker is only a statement; when the package is a git checkout, also compare the real HEAD.
fn verify_checkout(package_dir: &std::path::Path) -> Result<(), OpenspecError> {
    if !package_dir.join(".git").exists() {
        return Ok(()); // an installed copy: only the marker (self-declared) can be checked
    }
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(package_dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|e| {
            OpenspecError::unavailable(
                UnavailableReason::PinMismatch,
                format!("git rev-parse: {e}"),
            )
        })?;
    let head = String::from_utf8_lossy(&out.stdout);
    if out.status.success() && head.trim() == PINNED_COMMIT {
        Ok(())
    } else {
        Err(OpenspecError::unavailable(
            UnavailableReason::PinMismatch,
            format!(
                "{} HEAD is {:?}, binone pins {PINNED_COMMIT}",
                package_dir.display(),
                head.trim()
            ),
        ))
    }
}

pub(crate) fn parse_node_major(v: &str) -> Option<u32> {
    v.trim().strip_prefix('v')?.split('.').next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::parse_node_major;

    #[test]
    fn node_version() {
        assert_eq!(parse_node_major("v22.22.0\n"), Some(22));
        assert_eq!(parse_node_major("v24.0.1"), Some(24));
        assert_eq!(parse_node_major("garbage"), None);
    }
}
