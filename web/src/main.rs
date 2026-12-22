//! The Entropy speed test page (`/`) and its embeddable widget (`/widget`),
//! in Leptos on plinth-web. Same-origin API: the page tests the server that
//! serves it. Method: `measure.rs`, PROTOCOL §4.

mod measure;
mod net;

use leptos::prelude::*;
use plinth_web::prelude::*;

use measure::{Phase, Run};
use net::Fail;

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

/// The `>_` mark (brand/logo/final/logo_source.svg), in currentColor.
const MARK_PATH: &str = "M 869.0,1057.5 L 672.0,1057.5 L 673.0,1055.5 L 752.5,1015.0 L 606.5,941.0 L 632.5,894.0 L 633.5,892.0 L 632.0,890.5 L 449.5,798.0 L 449.5,648.0 L 703.0,776.5 L 704.5,779.0 L 679.5,822.0 L 678.0,827.5 L 867.0,923.5 L 869.5,926.0 L 869.0,1057.5 Z M 804.0,1201.5 L 524.0,1201.5 L 523.5,1194.0 L 743.0,1081.5 L 989.5,1082.0 L 989.5,1106.0 L 988.0,1107.5 L 804.0,1201.5 Z M 1597.0,1331.5 L 1524.0,1331.5 L 1354.5,1162.0 L 1597.0,1161.5 L 1597.0,1331.5 Z M 1479.0,1353.5 L 1011.0,1353.5 L 1009.5,1352.0 L 1009.5,1184.0 L 1310.0,1183.5 L 1479.0,1353.5 Z M 404.0,1344.5 L 404.0,1225.5 L 635.5,1226.0 L 404.0,1344.5 Z";

#[component]
fn Mark(#[prop(optional)] small: bool) -> impl IntoView {
    view! {
        <svg class=if small { "st-mark st-mark--sm" } else { "st-mark" } viewBox="300 562 1311 805" role="img" aria-label="Entropy Softworks">
            <path fill="currentColor" fill-rule="evenodd" d=MARK_PATH />
        </svg>
    }
}

fn location() -> (String, String, String) {
    let l = window().location();
    (l.pathname().unwrap_or_default(), l.search().unwrap_or_default(), l.origin().unwrap_or_default())
}

#[component]
fn App() -> impl IntoView {
    provide_theme("speedtest");
    let run = Run::new();
    run.load_info();
    let (path, search, _) = location();
    if path.trim_end_matches('/') == "/widget" {
        if search.contains("auto=1") {
            run.start();
        }
        view! { <Widget run /> }.into_any()
    } else {
        view! { <Full run /> }.into_any()
    }
}

// ── Formatting ──────────────────────────────────────────────────────────────

fn mbps(v: f64) -> String {
    if v >= 100.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

fn ms(v: f64) -> String {
    if v >= 10.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

fn wait(s: u64) -> String {
    match s {
        0..=90 => format!("{s} s"),
        91..=5_400 => format!("{} min", s.div_ceil(60)),
        _ => format!("{} h", s.div_ceil(3600)),
    }
}

/// The chip: one or two words, the tone, whether it pulses, and the detail
/// (as its tooltip).
fn chip(run: Run) -> (String, StatusTone, bool, String) {
    if let Some(f) = run.fail.get() {
        return match f {
            Fail::Http { status: 429, detail, retry_after, .. } => (
                retry_after.map(|s| format!("Limited · {}", wait(s))).unwrap_or("Limited".into()),
                StatusTone::Warning,
                false,
                detail,
            ),
            Fail::Http { status: 503, error, detail, retry_after } => {
                let word = if error == "budget_exhausted" { "Paused" } else { "Busy" };
                (
                    retry_after.map(|s| format!("{word} · {}", wait(s))).unwrap_or(word.into()),
                    StatusTone::Warning,
                    false,
                    detail,
                )
            }
            Fail::Http { detail, .. } => ("Error".into(), StatusTone::Danger, false, detail),
            Fail::Net(d) => ("Offline".into(), StatusTone::Danger, false, d),
        };
    }
    match run.phase.get() {
        Phase::Ready => ("Ready".into(), StatusTone::Neutral, false, String::new()),
        Phase::Latency => ("Latency".into(), StatusTone::Info, true, String::new()),
        Phase::Download => ("Download".into(), StatusTone::Info, true, String::new()),
        Phase::Upload => ("Upload".into(), StatusTone::Info, true, String::new()),
        Phase::Done => ("Done".into(), StatusTone::Success, false, String::new()),
    }
}

#[component]
fn Chip(run: Run) -> impl IntoView {
    move || {
        let (word, tone, live, detail) = chip(run);
        view! {
            <span title=detail role="status">
                <Status tone live>{word}</Status>
            </span>
        }
    }
}

// ── Metrics ─────────────────────────────────────────────────────────────────

/// A throughput figure: the result (p90) when there is one, else the live
/// rate while its phase runs, else a dash.
#[component]
fn Throughput(run: Run, label: &'static str, phase: Phase, up: bool) -> impl IntoView {
    let result = move || if up { run.upload.get() } else { run.download.get() };
    let loaded = move || if up { run.loaded_up.get() } else { run.loaded_down.get() };
    let value = move || match result() {
        Some(t) => (mbps(t.mbps_p90), false),
        None if run.phase.get() == phase => (run.live.get().map(mbps).unwrap_or("…".into()), true),
        None => ("—".into(), false),
    };
    view! {
        <div class="st-metric">
            <span class="st-metric__label">{label}</span>
            <span class=move || if value().1 { "st-metric__value st-metric__value--live" } else { "st-metric__value" }>
                {move || value().0}
                <span class="st-metric__unit">"Mbps"</span>
            </span>
            <span class="st-metric__sub">
                {move || {
                    let mut s = String::new();
                    if let Some(t) = result() {
                        s += &format!("p50 {}", mbps(t.mbps_p50));
                    }
                    if let Some(l) = loaded() {
                        s += &format!("{}loaded {} ms", if s.is_empty() { "" } else { " · " }, ms(l.median_ms));
                    }
                    if s.is_empty() { "\u{a0}".to_string() } else { s }
                }}
            </span>
        </div>
    }
}

#[component]
fn Latency(run: Run) -> impl IntoView {
    let idle = move || match run.idle.get() {
        Some(l) => ms(l.median_ms),
        None if run.phase.get() == Phase::Latency => run.live.get().map(ms).unwrap_or("…".into()),
        None => "—".into(),
    };
    let jitter = move || run.idle.get().map(|l| ms(l.jitter_ms)).unwrap_or("—".into());
    view! {
        <div class="st-lat">
            <div class="st-metric">
                <span class="st-metric__label">"Latency"</span>
                <span class="st-metric__value">{idle}<span class="st-metric__unit">"ms"</span></span>
            </div>
            <div class="st-metric">
                <span class="st-metric__label">"Jitter"</span>
                <span class="st-metric__value">{jitter}<span class="st-metric__unit">"ms"</span></span>
            </div>
        </div>
    }
}

#[component]
fn ServerLine(run: Run) -> impl IntoView {
    move || {
        run.info.get().map(|i| {
            let on_net = i.client.on_net;
            view! {
                <span class="st-server">{i.server.name}</span>
                {on_net.then(|| view! { <span title="This server is inside your own network: the result measures your LAN, not your ISP."><Badge tone=BadgeTone::Warning>"on-net"</Badge></span> })}
            }
        })
    }
}

#[component]
fn StartButton(run: Run, #[prop(optional)] small: bool) -> impl IntoView {
    view! {
        <Button
            size=if small { ButtonSize::Sm } else { ButtonSize::Md }
            on_click=Callback::new(move |_| run.start())
            loading=Signal::derive(move || run.running())
        >
            {move || if run.phase.get() == Phase::Done || run.fail.get().is_some() { "Run again" } else { "Start" }}
        </Button>
    }
}

// ── Pages ───────────────────────────────────────────────────────────────────

#[component]
fn Full(run: Run) -> impl IntoView {
    let (_, _, origin) = location();
    let snippet = format!(
        "<iframe src=\"{origin}/widget\"\n        width=\"360\" height=\"220\" style=\"border:0\" title=\"Speed test\"></iframe>"
    );
    view! {
        <main class="st-page">
            <header class="st-bar">
                <Mark />
                <span class="st-bar__title">"Speed Test"</span>
                <span class="st-bar__spacer"></span>
                <Chip run />
            </header>
            <section class="st-panel" aria-label="Result">
                <div class="st-grid">
                    <Throughput run label="Download" phase=Phase::Download up=false />
                    <Throughput run label="Upload" phase=Phase::Upload up=true />
                    <Latency run />
                </div>
                <div class="st-actions">
                    <StartButton run />
                    <ServerLine run />
                </div>
            </section>
            <section class="st-panel st-embed" aria-label="Embed">
                <span class="st-metric__label">"Embed"</span>
                <pre><code>{snippet}</code></pre>
            </section>
            <footer class="st-foot">
                <span>"Entropy Softworks"</span>
                <a href="https://gitfoundry.entropysoftworks.com/entropysoftworks/speedtest">"Source"</a>
                <span>"BSD-3-Clause"</span>
                <ThemeToggle />
            </footer>
        </main>
    }
}

#[component]
fn Widget(run: Run) -> impl IntoView {
    let (_, _, origin) = location();
    view! {
        <main class="st-widget">
            <header class="st-bar">
                <a href=origin target="_blank" rel="noopener" aria-label="Entropy Speed Test"><Mark small=true /></a>
                <span class="st-bar__title">"Speed Test"</span>
                <span class="st-bar__spacer"></span>
                <Chip run />
            </header>
            <div class="st-grid">
                <Throughput run label="Download" phase=Phase::Download up=false />
                <Throughput run label="Upload" phase=Phase::Upload up=true />
            </div>
            <div class="st-actions">
                <StartButton run small=true />
                <Latency run />
            </div>
            <div class="st-actions st-actions--meta">
                <ServerLine run />
            </div>
        </main>
    }
}
