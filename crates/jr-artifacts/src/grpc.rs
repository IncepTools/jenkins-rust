//! gRPC API of `jr-artifacts`: `jr.artifacts.v1.ArtifactService` on top of [`ArtifactStore`].
//!
//! Contract: `proto/jr/artifacts/v1/artifacts.proto`. Design and limits:
//! `docs/components/artifacts.md`.
//!
//! **Upload, then commit.** Each file is one client-streaming `Upload`, stored as chunks plus
//! an upload record. Nothing is visible until `Commit` writes the build's manifest. A failed
//! or cancelled upload never becomes visible; one that fails inside the server is deleted at
//! once, one whose client vanished stays as invisible data until `Delete`.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use jr_proto::artifacts::v1 as pb;
use jr_proto::common::v1::info_service_server::InfoServiceServer;
use jr_storage::{BlobStore, StorageError};
use pb::artifact_service_server::{ArtifactService, ArtifactServiceServer};
use pb::upload_request::Msg;
use tokio::sync::{Semaphore, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Code, Request, Response, Status, Streaming};

use crate::manifest::unhex32;
use crate::tls::has_client_cert;
use crate::{
    ArtifactError, ArtifactPath, ArtifactStore, BuildRef, ClientAuth, EntryKind, FileReader,
    InfoServiceImpl, ServingState, TlsSettings, TokenKey, TokenSigner, UploadWriter, parse_dir,
};

/// Counter: file bytes accepted by `Upload`.
pub const METRIC_UPLOAD_BYTES: &str = "jr_artifacts_upload_bytes_total";
/// Counter: file bytes sent by `Read`.
pub const METRIC_READ_BYTES: &str = "jr_artifacts_read_bytes_total";
/// Gauge: running `Upload` streams.
pub const METRIC_ACTIVE_UPLOADS: &str = "jr_artifacts_active_uploads";
/// Gauge: running `Read` streams.
pub const METRIC_ACTIVE_READS: &str = "jr_artifacts_active_reads";
/// Counter: stored chunks whose SHA-256 did not match on read.
pub const METRIC_HASH_MISMATCHES: &str = "jr_artifacts_hash_mismatches_total";
/// Counter: RPCs started, label `method`.
pub const METRIC_RPC_REQUESTS: &str = "jr_artifacts_rpc_requests_total";
/// Counter: RPCs that ended with an error, labels `method` and `code`.
pub const METRIC_RPC_ERRORS: &str = "jr_artifacts_rpc_errors_total";

/// Extra room above the data limits for protobuf framing, tokens and paths.
const MESSAGE_OVERHEAD: usize = 64 * 1024;
/// Upper bound on one encoded list entry: a 4096-byte path, a hash and framing.
const LIST_ENTRY_BYTES: usize = 4096 + 128;
/// Messages buffered per `Read` stream before the server waits for the client.
const READ_QUEUE: usize = 4;

/// Registers help text for the metrics above and sets the gauges to 0.
pub fn describe_metrics() {
    metrics::gauge!(METRIC_ACTIVE_UPLOADS).set(0.0);
    metrics::gauge!(METRIC_ACTIVE_READS).set(0.0);
    metrics::describe_counter!(
        METRIC_UPLOAD_BYTES,
        metrics::Unit::Bytes,
        "File bytes accepted by Upload."
    );
    metrics::describe_counter!(
        METRIC_READ_BYTES,
        metrics::Unit::Bytes,
        "File bytes sent by Read."
    );
    metrics::describe_gauge!(METRIC_ACTIVE_UPLOADS, "Running Upload streams.");
    metrics::describe_gauge!(METRIC_ACTIVE_READS, "Running Read streams.");
    metrics::describe_counter!(
        METRIC_HASH_MISMATCHES,
        "Stored chunks whose SHA-256 did not match on read."
    );
    metrics::describe_counter!(METRIC_RPC_REQUESTS, "gRPC calls started, by method.");
    metrics::describe_counter!(
        METRIC_RPC_ERRORS,
        "gRPC calls that failed, by method and status code."
    );
    metrics::describe_counter!(
        crate::METRIC_GC_UPLOADS_RECLAIMED,
        "Uncommitted uploads deleted by the upload collector."
    );
    metrics::describe_counter!(
        crate::METRIC_GC_BYTES_RECLAIMED,
        metrics::Unit::Bytes,
        "File bytes of uncommitted uploads deleted by the upload collector."
    );
    metrics::describe_counter!(
        crate::METRIC_GC_ERRORS,
        "Errors met by the upload collector; affected uploads are kept."
    );
}

/// Limits and timeouts of the gRPC API. Every value is bounded; zero values are raised to 1.
/// Storage limits live in [`crate::ArtifactStoreOptions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactServiceConfig {
    /// Lifetime of write tokens returned by `BeginArchive`.
    pub token_ttl: Duration,
    /// Maximum `data` bytes in one `UploadRequest`.
    pub max_upload_message_bytes: usize,
    /// Maximum `data` bytes in one `ReadResponse`.
    pub read_message_bytes: usize,
    /// Server cap on `List.limit`.
    pub max_list_entries: usize,
    /// Maximum concurrent `Upload` streams. Memory is about this times the chunk size.
    pub max_concurrent_uploads: usize,
    /// Maximum concurrent `Read` streams.
    pub max_concurrent_reads: usize,
    /// An `Upload` stream that sends nothing for this long fails with `DEADLINE_EXCEEDED`.
    pub upload_idle_timeout: Duration,
    /// A `Read` stream whose client takes nothing for this long ends with `DEADLINE_EXCEEDED`.
    pub read_idle_timeout: Duration,
    /// Maximum concurrent HTTP/2 streams per client connection.
    pub max_concurrent_streams: u32,
}

impl Default for ArtifactServiceConfig {
    fn default() -> Self {
        Self {
            token_ttl: Duration::from_secs(15 * 60),
            max_upload_message_bytes: 1024 * 1024,
            read_message_bytes: 1024 * 1024,
            max_list_entries: 1000,
            max_concurrent_uploads: 64,
            max_concurrent_reads: 256,
            upload_idle_timeout: Duration::from_secs(300),
            read_idle_timeout: Duration::from_secs(300),
            max_concurrent_streams: 256,
        }
    }
}

impl ArtifactServiceConfig {
    fn normalised(mut self) -> Self {
        let one_sec = Duration::from_secs(1);
        self.token_ttl = self
            .token_ttl
            .clamp(one_sec, Duration::from_secs(u64::from(u32::MAX)));
        self.max_upload_message_bytes = self
            .max_upload_message_bytes
            .clamp(1, usize::try_from(u32::MAX).unwrap_or(usize::MAX));
        self.read_message_bytes = self.read_message_bytes.max(1);
        self.max_list_entries = self.max_list_entries.clamp(1, 100_000);
        self.max_concurrent_uploads = self.max_concurrent_uploads.clamp(1, Semaphore::MAX_PERMITS);
        self.max_concurrent_reads = self.max_concurrent_reads.clamp(1, Semaphore::MAX_PERMITS);
        self.upload_idle_timeout = self.upload_idle_timeout.max(one_sec);
        self.read_idle_timeout = self.read_idle_timeout.max(one_sec);
        self.max_concurrent_streams = self.max_concurrent_streams.max(1);
        self
    }
}

/// The `ArtifactService` implementation. Cheap to clone; clones share all state.
pub struct ArtifactsService<S> {
    inner: Arc<Inner<S>>,
}

impl<S> Clone for ArtifactsService<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S> std::fmt::Debug for ArtifactsService<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArtifactsService")
            .field("config", &self.inner.cfg)
            .finish_non_exhaustive()
    }
}

struct Inner<S> {
    store: ArtifactStore<S>,
    cfg: ArtifactServiceConfig,
    signer: TokenSigner,
    uploads: Arc<Semaphore>,
    reads: Arc<Semaphore>,
    stop: watch::Sender<bool>,
    /// [`ClientAuth::ControlPlane`]: every call except `Upload` needs a client certificate.
    control_plane_needs_cert: AtomicBool,
}

impl<S: BlobStore> ArtifactsService<S> {
    /// Creates the service. `key` signs write tokens; see [`TokenKey`].
    pub fn new(store: ArtifactStore<S>, config: ArtifactServiceConfig, key: TokenKey) -> Self {
        let cfg = config.normalised();
        Self {
            inner: Arc::new(Inner {
                store,
                uploads: Arc::new(Semaphore::new(cfg.max_concurrent_uploads)),
                reads: Arc::new(Semaphore::new(cfg.max_concurrent_reads)),
                cfg,
                signer: TokenSigner::new(key),
                stop: watch::Sender::new(false),
                control_plane_needs_cert: AtomicBool::new(false),
            }),
        }
    }

    /// The effective (normalised) configuration.
    pub fn config(&self) -> &ArtifactServiceConfig {
        &self.inner.cfg
    }

    /// Ends every running and future `Read` stream, so graceful shutdown does not wait for
    /// slow downloads.
    pub fn stop_streams(&self) {
        self.inner.stop.send_replace(true);
    }

    /// Wraps the service in a tonic server with message size limits set from the config.
    pub fn into_server(self) -> ArtifactServiceServer<Self> {
        let cfg = &self.inner.cfg;
        let decode = cfg
            .max_upload_message_bytes
            .saturating_add(MESSAGE_OVERHEAD)
            // A full Commit: up to 10 000 ids of 32 bytes plus framing.
            .max(self.inner.store.options().max_commit_uploads.saturating_mul(40));
        let encode = cfg
            .read_message_bytes
            .max(cfg.max_list_entries.saturating_mul(LIST_ENTRY_BYTES))
            .saturating_add(MESSAGE_OVERHEAD);
        ArtifactServiceServer::new(self)
            .max_decoding_message_size(decode)
            .max_encoding_message_size(encode)
    }
}

/// Everything on the gRPC port besides the artifact service itself.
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
    service: ArtifactsService<S>,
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
        // One span per call, joined to the caller's W3C `traceparent`. No paths or tokens.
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
    let stopper = service.clone();
    let result = builder
        .add_service(service.into_server())
        .add_service(health.health_server())
        .add_service(InfoServiceServer::new(InfoServiceImpl))
        .serve_with_incoming_shutdown(jr_common::grpc_incoming(listener), shutdown)
        .await;
    stopper.stop_streams();
    result
}

impl<S> ArtifactsService<S> {
    /// Control-plane calls need a client certificate in [`ClientAuth::ControlPlane`] mode.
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
impl<S: BlobStore> ArtifactService for ArtifactsService<S> {
    async fn begin_archive(
        &self,
        request: Request<pb::BeginArchiveRequest>,
    ) -> Result<Response<pb::BeginArchiveResponse>, Status> {
        if let Err(status) = self.authorize(&request) {
            return observe("begin_archive", Err(status));
        }
        observe(
            "begin_archive",
            self.inner.begin_archive(request.into_inner()),
        )
    }

    async fn upload(
        &self,
        request: Request<Streaming<pb::UploadRequest>>,
    ) -> Result<Response<pb::UploadResponse>, Status> {
        observe("upload", self.inner.upload(request.into_inner()).await)
    }

    async fn commit(
        &self,
        request: Request<pb::CommitRequest>,
    ) -> Result<Response<pb::CommitResponse>, Status> {
        if let Err(status) = self.authorize(&request) {
            return observe("commit", Err(status));
        }
        observe("commit", self.inner.commit(request.into_inner()).await)
    }

    async fn list(
        &self,
        request: Request<pb::ListRequest>,
    ) -> Result<Response<pb::ListResponse>, Status> {
        if let Err(status) = self.authorize(&request) {
            return observe("list", Err(status));
        }
        observe("list", self.inner.list(request.into_inner()).await)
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

    type ReadStream = ReceiverStream<Result<pb::ReadResponse, Status>>;

    async fn read(
        &self,
        request: Request<pb::ReadRequest>,
    ) -> Result<Response<Self::ReadStream>, Status> {
        if let Err(status) = self.authorize(&request) {
            return observe("read", Err(status));
        }
        let result = Arc::clone(&self.inner).read(request.into_inner()).await;
        observe("read", result)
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
    fn begin_archive(
        &self,
        req: pb::BeginArchiveRequest,
    ) -> Result<pb::BeginArchiveResponse, Status> {
        let build = parse_build(req.build)?;
        let ttl = self.cfg.token_ttl.as_secs();
        Ok(pb::BeginArchiveResponse {
            write_token: self.signer.issue(&build, unix_now().saturating_add(ttl)),
            token_ttl_seconds: u32::try_from(ttl).unwrap_or(u32::MAX),
            max_file_bytes: self.store.options().max_file_bytes,
            max_upload_message_bytes: u32::try_from(self.cfg.max_upload_message_bytes)
                .unwrap_or(u32::MAX),
        })
    }

    async fn upload(
        &self,
        mut stream: Streaming<pb::UploadRequest>,
    ) -> Result<pb::UploadResponse, Status> {
        // The token is checked before a permit is taken. `Upload` is the one call open to
        // clients without a certificate, so a client with no token must not be able to hold
        // permits (and lock out real uploads) just by opening streams and sending nothing.
        // Waiting for the header costs no buffer; the permit bounds the chunk buffers.
        let Some(Msg::Header(header)) = self.next_message(&mut stream).await? else {
            return Err(Status::invalid_argument(
                "the first message must be a header",
            ));
        };
        let build = self
            .signer
            .verify(&header.write_token, unix_now())
            .map_err(|e| Status::unauthenticated(e.to_string()))?;
        build.prefix().map_err(|e| status_from(&e))?;
        let path = ArtifactPath::new(header.path).map_err(|e| status_from(&e))?;

        let _permit = Arc::clone(&self.uploads).try_acquire_owned().map_err(|_| {
            Status::resource_exhausted("too many uploads in progress; try again later")
        })?;
        let _gauge = Gauge::new(
            METRIC_ACTIVE_UPLOADS,
            &self.uploads,
            self.cfg.max_concurrent_uploads,
        );
        let mut writer = self
            .store
            .begin_upload(&build, path)
            .map_err(|e| status_from(&e))?;
        let expected = match self.receive(&mut stream, &mut writer).await {
            Ok(expected) => expected,
            Err(status) => {
                writer.abort().await;
                return Err(status);
            }
        };
        let id = writer.id().to_owned();
        let record = writer.finish(expected).await.map_err(|e| status_from(&e))?;
        Ok(pb::UploadResponse {
            upload_id: id,
            size: record.size,
            sha256: unhex32(&record.sha256).map(Vec::from).unwrap_or_default(),
        })
    }

    /// Reads data messages into `writer` until the stream ends; returns the declared hash.
    async fn receive(
        &self,
        stream: &mut Streaming<pb::UploadRequest>,
        writer: &mut UploadWriter<S>,
    ) -> Result<Option<[u8; 32]>, Status> {
        loop {
            match self.next_message(stream).await? {
                None => return Ok(None),
                Some(Msg::Data(data)) => {
                    if data.len() > self.cfg.max_upload_message_bytes {
                        return Err(Status::resource_exhausted(format!(
                            "an Upload message carries {} bytes; at most {} are allowed",
                            data.len(),
                            self.cfg.max_upload_message_bytes
                        )));
                    }
                    writer.write(&data).await.map_err(|e| status_from(&e))?;
                    metrics::counter!(METRIC_UPLOAD_BYTES)
                        .increment(u64::try_from(data.len()).unwrap_or(u64::MAX));
                }
                Some(Msg::Finish(finish)) => {
                    let expected =
                        match finish.sha256.len() {
                            0 => None,
                            _ => Some(<[u8; 32]>::try_from(finish.sha256.as_slice()).map_err(
                                |_| Status::invalid_argument("finish.sha256 must be 32 bytes"),
                            )?),
                        };
                    if self.next_message(stream).await?.is_some() {
                        return Err(Status::invalid_argument("finish must be the last message"));
                    }
                    return Ok(expected);
                }
                Some(Msg::Header(_)) => {
                    return Err(Status::invalid_argument(
                        "only the first message is a header",
                    ));
                }
            }
        }
    }

    /// The next message's content, `None` at the end of the stream. Bounded by the idle
    /// timeout. A message with no content is an error.
    async fn next_message(
        &self,
        stream: &mut Streaming<pb::UploadRequest>,
    ) -> Result<Option<Msg>, Status> {
        let message = tokio::time::timeout(self.cfg.upload_idle_timeout, stream.message())
            .await
            .map_err(|_| Status::deadline_exceeded("Upload stream was idle for too long"))??;
        match message {
            None => Ok(None),
            Some(pb::UploadRequest { msg: Some(msg) }) => Ok(Some(msg)),
            Some(pb::UploadRequest { msg: None }) => {
                Err(Status::invalid_argument("an Upload message is empty"))
            }
        }
    }

    async fn commit(&self, req: pb::CommitRequest) -> Result<pb::CommitResponse, Status> {
        let build = parse_build(req.build)?;
        let summary = self
            .store
            .commit(&build, &req.upload_ids)
            .await
            .map_err(|e| status_from(&e))?;
        Ok(pb::CommitResponse {
            file_count: summary.file_count,
            total_bytes: summary.total_bytes,
        })
    }

    async fn list(&self, req: pb::ListRequest) -> Result<pb::ListResponse, Status> {
        let build = parse_build(req.build)?;
        let dir = parse_dir(&req.dir).map_err(|e| status_from(&e))?;
        if req.page_token.len() > crate::MAX_PATH_BYTES {
            return Err(Status::invalid_argument("page_token is too long"));
        }
        let limit = match usize::try_from(req.limit) {
            Ok(0) | Err(_) => self.cfg.max_list_entries,
            Ok(n) => n.min(self.cfg.max_list_entries),
        };
        let page = self
            .store
            .list(&build, dir.as_ref(), &req.page_token, limit, req.recursive)
            .await
            .map_err(|e| status_from(&e))?;
        Ok(pb::ListResponse {
            entries: page
                .entries
                .into_iter()
                .map(|e| pb::Entry {
                    name: e.name,
                    kind: kind_to_pb(Some(e.kind)).into(),
                    size: e.size,
                    sha256: e
                        .sha256
                        .as_deref()
                        .and_then(unhex32)
                        .map(Vec::from)
                        .unwrap_or_default(),
                })
                .collect(),
            next_page_token: page.next_page_token.unwrap_or_default(),
            archived: page.archived,
        })
    }

    async fn stat(&self, req: pb::StatRequest) -> Result<pb::StatResponse, Status> {
        let build = parse_build(req.build)?;
        let path = parse_dir(&req.path).map_err(|e| status_from(&e))?;
        let info = self
            .store
            .stat(&build, path.as_ref())
            .await
            .map_err(|e| status_from(&e))?;
        Ok(pb::StatResponse {
            kind: kind_to_pb(info.kind).into(),
            size: info.size,
            sha256: info
                .sha256
                .as_deref()
                .and_then(unhex32)
                .map(Vec::from)
                .unwrap_or_default(),
            archived: info.archived,
        })
    }

    async fn read(
        self: Arc<Self>,
        req: pb::ReadRequest,
    ) -> Result<ReceiverStream<Result<pb::ReadResponse, Status>>, Status> {
        let permit = Arc::clone(&self.reads).try_acquire_owned().map_err(|_| {
            Status::resource_exhausted("too many reads in progress; try again later")
        })?;
        let build = parse_build(req.build)?;
        let path = ArtifactPath::new(req.path).map_err(|e| status_from(&e))?;
        let reader = self
            .store
            .open(&build, &path)
            .await
            .map_err(|e| status_from(&e))?;
        let size = reader.size();
        if req.offset > size {
            return Err(Status::out_of_range(format!(
                "offset {} is past the end of the file ({size} bytes)",
                req.offset
            )));
        }
        let end = match req.limit {
            0 => size,
            n => req.offset.saturating_add(n).min(size),
        };
        let (tx, rx) = mpsc::channel(READ_QUEUE);
        tokio::spawn(async move {
            let _permit = permit;
            let _gauge = Gauge::new(
                METRIC_ACTIVE_READS,
                &self.reads,
                self.cfg.max_concurrent_reads,
            );
            let mut stop = self.stop.subscribe();
            let result = tokio::select! {
                r = self.read_loop(&reader, req.offset, end, &tx) => r,
                () = stopped(&mut stop) => Err(Status::unavailable("server is shutting down")),
            };
            if let Err(status) = result {
                record_error("read", &status);
                // The client may be gone already; nothing to do then.
                let _ = tx
                    .send_timeout(Err(status), self.cfg.read_idle_timeout)
                    .await;
            }
        });
        Ok(ReceiverStream::new(rx))
    }

    async fn read_loop(
        &self,
        reader: &FileReader<S>,
        mut pos: u64,
        end: u64,
        tx: &mpsc::Sender<Result<pb::ReadResponse, Status>>,
    ) -> Result<(), Status> {
        let size = reader.size();
        if pos >= end {
            // Always one message, so the client learns the size.
            return self
                .send(
                    tx,
                    pb::ReadResponse {
                        data: Bytes::new(),
                        offset: pos,
                        size,
                    },
                )
                .await;
        }
        let piece = u64::try_from(self.cfg.read_message_bytes).unwrap_or(u64::MAX);
        while pos < end {
            let (index, chunk) = reader.chunk_at(pos).await.map_err(|e| status_from(&e))?;
            let chunk_start = u64::from(index).saturating_mul(reader.chunk_bytes());
            let chunk_end = chunk_start
                .saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX))
                .min(end);
            if chunk_end <= pos {
                return Err(Status::data_loss("a stored chunk is shorter than recorded"));
            }
            while pos < chunk_end {
                let to = chunk_end.min(pos.saturating_add(piece));
                let from = usize::try_from(pos - chunk_start)
                    .map_err(|_| Status::out_of_range("offset too large"))?;
                let upto = usize::try_from(to - chunk_start)
                    .map_err(|_| Status::out_of_range("offset too large"))?;
                if from > upto || upto > chunk.len() {
                    return Err(Status::data_loss("a stored chunk is shorter than recorded"));
                }
                // A view into the verified chunk: no copy.
                let data = chunk.slice(from..upto);
                metrics::counter!(METRIC_READ_BYTES).increment(to - pos);
                self.send(
                    tx,
                    pb::ReadResponse {
                        data,
                        offset: pos,
                        size,
                    },
                )
                .await?;
                pos = to;
            }
        }
        Ok(())
    }

    async fn send(
        &self,
        tx: &mpsc::Sender<Result<pb::ReadResponse, Status>>,
        msg: pb::ReadResponse,
    ) -> Result<(), Status> {
        tx.send_timeout(Ok(msg), self.cfg.read_idle_timeout)
            .await
            .map_err(|e| match e {
                mpsc::error::SendTimeoutError::Timeout(_) => {
                    Status::deadline_exceeded("Read client took nothing for too long")
                }
                mpsc::error::SendTimeoutError::Closed(_) => Status::cancelled("Read client left"),
            })
    }

    async fn delete(&self, req: pb::DeleteRequest) -> Result<pb::DeleteResponse, Status> {
        let build = parse_build(req.build)?;
        self.store
            .delete(&build)
            .await
            .map_err(|e| status_from(&e))?;
        Ok(pb::DeleteResponse {})
    }
}

/// Keeps a gauge equal to the permits in use of a semaphore while alive.
struct Gauge<'a> {
    name: &'static str,
    sem: &'a Semaphore,
    max: usize,
}

impl<'a> Gauge<'a> {
    fn new(name: &'static str, sem: &'a Semaphore, max: usize) -> Self {
        let g = Self { name, sem, max };
        g.update(0);
        g
    }

    fn update(&self, released: usize) {
        let in_use = self
            .max
            .saturating_sub(self.sem.available_permits())
            .saturating_sub(released);
        #[allow(
            clippy::cast_precision_loss,
            reason = "a gauge; precision above 2^52 is irrelevant"
        )]
        metrics::gauge!(self.name).set(in_use as f64);
    }
}

impl Drop for Gauge<'_> {
    fn drop(&mut self) {
        // The permit is released after the gauge, so count it as released already.
        self.update(1);
    }
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|s| *s).await;
}

fn kind_to_pb(kind: Option<EntryKind>) -> pb::EntryKind {
    match kind {
        None => pb::EntryKind::None,
        Some(EntryKind::File) => pb::EntryKind::File,
        Some(EntryKind::Directory) => pb::EntryKind::Directory,
    }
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

/// Maps an [`ArtifactError`] to the gRPC status the Java adapter acts on.
///
/// | Error | Code |
/// |---|---|
/// | `InvalidBuild`, `Key`, `InvalidPath`, `InvalidUploadId`, `UploadHashMismatch` | `INVALID_ARGUMENT` |
/// | `NotFound` | `NOT_FOUND` |
/// | `UnknownUpload` | `FAILED_PRECONDITION` |
/// | `Limit` | `RESOURCE_EXHAUSTED` |
/// | `Timeout`, `Storage` timeout | `DEADLINE_EXCEEDED` |
/// | other `Storage` | `UNAVAILABLE` |
/// | `HashMismatch`, `Corrupt`, `Json` | `DATA_LOSS` |
/// | `UnsupportedFormat`, `Task` | `INTERNAL` |
pub fn status_from(err: &ArtifactError) -> Status {
    let msg = err.to_string();
    let status = match err {
        ArtifactError::InvalidBuild(_)
        | ArtifactError::Key(_)
        | ArtifactError::InvalidPath(_)
        | ArtifactError::InvalidUploadId
        | ArtifactError::UploadHashMismatch => Status::invalid_argument(msg),
        ArtifactError::NotFound(_) => Status::not_found(msg),
        ArtifactError::UnknownUpload(_) => Status::failed_precondition(msg),
        ArtifactError::Limit(_) => Status::resource_exhausted(msg),
        ArtifactError::Timeout(_) | ArtifactError::Storage(StorageError::Timeout { .. }) => {
            Status::deadline_exceeded(msg)
        }
        ArtifactError::Storage(_) => Status::unavailable(msg),
        ArtifactError::HashMismatch { .. } | ArtifactError::Corrupt(_) | ArtifactError::Json(_) => {
            Status::data_loss(msg)
        }
        ArtifactError::UnsupportedFormat(_) | ArtifactError::Task(_) => Status::internal(msg),
    };
    if matches!(
        status.code(),
        Code::Unavailable | Code::DataLoss | Code::Internal | Code::DeadlineExceeded
    ) {
        tracing::warn!(error = %err, code = ?status.code(), "artifact operation failed");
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
                ArtifactError::InvalidPath("x".into()),
                Code::InvalidArgument,
            ),
            (ArtifactError::NotFound("x".into()), Code::NotFound),
            (
                ArtifactError::UnknownUpload("x".into()),
                Code::FailedPrecondition,
            ),
            (ArtifactError::Limit("x".into()), Code::ResourceExhausted),
            (
                ArtifactError::Timeout(Duration::from_secs(1)),
                Code::DeadlineExceeded,
            ),
            (
                ArtifactError::HashMismatch {
                    path: "x".into(),
                    chunk: 0,
                },
                Code::DataLoss,
            ),
            (ArtifactError::UnsupportedFormat(9), Code::Internal),
            (
                ArtifactError::Storage(StorageError::CorruptKey("k".into())),
                Code::Unavailable,
            ),
        ];
        for (err, code) in cases {
            assert_eq!(status_from(&err).code(), code, "{err}");
        }
    }

    #[test]
    fn zero_limits_are_raised() {
        let cfg = ArtifactServiceConfig {
            token_ttl: Duration::ZERO,
            max_upload_message_bytes: 0,
            read_message_bytes: 0,
            max_list_entries: 0,
            max_concurrent_uploads: 0,
            max_concurrent_reads: 0,
            upload_idle_timeout: Duration::ZERO,
            read_idle_timeout: Duration::ZERO,
            max_concurrent_streams: 0,
        }
        .normalised();
        assert_eq!(cfg.token_ttl, Duration::from_secs(1));
        assert_eq!(cfg.max_upload_message_bytes, 1);
        assert_eq!(cfg.max_list_entries, 1);
        assert_eq!(cfg.max_concurrent_uploads, 1);
    }
}
