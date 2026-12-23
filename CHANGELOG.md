# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project will use
[Semantic Versioning](https://semver.org/) once components are released.

## [Unreleased]

### Added (jr-history, milestone 1)

- New service `jr-history`: a derived, read-side index of build summaries (`build.xml` stays the
  record of truth). The gRPC API (`jr.history.v1.HistoryService`) gives paged, filtered history
  per job using Jenkins' own history search and status rules, and a bounded search across the jobs
  the caller names. Stored on `BlobStore` as per-job heads and 128-build chunks, with a write order
  that is safe at every crash point, bounded work per call, health, metrics and mutual TLS. 61
  tests. The design review in [docs/components/history.md](docs/components/history.md) checks every
  upstream claim. Only new pages are possible today; faster stock pages and start-up need the
  build-record storage JEP ([ADR-0008](docs/adr/0008-history-derived-read-index.md), Proposed).
  The Java adapter is not built yet.

### Fixed (latency)

- Every service's gRPC port ran with Nagle's algorithm on: with `serve_with_incoming_shutdown`,
  tonic ignores `tcp_nodelay(true)`, so small replies waited about 40 ms. New
  `jr_common::grpc_incoming` sets `TCP_NODELAY` on every accepted connection, and all five
  services use it, each with a regression test. Measured locally: jr-logd Read p50 41 ms → 0.38
  ms; jr-events Ack 23.7 → 0.89 ms. This is the likely cause of most of the slower page
  times in the first stock-versus-migrated comparison; the VM re-run will confirm.
- jr-artifacts read path: chunks are hashed with `ring` instead of portable `sha2` (1.80 → 0.31 ms
  per MiB locally; every chunk a Read touches is still verified), Read data goes out as zero-copy
  slices of the verified chunk, and the adapter reads 4 MiB chunk-aligned windows instead of 1 MiB
  (it was fetching and verifying each chunk four times; a 32 MiB file 75 → 31 ms locally) and
  copies each window once. The adapter's trigger judges `Read` as a bulk call. Locally, `PRIMARY`
  artifact download went from about 2.5× stock at p50 (p99 46–82 ms) to stock + 1.3–2.1 ms (p99
  11–20 ms; at the B5 request rate it overlaps stock's range, back to back it is still about 1.5×
  stock). The VM comparison has not been re-run.
- jr-events webhook forwarding keeps up with intake. The adapter forwards with a pool of
  `forwardConcurrency` threads (default 8, 1–64, UI and JCasC) and batches Acks. Events of one
  repository go one at a time, in queue order, each after the earlier one is acknowledged;
  repositories proceed in parallel (stock Jenkins keeps no order at all). Failures leave later
  events unacknowledged so jr-events redelivers them in order, and failures in flight together
  roll back one stage, not two. Locally, 3,000 signed pushes: 38 events/s before, 518 with
  `TCP_NODELAY` alone, about 1,400 with 8 forwarders. B6 still has to be re-run on the benchmark
  VM.
- The adapters' p99 latency rollback trigger judges two kinds of call separately: control-plane
  calls (`latencyBudgetMillis`, default 10 ms, was 5; a saved 5 is upgraded) and bulk reads timed
  to their first page (`bulkLatencyBudgetMillis`, new, default 25 ms). It rolls back only on a
  sustained regression: more than 1 % slow, with slow calls in at least 3 separate 30-second
  intervals of the 15-minute window, so one JVM pause no longer rolls a healthy service back (it
  rolled jr-artifacts back twice during the first comparison). See migration plan §10.3,
  "Latency budgets".
- Fingerprint cleanup no longer makes a round trip per record. New `LoadBatch` RPC on
  jr-fingerprints (records in request order, bounded by `max_batch_ids` 1000, `max_batch_bytes`
  4 MiB and `batch_read_concurrency` 16; unreadable records reported per id). The adapter reads
  each `List` page with it and answers core's own loads from the batch, so core's
  `cleanFingerprint` still makes every decision. A write that ends after a batch read sends that
  load back to the service, so a usage recorded during the scan is never lost. An older service,
  a refused batch size or a mid-scan failure falls back to one `Load` per record. The sync's stock
  comparison is batched the same way. Locally, 10,000 records in the B7 shape (warm-run medians,
  laptop): 0.87 s / 0.52 s controller CPU, against 2.32 s / 1.52 s before and 1.47 s / 0.76 s for
  stock files. B7 still has to be re-run on the benchmark VM.

### Added (releases)

- Tag-driven release workflow (`.github/workflows/release.yml`). Pushing a `vX.Y.Z` tag builds
  and tests everything, publishes the four service images to GHCR
  (`ghcr.io/inceptools/jenkins-rust/<service>:X.Y.Z`, amd64 and arm64, immutable tags, BuildKit
  SBOM and provenance), and creates a GitHub Release with the five adapter plugins, static musl
  binaries for x86_64 and aarch64, one SPDX SBOM per asset and `SHA256SUMS`. Keyless cosign
  signing and provenance attestations run on a private repository only with
  `RELEASE_SIGNING=true`. Running the workflow by hand is a dry run that publishes nothing.
  [docs/16-releases.md](docs/16-releases.md) covers versioning and the release checklist; the
  operator guide explains how to download and verify a release. Not yet proven end to end: the
  first dry run on `main` has to show the multi-arch merge, signing and Maven release versioning
  work.

### Added (design: stage 4 agent-direct writes)

- [ADR-0007](docs/adr/0007-agent-direct-writes.md) (Proposed): agents write logs and artifacts
  straight to `jr-logd` and `jr-artifacts` over HTTPS with the JDK HTTP client, so those bytes no
  longer cross Remoting to the controller (the two largest stock costs in the Phase 0 baseline).
  Tokens are adapter-signed Ed25519 v2, scoped to one build, one operation and one service, and
  short-lived. Every failure falls back to the controller path and is counted. Stage 4 splits into
  `DIRECT` (a stock copy is still exported) and `ONLY`, with milestones S4-M0 to S4-M6 in
  migration plan §10.4. Upstream finding: durable-task watch mode is off by default, so `sh`
  output reaches an agent-side log listener only when the operator turns it on. Six questions for
  the owner are listed in the ADR. Docs only; no code changed.

### Added (benchmarks)

- bench: M and L presets redefined to fit the 150 GB benchmark VM (M ≈ 30 GiB / 2.3M inodes,
  L ≈ 49 GiB / 4.6M inodes, down from ≈ 10 TiB and ≈ 1 PiB). Job and folder counts are kept; build
  records, artifacts and fingerprints keep their counts, and full-size logs and artifacts are written
  only on each job's newest builds (`--full-log-builds`, `--old-log-bytes`, `--artifact-builds`).
  S is unchanged. `jr-bench-gen --dry-run` prints a tested size estimate and the preset budget.
- First stock-versus-migrated comparison, size S, same VM, 5 alternating runs each
  (`bench/reports/2026-12-20-stock-vs-migrated-s.md`). At commit 3432f97 the migrated controller
  is not faster: the same on 6 of 9 page types, worse on the three served from a Rust service
  (artifact download p99 14 → 104 ms, console text 19 → 66 ms, console 70 → 118 ms), better on
  webhook intake (p99 5.2 → 3.5 ms). Fingerprint cleanup took 3.2× longer, jr-events forwarding
  drained 24,000 events in 10–15 minutes, and the 5 ms latency budget rolled jr-artifacts back
  twice under load. The baseline report's latency budget section is corrected accordingly.
- jr-bench-gen: Pipeline console notes are now well-formed with bounded lengths (32-byte MAC,
  payload at most 256 bytes), so Jenkins no longer allocates up to GiBs per generated note when
  rendering `/console`. Regenerate older benchmark homes.
- Phase 0 baseline for size S: stock Jenkins 2.595, B1–B7 with 5 runs each, JFR and
  async-profiler, plus each Rust service called directly over gRPC
  (`bench/reports/baseline-2.595.md`). Every service call has a p99 under 3.3 ms. The interim
  report's "saturated console page" came from the data generator writing random bytes as console
  notes; on note-free logs the console page has a 66 ms p99.

### Added (operator guide)

- An operator guide for the four Phase 1 components (`docs/user-guide/`, a new "User guide"
  section of the site). An overview page covers what jr-logd, jr-artifacts, jr-fingerprints and
  jr-events share: building the container images and adapter plugins, the service configuration
  file, the common adapter settings in the UI and JCasC, the migration stages and how to promote,
  the §10.3 automatic rollback triggers and Reset after review, health, metrics, TLS, mutual TLS
  and write tokens, logs and traces, backup and upgrades, and troubleshooting. A page per
  component adds its own settings, JCasC examples, stage behaviour, backup needs and
  troubleshooting. Every setting, default, endpoint and message comes from the code.
- Each adapter's `UserGuideJcascTest` loads its guide page's JCasC examples as written; the Java
  adapters workflow also runs on changes to `docs/user-guide/**`.

### Changed (docs)

- Migration plan §10.3 "Control" describes the controls as built (`enabled` and a named `mode`;
  no folder scoping or audit file yet) and warns that lowering `mode` does not clear a rollback.
- `java-adapters/README.md` lists all four adapters.

### Added (jr-events Native mode)

- Events now carry `ref_change` and `repository_urls` (proto fields 14 and 15, additive; record
  format still 1). The adapter gets an opt-in `NATIVE` stage that fires SCM events built by
  `NativeEventFactory` extensions through scm-api (an optional dependency), forwards events no
  factory takes, and rolls back to `DELIVER`. No factory for any SCM plugin ships yet. New golden
  case `events-native-push`.

### Added (jr-jenkinsfile)

- Milestone 2: Jenkinsfiles are checked against a step catalogue (steps and parameters, agent
  types, `when` conditions, options, triggers, parameter and tool types). The catalogue is
  exported from a controller by `catalog/export-catalog.groovy` and passed with `--catalog`
  (repeatable, merged); a built-in copy is used otherwise. Problems are errors with a complete
  catalogue and warnings otherwise; unknown steps are always warnings, as the controller accepts
  them. `--format sarif` writes SARIF 2.1.0 for GitHub code scanning. New structural rules came
  from comparing with the stock Declarative validator, which runs as compose profile
  `jenkinsfile` (`make jenkinsfile-validate`). jr-jenkinsfile agrees with it on all 35
  Declarative corpus files and on 401 of the plugin's 416 Declarative test Jenkinsfiles, and is
  never stricter; recorded verdicts are replayed offline by `tests/controller.rs`.
- `jr-jenkinsfile` milestone 1 (Phase 2): `jr-jenkinsfile check` validates Jenkinsfiles offline,
  without a controller, and reports problems as `path:line:column: error[code]: message` or JSON
  (exit 1 on errors). A hand-written Groovy lexer and error-tolerant parser find unterminated
  strings and comments and unbalanced brackets in any Pipeline. For Declarative Pipelines, the
  structure rules of the `pipeline-model-definition` plugin that need no installed plugins:
  required and allowed sections, `stage` shape, `steps` content, `post` conditions,
  `environment`, `input`, `matrix`, and `parallel`/`matrix` nesting. Codes and texts are the
  plugin's message keys, checked against its 2.2293 jars; the remaining unverified details are
  listed in [the design](docs/components/jenkinsfile.md#as-built-milestone-1). Input is
  bounded (1 MiB, nesting 128, 500 diagnostics) and fuzzed (`jenkinsfile_check`). No new
  dependencies.

### Added (equivalence)

- `jr-diff` (`tools/diff`) runs a scenario against a stock and a migrated controller and reports
  every difference: status or exit code, named headers, and body or CLI output compared as bytes,
  SHA-256, JSON, or normalised text. Volatile values are hidden only by a reviewed per-scenario
  list. `jr-diff check` validates scenarios against the golden corpus. It takes two URLs; starting
  controllers from a snapshot waits for the microVM runner.
- Golden jobs for 9 of the 14 corpus cases (`tests/golden/jobs/`) and a stock-versus-migrated
  controller pair (`make up-equivalence`, `make equivalence`). The migrated controller runs
  logd, artifacts and fingerprints at PRIMARY and events at DELIVER. All 12 scenarios are equal
  (8 of 12 before the fixes below).
- jr-diff steps can send a `Range` request header.

### Fixed (Java adapters, startup)

- Adapters fell back to stock right after Jenkins started. Health stayed `UNKNOWN` until the
  first periodic probe (core starts it at a random time within 30 s) and was read as "down", so
  builds started in that window used stock for their whole life (jr-logd 5 of 400 builds in the S
  benchmark; jr-artifacts had the same gap), and a jr-fingerprints sync in that window skipped
  every file with no warning (all 10,800). Every enabled adapter now probes its service while
  Jenkins starts, before any build can start; startup waits at most the largest configured
  deadline (default 5 s), and only when a service does not answer. A decision that still finds no
  answer uses stock and starts a probe at once. The fingerprint sync waits for the first probe (at
  most twice the deadline); if the service is down it does nothing, reports
  `not run, jr-fingerprints is not up`, and the next run tries again. In stages 1 and 2 a sync no
  longer runs while the service is known to be down.

### Fixed (Rust)

- Security review of jr-events (service and adapter, Native mode included), recorded in
  `docs/components/events.md`. Fixed: a sender hanging up while its webhook was being stored left
  the queue slot marked "writing" and stopped all delivery until a restart (High); the webhook
  port now has connection limits and a header timeout (`max_webhook_connections`,
  `webhook_connection_timeout_secs`); a forwarding loop through the ingress is refused with 421;
  kept headers are capped at 16 KiB (431) and counted in `max_queued_bytes`; forged requests to
  the public stock endpoints no longer skew the OBSERVE comparison; a webhook secret file that
  others can read logs a warning. New `webhook_verify` fuzz target in the nightly matrix. Open:
  Native mode over a plaintext adapter connection, memory held by unauthenticated bodies, replay.
- Security reviews of jr-artifacts and jr-fingerprints (service and adapter), recorded in their
  component docs. Fixed: stage 3 could serve a renamed job's build with another job's artifacts
  (now served from stock); jr-artifacts `Upload` let clients without a token hold every upload
  permit (token now checked first).
- jr-artifacts and jr-logd warn at startup when TLS has no client CA, as jr-fingerprints and
  jr-events already did.
- `jr-logd`, `jr-artifacts`, `jr-fingerprints` and `jr-events`: gRPC health registers the
  overall status and the service name as `NOT_SERVING` at start-up. Before the first storage
  check, `Check` answered `NOT_FOUND` ("service not registered") for the service name, which
  the adapter reported as an incompatible service, and `SERVING` for `""`. A storage check that
  was in flight when shutdown began can no longer report `SERVING` after it.

### Fixed (equivalence findings)

- jr-artifacts stage 3: zip downloads (`*zip*`) are now byte for byte the stock zip.
  `RustVirtualFile` did not override `VirtualFile.zip`, so core's generic version wrote entries
  in `list()` order, without Unix modes, and with links stock leaves out. It now scans the stock
  archive directory with the same `DirScanner.Glob` and writes each entry as core's `ZipArchiver`
  does; only the bytes come from jr-artifacts.
- jr-artifacts stage 3: an archive with symbolic links (or `@tmp` or empty directories) is served
  from the stock archive. Core's link handling is in restricted `VirtualFile` methods an adapter
  may not override, so the view left dangling and outside links out of the artifact list and
  served a link inside the archive that stock answers 404 for. Verification now records
  `stockOnly` in `jr-artifacts.properties`.
- jr-logd: a new job with the name of a deleted job has its builds copied again. Core deletes a
  job without calling `RunListener.onDeleted` for its builds, so `Open` found the old closed log
  and the copy was abandoned. Before its first successful `Open`, a copy now deletes a log it finds
  (closed or not empty) and opens it again; it never deletes after that, and a build whose name
  is still being copied by an earlier session uses stock storage only. `run_golden.py` now
  deletes each golden job whole, so every equivalence run exercises this.

### Fixed (CI)

- Nightly fuzz jobs build for `x86_64-unknown-linux-gnu`. The prebuilt `cargo-fuzz` is a musl
  binary and defaulted to the musl target, where AddressSanitizer cannot link.
- `TlsTest` connects to `127.0.0.1`, the address its fake server binds, instead of `localhost`,
  which CI runners resolve to `::1` first.
- Dependabot no longer bumps `dtolnay/rust-toolchain`; its `@1.85` ref is the MSRV pin.

### Added (local stack)

- `compose.yaml` runs all four services: `jr-logd`, `jr-artifacts`, `jr-fingerprints` and
  `jr-events`. One `docker/jr-service.Dockerfile` (build argument `SERVICE`) replaces
  `docker/jr-logd.Dockerfile`; `make docker SERVICE=<name>` builds one image.

- Jenkins test controller in the compose stack (profile `jenkins`, `make up-jenkins`): LTS with
  the adapter plugins built from this repository, configured by JCasC with every adapter at its
  first migration stage.

### Fixed (Java adapters)

- The adapters work on a controller that has the OpenTelemetry plugin. Its `opentelemetry-api`
  bundles `protobuf-java` 4.31.1, which Jenkins loaded ahead of ours, so the generated classes
  threw `ProtobufRuntimeVersionException`. gRPC and protobuf now live, relocated, in one
  `jr-grpc` jar bundled by `jr-common-adapter` ([ADR-0006](docs/adr/0006-relocate-protobuf-and-grpc-in-adapters.md)).
  `OpenTelemetryCoexistenceTest` covers it, and the compose controller installs OpenTelemetry again.
- Local-disk storage tests pass on case-insensitive filesystems (macOS); `LocalFsStore` documents
  that it needs a case-sensitive one.

### Security (container images)

- Service images run on `distroless/cc-debian13`, pinned by digest, and build on `rust:1-trixie`.
  `cc-debian12` still shipped unpatched `libc6` (CVE-2026-136270) and `libssl3`
  (CVE-2026-84782).
- The Jenkins test-controller image applies the available Debian security updates on top of the
  upstream base and drops the unused `git-lfs` binary, along with the Go library CVEs it carried.
- `make scan` and the `Container images` workflow scan with Trivy. Service images fail on any
  fixable HIGH or CRITICAL finding; reviewed exceptions are in `.trivyignore` (CVE-2025-66021 in
  `antisamy-markup-formatter`: the plugin's policy does not allow the vulnerable tags, and no
  fixed release exists). Dependabot now watches the base images.

### Fixed (local stack)

- Images build again: the `bench/` workspace members were excluded from the Docker build context.
- Images build with the `tools/diff` workspace member in the build context.
- Service images create their data directory owned by the non-root user, so a new named volume
  is writable.

### Added (CI)

- Rust line-coverage minimum: the `coverage` job fails below 89% (measured 89.9%).
- `buf lint` and `buf breaking` (against the pull request's base branch) for `proto/`, with a
  root `buf.yaml`.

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
- `jr-events` service: webhook gateway. Verifies GitHub, GitLab, Gitea and Bitbucket signatures,
  de-duplicates by delivery id, optionally coalesces pushes, and keeps webhooks in a durable
  bounded queue streamed to the controller over gRPC (`jr.events.v1`: `Subscribe`, `Ack`,
  `GetStatus`). Observe-only mode by default. `make run-events`; ports 7440 (HTTP), 7441 (gRPC),
  7442 (webhooks). Java adapter not started.
- `jr-artifacts`: background collector deletes uploads never committed after
  `upload_gc_ttl_secs` (default 24 h; sweep every `upload_gc_interval_secs`, default 1 h, 0 = off);
  metrics `jr_artifacts_gc_uploads_reclaimed_total`, `jr_artifacts_gc_bytes_reclaimed_total`,
  `jr_artifacts_gc_errors_total`. Committed artifacts are never deleted.

### Changed (Rust)

- `jr-storage`: `LocalFsStore::list` and `ObjectStoreBackend::list` only visit the part of the
  tree that can match the prefix; results and ordering are unchanged.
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

- `java-adapters/jr-common-adapter`: library plugin shared by all adapters (gRPC channel with
  TLS/mTLS and certificate credentials, loopback-only plaintext, deadlines, `grpc.health.v1` and
  `GetInfo` checks, `traceparent` and the `TraceparentSource` extension point, connection settings
  and form checks, migration-stage rollback, admin-monitor base). It bundles grpc-java once;
  `jr-logd-adapter` depends on it (its `.hpi` shrinks from about 20 MB to about 200 KB). No change
  to behaviour or configuration; old JCasC and saved XML load unchanged (tested).
- `java-adapters/jr-artifacts-adapter`: JEP-202 artifact manager on `jr-artifacts`, stages 1–3
  (shadow copy from the controller's stock archive with verification, read-back comparison,
  Rust-primary reads with stock fallback), automatic rollback, admin monitor, JCasC `jrArtifacts`.
  Off by default.
- `java-adapters/jr-events-adapter`: subscribes to `jr-events`. Observe stage compares mirrored
  webhooks with the stock endpoints and never forwards; Deliver stage re-posts queued webhooks
  byte for byte to the configured SCM plugin endpoints and acknowledges after a 2xx answer;
  automatic rollback to Observe holds events in the queue; admin monitor; JCasC `jrEvents`. Off by
  default.
- `java-adapters/jr-fingerprints-adapter`: JEP-226 `FingerprintStorage` on `jr-fingerprints`. Off
  by default. Shadow copy via `SaveableListener` with read-back verification, a daily sync
  (backfill, deletes, stage 2 comparison), stage 3 by selecting `jrFingerprintStorage` (core lazy
  migration, stock-file fallback on read), automatic rollback and admin monitor, JCasC
  `jrFingerprints`.
- Java adapters build as one Maven reactor from `java-adapters/` (aggregator `pom.xml`, wrapper
  moved up); CI job renamed to `java-adapters (mvn verify)`.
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
- Java adapters: the remaining automatic rollback triggers of migration plan §10.3, in all four
  adapters: service error rate above 1 % over 5 minutes (also when the service is down: every
  call failing for a whole window counts as 100 %, so the 30 s health probe alone is enough), p99
  latency above 2 × the latency budget over 15 minutes, and version mismatch between adapter and
  service (`INCOMPATIBLE` health probe or an `UNIMPLEMENTED` answer). Shared in
  `jr-common-adapter` (`ServiceCallMonitor`, fixed-size `SlidingWindowCounter` windows). Every
  stub's calls are recorded; triggers are judged after every probe. Each drops one stage like the
  existing triggers (saved reason, `WARNING`, admin monitor), holds off for a window after a
  rollback, and never moves a stage up. New settings in the UI and JCasC, defaults from §10.3:
  `errorRateThresholdPercent` (1), `errorRateWindowMinutes` (5), `latencyBudgetMillis` (5, an
  estimate from §10.7, not measured), `latencyBudgetMultiplier` (2), `latencyWindowMinutes` (15),
  `minCallsForServiceRates` (100). The selected `jrFingerprintStorage` is still never rolled back.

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
