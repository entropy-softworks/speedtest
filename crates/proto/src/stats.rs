//! The arithmetic of PROTOCOL §4: latency summaries, jitter, and windowed
//! throughput percentiles from a cumulative byte counter.

use crate::types::{LatencyStats, MeasurementSource, ThroughputStats};

/// Percentile by linear interpolation between closest ranks (the "R-7" /
/// spreadsheet definition). `sorted` must be ascending and non-empty.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    assert!(!sorted.is_empty());
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    let frac = rank - lo as f64;
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

/// Mean absolute difference of consecutive samples, in sample order.
pub fn jitter(samples_in_order: &[f64]) -> f64 {
    if samples_in_order.len() < 2 {
        return 0.0;
    }
    let sum: f64 = samples_in_order.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
    sum / (samples_in_order.len() - 1) as f64
}

/// Summarise RTT samples (ms, in the order taken). `None` when empty.
pub fn latency(samples_in_order: &[f64]) -> Option<LatencyStats> {
    if samples_in_order.is_empty() {
        return None;
    }
    let mut sorted = samples_in_order.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    Some(LatencyStats {
        min_ms: round2(sorted[0]),
        median_ms: round2(percentile(&sorted, 0.5)),
        p90_ms: round2(percentile(&sorted, 0.9)),
        jitter_ms: round2(jitter(samples_in_order)),
        samples: samples_in_order.len() as u32,
    })
}

/// A cumulative byte counter `B(t)` sampled at increasing times (ms).
/// Linear interpolation between samples; flat before the first and after the last.
pub fn bytes_at(samples: &[(f64, u64)], t: f64) -> f64 {
    match samples.iter().position(|&(st, _)| st >= t) {
        None => samples.last().map(|&(_, b)| b as f64).unwrap_or(0.0),
        Some(0) => {
            let (t0, b0) = samples[0];
            if t0 <= t || t0 <= 0.0 {
                b0 as f64
            } else {
                // Before the first sample: interpolate from (0, 0).
                (b0 as f64) * (t / t0).max(0.0)
            }
        }
        Some(i) => {
            let (t0, b0) = samples[i - 1];
            let (t1, b1) = samples[i];
            if t1 <= t0 {
                return b1 as f64;
            }
            b0 as f64 + (b1 as f64 - b0 as f64) * (t - t0) / (t1 - t0)
        }
    }
}

/// Parameters of a throughput phase (PROTOCOL §4.3), all in ms on the
/// counter's own clock.
#[derive(Debug, Clone, Copy)]
pub struct Window {
    /// Start of the measure window (first byte + warm-up).
    pub start_ms: f64,
    /// End of the measure window.
    pub end_ms: f64,
    /// Rate window length (1000 ms in v1).
    pub rate_window_ms: f64,
    /// Step between rate samples (100 ms in v1).
    pub step_ms: f64,
}

impl Window {
    pub fn v1(first_byte_ms: f64, warmup_ms: f64, measure_ms: f64) -> Self {
        let start = first_byte_ms + warmup_ms;
        Self { start_ms: start, end_ms: start + measure_ms, rate_window_ms: 1000.0, step_ms: 100.0 }
    }
}

/// Windowed rates in Mbit/s: `r(t) = (B(t) − B(t − w)) × 8 / w` for each step
/// `t` in `(start + w ..= end)`.
pub fn windowed_mbps(samples: &[(f64, u64)], w: Window) -> Vec<f64> {
    let mut out = Vec::new();
    let mut t = w.start_ms + w.rate_window_ms;
    // Tolerate float drift at the closed upper end.
    while t <= w.end_ms + 1e-6 {
        let bytes = bytes_at(samples, t) - bytes_at(samples, t - w.rate_window_ms);
        out.push(bytes * 8.0 / (w.rate_window_ms * 1000.0));
        t += w.step_ms;
    }
    out
}

/// Turn a sampled counter into the PROTOCOL §4.3 figures.
///
/// `total_bytes` is the whole phase's count (warm-up included); `truncated`
/// whether the phase ended early (budget). If the counter stopped before
/// `w.end_ms` (truncation), the window is cut at the last sample.
pub fn throughput(
    samples: &[(f64, u64)],
    mut w: Window,
    total_bytes: u64,
    streams: u32,
    truncated: bool,
    source: MeasurementSource,
) -> Option<ThroughputStats> {
    if truncated {
        if let Some(&(last, _)) = samples.last() {
            w.end_ms = w.end_ms.min(last);
        }
    }
    let span = w.end_ms - w.start_ms;
    if span <= 0.0 {
        return None;
    }
    let mut rates = windowed_mbps(samples, w);
    let mean = (bytes_at(samples, w.end_ms) - bytes_at(samples, w.start_ms)) * 8.0 / (span * 1000.0);
    if rates.is_empty() {
        // Shorter than one rate window (only after truncation): the mean is all there is.
        rates.push(mean);
    }
    rates.sort_by(|a, b| a.total_cmp(b));
    Some(ThroughputStats {
        mbps_p90: round2(percentile(&rates, 0.9)),
        mbps_p50: round2(percentile(&rates, 0.5)),
        mbps_p10: round2(percentile(&rates, 0.1)),
        mbps_mean: round2(mean),
        bytes: total_bytes,
        duration_ms: span.round() as u64,
        streams,
        truncated,
        source,
    })
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        let v: Vec<f64> = (1..=10).map(f64::from).collect();
        assert_eq!(percentile(&v, 0.0), 1.0);
        assert_eq!(percentile(&v, 1.0), 10.0);
        assert!((percentile(&v, 0.5) - 5.5).abs() < 1e-9);
        assert!((percentile(&v, 0.9) - 9.1).abs() < 1e-9);
        assert_eq!(percentile(&[4.0], 0.9), 4.0);
    }

    #[test]
    fn jitter_and_latency() {
        assert_eq!(jitter(&[10.0, 12.0, 11.0, 15.0]), (2.0 + 1.0 + 4.0) / 3.0);
        let s = latency(&[10.0, 12.0, 11.0, 15.0]).unwrap();
        assert_eq!(s.min_ms, 10.0);
        assert_eq!(s.median_ms, 11.5);
        assert_eq!(s.samples, 4);
        assert!(latency(&[]).is_none());
    }

    #[test]
    fn constant_rate_is_exact() {
        // 100 Mbit/s = 12.5 MB/s = 12_500 bytes per ms, sampled every 100 ms for 13 s.
        let samples: Vec<(f64, u64)> = (0..=130).map(|i| (i as f64 * 100.0, i * 1_250_000)).collect();
        let r =
            throughput(&samples, Window::v1(0.0, 2000.0, 10_000.0), 162_500_000, 4, false, MeasurementSource::Client)
                .unwrap();
        assert!((r.mbps_mean - 100.0).abs() < 1e-6, "{r:?}");
        assert!((r.mbps_p90 - 100.0).abs() < 1e-6);
        assert!((r.mbps_p10 - 100.0).abs() < 1e-6);
        assert_eq!(r.duration_ms, 10_000);
        assert_eq!(windowed_mbps(&samples, Window::v1(0.0, 2000.0, 10_000.0)).len(), 91);
    }

    #[test]
    fn irregular_samples_interpolate() {
        // Same 100 Mbit/s, sampled at uneven times.
        let ts = [0.0, 37.0, 250.0, 251.0, 900.0, 1730.0, 2400.0, 3333.0, 4100.0, 5000.0, 6100.0];
        let samples: Vec<(f64, u64)> = ts.iter().map(|&t| (t, (t * 12_500.0) as u64)).collect();
        let r = throughput(&samples, Window::v1(0.0, 1000.0, 5000.0), 0, 1, false, MeasurementSource::Server).unwrap();
        assert!((r.mbps_p50 - 100.0).abs() < 0.01, "{r:?}");
    }

    #[test]
    fn truncation_cuts_the_window() {
        let samples: Vec<(f64, u64)> = (0..=50).map(|i| (i as f64 * 100.0, i * 1_250_000)).collect();
        let r = throughput(&samples, Window::v1(0.0, 2000.0, 10_000.0), 0, 1, true, MeasurementSource::Client).unwrap();
        assert_eq!(r.duration_ms, 3000);
        assert!((r.mbps_mean - 100.0).abs() < 1e-6);
    }
}
