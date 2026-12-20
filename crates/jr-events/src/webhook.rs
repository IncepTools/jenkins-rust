//! HTTP webhook intake: `POST /webhook/<provider>`, plus the `GET /status` page.
//!
//! For each request, in this order:
//!
//! | Step | Failure | HTTP status |
//! |---|---|---|
//! | Service shutting down | | 503 |
//! | Provider known and configured (has a secret) | unknown or not configured | 404 |
//! | Not a request the adapter forwarded (`X-Jr-Events-Forwarded`) | forwarding loop | 421 |
//! | Kept headers within [`MAX_KEPT_HEADER_BYTES`] | too large | 431 |
//! | Free intake slot (`max_concurrent_webhooks`) | all busy | 503 |
//! | Body read within `webhook_read_timeout`, at most `max_payload_bytes` | too slow / too large | 408 / 413 |
//! | Event type header present | missing | 400 |
//! | Signature or token matches (before anything reads the body) | missing, malformed or wrong | 401 |
//! | Per-repository rate limit (off by default) | over the limit | 429 with `Retry-After` |
//! | Stored durably in the queue | queue full / storage failure | 503 |
//! | | accepted: `202`; repeated delivery id: `200` | |
//!
//! Every outcome is counted in [`METRIC_WEBHOOKS`], so no webhook is dropped silently.
//! Bodies, secrets and signatures are never logged.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use jr_proto::events::v1 as pb;
use jr_storage::BlobStore;
use serde::Deserialize;
use tokio::sync::Semaphore;

use crate::{
    EventQueue, EventsError, IncomingEvent, MAX_KEPT_HEADER_BYTES, Normalized, Provider,
    PushOutcome, RateLimiter, Secret,
};

/// Counter: webhooks received, labels `provider` and `outcome` (`accepted`, `coalesced`,
/// `duplicate`, `not_configured`, `loop`, `headers_too_large`, `busy`, `timeout`, `too_large`,
/// `bad_request`, `bad_signature`, `rate_limited`, `queue_full`, `unavailable`).
pub const METRIC_WEBHOOKS: &str = "jr_events_webhooks_total";
/// Histogram: time from request to answer for webhooks, label `provider`.
pub const METRIC_WEBHOOK_SECONDS: &str = "jr_events_webhook_duration_seconds";

/// Header the Java adapter adds to every webhook it forwards to an SCM plugin endpoint.
const FORWARDED_HEADER: &str = "x-jr-events-forwarded";

/// Seconds a sender is asked to wait when the queue is full or the service is busy.
const RETRY_AFTER_BUSY_SECS: u64 = 30;

/// Where accepted webhooks go.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Migration stage 1: webhooks are mirrored here and also reach the controller directly.
    /// Events are marked `observe_only`; the adapter compares them and never forwards them.
    #[default]
    Observe,
    /// Webhooks reach the controller only through `jr-events`; the adapter forwards them.
    Deliver,
}

/// Limits of the webhook intake. Zero values are raised to 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookConfig {
    /// Largest request body accepted.
    pub max_payload_bytes: usize,
    /// Time allowed to receive the request body.
    pub read_timeout: Duration,
    /// Most webhooks processed at once; more are answered 503.
    pub max_concurrent: usize,
    /// Observe or deliver.
    pub mode: Mode,
}

impl Default for WebhookConfig {
    fn default() -> Self {
        Self {
            // GitHub caps webhook payloads at 25 MB; larger limits are never needed for it.
            max_payload_bytes: 25 * 1024 * 1024,
            read_timeout: Duration::from_secs(30),
            max_concurrent: 256,
            mode: Mode::Observe,
        }
    }
}

impl WebhookConfig {
    fn normalised(mut self) -> Self {
        self.max_payload_bytes = self.max_payload_bytes.max(1);
        self.read_timeout = self.read_timeout.max(Duration::from_millis(1));
        self.max_concurrent = self.max_concurrent.max(1);
        self
    }
}

/// Registers help text for the intake metrics. Call once after installing a recorder.
pub fn describe_webhook_metrics() {
    metrics::describe_counter!(
        METRIC_WEBHOOKS,
        "Webhooks received, by provider and outcome."
    );
    metrics::describe_histogram!(
        METRIC_WEBHOOK_SECONDS,
        metrics::Unit::Seconds,
        "Time to answer a webhook, by provider."
    );
}

/// Shared state of the intake router. Cheap to clone.
pub struct WebhookState<S> {
    queue: EventQueue<S>,
    secrets: Arc<HashMap<Provider, Secret>>,
    limiter: Arc<RateLimiter>,
    cfg: Arc<WebhookConfig>,
    permits: Arc<Semaphore>,
    stopping: Arc<AtomicBool>,
}

impl<S> Clone for WebhookState<S> {
    fn clone(&self) -> Self {
        Self {
            queue: self.queue.clone(),
            secrets: Arc::clone(&self.secrets),
            limiter: Arc::clone(&self.limiter),
            cfg: Arc::clone(&self.cfg),
            permits: Arc::clone(&self.permits),
            stopping: Arc::clone(&self.stopping),
        }
    }
}

impl<S> std::fmt::Debug for WebhookState<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut providers: Vec<&str> = self.secrets.keys().map(|p| p.name()).collect();
        providers.sort_unstable();
        f.debug_struct("WebhookState")
            .field("providers", &providers)
            .field("config", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl<S: BlobStore> WebhookState<S> {
    /// Intake state for `queue`. Only providers with a secret in `secrets` are accepted.
    pub fn new(
        queue: EventQueue<S>,
        secrets: HashMap<Provider, Secret>,
        limiter: RateLimiter,
        config: WebhookConfig,
    ) -> Self {
        let cfg = config.normalised();
        Self {
            queue,
            secrets: Arc::new(secrets),
            limiter: Arc::new(limiter),
            permits: Arc::new(Semaphore::new(cfg.max_concurrent)),
            cfg: Arc::new(cfg),
            stopping: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Answers new webhooks with 503 from now on, so senders retry against another replica
    /// or later.
    pub fn begin_shutdown(&self) {
        self.stopping.store(true, Ordering::Release);
    }
}

/// The intake router: `POST /webhook/{provider}`.
pub fn webhook_router<S: BlobStore>(state: WebhookState<S>) -> Router {
    Router::new()
        .route("/webhook/{provider}", post(receive::<S>))
        .with_state(state)
}

/// The status page for operators: `GET /status`, a small JSON document with the queue depth
/// and mode. Meant for the health and metrics port, not the public webhook port.
pub fn status_router<S: BlobStore>(queue: EventQueue<S>, mode: Mode) -> Router {
    Router::new().route(
        "/status",
        get(move || {
            let st = queue.status();
            async move {
                axum::Json(serde_json::json!({
                    "mode": match mode { Mode::Observe => "observe", Mode::Deliver => "deliver" },
                    "queued": st.queued,
                    "in_flight": st.in_flight,
                    "queued_bytes": st.bytes,
                    "subscribed": st.subscribed,
                    "oldest_received_unix_millis": st.oldest_received_unix_millis,
                }))
            }
        }),
    )
}

async fn receive<S: BlobStore>(
    State(st): State<WebhookState<S>>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let start = std::time::Instant::now();
    let provider = Provider::from_path(&name);
    let label = provider.map_or("unknown", Provider::name);
    let (outcome, response) = handle(&st, provider, headers, body).await;
    metrics::counter!(METRIC_WEBHOOKS, "provider" => label, "outcome" => outcome).increment(1);
    metrics::histogram!(METRIC_WEBHOOK_SECONDS, "provider" => label)
        .record(start.elapsed().as_secs_f64());
    response
}

/// Reads the request body within the size and time limits, or returns the rejection.
async fn read_body<S: BlobStore>(
    st: &WebhookState<S>,
    headers: &HeaderMap,
    body: Body,
) -> Result<Bytes, (&'static str, Response)> {
    let max = st.cfg.max_payload_bytes;
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > u64::try_from(max).unwrap_or(u64::MAX)) {
        return Err(("too_large", too_large()));
    }
    match tokio::time::timeout(st.cfg.read_timeout, axum::body::to_bytes(body, max)).await {
        Err(_) => Err((
            "timeout",
            plain(StatusCode::REQUEST_TIMEOUT, "request body too slow"),
        )),
        Ok(Err(err)) if is_length_limit(&err) => Err(("too_large", too_large())),
        Ok(Err(_)) => Err((
            "bad_request",
            plain(StatusCode::BAD_REQUEST, "cannot read request body"),
        )),
        Ok(Ok(b)) => Ok(b),
    }
}

async fn handle<S: BlobStore>(
    st: &WebhookState<S>,
    provider: Option<Provider>,
    headers: HeaderMap,
    body: Body,
) -> (&'static str, Response) {
    if st.stopping.load(Ordering::Acquire) {
        return ("unavailable", busy("shutting down"));
    }
    let Some((provider, secret)) =
        provider.and_then(|p| st.secrets.get(&p).map(|s| (p, s.clone())))
    else {
        return (
            "not_configured",
            plain(StatusCode::NOT_FOUND, "no such webhook endpoint"),
        );
    };
    let kept = match kept_headers(provider, &headers) {
        Ok(kept) => kept,
        Err(rejected) => return rejected,
    };
    let Ok(_permit) = Arc::clone(&st.permits).try_acquire_owned() else {
        return ("busy", busy("too many webhooks in progress"));
    };
    let body = match read_body(st, &headers, body).await {
        Ok(b) => b,
        Err(rejected) => return rejected,
    };
    let Some(event_type) = provider.event_type(&headers) else {
        return (
            "bad_request",
            plain(StatusCode::BAD_REQUEST, "missing event type header"),
        );
    };

    // Signature check and JSON parsing are CPU work proportional to the body (R6).
    let checked = tokio::task::spawn_blocking({
        let headers = headers.clone();
        let body = body.clone();
        let event_type = event_type.clone();
        move || {
            provider.verify(&secret, &headers, &body)?;
            Ok(Normalized::from_payload(provider, &event_type, &body))
        }
    })
    .await;
    let normalized = match checked {
        Ok(Ok(n)) => n,
        Ok(Err::<_, crate::SignatureError>(err)) => {
            tracing::debug!(provider = provider.name(), error = %err, "webhook rejected");
            return (
                "bad_signature",
                plain(StatusCode::UNAUTHORIZED, "invalid signature"),
            );
        }
        Err(err) => {
            tracing::error!(error = %err, "webhook check task failed");
            return (
                "unavailable",
                plain(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
            );
        }
    };

    if let Err(wait) = st.limiter.check(&normalized.repository) {
        let mut resp = plain(
            StatusCode::TOO_MANY_REQUESTS,
            "rate limit for this repository",
        );
        set_retry_after(&mut resp, wait.as_secs().saturating_add(1));
        return ("rate_limited", resp);
    }

    let event = IncomingEvent {
        provider,
        delivery_id: provider.delivery_id(&headers),
        headers: kept,
        event_type,
        normalized,
        payload: body,
        observe_only: st.cfg.mode == Mode::Observe,
    };
    match st.queue.push(event).await {
        Ok(PushOutcome::Enqueued(_)) => ("accepted", plain(StatusCode::ACCEPTED, "accepted")),
        Ok(PushOutcome::Coalesced(_)) => ("coalesced", plain(StatusCode::ACCEPTED, "accepted")),
        Ok(PushOutcome::Duplicate) => ("duplicate", plain(StatusCode::OK, "duplicate delivery")),
        Err(EventsError::QueueFull { .. }) => ("queue_full", busy("queue full")),
        Err(err) => {
            tracing::warn!(error = %err, "could not queue a webhook");
            ("unavailable", busy("storage unavailable"))
        }
    }
}

/// The headers to keep with the event, or the rejection: a request the adapter forwarded
/// (a forwarding loop), or kept headers over [`MAX_KEPT_HEADER_BYTES`].
fn kept_headers(
    provider: Provider,
    headers: &HeaderMap,
) -> Result<Vec<pb::Header>, (&'static str, Response)> {
    if headers.contains_key(FORWARDED_HEADER) {
        // The adapter's forward came back here (the ingress routes the plugin's path to
        // jr-events, or the forward base URL points at it). Accepting it would answer 200
        // "duplicate" and the adapter would acknowledge a webhook no plugin ever received.
        return Err((
            "loop",
            plain(
                StatusCode::MISDIRECTED_REQUEST,
                "forwarding loop: this webhook was forwarded by the jr-events adapter; \
                 point its forward base URL at Jenkins, not at jr-events",
            ),
        ));
    }
    let kept = provider.kept(headers);
    let kept_bytes = kept.iter().fold(0usize, |n, h| {
        n.saturating_add(h.name.len()).saturating_add(h.value.len())
    });
    if kept_bytes > MAX_KEPT_HEADER_BYTES {
        return Err((
            "headers_too_large",
            plain(
                StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
                "webhook headers too large",
            ),
        ));
    }
    Ok(kept)
}

fn is_length_limit(err: &axum::Error) -> bool {
    // `to_bytes` wraps http-body-util's `LengthLimitError`; it is not re-exported, so match
    // on the source chain's message.
    let mut source: Option<&dyn std::error::Error> = Some(err);
    while let Some(e) = source {
        if e.to_string().contains("length limit") {
            return true;
        }
        source = e.source();
    }
    false
}

fn plain(status: StatusCode, msg: &'static str) -> Response {
    (status, msg).into_response()
}

fn too_large() -> Response {
    plain(StatusCode::PAYLOAD_TOO_LARGE, "payload too large")
}

fn busy(msg: &'static str) -> Response {
    let mut resp = plain(StatusCode::SERVICE_UNAVAILABLE, msg);
    set_retry_after(&mut resp, RETRY_AFTER_BUSY_SECS);
    resp
}

fn set_retry_after(resp: &mut Response, secs: u64) {
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(secs));
}
