//! The HTTP surface (PROTOCOL §2).

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Instant, SystemTime};

use axum::body::Body;
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::{Bytes, BytesMut};
use entropy_speedtest_proto as proto;
use entropy_speedtest_proto::payload::Xoshiro256pp;
use http_body::Frame;
use http_body_util::BodyExt;
use serde::Deserialize;

use crate::state::{App, CreateError, Dir, Test};

const CHUNK: usize = 64 * 1024;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/ping", get(ping))
        .route("/v1/info", get(info))
        .route("/v1/servers", get(servers))
        .route("/v1/tests", post(create_test))
        .route("/v1/tests/{id}", get(report).delete(delete_test))
        .route("/v1/download", get(download))
        .route("/v1/upload", post(upload))
        .fallback(static_file)
        .layer(middleware::from_fn(cors))
        .with_state(app)
}

// ── Plumbing ────────────────────────────────────────────────────────────────

fn caller(app: &App, peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
    let xff = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok());
    crate::net::client_ip(peer.ip(), xff, &app.cfg.trusted_proxies)
}

pub fn error(status: StatusCode, code: &str, detail: impl Into<String>, retry_after: Option<u64>) -> Response {
    let body = proto::ErrorBody { error: code.into(), detail: detail.into(), retry_after_s: retry_after };
    let mut r = (status, Json(body)).into_response();
    if let Some(s) = retry_after {
        r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(s));
    }
    r
}

fn rate_limited(wait: u64) -> Response {
    error(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "too many requests from this address", Some(wait))
}

async fn cors(req: Request, next: Next) -> Response {
    let is_api = req.uri().path().starts_with("/v1/");
    if req.method() == Method::OPTIONS {
        let mut r = StatusCode::NO_CONTENT.into_response();
        let h = r.headers_mut();
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
        h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, POST, DELETE, OPTIONS"));
        h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("content-type"));
        h.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("86400"));
        return r;
    }
    let mut r = next.run(req).await;
    if is_api {
        let h = r.headers_mut();
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
        h.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("speedtest-server, speedtest-on-net, retry-after, content-length"),
        );
        h.insert("timing-allow-origin", HeaderValue::from_static("*"));
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    r
}

fn identity_headers(app: &App, ip: IpAddr, r: &mut Response) {
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&app.cfg.server_id) {
        h.insert(proto::HEADER_SERVER, v);
    }
    if app.on_net(ip) {
        h.insert(proto::HEADER_ON_NET, HeaderValue::from_static("1"));
    }
}

// ── Probes ──────────────────────────────────────────────────────────────────

async fn ping(State(app): State<Arc<App>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    let ip = caller(&app, peer, &headers);
    if let Err(wait) = app.take_ping(ip) {
        return rate_limited(wait);
    }
    let mut r = StatusCode::NO_CONTENT.into_response();
    identity_headers(&app, ip, &mut r);
    r
}

async fn info(State(app): State<Arc<App>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    let ip = caller(&app, peer, &headers);
    if let Err(wait) = app.take_ping(ip) {
        return rate_limited(wait);
    }
    let body = proto::Info {
        protocol: proto::PROTOCOL_VERSION,
        version: env!("CARGO_PKG_VERSION").into(),
        server: proto::ServerIdentity {
            id: app.cfg.server_id.clone(),
            name: app.cfg.server_name.clone(),
            site: app.cfg.site.clone(),
        },
        client: proto::ClientView { ip: ip.to_string(), on_net: app.on_net(ip) },
        limits: app.cfg.proto_limits(),
    };
    let mut r = Json(body).into_response();
    identity_headers(&app, ip, &mut r);
    r
}

async fn servers(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let ip = caller(&app, peer, &headers);
    if let Err(wait) = app.take_ping(ip) {
        return rate_limited(wait);
    }
    match &app.servers_json {
        Some(b) => ([(header::CONTENT_TYPE, "application/json")], b.clone()).into_response(),
        None => error(StatusCode::NOT_FOUND, "not_found", "this server publishes no server list", None),
    }
}

// ── Tests ───────────────────────────────────────────────────────────────────

async fn create_test(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let ip = caller(&app, peer, &headers);
    let req: proto::CreateTest = if body.is_empty() {
        proto::CreateTest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => return error(StatusCode::BAD_REQUEST, "bad_request", e.to_string(), None),
        }
    };
    let client: String = req
        .client
        .or_else(|| headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).map(str::to_string))
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    match app.create_test(ip, client) {
        Ok(t) => {
            let body = proto::TestCreated {
                id: t.id.clone(),
                expires_in_ms: app.cfg.limits.max_test_duration_ms,
                limits: app.cfg.proto_limits(),
            };
            let mut r = (StatusCode::CREATED, Json(body)).into_response();
            identity_headers(&app, ip, &mut r);
            r
        }
        Err(CreateError::RateLimited { detail, retry_after }) => {
            error(StatusCode::TOO_MANY_REQUESTS, "rate_limited", detail, Some(retry_after))
        }
        Err(CreateError::Busy { retry_after }) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "busy",
            "the server is running as many tests as it allows; try again shortly",
            Some(retry_after),
        ),
        Err(CreateError::Budget { retry_after }) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "budget_exhausted",
            "today's transfer budget is spent; it resets at 00:00 UTC",
            Some(retry_after),
        ),
    }
}

async fn report(State(app): State<Arc<App>>, Path(id): Path<String>) -> Response {
    let Some(t) = app.find_test(&id) else {
        return error(StatusCode::NOT_FOUND, "unknown_test", "no such test", None);
    };
    let now = Instant::now();
    let first_byte_ms = t.up_first.get().map(|f| f.duration_since(t.created).as_millis() as u64);
    Json(proto::TestReport {
        id: t.id.clone(),
        state: if t.is_active(now) { proto::TestState::Active } else { proto::TestState::Ended },
        age_ms: now.duration_since(t.created).as_millis() as u64,
        down: proto::DownCounters { bytes: t.down_bytes.load(Ordering::Relaxed) },
        up: proto::UpCounters { bytes: t.up_bytes.load(Ordering::Relaxed), first_byte_ms, samples: t.upload_samples() },
    })
    .into_response()
}

async fn delete_test(State(app): State<Arc<App>>, Path(id): Path<String>) -> Response {
    if let Some(t) = app.find_test(&id) {
        app.end_test(&t, "deleted");
    }
    StatusCode::NO_CONTENT.into_response()
}

/// A live test for a transfer, with a stream slot taken; the guard gives it back.
#[allow(clippy::result_large_err)] // the error is the response itself
fn transfer_test(app: &Arc<App>, id: &str) -> Result<StreamGuard, Response> {
    let Some(t) = app.find_test(id) else {
        return Err(error(StatusCode::NOT_FOUND, "unknown_test", "no such test", None));
    };
    if !t.is_active(Instant::now()) {
        app.end_test(&t, "expired");
        return Err(error(StatusCode::GONE, "test_ended", "the test has ended", None));
    }
    let n = t.streams.fetch_add(1, Ordering::AcqRel) + 1;
    let guard = StreamGuard { test: t };
    if n > app.cfg.limits.max_streams {
        return Err(error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!("at most {} concurrent transfers per test", app.cfg.limits.max_streams),
            Some(1),
        ));
    }
    Ok(guard)
}

struct StreamGuard {
    test: Arc<Test>,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.test.streams.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Deserialize)]
struct TransferQuery {
    test: String,
    bytes: Option<u64>,
}

// ── Download ────────────────────────────────────────────────────────────────

async fn download(State(app): State<Arc<App>>, Query(q): Query<TransferQuery>) -> Response {
    let guard = match transfer_test(&app, &q.test) {
        Ok(g) => g,
        Err(r) => return r,
    };
    let t = guard.test.clone();
    let want =
        q.bytes.unwrap_or(app.cfg.limits.max_download_request_bytes).min(app.cfg.limits.max_download_request_bytes);
    if want == 0 {
        return error(StatusCode::BAD_REQUEST, "bad_request", "bytes must be > 0", None);
    }
    let from_test = Test::reserve(&t.down_left, want);
    if from_test == 0 {
        // This direction is spent; the test lives on for the other one.
        return error(StatusCode::GONE, "test_ended", "the test's download bytes are spent", None);
    }
    let wall = SystemTime::now();
    let granted = app.budget.reserve(Dir::Egress, from_test, wall);
    if granted < from_test {
        t.down_left.fetch_add(from_test - granted, Ordering::AcqRel);
    }
    if granted == 0 {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "budget_exhausted",
            "today's transfer budget is spent; it resets at 00:00 UTC",
            Some(crate::state::secs_to_midnight(wall)),
        );
    }
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).expect("OS RNG");
    let body =
        DownloadBody { app: app.clone(), guard, remaining: granted, rng: Xoshiro256pp::from_seed(seed), wait: None };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, granted)
        .body(Body::new(body))
        .unwrap()
}

struct DownloadBody {
    app: Arc<App>,
    guard: StreamGuard,
    remaining: u64,
    rng: Xoshiro256pp,
    wait: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl http_body::Body for DownloadBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        let n = (self.remaining as usize).min(CHUNK);
        if let Some(w) = self.wait.as_mut() {
            if w.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.wait = None;
        } else if let Some(shaper) = &self.app.shaper {
            let now = Instant::now();
            let slot = shaper.slot(n, now);
            if slot > now {
                let mut s = Box::pin(tokio::time::sleep_until(slot.into()));
                if s.as_mut().poll(cx).is_pending() {
                    self.wait = Some(s);
                    return Poll::Pending;
                }
            }
        }
        let now = Instant::now();
        if now >= self.guard.test.expires {
            // Past the test's lifetime: cut the stream (the client sees a reset).
            return Poll::Ready(Some(Err(std::io::Error::other("test expired"))));
        }
        let mut buf = BytesMut::zeroed(n);
        self.rng.fill(&mut buf);
        self.remaining -= n as u64;
        self.guard.test.down_bytes.fetch_add(n as u64, Ordering::Relaxed);
        Poll::Ready(Some(Ok(Frame::data(buf.freeze()))))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.remaining)
    }
}

impl Drop for DownloadBody {
    fn drop(&mut self) {
        // What was reserved but never sent goes back to the test and the day.
        if self.remaining > 0 {
            self.guard.test.down_left.fetch_add(self.remaining, Ordering::AcqRel);
            self.app.budget.refund(Dir::Egress, self.remaining);
        }
    }
}

// ── Upload ──────────────────────────────────────────────────────────────────

async fn upload(
    State(app): State<Arc<App>>,
    Query(q): Query<TransferQuery>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let guard = match transfer_test(&app, &q.test) {
        Ok(g) => g,
        Err(r) => return r,
    };
    let t = guard.test.clone();
    let cap = app.cfg.limits.max_upload_request_bytes.min(t.up_left.load(Ordering::Acquire));
    let declared =
        headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|l| l > cap) {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", format!("at most {cap} bytes in this request"), None);
    }
    let mut body = body;
    let mut got: u64 = 0;
    let mut first: Option<Instant> = None;
    let mut last = Instant::now();
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else { break }; // the client went away: keep what arrived
        let Ok(data) = frame.into_data() else { continue };
        let n = data.len() as u64;
        if n == 0 {
            continue;
        }
        if got + n > app.cfg.limits.max_upload_request_bytes || Test::reserve(&t.up_left, n) < n {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "upload over the limit", None);
        }
        let wall = SystemTime::now();
        if app.budget.reserve(Dir::Ingress, n, wall) < n {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "budget_exhausted",
                "today's transfer budget is spent; it resets at 00:00 UTC",
                Some(crate::state::secs_to_midnight(wall)),
            );
        }
        if let Some(shaper) = &app.shaper {
            let now = Instant::now();
            let slot = shaper.slot(n as usize, now);
            if slot > now {
                tokio::time::sleep_until(slot.into()).await;
            }
        }
        let now = Instant::now();
        if now >= t.expires {
            return error(StatusCode::GONE, "test_ended", "the test has ended", None);
        }
        first.get_or_insert(now);
        last = now;
        got += n;
        t.record_upload(n, now);
    }
    let elapsed_us = first.map(|f| last.duration_since(f).as_micros() as u64).unwrap_or(0);
    drop(guard);
    Json(proto::UploadReceipt { bytes: got, elapsed_us }).into_response()
}

// ── The page ────────────────────────────────────────────────────────────────

async fn static_file(State(app): State<Arc<App>>, req: Request) -> Response {
    let Some(web) = &app.web else {
        return error(StatusCode::NOT_FOUND, "not_found", "no such endpoint", None);
    };
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return error(StatusCode::METHOD_NOT_ALLOWED, "bad_request", "method not allowed", None);
    }
    let path = req.uri().path();
    let Some((bytes, mime, immutable)) = web.get(path) else {
        return error(StatusCode::NOT_FOUND, "not_found", "no such page", None);
    };
    let mut r = Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, if immutable { "public, max-age=31536000, immutable" } else { "no-cache" })
        .header("x-content-type-options", "nosniff")
        .header(header::REFERRER_POLICY, "strict-origin-when-cross-origin");
    if mime.starts_with("text/html") {
        let frameable = path.trim_end_matches('/') == "/widget";
        r = r.header("content-security-policy", web.csp(frameable));
    }
    r.body(Body::from(bytes.clone())).unwrap()
}
