//! The measurement method of PROTOCOL §4, in the browser.
//!
//! One difference from the native client, stated rather than hidden: a
//! browser multiplexes every same-origin fetch onto one HTTP/2 connection, so
//! the loaded-latency pings share the connection the load is on (§4.5 asks
//! for a separate one). They still see the path's queueing, plus the
//! connection's own.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use entropy_speedtest_proto as proto;
use entropy_speedtest_proto::stats::{self, Window};
use entropy_speedtest_proto::{LatencyStats, MeasurementSource, ThroughputStats};
use leptos::prelude::*;
use wasm_bindgen::JsValue;
use web_sys::AbortController;

use crate::net::{self, Fail};

pub const STREAMS: u32 = 16;
const DOWNLOAD_BYTES: u64 = 32 << 20;
const UPLOAD_BYTES: usize = 8 << 20;
const WARMUP_MS: f64 = 2_000.0;
const MEASURE_MS: f64 = 10_000.0;
const IDLE_PINGS: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Ready,
    Latency,
    Download,
    Upload,
    Done,
}

/// Everything the page shows, as signals the measurement writes to.
#[derive(Clone, Copy)]
pub struct Run {
    pub phase: RwSignal<Phase>,
    pub fail: RwSignal<Option<Fail>>,
    /// The live 1 s rate (Mbit/s) during a throughput phase, or the last ping (ms).
    pub live: RwSignal<Option<f64>>,
    pub idle: RwSignal<Option<LatencyStats>>,
    pub loaded_down: RwSignal<Option<LatencyStats>>,
    pub loaded_up: RwSignal<Option<LatencyStats>>,
    pub download: RwSignal<Option<ThroughputStats>>,
    pub upload: RwSignal<Option<ThroughputStats>>,
    pub info: RwSignal<Option<proto::Info>>,
}

impl Run {
    pub fn new() -> Self {
        Self {
            phase: RwSignal::new(Phase::Ready),
            fail: RwSignal::new(None),
            live: RwSignal::new(None),
            idle: RwSignal::new(None),
            loaded_down: RwSignal::new(None),
            loaded_up: RwSignal::new(None),
            download: RwSignal::new(None),
            upload: RwSignal::new(None),
            info: RwSignal::new(None),
        }
    }

    pub fn running(&self) -> bool {
        matches!(self.phase.get(), Phase::Latency | Phase::Download | Phase::Upload)
    }

    fn reset(&self) {
        self.fail.set(None);
        self.live.set(None);
        self.idle.set(None);
        self.loaded_down.set(None);
        self.loaded_up.set(None);
        self.download.set(None);
        self.upload.set(None);
    }

    /// Load `/v1/info` (server name, on-net) without starting a test.
    pub fn load_info(self) {
        leptos::task::spawn_local(async move {
            if let Ok(r) = net::send("GET", "/v1/info", None, None).await {
                if let Ok(i) = net::json::<proto::Info>(&r).await {
                    self.info.set(Some(i));
                }
            }
        });
    }

    pub fn start(self) {
        if self.running() {
            return;
        }
        self.reset();
        self.phase.set(Phase::Latency);
        leptos::task::spawn_local(async move {
            match self.test().await {
                Ok(()) => self.phase.set(Phase::Done),
                Err(f) => {
                    self.fail.set(Some(f));
                    self.phase.set(Phase::Ready);
                }
            }
            self.live.set(None);
        });
    }

    async fn test(self) -> Result<(), Fail> {
        let info: proto::Info = net::json(&net::send("GET", "/v1/info", None, None).await?).await?;
        self.info.set(Some(info));
        let body = JsValue::from_str(r#"{"client":"entropy-speedtest-web/0.1.0"}"#);
        let created: proto::TestCreated = net::json(&net::send("POST", "/v1/tests", Some(&body), None).await?).await?;
        let id = created.id.clone();
        let r = self.phases(&created).await;
        // Always free the slot (PROTOCOL §2.3).
        let _ = net::send("DELETE", &format!("/v1/tests/{id}"), None, None).await;
        r
    }

    async fn phases(self, created: &proto::TestCreated) -> Result<(), Fail> {
        let id = created.id.as_str();
        let streams = STREAMS.min(created.limits.max_streams.max(1));

        // Idle latency (§4.2): one warm-up, then 20, 50 ms apart.
        ping(id).await?;
        let mut idle = Vec::with_capacity(IDLE_PINGS);
        for i in 0..IDLE_PINGS {
            if i > 0 {
                net::sleep(50.0).await;
            }
            let ms = ping(id).await?;
            self.live.set(Some(ms));
            idle.push(ms);
        }
        self.idle.set(stats::latency(&idle));
        let window = Window::v1(0.0, WARMUP_MS, MEASURE_MS);

        // Download (§4.3).
        self.phase.set(Phase::Download);
        self.live.set(None);
        let bytes = DOWNLOAD_BYTES.min(created.limits.max_download_request_bytes);
        let url = format!("/v1/download?test={id}&bytes={bytes}");
        let load = Load::new();
        for _ in 0..streams {
            let (load, url) = (load.clone(), url.clone());
            leptos::task::spawn_local(async move { load.download_stream(&url).await });
        }
        let out = load.run(self, id, 0.0, None).await?;
        self.download.set(stats::throughput(
            &out.samples,
            window,
            out.total as u64,
            streams,
            out.truncated,
            MeasurementSource::Client,
        ));
        self.loaded_down.set(stats::latency(&out.pings));

        // Upload (§4.4): the server's samples are the measurement.
        self.phase.set(Phase::Upload);
        self.live.set(None);
        let size = UPLOAD_BYTES.min(created.limits.max_upload_request_bytes as usize).max(1);
        let blob: JsValue = net::random_blob(size)?.into();
        let url = format!("/v1/upload?test={id}");
        let load = Load::new();
        for _ in 0..streams {
            let (load, url, blob) = (load.clone(), url.clone(), blob.clone());
            leptos::task::spawn_local(async move { load.upload_stream(&url, &blob, size as f64).await });
        }
        // The page cannot see bytes leave the socket, so the live figure and
        // the first-byte clock come from the server's report.
        let out = load.run(self, id, 500.0, Some(format!("/v1/tests/{id}"))).await?;
        self.loaded_up.set(stats::latency(&out.pings));
        let rep = report(&format!("/v1/tests/{id}")).await;
        let up = match rep {
            Some(r) if !r.up.samples.is_empty() => {
                let mut s = vec![(0.0, 0u64)];
                s.extend(r.up.samples.iter().map(|&(t, b)| (t as f64, b)));
                stats::throughput(&s, window, r.up.bytes, streams, out.truncated, MeasurementSource::Server)
            }
            _ => None,
        };
        self.upload.set(up);
        Ok(())
    }
}

impl Default for Run {
    fn default() -> Self {
        Self::new()
    }
}

async fn ping(id: &str) -> Result<f64, Fail> {
    let t0 = net::now();
    net::send("GET", &format!("/v1/ping?test={id}"), None, None).await?;
    Ok(net::now() - t0)
}

async fn report(url: &str) -> Option<proto::TestReport> {
    let r = net::send("GET", url, None, None).await.ok()?;
    net::json(&r).await.ok()
}

struct Outcome {
    samples: Vec<(f64, u64)>,
    total: f64,
    truncated: bool,
    pings: Vec<f64>,
}

/// One throughput phase's shared state.
#[derive(Clone)]
struct Load {
    bytes: Rc<Cell<f64>>,
    first: Rc<Cell<Option<f64>>>,
    stop: Rc<Cell<bool>>,
    active: Rc<Cell<u32>>,
    ctrl: Rc<AbortController>,
}

impl Load {
    fn new() -> Self {
        Self {
            bytes: Rc::new(Cell::new(0.0)),
            first: Rc::new(Cell::new(None)),
            stop: Rc::new(Cell::new(false)),
            active: Rc::new(Cell::new(0)),
            ctrl: Rc::new(AbortController::new().expect("AbortController")),
        }
    }

    async fn download_stream(&self, url: &str) {
        self.active.set(self.active.get() + 1);
        while !self.stop.get() {
            let Ok(resp) = net::send("GET", url, None, Some(&self.ctrl.signal())).await else { break };
            let me = self.clone();
            net::drain(resp, move |n| {
                if me.first.get().is_none() {
                    me.first.set(Some(net::now()));
                }
                me.bytes.set(me.bytes.get() + n);
            })
            .await;
        }
        self.active.set(self.active.get() - 1);
    }

    async fn upload_stream(&self, url: &str, blob: &JsValue, size: f64) {
        self.active.set(self.active.get() + 1);
        while !self.stop.get() {
            match net::send("POST", url, Some(blob), Some(&self.ctrl.signal())).await {
                Ok(_) => self.bytes.set(self.bytes.get() + size),
                // A browser-side hiccup (e.g. Chrome's ERR_INSUFFICIENT_RESOURCES
                // at multi-gigabit rates): keep the stream, briefly back off.
                Err(Fail::Net(_)) if !self.stop.get() => net::sleep(50.0).await,
                Err(_) => break,
            }
        }
        self.active.set(self.active.get() - 1);
    }

    /// Sample every 100 ms until first byte + warm-up + measure (+ grace);
    /// ping every 100 ms alongside; then abort everything. With `report_url`
    /// (upload) the count and the first-byte clock are the server's, read
    /// every 500 ms.
    async fn run(&self, run: Run, id: &str, grace_ms: f64, report_url: Option<String>) -> Result<Outcome, Fail> {
        let pings: Rc<RefCell<Vec<(f64, f64)>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let (pings, stop, id) = (pings.clone(), self.stop.clone(), id.to_string());
            leptos::task::spawn_local(async move {
                while !stop.get() {
                    let at = net::now();
                    if let Ok(ms) = ping(&id).await {
                        pings.borrow_mut().push((at, ms));
                    }
                    net::sleep(100.0 - (net::now() - at)).await;
                }
            });
        }
        let started = net::now();
        let mut raw: Vec<(f64, f64)> = Vec::new();
        let mut server_count = 0.0;
        let mut truncated = false;
        let mut tick = 0u32;
        loop {
            net::sleep(100.0).await;
            let now = net::now();
            tick += 1;
            let b = match &report_url {
                None => self.bytes.get(),
                Some(url) => {
                    if tick % 5 == 0 {
                        if let Some(r) = report(url).await {
                            server_count = r.up.bytes as f64;
                            if server_count > 0.0 && self.first.get().is_none() {
                                self.first.set(Some(now));
                            }
                        }
                    }
                    server_count
                }
            };
            raw.push((now, b));
            if let Some(&(t1, b1)) = raw.iter().rev().find(|(t, _)| now - t >= 1000.0) {
                run.live.set(Some((b - b1) * 8.0 / (now - t1) / 1000.0));
            }
            match self.first.get() {
                Some(fb) if now >= fb + WARMUP_MS + MEASURE_MS + grace_ms => break,
                None if now - started > 10_000.0 => {
                    self.halt();
                    return Err(Fail::Net("no data within 10 s".into()));
                }
                _ => {}
            }
            if self.active.get() == 0 && now - started > 500.0 {
                truncated = true;
                break;
            }
        }
        self.halt();
        let fb = self.first.get().ok_or_else(|| Fail::Net("no data".into()))?;
        let mut samples = vec![(0.0, 0u64)];
        samples.extend(raw.iter().filter(|(t, _)| *t > fb).map(|&(t, b)| (t - fb, b as u64)));
        let (ws, we) = (fb + WARMUP_MS, fb + WARMUP_MS + MEASURE_MS);
        let pings = pings.borrow().iter().filter(|(at, _)| *at >= ws && *at < we).map(|&(_, ms)| ms).collect();
        Ok(Outcome { samples, total: self.bytes.get(), truncated, pings })
    }

    fn halt(&self) {
        self.stop.set(true);
        self.ctrl.abort();
    }
}
