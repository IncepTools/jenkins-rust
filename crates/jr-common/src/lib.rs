//! Shared foundation for every `jr-` service.
//!
//! Every service binary uses the same building blocks, so they behave the same way in
//! operation: configuration from a TOML file, structured logs, `/healthz` and `/readyz`
//! endpoints, and graceful shutdown on `SIGTERM` or Ctrl-C.

pub mod config;
pub mod health;
pub mod shutdown;
pub mod telemetry;

pub use config::{ConfigError, load_config};
pub use health::{Readiness, health_router};
pub use telemetry::{LogFormat, init_telemetry};
