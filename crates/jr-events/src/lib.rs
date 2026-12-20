//! Core of `jr-events`: a webhook gateway in front of the Jenkins controller.
//!
//! SCM providers (GitHub, GitLab, Gitea, Bitbucket) send webhooks to
//! `POST /webhook/<provider>` ([`webhook_router`]). Each one is checked against the
//! provider's secret ([`Provider::verify`]), read for its repository, ref and head commit
//! ([`Normalized`]), de-duplicated by delivery id, optionally coalesced, and stored in a
//! durable, bounded queue ([`EventQueue`]) on a [`jr_storage::BlobStore`].
//!
//! The controller's Java adapter subscribes over gRPC (`jr.events.v1.EventService`, see
//! `proto/jr/events/v1/events.proto`), which is [`EventsService`]. It re-posts each event's
//! original payload and headers to the SCM plugin's own endpoint ("Forward" mode) at a pace
//! the controller can take, and acknowledges it. Delivery is at least once and in queue order.
//!
//! In observe-only mode ([`Mode::Observe`], the default), events are marked `observe_only`:
//! the controller also receives the webhooks directly, and the adapter only compares.
//! Design: `docs/components/events.md`.

mod error;
mod grpc;
mod health;
mod limiter;
mod listener;
mod normalize;
mod provider;
mod queue;
mod record;
mod tls;
mod webhook;

pub use error::EventsError;
pub use grpc::{
    EventServiceConfig, EventsService, METRIC_RPC_ERRORS, METRIC_RPC_REQUESTS, METRIC_RPC_SECONDS,
    ServeOptions, describe_metrics, serve, status_from,
};
pub use health::{
    API_PACKAGES, EVENT_SERVICE_NAME, InfoServiceImpl, ServingState, info, run_storage_probe,
};
pub use limiter::RateLimiter;
pub use listener::{ConnectionLimits, LimitedStream, WebhookListener};
pub use normalize::{MAX_REPOSITORY_URLS, Normalized, RefChange};
pub use provider::{MAX_KEPT_HEADER_BYTES, PROVIDERS, Provider, Secret, SignatureError};
pub use queue::{
    EventQueue, IncomingEvent, METRIC_ACKED, METRIC_CORRUPT, METRIC_DELIVERED, METRIC_QUEUE_BYTES,
    METRIC_QUEUE_EVENTS, PushOutcome, QueueOptions, QueueStatus, Subscription,
};
pub use record::{RECORD_FORMAT, decode_record, encode_record};
pub use tls::{ClientAuth, TlsConfig, TlsError, TlsSettings, install_crypto_provider};
pub use webhook::{
    METRIC_WEBHOOK_SECONDS, METRIC_WEBHOOKS, Mode, WebhookConfig, WebhookState,
    describe_webhook_metrics, status_router, webhook_router,
};
