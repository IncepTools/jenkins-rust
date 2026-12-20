//! Serving state shared by `/readyz` (HTTP) and the standard gRPC health service
//! (`grpc.health.v1.Health`), plus the service's version (`jr.common.v1.InfoService`).
//!
//! The state is `SERVING` only while storage answers and the service is not shutting down.
//! A background probe checks storage every `health_check_interval`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use jr_common::Readiness;
use jr_proto::common::v1 as info_pb;
use jr_storage::BlobStore;
use tokio::sync::{Mutex, watch};
use tonic::{Request, Response, Status};
use tonic_health::ServingStatus;
use tonic_health::pb::health_server::HealthServer;
use tonic_health::server::{HealthReporter, HealthService};

use crate::ArtifactStore;

/// Health name of the artifact service, as clients ask for it in `grpc.health.v1.Health/Check`.
pub const ARTIFACT_SERVICE_NAME: &str = "jr.artifacts.v1.ArtifactService";

/// Protobuf packages served by `jr-artifacts`, reported by `GetInfo`.
pub const API_PACKAGES: &[&str] = &["grpc.health.v1", "jr.artifacts.v1", "jr.common.v1"];

/// Readiness for HTTP `/readyz` and gRPC health, kept in step. Cheap to clone.
#[derive(Debug, Clone)]
pub struct ServingState {
    readiness: Readiness,
    reporter: HealthReporter,
    stopping: Arc<AtomicBool>,
    /// Held for each whole update, so the three statuses change together and a storage
    /// check that started before shutdown can't report serving after it.
    update: Arc<Mutex<()>>,
}

impl ServingState {
    /// Creates the state, starting as *not serving* until the first storage check.
    ///
    /// Both health names (`""` and [`ARTIFACT_SERVICE_NAME`]) are registered as `NOT_SERVING` before
    /// this returns, so a health check never gets `NOT_FOUND` ("service not registered"),
    /// however early it arrives.
    pub async fn new(readiness: Readiness) -> Self {
        let state = Self {
            readiness,
            reporter: HealthReporter::new(),
            stopping: Arc::new(AtomicBool::new(false)),
            update: Arc::new(Mutex::new(())),
        };
        state.publish(false).await;
        state
    }

    /// The gRPC health service backed by this state.
    pub fn health_server(&self) -> HealthServer<HealthService> {
        HealthServer::new(HealthService::from_health_reporter(self.reporter.clone()))
    }

    /// Reports whether storage is reachable. Ignored (stays not serving) once shutdown began.
    pub async fn set_ready(&self, ok: bool) {
        let _update = self.update.lock().await;
        let ok = ok && !self.stopping.load(Ordering::Acquire);
        self.publish(ok).await;
    }

    /// Sets `/readyz` and both gRPC health names to `ok`. Callers hold `update`.
    async fn publish(&self, ok: bool) {
        self.readiness.set(ok);
        let status = if ok {
            ServingStatus::Serving
        } else {
            ServingStatus::NotServing
        };
        self.reporter.set_service_status("", status).await;
        self.reporter
            .set_service_status(ARTIFACT_SERVICE_NAME, status)
            .await;
    }

    /// Marks the service as shutting down: not serving from now on.
    pub async fn begin_shutdown(&self) {
        self.stopping.store(true, Ordering::Release);
        self.set_ready(false).await;
    }

    /// Whether the service currently reports ready.
    pub fn is_ready(&self) -> bool {
        self.readiness.is_ready()
    }
}

/// Checks storage every `interval` (each check bounded by `timeout`) and updates `state`,
/// until `stop` is set. Logs only changes, so a long outage doesn't flood the log.
pub async fn run_storage_probe<S: BlobStore>(
    store: ArtifactStore<S>,
    state: ServingState,
    interval: Duration,
    timeout: Duration,
    mut stop: watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval(interval.max(Duration::from_millis(10)));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last: Option<bool> = None;
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.wait_for(|s| *s) => return,
        }
        let ok = match tokio::time::timeout(timeout, store.check()).await {
            Ok(Ok(())) => true,
            Ok(Err(err)) => {
                if last != Some(false) {
                    tracing::warn!(error = %err, "storage is unreachable; reporting not ready");
                }
                false
            }
            Err(_) => {
                if last != Some(false) {
                    tracing::warn!(?timeout, "storage check timed out; reporting not ready");
                }
                false
            }
        };
        if ok && last == Some(false) {
            tracing::info!("storage is reachable again; reporting ready");
        }
        last = Some(ok);
        state.set_ready(ok).await;
    }
}

/// `jr.common.v1.InfoService`: name, version and git commit of this binary.
#[derive(Debug, Clone, Copy, Default)]
pub struct InfoServiceImpl;

/// Version information of this build.
pub fn info() -> info_pb::GetInfoResponse {
    info_pb::GetInfoResponse {
        service: "jr-artifacts".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        git_commit: env!("JR_GIT_COMMIT").into(),
        api_packages: API_PACKAGES.iter().map(|p| (*p).to_owned()).collect(),
    }
}

#[tonic::async_trait]
impl info_pb::info_service_server::InfoService for InfoServiceImpl {
    async fn get_info(
        &self,
        _request: Request<info_pb::GetInfoRequest>,
    ) -> Result<Response<info_pb::GetInfoResponse>, Status> {
        Ok(Response::new(info()))
    }
}

#[cfg(test)]
mod tests {
    use tonic_health::pb::HealthCheckRequest;
    use tonic_health::pb::health_server::Health;

    use super::*;

    async fn grpc_status(state: &ServingState, service: &str) -> Result<i32, Status> {
        HealthService::from_health_reporter(state.reporter.clone())
            .check(Request::new(HealthCheckRequest {
                service: service.into(),
            }))
            .await
            .map(|resp| resp.into_inner().status)
    }

    /// A health check that arrives before the first storage check used to get `NOT_FOUND`
    /// ("service not registered") for the service name and `SERVING` for `""`.
    #[tokio::test]
    async fn both_names_report_not_serving_before_the_first_storage_check() {
        let readiness = Readiness::new();
        readiness.set(true);
        let state = ServingState::new(readiness.clone()).await;
        for name in ["", ARTIFACT_SERVICE_NAME] {
            let status = grpc_status(&state, name).await.expect("name is registered");
            assert_eq!(status, ServingStatus::NotServing as i32, "{name:?}");
        }
        assert!(!readiness.is_ready());
    }

    /// A storage result that was in flight when shutdown began must not land after it.
    /// A stress check of the invariant `update` enforces: the unlocked window was a few
    /// instructions wide, so this rarely failed without the lock.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn shutdown_wins_over_storage_results_in_flight() {
        for _ in 0..50 {
            let state = ServingState::new(Readiness::new()).await;
            let probes: Vec<_> = (0..4)
                .map(|_| {
                    let state = state.clone();
                    tokio::spawn(async move {
                        for _ in 0..20 {
                            state.set_ready(true).await;
                        }
                    })
                })
                .collect();
            tokio::task::yield_now().await;
            state.begin_shutdown().await;
            for probe in probes {
                probe.await.expect("probe task");
            }
            for name in ["", ARTIFACT_SERVICE_NAME] {
                let status = grpc_status(&state, name).await.expect("name is registered");
                assert_eq!(status, ServingStatus::NotServing as i32, "{name:?}");
            }
            assert!(!state.is_ready());
        }
    }
}
