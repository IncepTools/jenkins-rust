# 14. Feature gap analysis: what Jenkins core lacks and where it fits here

Status: **Proposed** · Decision record: [ADR-0004](adr/0004-native-feature-scope.md)

Jenkins core is small on purpose. A fresh controller can't clone Git, run a Pipeline, log in
with OIDC, or start container agents until plugins are installed. Research into modern CI/CD
systems lists the capabilities users now expect to have built in. This document checks each one
against the project's rules and decides **where it goes**:

| Track | Meaning |
|---|---|
| **Now** | Fits the current architecture (Rust service + thin adapter on a public extension point). Already being built or next in line. |
| **Phase 1.5 / 2** | Fits the architecture and is additive: it adds an opt-in capability and changes nothing when off. Planned with a component design. |
| **Native track (Phase 3)** | Would replace a Jenkins subsystem or the plugin model. Not compatible with [ADR-0001](adr/0001-incremental-strangler-over-rewrite.md) inside Jenkins. Kept as the blueprint for the optional [Phase 3](04-roadmap.md#45-phase-3-standalone-rust-controller-optional) and gated by its go/no-go ADR. |
| **Not here** | Already solved well by existing Jenkins plugins. Rewriting it would break plugins with no performance gain. |

## 14.1 Summary

| Capability | Typical Jenkins today | Decision | Where |
|---|---|---|---|
| Observability (metrics, traces, structured logs) | `prometheus`, `opentelemetry` plugins | **Now**: every Rust service exports Prometheus metrics, OpenTelemetry traces and JSON logs | [Architecture §3.9](03-architecture.md#39-observability) |
| Remote blob storage (S3/GCS/Azure) | `artifact-manager-s3` and others | **Now**: `jr-storage` `object_store` backend shared by all services | [Rust guidelines §12.3](12-rust-guidelines.md#123-build-order-main-things-first) |
| Webhook gateway with signature checks | One endpoint per SCM plugin on the controller | **Phase 1** (already planned) | [jr-events](components/events.md) |
| Artifact storage off the controller | Controller disk, or `artifact-manager-s3` | **Phase 1** (already planned) | [jr-artifacts](components/artifacts.md) |
| Container / microVM execution | `docker-workflow`, `kubernetes` plugins | **Phase 1–2** (already planned, opt-in toggle) | [microVM runner](components/microvm-runner.md) |
| Local Jenkinsfile lint / validate CLI | Replay, or `jenkinsfile-runner` | **Phase 2** (already planned) | [jr-jenkinsfile](components/jenkinsfile.md) |
| Content-addressed dependency cache | `jobcacher`, custom `s3 sync` scripts | **Phase 1.5**: new | [jr-cache](components/cache.md) |
| Tamper-evident audit trail | `audit-trail` plugin (plain log) | **Phase 1.5**: new | [jr-audit](components/audit.md) |
| SLSA provenance and artifact signing | Custom scripts around `cosign` | **Phase 2**: new | [jr-provenance](components/provenance.md) |
| Short-lived workload identity (OIDC) and secret redaction | Static cloud keys in Credentials; `credentials-binding` masking | **Phase 2**: new, security review first | [jr-identity](components/identity.md) |
| Native Git/SCM engine | `git`, `scm-api`, `github-branch-source` … | **Not here.** Webhook load is handled by `jr-events`; the SCM plugins stay | – |
| Pipeline-as-code without Groovy (YAML/TOML DAG) | `workflow-*` + `workflow-cps` (Groovy) | **Native track.** Inside Jenkins, Pipeline stays Groovy | [§14.4](#144-native-track-blueprint-phase-3) |
| Built-in SSO (OIDC/SAML) and policy RBAC | `oic-auth`, `saml`, `matrix-auth`, `role-strategy` | **Native track.** Inside Jenkins, Jenkins decides permissions ([AGENTS.md rule 3](https://github.com/IncepTools/jenkins-rust/blob/main/AGENTS.md#2-non-negotiable-rules)) | [§14.4](#144-native-track-blueprint-phase-3) |
| Git-first declarative config | `configuration-as-code` (JCasC) | **Not here.** JCasC works; every adapter supports it | – |
| Wasm / out-of-process plugin sandbox | In-process Java plugins | **Native track** | [§14.4](#144-native-track-blueprint-phase-3) |
| Transactional state store (PostgreSQL) | XML files in `JENKINS_HOME` | **Native track** (build-record storage JEP in Phase 2 is the bridge) | [jr-history](components/history.md) |

## 14.2 Why some items are "Not here" or "Native track"

The project's promise is **no functional change and no broken plugins**
([vision](01-vision-and-constraints.md)). That rules out, inside Jenkins:

- **A second pipeline language.** Thousands of plugins provide Pipeline steps through
  `workflow-cps`. A YAML engine inside Jenkins would either not run those steps (broken
  plugins) or have to re-host Groovy (a rewrite).
- **A second permission system.** Plugins call `Jenkins.get().checkPermission(...)`. A Rust
  RBAC engine that disagrees with Jenkins would be a security bug, and one that agrees adds
  nothing.
- **Replacing working SCM plugins.** They are not where the controller spends its time; webhook
  bursts are, and `jr-events` handles those without replacing the plugins.

These ideas are good for a **new product**. They are kept in [§14.4](#144-native-track-blueprint-phase-3)
so that, if Phase 3 starts, the design is ready and the Phase 1–2 crates are reused.

## 14.3 New components and their order

Ordered by value to users, by what they reuse, and by risk. The low-risk, additive ones come first.

| Order | Component | Why this position | Depends on | Extension point (verified in `jenkins/` unless marked) |
|---|---|---|---|---|
| 1 | OpenTelemetry export in `jr-common` | Needed to measure every later component; tiny | metrics (step 8) | – (service side only) |
| 2 | [`jr-cache`](components/cache.md) | Largest wall-clock win for ephemeral agents (k8s, microVM); reuses `jr-storage` and the content addressing of `jr-artifacts` | `jr-storage` object store, `jr-artifacts` | New Pipeline step from a plugin (additive); `SimpleBuildWrapper` for freestyle |
| 3 | [`jr-audit`](components/audit.md) | Purely additive, read-only on Jenkins, small; useful for compliance | `jr-storage` | `SecurityListener`, `SaveableListener`, `RunListener`, `ItemListener` |
| 4 | [`jr-provenance`](components/provenance.md) | Needs artifact digests and fingerprints first | `jr-artifacts`, `jr-fingerprints`, `jr-audit` | `RunListener` (core); `ArtifactManager` digests |
| 5 | [`jr-identity`](components/identity.md) | Highest security risk; needs its own threat model in [Security](08-security.md) before code | `jr-audit`, `jr-logd` | Credentials API (`credentials` plugin, unverified); `ConsoleLogFilter` (core) for redaction |

## 14.4 Native track blueprint (Phase 3)

If the Phase 3 go/no-go ADR (milestone M9) says yes, the standalone controller is built from
these modules. Each one names the Phase 1–2 crate it grows from, so no work is thrown away.

| Module | Built on | Notes |
|---|---|---|
| Control-plane API and scheduler (`axum` + `tokio`) | `jr-common` | Stateless; HTTP and gRPC |
| Transactional state store (`sqlx` + PostgreSQL) | `jr-history` index | Pipelines, runs, step states, RBAC, audit |
| Blob, log and cache store | `jr-storage`, `jr-logd`, `jr-artifacts`, `jr-cache` | Already the `object_store` abstraction |
| Worker daemon (OCI via containerd/`bollard`, microVM) | `jr-vmm`, microVM runner | Heartbeats and logs over gRPC |
| Pipeline engine: typed YAML, DAG with `needs`, `matrix`, `if`, retries, timeouts, approvals | `jr-jenkinsfile` parser | No scripting VM on the control plane; Groovy Pipelines run through the JVM plugin host |
| Secrets and OIDC issuer, streaming redaction | `jr-identity` | |
| SCM and webhook gateway | `jr-events` | |
| Telemetry and audit | `jr-common`, `jr-audit` | |
| SSO (OIDC/SAML) and policy RBAC (org → project → environment) | new | Replaces Jenkins security only in the standalone product |
| Extensions: OCI container steps, then Wasm (`wasmtime`, fuel and memory limits, capability grants), then out-of-process gRPC plugins | new | The JVM plugin host stays for existing plugins |
| Single binary: `server`, `worker`, `lint`, `exec` subcommands | all | One parser crate shared by server and CLI |

Phase 3 rules stay the same as today: Jenkins plugins keep working through the JVM plugin host
([roadmap §4.5](04-roadmap.md#45-phase-3-standalone-rust-controller-optional)), and nothing in the
native track is allowed to change Jenkins behaviour in Phases 1–2.

## 14.5 How to propose another capability

Open a [design proposal](https://github.com/IncepTools/jenkins-rust/blob/main/.github/ISSUE_TEMPLATE/design_proposal.yml) that answers:

1. Which Jenkins extension point does it use? Link the class in `jenkins/` or the plugin source.
2. What does Jenkins do when it is **off**? (It must be exactly stock.)
3. Which existing plugin does it overlap with, and why is a Rust service better (with a benchmark plan)?
4. Which track in this document does it belong to?
