//! Wire types (PROTOCOL §2, §3, §4.6, §6.2).

use serde::{Deserialize, Serialize};

/// Per-test and per-request limits a server enforces (PROTOCOL §2.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub max_test_duration_ms: u64,
    pub max_bytes_down: u64,
    pub max_bytes_up: u64,
    pub max_streams: u32,
    pub max_download_request_bytes: u64,
    pub max_upload_request_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerIdentity {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientView {
    pub ip: String,
    pub on_net: bool,
}

/// `GET /v1/info`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Info {
    pub protocol: u32,
    pub version: String,
    pub server: ServerIdentity,
    pub client: ClientView,
    pub limits: Limits,
}

/// `POST /v1/tests` request body (optional).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CreateTest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

/// `POST /v1/tests` → 201.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestCreated {
    pub id: String,
    pub expires_in_ms: u64,
    pub limits: Limits,
}

/// `POST /v1/upload` → 200.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadReceipt {
    pub bytes: u64,
    pub elapsed_us: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestState {
    Active,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownCounters {
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpCounters {
    pub bytes: u64,
    /// Test age (ms) when the first upload byte arrived; absent before any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_byte_ms: Option<u64>,
    /// `[t_ms since first byte, cumulative bytes]`, one per 100 ms bucket with data.
    #[serde(default)]
    pub samples: Vec<(u64, u64)>,
}

/// `GET /v1/tests/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestReport {
    pub id: String,
    pub state: TestState,
    pub age_ms: u64,
    pub down: DownCounters,
    pub up: UpCounters,
}

/// Every error body (PROTOCOL §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_s: Option<u64>,
}

// ── Server list (PROTOCOL §6.2) ─────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Location {
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerStatus {
    Active,
    Draining,
    /// Forward compatibility: a status this client does not know is not `active`.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub site: Option<String>,
    pub url: String,
    #[serde(default)]
    pub location: Option<Location>,
    #[serde(default)]
    pub protocols: Vec<String>,
    pub status: ServerStatus,
    #[serde(default)]
    pub uplink_mbps: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerList {
    pub serial: u64,
    /// RFC 3339.
    pub issued_at: String,
    /// RFC 3339.
    pub expires_at: String,
    pub servers: Vec<ServerEntry>,
}

// ── Result document (PROTOCOL §4.6) ─────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LatencyStats {
    pub min_ms: f64,
    pub median_ms: f64,
    pub p90_ms: f64,
    pub jitter_ms: f64,
    pub samples: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementSource {
    Client,
    Server,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ThroughputStats {
    pub mbps_p90: f64,
    pub mbps_p50: f64,
    pub mbps_p10: f64,
    pub mbps_mean: f64,
    pub bytes: u64,
    pub duration_ms: u64,
    pub streams: u32,
    pub truncated: bool,
    pub source: MeasurementSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultServer {
    pub id: String,
    pub url: String,
    pub on_net: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LatencyResult {
    pub idle: Option<LatencyStats>,
    pub loaded_down: Option<LatencyStats>,
    pub loaded_up: Option<LatencyStats>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestResult {
    pub protocol: u32,
    pub client: String,
    pub server: ResultServer,
    /// RFC 3339.
    pub started_at: String,
    pub latency: LatencyResult,
    pub download: Option<ThroughputStats>,
    pub upload: Option<ThroughputStats>,
}
