//! entropy-speedtest: run a speed test, list servers, and sign server lists.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::Duration;

use clap::{Parser, Subcommand};
use entropy_speedtest::protocol::envelope;
use entropy_speedtest::protocol::{ServerList, TestResult, ThroughputStats};
use entropy_speedtest::{Event, Options, Phase};

#[derive(Parser)]
#[command(name = "entropy-speedtest", version, about = "Entropy speed test")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Test against this server (base URL) instead of choosing one.
    #[arg(long, global = true)]
    server: Option<String>,
    /// Where to fetch the signed server list.
    #[arg(long, global = true, default_value = entropy_speedtest::DEFAULT_LIST_URL)]
    list_url: String,
    /// Print the result document (PROTOCOL §4.6) as JSON.
    #[arg(long)]
    json: bool,
    /// Measured seconds per direction (after warm-up).
    #[arg(long, default_value_t = 10.0)]
    duration: f64,
    /// Warm-up seconds per direction.
    #[arg(long, default_value_t = 2.0)]
    warmup: f64,
    /// HTTP/2 connections per direction.
    #[arg(long, default_value_t = 4)]
    connections: u32,
    /// Streams per connection.
    #[arg(long, default_value_t = 4)]
    streams: u32,
    #[arg(long)]
    no_download: bool,
    #[arg(long)]
    no_upload: bool,
    /// Do not skip servers inside your own site (they measure the LAN, not the ISP).
    #[arg(long)]
    allow_on_net: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// List the servers with their latency from here.
    Servers,
    /// Sign a server-list payload (JSON) with an Ed25519 seed file; prints the envelope.
    Sign {
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        key_id: String,
        payload: PathBuf,
    },
    /// Verify a server-list envelope against the pinned keys.
    Verify { file: PathBuf },
    /// Make a signing key: the seed goes to FILE (mode 0600), the public key to stdout.
    Keygen { file: PathBuf },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
    let r = match &cli.cmd {
        Some(Cmd::Sign { key, key_id, payload }) => sign(key, key_id, payload),
        Some(Cmd::Verify { file }) => verify(file),
        Some(Cmd::Keygen { file }) => keygen(file),
        Some(Cmd::Servers) => rt.block_on(servers(&cli)),
        None => rt.block_on(test(&cli)),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("entropy-speedtest: {e}");
            ExitCode::FAILURE
        }
    }
}

type R = Result<(), String>;

fn cache_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("entropy-speedtest").join("servers.json"))
}

/// The newest verified list: fetched (and cached), else cached, else built in.
async fn load_list(url: &str) -> Result<ServerList, String> {
    let cache = cache_path();
    let cached = cache
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| entropy_speedtest::verify_list(&t, 0).ok());
    let min_serial = cached.as_ref().map(|l| l.serial).unwrap_or(0);
    match entropy_speedtest::fetch_list(url, min_serial).await {
        Ok((list, text)) => {
            if let Some(p) = &cache {
                let _ = p.parent().map(std::fs::create_dir_all);
                let _ = std::fs::write(p, text);
            }
            Ok(list)
        }
        Err(e) => {
            eprintln!("server list: {e}; using the {} copy", if cached.is_some() { "cached" } else { "built-in" });
            match cached {
                Some(l) => Ok(l),
                None => {
                    entropy_speedtest::verify_list(entropy_speedtest::BUILTIN_SERVERS, 0).map_err(|e| e.to_string())
                }
            }
        }
    }
}

async fn servers(cli: &Cli) -> R {
    let list = load_list(&cli.list_url).await?;
    let found = entropy_speedtest::probe_servers(&list, 5).await;
    println!("serial {}  expires {}", list.serial, list.expires_at);
    for s in &list.servers {
        let c = found.iter().find(|c| c.server.id == s.id);
        let rtt = c.map(|c| format!("{:7.1} ms", c.rtt_ms)).unwrap_or_else(|| "     down".into());
        let flag = if c.is_some_and(|c| c.on_net) { "  on-net" } else { "" };
        println!("{:<12} {:<20} {rtt}  {}{flag}", s.id, s.name, s.url);
    }
    Ok(())
}

async fn choose(cli: &Cli) -> Result<(String, String), String> {
    if let Some(s) = &cli.server {
        return Ok((s.clone(), s.clone()));
    }
    let list = load_list(&cli.list_url).await?;
    let found = entropy_speedtest::probe_servers(&list, 5).await;
    let off_net: Vec<_> = found.iter().filter(|c| !c.on_net).collect();
    let pick = if cli.allow_on_net || off_net.is_empty() {
        let c = found.first().ok_or("no server answered")?;
        if c.on_net && !cli.allow_on_net {
            eprintln!("note: {} is inside your own site; this measures your LAN, not your ISP", c.server.id);
        }
        c
    } else {
        off_net[0]
    };
    Ok((pick.server.url.clone(), format!("{} ({})", pick.server.name, pick.server.id)))
}

async fn test(cli: &Cli) -> R {
    let (url, label) = choose(cli).await?;
    let opts = Options {
        connections: cli.connections,
        streams_per_connection: cli.streams,
        warmup: Duration::from_secs_f64(cli.warmup),
        duration: Duration::from_secs_f64(cli.duration),
        download: !cli.no_download,
        upload: !cli.no_upload,
        ..Options::default()
    };
    let live = !cli.json && std::io::stderr().is_terminal();
    let phase = Mutex::new(Phase::Latency);
    let on = |e: Event| {
        if !live {
            return;
        }
        let mut err = std::io::stderr().lock();
        match e {
            Event::Phase(p) => *phase.lock().unwrap() = p,
            Event::Rate(p, mbps) => {
                let _ = write!(err, "\r\x1b[2K{:<9}{}", name(p), mbps_str(mbps));
            }
            Event::Latency(ms) => {
                let _ = write!(err, "\r\x1b[2KLatency  {ms:.1} ms");
            }
        }
        let _ = err.flush();
    };
    let result = entropy_speedtest::run(&url, &opts, &on).await.map_err(|e| e.to_string());
    if live {
        eprint!("\r\x1b[2K");
    }
    let result = result?;
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&result).unwrap());
    } else {
        print_human(&label, &result);
    }
    Ok(())
}

fn name(p: Phase) -> &'static str {
    match p {
        Phase::Latency => "Latency",
        Phase::Download => "Download",
        Phase::Upload => "Upload",
    }
}

fn mbps_str(m: f64) -> String {
    if m >= 1000.0 {
        format!("{:.2} Gbps", m / 1000.0)
    } else {
        format!("{m:.0} Mbps")
    }
}

fn print_human(label: &str, r: &TestResult) {
    let on_net = if r.server.on_net { "  on-net" } else { "" };
    println!("Server    {label}{on_net}");
    if let Some(l) = r.latency.idle {
        println!("Latency   {:.1} ms  jitter {:.1} ms", l.median_ms, l.jitter_ms);
    }
    let line = |n: &str, t: &Option<ThroughputStats>, loaded: &Option<entropy_speedtest::protocol::LatencyStats>| {
        if let Some(t) = t {
            let mut s = format!("{n:<10}{}  p50 {}", mbps_str(t.mbps_p90), mbps_str(t.mbps_p50));
            if let Some(l) = loaded {
                s += &format!("  loaded {:.0} ms", l.median_ms);
            }
            if t.truncated {
                s += "  (cut short by the server's limit)";
            }
            println!("{s}");
        }
    };
    line("Download", &r.download, &r.latency.loaded_down);
    line("Upload", &r.upload, &r.latency.loaded_up);
}

fn sign(key: &Path, key_id: &str, payload: &Path) -> R {
    let seed = std::fs::read_to_string(key).map_err(|e| format!("{}: {e}", key.display()))?;
    let sk = envelope::parse_signing_key(&seed).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(payload).map_err(|e| format!("{}: {e}", payload.display()))?;
    let _: ServerList = serde_json::from_slice(&bytes).map_err(|e| format!("payload: {e}"))?;
    let env = envelope::sign(&bytes, key_id, &sk);
    println!("{}", serde_json::to_string_pretty(&env).unwrap());
    Ok(())
}

fn verify(file: &Path) -> R {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let list = entropy_speedtest::verify_list(&text, 0).map_err(|e| e.to_string())?;
    println!("ok: serial {}, {} server(s), expires {}", list.serial, list.servers.len(), list.expires_at);
    Ok(())
}

fn keygen(file: &Path) -> R {
    use std::os::unix::fs::OpenOptionsExt;
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(|e| e.to_string())?;
    let sk = ed25519_dalek::SigningKey::from_bytes(&seed);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    f.write_all(envelope::encode_key(&seed).as_bytes()).map_err(|e| e.to_string())?;
    println!("{}", envelope::encode_key(sk.verifying_key().as_bytes()));
    Ok(())
}
