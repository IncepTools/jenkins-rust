//! Health (`grpc.health.v1.Health`), version (`jr.common.v1.InfoService`) and the storage
//! readiness probe, tested through a real server like the Java adapter and Kubernetes use them.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use jr_common::Readiness;
use jr_logd::{
    LOG_SERVICE_NAME, LogServiceConfig, LogStore, LogStoreOptions, LogdService, ServeOptions,
    ServingState, TokenKey,
};
use jr_proto::common::v1::GetInfoRequest;
use jr_proto::common::v1::info_service_client::InfoServiceClient;
use jr_storage::{BlobStore, Key, MemoryStore, StorageError};
use tokio::sync::watch;
use tonic::transport::Channel;
use tonic_health::pb::HealthCheckRequest;
use tonic_health::pb::health_check_response::ServingStatus;
use tonic_health::pb::health_client::HealthClient;

/// A memory store that can be switched "down" to simulate an unreachable backend.
#[derive(Clone, Default)]
struct Flaky {
    inner: MemoryStore,
    down: Arc<AtomicBool>,
}

impl Flaky {
    fn check(&self) -> Result<(), StorageError> {
        if self.down.load(Ordering::Relaxed) {
            Err(StorageError::CorruptKey("backend down (test)".into()))
        } else {
            Ok(())
        }
    }
}

impl BlobStore for Flaky {
    async fn put(&self, key: &Key, data: Bytes) -> Result<(), StorageError> {
        self.check()?;
        self.inner.put(key, data).await
    }
    async fn get(&self, key: &Key) -> Result<Option<Bytes>, StorageError> {
        self.check()?;
        self.inner.get(key).await
    }
    async fn delete(&self, key: &Key) -> Result<(), StorageError> {
        self.check()?;
        self.inner.delete(key).await
    }
    async fn list(&self, prefix: &Key) -> Result<Vec<Key>, StorageError> {
        self.check()?;
        self.inner.list(prefix).await
    }
}

struct Running {
    channel: Channel,
    state: ServingState,
    readiness: Readiness,
    store: Flaky,
    _stop: watch::Sender<bool>,
}

async fn start() -> Running {
    let store = Flaky::default();
    let logs = LogStore::new(store.clone(), LogStoreOptions::default());
    let service = LogdService::new(
        logs.clone(),
        LogServiceConfig::default(),
        TokenKey::new(&[1; 32]).unwrap(),
    );
    let readiness = Readiness::new();
    let state = ServingState::new(readiness.clone()).await;
    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn(jr_logd::run_storage_probe(
        logs,
        state.clone(),
        Duration::from_millis(20),
        Duration::from_secs(1),
        stop_rx,
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let options = ServeOptions {
        tls: None,
        health: Some(state.clone()),
    };
    tokio::spawn(jr_logd::serve(
        listener,
        service,
        options,
        std::future::pending(),
    ));
    let channel = Channel::from_shared(format!("http://{addr}"))
        .unwrap()
        .connect()
        .await
        .unwrap();
    Running {
        channel,
        state,
        readiness,
        store,
        _stop: stop_tx,
    }
}

async fn status(channel: &Channel, service: &str) -> ServingStatus {
    let resp = HealthClient::new(channel.clone())
        .check(HealthCheckRequest {
            service: service.into(),
        })
        .await
        .unwrap()
        .into_inner();
    ServingStatus::try_from(resp.status).unwrap()
}

/// Waits until both the gRPC status and `/readyz`'s flag match `want`.
async fn wait_for(r: &Running, want: ServingStatus) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let both = status(&r.channel, "").await == want
            && status(&r.channel, LOG_SERVICE_NAME).await == want
            && r.readiness.is_ready() == (want == ServingStatus::Serving);
        if both {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "never reached {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn health_follows_storage_and_shutdown() {
    let r = start().await;
    wait_for(&r, ServingStatus::Serving).await;

    r.store.down.store(true, Ordering::Relaxed);
    wait_for(&r, ServingStatus::NotServing).await;
    r.store.down.store(false, Ordering::Relaxed);
    wait_for(&r, ServingStatus::Serving).await;

    // Shutdown wins over a healthy backend, for good.
    r.state.begin_shutdown().await;
    wait_for(&r, ServingStatus::NotServing).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(status(&r.channel, "").await, ServingStatus::NotServing);
    assert!(!r.state.is_ready());
}

#[tokio::test]
async fn info_reports_version_and_api_packages() {
    let r = start().await;
    let info = InfoServiceClient::new(r.channel.clone())
        .get_info(GetInfoRequest {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(info.service, "jr-logd");
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert_ne!(info.git_commit, "");
    assert!(info.api_packages.iter().any(|p| p == "jr.logd.v1"));
    assert!(info.api_packages.iter().any(|p| p == "grpc.health.v1"));
}
