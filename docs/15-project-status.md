# 15. Project status

Status: **Living document** · Last updated: 2026-12-20 · Covers the work up to and including
the `jr-events` service, the `jr-common-adapter` library, and the Java adapters for
`jr-artifacts`, `jr-fingerprints` and `jr-events`

This page shows how far the end-to-end migration has got: every module it needs, what is built,
what is tested and what comes next. The plan itself is in the [Roadmap](04-roadmap.md); this page
only tracks progress against it.

**How to read the numbers:**

- **% done** is an estimate. It is judged against each item's definition of done in the
  [Roadmap](04-roadmap.md) (§4.3 for Phase 1 components), not computed.
- **Coverage** is measured, with the command in [§15.6](#156-how-to-refresh-this-page).
- **Tests** are counts of tests that ran and passed on the date above.

Legend: ✅ done · 🟡 in progress · 📄 design doc only · ❌ not started · ⏸️ gated (starts only
after a go/no-go decision)

## 15.1 Summary

| | Value |
|---|---|
| Modules and deliverables needed end to end (Phases 0–2 and both parallel tracks), one per row in §15.2 | **31** |
| ✅ Done | 10 |
| 🟡 In progress | 6 (the four Phase 1 components count here until benchmark, PCT and ATH sign-off) |
| 📄 Design doc only | 7 |
| ❌ Not started | 8 |
| **Overall end-to-end migration (estimate)** | **~30%** |
| Phase 1 (estimate) | ~75%: all four services and adapters built; no benchmark, PCT or ATH sign-off yet |
| Tests passing | **502** (387 Rust, 115 Java), 0 failing, 6 Java tests skipped by design |
| Rust line coverage | **89.9%** (9,518 of 10,592 lines, every workspace member including `bench/` and `tools/diff`); CI fails below 89% |
| Java line coverage | **72.1%** (2,389 of 3,314 lines, five adapter modules, JaCoCo; generated and relocated code in `jr-grpc` not counted) |

Phase 3 (a standalone Rust controller) is not counted. It is optional and starts only after the
M9 go/no-go ADR ([Roadmap §4.5](04-roadmap.md#45-phase-3-standalone-rust-controller-optional)).

## 15.2 Every module, by phase

### Phase 0: Measure

| # | Deliverable | Status | % | Notes |
|---|---|---|---|---|
| 0.1 | Repo skeleton | ✅ | 100% | Licence, CI, docs, dev tooling, `bench/` with report template |
| 0.2 | Data generator (`jr-bench-gen`) | ✅ | 100% | Deterministic; stock formats checked against `jenkins/`; no multibranch jobs |
| 0.3 | Plugin set (`bench/plugins.txt`) | ✅ | 100% | Top 100 by install count (snapshot 2026-03-01), versions pinned |
| 0.4 | Load driver (`jr-bench-driver`) | ✅ | 100% | Builds, pages, signed webhooks; p50/p95/p99 JSON report |
| 0.5 | Profiling runs | 🟡 | 10% | Tiny-home JFR smoke run done ([report](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/2026-12-20-stock-tiny-smoke.md)); S/M/L runs need about 21 GiB+ free on a dedicated host or volume |
| 0.6 | Baseline report | ❌ | 0% | Method written in [Benchmarking](06-benchmarking.md) |

### Shared foundation

| Module | Status | % | Notes |
|---|---|---|---|
| `jr-common` (Rust) | ✅ | 100% | Config, health, metrics, telemetry, shutdown |
| `jr-proto` (Rust) | ✅ | 100% | `info`, `logd`, `artifacts`, `fingerprints` and `events` protos; each new component adds its own |
| `jr-storage` (Rust) | ✅ | 100% | Memory, local disk, and S3/GCS/Azure behind the `object-store` feature |
| `jr-common-adapter` (Java) | ✅ | 100% | Library plugin (gRPC channel, TLS/mTLS, health, tracing, rollback, admin-monitor base) that bundles the relocated gRPC and protobuf from `jr-grpc` ([ADR-0006](adr/0006-relocate-protobuf-and-grpc-in-adapters.md)); all four adapters depend on it; 10 tests |
| CI pipeline | ✅ | 100% | fmt, clippy, tests, cargo deny, cargo audit, scheduled fuzzing, Maven, `buf lint` and `buf breaking` (`.github/workflows/proto.yml`), and a Trivy scan of the container images (`.github/workflows/images.yml`) |
| Docker Compose test stack | ✅ | 100% | All four services, plus a Jenkins test controller with the adapters in their first stage (`make up-jenkins`); a build's log, artifact and fingerprint reach the services |
| `jr-diff` equivalence tool and golden corpus | 🟡 | 75% | `tools/diff`: compares two controllers over HTTP and CLI, with reviewed normalisation. Golden jobs for 9 of 14 corpus cases, run on a stock and a migrated controller by `make equivalence`; all 12 scenarios equal with no rule hiding a real difference ([tests/equivalence/README.md](https://github.com/IncepTools/jenkins-rust/blob/main/tests/equivalence/README.md)). Builds whose archive holds symlinks, `@tmp` or empty directories are served from stock at stage 3. Not built: the microVM snapshot runner, `log-large`, and cases for components that don't exist yet |

### Phase 1: services on existing extension points

| Order | Component | Replaces | Rust service | Java adapter | Benchmark, PCT and ATH sign-off | % |
|---|---|---|---|---|---|---|
| 1 | [`jr-logd`](components/logd.md) | Pipeline console log storage | ✅ 95% | ✅ 90% (TLS/mTLS, tracing) | ❌ | **~85%** |
| 2 | [`jr-artifacts`](components/artifacts.md) | Build artifact storage | ✅ (53 tests) | ✅ stages 1–3, rollback; uploads from the controller (15 tests + harness) | ❌ | **~70%** |
| 3 | [`jr-fingerprints`](components/fingerprints.md) | Fingerprint files | ✅ (42 tests) | ✅ stages 1–3, sync and backfill, rollback (21 tests + harness) | ❌ | **~70%** |
| 4 | [`jr-events`](components/events.md) | Webhook intake | ✅ (61 tests, Forward mode) | ✅ Observe and Deliver stages, rollback (21 tests + harness); Native mode not built | ❌ | **~70%** |

PCT is the Jenkins Plugin Compatibility Tester; ATH is the Acceptance Test Harness (see the
[Glossary](glossary.md)).

### Phase 2: changes that need a JEP, and standalone tools

| Item | Status | % |
|---|---|---|
| Pluggable build-record storage (JEP and core pull request) | ❌ | 0% |
| [`jr-history`](components/history.md): build history index | 📄 | 5% |
| Freestyle-job log storage (JEP) | ❌ | 0% |
| [`jr-jenkinsfile`](components/jenkinsfile.md): CLI and language server | 🟡 | 30% (milestone 1: offline `check` CLI for syntax and Declarative structure; step catalogue, lint, formatter and language server not built) |
| Rust launcher for `jenkins.war` | ❌ | 0% (no design doc yet) |

### MicroVM track

| Milestone | Module | Status | % |
|---|---|---|---|
| V0 | `tools/vmtest`: Firecracker test runner | ❌ | 0% |
| V1 | [`jr-microvm-cloud`](components/microvm-runner.md): runner toggle (Kata backend) | 📄 | 5% |
| V2 | Snapshot-restored test controllers in nightly CI | ❌ | 0% |
| V3 | Native `jr-vmm` | ❌ | 0% |

### Native features track

| Milestone | Module | Status | % |
|---|---|---|---|
| N1 | OpenTelemetry traces | ✅ | 90% (service and adapter done; health probes and finished-build reads carry no trace context) |
| N2 | [`jr-cache`](components/cache.md) | 📄 | 5% |
| N3 | [`jr-audit`](components/audit.md) | 📄 | 5% |
| N4 | [`jr-provenance`](components/provenance.md) | 📄 | 5% |
| N5 | [`jr-identity`](components/identity.md) | 📄 | 5% (needs a reviewed threat model first) |

## 15.3 Built code: size, tests and coverage

| Module | Language | Source lines | Test lines | Tests passing | Line coverage |
|---|---|---|---|---|---|
| `jr-common` | Rust | 825 | 43 + in-file | 14 | 87.6% |
| `jr-proto` | Rust | generated + 5 protos | – | – | not counted (generated) |
| `jr-storage` | Rust | 639 | 564 + in-file | 68 | 92.9% |
| `jr-logd` | Rust | 2,657 | 1,703 + in-file | 65 | 92.5% |
| `jr-artifacts` | Rust | 3,763 | 1,215 + in-file | 53 | 87.2% |
| `jr-fingerprints` | Rust | 1,818 | 1,037 + in-file | 42 | 90.0% |
| `jr-events` | Rust | 3,507 | 1,634 + in-file | 61 | 94.6% |
| `jr-bench-gen` | Rust | 1,621 | 278 + in-file | 19 | 91.9% |
| `jr-bench-driver` | Rust | 920 | 257 + in-file | 12 | 73.5% |
| `fuzz/` | Rust | 4 targets | – | about 1.6 million runs, 0 crashes | – |
| `jr-common-adapter` | Java | 1,444 | 143 | 9 (1 skipped by design) | 24.0% (most of it runs only in the adapters' tests, which JaCoCo counts per module) |
| `jr-logd-adapter` | Java | 2,016 | 1,496 | 32 (2 skipped by design) | 81.1% |
| `jr-artifacts-adapter` | Java | 2,319 | 1,086 | 21 (1 skipped by design) | 78.8% |
| `jr-fingerprints-adapter` | Java | 1,664 | 750 | 27 (1 skipped by design) | 75.3% |
| `jr-events-adapter` | Java | 2,033 | 859 | 26 (1 skipped by design) | 82.1% |
| **Total** | | **~25,200** | **~11,100** | **502** | **90.0% (Rust)**, **72.1% (Java)** |

"In-file" means unit tests inside the source files, counted in the source lines.

### Tests by type

| Type | Count | Status |
|---|---|---|
| Rust unit tests | 114 | ✅ |
| Rust integration tests (gRPC, store, TLS, health, tokens, ranges, parsers, webhooks, queue, upload GC) | 149 | ✅ |
| Rust binary tests (real process: start, serve, SIGTERM, bad config) | 17 | ✅ |
| Storage contract and prefix-listing tests (run against every backend) | 54 | ✅ |
| Java tests (mostly on a real Jenkins with `JenkinsRule`), five modules | 115 | ✅ (6 skipped by design) |
| Fuzz targets | 4 | ✅ (1 bug found and fixed) |
| Upstream Jenkins tests tracked in the manifest | 26 | ✅ (26 of 26 found) |

### Coverage gaps

| File | Before | Now | What is still missing |
|---|---|---|---|
| `jr-common/src/shutdown.rs` | 0% | 68% | The Ctrl-C branch and listener-error paths |
| `jr-logd/src/main.rs` | 32% | 86% | A few start-up error branches |
| `jr-common/src/telemetry.rs` | 73% | 83% | OTLP exporter error paths |
| `jr-storage/src/local.rs` | 74% | 88% | Errors while listing a directory |
| `jr-artifacts/src/tls.rs` | – | 72% | TLS error branches |
| `jr-events/src/tls.rs`, `jr-fingerprints/src/tls.rs` | – | 81% | TLS error branches |
| `bench/driver/src/main.rs`, `bench/gen/src/main.rs` | – | 0% | CLI wiring; no binary test yet |
| `bench/driver/src/secret.rs` | – | 58% | Env-var error paths |

Well covered (93–100%): `token.rs`, `tls.rs`, `manifest.rs`, `build_ref.rs`, `config.rs`,
`memory.rs` and the store logic.

## 15.4 Quality gates

| Check | Result |
|---|---|
| `cargo fmt --check` | ✅ |
| `cargo clippy -D warnings` (with and without `--all-features`) | ✅ |
| `cargo deny check` | ✅ |
| `cargo audit` | ✅ (`chrono` and `humantime` are no longer in the dependency tree) |
| Rust line coverage minimum | ✅ 89.9% measured; CI `coverage` job fails below 89% |
| `./mvnw verify` with SpotBugs (five modules) | ✅ 113 passing, 0 failing, 0 bugs |
| Upstream test manifest | ✅ 26 of 26 found |
| `buf lint` and `buf breaking` against `main` | ✅ (one recorded exception in `buf.yaml`: `Subscribe` returns `Event`) |
| Markdown lint and link check | Links and anchors ✅ (offline check); markdownlint not run this round |

## 15.5 Next steps

### Open decisions

| Decision | Where |
|---|---|
| Phase 0 preset sizes: M is about 10 TiB and L about 1 PiB as written | [Benchmarking §6.2](06-benchmarking.md), `bench/README.md` |
| Network access for the plugin ranking, profiling and baseline run | `bench/README.md` |
| OpenTelemetry plugin exception: the adapter stays active while the plugin's log export is off | [logd.md](components/logd.md) |
| Write tokens: keep HMAC v1 now, move to Ed25519 before agents write directly? `jr-artifacts` now accepts tokens too, which ADR-0005 names as a trigger | [ADR-0005](adr/0005-logd-write-tokens.md) |
| `jr-artifacts`: bytes go through the service and the adapter proxies downloads; presigned direct-to-storage URLs not built (decide before stage 4). Archives over 10,000 files commit in several atomic steps | [artifacts.md](components/artifacts.md) |
| `jr-artifacts`: path rules reject `\` and control characters, stricter than stock Jenkins on Unix | [artifacts.md](components/artifacts.md) |
| `jr-fingerprints`: refuse to start with TLS but no client CA (today: warning)? Reject reversed ranges on save? | [fingerprints.md](components/fingerprints.md) |
| `jr-artifacts`: upload collector and commit lock are per process; with several replicas run the collector on one only, or keep the TTL well above the longest upload | [artifacts.md](components/artifacts.md#cleanup-of-uncommitted-uploads) |
| `jr-events`: queue is a `BlobStore` on local disk (one replica per data directory), not the SQLite/PostgreSQL in the design; de-duplication ids are in memory only | [events.md](components/events.md) |
| `jr-events`: provider header and payload field names come from public docs; no recorded deliveries as fixtures yet. GitLab token is not stored, so Forward mode must re-add it | [events.md](components/events.md) |
| `jr-fingerprints` adapter: no way back from stage 3 without an export command; stage 3 save fails the caller while the service is down (core deletes any fallback file); stage 2 compares in the daily sync, not on every read | [fingerprints.md](components/fingerprints.md#adapter) |
| `jr-events` adapter: forward endpoint paths default to empty (plugin paths unverified); rejected forwards (3xx/4xx) are never acknowledged; observe mismatch threshold defaults to 0 %; two controllers on one queue keep taking the stream from each other | [events.md](components/events.md#adapter) |
| Stage 2 log writes stay asynchronous (the migration plan says synchronous) | [logd.md](components/logd.md), [Migration plan](10-migration-plan.md) |

### Work in order

| # | Task | State |
|---|---|---|
| 1 | `jr-logd` adapter: TLS/mTLS and `traceparent` | ✅ Done |
| 2 | Phase 0 tools: data generator, load driver | ✅ Done; plugin ranking, profiling and baseline need approval for network access |
| 3 | Close coverage gaps | ✅ Done; CI minimum 89% of lines |
| 4 | `jr-artifacts` Rust service | ✅ Done |
| 5 | `jr-fingerprints` Rust service | ✅ Done |
| 6 | Full test run | ✅ Done (265 passing, 0 failing) |
| 7 | Commit the work so far | Waiting for your approval |
| 8 | Extract `jr-common-adapter` (Java) | ✅ Done |
| 9 | Java adapters for artifacts (`ArtifactManagerFactory`) and fingerprints (`FingerprintStorage`) | ✅ Done |
| 10 | `jr-events` Rust service and Java adapter | ✅ Done (Native mode not built) |
| 11 | Garbage collection of uncommitted artifact uploads; faster prefix listing in `jr-storage` | ✅ Done |
| 12 | CI green again; `buf lint` and `buf breaking` in CI | ✅ Done |
| 13 | Compose stack: all four services and a Jenkins test controller | ✅ Done |
| 14 | Fix the protobuf conflict with the OpenTelemetry plugin | ✅ Done ([ADR-0006](adr/0006-relocate-protobuf-and-grpc-in-adapters.md): relocated gRPC and protobuf in `jr-grpc`) |
| 15 | `jr-diff` equivalence checker | ✅ Done (`tools/diff`; the microVM runner still to build) |
| 16 | Golden jobs and the stock-vs-migrated equivalence stack | ✅ Done (`make equivalence`; 12 of 12 scenarios equal) |
| 17 | Fix the equivalence findings: artifact zip downloads, symlinks in the artifact list and `follow/`, jr-logd keeping a deleted job's logs | ✅ Done |
| 18a | Health names registered as NOT_SERVING before the port opens (all four services) | ✅ Done |
| 18 | Automatic rollback on error rate, latency and version mismatch ([§10.3](10-migration-plan.md)) | ✅ Done (all four adapters; latency budget is the §10.7 5 ms estimate until Phase 0 measures one) |
| 19 | `jr-jenkinsfile` milestone 1 | ✅ Done (434 Rust tests pass; coverage 90.95%) |
| 20 | Security reviews: jr-artifacts and jr-fingerprints | ✅ Done (2 fixed, open items in the component docs); jr-events after Native mode |
| 21 | `jr-events` Native mode | In progress |

## 15.6 How to refresh this page

| Number | Command |
|---|---|
| Rust tests | `cargo test --workspace --all-features --locked` |
| Rust coverage | `make coverage` (needs `cargo install cargo-llvm-cov` and `rustup component add llvm-tools-preview`) |
| Java tests | `cd java-adapters && ./mvnw -B -ntp verify` |
| Java coverage | `cd java-adapters && ./mvnw -B -ntp clean org.jacoco:jacoco-maven-plugin:0.8.12:prepare-agent verify org.jacoco:jacoco-maven-plugin:0.8.12:report`; reports in `*/target/site/jacoco/` |
| Upstream manifest | `python3 tests/upstream/run_upstream_tests.py --check` |

Update the date at the top whenever the numbers change.
