//! Per-repository rate limit for webhook intake (off by default).
//!
//! A token bucket per repository: `per_minute` webhooks a minute on average, with bursts of
//! up to `per_minute`. A webhook over the limit is answered `429 Too Many Requests` and
//! counted; it is not queued. The number of repositories tracked is bounded: when the table is
//! full, the repository seen least recently is forgotten (it starts again with a full bucket).

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A per-repository token bucket limiter. Thread safe.
#[derive(Debug)]
pub struct RateLimiter {
    per_minute: u32,
    max_repos: usize,
    buckets: Mutex<HashMap<String, Bucket>>,
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    /// A limiter allowing `per_minute` webhooks per repository and minute; 0 turns it off.
    /// At most `max_repos` repositories are tracked (at least 1).
    pub fn new(per_minute: u32, max_repos: usize) -> Self {
        Self {
            per_minute,
            max_repos: max_repos.max(1),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Whether the limiter is on.
    pub fn enabled(&self) -> bool {
        self.per_minute > 0
    }

    /// Takes one token for `repository`. Returns `Ok(())` if allowed, or how long until the
    /// next token is available. Webhooks without a known repository are never limited.
    pub fn check(&self, repository: &str) -> Result<(), Duration> {
        self.check_at(repository, Instant::now())
    }

    fn check_at(&self, repository: &str, now: Instant) -> Result<(), Duration> {
        if !self.enabled() || repository.is_empty() {
            return Ok(());
        }
        let capacity = f64::from(self.per_minute);
        let rate = capacity / 60.0; // tokens per second
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if !buckets.contains_key(repository) && buckets.len() >= self.max_repos {
            let oldest = buckets
                .iter()
                .min_by_key(|(_, b)| b.last)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                buckets.remove(&k);
            }
        }
        let bucket = buckets.entry(repository.to_owned()).or_insert(Bucket {
            tokens: capacity,
            last: now,
        });
        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * rate).min(capacity);
        bucket.last = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - bucket.tokens) / rate))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_allows_everything() {
        let l = RateLimiter::new(0, 10);
        assert!(!l.enabled());
        for _ in 0..1000 {
            assert!(l.check("o/r").is_ok());
        }
    }

    #[test]
    fn bucket_refills() {
        let l = RateLimiter::new(2, 10);
        let t0 = Instant::now();
        assert!(l.check_at("o/r", t0).is_ok());
        assert!(l.check_at("o/r", t0).is_ok());
        let wait = l.check_at("o/r", t0).unwrap_err();
        assert!(wait > Duration::from_secs(29) && wait <= Duration::from_secs(30));
        // Other repositories have their own bucket; unknown repositories are not limited.
        assert!(l.check_at("o/other", t0).is_ok());
        assert!(l.check_at("", t0).is_ok());
        assert!(l.check_at("o/r", t0 + Duration::from_secs(31)).is_ok());
    }

    #[test]
    fn table_is_bounded() {
        let l = RateLimiter::new(1, 2);
        let t0 = Instant::now();
        assert!(l.check_at("a", t0).is_ok());
        assert!(l.check_at("b", t0 + Duration::from_millis(1)).is_ok());
        // "a" is forgotten to make room for "c"; "a" then starts again with a full bucket.
        assert!(l.check_at("c", t0 + Duration::from_millis(2)).is_ok());
        assert_eq!(l.buckets.lock().unwrap().len(), 2);
        assert!(l.check_at("a", t0 + Duration::from_millis(3)).is_ok());
    }
}
