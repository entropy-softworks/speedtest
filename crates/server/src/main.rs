use std::path::PathBuf;
use std::sync::Arc;

use entropy_speedtestd::{log, serve, App, Config};

const USAGE: &str = "usage: entropy-speedtestd [--config FILE]\n\nEntropy speed test server. See docs/PROTOCOL.md.";

fn main() {
    let mut args = std::env::args().skip(1);
    let mut config: Option<PathBuf> = std::env::var_os("SPEEDTEST_CONFIG").map(PathBuf::from);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" | "-c" => config = args.next().map(PathBuf::from),
            "--version" | "-V" => {
                println!("entropy-speedtestd {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            _ => {
                eprintln!("{USAGE}");
                std::process::exit(if a == "--help" || a == "-h" { 0 } else { 2 });
            }
        }
    }
    let cfg = match Config::load(config.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config: {e}");
            std::process::exit(2);
        }
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
    rt.block_on(async move {
        let listen = cfg.listen;
        let app = match App::new(cfg) {
            Ok(a) => Arc::new(a),
            Err(e) => {
                eprintln!("start: {e}");
                std::process::exit(2);
            }
        };
        let listener = match tokio::net::TcpListener::bind(listen).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("listen {listen}: {e}");
                std::process::exit(2);
            }
        };
        log(&format!("entropy-speedtestd {} listening on {listen}", env!("CARGO_PKG_VERSION")));
        let shutdown_app = app.clone();
        tokio::select! {
            r = serve(listener, app) => { if let Err(e) = r { log(&format!("serve: {e}")); } }
            _ = shutdown() => { log("shutting down"); }
        }
        shutdown_app.persist();
    });
}

async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
