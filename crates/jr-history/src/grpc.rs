//! gRPC API of `jr-history`: `jr.history.v1.HistoryService` on top of [`HistoryStore`].
//!
//! Contract: `proto/jr/history/v1/history.proto`. Design and limits:
//! `docs/components/history.md`. Every call is a single request and response with bounded work;
//! there are no streams.

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use jr_proto::common::v1::info_service_server::InfoServiceServer;
use jr_proto::history::v1 as pb;
use jr_storage::{BlobStore, StorageError};
use pb::history_service_server::{HistoryService, HistoryServiceServer};
use tonic::{Code, Request, Response, Status};

use crate::model::{BuildFilter, JobName, MAX_JOB_NAME_BYTES, SearchKey, check_number};
use crate::{HistoryError, HistoryStore, InfoServiceImpl, ServingState, TlsSettings};

/// Counter: RPCs started, label `method`.
pub const METRIC_RPC_REQUESTS: &str = "jr_history_rpc_requests_total";
/// Counter: RPCs that ended with an error, labels `method` and `code`.
pub const METRIC_RPC_ERRORS: &str = "jr_history_rpc_errors_total";
/// Histogram: duration of calls in seconds, label `method`.
pub const METRIC_RPC_SECONDS: &str = "jr_history_rpc_duration_seconds";
/// Counter: `SearchBuilds` calls refused as too broad.
pub const METRIC_TOO_BROAD: &str = "jr_history_search_too_broad_total";

/// Extra room above the data limits for protobuf framing.
const MESSAGE_OVERHEAD: usize = 64 * 1024;

/// The RPC names used as the `method` label.
const METHODS: [&str; 10] = [
    "put_build",
    "delete_build",
    "delete_job",
    "rename_job",
    "set_job_indexed",
    "get_job",
    "get_build",
    "list_builds",
    "search_builds",
    "is_ready",
];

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
    metrics::describe_counter!(
        METRIC_TOO_BROAD,
        "SearchBuilds calls refused because they needed more than the scan budget."
    );
}

/// Limits of the gRPC API. Every value is bounded; zero values are raised to 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryServiceConfig {
    /// Builds per page when a request asks for 0. Jenkins' history widget shows 30.
    pub default_page_size: u32,
    /// Server cap on a request's `limit`.
    pub max_page_size: u32,
    /// Most builds one `ListBuilds` or `SearchBuilds` call looks at.
    pub max_scan_builds: u32,
    /// Most jobs one `SearchBuilds` call may name.
    pub max_search_jobs: u32,
    /// Maximum concurrent HTTP/2 streams (calls) per client connection.
    pub max_concurrent_streams: u32,
}

impl Default for HistoryServiceConfig {
    fn default() -> Self {
        Self {
            default_page_size: 30,
            max_page_size: 1000,
            max_scan_builds: 50_000,
            max_search_jobs: 2000,
            max_concurrent_streams: 256,
        }
    }
}

impl HistoryServiceConfig {
    fn normalised(mut self) -> Self {
        self.max_page_size = self.max_page_size.max(1);
        self.default_page_size = self.default_page_size.clamp(1, self.max_page_size);
        self.max_scan_builds = self.max_scan_builds.max(1);
        self.max_search_jobs = self.max_search_jobs.max(1);
        self.max_concurrent_streams = self.max_concurrent_streams.max(1);
        self
    }

    fn limit(&self, asked: u32) -> usize {
        let n = match asked {
            0 => self.default_page_size,
            n => n.min(self.max_page_size),
        };
        usize::try_from(n).unwrap_or(usize::MAX)
    }
}

/// The `HistoryService` implementation. Cheap to clone; clones share all state.
pub struct HistoryApi<S> {
    inner: Arc<Inner<S>>,
}

struct Inner<S> {
    store: HistoryStore<S>,
    cfg: HistoryServiceConfig,
    stopping: AtomicBool,
}

impl<S> Clone for HistoryApi<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S> fmt::Debug for HistoryApi<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HistoryApi")
            .field("config", &self.inner.cfg)
            .finish_non_exhaustive()
    }
}

impl<S: BlobStore> HistoryApi<S> {
    /// Creates the service over `store`.
    pub fn new(store: HistoryStore<S>, config: HistoryServiceConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                cfg: config.normalised(),
                stopping: AtomicBool::new(false),
            }),
        }
    }

    /// The effective (normalised) configuration.
    pub fn config(&self) -> &HistoryServiceConfig {
        &self.inner.cfg
    }

    /// Marks the service as shutting down: `IsReady` answers `false` from now on.
    pub fn begin_shutdown(&self) {
        self.inner.stopping.store(true, Ordering::Release);
    }

    /// Wraps the service in a tonic server with message size limits set from the config.
    pub fn into_server(self) -> HistoryServiceServer<Self> {
        let summary = self.inner.store.options().max_summary_bytes;
        let cfg = &self.inner.cfg;
        let jobs = usize::try_from(cfg.max_search_jobs)
            .unwrap_or(usize::MAX)
            .saturating_mul(MAX_JOB_NAME_BYTES + 8);
        let page = usize::try_from(cfg.max_page_size)
            .unwrap_or(usize::MAX)
            .saturating_mul(summary.saturating_add(MAX_JOB_NAME_BYTES + 16));
        HistoryServiceServer::new(self)
            .max_decoding_message_size(summary.max(jobs).saturating_add(MESSAGE_OVERHEAD))
            .max_encoding_message_size(page.saturating_add(MESSAGE_OVERHEAD))
    }
}

/// Everything on the gRPC port besides the history service itself.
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
    service: HistoryApi<S>,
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
        // One span per call; its parent is the caller's W3C `traceparent`, if any. No job
        // names in fields.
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
        // option is ignored by `serve_with_incoming_shutdown`.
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
impl<S: BlobStore> HistoryService for HistoryApi<S> {
    async fn put_build(
        &self,
        request: Request<pb::PutBuildRequest>,
    ) -> Result<Response<pb::PutBuildResponse>, Status> {
        observe("put_build", self.inner.put_build(request.into_inner())).await
    }

    async fn delete_build(
        &self,
        request: Request<pb::DeleteBuildRequest>,
    ) -> Result<Response<pb::DeleteBuildResponse>, Status> {
        let req = request.into_inner();
        observe("delete_build", async {
            self.inner
                .store
                .delete_build(&req.job, req.number)
                .await
                .map_err(|e| status_from(&e))?;
            Ok(pb::DeleteBuildResponse {})
        })
        .await
    }

    async fn delete_job(
        &self,
        request: Request<pb::DeleteJobRequest>,
    ) -> Result<Response<pb::DeleteJobResponse>, Status> {
        let req = request.into_inner();
        observe("delete_job", async {
            self.inner
                .store
                .delete_job(&req.job)
                .await
                .map_err(|e| status_from(&e))?;
            Ok(pb::DeleteJobResponse {})
        })
        .await
    }

    async fn rename_job(
        &self,
        request: Request<pb::RenameJobRequest>,
    ) -> Result<Response<pb::RenameJobResponse>, Status> {
        let req = request.into_inner();
        observe("rename_job", async {
            self.inner
                .store
                .rename_job(&req.old_job, &req.new_job)
                .await
                .map_err(|e| status_from(&e))?;
            Ok(pb::RenameJobResponse {})
        })
        .await
    }

    async fn set_job_indexed(
        &self,
        request: Request<pb::SetJobIndexedRequest>,
    ) -> Result<Response<pb::SetJobIndexedResponse>, Status> {
        let req = request.into_inner();
        observe("set_job_indexed", async {
            self.inner
                .store
                .set_indexed(&req.job, req.indexed)
                .await
                .map_err(|e| status_from(&e))?;
            Ok(pb::SetJobIndexedResponse {})
        })
        .await
    }

    async fn get_job(
        &self,
        request: Request<pb::GetJobRequest>,
    ) -> Result<Response<pb::GetJobResponse>, Status> {
        let req = request.into_inner();
        observe("get_job", async {
            let s = self
                .inner
                .store
                .job_state(&req.job)
                .await
                .map_err(|e| status_from(&e))?;
            Ok(pb::GetJobResponse {
                exists: s.exists,
                indexed: s.indexed,
                build_count: s.build_count,
                newest_number: s.newest_number,
                oldest_number: s.oldest_number,
            })
        })
        .await
    }

    async fn get_build(
        &self,
        request: Request<pb::GetBuildRequest>,
    ) -> Result<Response<pb::GetBuildResponse>, Status> {
        let req = request.into_inner();
        observe("get_build", async {
            let build = self
                .inner
                .store
                .get_build(&req.job, req.number)
                .await
                .map_err(|e| status_from(&e))?;
            Ok(pb::GetBuildResponse {
                found: build.is_some(),
                build,
            })
        })
        .await
    }

    async fn list_builds(
        &self,
        request: Request<pb::ListBuildsRequest>,
    ) -> Result<Response<pb::ListBuildsResponse>, Status> {
        observe("list_builds", self.inner.list_builds(request.into_inner())).await
    }

    async fn search_builds(
        &self,
        request: Request<pb::SearchBuildsRequest>,
    ) -> Result<Response<pb::SearchBuildsResponse>, Status> {
        observe(
            "search_builds",
            self.inner.search_builds(request.into_inner()),
        )
        .await
    }

    async fn is_ready(
        &self,
        _request: Request<pb::IsReadyRequest>,
    ) -> Result<Response<pb::IsReadyResponse>, Status> {
        observe("is_ready", self.inner.is_ready()).await
    }
}

impl<S: BlobStore> Inner<S> {
    async fn put_build(&self, req: pb::PutBuildRequest) -> Result<pb::PutBuildResponse, Status> {
        let build = req
            .build
            .ok_or_else(|| Status::invalid_argument("build is required"))?;
        let applied = self
            .store
            .put_build(build)
            .await
            .map_err(|e| status_from(&e))?;
        Ok(pb::PutBuildResponse { applied })
    }

    async fn list_builds(
        &self,
        req: pb::ListBuildsRequest,
    ) -> Result<pb::ListBuildsResponse, Status> {
        let filter = BuildFilter::parse(req.filter.as_ref()).map_err(|e| status_from(&e))?;
        let page = self
            .store
            .list_builds(
                &req.job,
                &filter,
                req.older_than,
                self.cfg.limit(req.limit),
                usize::try_from(self.cfg.max_scan_builds).unwrap_or(usize::MAX),
                req.summaries_only,
            )
            .await
            .map_err(|e| status_from(&e))?;
        Ok(pb::ListBuildsResponse {
            builds: page.builds,
            next_older_than: page.next_older_than,
            indexed: page.indexed,
        })
    }

    async fn search_builds(
        &self,
        req: pb::SearchBuildsRequest,
    ) -> Result<pb::SearchBuildsResponse, Status> {
        if req.jobs.is_empty() {
            return Err(Status::invalid_argument("jobs must not be empty"));
        }
        let max = usize::try_from(self.cfg.max_search_jobs).unwrap_or(usize::MAX);
        if req.jobs.len() > max {
            return Err(Status::invalid_argument(format!(
                "{} jobs named; the maximum is {max}",
                req.jobs.len()
            )));
        }
        let mut seen = HashSet::new();
        let mut jobs = Vec::with_capacity(req.jobs.len());
        for name in &req.jobs {
            let job = JobName::parse(name).map_err(|e| status_from(&e))?;
            if seen.insert(job.clone()) {
                jobs.push(job);
            }
        }
        let filter = BuildFilter::parse(req.filter.as_ref()).map_err(|e| status_from(&e))?;
        let after = match req.after {
            None => None,
            Some(c) => {
                JobName::parse(&c.job).map_err(|e| status_from(&e))?;
                check_number(c.number).map_err(|e| status_from(&e))?;
                Some(SearchKey {
                    timestamp_millis: c.timestamp_millis,
                    job: c.job,
                    number: c.number,
                })
            }
        };
        let page = self
            .store
            .search_builds(
                &jobs,
                &filter,
                after.as_ref(),
                self.cfg.limit(req.limit),
                usize::try_from(self.cfg.max_scan_builds).unwrap_or(usize::MAX),
                req.summaries_only,
            )
            .await
            .map_err(|e| status_from(&e))?;
        if page.too_broad {
            metrics::counter!(METRIC_TOO_BROAD).increment(1);
        }
        Ok(pb::SearchBuildsResponse {
            builds: page.builds,
            next: page.next.map(|k| pb::SearchCursor {
                timestamp_millis: k.timestamp_millis,
                job: k.job,
                number: k.number,
            }),
            too_broad: page.too_broad,
            not_indexed: page.not_indexed,
        })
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

/// Maps a [`HistoryError`] to the gRPC status the Java adapter acts on.
///
/// | Error | Code |
/// |---|---|
/// | `Invalid`, `TooLarge` | `INVALID_ARGUMENT` |
/// | `Conflict` | `FAILED_PRECONDITION` |
/// | `Timeout`, `Storage` timeout | `DEADLINE_EXCEEDED` |
/// | other `Storage` | `UNAVAILABLE` |
/// | `Corrupt` | `DATA_LOSS` |
/// | `UnsupportedFormat`, `Key`, `Internal` | `INTERNAL` |
pub fn status_from(err: &HistoryError) -> Status {
    let msg = err.to_string();
    let status = match err {
        HistoryError::Invalid(_) | HistoryError::TooLarge { .. } => Status::invalid_argument(msg),
        HistoryError::Conflict(_) => Status::failed_precondition(msg),
        HistoryError::Timeout { .. } | HistoryError::Storage(StorageError::Timeout { .. }) => {
            Status::deadline_exceeded(msg)
        }
        HistoryError::Storage(_) => Status::unavailable(msg),
        HistoryError::Corrupt { .. } => Status::data_loss(msg),
        HistoryError::UnsupportedFormat { .. }
        | HistoryError::Key(_)
        | HistoryError::Internal(_) => Status::internal(msg),
    };
    if matches!(
        status.code(),
        Code::Unavailable | Code::DataLoss | Code::Internal | Code::DeadlineExceeded
    ) {
        tracing::warn!(error = %err, code = ?status.code(), "history operation failed");
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_map_to_expected_codes() {
        let cases = [
            (HistoryError::Invalid("x".into()), Code::InvalidArgument),
            (
                HistoryError::TooLarge { size: 2, max: 1 },
                Code::InvalidArgument,
            ),
            (HistoryError::Conflict("x".into()), Code::FailedPrecondition),
            (
                HistoryError::Timeout {
                    op: "get",
                    after: Duration::from_secs(1),
                },
                Code::DeadlineExceeded,
            ),
            (
                HistoryError::Storage(StorageError::CorruptKey("k".into())),
                Code::Unavailable,
            ),
            (
                HistoryError::Corrupt {
                    key: "k".into(),
                    reason: "r".into(),
                },
                Code::DataLoss,
            ),
            (
                HistoryError::UnsupportedFormat {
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
    fn limits_are_normalised_and_capped() {
        let cfg = HistoryServiceConfig {
            default_page_size: 0,
            max_page_size: 0,
            max_scan_builds: 0,
            max_search_jobs: 0,
            max_concurrent_streams: 0,
        }
        .normalised();
        assert_eq!(cfg.max_page_size, 1);
        assert_eq!(cfg.limit(0), 1);
        let cfg = HistoryServiceConfig::default().normalised();
        assert_eq!(cfg.limit(0), 30);
        assert_eq!(cfg.limit(5), 5);
        assert_eq!(cfg.limit(1_000_000), 1000);
    }
}
