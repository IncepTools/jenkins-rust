//! Prometheus metrics shared by all services.
//!
//! Services record with the [`metrics`](https://docs.rs/metrics) macros (`counter!`, `gauge!`,
//! `histogram!`). [`init_metrics`] installs a global Prometheus recorder once at start-up, and
//! [`Metrics::router`] serves `GET /metrics` in the Prometheus text format. Merge it into the
//! health router. Without a recorder (for example in tests) the macros do nothing.
//!
//! Label values must never contain secrets or unbounded data such as job names (R11).

use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use metrics_exporter_prometheus::{BuildError, Matcher, PrometheusBuilder, PrometheusHandle};

/// Histogram buckets, in seconds, for every metric whose name ends in `_seconds`.
pub const LATENCY_BUCKETS: &[f64] = &[
    0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

/// Prometheus text exposition format content type.
const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Errors setting up metrics.
#[derive(Debug, thiserror::Error)]
pub enum MetricsError {
    /// The recorder could not be built or installed (for example, one is already installed).
    #[error("cannot set up Prometheus metrics: {0}")]
    Build(#[from] BuildError),
}

/// Handle to the installed recorder. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Metrics(PrometheusHandle);

/// Installs the global Prometheus recorder. Call once per process, before recording.
///
/// Histograms whose name ends in `_seconds` use [`LATENCY_BUCKETS`].
pub fn init_metrics() -> Result<Metrics, MetricsError> {
    let handle = builder()?.install_recorder()?;
    Ok(Metrics(handle))
}

fn builder() -> Result<PrometheusBuilder, BuildError> {
    PrometheusBuilder::new()
        .set_buckets_for_metric(Matcher::Suffix("_seconds".into()), LATENCY_BUCKETS)
}

impl Metrics {
    /// Current metrics in the Prometheus text format.
    pub fn render(&self) -> String {
        self.0.render()
    }

    /// Router with `GET /metrics`. Merge it into the health router.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/metrics", get(serve_metrics))
            .with_state(self.clone())
    }

    /// Runs the recorder's upkeep (draining histogram samples) every `every` until the
    /// runtime shuts down. The library needs this when nothing scrapes for a while.
    pub fn spawn_upkeep(&self, every: Duration) -> tokio::task::JoinHandle<()> {
        let handle = self.0.clone();
        let every = every.max(Duration::from_secs(1));
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                handle.run_upkeep();
            }
        })
    }
}

async fn serve_metrics(State(metrics): State<Metrics>) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, CONTENT_TYPE)], metrics.render())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[tokio::test]
    async fn metrics_endpoint_renders_recorded_values() {
        let recorder = builder().unwrap().build_recorder();
        let m = Metrics(recorder.handle());
        ::metrics::with_local_recorder(&recorder, || {
            ::metrics::counter!("jr_test_requests_total", "method" => "open").increment(3);
            ::metrics::histogram!("jr_test_read_seconds").record(0.002);
        });

        let _router = m.router();
        let resp = serve_metrics(State(m)).await.into_response();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], CONTENT_TYPE);
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            text.contains(r#"jr_test_requests_total{method="open"} 3"#),
            "{text}"
        );
        assert!(
            text.contains("jr_test_read_seconds_bucket"),
            "histogram uses buckets: {text}"
        );
    }
}
