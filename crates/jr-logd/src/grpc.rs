//! gRPC API of `jr-logd`: `jr.logd.v1.LogService` on top of [`LogStore`].
//!
//! Contract: `proto/jr/logd/v1/logd.proto`. Design and limits: `docs/components/logd.md`.
//!
//! **One writer per build.** Each open log has one in-memory [`LogWriter`], kept in a bounded
//! map. Several `Append` streams for the same build (for example parallel branches on different
//! agents) share it; each message is appended whole, under the build's lock.
//!
//! **Failed streams leave no half-written state.** If an `Append` stream fails or is cancelled,
//! the shared writer is dropped, together with any bytes it had not yet flushed. The next call
//! reloads the writer from storage, so the log continues from its last durable length. Other
//! streams that were writing at the same time get `ABORTED`: their unflushed bytes may be gone,
//! so they must call `Open` and resend from the returned length.
//!
//! **Timed flush.** A background task started by [`serve`] flushes writers that hold unflushed
//! bytes every `flush_interval`, so a stream that stays open still becomes readable. Bytes
//! flushed this way stay durable even if their stream fails later; `Open` returns the durable
//! length to resume from.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use jr_proto::logd::v1 as pb;
use jr_storage::{BlobStore, StorageError};
use pb::log_service_server::{LogService, LogServiceServer};
use tokio::sync::{Mutex, Semaphore, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Code, Request, Response, Status, Streaming};

use crate::tls::has_client_cert;
use crate::{
    BuildRef, ClientAuth, InfoServiceImpl, LogError, LogStore, LogWriter, ServingState,
    TlsSettings, TokenKey, TokenSigner,
};
use jr_proto::common::v1::info_service_server::InfoServiceServer;

/// Counter: log bytes accepted by `Append`.
pub const METRIC_APPEND_BYTES: &str = "jr_logd_append_bytes_total";
/// Gauge: logs that have an in-memory writer slot (open logs being written or tailed).
pub const METRIC_ACTIVE_WRITERS: &str = "jr_logd_active_writers";
/// Gauge: running `Tail` streams.
pub const METRIC_ACTIVE_TAILS: &str = "jr_logd_active_tails";
/// Counter: RPCs started, label `method`.
pub const METRIC_RPC_REQUESTS: &str = "jr_logd_rpc_requests_total";
/// Counter: RPCs that ended with an error, labels `method` and `code`.
pub const METRIC_RPC_ERRORS: &str = "jr_logd_rpc_errors_total";
/// Histogram: duration of `Read` calls, in seconds.
pub const METRIC_READ_SECONDS: &str = "jr_logd_read_duration_seconds";

/// Extra room above the data limits for protobuf framing and the token.
const MESSAGE_OVERHEAD: usize = 64 * 1024;
/// Messages buffered per `Tail` stream before the server waits for the client.
const TAIL_QUEUE: usize = 4;

/// Registers help text for the metrics above and sets the gauges to 0, so `/metrics` lists
/// them before the first call. Call once after installing a recorder.
pub fn describe_metrics() {
    metrics::gauge!(METRIC_ACTIVE_WRITERS).set(0.0);
    metrics::gauge!(METRIC_ACTIVE_TAILS).set(0.0);
    metrics::describe_counter!(
        METRIC_APPEND_BYTES,
        metrics::Unit::Bytes,
        "Log bytes accepted by Append."
    );
    metrics::describe_gauge!(METRIC_ACTIVE_WRITERS, "Logs with an in-memory writer slot.");
    metrics::describe_gauge!(METRIC_ACTIVE_TAILS, "Running Tail streams.");
    metrics::describe_counter!(METRIC_RPC_REQUESTS, "gRPC calls started, by method.");
    metrics::describe_counter!(
        METRIC_RPC_ERRORS,
        "gRPC calls that failed, by method and status code."
    );
    metrics::describe_histogram!(
        METRIC_READ_SECONDS,
        metrics::Unit::Seconds,
        "Duration of Read calls."
    );
}

/// Limits and timeouts of the gRPC API. Every value is bounded; zero values are raised to 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogServiceConfig {
    /// Lifetime of write tokens returned by `Open`.
    pub token_ttl: Duration,
    /// Maximum `data` bytes in one `AppendRequest`.
    pub max_append_message_bytes: usize,
    /// Server cap on `Read.limit`. A request with `limit = 0` gets this many bytes.
    pub max_read_bytes: usize,
    /// Maximum logs held in memory (open writers and tailed logs).
    pub max_open_logs: usize,
    /// Maximum concurrent `Tail` streams.
    pub max_tail_streams: usize,
    /// Maximum `data` bytes in one `TailResponse`.
    pub tail_chunk_bytes: usize,
    /// A `Tail` stream with no new bytes for this long ends normally (without `closed`); the
    /// caller resumes from `next_offset`.
    pub tail_idle_timeout: Duration,
    /// An `Append` stream that sends nothing for this long fails with `DEADLINE_EXCEEDED`.
    pub append_idle_timeout: Duration,
    /// Timeout for each storage operation.
    pub storage_timeout: Duration,
    /// Maximum concurrent HTTP/2 streams per client connection.
    pub max_concurrent_streams: u32,
    /// Unflushed bytes of an open `Append` stream become durable and readable within about
    /// this long. Minimum 10 ms.
    pub flush_interval: Duration,
}

impl Default for LogServiceConfig {
    fn default() -> Self {
        Self {
            token_ttl: Duration::from_secs(15 * 60),
            max_append_message_bytes: 1024 * 1024,
            max_read_bytes: 4 * 1024 * 1024,
            max_open_logs: 1024,
            max_tail_streams: 1024,
            tail_chunk_bytes: 1024 * 1024,
            tail_idle_timeout: Duration::from_secs(300),
            append_idle_timeout: Duration::from_secs(300),
            storage_timeout: Duration::from_secs(30),
            max_concurrent_streams: 256,
            flush_interval: Duration::from_secs(2),
        }
    }
}

impl LogServiceConfig {
    fn normalised(mut self) -> Self {
        let one_sec = Duration::from_secs(1);
        self.token_ttl = self
            .token_ttl
            .clamp(one_sec, Duration::from_secs(u64::from(u32::MAX)));
        self.max_append_message_bytes = self.max_append_message_bytes.max(1);
        self.max_read_bytes = self.max_read_bytes.max(1);
        self.max_open_logs = self.max_open_logs.max(1);
        self.max_tail_streams = self.max_tail_streams.clamp(1, Semaphore::MAX_PERMITS);
        self.tail_chunk_bytes = self.tail_chunk_bytes.max(1);
        self.tail_idle_timeout = self.tail_idle_timeout.max(one_sec);
        self.append_idle_timeout = self.append_idle_timeout.max(one_sec);
        self.storage_timeout = self.storage_timeout.max(Duration::from_millis(1));
        self.max_concurrent_streams = self.max_concurrent_streams.max(1);
        self.flush_interval = self.flush_interval.max(Duration::from_millis(10));
        self
    }
}

/// The `LogService` implementation. Cheap to clone; clones share all state.
pub struct LogdService<S> {
    inner: Arc<Inner<S>>,
}

impl<S> Clone for LogdService<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S> fmt::Debug for LogdService<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogdService")
            .field("config", &self.inner.cfg)
            .finish_non_exhaustive()
    }
}

struct Inner<S> {
    store: LogStore<S>,
    cfg: LogServiceConfig,
    signer: TokenSigner,
    logs: StdMutex<HashMap<BuildRef, Arc<Entry<S>>>>,
    tails: Arc<Semaphore>,
    stop: watch::Sender<bool>,
    /// [`ClientAuth::ControlPlane`]: every call except `Append` needs a client certificate.
    control_plane_needs_cert: AtomicBool,
}

/// In-memory state of one log.
struct Entry<S> {
    slot: Mutex<Slot<S>>,
    /// Generation whose writer must not be used again (a stream using it failed). 0 = none.
    invalid_gen: AtomicU64,
    /// Bumped whenever new bytes become durable, or the log is closed or deleted.
    changed: watch::Sender<u64>,
}

struct Slot<S> {
    writer: Option<LogWriter<S>>,
    /// Incremented every time a writer is loaded or dropped on purpose. Starts at 0 (no writer).
    generation: u64,
}

impl<S> Entry<S> {
    fn new() -> Self {
        Self {
            slot: Mutex::new(Slot {
                writer: None,
                generation: 0,
            }),
            invalid_gen: AtomicU64::new(0),
            changed: watch::Sender::new(0),
        }
    }

    fn notify(&self) {
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
    }
}

impl<S> Slot<S> {
    fn reset(&mut self) {
        self.writer = None;
        self.generation = self.generation.wrapping_add(1).max(1);
    }
}

/// Marks the stream's writer generation invalid unless the stream completed.
struct AppendGuard<S> {
    entry: Arc<Entry<S>>,
    generation: Option<u64>,
    done: bool,
}

impl<S> Drop for AppendGuard<S> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if let Some(g) = self.generation {
            self.entry.invalid_gen.store(g, Ordering::Release);
        }
    }
}

impl<S: BlobStore> LogdService<S> {
    /// Creates the service. `key` signs write tokens; see [`TokenKey`].
    pub fn new(store: LogStore<S>, config: LogServiceConfig, key: TokenKey) -> Self {
        let cfg = config.normalised();
        Self {
            inner: Arc::new(Inner {
                store,
                tails: Arc::new(Semaphore::new(cfg.max_tail_streams)),
                cfg,
                signer: TokenSigner::new(key),
                logs: StdMutex::new(HashMap::new()),
                stop: watch::Sender::new(false),
                control_plane_needs_cert: AtomicBool::new(false),
            }),
        }
    }

    /// The effective (normalised) configuration.
    pub fn config(&self) -> &LogServiceConfig {
        &self.inner.cfg
    }

    /// Ends every running and future `Tail` stream, so graceful shutdown does not wait for them.
    pub fn stop_streams(&self) {
        self.inner.stop.send_replace(true);
    }

    /// Wraps the service in a tonic server with message size limits set from the config.
    pub fn into_server(self) -> LogServiceServer<Self> {
        let cfg = &self.inner.cfg;
        let decode = cfg
            .max_append_message_bytes
            .saturating_add(MESSAGE_OVERHEAD);
        let encode = cfg
            .max_read_bytes
            .max(cfg.tail_chunk_bytes)
            .saturating_add(MESSAGE_OVERHEAD);
        LogServiceServer::new(self)
            .max_decoding_message_size(decode)
            .max_encoding_message_size(encode)
    }
}

/// Everything on the gRPC port besides the log service itself.
#[derive(Debug, Default)]
pub struct ServeOptions {
    /// TLS settings from [`TlsConfig::load`](crate::TlsConfig::load); `None` is plaintext.
    pub tls: Option<TlsSettings>,
    /// State behind `grpc.health.v1.Health`. `None` reports always serving (tests).
    pub health: Option<ServingState>,
}

/// Serves `service` on `listener` until `shutdown` completes, then lets running calls finish.
///
/// The port also serves `grpc.health.v1.Health` and `jr.common.v1.InfoService`. The timed
/// flush task runs alongside; it does a last flush and stops when
/// [`LogdService::stop_streams`] is called, or when the server returns.
pub async fn serve<S: BlobStore>(
    listener: tokio::net::TcpListener,
    service: LogdService<S>,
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
    let max_streams = service.inner.cfg.max_concurrent_streams;
    let mut builder = tonic::transport::Server::builder()
        // One span per call. Its parent is the caller's W3C `traceparent`, if any, so spans
        // join the Jenkins OpenTelemetry plugin's trace. No job names or tokens in fields.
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
        .max_concurrent_streams(Some(max_streams));
    let client_auth = options
        .tls
        .as_ref()
        .map_or(ClientAuth::None, |t| t.client_auth);
    if let Some(tls) = options.tls {
        builder = builder.tls_config(tls.config)?;
    }

    service
        .inner
        .control_plane_needs_cert
        .store(client_auth == ClientAuth::ControlPlane, Ordering::Release);
    let flusher = tokio::spawn(Arc::clone(&service.inner).flush_loop());
    let stopper = service.clone();
    let result = builder
        .add_service(service.into_server())
        .add_service(health.health_server())
        .add_service(InfoServiceServer::new(InfoServiceImpl))
        .serve_with_incoming_shutdown(jr_common::grpc_incoming(listener), shutdown)
        .await;
    stopper.stop_streams();
    // The flush task ends after one last pass; each flush is bounded by the storage timeout.
    if let Err(err) = flusher.await {
        tracing::warn!(%err, "timed flush task failed");
    }
    result
}

impl<S> LogdService<S> {
    /// Control-plane calls need a client certificate in [`ClientAuth::ControlPlane`] mode.
    /// (In [`ClientAuth::Required`] mode the TLS handshake already demands one.)
    fn authorize<T>(&self, request: &Request<T>) -> Result<(), Status> {
        if self.inner.control_plane_needs_cert.load(Ordering::Acquire) && !has_client_cert(request)
        {
            return Err(Status::unauthenticated(
                "a client certificate is required for this call",
            ));
        }
        Ok(())
    }
}

#[tonic::async_trait]
impl<S: BlobStore> LogService for LogdService<S> {
    async fn open(
        &self,
        request: Request<pb::OpenRequest>,
    ) -> Result<Response<pb::OpenResponse>, Status> {
        if let Err(status) = self.authorize(&request) {
            return observe("open", Err(status));
        }
        observe("open", self.inner.open(request.into_inner()).await)
    }

    async fn append(
        &self,
        request: Request<Streaming<pb::AppendRequest>>,
    ) -> Result<Response<pb::AppendResponse>, Status> {
        observe("append", self.inner.append(request.into_inner()).await)
    }

    async fn read(
        &self,
        request: Request<pb::ReadRequest>,
    ) -> Result<Response<pb::ReadResponse>, Status> {
        if let Err(status) = self.authorize(&request) {
            return observe("read", Err(status));
        }
        let start = Instant::now();
        let result = self.inner.read(request.into_inner()).await;
        metrics::histogram!(METRIC_READ_SECONDS).record(start.elapsed().as_secs_f64());
        observe("read", result)
    }

    type TailStream = ReceiverStream<Result<pb::TailResponse, Status>>;

    async fn tail(
        &self,
        request: Request<pb::TailRequest>,
    ) -> Result<Response<Self::TailStream>, Status> {
        if let Err(status) = self.authorize(&request) {
            return observe("tail", Err(status));
        }
        let result = Arc::clone(&self.inner).tail(request.into_inner()).await;
        observe("tail", result)
    }

    async fn stat(
        &self,
        request: Request<pb::StatRequest>,
    ) -> Result<Response<pb::StatResponse>, Status> {
        if let Err(status) = self.authorize(&request) {
            return observe("stat", Err(status));
        }
        observe("stat", self.inner.stat(request.into_inner()).await)
    }

    async fn close(
        &self,
        request: Request<pb::CloseRequest>,
    ) -> Result<Response<pb::CloseResponse>, Status> {
        if let Err(status) = self.authorize(&request) {
            return observe("close", Err(status));
        }
        observe("close", self.inner.close(request.into_inner()).await)
    }

    async fn delete(
        &self,
        request: Request<pb::DeleteRequest>,
    ) -> Result<Response<pb::DeleteResponse>, Status> {
        if let Err(status) = self.authorize(&request) {
            return observe("delete", Err(status));
        }
        observe("delete", self.inner.delete(request.into_inner()).await)
    }
}

impl<S: BlobStore> Inner<S> {
    async fn open(&self, req: pb::OpenRequest) -> Result<pb::OpenResponse, Status> {
        let build = parse_build(req.build)?;
        let entry = self.entry(&build)?;
        let mut slot = entry.slot.lock().await;
        self.ensure_writer(&build, &entry, &mut slot, true).await?;
        let length = slot.writer.as_ref().map_or(0, LogWriter::flushed_len);
        drop(slot);

        let ttl = self.cfg.token_ttl.as_secs();
        let token = self.signer.issue(&build, unix_now().saturating_add(ttl));
        Ok(pb::OpenResponse {
            write_token: token,
            length,
            token_ttl_seconds: u32::try_from(ttl).unwrap_or(u32::MAX),
        })
    }

    async fn append(
        &self,
        mut stream: Streaming<pb::AppendRequest>,
    ) -> Result<pb::AppendResponse, Status> {
        let first = self.next_message(&mut stream).await?.ok_or_else(|| {
            Status::invalid_argument(
                "empty Append stream: the first message must carry the write token",
            )
        })?;
        let build = self
            .signer
            .verify(&first.write_token, unix_now())
            .map_err(|e| Status::unauthenticated(e.to_string()))?;
        let entry = self.entry(&build)?;
        let mut guard = AppendGuard {
            entry: Arc::clone(&entry),
            generation: None,
            done: false,
        };

        let mut next = Some(first);
        while let Some(msg) = next {
            self.append_chunk(&build, &entry, &mut guard, &msg.data)
                .await?;
            next = self.next_message(&mut stream).await?;
        }

        // End of stream: make every byte durable before answering.
        let mut slot = entry.slot.lock().await;
        self.ensure_current(&build, &entry, &mut slot, &mut guard)
            .await?;
        let mut writer = take_writer(&mut slot)?;
        self.timed(writer.flush()).await?;
        let length = writer.flushed_len();
        slot.writer = Some(writer);
        drop(slot);
        entry.notify();
        guard.done = true;
        Ok(pb::AppendResponse { length })
    }

    async fn append_chunk(
        &self,
        build: &BuildRef,
        entry: &Entry<S>,
        guard: &mut AppendGuard<S>,
        data: &[u8],
    ) -> Result<(), Status> {
        let max = self.cfg.max_append_message_bytes;
        if data.len() > max {
            return Err(Status::resource_exhausted(format!(
                "Append message has {} bytes; the limit is {max}",
                data.len()
            )));
        }
        if data.is_empty() {
            return Ok(());
        }
        let mut slot = entry.slot.lock().await;
        self.ensure_current(build, entry, &mut slot, guard).await?;
        let mut writer = take_writer(&mut slot)?;
        let before = writer.flushed_len();
        // On error or timeout the writer is dropped here and the next call reloads it.
        self.timed(writer.append(data)).await?;
        let after = writer.flushed_len();
        slot.writer = Some(writer);
        drop(slot);
        metrics::counter!(METRIC_APPEND_BYTES).increment(data.len() as u64);
        if after != before {
            entry.notify();
        }
        Ok(())
    }

    async fn next_message(
        &self,
        stream: &mut Streaming<pb::AppendRequest>,
    ) -> Result<Option<pb::AppendRequest>, Status> {
        tokio::time::timeout(self.cfg.append_idle_timeout, stream.message())
            .await
            .map_err(|_| Status::deadline_exceeded("Append stream was idle for too long"))?
    }

    async fn read(&self, req: pb::ReadRequest) -> Result<pb::ReadResponse, Status> {
        let build = parse_build(req.build)?;
        let manifest = self
            .timed(self.store.manifest(&build))
            .await?
            .ok_or_else(|| Status::not_found("no log exists for this build"))?;
        let cap = self.cfg.max_read_bytes as u64;
        let limit = if req.limit == 0 {
            cap
        } else {
            req.limit.min(cap)
        };
        let n = limit.min(manifest.total_len.saturating_sub(req.offset));
        let data = if n == 0 {
            Bytes::new()
        } else {
            let n = usize::try_from(n).map_err(|_| Status::out_of_range("read too large"))?;
            self.timed(self.store.read(&build, req.offset, n)).await?
        };
        Ok(pb::ReadResponse {
            data: data.to_vec(),
            length: manifest.total_len,
            closed: manifest.closed,
        })
    }

    async fn tail(
        self: Arc<Self>,
        req: pb::TailRequest,
    ) -> Result<ReceiverStream<Result<pb::TailResponse, Status>>, Status> {
        let build = parse_build(req.build)?;
        if self.timed(self.store.manifest(&build)).await?.is_none() {
            return Err(Status::not_found("no log exists for this build"));
        }
        let permit = Arc::clone(&self.tails)
            .try_acquire_owned()
            .map_err(|_| Status::resource_exhausted("too many Tail streams; try again later"))?;
        let entry = self.entry(&build)?;
        // Subscribe before the first read, so no notification is missed.
        let changed = entry.changed.subscribe();
        let (tx, rx) = mpsc::channel(TAIL_QUEUE);
        tokio::spawn(async move {
            let _permit = permit;
            metrics::gauge!(METRIC_ACTIVE_TAILS).increment(1.0);
            let result = self.tail_loop(&build, req.offset, changed, &tx).await;
            if let Err(status) = result {
                record_error("tail", &status);
                // The client may be gone already; nothing else to do then.
                let _ = tx.send(Err(status)).await;
            }
            metrics::gauge!(METRIC_ACTIVE_TAILS).decrement(1.0);
            drop(entry);
        });
        Ok(ReceiverStream::new(rx))
    }

    async fn tail_loop(
        &self,
        build: &BuildRef,
        mut offset: u64,
        mut changed: watch::Receiver<u64>,
        tx: &mpsc::Sender<Result<pb::TailResponse, Status>>,
    ) -> Result<(), Status> {
        let mut stop = self.stop.subscribe();
        loop {
            if *stop.borrow_and_update() {
                return Ok(());
            }
            changed.borrow_and_update();
            let manifest = self
                .timed(self.store.manifest(build))
                .await?
                .ok_or_else(|| Status::not_found("the log was deleted"))?;

            if offset < manifest.total_len {
                let n = (self.cfg.tail_chunk_bytes as u64).min(manifest.total_len - offset);
                let n = usize::try_from(n).map_err(|_| Status::out_of_range("chunk too large"))?;
                let data = self.timed(self.store.read(build, offset, n)).await?;
                if data.is_empty() {
                    return Err(Status::internal("log returned no bytes below its length"));
                }
                offset = offset.saturating_add(data.len() as u64);
                let closed = manifest.closed && offset >= manifest.total_len;
                let msg = pb::TailResponse {
                    data: data.to_vec(),
                    next_offset: offset,
                    closed,
                };
                if !self.send(tx, msg, &mut stop).await || closed {
                    return Ok(());
                }
                continue;
            }
            if manifest.closed {
                let msg = pb::TailResponse {
                    data: Vec::new(),
                    next_offset: offset,
                    closed: true,
                };
                self.send(tx, msg, &mut stop).await;
                return Ok(());
            }
            tokio::select! {
                // The sender lives in `Entry`, which this task keeps alive, so this cannot fail.
                r = changed.changed() => if r.is_err() { return Ok(()) },
                () = tx.closed() => return Ok(()),
                _ = stop.wait_for(|s| *s) => return Ok(()),
                () = tokio::time::sleep(self.cfg.tail_idle_timeout) => return Ok(()),
            }
        }
    }

    /// Sends one Tail message. Returns `false` if the stream should end.
    async fn send(
        &self,
        tx: &mpsc::Sender<Result<pb::TailResponse, Status>>,
        msg: pb::TailResponse,
        stop: &mut watch::Receiver<bool>,
    ) -> bool {
        tokio::select! {
            r = tx.send_timeout(Ok(msg), self.cfg.tail_idle_timeout) => r.is_ok(),
            _ = stop.wait_for(|s| *s) => false,
        }
    }

    async fn stat(&self, req: pb::StatRequest) -> Result<pb::StatResponse, Status> {
        let build = parse_build(req.build)?;
        let manifest = self.timed(self.store.manifest(&build)).await?;
        Ok(
            manifest.map_or(pb::StatResponse::default(), |m| pb::StatResponse {
                exists: true,
                length: m.total_len,
                closed: m.closed,
            }),
        )
    }

    async fn close(&self, req: pb::CloseRequest) -> Result<pb::CloseResponse, Status> {
        let build = parse_build(req.build)?;
        let Some(entry) = self.existing(&build) else {
            let length = self.close_from_storage(&build).await?;
            return Ok(pb::CloseResponse { length });
        };
        let mut slot = entry.slot.lock().await;
        drop_if_invalid(&entry, &mut slot);
        let result = match slot.writer.take() {
            Some(writer) => self.timed(writer.close()).await.map(|m| m.total_len),
            None => self.close_from_storage(&build).await,
        };
        // Streams still writing with the old writer now fail instead of reopening the log.
        slot.reset();
        drop(slot);
        entry.notify();
        self.forget(&build, &entry);
        Ok(pb::CloseResponse { length: result? })
    }

    async fn close_from_storage(&self, build: &BuildRef) -> Result<u64, Status> {
        let manifest = self
            .timed(self.store.manifest(build))
            .await?
            .ok_or_else(|| Status::not_found("no log exists for this build"))?;
        if manifest.closed {
            return Ok(manifest.total_len);
        }
        let writer = self.timed(self.store.open_writer(build)).await?;
        Ok(self.timed(writer.close()).await?.total_len)
    }

    async fn delete(&self, req: pb::DeleteRequest) -> Result<pb::DeleteResponse, Status> {
        let build = parse_build(req.build)?;
        if let Some(entry) = self.existing(&build) {
            let mut slot = entry.slot.lock().await;
            slot.reset();
            let result = self.timed(self.store.delete(&build)).await;
            drop(slot);
            entry.notify();
            self.forget(&build, &entry);
            result?;
        } else {
            self.timed(self.store.delete(&build)).await?;
        }
        Ok(pb::DeleteResponse {})
    }

    /// Flushes dirty writers every `flush_interval` until stopped, then once more.
    async fn flush_loop(self: Arc<Self>) {
        let mut stop = self.stop.subscribe();
        let mut tick = tokio::time::interval(self.cfg.flush_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => self.flush_dirty().await,
                () = stopped(&mut stop) => {
                    self.flush_dirty().await;
                    return;
                }
            }
        }
    }

    /// One pass over the open logs. Entries are visited one at a time (at most
    /// `max_open_logs`), each flush bounded by the storage timeout. A log whose lock is held
    /// by a running call is skipped until the next pass, so this never waits on a lock.
    async fn flush_dirty(&self) {
        let entries: Vec<Arc<Entry<S>>> = self.lock_logs().values().cloned().collect();
        for entry in entries {
            let Ok(mut slot) = entry.slot.try_lock() else {
                continue;
            };
            drop_if_invalid(&entry, &mut slot);
            if slot.writer.as_ref().is_none_or(|w| w.buffered_len() == 0) {
                continue;
            }
            let Some(mut writer) = slot.writer.take() else {
                continue;
            };
            // On error the writer stays dropped; the next call reloads it from storage and
            // streams using the old one get ABORTED.
            if self.timed(writer.flush()).await.is_ok() {
                slot.writer = Some(writer);
                drop(slot);
                entry.notify();
            }
        }
    }

    /// Makes sure `slot` holds a usable writer, loading it from storage if needed.
    /// With `create`, a missing log is created (Open); without it, `NOT_FOUND` (Append).
    async fn ensure_writer(
        &self,
        build: &BuildRef,
        entry: &Entry<S>,
        slot: &mut Slot<S>,
        create: bool,
    ) -> Result<(), Status> {
        drop_if_invalid(entry, slot);
        if slot.writer.is_some() {
            return Ok(());
        }
        let created = match self.timed(self.store.manifest(build)).await? {
            None if create => true,
            None => return Err(Status::not_found("no log exists for this build; call Open")),
            Some(m) if m.closed => return Err(status_from(&LogError::Closed)),
            Some(_) => false,
        };
        let writer = self.timed(self.store.open_writer(build)).await?;
        if created {
            self.timed(writer.write_manifest()).await?;
        }
        slot.reset();
        slot.writer = Some(writer);
        Ok(())
    }

    /// Like [`Self::ensure_writer`], and checks the writer is the one this stream started with.
    async fn ensure_current(
        &self,
        build: &BuildRef,
        entry: &Entry<S>,
        slot: &mut Slot<S>,
        guard: &mut AppendGuard<S>,
    ) -> Result<(), Status> {
        self.ensure_writer(build, entry, slot, false).await?;
        match guard.generation {
            None => guard.generation = Some(slot.generation),
            Some(g) if g != slot.generation => {
                return Err(Status::aborted(
                    "the log writer was reset by another failed stream or by Close; \
                     call Open and resend from the returned length",
                ));
            }
            Some(_) => {}
        }
        Ok(())
    }

    /// Gets or creates the entry for `build`. When the map is full, idle entries are evicted
    /// first. An idle entry has no unflushed bytes, so evicting it loses nothing.
    fn entry(&self, build: &BuildRef) -> Result<Arc<Entry<S>>, Status> {
        let mut logs = self.lock_logs();
        if let Some(e) = logs.get(build) {
            return Ok(Arc::clone(e));
        }
        if logs.len() >= self.cfg.max_open_logs {
            logs.retain(|_, e| Arc::strong_count(e) > 1 || e.changed.receiver_count() > 0);
            if logs.len() >= self.cfg.max_open_logs {
                return Err(Status::resource_exhausted(
                    "too many open logs; try again later",
                ));
            }
        }
        let entry = Arc::new(Entry::new());
        logs.insert(build.clone(), Arc::clone(&entry));
        set_active_writers(logs.len());
        Ok(entry)
    }

    fn existing(&self, build: &BuildRef) -> Option<Arc<Entry<S>>> {
        self.lock_logs().get(build).cloned()
    }

    fn forget(&self, build: &BuildRef, entry: &Arc<Entry<S>>) {
        let mut logs = self.lock_logs();
        if logs.get(build).is_some_and(|e| Arc::ptr_eq(e, entry)) {
            logs.remove(build);
        }
        set_active_writers(logs.len());
    }

    fn lock_logs(&self) -> MutexGuard<'_, HashMap<BuildRef, Arc<Entry<S>>>> {
        // The map stays consistent even if a holder panicked: every update is one call.
        self.logs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn timed<T>(&self, fut: impl Future<Output = Result<T, LogError>>) -> Result<T, Status> {
        match tokio::time::timeout(self.cfg.storage_timeout, fut).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(status_from(&e)),
            Err(_) => {
                tracing::warn!(timeout = ?self.cfg.storage_timeout, "storage operation timed out");
                Err(Status::deadline_exceeded("storage operation timed out"))
            }
        }
    }
}

/// Completes once the stop flag is set. The watch guard is released before returning, so the
/// caller's future stays `Send`.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|s| *s).await;
}

fn drop_if_invalid<S>(entry: &Entry<S>, slot: &mut Slot<S>) {
    if slot.writer.is_some() && entry.invalid_gen.load(Ordering::Acquire) == slot.generation {
        slot.reset();
    }
}

fn take_writer<S>(slot: &mut Slot<S>) -> Result<LogWriter<S>, Status> {
    slot.writer
        .take()
        .ok_or_else(|| Status::internal("log writer is missing"))
}

fn parse_build(build: Option<pb::BuildRef>) -> Result<BuildRef, Status> {
    let build = build.ok_or_else(|| Status::invalid_argument("build is required"))?;
    let build = BuildRef::new(build.job, build.number).map_err(|e| status_from(&e))?;
    // Validates the job name against the storage key rules (length, characters).
    build.prefix().map_err(|e| status_from(&e))?;
    Ok(build)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn set_active_writers(n: usize) {
    #[allow(
        clippy::cast_precision_loss,
        reason = "a gauge; precision above 2^52 is irrelevant"
    )]
    metrics::gauge!(METRIC_ACTIVE_WRITERS).set(n as f64);
}

fn observe<T>(method: &'static str, result: Result<T, Status>) -> Result<Response<T>, Status> {
    metrics::counter!(METRIC_RPC_REQUESTS, "method" => method).increment(1);
    if let Err(status) = &result {
        record_error(method, status);
    }
    result.map(Response::new)
}

fn record_error(method: &'static str, status: &Status) {
    metrics::counter!(METRIC_RPC_ERRORS, "method" => method, "code" => code_label(status.code()))
        .increment(1);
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

/// Maps a [`LogError`] to the gRPC status the Java adapter acts on.
///
/// | Error | Code |
/// |---|---|
/// | `InvalidBuild`, `Key` | `INVALID_ARGUMENT` |
/// | `NotFound` | `NOT_FOUND` |
/// | `Closed` | `FAILED_PRECONDITION` |
/// | `Storage` timeout | `DEADLINE_EXCEEDED` |
/// | other `Storage` | `UNAVAILABLE` |
/// | `MissingSegment`, `Corrupt`, `Manifest`, `Compression` | `DATA_LOSS` |
/// | `TooLarge` | `OUT_OF_RANGE` |
/// | `UnsupportedFormat`, `Task` | `INTERNAL` |
pub fn status_from(err: &LogError) -> Status {
    let msg = err.to_string();
    let status = match err {
        LogError::InvalidBuild(_) | LogError::Key(_) => Status::invalid_argument(msg),
        LogError::NotFound => Status::not_found(msg),
        LogError::Closed => Status::failed_precondition(msg),
        LogError::Storage(StorageError::Timeout { .. }) => Status::deadline_exceeded(msg),
        LogError::Storage(_) => Status::unavailable(msg),
        LogError::MissingSegment(_)
        | LogError::Corrupt(_)
        | LogError::Manifest(_)
        | LogError::Compression(_) => Status::data_loss(msg),
        LogError::TooLarge(_) => Status::out_of_range(msg),
        LogError::UnsupportedFormat(_) | LogError::Task(_) => Status::internal(msg),
    };
    if matches!(
        status.code(),
        Code::Unavailable | Code::DataLoss | Code::Internal | Code::DeadlineExceeded
    ) {
        tracing::warn!(error = %err, code = ?status.code(), "log operation failed");
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_map_to_expected_codes() {
        assert_eq!(
            status_from(&LogError::Closed).code(),
            Code::FailedPrecondition
        );
        assert_eq!(status_from(&LogError::NotFound).code(), Code::NotFound);
        assert_eq!(
            status_from(&LogError::InvalidBuild("x".into())).code(),
            Code::InvalidArgument
        );
        assert_eq!(
            status_from(&LogError::Corrupt("x".into())).code(),
            Code::DataLoss
        );
        assert_eq!(
            status_from(&LogError::MissingSegment(1)).code(),
            Code::DataLoss
        );
        assert_eq!(status_from(&LogError::TooLarge(1)).code(), Code::OutOfRange);
        assert_eq!(
            status_from(&LogError::UnsupportedFormat(9)).code(),
            Code::Internal
        );
        assert_eq!(
            status_from(&LogError::Storage(StorageError::CorruptKey("k".into()))).code(),
            Code::Unavailable
        );
    }

    #[test]
    fn zero_limits_are_raised() {
        let cfg = LogServiceConfig {
            token_ttl: Duration::ZERO,
            max_append_message_bytes: 0,
            max_read_bytes: 0,
            max_open_logs: 0,
            max_tail_streams: 0,
            tail_chunk_bytes: 0,
            tail_idle_timeout: Duration::ZERO,
            append_idle_timeout: Duration::ZERO,
            storage_timeout: Duration::ZERO,
            max_concurrent_streams: 0,
            flush_interval: Duration::ZERO,
        }
        .normalised();
        assert_eq!(cfg.flush_interval, Duration::from_millis(10));
        assert_eq!(cfg.max_read_bytes, 1);
        assert_eq!(cfg.max_open_logs, 1);
        assert_eq!(cfg.token_ttl, Duration::from_secs(1));
    }
}
