//! gRPC API of `jr-fingerprints`: `jr.fingerprints.v1.FingerprintService` on top of
//! [`FingerprintStore`].
//!
//! Contract: `proto/jr/fingerprints/v1/fingerprints.proto`. Design and limits:
//! `docs/components/fingerprints.md`. Every call is a single request and response; there are
//! no streams and no in-memory state besides the configuration, so a failed call leaves
//! nothing behind.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use jr_proto::common::v1::info_service_server::InfoServiceServer;
use jr_proto::fingerprints::v1 as pb;
use jr_storage::{BlobStore, StorageError};
use pb::fingerprint_service_server::{FingerprintService, FingerprintServiceServer};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Code, Request, Response, Status};

use crate::{
    FingerprintError, FingerprintId, FingerprintStore, InfoServiceImpl, ServingState, TlsSettings,
};

/// Counter: RPCs started, label `method`.
pub const METRIC_RPC_REQUESTS: &str = "jr_fingerprints_rpc_requests_total";
/// Counter: RPCs that ended with an error, labels `method` and `code`.
pub const METRIC_RPC_ERRORS: &str = "jr_fingerprints_rpc_errors_total";
/// Histogram: duration of calls in seconds, label `method`.
pub const METRIC_RPC_SECONDS: &str = "jr_fingerprints_rpc_duration_seconds";

/// Extra room above the data limits for protobuf framing.
const MESSAGE_OVERHEAD: usize = 64 * 1024;
/// Upper bound on the encoded size of one id in a `ListResponse` (32 characters plus framing).
const LISTED_ID_BYTES: usize = 40;

/// The RPC names used as the `method` label.
const METHODS: [&str; 5] = ["save", "load", "delete", "is_ready", "list"];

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
}

/// Limits of the gRPC API. Every value is bounded; zero values are raised to 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintServiceConfig {
    /// Ids per `List` page when the request asks for 0.
    pub default_page_size: u32,
    /// Server cap on `ListRequest.page_size`.
    pub max_page_size: u32,
    /// Maximum concurrent HTTP/2 streams (calls) per client connection.
    pub max_concurrent_streams: u32,
}

impl Default for FingerprintServiceConfig {
    fn default() -> Self {
        Self {
            default_page_size: 1000,
            max_page_size: 10_000,
            max_concurrent_streams: 256,
        }
    }
}

impl FingerprintServiceConfig {
    fn normalised(mut self) -> Self {
        self.max_page_size = self.max_page_size.max(1);
        self.default_page_size = self.default_page_size.clamp(1, self.max_page_size);
        self.max_concurrent_streams = self.max_concurrent_streams.max(1);
        self
    }
}

/// The `FingerprintService` implementation. Cheap to clone; clones share all state.
pub struct FingerprintsService<S> {
    inner: Arc<Inner<S>>,
}

struct Inner<S> {
    store: FingerprintStore<S>,
    cfg: FingerprintServiceConfig,
    stopping: AtomicBool,
}

impl<S> Clone for FingerprintsService<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S> fmt::Debug for FingerprintsService<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FingerprintsService")
            .field("config", &self.inner.cfg)
            .finish_non_exhaustive()
    }
}

impl<S: BlobStore> FingerprintsService<S> {
    /// Creates the service over `store`.
    pub fn new(store: FingerprintStore<S>, config: FingerprintServiceConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                cfg: config.normalised(),
                stopping: AtomicBool::new(false),
            }),
        }
    }

    /// The effective (normalised) configuration.
    pub fn config(&self) -> &FingerprintServiceConfig {
        &self.inner.cfg
    }

    /// Marks the service as shutting down: `IsReady` answers `false` from now on, so the
    /// adapter stops sending work while running calls finish.
    pub fn begin_shutdown(&self) {
        self.inner.stopping.store(true, Ordering::Release);
    }

    /// Wraps the service in a tonic server with message size limits set from the config.
    pub fn into_server(self) -> FingerprintServiceServer<Self> {
        let record = self.inner.store.options().max_record_bytes;
        let page = usize::try_from(self.inner.cfg.max_page_size)
            .unwrap_or(usize::MAX)
            .saturating_mul(LISTED_ID_BYTES);
        FingerprintServiceServer::new(self)
            .max_decoding_message_size(record.saturating_add(MESSAGE_OVERHEAD))
            .max_encoding_message_size(record.max(page).saturating_add(MESSAGE_OVERHEAD))
    }
}

/// Everything on the gRPC port besides the fingerprint service itself.
#[derive(Debug, Default)]
pub struct ServeOptions {
    /// TLS settings from [`TlsConfig::load`](crate::TlsConfig::load); `None` is plaintext.
    pub tls: Option<TlsSettings>,
    /// State behind `grpc.health.v1.Health`. `None` reports always serving (tests).
    pub health: Option<ServingState>,
}

/// Serves `service` on `listener` until `shutdown` completes, then lets running calls finish.
///
/// The port also serves `grpc.health.v1.Health` and `jr.common.v1.InfoService`.
pub async fn serve<S: BlobStore>(
    listener: tokio::net::TcpListener,
    service: FingerprintsService<S>,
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
        // One span per call. Its parent is the caller's W3C `traceparent`, if any. No ids or
        // job names in fields.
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
        .tcp_nodelay(true)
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
        .serve_with_incoming_shutdown(TcpListenerStream::new(listener), shutdown)
        .await
}

#[tonic::async_trait]
impl<S: BlobStore> FingerprintService for FingerprintsService<S> {
    async fn save(
        &self,
        request: Request<pb::SaveRequest>,
    ) -> Result<Response<pb::SaveResponse>, Status> {
        observe("save", self.inner.save(request.into_inner())).await
    }

    async fn load(
        &self,
        request: Request<pb::LoadRequest>,
    ) -> Result<Response<pb::LoadResponse>, Status> {
        observe("load", self.inner.load(request.into_inner())).await
    }

    async fn delete(
        &self,
        request: Request<pb::DeleteRequest>,
    ) -> Result<Response<pb::DeleteResponse>, Status> {
        observe("delete", self.inner.delete(request.into_inner())).await
    }

    async fn is_ready(
        &self,
        _request: Request<pb::IsReadyRequest>,
    ) -> Result<Response<pb::IsReadyResponse>, Status> {
        observe("is_ready", self.inner.is_ready()).await
    }

    async fn list(
        &self,
        request: Request<pb::ListRequest>,
    ) -> Result<Response<pb::ListResponse>, Status> {
        observe("list", self.inner.list(request.into_inner())).await
    }
}

impl<S: BlobStore> Inner<S> {
    async fn save(&self, req: pb::SaveRequest) -> Result<pb::SaveResponse, Status> {
        let fp = req
            .fingerprint
            .ok_or_else(|| Status::invalid_argument("fingerprint is required"))?;
        self.store.save(&fp).await.map_err(|e| status_from(&e))?;
        Ok(pb::SaveResponse {})
    }

    async fn load(&self, req: pb::LoadRequest) -> Result<pb::LoadResponse, Status> {
        let id = parse_id(&req.id)?;
        let fp = self.store.load(&id).await.map_err(|e| status_from(&e))?;
        Ok(pb::LoadResponse {
            found: fp.is_some(),
            fingerprint: fp,
        })
    }

    async fn delete(&self, req: pb::DeleteRequest) -> Result<pb::DeleteResponse, Status> {
        let id = parse_id(&req.id)?;
        self.store.delete(&id).await.map_err(|e| status_from(&e))?;
        Ok(pb::DeleteResponse {})
    }

    async fn is_ready(&self) -> Result<pb::IsReadyResponse, Status> {
        if self.stopping.load(Ordering::Acquire) {
            return Ok(pb::IsReadyResponse { ready: false });
        }
        let ready = match self.store.check().await {
            Ok(()) => true,
            Err(err) => {
                tracing::debug!(error = %err, "IsReady: storage check failed");
                false
            }
        };
        Ok(pb::IsReadyResponse { ready })
    }

    async fn list(&self, req: pb::ListRequest) -> Result<pb::ListResponse, Status> {
        let after = if req.page_token.is_empty() {
            None
        } else {
            Some(
                FingerprintId::parse(&req.page_token)
                    .map_err(|_| Status::invalid_argument("invalid page_token"))?,
            )
        };
        let size = match req.page_size {
            0 => self.cfg.default_page_size,
            n => n.min(self.cfg.max_page_size),
        };
        let page = self
            .store
            .list(after.as_ref(), usize::try_from(size).unwrap_or(usize::MAX))
            .await
            .map_err(|e| status_from(&e))?;
        Ok(pb::ListResponse {
            ids: page
                .ids
                .into_iter()
                .map(|id| id.as_str().to_owned())
                .collect(),
            next_page_token: page
                .next
                .map(|id| id.as_str().to_owned())
                .unwrap_or_default(),
        })
    }
}

fn parse_id(id: &str) -> Result<FingerprintId, Status> {
    FingerprintId::parse(id).map_err(|e| status_from(&e))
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

/// Maps a [`FingerprintError`] to the gRPC status the Java adapter acts on.
///
/// | Error | Code |
/// |---|---|
/// | `InvalidId`, `Invalid`, `TooLarge` | `INVALID_ARGUMENT` |
/// | `Timeout`, `Storage` timeout | `DEADLINE_EXCEEDED` |
/// | other `Storage` | `UNAVAILABLE` |
/// | `Corrupt` | `DATA_LOSS` |
/// | `UnsupportedFormat`, `Key` | `INTERNAL` |
pub fn status_from(err: &FingerprintError) -> Status {
    let msg = err.to_string();
    let status = match err {
        FingerprintError::InvalidId(_)
        | FingerprintError::Invalid(_)
        | FingerprintError::TooLarge { .. } => Status::invalid_argument(msg),
        FingerprintError::Timeout { .. }
        | FingerprintError::Storage(StorageError::Timeout { .. }) => Status::deadline_exceeded(msg),
        FingerprintError::Storage(_) => Status::unavailable(msg),
        FingerprintError::Corrupt { .. } => Status::data_loss(msg),
        FingerprintError::UnsupportedFormat { .. } | FingerprintError::Key(_) => {
            Status::internal(msg)
        }
    };
    if matches!(
        status.code(),
        Code::Unavailable | Code::DataLoss | Code::Internal | Code::DeadlineExceeded
    ) {
        tracing::warn!(error = %err, code = ?status.code(), "fingerprint operation failed");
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
                FingerprintError::InvalidId("x".into()),
                Code::InvalidArgument,
            ),
            (
                FingerprintError::TooLarge { size: 2, max: 1 },
                Code::InvalidArgument,
            ),
            (
                FingerprintError::Timeout {
                    op: "get",
                    after: Duration::from_secs(1),
                },
                Code::DeadlineExceeded,
            ),
            (
                FingerprintError::Storage(StorageError::CorruptKey("k".into())),
                Code::Unavailable,
            ),
            (
                FingerprintError::Corrupt {
                    key: "k".into(),
                    reason: "r".into(),
                },
                Code::DataLoss,
            ),
            (
                FingerprintError::UnsupportedFormat {
                    key: "k".into(),
                    version: 9,
                },
                Code::Internal,
            ),
        ];
        for (err, code) in cases {
            assert_eq!(status_from(&err).code(), code, "{err}");
        }
    }

    #[test]
    fn zero_limits_are_raised() {
        let cfg = FingerprintServiceConfig {
            default_page_size: 0,
            max_page_size: 0,
            max_concurrent_streams: 0,
        }
        .normalised();
        assert_eq!(cfg.default_page_size, 1);
        assert_eq!(cfg.max_page_size, 1);
        assert_eq!(cfg.max_concurrent_streams, 1);
        let capped = FingerprintServiceConfig {
            default_page_size: 50,
            max_page_size: 10,
            max_concurrent_streams: 1,
        }
        .normalised();
        assert_eq!(capped.default_page_size, 10);
    }
}
