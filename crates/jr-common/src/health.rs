//! `/healthz` (process alive) and `/readyz` (dependencies reachable) endpoints.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;

/// Shared readiness flag. Services set it once their backend is reachable and clear it when
/// the backend fails, so load balancers and the Java adapter stop sending traffic.
#[derive(Debug, Clone, Default)]
pub struct Readiness(Arc<AtomicBool>);

impl Readiness {
    /// Creates a flag that starts as *not ready*.
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks the service ready or not ready.
    pub fn set(&self, ready: bool) {
        self.0.store(ready, Ordering::Release);
    }

    /// Returns whether the service is ready.
    pub fn is_ready(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Router with `GET /healthz` and `GET /readyz`. Merge it into the service's own router.
pub fn health_router(readiness: Readiness) -> Router {
    Router::new()
        .route("/healthz", get(|| async { StatusCode::OK }))
        .route("/readyz", get(readyz))
        .with_state(readiness)
}

async fn readyz(State(readiness): State<Readiness>) -> StatusCode {
    if readiness.is_ready() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_starts_false_and_toggles() {
        let r = Readiness::new();
        assert!(!r.is_ready());
        r.set(true);
        assert!(r.clone().is_ready(), "clones share the same flag");
        r.set(false);
        assert!(!r.is_ready());
    }

    #[tokio::test]
    async fn readyz_reflects_flag() {
        let r = Readiness::new();
        assert_eq!(
            readyz(State(r.clone())).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        r.set(true);
        assert_eq!(readyz(State(r)).await, StatusCode::OK);
    }
}
