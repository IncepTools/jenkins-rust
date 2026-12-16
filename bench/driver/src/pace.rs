//! Open-loop, fixed-rate scheduling with a cap on requests in flight.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Semaphore, mpsc};
use tokio::time::Instant;

use crate::stats::{Latency, Outcome, Report};

/// Most requests one run may plan, so the latency buffer stays bounded.
pub const MAX_PLANNED: u64 = 10_000_000;

/// How fast and how long to send.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    /// Requests per second (> 0).
    pub rate: f64,
    /// How long to send.
    pub duration: Duration,
    /// Most requests in flight (≥ 1).
    pub concurrency: usize,
}

/// Invalid pacing.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{0}")]
pub struct PaceError(String);

impl Pace {
    /// Number of requests the schedule calls for.
    pub fn planned(&self) -> Result<u64, PaceError> {
        if !(self.rate.is_finite() && self.rate > 0.0) {
            return Err(PaceError("rate must be a positive number".into()));
        }
        if self.concurrency == 0 {
            return Err(PaceError("concurrency must be at least 1".into()));
        }
        let n = (self.rate * self.duration.as_secs_f64()).ceil();
        #[allow(clippy::cast_precision_loss)]
        if n > MAX_PLANNED as f64 {
            return Err(PaceError(format!(
                "rate × duration plans {n} requests; the limit is {MAX_PLANNED}"
            )));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Ok(n as u64)
    }
}

/// Sends request `i` at `start + i / rate` for every planned `i`, never more than
/// `concurrency` at once. A request whose slot comes while all permits are taken is skipped
/// and counted. `request` gets the request index.
pub async fn run<F, Fut>(mode: &str, pace: Pace, request: F) -> Result<Report, PaceError>
where
    F: Fn(u64) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Outcome> + Send + 'static,
{
    let planned = pace.planned()?;
    let request = Arc::new(request);
    let permits = Arc::new(Semaphore::new(pace.concurrency));
    let (tx, mut rx) = mpsc::channel::<(Outcome, Duration)>(pace.concurrency.max(1) * 2);

    let collector = tokio::spawn(async move {
        let mut latencies = Vec::new();
        let mut ok = 0u64;
        let mut errors: BTreeMap<String, u64> = BTreeMap::new();
        while let Some((outcome, latency)) = rx.recv().await {
            match outcome {
                Outcome::Ok(_) => ok += 1,
                Outcome::Status(code) => *errors.entry(format!("http_{code}")).or_default() += 1,
                Outcome::Transport(kind) => *errors.entry(kind.to_owned()).or_default() += 1,
            }
            if !matches!(outcome, Outcome::Transport(_)) {
                latencies.push(latency);
            }
        }
        (latencies, ok, errors)
    });

    let start = Instant::now();
    let interval = Duration::from_secs_f64(1.0 / pace.rate);
    let mut sent = 0u64;
    let mut skipped = 0u64;
    for i in 0..planned {
        let due = start + interval.mul_f64(index_f64(i));
        tokio::time::sleep_until(due).await;
        let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
            skipped += 1;
            continue;
        };
        sent += 1;
        let request = Arc::clone(&request);
        let tx = tx.clone();
        tokio::spawn(async move {
            let outcome = request(i).await;
            let latency = due.elapsed();
            drop(permit);
            // The collector lives until every sender is dropped.
            let _ = tx.send((outcome, latency)).await;
        });
    }
    drop(tx);
    let (latencies, ok, errors) = collector
        .await
        .map_err(|e| PaceError(format!("collector failed: {e}")))?;
    let elapsed = start.elapsed().as_secs_f64();
    #[allow(clippy::cast_precision_loss)]
    let achieved_rate = if elapsed > 0.0 {
        sent as f64 / elapsed
    } else {
        0.0
    };
    Ok(Report {
        mode: mode.to_owned(),
        rate: pace.rate,
        duration_secs: pace.duration.as_secs_f64(),
        concurrency: pace.concurrency,
        planned,
        sent,
        skipped_saturated: skipped,
        ok,
        errors,
        latency_ms: Latency::from_durations(&latencies),
        elapsed_secs: elapsed,
        achieved_rate,
    })
}

#[allow(clippy::cast_precision_loss)]
fn index_f64(i: u64) -> f64 {
    i as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planned_counts_and_limits() {
        let p = Pace {
            rate: 10.0,
            duration: Duration::from_millis(1500),
            concurrency: 1,
        };
        assert_eq!(p.planned(), Ok(15));
        assert!(Pace { rate: 0.0, ..p }.planned().is_err());
        assert!(
            Pace {
                rate: f64::NAN,
                ..p
            }
            .planned()
            .is_err()
        );
        assert!(
            Pace {
                concurrency: 0,
                ..p
            }
            .planned()
            .is_err()
        );
        assert!(
            Pace {
                rate: 1e9,
                duration: Duration::from_secs(100),
                ..p
            }
            .planned()
            .is_err()
        );
    }

    #[tokio::test]
    async fn skips_when_saturated() {
        let p = Pace {
            rate: 50.0,
            duration: Duration::from_millis(400),
            concurrency: 1,
        };
        let r = run("test", p, |_| async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            Outcome::Ok(200)
        })
        .await
        .unwrap();
        assert_eq!(r.planned, 20);
        assert_eq!(r.sent + r.skipped_saturated, 20);
        assert!(r.skipped_saturated > 0);
        assert_eq!(r.ok, r.sent);
    }
}
