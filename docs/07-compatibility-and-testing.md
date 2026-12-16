# 7. Compatibility and testing

Status: **Draft**

Compatibility is the project's main promise (see [Vision §1.3](01-vision-and-constraints.md#13-what-compatible-means-here)).
This document describes how it is tested.

## 7.1 Test layers

| Layer | Scope | Tooling | Runs on |
|---|---|---|---|
| Rust unit | Pure logic: parsers, segment format, coalescing, token checks | `cargo test`, `proptest` | Every PR |
| Rust integration | Service against real backends | `testcontainers` (MinIO, PostgreSQL) | Every PR |
| Contract | Java adapter ↔ Rust service against the same `.proto` | Shared golden request/response files run by both `cargo test` and JUnit | Every PR |
| Adapter unit | Adapter in a real Jenkins | `JenkinsRule` (Jenkins test harness) with the Rust service in a container | Every PR |
| **Byte-equality** | Same output stock vs `jr-` for logs, artifacts, API responses | Custom harness: run the same build twice, diff results | Every PR touching I/O |
| **PCT** | Popular plugins' own tests with our adapter installed | Plugin Compatibility Tester (`jenkinsci/plugin-compat-tester`) | Nightly |
| **ATH** | End-to-end UI and behaviour | Acceptance Test Harness (`jenkinsci/acceptance-test-harness`), selected tests | Nightly |
| Failure injection | Service down, slow, version mismatch, backend errors | `toxiproxy` between adapter and service | Nightly |
| Upgrade and rollback | Enable → use → export → disable → verify stock | Scripted scenario on a size S `JENKINS_HOME` | Before each release |

Heavy layers (PCT, ATH, failure injection, `jr-diff`, benchmarks) run in fresh microVMs via
`tools/vmtest`; see [MicroVM isolation §11.5](11-microvm-isolation.md#115-use-case-b-isolated-testing-for-this-project).
The equivalence method for each migration stage is in [Migration plan §10.5](10-migration-plan.md#105-equivalence-verification).

## 7.2 Plugin Compatibility Tester (PCT)

- Plugin set: the same `bench/plugins.txt` as benchmarking.
- Run PCT twice, **with** and **without** our adapters, on the same Jenkins version.
- Only failures that appear *with* the adapter count as ours. Failures that also happen on stock
  Jenkins are listed but don't block.
- Results are published as a compatibility table in the release notes.

## 7.3 Acceptance Test Harness (ATH)

Minimum ATH coverage per component:

| Component | ATH areas |
|---|---|
| `jr-logd` | Pipeline console, progressive output, `consoleText`, Blue Ocean–style log views if installed, stage view |
| `jr-artifacts` | `archiveArtifacts`, artifact browsing, zip download, `copyArtifact`, `stash`/`unstash` |
| `jr-fingerprints` | Fingerprint pages, upstream/downstream relations |
| `jr-events` | Multibranch indexing triggered by webhook for GitHub, GitLab, Bitbucket test fixtures |

## 7.4 Known-gap register

Some plugins bypass extension points, for example by reading `Run.getLogFile()` or the
`archive/` directory directly. Each one found goes into `docs/compat/known-gaps.md` with:

- plugin name and version,
- what it does,
- impact with the component enabled,
- workaround, and whether an upstream fix PR was opened.

## 7.5 Supported versions

| Thing | Supported |
|---|---|
| Jenkins | Current LTS line and newer weekly releases |
| JDK | Whatever that Jenkins line supports (currently 21 and 25) |
| Rust services | Linux `x86_64` and `aarch64`; macOS for development only |
| Backends | S3 (and compatible, e.g. MinIO), GCS, Azure Blob, local FS; SQLite, PostgreSQL ≥ 14 |
