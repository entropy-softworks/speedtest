//! entropy-speedtestd: the Entropy speed test server (`docs/PROTOCOL.md`).

pub mod api;
pub mod config;
pub mod net;
pub mod state;
pub mod web;

use std::sync::Arc;
use std::time::Duration;

use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tower::ServiceExt as _;

pub use config::Config;
pub use state::App;

/// One line to stderr (the journal timestamps it).
pub fn log(msg: &str) {
    eprintln!("{msg}");
}

/// Serve on an already-bound listener until the process ends. Spawns the
/// sweeper (expiry, forgetting) and the budget writer.
pub async fn serve(listener: TcpListener, app: Arc<App>) -> std::io::Result<()> {
    {
        let app = app.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            let mut n: u64 = 0;
            loop {
                tick.tick().await;
                app.sweep();
                n += 1;
                if n % 10 == 0 {
                    app.persist();
                }
            }
        });
    }
    let router = api::router(app.clone());
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                log(&format!("warn: accept: {e}"));
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let svc = router.clone().map_request(move |req: hyper::Request<hyper::body::Incoming>| {
            let mut req = req.map(axum::body::Body::new);
            req.extensions_mut().insert(axum::extract::ConnectInfo(peer));
            req
        });
        tokio::spawn(async move {
            let mut builder = auto::Builder::new(TokioExecutor::new());
            // Big HTTP/2 windows: the defaults (64 KiB) cap one stream at
            // window/RTT, which is the opposite of what a speed test wants.
            builder
                .http2()
                .initial_stream_window_size(8 << 20)
                .initial_connection_window_size(32 << 20)
                .max_frame_size(256 << 10)
                .max_concurrent_streams(64);
            let _ = builder.serve_connection(TokioIo::new(stream), TowerToHyperService::new(svc)).await;
        });
    }
}
