//! The openspec-mcp child process: start, wait until it listens, stop.
//! The child leads its own process group, so stopping kills anything it spawned.

use std::net::SocketAddr;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::config::{Launch, OpenspecConfig, PIN_MARKER, PINNED_COMMIT, PINNED_NODE_MIN};
use crate::error::{OpenspecError, UnavailableReason};

pub struct ChildProcess {
    child: Child,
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
                    vec![script.display().to_string(), format!("--data-dir={}", cfg.data_dir.display())],
                    Some(package_dir.clone()),
                )
            }
            Launch::Custom { program, args, cwd } => (program.clone(), args.clone(), cwd.clone()),
        };
        let port = match cfg.port {
            Some(p) => p,
            None => free_port(&cfg.host).await?,
        };
        let addr: SocketAddr = format!("{}:{}", cfg.host, port)
            .parse()
            .map_err(|e| OpenspecError::unavailable(UnavailableReason::SpawnFailed, format!("bad host/port: {e}")))?;

        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .env("HOST", &cfg.host)
            .env("PORT", port.to_string())
            .env("NITRO_HOST", &cfg.host)
            .env("NITRO_PORT", port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        #[cfg(unix)]
        {
            cmd.process_group(0);
            #[cfg(target_os = "linux")]
            // SAFETY: only async-signal-safe prctl between fork and exec. If binone dies
            // without running any cleanup (SIGKILL), the kernel kills the child.
            unsafe {
                cmd.pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong);
                    Ok(())
                });
            }
        }
        let mut child = cmd.spawn().map_err(|e| {
            OpenspecError::unavailable(UnavailableReason::SpawnFailed, format!("{}: {e}", program.display()))
        })?;
        let pid = child.id().unwrap_or(0);
        forward_output(&mut child);

        let mut this = Self { child, pid, addr };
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

    /// SIGTERM the whole group, then SIGKILL after a grace period; always reaps.
    pub async fn stop(&mut self) {
        if self.exited().is_none() {
            signal_group(self.pid, libc::SIGTERM);
            if tokio::time::timeout(Duration::from_secs(3), self.child.wait()).await.is_err() {
                signal_group(self.pid, libc::SIGKILL);
                let _ = self.child.kill().await;
            }
        }
        // Anything left in the group (the leader is gone or reaped).
        signal_group(self.pid, libc::SIGKILL);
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
        .map_err(|e| OpenspecError::unavailable(UnavailableReason::SpawnFailed, format!("no free port: {e}")))?;
    l.local_addr()
        .map(|a| a.port())
        .map_err(|e| OpenspecError::unavailable(UnavailableReason::SpawnFailed, format!("no free port: {e}")))
}

async fn preflight(node: &std::path::Path, package_dir: &std::path::Path) -> Result<(), OpenspecError> {
    let out = Command::new(node).arg("--version").output().await.map_err(|e| {
        OpenspecError::unavailable(UnavailableReason::NodeMissing, format!("{}: {e}", node.display()))
    })?;
    let text = String::from_utf8_lossy(&out.stdout);
    let major = parse_node_major(&text).ok_or_else(|| {
        OpenspecError::unavailable(UnavailableReason::NodeMissing, format!("unreadable node version: {text:?}"))
    })?;
    if major < PINNED_NODE_MIN {
        return Err(OpenspecError::unavailable(
            UnavailableReason::NodeTooOld,
            format!("node {} found, openspec-mcp needs >= {PINNED_NODE_MIN}", text.trim()),
        ));
    }
    let marker = package_dir.join(PIN_MARKER);
    match std::fs::read_to_string(&marker) {
        Ok(c) if c.trim() == PINNED_COMMIT => Ok(()),
        Ok(c) => Err(OpenspecError::unavailable(
            UnavailableReason::PinMismatch,
            format!("{} is {}, binone pins {PINNED_COMMIT}", package_dir.display(), c.trim()),
        )),
        Err(e) => Err(OpenspecError::unavailable(
            UnavailableReason::PinMismatch,
            format!("{}: {e} (run scripts/fetch-openspec-mcp.sh)", marker.display()),
        )),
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
