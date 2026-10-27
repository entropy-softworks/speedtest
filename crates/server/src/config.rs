//! Configuration: one TOML file, every field defaulted (PROTOCOL §3 numbers).
//!
//! `SPEEDTEST_LISTEN` overrides `listen`; everything else is the file's.

use std::net::SocketAddr;
use std::path::PathBuf;

use serde::Deserialize;

use crate::net::Cidr;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Where to listen. Loopback behind a reverse proxy in production.
    pub listen: SocketAddr,
    pub server_id: String,
    pub server_name: String,
    pub site: Option<String>,
    /// The built web page (index.html at its root); none serves the API only.
    pub web_dir: Option<PathBuf>,
    /// The signed server list served at `/v1/servers`.
    pub servers_file: Option<PathBuf>,
    /// Daily budget counters survive restarts here.
    pub state_file: Option<PathBuf>,
    /// Peers whose X-Forwarded-For is believed (the reverse proxy, CDN ranges).
    pub trusted_proxies: Vec<Cidr>,
    /// Callers inside the server's own site (PROTOCOL §7): flagged on-net.
    pub on_net: Vec<Cidr>,
    /// Callers that skip the per-address limits (global caps still apply).
    pub exempt: Vec<Cidr>,
    pub limits: LimitsConfig,
    pub rate: RateConfig,
    pub global: GlobalConfig,
    /// Testing only: pace all transfers to this many Mbit/s in total. 0 = off.
    pub shape_mbps: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsConfig {
    pub max_test_duration_ms: u64,
    pub max_bytes_down: u64,
    pub max_bytes_up: u64,
    pub max_streams: u32,
    pub max_download_request_bytes: u64,
    pub max_upload_request_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RateConfig {
    pub tests_per_hour: f64,
    pub tests_burst: f64,
    pub concurrent_tests_per_ip: u32,
    pub pings_per_second: f64,
    pub pings_burst: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GlobalConfig {
    pub max_concurrent_tests: u32,
    /// Bytes sent per UTC day, all tests together. 0 = unlimited.
    pub daily_egress_bytes: u64,
    /// Bytes received per UTC day. 0 = unlimited.
    pub daily_ingress_bytes: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:17580".parse().unwrap(),
            server_id: "local".into(),
            server_name: "Local".into(),
            site: None,
            web_dir: None,
            servers_file: None,
            state_file: None,
            trusted_proxies: vec!["127.0.0.1/32".parse().unwrap(), "::1/128".parse().unwrap()],
            on_net: Vec::new(),
            exempt: Vec::new(),
            limits: LimitsConfig::default(),
            rate: RateConfig::default(),
            global: GlobalConfig::default(),
            shape_mbps: 0.0,
        }
    }
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_test_duration_ms: 45_000,
            max_bytes_down: 4 * GIB,
            max_bytes_up: 4 * GIB,
            max_streams: 16,
            max_download_request_bytes: 256 * MIB,
            max_upload_request_bytes: 64 * MIB,
        }
    }
}

impl Default for RateConfig {
    fn default() -> Self {
        Self {
            tests_per_hour: 12.0,
            tests_burst: 3.0,
            concurrent_tests_per_ip: 1,
            pings_per_second: 20.0,
            pings_burst: 50.0,
        }
    }
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self { max_concurrent_tests: 2, daily_egress_bytes: 200 * GIB, daily_ingress_bytes: 200 * GIB }
    }
}

impl Config {
    pub fn load(path: Option<&std::path::Path>) -> Result<Self, String> {
        let mut cfg: Config = match path {
            Some(p) => {
                let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
                toml::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?
            }
            None => Config::default(),
        };
        if let Ok(l) = std::env::var("SPEEDTEST_LISTEN") {
            cfg.listen = l.parse().map_err(|e| format!("SPEEDTEST_LISTEN: {e}"))?;
        }
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), String> {
        let l = &self.limits;
        if l.max_streams == 0 || l.max_test_duration_ms == 0 {
            return Err("limits.max_streams and limits.max_test_duration_ms must be > 0".into());
        }
        if l.max_download_request_bytes == 0 || l.max_upload_request_bytes == 0 {
            return Err("per-request byte limits must be > 0".into());
        }
        if self.rate.tests_per_hour <= 0.0 || self.rate.tests_burst < 1.0 {
            return Err("rate.tests_per_hour must be > 0 and rate.tests_burst >= 1".into());
        }
        if self.rate.pings_per_second <= 0.0 || self.rate.pings_burst < 1.0 {
            return Err("rate.pings_per_second must be > 0 and rate.pings_burst >= 1".into());
        }
        if self.global.max_concurrent_tests == 0 {
            return Err("global.max_concurrent_tests must be > 0".into());
        }
        Ok(())
    }

    pub fn proto_limits(&self) -> entropy_speedtest_proto::Limits {
        let l = &self.limits;
        entropy_speedtest_proto::Limits {
            max_test_duration_ms: l.max_test_duration_ms,
            max_bytes_down: l.max_bytes_down,
            max_bytes_up: l.max_bytes_up,
            max_streams: l.max_streams,
            max_download_request_bytes: l.max_download_request_bytes,
            max_upload_request_bytes: l.max_upload_request_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_config_parses() {
        let cfg: Config = toml::from_str(include_str!("../../../deploy/speedtest.example.toml")).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.global.max_concurrent_tests, 2);
    }

    #[test]
    fn unknown_keys_are_refused() {
        assert!(toml::from_str::<Config>("lisen = \"x\"").is_err());
    }
}
