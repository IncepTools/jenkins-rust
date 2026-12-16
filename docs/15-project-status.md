# 15. Project status

Status: **Living document** · Last updated: 2026-12-16 · Covers the work up to and including
the `jr-artifacts` and `jr-fingerprints` services, the `jr-logd` adapter TLS and tracing, and the
Phase 0 `bench/` tools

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
| Modules and deliverables needed end to end (Phases 0–2 and both parallel tracks) | **37** |
| ✅ Done | 7 |
| 🟡 In progress | 6 (`jr-artifacts` and `jr-fingerprints` count here until their adapters exist) |
| 📄 Design doc only | 9 |
| ❌ Not started | 15 |
| **Overall end-to-end migration (estimate)** | **~25%** |
| Phase 1, `jr-logd` only (estimate) | ~85% |
| Tests passing | **265** (233 Rust, 32 Java), 0 failing |
| Rust line coverage | **88.8%** (5,859 of 6,595 lines, all Rust crates including `bench/`) |
| Java line coverage | Not measured yet |

Phase 3 (a standalone Rust controller) is not counted. It is optional and starts only after the
M9 go/no-go ADR ([Roadmap §4.5](04-roadmap.md#45-phase-3-standalone-rust-controller-optional)).

## 15.2 Every module, by phase

### Phase 0: Measure

| # | Deliverable | Status | % | Notes |
|---|---|---|---|---|
| 0.1 | Repo skeleton | ✅ | 100% | Licence, CI, docs, dev tooling, `bench/` with report template |
| 0.2 | Data generator (`jr-bench-gen`) | ✅ | 100% | Deterministic; stock formats checked against `jenkins/`; no multibranch jobs |
| 0.3 | Plugin set (`bench/plugins.txt`) | 🟡 | 30% | Placeholder list; ranking and version pins need network access (approval) |
| 0.4 | Load driver (`jr-bench-driver`) | ✅ | 100% | Builds, pages, signed webhooks; p50/p95/p99 JSON report |
| 0.5 | Profiling runs | ❌ | 0% | Needs a real Jenkins with plugins downloaded |
| 0.6 | Baseline report | ❌ | 0% | Method written in [Benchmarking](06-benchmarking.md) |

### Shared foundation

| Module | Status | % | Notes |
|---|---|---|---|
| `jr-common` (Rust) | ✅ | 100% | Config, health, metrics, telemetry, shutdown |
| `jr-proto` (Rust) | ✅ | 100% | `logd.proto` and `info.proto`; each new component adds its own |
| `jr-storage` (Rust) | ✅ | 100% | Memory, local disk, and S3/GCS/Azure behind the `object-store` feature |
| `jr-common-adapter` (Java) | ❌ | 0% | Connection, TLS, health and admin-monitor code lives inside `jr-logd-adapter`; extract it before the second adapter |
| CI pipeline | 🟡 | 85% | fmt, clippy, tests, cargo deny, cargo audit, scheduled fuzzing and Maven are in place; `buf lint` and `buf breaking` are missing |
| Docker Compose test stack | 🟡 | 40% | Runs `jr-logd`; no Jenkins controller wired in yet |
| `jr-diff` equivalence tool and golden corpus | 🟡 | 20% | 14 golden cases in `tests/golden/corpus.toml`; the `jr-diff` tool is a README only |

### Phase 1: services on existing extension points

| Order | Component | Replaces | Rust service | Java adapter | Benchmark, PCT and ATH sign-off | % |
|---|---|---|---|---|---|---|
| 1 | [`jr-logd`](components/logd.md) | Pipeline console log storage | ✅ 95% | ✅ 90% (TLS/mTLS, tracing) | ❌ | **~85%** |
| 2 | [`jr-artifacts`](components/artifacts.md) | Build artifact storage | ✅ (39 tests) | ❌ | ❌ | **~40%** |
| 3 | [`jr-fingerprints`](components/fingerprints.md) | Fingerprint files | ✅ (42 tests) | ❌ | ❌ | **~40%** |
| 4 | [`jr-events`](components/events.md) | Webhook intake | 📄 | 📄 | ❌ | 5% |

PCT is the Jenkins Plugin Compatibility Tester; ATH is the Acceptance Test Harness (see the
[Glossary](glossary.md)).

### Phase 2: changes that need a JEP, and standalone tools

| Item | Status | % |
|---|---|---|
| Pluggable build-record storage (JEP and core pull request) | ❌ | 0% |
| [`jr-history`](components/history.md): build history index | 📄 | 5% |
| Freestyle-job log storage (JEP) | ❌ | 0% |
| [`jr-jenkinsfile`](components/jenkinsfile.md): CLI and language server | 📄 | 5% |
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
| `jr-proto` | Rust | 107 + 4 protos | – | – | not counted (generated) |
| `jr-storage` | Rust | 602 | 271 + in-file | 42 | 92.1% |
| `jr-logd` | Rust | 2,657 | 1,703 + in-file | 65 | 92.5% |
| `jr-artifacts` | Rust | 3,103 | 874 + in-file | 39 | 87.4% |
| `jr-fingerprints` | Rust | 1,818 | 1,037 + in-file | 42 | 90.0% |
| `jr-bench-gen` | Rust | 1,621 | 278 + in-file | 19 | 91.9% |
| `jr-bench-driver` | Rust | 920 | 257 + in-file | 12 | 73.5% |
| `fuzz/` | Rust | 4 targets | – | about 1.6 million runs, 0 crashes | – |
| `jr-logd-adapter` | Java | 2,942 | 1,395 | 32 (2 skipped by design) | not measured yet |
| **Total** | | **~14,600** | **~5,850** | **265** | **88.8% (Rust)** |

"In-file" means unit tests inside the source files, counted in the source lines.

### Tests by type

| Type | Count | Status |
|---|---|---|
| Rust unit tests | 87 | ✅ |
| Rust integration tests (gRPC, store, TLS, health, tokens, ranges, parsers) | 106 | ✅ |
| Rust binary tests (real process: start, serve, SIGTERM, bad config) | 12 | ✅ |
| Storage contract tests (run against every backend) | 28 | ✅ |
| Java tests on a real Jenkins (`JenkinsRule`), including TLS and tracing | 32 | ✅ (2 skipped by design) |
| Fuzz targets | 4 | ✅ (1 bug found and fixed) |
| Upstream Jenkins tests tracked in the manifest | 22 | ✅ (22 of 22 found) |

### Coverage gaps

| File | Before | Now | What is still missing |
|---|---|---|---|
| `jr-common/src/shutdown.rs` | 0% | 68% | The Ctrl-C branch and listener-error paths |
| `jr-logd/src/main.rs` | 32% | 86% | A few start-up error branches |
| `jr-common/src/telemetry.rs` | 73% | 83% | OTLP exporter error paths |
| `jr-storage/src/local.rs` | 74% | 88% | Errors while listing a directory |
| `jr-artifacts/src/tls.rs` | – | 72% | TLS error branches |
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
| `cargo audit` | ⚠️ Passes with 2 warnings: `chrono` and `humantime` are unmaintained (via `object_store`, only with the `object-store` feature) |
| `./mvnw verify` with SpotBugs | ✅ 32 tests, 0 bugs |
| Upstream test manifest | ✅ 22 of 22 found |
| Markdown lint and link check | ✅ |

## 15.5 Next steps

### Open decisions

| Decision | Where |
|---|---|
| Phase 0 preset sizes: M is about 10 TiB and L about 1 PiB as written | [Benchmarking §6.2](06-benchmarking.md), `bench/README.md` |
| Network access for the plugin ranking, profiling and baseline run | `bench/README.md` |
| OpenTelemetry plugin exception: the adapter stays active while the plugin's log export is off | [logd.md](components/logd.md) |
| Write tokens: keep HMAC v1 now, move to Ed25519 before agents write directly? `jr-artifacts` now accepts tokens too, which ADR-0005 names as a trigger | [ADR-0005](adr/0005-logd-write-tokens.md) |
| `jr-artifacts`: bytes go through the service; presigned direct-to-storage URLs not built | [artifacts.md](components/artifacts.md) |
| `jr-artifacts`: path rules reject `\` and control characters, stricter than stock Jenkins on Unix | [artifacts.md](components/artifacts.md) |
| `jr-fingerprints`: refuse to start with TLS but no client CA (today: warning)? Reject reversed ranges on save? | [fingerprints.md](components/fingerprints.md) |
| Replace or accept the unmaintained `chrono` and `humantime` | `cargo audit` output |
| Stage 2 log writes stay asynchronous (the migration plan says synchronous) | [logd.md](components/logd.md), [Migration plan](10-migration-plan.md) |

### Work in order

| # | Task | State |
|---|---|---|
| 1 | `jr-logd` adapter: TLS/mTLS and `traceparent` | ✅ Done |
| 2 | Phase 0 tools: data generator, load driver | ✅ Done; plugin ranking, profiling and baseline need approval for network access |
| 3 | Close coverage gaps | ✅ Done for the services; CI minimum not yet enforced |
| 4 | `jr-artifacts` Rust service | ✅ Done |
| 5 | `jr-fingerprints` Rust service | ✅ Done |
| 6 | Full test run | ✅ Done (265 passing, 0 failing) |
| 7 | Commit the work so far | Waiting for your approval |
| 8 | Extract `jr-common-adapter` (Java) | Next |
| 9 | Java adapters for artifacts (`ArtifactManagerFactory`) and fingerprints (`FingerprintStorage`) | After 8 |
| 10 | `jr-events` Rust service | Next, in parallel with 8 |
| 11 | Garbage collection of uncommitted artifact uploads; faster prefix listing in `jr-storage` | Next |

## 15.6 How to refresh this page

| Number | Command |
|---|---|
| Rust tests | `cargo test --workspace --all-features --locked` |
| Rust coverage | `make coverage` (needs `cargo install cargo-llvm-cov` and `rustup component add llvm-tools-preview`) |
| Java tests | `cd java-adapters/jr-logd-adapter && ./mvnw -B -ntp verify` |
| Upstream manifest | `python3 tests/upstream/run_upstream_tests.py --check` |

Update the date at the top whenever the numbers change.
