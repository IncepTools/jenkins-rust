# 15. Project status

Status: **Living document** · Last updated: 2026-12-20 · Covers the work up to and including
`jr-events` Native mode, the automatic rollback triggers, the stock-versus-migrated equivalence
run, the security reviews of `jr-artifacts`, `jr-fingerprints` and `jr-events`, and `jr-jenkinsfile`
milestones 1 and 2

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
| ✅ Done | 11 |
| 🟡 In progress | 7 (the four Phase 1 components count here until benchmark, PCT and ATH sign-off) |
| 📄 Design doc only | 6 |
| ❌ Not started | 7 |
| **Overall end-to-end migration (estimate)** | **~35%** |
| Phase 1 (estimate) | ~82%: all four services and adapters built, including `jr-events` Native mode and every §10.3 rollback trigger; stock and migrated controllers equal in 12 of 12 scenarios; no benchmark, PCT or ATH sign-off yet |
| Tests passing | **642** (464 Rust, 178 Java), 0 failing, 6 Java tests skipped by design |
| Rust line coverage | **91.1%** (every workspace member including `bench/`, `tools/diff` and `jr-jenkinsfile`); CI fails below 89% |
| Java line coverage | **73.0%** (2,819 of 3,863 lines, five adapter modules, JaCoCo; generated and relocated code in `jr-grpc` not counted) |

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
| 0.5 | Profiling runs | 🟡 | 70% | Size S done on a dedicated 24 vCPU VM: B1–B7, 5 runs each, JFR and async-profiler ([report](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md)). Not run: sizes M and L, B8, the LTS line, JDK 25 |
| 0.6 | Baseline report | 🟡 | 70% | [Stock Jenkins 2.595, size S](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md): numbers and top 5 bottlenecks (artifact and log transfer over remoting, Jelly rendering and console annotation, XStream record loading, Pipeline per-build overhead). M and L to do |

### Shared foundation

| Module | Status | % | Notes |
|---|---|---|---|
| `jr-common` (Rust) | ✅ | 100% | Config, health, metrics, telemetry, shutdown |
| `jr-proto` (Rust) | ✅ | 100% | `info`, `logd`, `artifacts`, `fingerprints` and `events` protos; each new component adds its own |
| `jr-storage` (Rust) | ✅ | 100% | Memory, local disk, and S3/GCS/Azure behind the `object-store` feature |
| `jr-common-adapter` (Java) | ✅ | 100% | Library plugin (gRPC channel, TLS/mTLS, health, tracing, rollback, admin-monitor base) that bundles the relocated gRPC and protobuf from `jr-grpc` ([ADR-0006](adr/0006-relocate-protobuf-and-grpc-in-adapters.md)); all four adapters depend on it; 10 tests |
| CI pipeline | ✅ | 100% | fmt, clippy, tests, cargo deny, cargo audit, scheduled fuzzing, Maven, `buf lint` and `buf breaking` (`.github/workflows/proto.yml`), and a Trivy scan of the container images (`.github/workflows/images.yml`) |
| Docker Compose test stack | ✅ | 100% | All four services, plus a Jenkins test controller with the adapters in their first stage (`make up-jenkins`); a build's log, artifact and fingerprint reach the services |
| `jr-diff` equivalence tool and golden corpus | 🟡 | 75% | `tools/diff`: compares two controllers over HTTP and CLI, with reviewed normalisation. Golden jobs for 9 of the 15 corpus cases, run on a stock and a migrated controller by `make equivalence`; all 12 scenarios equal with no rule hiding a real difference ([tests/equivalence/README.md](https://github.com/IncepTools/jenkins-rust/blob/main/tests/equivalence/README.md)). Builds whose archive holds symlinks, `@tmp` or empty directories are served from stock at stage 3. Not built: the microVM snapshot runner, `log-large`, and cases for components that don't exist yet |

### Phase 1: services on existing extension points

| Order | Component | Replaces | Rust service | Java adapter | Benchmark, PCT and ATH sign-off | % |
|---|---|---|---|---|---|---|
| 1 | [`jr-logd`](components/logd.md) | Pipeline console log storage | ✅ (68 tests) | ✅ stages 1–3, TLS/mTLS, tracing, all rollback triggers (37 tests) | ❌ | **~88%** |
| 2 | [`jr-artifacts`](components/artifacts.md) | Build artifact storage | ✅ (57 tests) | ✅ stages 1–3, byte-exact zips, rollback; uploads from the controller (30 tests + harness) | ❌ | **~80%** |
| 3 | [`jr-fingerprints`](components/fingerprints.md) | Fingerprint files | ✅ (44 tests) | ✅ stages 1–3, sync and backfill, rollback (29 tests + harness) | ❌ | **~80%** |
| 4 | [`jr-events`](components/events.md) | Webhook intake | ✅ (76 tests, Forward mode and Native fields) | ✅ Observe, Deliver and Native stages, rollback (33 tests + harness); no per-SCM-plugin `NativeEventFactory` ships yet | ❌ | **~78%** |

Done for every component: stock-versus-migrated equivalence (12 of 12 scenarios equal), the §10.3
automatic rollback triggers, a security review (open items are listed in each component doc),
and an [operator guide](user-guide/README.md). Still missing for every component: benchmark
against the baseline (the [first comparison](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/2026-12-20-stock-vs-migrated-s.md) shows no gain yet and three slower pages), PCT and ATH.

PCT is the Jenkins Plugin Compatibility Tester; ATH is the Acceptance Test Harness (see the
[Glossary](glossary.md)).

### Phase 2: changes that need a JEP, and standalone tools

| Item | Status | % |
|---|---|---|
| Pluggable build-record storage (JEP and core pull request) | ❌ | 0% |
| [`jr-history`](components/history.md): build history index | 📄 | 5% |
| Freestyle-job log storage (JEP) | ❌ | 0% |
| [`jr-jenkinsfile`](components/jenkinsfile.md): CLI and language server | 🟡 | 45% (milestones 1 and 2: offline `check` CLI, step catalogue exported from a controller, SARIF output; agrees with the controller's Declarative validator on 35/35 corpus files and 401/416 of the plugin's own test files, never stricter; lint, formatter and language server not built) |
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
| `jr-common` | Rust | 825 | 43 + in-file | 14 | per-crate figures with `make coverage` |
| `jr-proto` | Rust | generated + 5 protos | – | – | not counted (generated) |
| `jr-storage` | Rust | 643 | 565 + in-file | 68 | per-crate figures with `make coverage` |
| `jr-logd` | Rust | 2,762 | 1,703 + in-file | 68 | per-crate figures with `make coverage` |
| `jr-artifacts` | Rust | 3,872 | 1,248 + in-file | 57 | per-crate figures with `make coverage` |
| `jr-fingerprints` | Rust | 1,894 | 1,037 + in-file | 44 | per-crate figures with `make coverage` |
| `jr-events` | Rust | 3,832 | 1,712 + in-file | 76 | per-crate figures with `make coverage` |
| `jr-jenkinsfile` | Rust | 2,389 | in-file + 39 corpus files + recorded controller verdicts | 51 | 94–99% per file |
| `jr-diff` (`tools/diff`) | Rust | 2,758 | 653 + in-file | 55 | per-crate figures with `make coverage` |
| `jr-bench-gen` | Rust | 1,621 | 278 + in-file | 19 | per-crate figures with `make coverage` |
| `jr-bench-driver` | Rust | 920 | 257 + in-file | 12 | per-crate figures with `make coverage` |
| `fuzz/` | Rust | 5 targets | – | nightly in CI, 60 s per target | – |
| `jr-common-adapter` | Java | 2,258 | 559 | 30 (1 skipped by design) | 37.3% (most of it runs only in the adapters' tests, which JaCoCo counts per module) |
| `jr-logd-adapter` | Java | 2,123 | 1,792 | 37 (2 skipped by design) | 81.6% |
| `jr-artifacts-adapter` | Java | 2,676 | 1,353 | 30 (1 skipped by design) | 79.9% |
| `jr-fingerprints-adapter` | Java | 1,687 | 801 | 29 (1 skipped by design) | 75.8% |
| `jr-events-adapter` | Java | 2,430 | 1,057 | 33 (1 skipped by design) | 84.1% |
| **Total** | | **~38,000** | **~13,500** | **642** | **91.1% (Rust)**, **73.0% (Java)** |

"In-file" means unit tests inside the source files, counted in the source lines.

### Tests by type

| Type | Count | Status |
|---|---|---|
| Rust unit tests | 114 | ✅ |
| Rust integration tests (gRPC, store, TLS, health, tokens, ranges, parsers, webhooks, queue, upload GC) | 149 | ✅ |
| Rust binary tests (real process: start, serve, SIGTERM, bad config) | 17 | ✅ |
| Storage contract and prefix-listing tests (run against every backend) | 54 | ✅ |
| Java tests (mostly on a real Jenkins with `JenkinsRule`), five modules | 178 | ✅ (6 skipped by design) |
| Fuzz targets | 5 | ✅ (1 bug found and fixed) |
| Upstream Jenkins tests tracked in the manifest | 28 | ✅ (28 of 28 found) |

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
| Rust line coverage minimum | ✅ 91.1% measured; CI `coverage` job fails below 89% |
| `mvn verify` with SpotBugs (five modules, Java 21) | ✅ 178 passing, 0 failing, 0 bugs |
| Upstream test manifest | ✅ 28 of 28 found |
| `mkdocs build --strict` | ✅ 0 warnings |
| Container image scan (Trivy, HIGH and CRITICAL, fixable) | ✅ 0 in all five images |
| `buf lint` and `buf breaking` against `main` | ✅ (one recorded exception in `buf.yaml`: `Subscribe` returns `Event`) |
| Markdown lint and link check | markdownlint ✅ on every changed file; lychee runs in CI |

## 15.5 Next steps

### Open decisions

| Decision | Where |
|---|---|
| Phase 0 preset sizes: M is about 10 TiB and L about 1 PiB as written | [Benchmarking §6.2](06-benchmarking.md), `bench/README.md` |
| A benchmark host or volume with room for the S/M/L presets (S needs about 21 GiB), and network access for PCT and ATH | `bench/README.md` |
| `jr-artifacts` before stage 4: a byte budget for uncommitted uploads; a manifest byte limit; a copy key that survives job renames | [artifacts.md](components/artifacts.md) |
| `jr-events` security review open items: refuse Native mode over a plaintext adapter connection? Bound memory for unauthenticated bodies (byte budget, smaller defaults, or GitLab token before body)? Replay accepted for stage 1 | [events.md](components/events.md) |
| `jr-events` Native mode: who ships the per-SCM-plugin `NativeEventFactory` (each plugin, or a bridge plugin), and whether the new public extension point needs an ADR | [events.md](components/events.md) |
| Rollback latency budget: the 5 ms §10.7 estimate holds (every measured service call has a p99 under 3.3 ms, [baseline](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md)); set a per-call budget from these numbers? | [Migration plan](10-migration-plan.md) |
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
| 2 | Phase 0 tools: data generator, load driver | ✅ Done; plugin set ranked and pinned; S baseline done. Generator console notes fixed (they were random bytes, which made the stock console page look saturated); older homes must be regenerated |
| 3 | Close coverage gaps | ✅ Done; CI minimum 89% of lines |
| 4 | `jr-artifacts` Rust service | ✅ Done |
| 5 | `jr-fingerprints` Rust service | ✅ Done |
| 6 | Full test run | ✅ Done (642 passing, 0 failing, on 2026-12-21) |
| 7 | Commit the work so far | ✅ Done |
| 8 | Extract `jr-common-adapter` (Java) | ✅ Done |
| 9 | Java adapters for artifacts (`ArtifactManagerFactory`) and fingerprints (`FingerprintStorage`) | ✅ Done |
| 10 | `jr-events` Rust service and Java adapter | ✅ Done (Native mode in #21) |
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
| 20 | Security reviews: jr-artifacts and jr-fingerprints | ✅ Done (2 fixed, open items in the component docs) |
| 21 | `jr-events` Native mode | ✅ Done (stage and extension point; no SCM plugin factory ships yet) |
| 22 | Security review: `jr-events` (including Native mode) | ✅ Done (6 fixed, 1 High; open: Native mode over plaintext, memory for unauthenticated bodies, replay) |
| 23 | User docs for all four components: install, configure (UI and JCasC), operate, troubleshoot | ✅ Done ([User guide](user-guide/README.md); JCasC examples loaded in tests) |
| 24 | Phase 0 S/M/L baseline (0.5, 0.6), then Phase 1 benchmarks, PCT and ATH | S baseline done; first stock-versus-migrated run done ([report](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/2026-12-20-stock-vs-migrated-s.md)): same on 6 of 9 pages, **worse** on the 3 served from Rust (artifact download p99 7.2×, console text 3.5×, console 1.7×), webhook intake better, fingerprint cleanup 3.2× slower, event forwarding ~30/s. M/L, PCT and ATH next |
| 25 | `jr-jenkinsfile` milestone 2: step catalogue, SARIF output, comparison with the controller's validator | ✅ Done (15 remaining looser cases documented in [jenkinsfile.md](components/jenkinsfile.md)) |
| 26 | Fix the artifact read path: 1 MiB download p50 11 → 62 ms through jr-artifacts ([comparison](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/2026-12-20-stock-vs-migrated-s.md)) | Next |
| 27 | Parallel or pipelined event forwarding in the jr-events adapter (one serial thread forwards ~30 events/s against 200/s intake) | Next |
| 28 | Batch fingerprint loads during cleanup (one blocking `Load` per record: 39 s vs 12.5 s for 10,800 records) | Next |
| 29 | Adapter-side latency budget: measure p99 under load and set per-call budgets (the 5 ms default rolled jr-artifacts back twice under load); investigate the constant ~45 ms p99 rise (delayed-ACK lead) | Next |
| 30 | Re-run the stock-versus-migrated comparison at a commit with 26–29 and the startup health fix | After 26–29 |

## 15.6 How to refresh this page

| Number | Command |
|---|---|
| Rust tests | `cargo test --workspace --all-features --locked` |
| Rust coverage | `make coverage` (needs `cargo install cargo-llvm-cov` and `rustup component add llvm-tools-preview`) |
| Java tests | `cd java-adapters && ./mvnw -B -ntp verify` (needs Java 21; on a JDK 17 host run `mvn -B -ntp clean verify` in `maven:3.9-eclipse-temurin-21` with the repo mounted) |
| Java coverage | `cd java-adapters && ./mvnw -B -ntp clean org.jacoco:jacoco-maven-plugin:0.8.12:prepare-agent verify org.jacoco:jacoco-maven-plugin:0.8.12:report`; reports in `*/target/site/jacoco/` |
| Upstream manifest | `python3 tests/upstream/run_upstream_tests.py --check` |

Update the date at the top whenever the numbers change.
