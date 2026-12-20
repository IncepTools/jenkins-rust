# 10. Migration plan: move to Rust with zero functional change

Status: **Draft**

This document turns the [Roadmap](04-roadmap.md) into a step-by-step migration method. It
answers three questions:

1. **What** moves to Rust, what stays in Java, and why ([§10.2](#102-migration-inventory)).
2. **How** each piece moves without any user-visible change ([§10.3](#103-the-migration-ladder)–[§10.5](#105-equivalence-verification)).
3. **How** we make the Rust side fast without changing behaviour ([§10.7](#107-optimisation-playbook)).

---

## 10.1 What "no functional change" means

A migration step is functionally unchanged only if **every observable surface** stays the same.
Performance may change. Nothing else may.

| Surface | Must stay identical | How we check |
|---|---|---|
| URLs and HTTP | Same paths, status codes, redirects, headers that clients depend on (`Content-Type`, `X-More-Data`, `X-Text-Size` for progressive logs) | HTTP diff tool ([§10.5](#105-equivalence-verification)) |
| REST API | `/api/json`, `/api/xml`, `/api/python` field names, values, `tree=` and `depth=` behaviour | JSON/XML structural diff |
| Console output | Byte-for-byte identical, including `ConsoleNote` markup and masked secrets | Byte equality |
| Artifacts | Same file list, names, sizes, content, zip download content | Hash comparison |
| Plugin APIs | Same Java method results for `Run`, `ArtifactManager`, `LogStorage`, `Fingerprint` | PCT + adapter JUnit |
| CLI | Same command output and exit codes | CLI diff |
| Permissions | Same allow/deny for every user × resource | Permission matrix test |
| Configuration | Existing jobs and JCasC files work unchanged; new settings are additive and optional | ATH + JCasC round-trip |
| `JENKINS_HOME` | Can always be exported back to stock layout | Export → stock controller → diff |
| Error behaviour | Same failure for the same cause (missing artifact → 404, not 500) | Negative test corpus |

**Allowed differences** (must be documented per component): latency, resource use, internal log
lines, and new optional admin pages or metrics.

---

## 10.2 Migration inventory

Every controller subsystem, classified. "Rust" means a Rust service behind an adapter.

| Subsystem | Decision | Reason | Phase |
|---|---|---|---|
| Pipeline console logs | **Rust** (`jr-logd`) | Existing extension point (JEP-210); heavy I/O | 1 |
| Artifacts and stash | **Rust** (`jr-artifacts`) | Existing extension point (JEP-202); large bytes | 1 |
| Fingerprints | **Rust** (`jr-fingerprints`) | Existing extension point (JEP-226); millions of small files | 1 |
| Webhook intake | **Rust** (`jr-events`) | Sits in front of existing endpoints; no core change | 1 |
| Static resources (`/static/`, `/adjuncts/`, plugin `/plugin/*/` assets) | **Rust** edge (`jr-edge`), optional | Pure file serving with cache headers; can be done by a reverse proxy without touching Jenkins | 1 |
| Freestyle console logs | **Rust**, after JEP | No extension point today (`Run.getLogFile()`) | 2 |
| Build history index | **Rust** (`jr-history`) read-only first | No change to stock pages; new fast queries | 2 |
| Build-record storage | **Rust** backend, after JEP | Needs a new core extension point written in Java | 2 |
| Jenkinsfile validation | **Rust** (`jr-jenkinsfile`), standalone | Runs outside the controller; doesn't change runtime behaviour | 2 |
| Launcher/supervisor | **Rust** (`jr-launch`) | Wraps `java -jar jenkins.war`; same process inside | 2 |
| Ephemeral build agents | **Rust** orchestrator (`jr-vmm`) for microVMs | New `Cloud` implementation; jobs opt in by label. See [microVM plan](11-microvm-isolation.md) | 1–2 |
| Queue and scheduling | **Stay Java** | Plugins hook deep into `Queue` (dispatchers, sorters, listeners, `Queue.Task`); moving it changes semantics | – |
| Job/config loading (XStream) | **Stay Java**, optimise upstream | Objects must be Java objects; Rust can't load them | – |
| Stapler, Jelly UI | **Stay Java** | Tied to the Java object graph | – |
| Security realm, ACL | **Stay Java** | Single source of truth for permissions | – |
| Pipeline engine (`workflow-cps`) | **Stay Java** | Groovy CPS and Java serialization | – |
| Remoting and agents | **Stay Java** | Agents run serialized Java code | – |
| Script console, Groovy | **Stay Java** | Runs inside the controller by design | – |

For the "Stay Java" rows, the project helps by **profiling and sending upstream Java fixes**
backed by Phase 0 data. That counts as part of the optimisation work, but it isn't Rust work.

---

## 10.3 The migration ladder

Every Rust component climbs the same five stages. Each stage has an entry gate, an exit gate, and
an automatic way back down.

```
Stage 0        Stage 1          Stage 2           Stage 3            Stage 4
Baseline  ──►  Shadow      ──►  Dual-write   ──►  Rust primary  ──►  Rust only
(stock)        (copy only)      (verify reads)    (stock fallback)   (stock = export target)
   ▲               │                 │                  │                  │
   └───────────────┴─────── rollback = flip flag, no data loss ───────────┘
```

| Stage | Writes go to | Reads come from | What it proves | Exit gate |
|---|---|---|---|---|
| **0. Baseline** | Stock | Stock | Reference numbers and golden outputs | Baseline report committed |
| **1. Shadow** | Stock **and** a copy to Rust (async, best effort) | Stock | Rust can keep up with real traffic and store everything | 7 days, 0 lost records, service p99 within budget |
| **2. Dual-write + verify** | Stock **and** Rust (sync) | Stock is served; Rust read in parallel and **compared** | Rust returns identical results | 0 mismatches over ≥ 10,000 compared reads (or 7 days) |
| **3. Rust primary** | Rust (stock kept as fallback copy, configurable) | Rust, falling back to stock on error | Users get Rust performance; safety net remains | 14 days, error budget met, no rollback |
| **4. Rust only** | Rust | Rust; stock only for builds made before migration | The full gain (no double writes) | Export to stock tested on a copy of real data |

### Automatic rollback triggers

The adapter drops back **one stage** by itself, and raises an admin monitor, when any of these
happens:

- any mismatch in Stage 2,
- service error rate > 1% over 5 minutes,
- p99 latency more than 2× the stage budget over 15 minutes,
- version mismatch between adapter and service.

### Control

- One setting per component: `stage: 0..4`, in **Manage Jenkins** and in JCasC.
- Can be scoped by folder, so one team's jobs can migrate first.
- Every stage change is written to the Jenkins system log and an audit file.

---

## 10.4 Per-component migration notes

| Component | Shadow (Stage 1) technique | Comparison in Stage 2 | Special care |
|---|---|---|---|
| `jr-logd` | `LogStorage` wrapper tees each write to stock file + Rust stream | Byte equality of full log and of each step's log at build end; sampled range reads | Credential masking happens before the tee; `ConsoleNote` bytes kept verbatim |
| `jr-artifacts` | After stock `archive()`, copy files to Rust store in the background | Hash of every file, listing equality, zip content equality | Large files: compare streaming SHA-256, never load into memory |
| `jr-fingerprints` | `FingerprintStorage` wrapper writes to both | `load(id)` XML equality after normalisation (whitespace only) | Plugin facets stay opaque XML |
| `jr-events` | Mirror (copy) webhook traffic to `jr-events` in "observe only" mode | Normalised event stream equals the events the plugin endpoint produced | Never double-trigger builds: observe-only mode must not deliver |
| `jr-edge` | Serve assets from Rust for a % of requests | Body hash + `Cache-Control`/`ETag` equality | Never cache authenticated, per-user pages |
| `jr-history` | Index built from `RunListener` events + backfill scan | Query results equal to the same query done over `Run` objects | Backfill must be idempotent and throttled |

**`jr-logd` as built.** Stage 2 keeps writes asynchronous, not synchronous as the §10.3 table
says: a synchronous network write per console line would let a slow service slow the build.
Instead the adapter compares the whole log (length and SHA-256) at build end and spills to a
local file while the service is down, which gives the same evidence that nothing was lost.
Per-step log comparison is not possible yet (the v1 contract has no per-step offsets). The
rollback triggers implemented are the mismatch and incomplete-copy rates; error rate, latency
and version-mismatch rollback while running are still open. Details:
[jr-logd adapter](components/logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback).

**`jr-artifacts` as built.** The stock archive always runs first and is kept. The adapter copies
it to the service asynchronously, from the controller, after `archive()` returns, so agents need
no route to the service. Stage 2 compares the whole archive on the first access per build, not a
sample per read. Details: [jr-artifacts adapter](components/artifacts.md#java-adapter-implemented-stages-1-to-3-automatic-rollback).

**`jr-fingerprints` as built.** The "wrapper writes to both" plan in the table above is not
possible: when a storage other than the file storage is configured, core's
`hudson.model.Fingerprint` deletes the stock file after every save and moves stock files into the
configured storage on load. So the adapter is not the configured storage in stages 1 and 2. It
copies each stock save in the background (through a `SaveableListener`) and a daily sync compares
and backfills. Stage 3 starts when an admin selects `jrFingerprintStorage`; from then on there is
no automatic way back. Details: [jr-fingerprints adapter](components/fingerprints.md#adapter).

---

## 10.5 Equivalence verification

Four complementary tools:

1. **`jr-diff` (differential runner).** Runs the same scripted workload against two controllers,
   stock and migrated, built from the same `JENKINS_HOME` snapshot. It then diffs HTTP responses,
   API JSON, console bytes, artifact hashes, and CLI output. Volatile fields (timestamps,
   durations, build IDs that depend on time, CSRF crumbs) are normalised with an explicit,
   reviewed list. Every entry on that list needs a reason. Built, in `tools/diff/`: usage and
   the scenario format are in
   [tests/equivalence](https://github.com/IncepTools/jenkins-rust/blob/main/tests/equivalence/README.md).
2. **Golden corpus.** A versioned set of jobs and expected outputs: Unicode logs, ANSI colour,
   very long lines, 2 GiB logs, zero-byte artifacts, deep folders, symlinks, special
   characters in names. Each component must pass it at every stage.
3. **Property-based tests.** `proptest` generates random write and read sequences, including
   concurrent appends and reads at random offsets. The Rust service is checked against a simple
   in-memory model of stock behaviour.
4. **MicroVM-isolated A/B runs.** Each controller runs in its own fresh microVM from the same
   snapshot, so the two sides can't affect each other and every run starts clean. See
   [microVM plan §11.5](11-microvm-isolation.md#115-use-case-b-isolated-testing-for-this-project).

A component may not move past Stage 2 in any release until `jr-diff` and the golden corpus pass.

---

## 10.6 Release and rollout

| Step | Where | Who |
|---|---|---|
| 1. CI green: unit, contract, golden corpus, `jr-diff` on size S | GitHub Actions / ci.jenkins.io for adapters | Maintainers |
| 2. Nightly: PCT, ATH, failure injection, size M benchmark (in microVMs) | Test fleet | Automated |
| 3. Canary: Stage 1 on project-owned test controllers | Test fleet | Maintainers |
| 4. Early adopters: Stage 1 → 2 on volunteer controllers | Real users | Volunteers |
| 5. Release: adapters to the update center; binaries and images to GitHub releases | Public | Maintainers |

- **Versioning:** SemVer for services; adapters declare the service range they support.
- **Upgrade order:** upgrade the service first, then the adapter. Both directions are
  compatible within one minor version.
- **Rollback runbook** per component (in its docs): set the stage lower → confirm stock reads →
  optionally run export → stop the service.

---

## 10.7 Optimisation playbook

These are the Rust techniques we expect to use. Each one goes in only when a benchmark shows it
helps.

| Technique | Where | Expected effect |
|---|---|---|
| Streaming, zero-copy I/O (`bytes::Bytes`, `tokio::io::copy`, `sendfile` where possible) | logd, artifacts, edge | No full-file buffers; flat memory regardless of file size |
| Bounded buffers + backpressure on every stream | All services | Memory never grows with load; slow readers can't hurt writers |
| Segmented, compressed storage (zstd, block index) | logd | Smaller disk; random access to any offset without decompressing everything |
| Batching small writes (group commit) | logd, fingerprints, history | Fewer syscalls and fsyncs |
| Content-addressed storage (SHA-256) | artifacts | Deduplicate repeated artifacts |
| Prepared statements + connection pooling (`sqlx`) | fingerprints, history | Low, stable query latency |
| Fast JSON parsing (`serde_json`, `simd-json` if measured faster) | events | More webhooks per core |
| Presigned direct-to-storage transfers | artifacts | Bytes skip both controller and service |
| `io_uring` (`tokio-uring` / `glommio`) | logd, only if Phase 0 shows syscall cost matters | Lower I/O overhead on Linux |
| Static musl builds, `opt-level=3`, LTO, `codegen-units=1` | All binaries | Smaller, faster binaries |
| No unbounded per-build state in memory | All | Memory proportional to *active* work, not history size |

**Performance budget per service** (initial, to be adjusted after Phase 0): idle memory under
50 MiB, p99 control-plane call under 5 ms on the same host, no `unsafe` in hot paths without
benchmark evidence.

---

## 10.8 Mapping to the roadmap

| Roadmap milestone | Migration step |
|---|---|
| M1 baseline | Stage 0 for all components; golden corpus v1; `jr-diff` v1 |
| M3 `jr-logd` beta | `jr-logd` Stages 1–2 on test controllers |
| M4 `jr-artifacts` beta | `jr-artifacts` Stages 1–2; `jr-logd` Stage 3 |
| M5 | `jr-fingerprints`, `jr-events` Stages 1–2; microVM agents beta |
| M6–M8 | Phase 2 components start Stage 0; Phase 1 components reach Stage 4 with early adopters |
