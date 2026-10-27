//! An in-process server on a loopback port for the integration tests.

use std::sync::Arc;

use entropy_speedtestd::{App, Config};

pub struct Running {
    pub url: String,
    #[allow(dead_code)]
    pub app: Arc<App>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn start(mut cfg: Config) -> Running {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    cfg.listen = addr;
    if cfg.server_id == "local" {
        cfg.server_id = "test".into();
    }
    let app = Arc::new(App::new(cfg).unwrap());
    let task = tokio::spawn(entropy_speedtestd::serve(listener, app.clone()));
    Running { url: format!("http://{addr}"), app, task }
}

/// Loopback exempt from the per-address limits (global caps still apply).
pub fn exempt_cfg() -> Config {
    Config { exempt: vec!["127.0.0.1/32".parse().unwrap()], ..Config::default() }
}

pub fn http() -> reqwest::Client {
    reqwest::Client::builder().http2_prior_knowledge().build().unwrap()
}

pub async fn create(c: &reqwest::Client, url: &str) -> reqwest::Response {
    c.post(format!("{url}/v1/tests")).send().await.unwrap()
}

pub async fn create_id(c: &reqwest::Client, url: &str) -> String {
    let r = create(c, url).await;
    assert_eq!(r.status(), 201);
    r.json::<serde_json::Value>().await.unwrap()["id"].as_str().unwrap().to_string()
}
