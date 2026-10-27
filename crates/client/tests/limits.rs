//! Abuse and cost controls (PROTOCOL §3), end to end over HTTP/2.

mod common;

use std::time::Duration;

use common::*;
use entropy_speedtestd::Config;

fn retry_after(r: &reqwest::Response) -> u64 {
    r.headers().get("retry-after").expect("Retry-After").to_str().unwrap().parse().unwrap()
}

async fn error_code(r: reqwest::Response) -> String {
    r.json::<serde_json::Value>().await.unwrap()["error"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn ping_rate_per_address() {
    let mut cfg = Config::default();
    cfg.rate.pings_per_second = 1.0;
    cfg.rate.pings_burst = 5.0;
    let s = start(cfg).await;
    let c = http();
    for _ in 0..5 {
        let r = c.get(format!("{}/v1/ping", s.url)).send().await.unwrap();
        assert_eq!(r.status(), 204);
        assert_eq!(r.headers()["speedtest-server"], "test");
        assert_eq!(r.headers()["access-control-allow-origin"], "*");
    }
    let r = c.get(format!("{}/v1/ping", s.url)).send().await.unwrap();
    assert_eq!(r.status(), 429);
    assert!(retry_after(&r) >= 1);
    assert_eq!(error_code(r).await, "rate_limited");
}

#[tokio::test]
async fn one_concurrent_test_per_address_and_hourly_rate() {
    let mut cfg = Config::default();
    cfg.rate.tests_burst = 2.0;
    cfg.rate.tests_per_hour = 1.0;
    cfg.global.max_concurrent_tests = 10;
    let s = start(cfg).await;
    let c = http();
    let id = create_id(&c, &s.url).await;
    // A second at once: the per-address concurrency cap.
    let r = create(&c, &s.url).await;
    assert_eq!(r.status(), 429);
    assert!(retry_after(&r) >= 1);
    assert_eq!(error_code(r).await, "rate_limited");
    // Ending the first frees the slot; the burst allows one more.
    assert_eq!(c.delete(format!("{}/v1/tests/{id}", s.url)).send().await.unwrap().status(), 204);
    let id = create_id(&c, &s.url).await;
    c.delete(format!("{}/v1/tests/{id}", s.url)).send().await.unwrap();
    // The third inside the hour: refused until a token refills (1/hour).
    let r = create(&c, &s.url).await;
    assert_eq!(r.status(), 429);
    let wait = retry_after(&r);
    assert!(wait > 3000 && wait <= 3600, "{wait}");
}

#[tokio::test]
async fn global_cap_is_503_busy() {
    let mut cfg = exempt_cfg();
    cfg.global.max_concurrent_tests = 1;
    let s = start(cfg).await;
    let c = http();
    let _a = create_id(&c, &s.url).await;
    let r = create(&c, &s.url).await;
    assert_eq!(r.status(), 503);
    assert!(retry_after(&r) >= 1);
    assert_eq!(error_code(r).await, "busy");
}

#[tokio::test]
async fn daily_budget_is_503_until_midnight() {
    let mut cfg = exempt_cfg();
    cfg.global.daily_egress_bytes = (2 << 20) + (512 << 10);
    let s = start(cfg).await;
    let c = http();
    let id = create_id(&c, &s.url).await;
    let r = c.get(format!("{}/v1/download?test={id}&bytes={}", s.url, 2 << 20)).send().await.unwrap();
    assert_eq!(r.content_length(), Some(2 << 20));
    assert_eq!(r.bytes().await.unwrap().len(), 2 << 20);
    // What is left is granted, no more.
    let r = c.get(format!("{}/v1/download?test={id}&bytes={}", s.url, 2 << 20)).send().await.unwrap();
    assert_eq!(r.content_length(), Some(512 << 10));
    r.bytes().await.unwrap();
    let r = c.get(format!("{}/v1/download?test={id}&bytes=1", s.url)).send().await.unwrap();
    assert_eq!(r.status(), 503);
    c.delete(format!("{}/v1/tests/{id}", s.url)).send().await.unwrap();
    // A new test is refused for the rest of the UTC day.
    let r = create(&c, &s.url).await;
    assert_eq!(r.status(), 503);
    let wait = retry_after(&r);
    assert!((1..=86_400).contains(&wait));
    assert_eq!(error_code(r).await, "budget_exhausted");
}

#[tokio::test]
async fn per_test_bytes_and_request_caps() {
    let mut cfg = exempt_cfg();
    cfg.limits.max_bytes_down = 1 << 20;
    cfg.limits.max_upload_request_bytes = 1 << 20;
    let s = start(cfg).await;
    let c = http();
    let id = create_id(&c, &s.url).await;
    let r = c.get(format!("{}/v1/download?test={id}&bytes={}", s.url, 4 << 20)).send().await.unwrap();
    assert_eq!(r.content_length(), Some(1 << 20));
    let body = r.bytes().await.unwrap();
    // Incompressible: no byte value dominates.
    let zeros = body.iter().filter(|b| **b == 0).count();
    assert!(zeros < body.len() / 100);
    let r = c.get(format!("{}/v1/download?test={id}&bytes=1", s.url)).send().await.unwrap();
    assert_eq!(r.status(), 410);
    // Downloads spent; uploads still work, within the per-request cap.
    let r = c.post(format!("{}/v1/upload?test={id}", s.url)).body(vec![1u8; 4096]).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<serde_json::Value>().await.unwrap()["bytes"], 4096);
    let r = c.post(format!("{}/v1/upload?test={id}", s.url)).body(vec![1u8; (1 << 20) + 1]).send().await.unwrap();
    assert_eq!(r.status(), 413);
    // Unknown test.
    let r = c.get(format!("{}/v1/download?test=nope&bytes=1", s.url)).send().await.unwrap();
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn cancelled_download_is_refunded_and_streams_are_capped() {
    let mut cfg = exempt_cfg();
    cfg.limits.max_bytes_down = 10 << 20;
    cfg.limits.max_streams = 1;
    cfg.shape_mbps = 80.0; // 10 MB/s, so a 10 MiB body takes about a second
    let s = start(cfg).await;
    let c = http();
    let id = create_id(&c, &s.url).await;
    let mut r = c.get(format!("{}/v1/download?test={id}&bytes={}", s.url, 10 << 20)).send().await.unwrap();
    assert_eq!(r.content_length(), Some(10 << 20));
    let mut got = 0;
    while got < (1 << 20) {
        got += r.chunk().await.unwrap().unwrap().len();
    }
    // One stream per test: a second concurrent transfer is refused.
    let r2 = c.get(format!("{}/v1/download?test={id}&bytes=1", s.url)).send().await.unwrap();
    assert_eq!(r2.status(), 429);
    drop(r); // cancel mid-body
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = c.get(format!("{}/v1/download?test={id}&bytes={}", s.url, 10 << 20)).send().await.unwrap();
    let granted = r.content_length().unwrap();
    assert!(granted >= 7 << 20, "unsent bytes were not refunded: granted {granted}");
}

#[tokio::test]
async fn expired_test_is_410() {
    let mut cfg = exempt_cfg();
    cfg.limits.max_test_duration_ms = 200;
    let s = start(cfg).await;
    let c = http();
    let id = create_id(&c, &s.url).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = c.get(format!("{}/v1/download?test={id}&bytes=1", s.url)).send().await.unwrap();
    assert_eq!(r.status(), 410);
    let rep: serde_json::Value = c.get(format!("{}/v1/tests/{id}", s.url)).send().await.unwrap().json().await.unwrap();
    assert_eq!(rep["state"], "ended");
}

#[tokio::test]
async fn forwarded_for_from_the_proxy_and_on_net() {
    let cfg = Config { on_net: vec!["10.0.0.0/8".parse().unwrap()], ..Config::default() };
    let s = start(cfg).await;
    let c = http();
    let info: serde_json::Value = c
        .get(format!("{}/v1/info", s.url))
        .header("x-forwarded-for", "198.51.100.1, 203.0.113.9")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["client"]["ip"], "203.0.113.9");
    assert_eq!(info["client"]["on_net"], false);
    let r = c.get(format!("{}/v1/ping", s.url)).header("x-forwarded-for", "10.1.2.3").send().await.unwrap();
    assert_eq!(r.headers()["speedtest-on-net"], "1");
    // Per-address limits follow the forwarded address, not the proxy's.
    let a = create(&c, &s.url).await;
    assert_eq!(a.status(), 201);
    let b = c.post(format!("{}/v1/tests", s.url)).header("x-forwarded-for", "203.0.113.50").send().await.unwrap();
    assert_eq!(b.status(), 201);
}

#[tokio::test]
async fn cors_preflight() {
    let s = start(Config::default()).await;
    let c = http();
    let r = c.request(reqwest::Method::OPTIONS, format!("{}/v1/upload?test=x", s.url)).send().await.unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(r.headers()["access-control-allow-origin"], "*");
    assert_eq!(r.headers()["access-control-max-age"], "86400");
}
