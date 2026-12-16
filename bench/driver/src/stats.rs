//! Latency percentiles and the JSON report.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Serialize;

/// The outcome of one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A 2xx or 3xx answer.
    Ok(u16),
    /// Any other HTTP status.
    Status(u16),
    /// No HTTP answer: connect error, timeout, and so on.
    Transport(&'static str),
}

/// Latency summary in milliseconds.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Latency {
    /// Fastest.
    pub min: f64,
    /// Median.
    pub p50: f64,
    /// 95th percentile.
    pub p95: f64,
    /// 99th percentile.
    pub p99: f64,
    /// Slowest.
    pub max: f64,
    /// Mean.
    pub mean: f64,
}

/// Nearest-rank percentile of sorted values (`p` in 0..=100); 0 for no values.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    let i = rank.clamp(1, sorted.len()) - 1;
    sorted.get(i).copied().unwrap_or(0.0)
}

impl Latency {
    /// Summarises durations.
    pub fn from_durations(durations: &[Duration]) -> Self {
        let mut ms: Vec<f64> = durations.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
        ms.sort_by(f64::total_cmp);
        if ms.is_empty() {
            return Self::default();
        }
        #[allow(clippy::cast_precision_loss)]
        let mean = ms.iter().sum::<f64>() / ms.len() as f64;
        Self {
            min: ms.first().copied().unwrap_or(0.0),
            p50: percentile(&ms, 50.0),
            p95: percentile(&ms, 95.0),
            p99: percentile(&ms, 99.0),
            max: ms.last().copied().unwrap_or(0.0),
            mean,
        }
    }
}

/// The result of one run, written as JSON.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// `builds`, `pages` or `webhooks`.
    pub mode: String,
    /// Requested rate, requests per second.
    pub rate: f64,
    /// Requested duration, seconds.
    pub duration_secs: f64,
    /// Most requests in flight.
    pub concurrency: usize,
    /// Requests the schedule called for.
    pub planned: u64,
    /// Requests sent.
    pub sent: u64,
    /// Requests skipped because `concurrency` requests were already in flight. The schedule
    /// is open-loop: a slow server is not given more time, its overload shows up here.
    pub skipped_saturated: u64,
    /// Successful answers (2xx, 3xx).
    pub ok: u64,
    /// Failures by kind: `http_<status>` or a transport error name.
    pub errors: BTreeMap<String, u64>,
    /// Latency of all answered requests (successful or not), measured from the time the
    /// schedule said the request should start, so queueing delay in the driver is included.
    pub latency_ms: Latency,
    /// Wall-clock time of the run, seconds.
    pub elapsed_secs: f64,
    /// Sent requests per second actually achieved.
    pub achieved_rate: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_percentiles() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert!((percentile(&v, 50.0) - 50.0).abs() < f64::EPSILON);
        assert!((percentile(&v, 95.0) - 95.0).abs() < f64::EPSILON);
        assert!((percentile(&v, 99.0) - 99.0).abs() < f64::EPSILON);
        assert!((percentile(&v, 100.0) - 100.0).abs() < f64::EPSILON);
        assert!((percentile(&[7.0], 99.0) - 7.0).abs() < f64::EPSILON);
        assert!(percentile(&[], 50.0).abs() < f64::EPSILON);
    }

    #[test]
    fn latency_summary() {
        let d: Vec<Duration> = [3, 1, 2]
            .iter()
            .map(|ms| Duration::from_millis(*ms))
            .collect();
        let l = Latency::from_durations(&d);
        assert!((l.min - 1.0).abs() < 1e-9);
        assert!((l.max - 3.0).abs() < 1e-9);
        assert!((l.p50 - 2.0).abs() < 1e-9);
        assert!((l.mean - 2.0).abs() < 1e-9);
    }
}
