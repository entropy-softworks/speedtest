//! fetch, streams and timers, straight on web-sys (same-origin `/v1/...`).

use entropy_speedtest_proto::ErrorBody;
use js_sys::{Promise, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortSignal, ReadableStreamDefaultReader, RequestCache, RequestInit, Response};

/// Why a request failed. `Http` carries the server's error body (PROTOCOL §3).
#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    Http { status: u16, error: String, detail: String, retry_after: Option<u64> },
    Net(String),
}

impl Fail {
    fn js(e: JsValue) -> Self {
        Fail::Net(
            e.as_string()
                .or_else(|| e.dyn_ref::<js_sys::Error>().map(|error| String::from(error.message())))
                .unwrap_or_else(|| "network error".into()),
        )
    }
}

pub fn now() -> f64 {
    web_sys::window().and_then(|w| w.performance()).map(|p| p.now()).unwrap_or(0.0)
}

pub async fn sleep(ms: f64) {
    let p = Promise::new(&mut |res, _| {
        let _ =
            web_sys::window().unwrap().set_timeout_with_callback_and_timeout_and_arguments_0(&res, ms.max(0.0) as i32);
    });
    let _ = JsFuture::from(p).await;
}

/// Send a request; non-2xx comes back as `Fail::Http` with the server's detail.
pub async fn send(
    method: &str,
    url: &str,
    body: Option<&JsValue>,
    signal: Option<&AbortSignal>,
) -> Result<Response, Fail> {
    let init = RequestInit::new();
    init.set_method(method);
    init.set_cache(RequestCache::NoStore);
    if let Some(b) = body {
        init.set_body(b);
    }
    if let Some(s) = signal {
        init.set_signal(Some(s));
    }
    let w = web_sys::window().ok_or_else(|| Fail::Net("no window".into()))?;
    let resp: Response =
        JsFuture::from(w.fetch_with_str_and_init(url, &init)).await.map_err(Fail::js)?.unchecked_into();
    if resp.ok() {
        return Ok(resp);
    }
    let status = resp.status();
    let retry_after = resp.headers().get("retry-after").ok().flatten().and_then(|v| v.parse().ok());
    let text = text(&resp).await.unwrap_or_default();
    let (error, detail) = match serde_json::from_str::<ErrorBody>(&text) {
        Ok(b) => (b.error, b.detail),
        Err(_) => ("http".into(), format!("HTTP {status}")),
    };
    Err(Fail::Http { status, error, detail, retry_after })
}

pub async fn text(resp: &Response) -> Result<String, Fail> {
    let p = resp.text().map_err(Fail::js)?;
    Ok(JsFuture::from(p).await.map_err(Fail::js)?.as_string().unwrap_or_default())
}

pub async fn json<T: serde::de::DeserializeOwned>(resp: &Response) -> Result<T, Fail> {
    let t = text(resp).await?;
    serde_json::from_str(&t).map_err(|e| Fail::Net(format!("bad response: {e}")))
}

/// Read a response body to the end, calling `on_bytes` per chunk. Stops
/// quietly on abort or error.
pub async fn drain(resp: Response, mut on_bytes: impl FnMut(f64)) {
    let Some(body) = resp.body() else { return };
    let reader: ReadableStreamDefaultReader = body.get_reader().unchecked_into();
    loop {
        let Ok(chunk) = JsFuture::from(reader.read()).await else { return };
        if Reflect::get(&chunk, &"done".into()).ok().and_then(|d| d.as_bool()).unwrap_or(true) {
            return;
        }
        if let Ok(v) = Reflect::get(&chunk, &"value".into()) {
            let n = v.unchecked_ref::<Uint8Array>().byte_length();
            on_bytes(n as f64);
        }
    }
}

/// `n` random bytes as a Blob, from `crypto.getRandomValues` in 64 KiB pieces
/// (its per-call limit). Incompressible, so nothing on the path can shrink it.
pub fn random_blob(n: usize) -> Result<web_sys::Blob, Fail> {
    let crypto = web_sys::window().and_then(|w| w.crypto().ok()).ok_or_else(|| Fail::Net("no crypto".into()))?;
    let parts = js_sys::Array::new();
    let mut left = n;
    while left > 0 {
        let len = left.min(65_536);
        let mut buf = vec![0u8; len];
        crypto.get_random_values_with_u8_array(&mut buf).map_err(Fail::js)?;
        parts.push(&Uint8Array::from(buf.as_slice()));
        left -= len;
    }
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("application/octet-stream");
    web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).map_err(Fail::js)
}
