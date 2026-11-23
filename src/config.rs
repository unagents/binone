//! Server configuration (TOML file). The file is the source of truth for the
//! IP ranges that may obtain a key; other values can also be edited at run
//! time through [`crate::service::Settings`].

use crate::error::{CoreError, Result};
use crate::model::{Lane, LaneDef};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// Default listening port (single definition).
pub const DEFAULT_PORT: u16 = 47610;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerSection {
    pub addr: String,
    pub port: u16,
}

impl Default for ServerSection {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1".into(),
            port: DEFAULT_PORT,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageSection {
    pub db_path: PathBuf,
}

impl Default for StorageSection {
    fn default() -> Self {
        Self {
            db_path: PathBuf::from("binone.db"),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeysSection {
    /// CIDR ranges (or single IPs) allowed to obtain a key. Empty = nobody.
    pub allowed_ranges: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpSection {
    /// Allowed `Origin` values for the MCP endpoint.
    pub allowed_origins: Vec<String>,
    /// Allowed `Host` header values for `POST /key` only (`name` or `name:port`;
    /// DNS-rebinding guard for the entry that needs no key). `/graphql` and
    /// `/mcp` are not checked against it. Default: loopback only. An empty list
    /// also means loopback only.
    pub allowed_hosts: Vec<String>,
}

pub fn default_allowed_hosts() -> Vec<String> {
    vec!["localhost".into(), "127.0.0.1".into(), "::1".into()]
}

impl Default for HttpSection {
    fn default() -> Self {
        Self {
            allowed_origins: Vec::new(),
            allowed_hosts: default_allowed_hosts(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SchedulerSection {
    pub interval_secs: u64,
}

impl Default for SchedulerSection {
    fn default() -> Self {
        Self { interval_secs: 30 }
    }
}

/// Connection settings of an external MCP service (not connected in this build).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExternalSection {
    pub endpoint: Option<String>,
}

/// Where the stand-alone openspec-mcp (Streamable HTTP) is. No `endpoint`
/// means "not connected".
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OpenSpecSection {
    /// URL of the MCP endpoint, e.g. `http://localhost:3000/mcp`.
    pub endpoint: Option<String>,
    /// Time limit for making a connection.
    pub connect_timeout_ms: u64,
    /// Time limit for one tool call.
    pub call_timeout_ms: u64,
    /// Store id passed to every tool call.
    pub store: String,
}

impl Default for OpenSpecSection {
    fn default() -> Self {
        Self {
            endpoint: None,
            connect_timeout_ms: 5_000,
            call_timeout_ms: 30_000,
            store: "default".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: ServerSection,
    pub storage: StorageSection,
    pub keys: KeysSection,
    pub http: HttpSection,
    pub scheduler: SchedulerSection,
    pub lanes: Vec<LaneDef>,
    pub kinds: Vec<String>,
    pub bantou: ExternalSection,
    pub memory: ExternalSection,
    pub openspec: OpenSpecSection,
}

pub fn standard_lanes() -> Vec<LaneDef> {
    Lane::STANDARD
        .iter()
        .map(|n| LaneDef {
            name: (*n).into(),
            label: None,
        })
        .collect()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: ServerSection::default(),
            storage: StorageSection::default(),
            keys: KeysSection::default(),
            http: HttpSection::default(),
            scheduler: SchedulerSection::default(),
            lanes: standard_lanes(),
            kinds: Vec::new(),
            bantou: ExternalSection::default(),
            memory: ExternalSection::default(),
            openspec: OpenSpecSection::default(),
        }
    }
}

/// Validate a lane list: non-empty, unique, well-formed names, `draft` first.
pub fn validate_lanes(lanes: &[LaneDef]) -> Result<()> {
    if lanes.is_empty() {
        return Err(CoreError::InvalidInput("lanes must not be empty".into()));
    }
    if lanes[0].name != Lane::DRAFT {
        return Err(CoreError::InvalidInput(
            "the first lane must be `draft`".into(),
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for l in lanes {
        let ok = !l.name.is_empty()
            && l.name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
        if !ok {
            return Err(CoreError::InvalidInput(format!(
                "invalid lane name: {:?}",
                l.name
            )));
        }
        if !seen.insert(&l.name) {
            return Err(CoreError::InvalidInput(format!(
                "duplicate lane: {}",
                l.name
            )));
        }
    }
    // The progression rules need these.
    for need in [
        Lane::TODO,
        Lane::PREPARE,
        Lane::DOING,
        Lane::DONE,
        Lane::ARCHIVE,
    ] {
        if !lanes.iter().any(|l| l.name == need) {
            return Err(CoreError::InvalidInput(format!(
                "required lane missing: {need}"
            )));
        }
    }
    Ok(())
}

fn parse_range(s: &str) -> Result<IpNet> {
    let s = s.trim();
    if let Ok(n) = s.parse::<IpNet>() {
        return Ok(n);
    }
    s.parse::<IpAddr>()
        .map(IpNet::from)
        .map_err(|_| CoreError::InvalidInput(format!("invalid IP range: {s:?}")))
}

impl Config {
    pub fn from_toml(text: &str) -> Result<Config> {
        let cfg: Config = toml::from_str(text)
            .map_err(|e| CoreError::InvalidInput(format!("config parse: {e}")))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| CoreError::InvalidInput(format!("config read {}: {e}", path.display())))?;
        Self::from_toml(&text)
    }

    pub fn validate(&self) -> Result<()> {
        validate_lanes(&self.lanes)?;
        self.server.addr.parse::<IpAddr>().map_err(|_| {
            CoreError::InvalidInput(format!("invalid addr: {:?}", self.server.addr))
        })?;
        if self.scheduler.interval_secs == 0 {
            return Err(CoreError::InvalidInput(
                "scheduler.interval_secs must be > 0".into(),
            ));
        }
        self.ip_ranges()?;
        Ok(())
    }

    pub fn ip_ranges(&self) -> Result<Vec<IpNet>> {
        self.keys
            .allowed_ranges
            .iter()
            .map(|s| parse_range(s))
            .collect()
    }

    /// May this peer address obtain a key? Use the socket peer address only
    /// (never `X-Forwarded-For`).
    pub fn ip_allowed(&self, peer: IpAddr) -> bool {
        let peer = peer.to_canonical();
        match self.ip_ranges() {
            Ok(r) => r.iter().any(|n| n.contains(&peer)),
            Err(_) => false,
        }
    }

    /// Is this `Host` header value accepted on `POST /key`? Matches
    /// `[http] allowed_hosts` (host compared case-insensitively; a port in the
    /// list entry must match, an entry without a port matches any port). An
    /// empty list means loopback only.
    pub fn host_allowed(&self, host: &str) -> bool {
        fn norm(a: &str) -> Option<(String, Option<u16>)> {
            let a = a.trim();
            // A bare IPv6 entry such as `::1` is not a valid authority; wrap it
            // in brackets so it compares like the `[::1]:<port>` a client sends.
            let bracketed;
            let a = if a.parse::<std::net::Ipv6Addr>().is_ok() {
                bracketed = format!("[{a}]");
                bracketed.as_str()
            } else {
                a
            };
            let a = axum::http::uri::Authority::try_from(a).ok()?;
            let h = a.host().trim_matches(['[', ']']).to_ascii_lowercase();
            Some((h, a.port_u16()))
        }
        let Some((h, port)) = norm(host) else {
            return false;
        };
        let fallback;
        let list = if self.http.allowed_hosts.is_empty() {
            fallback = default_allowed_hosts();
            &fallback
        } else {
            &self.http.allowed_hosts
        };
        list.iter().filter_map(|a| norm(a)).any(|(ah, ap)| {
            ah == h
                && match ap {
                    Some(p) => port == Some(p),
                    None => true,
                }
        })
    }

    pub fn origin_allowed(&self, origin: &str) -> bool {
        self.http.allowed_origins.iter().any(|o| o == origin)
    }

    pub fn listen_addr(&self) -> std::net::SocketAddr {
        let ip = self
            .server
            .addr
            .parse::<IpAddr>()
            .unwrap_or(IpAddr::from([127, 0, 0, 1]));
        std::net::SocketAddr::new(ip, self.server.port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_use_the_single_port_constant() {
        let c = Config::default();
        assert_eq!(c.server.port, DEFAULT_PORT);
        assert_eq!(DEFAULT_PORT, 47610);
        c.validate().unwrap();
    }

    #[test]
    fn toml_overrides_and_ip_ranges() {
        let c = Config::from_toml(
            "[server]\nport = 9999\n[keys]\nallowed_ranges = [\"203.0.113.0/24\", \"192.0.2.7\"]\n",
        )
        .unwrap();
        assert_eq!(c.server.port, 9999);
        assert!(c.ip_allowed("203.0.113.4".parse().unwrap()));
        assert!(c.ip_allowed("192.0.2.7".parse().unwrap()));
        assert!(!c.ip_allowed("192.0.2.8".parse().unwrap()));
        assert!(c.ip_allowed("::ffff:203.0.113.1".parse().unwrap()));
    }

    #[test]
    fn empty_ranges_allow_nobody() {
        let c = Config::default();
        assert!(!c.ip_allowed("127.0.0.1".parse().unwrap()));
    }

    #[test]
    fn bad_input_is_rejected() {
        assert!(Config::from_toml("[keys]\nallowed_ranges = [\"nope\"]\n").is_err());
        assert!(Config::from_toml("unknown = 1\n").is_err());
        assert!(Config::from_toml("[scheduler]\ninterval_secs = 0\n").is_err());
    }

    #[test]
    fn allowed_hosts_default_is_loopback_and_is_configurable() {
        let c = Config::default();
        assert_eq!(c.http.allowed_hosts, vec!["localhost", "127.0.0.1", "::1"]);
        let c = Config::from_toml("[http]\nallowed_origins = [\"x\"]\n").unwrap();
        assert_eq!(c.http.allowed_hosts, vec!["localhost", "127.0.0.1", "::1"]);
        let c = Config::from_toml("[http]\nallowed_hosts = [\"192.0.2.10:47610\"]\n").unwrap();
        assert_eq!(c.http.allowed_hosts, vec!["192.0.2.10:47610"]);
    }

    #[test]
    fn host_allowed_accepts_bare_ipv6_default_entry() {
        let c = Config::default();
        assert!(c.host_allowed("[::1]:47610"));
        assert!(c.host_allowed("[::1]"));
        assert!(c.host_allowed("localhost:47610"));
        assert!(c.host_allowed("127.0.0.1:47610"));
        assert!(!c.host_allowed("evil.example.test"));
        let c = Config::from_toml("[http]\nallowed_hosts = [\"[::1]:47610\"]\n").unwrap();
        assert!(c.host_allowed("[::1]:47610"));
        assert!(!c.host_allowed("[::1]:1"));
    }

    #[test]
    fn lane_validation() {
        let mut l = standard_lanes();
        l.push(LaneDef {
            name: "review".into(),
            label: Some("Review".into()),
        });
        validate_lanes(&l).unwrap();
        l.push(LaneDef {
            name: "review".into(),
            label: None,
        });
        assert!(validate_lanes(&l).is_err());
        assert!(validate_lanes(&standard_lanes()[1..]).is_err());
    }
}
