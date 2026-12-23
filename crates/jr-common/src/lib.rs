//! Shared foundation for every `jr-` service.
//!
//! Every service binary uses the same building blocks, so they behave the same way in
//! operation: configuration from a TOML file, structured logs, `/healthz` and `/readyz`
//! endpoints, Prometheus metrics on `/metrics`, optional OpenTelemetry trace export, graceful
//! shutdown on `SIGTERM` or Ctrl-C, and the same gRPC socket settings ([`grpc_incoming`]).

pub mod config;
pub mod grpc;
pub mod health;
pub mod metrics;
pub mod shutdown;
pub mod telemetry;

pub use config::{ConfigError, load_config};
pub use grpc::grpc_incoming;
pub use health::{Readiness, health_router};
pub use metrics::{Metrics, MetricsError, init_metrics};
pub use telemetry::{
    LogFormat, Telemetry, TelemetryConfig, TelemetryError, init_telemetry, init_telemetry_with,
    set_parent_from_headers,
};
