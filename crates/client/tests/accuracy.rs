//! Throughput accuracy against loopback benchmarks.
//!
//! (a) Shaped: the server paces every byte to a known rate; the client's
//!     figures must land within 5 % of it, both directions.
//! (b) Unshaped: the client's mean must agree with an independent, naive
//!     measurement of the same loopback path (16 parallel plain downloads,
//!     total bytes / wall time) to within 25 % — loopback in a debug build
//!     is noisy, so this guards against gross errors (double counting,
//!     wrong windows, unit slips), while (a) is the precise check.

mod common;

use std::time::{Duration, Instant};

use common::*;
use entropy_speedtest::protocol::MeasurementSource;
use entropy_speedtest::Options;

fn quick() -> Options {
    Options { warmup: Duration::from_secs(1), duration: Duration::from_secs(4), idle_pings: 5, ..Options::default() }
}

/// One at a time: concurrent loopback tests would compete for the CPU.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn within(actual: f64, expected: f64, tol: f64) -> bool {
    (actual - expected).abs() <= expected * tol
}

async fn shaped(mbps: f64) {
    let _g = SERIAL.lock().await;
    let mut cfg = exempt_cfg();
    cfg.shape_mbps = mbps;
    let s = start(cfg).await;
    let r = entropy_speedtest::run(&s.url, &quick(), &|_| {}).await.unwrap();
    let d = r.download.unwrap();
    let u = r.upload.unwrap();
    eprintln!(
        "shaped {mbps}: down p90 {} p50 {} mean {}; up p90 {} p50 {} mean {}",
        d.mbps_p90, d.mbps_p50, d.mbps_mean, u.mbps_p90, u.mbps_p50, u.mbps_mean
    );
    for (what, v) in [
        ("down p50", d.mbps_p50),
        ("down mean", d.mbps_mean),
        ("down p90", d.mbps_p90),
        ("up p50", u.mbps_p50),
        ("up mean", u.mbps_mean),
        ("up p90", u.mbps_p90),
    ] {
        assert!(within(v, mbps, 0.05), "{what} = {v}, expected {mbps} ± 5 %");
    }
    assert_eq!(u.source, MeasurementSource::Server);
    assert!(!d.truncated && !u.truncated);
    assert_eq!(d.duration_ms, 4000);
    let idle = r.latency.idle.unwrap();
    assert!(idle.median_ms < 50.0);
    assert!(r.latency.loaded_down.unwrap().samples > 10);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shaped_200_mbps() {
    shaped(200.0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shaped_800_mbps() {
    shaped(800.0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unshaped_matches_a_naive_benchmark() {
    let _g = SERIAL.lock().await;
    let mut cfg = exempt_cfg();
    cfg.limits.max_bytes_down = 1 << 40;
    cfg.global.daily_egress_bytes = 0;
    let s = start(cfg).await;

    // Reference: 16 streams over 4 connections, fixed bytes, total / wall time.
    let c = http();
    let id = create_id(&c, &s.url).await;
    let clients: Vec<reqwest::Client> = (0..4).map(|_| entropy_speedtest::http_client(&s.url)).collect();
    let per = 64u64 << 20;
    let t0 = Instant::now();
    let mut tasks = Vec::new();
    for i in 0..16 {
        let c = clients[i % 4].clone();
        let url = format!("{}/v1/download?test={id}&bytes={per}", s.url);
        tasks.push(tokio::spawn(async move {
            let mut r = c.get(url).send().await.unwrap();
            let mut n = 0u64;
            while let Some(ch) = r.chunk().await.unwrap() {
                n += ch.len() as u64;
            }
            n
        }));
    }
    let mut total = 0;
    for t in tasks {
        total += t.await.unwrap();
    }
    let reference = total as f64 * 8.0 / t0.elapsed().as_secs_f64() / 1e6;
    c.delete(format!("{}/v1/tests/{id}", s.url)).send().await.unwrap();

    let opts = Options { upload: false, ..quick() };
    let r = entropy_speedtest::run(&s.url, &opts, &|_| {}).await.unwrap();
    let d = r.download.unwrap();
    eprintln!("reference {reference:.0} Mbit/s; client mean {} p50 {} p90 {}", d.mbps_mean, d.mbps_p50, d.mbps_p90);
    assert!(within(d.mbps_mean, reference, 0.25), "client mean {} vs reference {reference}", d.mbps_mean);
}
