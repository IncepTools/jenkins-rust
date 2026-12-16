# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project will use
[Semantic Versioning](https://semver.org/) once components are released.

## [Unreleased]

### Added

- Project README, vision, and constraints: why the project replaces Jenkins subsystems
  incrementally instead of rewriting the controller.
- Design documentation: core anatomy (checked against Jenkins `2.596-SNAPSHOT`), architecture,
  roadmap, benchmarking, compatibility and testing, security, contributing, glossary.
- Component designs: `jr-logd`, `jr-artifacts`, `jr-fingerprints`, `jr-events`, `jr-history`,
  `jr-jenkinsfile`, and the microVM runner toggle (`jr-microvm-cloud`).
- Migration plan: five-stage, zero-functional-change migration ladder with automatic rollback and
  equivalence testing.
- MicroVM isolation plan: microVM build agents, isolated testing, snapshot-restored controllers.
- ADR-0001 (incremental replacement), ADR-0002 (out-of-process gRPC), ADR-0003 (Kata-first microVM agents).
- Open-source repository setup: MIT license, contributing guide, code of conduct, security policy,
  governance, support, issue and pull request templates, docs CI.

### Added (Rust)

- Cargo workspace with shared versions, strict shared lints, release profile, `rustfmt`, `clippy`
  and `cargo-deny` configuration, and a tiered `Makefile`.
- `jr-common`: config loading, structured logging, health endpoints, graceful shutdown.
- `jr-storage`: validated `Key` (path-traversal safe), `BlobStore` trait, memory and local
  filesystem backends, shared contract tests.
- `jr-logd`: segmented, zstd-compressed, byte-exact log storage with manifest, resume after
  restart, delete, corruption detection, behaviour and property tests; service binary with
  health endpoints.
- Rust guidelines (docs/12) with top rules, build order and testing tiers; Rust CI workflow.
- `jr-proto`: tonic + prost code generated from `proto/jr/logd/v1/logd.proto` with `protox`
  (pure Rust, no system `protoc`).
- `jr-logd` gRPC API on its own port (default `127.0.0.1:7411`): `Open`, `Append` (client
  stream, answered after a durable flush), `Read` (server cap, default 4 MiB), `Tail` (server
  stream, woken by the writer, ends on close), `Stat`, `Close` and `Delete` (both idempotent).
  HMAC-SHA256 write tokens scoped to one build; every limit and timeout is configurable.
- `jr-common`: Prometheus metrics (`metrics` + `metrics-exporter-prometheus`) served on
  `/metrics` next to the health endpoints. `jr-logd` records bytes appended, active writers and
  tails, RPC counts and errors per method, and read latency.
- `jr-common`: optional OpenTelemetry trace export over OTLP/HTTP (`tracing-opentelemetry`,
  `opentelemetry-otlp`), off by default. Enable it with `[telemetry] otlp_endpoint` or
  `OTEL_EXPORTER_OTLP_ENDPOINT`; set the share of traces with `sample_ratio`. `jr-logd` gRPC calls
  join the caller's trace through the W3C `traceparent` header. The exporter is flushed on
  shutdown.
- `jr-logd` timed flush: bytes of an `Append` stream that stays open become readable within
  `flush_interval_ms` (default 2000).
- `jr-logd` TLS and mutual TLS on the gRPC port (`[tls]`: `cert_file`, `key_file`,
  `client_ca_file`, `append_without_client_cert`, `allow_plaintext`). Plaintext on a
  non-loopback address refuses to start unless `allow_plaintext = true`.
- `jr-logd` serves the standard `grpc.health.v1.Health` service and the new
  `jr.common.v1.InfoService/GetInfo` (`proto/jr/common/v1/info.proto`: version, git commit, API
  packages). Health and `/readyz` report not serving while storage is unreachable or the service
  shuts down.
- `jr-common`: JSON log lines carry `trace_id` and `span_id` inside a span.
- `jr-logd` security review against docs/08 §8.5, in `docs/components/logd.md`; parser
  property tests; warning for a token key file readable by group or others.
- `fuzz/`: cargo-fuzz targets (nightly, outside the workspace) for the `jr-logd` write-token
  parser, manifest parsing and validation, build reference and storage key parsing, and `Append`
  message handling. CI runs each for 60 s nightly; `cargo audit` runs in CI next to `cargo deny`.
- ADR-0005 (Proposed): `jr-logd` write tokens, service-issued HMAC now versus adapter-signed
  Ed25519 (docs/08 §8.3). `jr-logd` docs: issuing and rotating certificates for the adapter, and
  HTTP `/readyz` probes when mutual TLS is required.
- `bench/`: `jr-bench-gen` writes a deterministic synthetic `JENKINS_HOME` (folders, freestyle
  and Pipeline jobs, builds, logs, artifacts, fingerprints) in the stock formats, presets S/M/L
  from docs/06; `jr-bench-driver` sends fixed-rate build triggers (API token, crumb), page reads
  and signed GitHub webhooks and reports p50/p95/p99 and errors as JSON.
- `bench/README.md`, report template, and a placeholder `bench/plugins.txt`.
- `jr-artifacts` service and `jr.artifacts.v1` gRPC API (`BeginArchive`, `Upload`, `Commit`,
  `List`, `Stat`, `Read`, `Delete`): SHA-256 per chunk and per file, HMAC write tokens scoped to
  one build, TLS/mTLS, health, metrics, graceful shutdown; config
  `config/jr-artifacts.example.toml` (ports 7420 and 7421). Java adapter not started.
- `jr-fingerprints` service: JEP-226 `FingerprintStorage` backend over gRPC
  (`jr.fingerprints.v1`: `Save`, `Load`, `Delete`, `IsReady`, `List`), sharded versioned records
  on `jr-storage`, a port of Jenkins' `RangeSet` with property tests, paginated cleanup listing,
  health, metrics and TLS/mTLS; ports 7430 (HTTP) and 7431 (gRPC). Java adapter not started.

### Changed (Rust)

- `jr-logd` writes are cheaper. A flush that leaves the last segment partial rewrites that
  segment on the next flush instead of adding a new short one. All full segments of one append
  share one manifest write. A 1 MiB append with 64-byte segments no longer takes over 30 s.
  Readers accept a segment longer than its manifest entry and use only the listed bytes, so a
  crash between the segment write and the manifest write stays safe.
- `jr-storage`: `ObjectStoreBackend` over any `object_store::ObjectStore` behind the optional
  `object-store` cargo feature (cloud backends: `aws`, `gcp`, `azure` features). It passes the
  same contract tests (in-memory and local-filesystem object stores; no cloud calls in tests).
  Every call has a timeout (default 60 s). New `StorageError` variants: `Backend`, `Timeout`.
  New contract test: `list` uses plain string prefixes on every backend. CI and `make` now build
  and test with `--all-features`.

### Added (Java adapters)

- `java-adapters/jr-logd-adapter`: Jenkins plugin implementing JEP-210 `LogStorageFactory` against
  `proto/jr/logd/v1/logd.proto` (grpc-java stubs generated at build time). Off by default;
  configurable in the UI and JCasC (`unclassified: jrLogd:`). Shadow mode copies every console
  byte to jr-logd in the background and compares length and SHA-256 at build end; primary mode
  also reads raw console text of verified builds from jr-logd, with stock fallback. Stock storage
  is used when the adapter is off or the service is unreachable at build start. JenkinsRule tests
  with an in-process fake `LogService`.
- `jr-logd-adapter`: when jr-logd goes down mid-build, the copy spills to a bounded file in the
  build directory (256 MiB) and is replayed from the service's reported length when it returns,
  then the file is deleted; spilled and replayed bytes are counted. The build is never blocked.
- `jr-logd-adapter`: migration stage 2 (`mode: VERIFY`): finished, verified builds are served from
  stock storage while a sampled range is also read from jr-logd and compared in the background.
- `jr-logd-adapter`: automatic rollback per migration plan §10.3. Past a mismatch or
  incomplete-copy threshold (configurable in the UI and JCasC: `autoRollback`,
  `mismatchThresholdPercent`, `incompleteThresholdPercent`, `minBuildsForRates`) the adapter
  drops one stage, records why, and shows an `AdministrativeMonitor` in Manage Jenkins with a
  reset action.
- `jr-logd-adapter`: health is probed with the standard `grpc.health.v1.Health` service, and
  `jr.common.v1.InfoService/GetInfo` is the minimum-version check: a service that does not list
  `jr.logd.v1` is shown as incompatible and the adapter stays inactive.
- Java adapters CI workflow (`.github/workflows/java-adapters.yml`: Temurin 21, Maven cache,
  `./mvnw -B -ntp verify`) and a Maven wrapper pinned to Apache Maven 3.9.16 (checksum-verified),
  because Ubuntu's `maven` package cannot build Jenkins plugins (`Unknown packaging: hpi`).
- jr-logd adapter: TLS and mutual TLS on the gRPC channel. Server CA as PEM, client certificate from
  a Jenkins certificate credential, plaintext only to loopback unless `allowPlaintext` (with a
  warning), TLS handshake errors named in Test connection.
- jr-logd adapter: sends the build's W3C `traceparent` to jr-logd when the Jenkins OpenTelemetry
  plugin is installed (optional dependency). The plugin's log storage factory no longer deactivates
  the adapter while its log export is off.

### Added (developer setup)

- Development setup guide (docs/13) for Linux, macOS, WSL2, dev container and Docker.
- `scripts/setup.sh` (dry run by default, user-level, no sudo) and `scripts/doctor.sh`.
- Git hooks: pre-commit (fmt + compile check, secrets guard), commit-msg, pre-push.
- Dev container, shared VS Code settings, Cargo aliases.
- `jr-logd` container image (multi-stage, distroless, non-root), `compose.yaml`, `.dockerignore`.

### Fixed

- `jr-logd`: a job name just under the storage key length limit passed validation although
  its manifest and segment keys were too long, so every call failed inside the store. It is now
  rejected up front with `INVALID_ARGUMENT` (found by the `build_ref` fuzz target).
- `jenkins/` is now a registered submodule pointing to `jenkinsci/jenkins` (it was recorded
  without a `.gitmodules` entry, so fresh clones could not fetch it).

[Unreleased]: https://github.com/IncepTools/jenkins-rust/commits/main
