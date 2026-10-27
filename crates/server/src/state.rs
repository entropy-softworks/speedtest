//! Shared state: per-address buckets, the test registry, the daily budget and
//! the optional shaper.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use bytes::Bytes;

use crate::config::Config;
use crate::web::Web;

// ── Token bucket ────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Bucket {
    tokens: f64,
    last: Instant,
}

impl Bucket {
    pub fn full(burst: f64, now: Instant) -> Self {
        Self { tokens: burst, last: now }
    }

    /// Take one token, or say how many seconds until one is available.
    pub fn take(&mut self, rate_per_s: f64, burst: f64, now: Instant) -> Result<(), u64> {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + dt * rate_per_s).min(burst);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            Ok(())
        } else {
            Err((((1.0 - self.tokens) / rate_per_s).ceil() as u64).max(1))
        }
    }

    pub fn is_full(&self, rate_per_s: f64, burst: f64, now: Instant) -> bool {
        self.tokens + now.saturating_duration_since(self.last).as_secs_f64() * rate_per_s >= burst
    }
}

pub struct IpState {
    pub tests: Bucket,
    pub pings: Bucket,
    pub active: u32,
}

// ── Tests ───────────────────────────────────────────────────────────────────

/// Upload samples are kept for this many 100 ms buckets (60 s).
pub const UP_BUCKETS: usize = 600;

pub struct Test {
    pub id: String,
    pub ip: IpAddr,
    pub limit_key: IpAddr,
    pub exempt: bool,
    pub client: String,
    pub created: Instant,
    pub expires: Instant,
    ended: AtomicBool,
    ended_at: Mutex<Option<Instant>>,
    pub down_left: AtomicU64,
    pub up_left: AtomicU64,
    pub down_bytes: AtomicU64,
    pub up_bytes: AtomicU64,
    pub streams: AtomicU32,
    pub up_first: OnceLock<Instant>,
    pub up_buckets: Mutex<Vec<u64>>,
}

impl Test {
    pub fn is_active(&self, now: Instant) -> bool {
        !self.ended.load(Ordering::Acquire) && now < self.expires
    }

    pub fn ended_at(&self) -> Option<Instant> {
        *self.ended_at.lock().unwrap()
    }

    /// Take up to `want` from `counter`; returns what was taken.
    pub fn reserve(counter: &AtomicU64, want: u64) -> u64 {
        let mut cur = counter.load(Ordering::Acquire);
        loop {
            let take = cur.min(want);
            if take == 0 {
                return 0;
            }
            match counter.compare_exchange_weak(cur, cur - take, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return take,
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn record_upload(&self, n: u64, now: Instant) {
        self.up_bytes.fetch_add(n, Ordering::Relaxed);
        let first = *self.up_first.get_or_init(|| now);
        let idx = (now.saturating_duration_since(first).as_millis() / 100) as usize;
        if idx < UP_BUCKETS {
            let mut b = self.up_buckets.lock().unwrap();
            if b.len() <= idx {
                b.resize(idx + 1, 0);
            }
            b[idx] += n;
        }
    }

    /// `[t_ms, cumulative]` for each bucket that saw data (PROTOCOL §2.6).
    pub fn upload_samples(&self) -> Vec<(u64, u64)> {
        let b = self.up_buckets.lock().unwrap();
        let mut cum = 0;
        let mut out = Vec::new();
        for (i, n) in b.iter().enumerate() {
            if *n > 0 {
                cum += n;
                out.push(((i as u64 + 1) * 100, cum));
            }
        }
        out
    }
}

// ── Daily budget ────────────────────────────────────────────────────────────

pub fn utc_day(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() / 86_400
}

pub fn secs_to_midnight(now: SystemTime) -> u64 {
    let s = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    (86_400 - s % 86_400).max(1)
}

pub struct Budget {
    pub egress_limit: u64,
    pub ingress_limit: u64,
    inner: Mutex<BudgetDay>,
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct BudgetDay {
    pub day: u64,
    pub egress: u64,
    pub ingress: u64,
}

pub enum Dir {
    Egress,
    Ingress,
}

impl Budget {
    pub fn new(egress_limit: u64, ingress_limit: u64, restored: Option<BudgetDay>, now: SystemTime) -> Self {
        let today = utc_day(now);
        let day = match restored {
            Some(d) if d.day == today => d,
            _ => BudgetDay { day: today, egress: 0, ingress: 0 },
        };
        Self { egress_limit, ingress_limit, inner: Mutex::new(day) }
    }

    fn roll(d: &mut BudgetDay, now: SystemTime) {
        let today = utc_day(now);
        if d.day != today {
            *d = BudgetDay { day: today, egress: 0, ingress: 0 };
        }
    }

    /// Take up to `want` bytes from today's budget; returns what was granted.
    pub fn reserve(&self, dir: Dir, want: u64, now: SystemTime) -> u64 {
        let mut d = self.inner.lock().unwrap();
        Self::roll(&mut d, now);
        let (used, limit) = match dir {
            Dir::Egress => (&mut d.egress, self.egress_limit),
            Dir::Ingress => (&mut d.ingress, self.ingress_limit),
        };
        let grant = if limit == 0 { want } else { want.min(limit.saturating_sub(*used)) };
        *used += grant;
        grant
    }

    pub fn refund(&self, dir: Dir, n: u64) {
        let mut d = self.inner.lock().unwrap();
        let used = match dir {
            Dir::Egress => &mut d.egress,
            Dir::Ingress => &mut d.ingress,
        };
        *used = used.saturating_sub(n);
    }

    /// Whether either direction is spent (less than 1 MiB left).
    pub fn exhausted(&self, now: SystemTime) -> bool {
        let mut d = self.inner.lock().unwrap();
        Self::roll(&mut d, now);
        let low = |used: u64, limit: u64| limit != 0 && limit.saturating_sub(used) < (1 << 20);
        low(d.egress, self.egress_limit) || low(d.ingress, self.ingress_limit)
    }

    pub fn snapshot(&self) -> BudgetDay {
        *self.inner.lock().unwrap()
    }
}

// ── Shaper (testing) ────────────────────────────────────────────────────────

/// Paces all transfers together to a fixed rate: each chunk is given the next
/// slot on one shared timeline.
pub struct Shaper {
    bits_per_s: f64,
    next: Mutex<Instant>,
}

impl Shaper {
    pub fn new(mbps: f64) -> Self {
        Self { bits_per_s: mbps * 1e6, next: Mutex::new(Instant::now()) }
    }

    /// When the chunk of `n` bytes may go.
    pub fn slot(&self, n: usize, now: Instant) -> Instant {
        let mut next = self.next.lock().unwrap();
        let start = (*next).max(now);
        *next = start + Duration::from_secs_f64(n as f64 * 8.0 / self.bits_per_s);
        start
    }
}

// ── The app ─────────────────────────────────────────────────────────────────

pub struct App {
    pub cfg: Config,
    pub ips: Mutex<HashMap<IpAddr, IpState>>,
    pub tests: Mutex<HashMap<String, Arc<Test>>>,
    pub active_tests: AtomicU32,
    pub budget: Budget,
    pub shaper: Option<Shaper>,
    pub servers_json: Option<Bytes>,
    pub web: Option<Web>,
}

pub enum CreateError {
    RateLimited { detail: String, retry_after: u64 },
    Busy { retry_after: u64 },
    Budget { retry_after: u64 },
}

impl App {
    pub fn new(cfg: Config) -> Result<Self, String> {
        let restored = cfg
            .state_file
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<BudgetDay>(&b).ok());
        let servers_json = match &cfg.servers_file {
            Some(p) => Some(Bytes::from(std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?)),
            None => None,
        };
        let web = match &cfg.web_dir {
            Some(d) => Some(Web::load(d)?),
            None => None,
        };
        Ok(Self {
            budget: Budget::new(
                cfg.global.daily_egress_bytes,
                cfg.global.daily_ingress_bytes,
                restored,
                SystemTime::now(),
            ),
            shaper: (cfg.shape_mbps > 0.0).then(|| Shaper::new(cfg.shape_mbps)),
            cfg,
            ips: Mutex::new(HashMap::new()),
            tests: Mutex::new(HashMap::new()),
            active_tests: AtomicU32::new(0),
            servers_json,
            web,
        })
    }

    pub fn exempt(&self, ip: IpAddr) -> bool {
        crate::net::any_contains(&self.cfg.exempt, ip)
    }

    pub fn on_net(&self, ip: IpAddr) -> bool {
        crate::net::any_contains(&self.cfg.on_net, ip)
    }

    fn ip_state<'a>(&self, ips: &'a mut HashMap<IpAddr, IpState>, key: IpAddr, now: Instant) -> &'a mut IpState {
        ips.entry(key).or_insert_with(|| IpState {
            tests: Bucket::full(self.cfg.rate.tests_burst, now),
            pings: Bucket::full(self.cfg.rate.pings_burst, now),
            active: 0,
        })
    }

    /// The per-address ping rate (pings, `/v1/info`, `/v1/servers`).
    pub fn take_ping(&self, ip: IpAddr) -> Result<(), u64> {
        if self.exempt(ip) {
            return Ok(());
        }
        let now = Instant::now();
        let r = &self.cfg.rate;
        let mut ips = self.ips.lock().unwrap();
        self.ip_state(&mut ips, crate::net::limit_key(ip), now).pings.take(r.pings_per_second, r.pings_burst, now)
    }

    pub fn create_test(&self, ip: IpAddr, client: String) -> Result<Arc<Test>, CreateError> {
        let now = Instant::now();
        let wall = SystemTime::now();
        if self.budget.exhausted(wall) {
            return Err(CreateError::Budget { retry_after: secs_to_midnight(wall) });
        }
        let key = crate::net::limit_key(ip);
        let exempt = self.exempt(ip);
        let r = self.cfg.rate.clone();
        let lifetime = Duration::from_millis(self.cfg.limits.max_test_duration_ms);

        let mut ips = self.ips.lock().unwrap();
        if !exempt {
            let st = self.ip_state(&mut ips, key, now);
            if st.active >= r.concurrent_tests_per_ip {
                return Err(CreateError::RateLimited {
                    detail: format!("{} concurrent test(s) per address", r.concurrent_tests_per_ip),
                    retry_after: lifetime.as_secs().max(1),
                });
            }
        }
        if self.active_tests.load(Ordering::Acquire) >= self.cfg.global.max_concurrent_tests {
            return Err(CreateError::Busy { retry_after: 5 });
        }
        if !exempt {
            let st = self.ip_state(&mut ips, key, now);
            if let Err(wait) = st.tests.take(r.tests_per_hour / 3600.0, r.tests_burst, now) {
                return Err(CreateError::RateLimited {
                    detail: format!("{} tests per hour per address", r.tests_per_hour),
                    retry_after: wait,
                });
            }
            st.active += 1;
        }
        self.active_tests.fetch_add(1, Ordering::AcqRel);
        drop(ips);

        let mut raw = [0u8; 16];
        getrandom::getrandom(&mut raw).expect("OS RNG");
        let test = Arc::new(Test {
            id: B64.encode(raw),
            ip,
            limit_key: key,
            exempt,
            client,
            created: now,
            expires: now + lifetime,
            ended: AtomicBool::new(false),
            ended_at: Mutex::new(None),
            down_left: AtomicU64::new(self.cfg.limits.max_bytes_down),
            up_left: AtomicU64::new(self.cfg.limits.max_bytes_up),
            down_bytes: AtomicU64::new(0),
            up_bytes: AtomicU64::new(0),
            streams: AtomicU32::new(0),
            up_first: OnceLock::new(),
            up_buckets: Mutex::new(Vec::new()),
        });
        self.tests.lock().unwrap().insert(test.id.clone(), test.clone());
        Ok(test)
    }

    /// End a test once: free its slots and log it. Idempotent.
    pub fn end_test(&self, t: &Test, why: &str) {
        if t.ended.swap(true, Ordering::AcqRel) {
            return;
        }
        let now = Instant::now();
        *t.ended_at.lock().unwrap() = Some(now);
        self.active_tests.fetch_sub(1, Ordering::AcqRel);
        if !t.exempt {
            if let Some(st) = self.ips.lock().unwrap().get_mut(&t.limit_key) {
                st.active = st.active.saturating_sub(1);
            }
        }
        crate::log(&format!(
            "test end id={} ip={} client={:?} down={} up={} secs={:.1} why={}",
            &t.id[..6],
            t.ip,
            t.client,
            t.down_bytes.load(Ordering::Relaxed),
            t.up_bytes.load(Ordering::Relaxed),
            now.duration_since(t.created).as_secs_f64(),
            why
        ));
    }

    pub fn find_test(&self, id: &str) -> Option<Arc<Test>> {
        self.tests.lock().unwrap().get(id).cloned()
    }

    /// End expired tests, forget ended ones after 60 s, and drop idle address state.
    pub fn sweep(&self) {
        let now = Instant::now();
        let all: Vec<Arc<Test>> = self.tests.lock().unwrap().values().cloned().collect();
        for t in &all {
            if !t.is_active(now) {
                self.end_test(t, "expired");
            }
        }
        self.tests
            .lock()
            .unwrap()
            .retain(|_, t| t.ended_at().is_none_or(|e| now.duration_since(e) < Duration::from_secs(60)));
        let r = &self.cfg.rate;
        self.ips.lock().unwrap().retain(|_, s| {
            s.active > 0
                || !s.tests.is_full(r.tests_per_hour / 3600.0, r.tests_burst, now)
                || !s.pings.is_full(r.pings_per_second, r.pings_burst, now)
        });
    }

    pub fn persist(&self) {
        if let Some(p) = &self.cfg.state_file {
            let tmp: PathBuf = p.with_extension("tmp");
            let body = serde_json::to_vec(&self.budget.snapshot()).unwrap();
            if std::fs::write(&tmp, body).and_then(|_| std::fs::rename(&tmp, p)).is_err() {
                crate::log(&format!("warn: could not write {}", p.display()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_refills() {
        let t0 = Instant::now();
        let mut b = Bucket::full(2.0, t0);
        assert!(b.take(1.0, 2.0, t0).is_ok());
        assert!(b.take(1.0, 2.0, t0).is_ok());
        assert_eq!(b.take(1.0, 2.0, t0), Err(1));
        assert!(b.take(1.0, 2.0, t0 + Duration::from_millis(1000)).is_ok());
    }

    #[test]
    fn budget_grants_and_resets_daily() {
        let day1 = UNIX_EPOCH + Duration::from_secs(86_400 * 20_000 + 100);
        let b = Budget::new(100, 0, None, day1);
        assert_eq!(b.reserve(Dir::Egress, 60, day1), 60);
        assert_eq!(b.reserve(Dir::Egress, 60, day1), 40);
        assert_eq!(b.reserve(Dir::Egress, 1, day1), 0);
        b.refund(Dir::Egress, 30);
        assert_eq!(b.reserve(Dir::Egress, 50, day1), 30);
        assert_eq!(b.reserve(Dir::Ingress, 1 << 40, day1), 1 << 40, "0 = unlimited");
        let day2 = day1 + Duration::from_secs(86_400);
        assert_eq!(b.reserve(Dir::Egress, 60, day2), 60);
        // Restored state from the same day carries over; from another day it does not.
        let r = Budget::new(100, 0, Some(BudgetDay { day: utc_day(day1), egress: 90, ingress: 0 }), day1);
        assert_eq!(r.reserve(Dir::Egress, 60, day1), 10);
        let r = Budget::new(100, 0, Some(BudgetDay { day: utc_day(day1) - 1, egress: 90, ingress: 0 }), day1);
        assert_eq!(r.reserve(Dir::Egress, 60, day1), 60);
        assert_eq!(secs_to_midnight(day1), 86_300);
    }

    #[test]
    fn reserve_is_bounded() {
        let c = AtomicU64::new(10);
        assert_eq!(Test::reserve(&c, 4), 4);
        assert_eq!(Test::reserve(&c, 100), 6);
        assert_eq!(Test::reserve(&c, 1), 0);
    }
}
