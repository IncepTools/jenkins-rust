# 12. Rust guidelines

Status: **Accepted** · Applies to everything under `crates/`

This page is the engineering baseline for the Rust code: how the workspace is structured, the
rules every change follows, what gets built first, and how testing scales from a quick check
while coding up to the nightly suite.

## 12.1 The top rules: always follow these

| # | Rule | Why | Enforced by |
|---|---|---|---|
| R1 | **Byte-exact or it's a bug.** Anything that stores or returns Jenkins data must return exactly what Jenkins would. | "No functional change" ([§10.1](10-migration-plan.md#101-what-no-functional-change-means)) | Property tests against a model; golden corpus |
| R2 | **Never panic on runtime data.** No `unwrap`, `expect`, `panic!`, `todo!`, or unchecked indexing outside tests. Return errors. | One bad input must not kill a service for every build | `clippy` lints in root `Cargo.toml` (deny) |
| R3 | **No `unsafe`.** | Memory safety is the reason to use Rust | `unsafe_code = "forbid"` |
| R4 | **Everything bounded.** Buffers, queues, request sizes, and concurrency all have limits. | Memory must not grow with load or history | Code review; tests with oversized input |
| R5 | **Every network or storage call can fail and has a timeout.** Callers handle the error. | Services degrade, they don't hang ([§3.7](03-architecture.md#37-failure-modes)) | Code review; failure-injection tests |
| R6 | **Never block the async runtime.** CPU-heavy work (compression, hashing, parsing) goes to `spawn_blocking`. | One slow request must not stall all others | Code review |
| R7 | **Validate at the boundary.** All external input (keys, paths, names, sizes) is parsed into a validated type (like `Key`) before use. | Security: path traversal, injection | Types; unit tests for every rejection |
| R8 | **Write order makes crashes safe.** Write data first, then the index or manifest that points to it; replace files atomically. | A crash can lose the last write, never corrupt older data | Tests that simulate a crash between steps |
| R9 | **On-disk and wire formats are versioned and pinned by tests.** Changing one needs a format bump and continued reading of the old format. | Upgrades and rollbacks must work | Snapshot test of the serialised form (see `Manifest`) |
| R10 | **Errors say what failed and where.** Typed errors (`thiserror`) in libraries, context (`anyhow`) in binaries; include the key or path. | Operators debug from logs | Review |
| R11 | **No secrets in logs, errors, or metrics labels.** | Logs are widely shared | Review; security checklist |
| R12 | **Dependencies are deliberate.** Declared once in `[workspace.dependencies]`, checked by `cargo deny`, explained in the PR. | Supply chain, build time | `cargo deny`, review |
| R13 | **Public items are documented**, including what errors mean. | The crates are read by Java adapter authors too | `missing_docs` lint |
| R14 | **A bug fix comes with a test that fails without the fix.** | The same bug must never return | Review ([§12.6](#126-test-cases-that-build-up-over-time)) |
| R15 | **Measure before optimising.** A performance change needs a benchmark result; otherwise prefer the simplest code. | Avoid complexity that doesn't pay off | Review; [benchmarking](06-benchmarking.md) |

## 12.2 Workspace structure

```
Cargo.toml                 # workspace: members, shared versions, shared lints, release profile
rust-toolchain.toml        # stable toolchain + rustfmt + clippy
rustfmt.toml  clippy.toml  deny.toml
Makefile                   # tiered checks (§12.5)
config/                    # example service configs (*.example.toml)
crates/
├── jr-common/             # foundation: config, telemetry, health, shutdown
├── jr-storage/            # foundation: BlobStore trait, Key, backends
│   └── tests/contract.rs  # every backend passes the same tests
├── jr-proto/              # foundation: gRPC code generated from /proto (protox, no protoc)
└── jr-logd/               # service: library (core logic) + binary (process wiring)
    ├── src/lib.rs         # all logic lives in the library, so it is testable
    ├── src/main.rs        # thin: config → telemetry → storage → server → shutdown
    └── tests/             # behaviour tests + property tests against a model
```

**Conventions**

- **Library first, binary thin.** Every service is a library crate with a small `main.rs`.
  Logic in `main.rs` can't be tested, so keep it out.
- **Private modules, explicit re-exports.** `lib.rs` declares `mod x;` and `pub use x::Thing;`,
  so the public API is visible in one place.
- **Shared lints.** Every crate has `[lints] workspace = true`. Don't relax lints per crate
  without a comment explaining why.
- **Names:** crates `jr-<name>`, binaries the same as their crate, config keys `snake_case`,
  environment variables `JR_<SERVICE>_<KEY>`.
- **Config:** TOML file plus defaults; unknown keys are errors (`deny_unknown_fields`). Every
  service ships `config/<service>.example.toml` listing all keys with defaults.

## 12.3 Build order: main things first

Build the foundation, then one service end to end, before going wide. Don't create a crate
until work on it starts.

| Step | What | Status |
|---|---|---|
| 1 | `jr-common`: config, telemetry, health, shutdown | **Done** |
| 2 | `jr-storage`: `Key`, `BlobStore`, memory + local FS backends, contract tests | **Done** |
| 3 | `jr-logd` core: segments, manifest, byte-exact reads, resume, delete, model tests | **Done** |
| 4 | `jr-logd` binary: config, health, graceful shutdown | **Done** (no API yet) |
| 5 | `jr-proto` + `jr-logd` gRPC API (`Open`, `Append` stream, `Read`, `Tail`, `Stat`, `Close`, `Delete`) | **Done** ([API](components/logd.md#grpc-api-implemented)); TLS/mTLS, gRPC health and version added; `cargo fuzz` targets (`fuzz/`) and `cargo audit` run in CI; [security review](components/logd.md#security-review): only the token format is open ([ADR-0005](adr/0005-logd-write-tokens.md), Proposed) |
| 6 | `jr-storage` object-store backend (S3/GCS/Azure via `object_store`) passing the same contract tests | **Done** (`ObjectStoreBackend`, cargo feature `object-store`; cloud features `aws`, `gcp`, `azure`) |
| 7 | Java adapter `jr-logd-adapter` (`LogStorageFactory`) and the shadow stage ([§10.3](10-migration-plan.md#103-the-migration-ladder)) | **Done**: stages 1 to 3 (shadow, verify, primary reads), spill and replay, automatic rollback, TLS/mTLS client and `traceparent` propagation ([adapter](components/logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback)) |
| 8 | Metrics (Prometheus) and tracing export in `jr-common` | **Done** (`/metrics`; OTLP trace export, off by default) |
| 7b | Java library plugin `jr-common-adapter` (channel, TLS, health, tracing, rollback) shared by all adapters | **Done** ([java-adapters/README](https://github.com/IncepTools/jenkins-rust/blob/main/java-adapters/README.md#layout)) |
| 8b | Phase 0 tools: `jr-bench-gen` (data generator) and `jr-bench-driver` (load driver) in `bench/` | **Done** ([bench/README](https://github.com/IncepTools/jenkins-rust/blob/main/bench/README.md)); baseline run not yet done |
| 9 | Next services in roadmap order: `jr-artifacts`, `jr-fingerprints`, `jr-events` | `jr-artifacts` service **Done** ([API](components/artifacts.md#implemented)): uploads, atomic commit, checked ranged reads, write tokens, TLS/mTLS. `jr-fingerprints` service **Done** (gRPC API, sharded versioned records, `RangeSet` port, paginated cleanup listing, TLS/mTLS, health); Java adapters for both **Done**. `jr-events` service **Done** ([API](components/events.md#implemented)): signed webhook intake (GitHub, GitLab, Gitea, Bitbucket), durable bounded queue, de-duplication, optional coalescing and rate limit, gRPC `Subscribe`/`Ack`/`GetStatus`, observe mode, TLS/mTLS, health; Java adapter **Done** (Observe and Deliver stages) |
| 10 | `jr-jenkinsfile` milestone 1: offline Jenkinsfile checker CLI (Phase 2; depends on no other `jr-` crate) | **Done** ([as built](components/jenkinsfile.md#as-built-milestone-1)): Groovy lexer, error-tolerant parser, Declarative structure rules, text and JSON output, fuzz target. |
| 11 | `jr-jenkinsfile` milestone 2: step catalogue, SARIF output, comparison with the controller's validator | **Done** ([as built](components/jenkinsfile.md#as-built-milestone-2)): catalogue exported by a Script Console script (built-in copy embedded), step parameter and Declarative extension checks, `--format sarif`, a reference validator controller (compose profile `jenkinsfile`) and a recorded comparison replayed offline. Next: parameters of options, triggers and `when` conditions; lint rules, formatter, LSP |
| 12 | `jr-history` milestone 1: derived build history index (Phase 2; [ADR-0008](adr/0008-history-derived-read-index.md)) | **Done** ([as built](components/history.md#as-built-milestone-1)): summaries on `BlobStore` in per-job chunks, `HistoryPageFilter` matching rules, bounded paged and cross-job reads, crash-safe write order, gRPC API, health, TLS/mTLS. Next: the Java adapter (feed, backfill, pages) |

## 12.4 Testing layers

| Layer | Where | What it proves |
|---|---|---|
| Unit | `#[cfg(test)] mod tests` next to the code | Small logic: parsing, validation, index maths |
| Contract | `crates/jr-storage/tests/contract.rs` | Every storage backend behaves identically |
| Behaviour | `crates/<crate>/tests/*.rs` | Public API scenarios, error cases, crash safety |
| Property | `crates/<crate>/tests/model.rs` | Matches a simple model for *any* input (R1) |
| Format pins | Unit tests with the exact serialised form | On-disk and wire formats don't change by accident (R9) |
| Upstream Jenkins | `tests/upstream/` | Jenkins' own tests still pass with the adapter |
| Golden corpus | `tests/golden/` | Edge cases are byte-identical end to end |
| Fuzz | `fuzz/` (cargo-fuzz, nightly; not a workspace member) | Parsers of untrusted input never panic and keep their invariants; run nightly in CI, 60 s per target |

## 12.5 How much to test, and when

Don't run everything on every small change. Use the smallest tier that fits.

| Tier | Command | When | Typical time |
|---|---|---|---|
| 0 | `make check CRATE=jr-logd` | While coding: after each edit | Seconds |
| 1 | `make quick CRATE=jr-logd` | Before each commit: fmt, clippy and tests of **the crate you changed**, 32 property cases | Under a minute |
| 2 | `make test` | Before opening or updating a pull request: whole workspace, docs, upstream manifest | Minutes |
| 3 | `make ci` | Automatically in CI on every pull request (adds `cargo deny`) | Minutes |
| 4 | `make nightly` | Scheduled in CI (nightly, or by hand with "Run workflow" on the Rust workflow) and before releases: 20,000 property cases, upstream Jenkins tests | Long |

Rules:

- **Touched a foundation crate** (`jr-common`, `jr-storage`)? Run tier 1 for the whole
  workspace, because every service depends on it.
- **Changed an on-disk format or public API?** Run tier 2 locally.
- **CI failed?** Reproduce with the same tier locally, fix, and add a test if a gap allowed it.
- **Fix all warnings as you go.** Clippy runs with `-D warnings` in CI.

## 12.6 Test cases that build up over time

Tests are never thrown away. They accumulate, so every fixed problem stays fixed:

1. **Every bug gets a regression test** in the crate's `tests/` folder, named after what broke
   (for example `delete_removes_only_that_build`, which prevents `logs/x/1` deleting `logs/x/10`).
   Link the issue in a comment.
2. **Property-test failures are saved** by proptest in `proptest-regressions/` files. **Commit
   them.** They are replayed first on every run, forever.
3. **Golden corpus cases** (`tests/golden/corpus.toml`) get a matching storage-level test whose
   name starts with the case id (for example `log_unicode_ansi_is_byte_exact`). New cases are
   added, never removed.
4. **Format pins** (like `json_roundtrip_is_stable`) are only updated together with a format
   version bump. Then the old-format reading test stays.
5. **Upstream test manifest** grows as components touch more Jenkins extension points.
6. **Removing a test** needs a written reason in the pull request, for example "the feature was
   removed". Making a test pass by weakening it isn't allowed.

## 12.7 Review checklist (Rust)

- [ ] Top rules R1–R15 respected
- [ ] New public items documented; errors explained
- [ ] Tests at the right layer; regression test for any bug fix
- [ ] Formats or APIs changed? Version bumped, old format still readable, pin test updated
- [ ] No new dependency without a reason; `cargo deny` clean
- [ ] `make test` passes locally
