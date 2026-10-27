//! Entropy speed test client: the measurement method of PROTOCOL §4, server
//! selection (§7) and the signed server list (§6).
//!
//! ```no_run
//! # async fn f() -> Result<(), entropy_speedtest::Error> {
//! let opts = entropy_speedtest::Options::default();
//! let result = entropy_speedtest::run("https://speedtest.entropysoftworks.com", &opts, &|_| {}).await?;
//! println!("{} Mbit/s down", result.download.unwrap().mbps_p90);
//! # Ok(()) }
//! ```

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use entropy_speedtest_proto as proto;
use entropy_speedtest_proto::envelope::{self, Envelope};
use entropy_speedtest_proto::payload::Xoshiro256pp;
use entropy_speedtest_proto::stats::{self, Window};
use entropy_speedtest_proto::{MeasurementSource, ServerEntry, ServerList, ServerStatus, TestResult};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

pub use entropy_speedtest_proto as protocol;

/// The list every client starts from when it has nothing cached.
pub const BUILTIN_SERVERS: &str = include_str!("../../../servers/servers.json");
pub const DEFAULT_LIST_URL: &str = "https://speedtest.entropysoftworks.com/v1/servers";
pub const CLIENT_NAME: &str = concat!("entropy-speedtest/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone)]
pub struct Options {
    pub connections: u32,
    pub streams_per_connection: u32,
    pub warmup: Duration,
    pub duration: Duration,
    pub download_request_bytes: u64,
    pub upload_request_bytes: usize,
    pub idle_pings: u32,
    pub idle_ping_gap: Duration,
    pub loaded_ping_interval: Duration,
    pub download: bool,
    pub upload: bool,
    /// Sent as `client` when the test is created (PROTOCOL §2.3).
    pub client_name: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            connections: 4,
            streams_per_connection: 4,
            warmup: Duration::from_secs(2),
            duration: Duration::from_secs(10),
            download_request_bytes: 32 << 20,
            upload_request_bytes: 8 << 20,
            idle_pings: 20,
            idle_ping_gap: Duration::from_millis(50),
            loaded_ping_interval: Duration::from_millis(100),
            download: true,
            upload: true,
            client_name: CLIENT_NAME.into(),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Http(reqwest::Error),
    /// The server answered with an error (PROTOCOL §3).
    Status {
        status: u16,
        body: Option<proto::ErrorBody>,
        retry_after: Option<u64>,
    },
    Protocol(String),
    List(envelope::EnvelopeError),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(e) => write!(f, "{e}"),
            Self::Status { status, body: Some(b), retry_after } => {
                write!(f, "HTTP {status} {}: {}", b.error, b.detail)?;
                if let Some(s) = retry_after {
                    write!(f, " (retry after {s} s)")?;
                }
                Ok(())
            }
            Self::Status { status, .. } => write!(f, "HTTP {status}"),
            Self::Protocol(s) => write!(f, "{s}"),
            Self::List(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        Self::Http(e)
    }
}

/// What a running test reports as it goes.
#[derive(Debug, Clone, Copy)]
pub enum Event {
    Phase(Phase),
    /// The current 1 s rate in a throughput phase (client-side count).
    Rate(Phase, f64),
    Latency(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Latency,
    Download,
    Upload,
}

/// One HTTP client = one connection pool; HTTP/2 multiplexes its streams on
/// one connection. `http://` URLs speak HTTP/2 with prior knowledge (h2c).
pub fn http_client(base: &str) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .user_agent(CLIENT_NAME)
        .http2_initial_stream_window_size(8 << 20)
        .http2_initial_connection_window_size(32 << 20)
        .connect_timeout(Duration::from_secs(5))
        .pool_max_idle_per_host(1)
        .tcp_nodelay(true);
    if base.starts_with("http://") {
        b = b.http2_prior_knowledge();
    }
    b.build().expect("HTTP client")
}

async fn check(resp: reqwest::Response) -> Result<reqwest::Response, Error> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status().as_u16();
    let retry_after = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
    let body = resp.json::<proto::ErrorBody>().await.ok();
    Err(Error::Status { status, body, retry_after })
}

fn trim(base: &str) -> &str {
    base.trim_end_matches('/')
}

/// One ping: request sent → response headers. Returns (ms, on-net).
pub async fn ping(client: &reqwest::Client, base: &str, test: Option<&str>) -> Result<(f64, bool), Error> {
    let url = match test {
        Some(t) => format!("{}/v1/ping?test={t}", trim(base)),
        None => format!("{}/v1/ping", trim(base)),
    };
    let t0 = Instant::now();
    let resp = check(client.get(url).send().await?).await?;
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let on_net = resp.headers().get(proto::HEADER_ON_NET).is_some();
    Ok((ms, on_net))
}

pub async fn info(base: &str) -> Result<proto::Info, Error> {
    let c = http_client(base);
    Ok(check(c.get(format!("{}/v1/info", trim(base))).send().await?).await?.json().await?)
}

// ── Server list and selection ───────────────────────────────────────────────

/// Verify an envelope (JSON text) with the pinned keys.
pub fn verify_list(json: &str, min_serial: u64) -> Result<ServerList, Error> {
    let env: Envelope = serde_json::from_str(json).map_err(|e| Error::Protocol(format!("server list: {e}")))?;
    envelope::verify(&env, &envelope::pinned_keys(), OffsetDateTime::now_utc(), min_serial).map_err(Error::List)
}

/// Fetch and verify a server list; returns it and the envelope text (to cache).
pub async fn fetch_list(url: &str, min_serial: u64) -> Result<(ServerList, String), Error> {
    let c = http_client(url);
    let text = check(c.get(url).timeout(Duration::from_secs(5)).send().await?).await?.text().await?;
    let list = verify_list(&text, min_serial)?;
    Ok((list, text))
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub server: ServerEntry,
    /// Minimum RTT over the probe pings (ms).
    pub rtt_ms: f64,
    pub on_net: bool,
}

/// Probe every active server (PROTOCOL §7): a warm-up ping, then `pings`
/// more; score = minimum. Sorted best first; failures are left out.
pub async fn probe_servers(list: &ServerList, pings: u32) -> Vec<Candidate> {
    let probes = list.servers.iter().enumerate().filter(|(_, s)| s.status == ServerStatus::Active).map(|(i, s)| {
        let s = s.clone();
        async move {
            let r = tokio::time::timeout(Duration::from_secs(2 + pings as u64), async {
                let c = http_client(&s.url);
                let (_, mut on_net) = ping(&c, &s.url, None).await?;
                let mut best = f64::MAX;
                for _ in 0..pings.max(1) {
                    let (ms, on) = ping(&c, &s.url, None).await?;
                    best = best.min(ms);
                    on_net |= on;
                }
                Ok::<_, Error>((best, on_net))
            })
            .await;
            match r {
                Ok(Ok((rtt_ms, on_net))) => Some((i, Candidate { server: s, rtt_ms, on_net })),
                _ => None,
            }
        }
    });
    let mut out: Vec<(usize, Candidate)> = futures_util::future::join_all(probes).await.into_iter().flatten().collect();
    // Lowest RTT; within 1 ms the earlier list entry wins.
    out.sort_by(
        |(ia, a), (ib, b)| {
            if (a.rtt_ms - b.rtt_ms).abs() < 1.0 {
                ia.cmp(ib)
            } else {
                a.rtt_ms.total_cmp(&b.rtt_ms)
            }
        },
    );
    out.into_iter().map(|(_, c)| c).collect()
}

// ── A test ──────────────────────────────────────────────────────────────────

async fn idle_latency(base: &str, test: &str, opts: &Options, on: &(dyn Fn(Event) + Sync)) -> Result<Vec<f64>, Error> {
    let c = http_client(base);
    ping(&c, base, Some(test)).await?;
    let mut v = Vec::new();
    for i in 0..opts.idle_pings {
        if i > 0 {
            tokio::time::sleep(opts.idle_ping_gap).await;
        }
        let (ms, _) = ping(&c, base, Some(test)).await?;
        on(Event::Latency(ms));
        v.push(ms);
    }
    Ok(v)
}

/// Loaded-latency pinger on its own connection: (send instant, rtt ms).
fn spawn_pinger(
    client: reqwest::Client,
    base: String,
    test: String,
    every: Duration,
    stop: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<Vec<(Instant, f64)>> {
    tokio::spawn(async move {
        let mut out = Vec::new();
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while !stop.load(Ordering::Acquire) {
            tick.tick().await;
            let at = Instant::now();
            if let Ok(Ok((ms, _))) =
                tokio::time::timeout(Duration::from_secs(5), ping(&client, &base, Some(&test))).await
            {
                out.push((at, ms));
            }
        }
        out
    })
}

struct PhaseOutcome {
    /// (ms since first byte, cumulative bytes), client side.
    samples: Vec<(f64, u64)>,
    total: u64,
    truncated: bool,
    loaded: Vec<f64>,
}

#[doc(hidden)]
pub struct Shared {
    bytes: AtomicU64,
    first: OnceLock<Instant>,
    stop: AtomicBool,
    ended_early: AtomicBool,
}

/// Run one throughput phase. `worker` is spawned once per stream.
#[allow(clippy::too_many_arguments)]
async fn phase<F, Fut>(
    base: &str,
    test: &str,
    opts: &Options,
    which: Phase,
    grace: Duration,
    on: &(dyn Fn(Event) + Sync),
    worker: F,
) -> Result<PhaseOutcome, Error>
where
    F: Fn(reqwest::Client, Arc<Shared>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    on(Event::Phase(which));
    let shared = Arc::new(Shared {
        bytes: AtomicU64::new(0),
        first: OnceLock::new(),
        stop: AtomicBool::new(false),
        ended_early: AtomicBool::new(false),
    });
    // The pinger's connection is opened (and warmed) before load starts.
    let pc = http_client(base);
    ping(&pc, base, Some(test)).await?;
    let pinger_stop = Arc::new(AtomicBool::new(false));

    let mut handles = Vec::new();
    for _ in 0..opts.connections.max(1) {
        let c = http_client(base);
        for _ in 0..opts.streams_per_connection.max(1) {
            handles.push(tokio::spawn(worker(c.clone(), shared.clone())));
        }
    }
    let pinger = spawn_pinger(pc, base.to_string(), test.to_string(), opts.loaded_ping_interval, pinger_stop.clone());

    let started = Instant::now();
    let mut raw: Vec<(Instant, u64)> = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut truncated = false;
    let stop_all = |handles: &[tokio::task::JoinHandle<()>]| {
        shared.stop.store(true, Ordering::Release);
        pinger_stop.store(true, Ordering::Release);
        for h in handles {
            h.abort();
        }
    };
    loop {
        tick.tick().await;
        let now = Instant::now();
        let b = shared.bytes.load(Ordering::Acquire);
        raw.push((now, b));
        if let Some(&(t1, b1)) = raw.iter().rev().find(|(t, _)| now.duration_since(*t) >= Duration::from_secs(1)) {
            on(Event::Rate(which, (b - b1) as f64 * 8.0 / now.duration_since(t1).as_secs_f64() / 1e6));
        }
        match shared.first.get() {
            Some(&fb) if now >= fb + opts.warmup + opts.duration + grace => break,
            None if now.duration_since(started) > Duration::from_secs(10) => {
                stop_all(&handles);
                return Err(Error::Protocol("no data within 10 s".into()));
            }
            _ => {}
        }
        if handles.iter().all(|h| h.is_finished()) {
            truncated = true;
            break;
        }
    }
    stop_all(&handles);
    let pings = pinger.await.unwrap_or_default();
    let fb = *shared.first.get().ok_or_else(|| {
        Error::Protocol(if shared.ended_early.load(Ordering::Acquire) {
            "the test ended before any data".into()
        } else {
            "no data".into()
        })
    })?;
    let win_start = fb + opts.warmup;
    let win_end = fb + opts.warmup + opts.duration;
    let mut samples = vec![(0.0, 0u64)];
    samples.extend(raw.iter().filter(|(t, _)| *t > fb).map(|(t, b)| (t.duration_since(fb).as_secs_f64() * 1000.0, *b)));
    let loaded = pings.into_iter().filter(|(at, _)| *at >= win_start && *at < win_end).map(|(_, ms)| ms).collect();
    Ok(PhaseOutcome { samples, total: shared.bytes.load(Ordering::Acquire), truncated, loaded })
}

async fn download_worker(c: reqwest::Client, url: String, sh: Arc<Shared>) {
    while !sh.stop.load(Ordering::Acquire) {
        let Ok(mut resp) = c.get(&url).send().await else { return };
        if !resp.status().is_success() {
            if resp.status().as_u16() == 410 {
                sh.ended_early.store(true, Ordering::Release);
            }
            return;
        }
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    sh.first.get_or_init(Instant::now);
                    sh.bytes.fetch_add(chunk.len() as u64, Ordering::AcqRel);
                }
                Ok(None) => break,
                Err(_) => return,
            }
        }
    }
}

async fn upload_worker(c: reqwest::Client, url: String, body: Bytes, sh: Arc<Shared>) {
    const PIECE: usize = 64 << 10;
    while !sh.stop.load(Ordering::Acquire) {
        // Pieces are counted as the HTTP stack pulls them: the client-side
        // fallback figure. The server's count is the one reported.
        let pieces: Vec<Bytes> =
            (0..body.len()).step_by(PIECE).map(|i| body.slice(i..(i + PIECE).min(body.len()))).collect();
        let sh2 = sh.clone();
        let stream = futures_util::stream::iter(pieces.into_iter().map(move |p| {
            sh2.first.get_or_init(Instant::now);
            sh2.bytes.fetch_add(p.len() as u64, Ordering::AcqRel);
            Ok::<_, std::io::Error>(p)
        }));
        let req = c
            .post(&url)
            .header("content-type", "application/octet-stream")
            .header("content-length", body.len())
            .body(reqwest::Body::wrap_stream(stream));
        match req.send().await {
            Ok(r) if r.status().is_success() => {
                let _ = r.bytes().await;
            }
            Ok(r) => {
                if matches!(r.status().as_u16(), 410 | 413) {
                    sh.ended_early.store(true, Ordering::Release);
                }
                return;
            }
            Err(_) => return,
        }
    }
}

/// Run a whole test against one server (PROTOCOL §4.1 steps 2–6).
pub async fn run(base: &str, opts: &Options, on: &(dyn Fn(Event) + Sync)) -> Result<TestResult, Error> {
    let base = trim(base).to_string();
    let started_at = OffsetDateTime::now_utc().format(&Rfc3339).unwrap_or_default();
    let ctl = http_client(&base);
    let info: proto::Info = check(ctl.get(format!("{base}/v1/info")).send().await?).await?.json().await?;
    let created: proto::TestCreated = check(
        ctl.post(format!("{base}/v1/tests"))
            .json(&proto::CreateTest { client: Some(opts.client_name.clone()) })
            .send()
            .await?,
    )
    .await?
    .json()
    .await?;
    let result = run_inner(&base, &created, opts, on, &ctl).await;
    // Always free the slot, whatever happened (PROTOCOL §2.3).
    let _ = ctl.delete(format!("{base}/v1/tests/{}", created.id)).send().await;
    let (latency, download, upload) = result?;
    Ok(TestResult {
        protocol: proto::PROTOCOL_VERSION,
        client: opts.client_name.clone(),
        server: proto::ResultServer { id: info.server.id, url: base, on_net: info.client.on_net },
        started_at,
        latency,
        download,
        upload,
    })
}

type Measured = (proto::LatencyResult, Option<proto::ThroughputStats>, Option<proto::ThroughputStats>);

async fn run_inner(
    base: &str,
    created: &proto::TestCreated,
    opts: &Options,
    on: &(dyn Fn(Event) + Sync),
    ctl: &reqwest::Client,
) -> Result<Measured, Error> {
    let id = created.id.as_str();
    let mut opts = opts.clone();
    let max_streams = created.limits.max_streams.max(1);
    if opts.connections * opts.streams_per_connection > max_streams {
        opts.connections = opts.connections.clamp(1, max_streams);
        opts.streams_per_connection = (max_streams / opts.connections).max(1);
    }
    let streams = opts.connections * opts.streams_per_connection;
    on(Event::Phase(Phase::Latency));
    let idle = idle_latency(base, id, &opts, on).await?;
    let warm_ms = opts.warmup.as_secs_f64() * 1000.0;
    let dur_ms = opts.duration.as_secs_f64() * 1000.0;
    let window = Window::v1(0.0, warm_ms, dur_ms);

    let mut download = None;
    let mut loaded_down = None;
    if opts.download {
        let bytes = opts.download_request_bytes.min(created.limits.max_download_request_bytes);
        let url = format!("{base}/v1/download?test={id}&bytes={bytes}");
        let out = phase(base, id, &opts, Phase::Download, Duration::ZERO, on, move |c, sh| {
            download_worker(c, url.clone(), sh)
        })
        .await?;
        download =
            stats::throughput(&out.samples, window, out.total, streams, out.truncated, MeasurementSource::Client);
        loaded_down = stats::latency(&out.loaded);
    }

    let mut upload = None;
    let mut loaded_up = None;
    if opts.upload {
        let size = opts.upload_request_bytes.min(created.limits.max_upload_request_bytes as usize).max(1);
        let mut buf = vec![0u8; size];
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed).expect("OS RNG");
        Xoshiro256pp::from_seed(seed).fill(&mut buf);
        let body = Bytes::from(buf);
        let url = format!("{base}/v1/upload?test={id}");
        // Keep sending a little past the window so the server's window is full too.
        let out = phase(base, id, &opts, Phase::Upload, Duration::from_millis(500), on, move |c, sh| {
            upload_worker(c, url.clone(), body.clone(), sh)
        })
        .await?;
        loaded_up = stats::latency(&out.loaded);
        // The server's count is authoritative (PROTOCOL §4.4).
        let report: Option<proto::TestReport> = match ctl.get(format!("{base}/v1/tests/{id}")).send().await {
            Ok(r) if r.status().is_success() => r.json().await.ok(),
            _ => None,
        };
        upload = match report {
            Some(r) if !r.up.samples.is_empty() => {
                let mut s = vec![(0.0, 0u64)];
                s.extend(r.up.samples.iter().map(|&(t, b)| (t as f64, b)));
                stats::throughput(&s, window, r.up.bytes, streams, out.truncated, MeasurementSource::Server)
            }
            _ => stats::throughput(&out.samples, window, out.total, streams, out.truncated, MeasurementSource::Client),
        };
    }
    Ok((proto::LatencyResult { idle: stats::latency(&idle), loaded_down, loaded_up }, download, upload))
}
