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

For `jr-logd` and `jr-artifacts`, stage 4 is where **agents write to the service directly** and
is split in two: `DIRECT` (4a), where the adapter still exports a stock copy of every build in
the background, and `ONLY` (4b), with no stock copy. See
[§10.4, stage 4](#stage-4-agent-direct-writes-planned).

### Automatic rollback triggers

The adapter drops back **one stage** by itself, and raises an admin monitor, when any of these
happens:

- any mismatch in Stage 2,
- service error rate > 1% over 5 minutes,
- p99 latency more than 2× the stage budget over 15 minutes,
- version mismatch between adapter and service.

**As built (Java adapters).** All four adapters (`jr-logd`, `jr-artifacts`, `jr-fingerprints`,
`jr-events`) implement all four triggers, plus an incomplete-copy rate. The rule and the counting
are shared in `jr-common-adapter` (`RollbackGuard`, `ServiceCallMonitor`); every trigger drops one
stage through the same path: the stage rolled back to and the reason are saved with the
configuration, a `WARNING` is logged, and the adapter's migration monitor shows in
**Manage Jenkins**.

| Trigger | Evidence | Default (setting) |
|---|---|---|
| Mismatch in stage 2 | Copy and compared-read results since the last reset | any mismatch (`mismatchThresholdPercent: 0`) |
| Incomplete copies | Abandoned copies / finished copies | above 1 % after 20 copies; `jr-events`: above 5 % after 20 forwards (`incompleteThresholdPercent`) |
| Service error rate | Every gRPC call the adapter makes, and every 30 s health probe. A call fails when the service answers `UNAVAILABLE`, `DEADLINE_EXCEEDED`, `INTERNAL`, `UNKNOWN`, `DATA_LOSS`, `RESOURCE_EXHAUSTED`, `UNIMPLEMENTED`, `UNAUTHENTICATED` or `PERMISSION_DENIED`; answers a contract defines (`NOT_FOUND`, `FAILED_PRECONDITION`, ...) and the adapter's own cancellations are not failures | above 1 % (`errorRateThresholdPercent`) over 5 min (`errorRateWindowMinutes`), judged once the window holds 100 calls (`minCallsForServiceRates`) |
| Service down | Every call failed for one whole error window, with calls throughout (the probe alone makes one every 30 s). This is the error rate at 100 %, judged without the 100-call minimum, so a service that is down rolls back even on an idle controller | as the error rate |
| p99 latency | Calls that got an answer, in two kinds judged apart ([below](#latency-budgets)): **control-plane calls** (unary calls whose time does not grow with the data, such as `Stat` or `Open`), timed whole; and **bulk reads** (a page or chunk of at most 1 MiB, such as `jr-logd` `Read`), timed to their first response message. Writes whose time grows with the data and long-lived streams are not timed. A call is "slow" when it took longer than its kind's budget × multiplier, the limit in force when it ended. With nearest-rank p99, p99 is above the limit exactly when more than 1 % of calls are slow, so no histogram is kept. The rule judges a **sustained** regression: the slow calls must also fall in at least 3 separate buckets (30 s each) of the window | control calls above 2 × (`latencyBudgetMultiplier`) a 10 ms budget (`latencyBudgetMillis`); bulk reads above 2 × a 25 ms budget (`bulkLatencyBudgetMillis`); over 15 min (`latencyWindowMinutes`), judged once the window holds 100 calls of that kind |
| Version mismatch | The last health probe found the service `INCOMPATIBLE` (it does not report the adapter's health name, `NOT_FOUND`/`UNIMPLEMENTED`, or `GetInfo` does not list the adapter's API package), or a call within the error window was answered `UNIMPLEMENTED` | always on |

- **The budgets are adapter-side and per kind of call.** They are measured where the trigger
  measures: in the adapter, so they include the gRPC client, the controller's scheduling and
  CPU contention, not only the service. See [Latency budgets](#latency-budgets). There is one
  pair of budgets per adapter, for every stage.
- **Bounded memory.** Each window is 30 fixed buckets (10 s for the error window, 30 s for the
  latency windows) holding two counters each. At any time a window covers between 29/30 of its
  length and its whole length; a sample drops out with its bucket. The clock is monotonic; if it
  ever went backwards the windows keep the latest time seen, and a jump forward past the window
  empties them.
- **No I/O under a lock.** Recording a call is a few arithmetic steps under a private lock, in the
  gRPC callback. Triggers are judged after every recorded copy or comparison and after every
  health probe (a Jenkins timer thread), so they also fire while the service is down and no other
  call is made. A rollback writes only the adapter's configuration file.
- **No flapping.** After an automatic rollback, the counters and windows start empty and each
  service trigger is held off for one of its windows, so a lower stage drops further only on a
  whole window of its own evidence. Nothing moves a stage up: the plan does not say who does, and
  the adapters leave it to an administrator (**Reset after review** in the monitor, which also
  starts new windows). The rollback survives a restart.
- **Where a rollback goes, and why nothing is lost.** One stage down: `PRIMARY` → `VERIFY` →
  `SHADOW` for `jr-logd`, `jr-artifacts` and `jr-fingerprints`, `NATIVE` → `DELIVER` → `OBSERVE`
  for `jr-events`. In those stages the stock copy is always written (or, for `jr-events`, events
  not yet fired or forwarded stay queued in jr-events and `DELIVER` forwards them to the plugin
  endpoints), so a lower stage serves complete data. The lowest stage
  has nothing below it (stage 0 is turning the adapter off, which stays a human decision), so only
  the monitor shows. One exception: once `jrFingerprintStorage` is the selected fingerprint
  storage, jr-fingerprints holds the only copy, so no trigger drops that stage; the monitor shows
  the problem instead.
- With `autoRollback: false` every trigger only shows the monitor.

#### Latency budgets

The first defaults (5 ms × 2 for every unary call) were the §10.7 estimate of the *service's*
time. The [stock-versus-migrated comparison](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/2026-12-20-stock-vs-migrated-s.md#the-two-automatic-rollbacks)
showed that this does not fit the time the adapter sees: `jr-artifacts` rolled back from
`PRIMARY` twice under ordinary load ("4 of 100 calls" at 2 builds/s, "73 of 800" at 20 page
reads/s) while the service's own p99 stayed under 3.3 ms. Two causes were found and fixed:

1. **A real defect: Nagle's algorithm on the services' sockets.** The services serve gRPC with
   tonic's `serve_with_incoming_shutdown`, which ignores the builder's `tcp_nodelay(true)`. A
   unary answer is several small TCP writes (headers, data, trailers); Nagle held the last one
   until the client's acknowledgement, which Linux delays by up to 40 ms. That was the constant
   ~45 ms p99 step on console reads, and a likely source of the slow `jr-artifacts` calls.
   `jr_common::grpc_incoming` now sets `TCP_NODELAY` on every accepted connection.
2. **A design gap: one budget for every call, judged on any 1 % of calls.** A 1 MiB read was
   judged by the budget of a `Stat`, and one JVM pause that slowed every call in flight could trip
   the trigger by itself in a fresh window.

As built:

| Kind (`CallKind`) | Sample | Default budget × 2 = limit | Setting |
|---|---|---|---|
| `CONTROL`: small unary calls | the whole call | 10 ms × 2 = **20 ms** | `latencyBudgetMillis` |
| `BULK`: a page or chunk of at most 1 MiB | time to the first response message | 25 ms × 2 = **50 ms** | `bulkLatencyBudgetMillis` |
| `UNTIMED`: writes that grow with the data (`Append`), waiting streams (`Tail`, `Subscribe`) | — | — | — |

Each kind has its own window, so slow bulk reads never hide behind many fast `Stat` calls, and a
normal 1 MiB page never counts against the control budget. Each adapter says which of its calls
are bulk reads (`ServiceConnection.callKind`); in `jr-logd` that is `Read`.

**Sustained, not one burst.** Besides p99 above the limit (more than 1 % slow) and at least
`minCallsForServiceRates` samples of that kind, the slow samples must fall in at least 3 separate
30-second buckets of the 15-minute window. A real regression slows calls all the time, so it
fills buckets quickly (in the test with 3 % of control calls at 40 ms, within minutes); one pause
fills one bucket.

**How the defaults were chosen.** From these numbers. They are local measurements on a
developer machine (Linux container, loopback, the Rust gRPC client, 600 sequential calls), not a
benchmark report. The re-run of the comparison on the benchmark VM is what confirms or replaces
them:

| Call | Before the `TCP_NODELAY` fix, p50 / p99 | After, p50 / p99 |
|---|---|---|
| `jr-logd` `Stat` | 0.41 / 2.86 ms | 0.19–0.25 / 0.57–0.93 ms |
| `jr-logd` `Read`, 150 KB log | 41.02 / 50.07 ms | 0.38 / 1.22 ms |
| `jr-logd` `Read`, 20 KB log | — | 0.30 / 1.43 ms |
| `jr-logd` `Read`, 1 MiB page | — | 1.23 / 3.48 ms |

- Control: the services' own p99 is under 3.3 ms on the benchmark VM
  ([baseline, section B](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md#b-rust-services-called-directly)),
  and under 1 ms on loopback after the fix. A 10 ms budget (20 ms limit) leaves about 6× that
  for the adapter's gRPC client, the controller's scheduling and garbage collection, and still
  catches a 40 ms step like the Nagle defect (the trigger tests check this).
- Bulk: a 1 MiB page took 3.5 ms at p99 on loopback. On a 1 Gbit/s network moving 1 MiB alone
  takes about 8 ms. A 25 ms budget (50 ms limit) covers that with room for a busy controller.

**Upgrading.** A configuration saved before this change holds `latencyBudgetMillis` 5, the old
default. On load, a saved 5 without the new `triggerDefaultsVersion` marker becomes 10; any other
saved value is kept, and a 5 saved after the change is kept too.

### Control

As built (the [operator guide](user-guide/README.md#migration-stages) has the details):

- Two settings per adapter, in **Manage Jenkins** and in JCasC: `enabled` (off is stage 0, stock
  behaviour) and `mode`, a named stage (`SHADOW`, `VERIFY`, `PRIMARY`; for `jr-events`
  `OBSERVE`, `DELIVER`, `NATIVE`). Stage 4 has no setting yet; `DIRECT` and `ONLY` are planned
  for `jr-logd` and `jr-artifacts` ([§10.4](#stage-4-agent-direct-writes-planned)).
- A stage applies to the whole controller. Scoping a stage to one folder, so one team's jobs
  migrate first, is planned and not built.
- Automatic rollbacks are written to the Jenkins system log and kept until **Reset after review**.
  A manual `mode` change is not logged separately and there is no audit file yet. Lowering `mode`
  hides a recorded rollback without clearing it: raising `mode` again brings it back into force.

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
Per-step log comparison is not possible yet (the v1 contract has no per-step offsets). All four
§10.3 rollback triggers are implemented ([as built](#automatic-rollback-triggers)). Details:
[jr-logd adapter](components/logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback).

**`jr-artifacts` as built.** The stock archive always runs first and is kept. The adapter copies
it to the service asynchronously, from the controller, after `archive()` returns, so agents need
no route to the service. Stage 2 compares the whole archive on the first access per build, not a
sample per read. Details: [jr-artifacts adapter](components/artifacts.md#java-adapter-implemented-stages-1-to-3-automatic-rollback).

**`jr-events` as built.** Observe-only mirroring is stage 1 (`OBSERVE`); `DELIVER` forwards the
original webhooks to the SCM plugin endpoints; `NATIVE`, off unless selected, fires the SCM
events that installed `NativeEventFactory` extensions build and forwards the rest. The adapter
ships no factory: matching an SCM plugin's events needs that plugin's classes. Details:
[jr-events Native mode](components/events.md#native-mode).

**`jr-fingerprints` as built.** The "wrapper writes to both" plan in the table above is not
possible: when a storage other than the file storage is configured, core's
`hudson.model.Fingerprint` deletes the stock file after every save and moves stock files into the
configured storage on load. So the adapter is not the configured storage in stages 1 and 2. It
copies each stock save in the background (through a `SaveableListener`) and a daily sync compares
and backfills. Stage 3 starts when an admin selects `jrFingerprintStorage`; from then on there is
no automatic way back. Details: [jr-fingerprints adapter](components/fingerprints.md#adapter).

### Stage 4: agent-direct writes (planned)

Status: **design, not built**, in [ADR-0007](adr/0007-agent-direct-writes.md) (Proposed),
[jr-logd stage 4](components/logd.md#stage-4-agent-direct-writes-planned) and
[jr-artifacts stage 4](components/artifacts.md#stage-4-agent-direct-writes-planned).

The Phase 0 baseline showed that the two largest stock costs are bytes crossing Remoting to the
controller (artifacts in B4, logs in B3), and that stages 1 to 3 cannot remove them, because the
stock copy still arrives first ([baseline](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md#what-this-means-for-the-phase-1-components)).
Stage 4 for these two components therefore means agents writing to the services themselves:

- **How:** HTTPS from the agent JVM with the JDK HTTP client, to a data port on each service;
  no gRPC classes on agents.
- **Authority:** the controller. It signs an Ed25519 token for one build, one operation and
  one service (15 minutes, renewable only while the build runs). It still commits artifacts and
  closes logs over mutual TLS. Services make no access decision.
- **Failure:** every failure falls back to the stage-3 path through the controller, counted and
  shown, never silent.
- **Logs need a stock setting:** `sh`/`bat` output reaches an agent-side listener only with
  durable-task watch mode (`DurableTaskStep.USE_WATCHING=true`), which is off by default upstream.
  The adapter never sets it; equivalence is always measured with the same setting on both sides.
- **Two steps:** `DIRECT` keeps exporting a stock copy of every build (rollback stays free, and
  export is tested on every build); `ONLY` stops it and gives the full gain.

Milestones (durations are **estimates**; each milestone is its own set of pull requests):

| Milestone | Content | Depends on | Estimate |
|---|---|---|---|
| S4-M0 | Measure B3 with watch mode on stock (B3w); survey agent reachability on early-adopter controllers; owner answers to the [ADR-0007 open questions](adr/0007-agent-direct-writes.md#open-questions-for-the-owner) | – | 1 week |
| S4-M1 | Ed25519 `v2` tokens: Rust verifier and `[tokens]` config in `jr-common`, `GetInfo` trusted `kid`s, signing and key management in `jr-common-adapter` (UI and JCasC), rotation, cross-language vectors, fuzz target. Controller paths move to `v2`; `v1` kept one release | ADR-0007 accepted | 3 weeks |
| S4-M2 | Read paths at least as fast as stock (console text and HTML, downloads); `jr-logd` per-step index, `ReadIndex`, `Tail` for running builds; `mode`/`mtime` in `jr-artifacts`; both `export` commands | Stock-vs-migrated fixes | 4 weeks |
| S4-M3 | `jr-logd` multi-writer contract and `POST /v1/append`; adapter controller writer, agent writer, relay, renewal; `DIRECT` for logs behind a setting | S4-M1, S4-M2 | 4 weeks |
| S4-M4 | `jr-artifacts` `PUT /v1/uploads`, budgets, sanitised errors; plan and upload callables, controller path; `DIRECT` for artifacts | S4-M1, S4-M2 | 3 weeks |
| S4-M5 | Golden corpus cases, `jr-diff` on S (stock with watch mode vs `DIRECT`), PCT, ATH, failure injection in microVMs; B3 and B4 reports for `DIRECT`; security review by two maintainers | S4-M3, S4-M4 | 3 weeks |
| S4-M6 | `ONLY` for both; B3 and B4 reports for `ONLY`; export tested on a copy of real data (the §10.3 exit gate); operator guide | S4-M5 and 14 days of `DIRECT` on test controllers | 2 weeks + soak |

Roadmap placement: M6–M8, "Phase 1 components reach Stage 4 with early adopters"
([§10.8](#108-mapping-to-the-roadmap)).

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
