use std::path::PathBuf;
use std::time::Duration;

/// The openspec-mcp commit binone is built against (also in `openspec-mcp.pin`).
pub const PINNED_COMMIT: &str = "c2b42c9189a9512ed1d9a7911472faad1b064041";
/// openspec-mcp's `engines.node` at that commit.
pub const PINNED_NODE_MIN: u32 = 24;
/// File the fetch script writes into the built package; checked before start.
pub const PIN_MARKER: &str = ".binone-pinned-commit";

/// How the child is started. Either way it must listen on `HOST`/`PORT` (env)
/// and serve MCP over Streamable HTTP at `/mcp`.
#[derive(Debug, Clone)]
pub enum Launch {
    /// `node <package_dir>/bin/openspec-mcp.mjs --data-dir=<data_dir>`, after checking
    /// node >= 24 and that `package_dir` is the pinned commit.
    Pinned { node: PathBuf, package_dir: PathBuf },
    /// Any command with the same contract (tests use a small mock MCP server).
    Custom {
        program: PathBuf,
        args: Vec<String>,
        cwd: Option<PathBuf>,
    },
}

#[derive(Debug, Clone)]
pub struct OpenspecConfig {
    pub launch: Launch,
    /// openspec-mcp's data directory (`--data-dir`). Owned by binone, not shared.
    pub data_dir: PathBuf,
    pub host: String,
    /// `None`: pick a free port at start.
    pub port: Option<u16>,
    /// Store id passed to every tool call.
    pub store: String,
    pub ready_timeout: Duration,
    /// After a failure, the next start is tried no sooner than this.
    pub restart_backoff: Duration,
    /// A tool call that takes longer is treated as a hung child: it is killed and restarted later.
    pub call_timeout: Duration,
    /// The `openspec-reaper` sidecar; `None`: next to the running executable.
    pub reaper: Option<PathBuf>,
    /// Extra environment for the child. Nothing else of binone's environment is passed
    /// except PATH, HOME, TMPDIR, LANG, LC_ALL, TZ.
    pub extra_env: Vec<(String, String)>,
}

impl OpenspecConfig {
    pub fn pinned(
        node: impl Into<PathBuf>,
        package_dir: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
    ) -> Self {
        Self::with_launch(
            Launch::Pinned {
                node: node.into(),
                package_dir: package_dir.into(),
            },
            data_dir,
        )
    }

    pub fn custom(
        program: impl Into<PathBuf>,
        args: Vec<String>,
        data_dir: impl Into<PathBuf>,
    ) -> Self {
        Self::with_launch(
            Launch::Custom {
                program: program.into(),
                args,
                cwd: None,
            },
            data_dir,
        )
    }

    fn with_launch(launch: Launch, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            launch,
            data_dir: data_dir.into(),
            host: "127.0.0.1".into(),
            port: None,
            store: "default".into(),
            ready_timeout: Duration::from_secs(30),
            restart_backoff: Duration::from_secs(5),
            call_timeout: Duration::from_secs(60),
            reaper: None,
            extra_env: Vec::new(),
        }
    }
}
