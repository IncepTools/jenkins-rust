//! gRPC API of `jr-events`: `jr.events.v1.EventService` on top of [`EventQueue`].
//!
//! Contract: `proto/jr/events/v1/events.proto`. Design and limits: `docs/components/events.md`.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jr_proto::common::v1::info_service_server::InfoServiceServer;
use jr_proto::events::v1 as pb;
use jr_storage::{BlobStore, StorageError};
use pb::event_service_server::{EventService, EventServiceServer};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Code, Request, Response, Status};

use crate::{EventQueue, EventsError, InfoServiceImpl, ServingState, TlsSettings};

/// Counter: RPCs started, label `method`.
pub const METRIC_RPC_REQUESTS: &str = "jr_events_rpc_requests_total";
/// Counter: RPCs that ended with an error, labels `method` and `code`.
pub const METRIC_RPC_ERRORS: &str = "jr_events_rpc_errors_total";
/// Histogram: duration of unary calls (and of setting up a stream) in seconds, label `method`.
pub const METRIC_RPC_SECONDS: &str = "jr_events_rpc_duration_seconds";

/// Extra room above the data limits for protobuf framing and headers.
const MESSAGE_OVERHEAD: usize = 256 * 1024;
/// Upper bound on the encoded size of one sequence in an `AckRequest`.
const SEQUENCE_BYTES: usize = 11;

/// The RPC names used as the `method` label.
const METHODS: [&str; 3] = ["subscribe", "ack", "get_status"];

/// Registers help text for the metrics above and creates the request counter of every method
/// at 0, so `/metrics` lists them before the first call. Call once after installing a recorder.
pub fn describe_metrics() {
    for method in METHODS {
        metrics::counter!(METRIC_RPC_REQUESTS, "method" => method).increment(0);
    }
    metrics::describe_counter!(METRIC_RPC_REQUESTS, "gRPC calls started, by method.");
    metrics::describe_counter!(
        METRIC_RPC_ERRORS,
        "gRPC calls that failed, by method and status code."
    );
    metrics::describe_histogram!(
        METRIC_RPC_SECONDS,
        metrics::Unit::Seconds,
        "Duration of gRPC calls, by method."
    );
    metrics::describe_gauge!(crate::METRIC_QUEUE_EVENTS, "Events in the queue.");
    metrics::describe_gauge!(
        crate::METRIC_QUEUE_BYTES,
        "Payload and kept header bytes in the queue."
    );
    metrics::describe_counter!(
        crate::METRIC_DELIVERED,
        "Events sent to the subscriber, redeliveries included."
    );
    metrics::describe_counter!(crate::METRIC_ACKED, "Events removed by an acknowledgement.");
    metrics::describe_counter!(
        crate::METRIC_CORRUPT,
        "Stored events that could not be read and were skipped (kept in storage)."
    );
    crate::describe_webhook_metrics();
}

/// Limits of the gRPC API. Zero values are raised to 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventServiceConfig {
    /// Events in flight when `SubscribeRequest.max_in_flight` is 0.
    pub default_max_in_flight: u32,
    /// Server cap on `SubscribeRequest.max_in_flight`.
    pub max_in_flight: u32,
    /// Most sequences in one `AckRequest`.
    pub max_ack_sequences: usize,
    /// Largest event payload, for the encoding size limit (the webhook body limit).
    pub max_payload_bytes: usize,
    /// Maximum concurrent HTTP/2 streams per gRPC connection.
    pub max_concurrent_streams: u32,
    /// Report `observe_only` in `GetStatus`.
    pub observe_only: bool,
}

impl Default for EventServiceConfig {
    fn default() -> Self {
        Self {
            default_max_in_flight: 64,
            max_in_flight: 1024,
            max_ack_sequences: 10_000,
            max_payload_bytes: crate::WebhookConfig::default().max_payload_bytes,
            max_concurrent_streams: 256,
            observe_only: true,
        }
    }
}

impl EventServiceConfig {
    fn normalised(mut self) -> Self {
        self.max_in_flight = self.max_in_flight.max(1);
        self.default_max_in_flight = self.default_max_in_flight.clamp(1, self.max_in_flight);
        self.max_ack_sequences = self.max_ack_sequences.max(1);
        self.max_payload_bytes = self.max_payload_bytes.max(1);
        self.max_concurrent_streams = self.max_concurrent_streams.max(1);
        self
    }
}

/// The `EventService` implementation. Cheap to clone; clones share all state.
pub struct EventsService<S> {
    inner: Arc<Inner<S>>,
}

struct Inner<S> {
    queue: EventQueue<S>,
    cfg: EventServiceConfig,
}

impl<S> Clone for EventsService<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S> fmt::Debug for EventsService<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventsService")
            .field("config", &self.inner.cfg)
            .finish_non_exhaustive()
    }
}

impl<S: BlobStore> EventsService<S> {
    /// Creates the service over `queue`.
    pub fn new(queue: EventQueue<S>, config: EventServiceConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                queue,
                cfg: config.normalised(),
            }),
        }
    }

    /// The effective (normalised) configuration.
    pub fn config(&self) -> &EventServiceConfig {
        &self.inner.cfg
    }

    /// Ends open `Subscribe` streams so the server can stop; queued events stay stored.
    pub fn begin_shutdown(&self) {
        self.inner.queue.begin_shutdown();
    }

    /// Wraps the service in a tonic server with message size limits set from the config.
    pub fn into_server(self) -> EventServiceServer<Self> {
        let ack = self
            .inner
            .cfg
            .max_ack_sequences
            .saturating_mul(SEQUENCE_BYTES);
        let event = self.inner.cfg.max_payload_bytes;
        EventServiceServer::new(self)
            .max_decoding_message_size(ack.saturating_add(MESSAGE_OVERHEAD))
            .max_encoding_message_size(event.saturating_add(MESSAGE_OVERHEAD))
    }
}

/// Everything on the gRPC port besides the event service itself.
#[derive(Debug, Default)]
pub struct ServeOptions {
    /// TLS settings from [`TlsConfig::load`](crate::TlsConfig::load); `None` is plaintext.
    pub tls: Option<TlsSettings>,
    /// State behind `grpc.health.v1.Health`. `None` reports always serving (tests).
    pub health: Option<ServingState>,
}

/// Serves `service` on `listener` until `shutdown` completes, then lets running calls finish.
///
/// The port also serves `grpc.health.v1.Health` and `jr.common.v1.InfoService`. Call
/// [`EventsService::begin_shutdown`] together with `shutdown`, or open `Subscribe` streams
/// keep the server running.
pub async fn serve<S: BlobStore>(
    listener: tokio::net::TcpListener,
    service: EventsService<S>,
    options: ServeOptions,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<(), tonic::transport::Error> {
    let health = if let Some(state) = options.health {
        state
    } else {
        let state = ServingState::new(jr_common::Readiness::new()).await;
        state.set_ready(true).await;
        state
    };
    let mut builder = tonic::transport::Server::builder()
        // One span per call. Its parent is the caller's W3C `traceparent`, if any. No
        // repository names or payloads in fields.
        .trace_fn(|req| {
            let span = tracing::info_span!(
                "grpc",
                otel.name = %req.uri().path(),
                otel.kind = "server",
                rpc.system = "grpc",
                rpc.method = %req.uri().path(),
            );
            jr_common::set_parent_from_headers(&span, req.headers());
            span
        })
        // TCP_NODELAY is set by `jr_common::grpc_incoming` below: tonic's `tcp_nodelay` builder
        // option is ignored by `serve_with_incoming_shutdown`. Without it every `Ack` answer
        // waited for the client's delayed TCP acknowledgement (about 24 ms on Linux loopback),
        // which capped the adapter at about 40 forwarded events per second.
        .http2_keepalive_interval(Some(Duration::from_secs(30)))
        .http2_keepalive_timeout(Some(Duration::from_secs(10)))
        .max_concurrent_streams(Some(service.inner.cfg.max_concurrent_streams));
    if let Some(tls) = options.tls {
        builder = builder.tls_config(tls.config)?;
    }
    builder
        .add_service(service.into_server())
        .add_service(health.health_server())
        .add_service(InfoServiceServer::new(InfoServiceImpl))
        .serve_with_incoming_shutdown(jr_common::grpc_incoming(listener), shutdown)
        .await
}

#[tonic::async_trait]
impl<S: BlobStore> EventService for EventsService<S> {
    type SubscribeStream = ReceiverStream<Result<pb::Event, Status>>;

    async fn subscribe(
        &self,
        request: Request<pb::SubscribeRequest>,
    ) -> Result<Response<Self::SubscribeStream>, Status> {
        let inner = Arc::clone(&self.inner);
        observe("subscribe", async move {
            Ok(inner.subscribe(request.into_inner().max_in_flight))
        })
        .await
    }

    async fn ack(
        &self,
        request: Request<pb::AckRequest>,
    ) -> Result<Response<pb::AckResponse>, Status> {
        observe("ack", self.inner.ack(request.into_inner())).await
    }

    async fn get_status(
        &self,
        _request: Request<pb::GetStatusRequest>,
    ) -> Result<Response<pb::GetStatusResponse>, Status> {
        observe("get_status", async { Ok(self.inner.status()) }).await
    }
}

impl<S: BlobStore> Inner<S> {
    fn subscribe(&self, max_in_flight: u32) -> ReceiverStream<Result<pb::Event, Status>> {
        let max = match max_in_flight {
            0 => self.cfg.default_max_in_flight,
            n => n.min(self.cfg.max_in_flight),
        };
        let sub = self.queue.subscribe();
        tracing::info!(max_in_flight = max, "subscriber connected");
        // One slot: the in-flight limit, not this channel, bounds what is outstanding.
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            loop {
                let next = tokio::select! {
                    next = sub.next(u64::from(max)) => next,
                    () = tx.closed() => break,
                };
                match next {
                    None => break,
                    Some(Ok(event)) => {
                        if tx.send(Ok(event)).await.is_err() {
                            break;
                        }
                    }
                    Some(Err(err)) => {
                        let _ = tx.send(Err(status_from(&err))).await;
                        break;
                    }
                }
            }
            // Dropping `sub` makes unacknowledged events deliverable again.
            drop(sub);
            tracing::info!("subscriber stream ended");
        });
        ReceiverStream::new(rx)
    }

    async fn ack(&self, req: pb::AckRequest) -> Result<pb::AckResponse, Status> {
        if req.sequences.len() > self.cfg.max_ack_sequences {
            return Err(Status::invalid_argument(format!(
                "at most {} sequences per Ack",
                self.cfg.max_ack_sequences
            )));
        }
        let removed = self
            .queue
            .ack(&req.sequences)
            .await
            .map_err(|e| status_from(&e))?;
        Ok(pb::AckResponse { removed })
    }

    fn status(&self) -> pb::GetStatusResponse {
        let st = self.queue.status();
        pb::GetStatusResponse {
            queued: st.queued,
            in_flight: st.in_flight,
            queued_bytes: st.bytes,
            observe_only: self.cfg.observe_only,
            subscribed: st.subscribed,
            oldest_received_unix_millis: st.oldest_received_unix_millis,
        }
    }
}

async fn observe<T>(
    method: &'static str,
    call: impl Future<Output = Result<T, Status>>,
) -> Result<Response<T>, Status> {
    metrics::counter!(METRIC_RPC_REQUESTS, "method" => method).increment(1);
    let start = Instant::now();
    let result = call.await;
    metrics::histogram!(METRIC_RPC_SECONDS, "method" => method)
        .record(start.elapsed().as_secs_f64());
    if let Err(status) = &result {
        metrics::counter!(
            METRIC_RPC_ERRORS,
            "method" => method,
            "code" => code_label(status.code())
        )
        .increment(1);
    }
    result.map(Response::new)
}

fn code_label(code: Code) -> &'static str {
    match code {
        Code::Ok => "OK",
        Code::Cancelled => "CANCELLED",
        Code::Unknown => "UNKNOWN",
        Code::InvalidArgument => "INVALID_ARGUMENT",
        Code::DeadlineExceeded => "DEADLINE_EXCEEDED",
        Code::NotFound => "NOT_FOUND",
        Code::AlreadyExists => "ALREADY_EXISTS",
        Code::PermissionDenied => "PERMISSION_DENIED",
        Code::ResourceExhausted => "RESOURCE_EXHAUSTED",
        Code::FailedPrecondition => "FAILED_PRECONDITION",
        Code::Aborted => "ABORTED",
        Code::OutOfRange => "OUT_OF_RANGE",
        Code::Unimplemented => "UNIMPLEMENTED",
        Code::Internal => "INTERNAL",
        Code::Unavailable => "UNAVAILABLE",
        Code::DataLoss => "DATA_LOSS",
        Code::Unauthenticated => "UNAUTHENTICATED",
    }
}

/// Maps an [`EventsError`] to the gRPC status the Java adapter acts on.
///
/// | Error | Code |
/// |---|---|
/// | `QueueFull` | `RESOURCE_EXHAUSTED` |
/// | `Timeout`, `Storage` timeout | `DEADLINE_EXCEEDED` |
/// | other `Storage` | `UNAVAILABLE` |
/// | `Corrupt` | `DATA_LOSS` |
/// | `UnsupportedFormat`, `Key` | `INTERNAL` |
pub fn status_from(err: &EventsError) -> Status {
    let msg = err.to_string();
    let status = match err {
        EventsError::QueueFull { .. } => Status::resource_exhausted(msg),
        EventsError::Timeout { .. } | EventsError::Storage(StorageError::Timeout { .. }) => {
            Status::deadline_exceeded(msg)
        }
        EventsError::Storage(_) => Status::unavailable(msg),
        EventsError::Corrupt { .. } => Status::data_loss(msg),
        EventsError::UnsupportedFormat { .. } | EventsError::Key(_) => Status::internal(msg),
    };
    if matches!(
        status.code(),
        Code::Unavailable | Code::DataLoss | Code::Internal | Code::DeadlineExceeded
    ) {
        tracing::warn!(error = %err, code = ?status.code(), "event queue operation failed");
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_map_to_expected_codes() {
        let cases = [
            (
                EventsError::QueueFull {
                    events: 1,
                    bytes: 1,
                },
                Code::ResourceExhausted,
            ),
            (
                EventsError::Timeout {
                    op: "get",
                    after: Duration::from_secs(1),
                },
                Code::DeadlineExceeded,
            ),
            (
                EventsError::Storage(StorageError::CorruptKey("k".into())),
                Code::Unavailable,
            ),
            (
                EventsError::Corrupt {
                    key: "k".into(),
                    reason: "r".into(),
                },
                Code::DataLoss,
            ),
            (
                EventsError::UnsupportedFormat {
                    key: "k".into(),
                    version: 9,
                },
                Code::Internal,
            ),
        ];
        for (err, code) in cases {
            assert_eq!(status_from(&err).code(), code, "{err}");
        }
        for code in [
            Code::Ok,
            Code::Cancelled,
            Code::Unauthenticated,
            Code::Aborted,
        ] {
            assert!(
                code_label(code)
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b == b'_')
            );
        }
    }

    #[test]
    fn zero_limits_are_raised() {
        let cfg = EventServiceConfig {
            default_max_in_flight: 0,
            max_in_flight: 0,
            max_ack_sequences: 0,
            max_payload_bytes: 0,
            max_concurrent_streams: 0,
            observe_only: false,
        }
        .normalised();
        assert_eq!(cfg.default_max_in_flight, 1);
        assert_eq!(cfg.max_in_flight, 1);
        assert_eq!(cfg.max_ack_sequences, 1);
        assert_eq!(cfg.max_concurrent_streams, 1);
        let capped = EventServiceConfig {
            default_max_in_flight: 50,
            max_in_flight: 10,
            ..EventServiceConfig::default()
        }
        .normalised();
        assert_eq!(capped.default_max_in_flight, 10);
    }
}
