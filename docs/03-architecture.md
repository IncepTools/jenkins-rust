# 3. Architecture

Status: **Draft**

## 3.1 Overview

Jenkins Rust adds **pairs** to an existing controller: each pair is a Rust service plus a Java
adapter plugin.

```
┌──────────────────────────── Jenkins controller JVM ────────────────────────────┐
│                                                                                │
│  Jenkins core + all existing plugins (unchanged)                               │
│        │ calls extension point (e.g. ArtifactManager.archive)                  │
│        ▼                                                                       │
│  ┌────────────────────────────┐                                                │
│  │ jr-artifacts-adapter (.hpi)│  ◀── implements the extension point in Java    │
│  │  • permission checks       │      using Jenkins' own ACL                    │
│  │  • fallback to stock impl  │                                                │
│  │  • gRPC client (grpc-java) │                                                │
│  └─────────────┬──────────────┘                                                │
└────────────────┼───────────────────────────────────────────────────────────────┘
                 │ gRPC over mTLS or Unix socket (control plane)
                 ▼
        ┌─────────────────┐        presigned URL / direct stream (data plane)
        │  jr-artifacts   │◀────────────────────────────────────────── agents
        │  (Rust binary)  │
        └────────┬────────┘
                 ▼
          S3 / GCS / Azure / local FS
```

**Principles**

1. **The controller stays the source of truth for permissions.** Rust services never decide who
   can see what. The adapter checks permissions in Java and then hands out short-lived,
   narrowly scoped tokens.
2. **Separate control plane and data plane.** Small metadata calls go through the adapter over
   gRPC. Large bytes (logs, artifacts) go straight between agents and the Rust service where
   possible, so they never pass through the controller heap.
3. **One process per service, optional.** Run each service as its own process, either a sidecar
   container or a systemd unit. A service is never loaded into the JVM (see [ADR-0002](adr/0002-out-of-process-grpc-over-jni.md)).
4. **A fallback for everything.** An adapter that can't reach its service either falls back to
   the stock behaviour or fails that one operation with a clear message. It never blocks a
   controller thread indefinitely.

## 3.2 Rust workspace (planned)

```
crates/
├── jr-common/        # config loading, tracing/logging, metrics, auth tokens, health checks
├── jr-proto/         # generated gRPC code from /proto (tonic + prost)
├── jr-storage/       # storage backend trait + impls: local FS, S3, GCS, Azure (object_store)
├── jr-logd/          # console log service
├── jr-artifacts/     # artifact service
├── jr-fingerprints/  # fingerprint service
├── jr-events/        # webhook gateway
├── jr-history/       # build history index (Phase 2)
├── jr-jenkinsfile/   # Jenkinsfile parser, linter, LSP (Phase 2)
├── jr-cache/         # content-addressed dependency cache (Phase 1.5, native features)
├── jr-audit/         # hash-chained audit trail (Phase 1.5, native features)
├── jr-provenance/    # SLSA provenance and signing (Phase 2, native features)
├── jr-identity/      # OIDC workload identity, redaction (Phase 2, native features)
└── jr-xml/           # read/write XStream-format XML for import/export (quick-xml)
```

### Library choices

| Concern | Crate | Why |
|---|---|---|
| Async runtime | `tokio` | De-facto standard; works with tonic and axum |
| gRPC | `tonic` + `prost` | Mature, async, generates from `.proto` shared with Java |
| HTTP (webhooks, data plane, health) | `axum` + `tower` | Composable middleware, shares tokio |
| Object storage | `object_store` | One API for S3, GCS, Azure, and local disk |
| SQL | `sqlx` (SQLite default, PostgreSQL for HA) | Compile-time checked queries, async |
| XML | `quick-xml` + `serde` | Fast streaming parser for `JENKINS_HOME` import and export |
| Compression | `zstd` | High ratio and fast decode for logs |
| Observability | `tracing`, `tracing-opentelemetry`, `metrics` + Prometheus exporter | Matches Jenkins' OpenTelemetry plugin |
| Config | `figment` or `config` (TOML + env vars) | Twelve-factor friendly |
| Errors | `thiserror` (libraries), `anyhow` (binaries) | Common practice |

Minimum supported Rust version: latest stable minus two releases.

## 3.3 Java adapters (planned)

```
java-adapters/
├── jr-logd-adapter/          # implements LogStorageFactory (workflow-api)
├── jr-artifacts-adapter/     # implements ArtifactManagerFactory (core)
├── jr-fingerprints-adapter/  # implements FingerprintStorage (core)
├── jr-events-adapter/        # receives normalised events, fires SCMEvent
└── jr-common-adapter/        # gRPC channel, health, global configuration, JCasC support
```

Each adapter is a normal Jenkins plugin built with the standard `org.jenkins-ci.plugins:plugin`
parent POM. It can be hosted under `jenkinsci` and released through the normal update center.
Adapters must:

- support the current Jenkins LTS line and newer,
- expose configuration in **Manage Jenkins** and through Configuration as Code (JCasC),
- show service health in **Manage Jenkins → System Information** and as an administrative monitor,
- contain no business logic beyond permission checks, mapping, and fallback.

## 3.4 Contracts (`/proto`)

All Java↔Rust interfaces are defined in Protocol Buffers under `/proto`, versioned by package:

```
proto/
├── jr/common/v1/info.proto        # version; health is the standard grpc.health.v1
├── jr/logd/v1/logd.proto
├── jr/artifacts/v1/artifacts.proto
├── jr/fingerprints/v1/fingerprints.proto
└── jr/events/v1/events.proto
```

Rules:

- **Backwards compatible within a major version.** Fields are added, never renumbered or removed.
  `buf breaking` runs in CI.
- An adapter declares the minimum service version it needs. The service reports its version
  and API packages in `jr.common.v1.InfoService/GetInfo`, and the adapter refuses to enable
  itself on a mismatch. Liveness and readiness use the standard `grpc.health.v1.Health`
  service, which grpc-java and Kubernetes gRPC probes understand without extra code.
- Identifiers use Jenkins' own names: job full name (`folder/sub/job`), build number, and the
  node's display name, so logs on both sides line up.

## 3.5 Authentication between controller and services

| Path | Mechanism |
|---|---|
| Adapter → service (control plane) | mTLS, or a Unix domain socket with file permissions when on the same host |
| Agent → service (data plane) | Short-lived signed token (e.g. 15 minutes) issued by the adapter after a Jenkins permission check, scoped to one build and one operation |
| Webhook sender → `jr-events` | Each SCM provider's signature (e.g. GitHub `X-Hub-Signature-256`) |
| Prometheus → service | `/metrics` on the health HTTP port; no data access, never on the gRPC port |

Details and the threat model are in [Security](08-security.md).

## 3.6 Deployment shapes

**A. Single host (small teams):** Jenkins and the Rust services on one machine; Unix sockets;
SQLite; local disk storage.

**B. Containers (most common):** Jenkins container plus sidecar containers in the same pod or
compose file; object storage for logs and artifacts; PostgreSQL optional.

**C. Kubernetes at scale:** Rust services as their own Deployments, scaled horizontally where
they are stateless (`jr-events`, the `jr-artifacts` data plane); PostgreSQL; object storage;
a Helm chart that sits next to the official Jenkins chart.

Every service ships as:

- a static Linux binary (`x86_64` and `aarch64`, musl),
- a distroless container image,
- a systemd unit example,
- a JCasC snippet for its adapter.

## 3.7 Failure modes

| Failure | Behaviour | Data at risk |
|---|---|---|
| Service unreachable at controller startup | Adapter logs a warning, shows an admin monitor, uses stock behaviour for **new** builds | None |
| Service goes down during a build | Log writes buffer locally in the adapter up to a limit (e.g. 64 MiB), then spill to the stock `builds/<n>/log` file; artifact upload fails that step with a clear error | None, if buffer limits are respected |
| Service slow | gRPC deadlines on every call (default 5 s for metadata); circuit breaker opens after repeated failures | None |
| Storage backend down | Service reports unhealthy; adapter behaves as if the service were unreachable | None |
| Version mismatch | Adapter refuses to enable; stock behaviour | None |
| Corrupt index (history, fingerprints) | Rebuild from the authoritative store; the admin can trigger a rebuild | Index only |

With agent-direct writes (stage 4, planned in [ADR-0007](adr/0007-agent-direct-writes.md)), an
agent that cannot reach a service sends its log bytes or artifact files through the controller
instead, as in stage 3; an upload fails the step only when that path fails too.

In addition, a service that keeps failing calls, is slow at p99, or is incompatible drops its
adapter one migration stage and shows the admin monitor (the automatic rollback triggers,
[§10.3 as built](10-migration-plan.md#automatic-rollback-triggers)).

**Rule:** no adapter call may hold a Jenkins lock (for example the Queue lock) while waiting
on the network.

## 3.8 Data ownership and migration

- **Phase 1 services** use storage formats owned by an extension point (artifacts, Pipeline
  logs, fingerprints). Old builds keep their stock storage. New builds use the service. Both
  are readable.
- Every service has an **import** command (stock → service) and an **export** command
  (service → stock `JENKINS_HOME` layout). Export is a release requirement because it makes
  rollback possible.
- Rust services never write to `JENKINS_HOME` while the controller is running, except through
  an explicit export command run by an admin.
- Rust services never read `$JENKINS_HOME/secrets/`.

## 3.9 Observability

Every service exposes:

- `/healthz` (process alive) and `/readyz` (backend reachable),
- Prometheus metrics at `/metrics` on the same HTTP port as the health endpoints (never on the gRPC port): request rate, latency histograms, bytes in and out,
  backend errors, queue depth,
- structured JSON logs with `trace_id`, job full name, and build number,
- OpenTelemetry traces that join up with the Jenkins OpenTelemetry plugin's traces. Export is
  off by default and uses OTLP/HTTP. Turn it on with `[telemetry] otlp_endpoint` in the service
  config or the standard `OTEL_EXPORTER_OTLP_ENDPOINT` variable. Each gRPC call gets a span whose
  parent is the caller's W3C `traceparent` header (`jr-common`, `telemetry` module).
