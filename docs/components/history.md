# `jr-history`: build history index

Status: **Reviewed design** · Phase 2 · Milestone 1 service built (Rust core and gRPC API); the
Java adapter is not built yet

`jr-history` is a **derived, read-side index** of build summaries. Jenkins' own `build.xml` files
stay the record of truth. The index can be dropped and rebuilt from them at any time. It serves
new history pages and queries that a plugin can add through public extension points. It does
not change how Jenkins stores or loads builds: that part needs a JEP (a Jenkins Enhancement
Proposal) and is [step 2](#step-2-pluggable-build-record-storage-needs-a-jep).

The decision to build it this way is [ADR-0008](../adr/0008-history-derived-read-index.md).

## Problem

Jenkins keeps each build in `jobs/<job>/builds/<n>/build.xml`. A job's builds are a
`hudson.model.RunMap`, a subclass of `jenkins.model.lazy.AbstractLazyLoadRunMap`. At start-up it
lists the build directories and keeps a `BuildReference` for each; a build is parsed from
`build.xml` (XStream) the first time something asks for it, and held through a soft or weak
reference so the JVM can drop it and parse it again later.

That is cheap while pages show the newest builds, and expensive as soon as something has to look
at many builds:

- The history search (`HistoryPageFilter` with a search string) and the status filter test
  builds one by one, loading every build until a page is full. A rare match far back loads the
  whole job.
- The job API's `builds` field is the newest 100 builds (`Job.getNewBuilds()`); `allBuilds` loads
  every build. The trend graphs read the same 100.
- A question across jobs ("which builds failed on branch X last week?") has no page at all: it
  means loading every build of every job.

Measured: in the B5 mixed profile of the [stock 2.595 baseline](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md),
13% of Java CPU is lazy build loading (`RunMap.retrieve` → `XmlFile.unmarshal`). The baseline
data has 50 builds per job, so it does not yet measure the long-history case this component is
for; see [benchmarks](#benchmarks-what-it-must-win).

## Upstream facts

Checked in the pinned `jenkins/` submodule (Jenkins 2.595 line, commit `579a6e1b52`). Paths are
under `jenkins/core/src/main/java/`.

| Fact | Where |
|---|---|
| `AbstractLazyLoadRunMap` is a `SortedMap` of build number to build, newest first, loading builds on demand; it assumes "every build is stored in a directory, named after its number" | `jenkins/model/lazy/AbstractLazyLoadRunMap.java`, class Javadoc |
| Its constructor and `initBaseDir` are `@Restricted(NoExternalUse.class)` ("subclassing other than by `RunMap` does not guarantee compatibility"); `RunMap` is `final` | same file, lines 130–135; `hudson/model/RunMap.java` line 61 |
| The start-up scan lists the job's `builds` directory and keeps a `BuildReference` for each numeric name (`loadNumberOnDisk`) | `AbstractLazyLoadRunMap.java`, lines 174–199 |
| A build is parsed by `RunMap.retrieve(File)`, which reads `build.xml` | `hudson/model/RunMap.java`, line 257 |
| `BuildReference` holds the build through a `Holder` made by `HolderFactory` (an `ExtensionPoint`); the default makes soft or weak references | `jenkins/model/lazy/BuildReference.java`, lines 133–260 |
| `RunMap.runExists(n)` answers from the references without loading the build; it is public through `LazyBuildMixIn.getRunMap()` | `AbstractLazyLoadRunMap.java` line 331; `LazyBuildMixIn.java` line 87 |
| `Job.getNewBuilds()` (`@Exported(name = "builds")`) is `getBuilds().limit(100)`; `getBuilds()` (`allBuilds`) is every build; the build-time trend graph iterates `getNewBuilds()` | `hudson/model/Job.java`, lines 948–962, 1789, 1859 |
| The history widget is added by `HistoryWidget.FactoryImpl` and `BuildHistoryWidget.FactoryImpl`, both `WidgetFactory` extensions. `WidgetFactory` (since 2.410) lets a plugin **add** a widget; nothing lets it replace or remove another one | `hudson/widgets/HistoryWidget.java` line 357; `jenkins/widgets/WidgetFactory.java` |
| The widget shows 30 builds (`HistoryWidget.threshold`) and filters through `HistoryPageFilter` | `hudson/widgets/HistoryWidget.java`, lines 223–262, 316 |
| History search: display name, description, result and non-sensitive parameter values and (freestyle) build variables match as substrings; the build number and queue id match only as the whole search string (`Number` values); case folding is `toLowerCase(Locale.ROOT)` when the user's `UserSearchProperty.isCaseInsensitive()` | `jenkins/widgets/HistoryPageFilter.java`, lines 392–459 |
| Status filter: `BUILDING` matches builds in progress; a result name matches a finished build with that result | `HistoryPageFilter.java`, lines 353–367; `jenkins/widgets/BuildStatusFilter.java` |
| There are exactly five results: SUCCESS, UNSTABLE, FAILURE, NOT_BUILT, ABORTED (private constructor) | `hudson/model/Result.java`, lines 55–98 |
| `jenkins.model.HistoricalBuild`, a `Run`-like interface the history widget renders, exists since 2.477 but is `@Restricted(Beta.class)` | `jenkins/model/HistoricalBuild.java` |
| `RunListener` (public `ExtensionPoint`): `onInitialize`, `onStarted`, `onCompleted`, `onFinalized` ("all the records related to a build is written down to the disk"), `onDeleted` ("right before a build is going to be deleted"). Exceptions are swallowed. `allowLoad`/`createLoadAllower` are `@Restricted(Beta.class)` | `hudson/model/listeners/RunListener.java` |
| `Run.delete()` fires `RunListener.onDeleted` and `SaveableListener.onDeleted` **before** it removes the directory, and the removal can still fail with an `IOException` | `hudson/model/Run.java`, lines 1649–1690 |
| `Run.save()` writes `build.xml` and then fires `SaveableListener.onChange`; description, display name and keep-log changes all save | `hudson/model/Run.java`, lines 781, 2087–2091, 2375, 2436 |
| `ItemListener.onLocationChanged(item, oldFullName, newFullName)` (since 1.548) fires for the renamed or moved item **and each item below it** | `hudson/model/listeners/ItemListener.java`, lines 151 and 244–268 |
| `ItemListener.onDeleted` fires when a job is deleted; deleting a job does not fire `RunListener.onDeleted` for its builds (no `performDelete` override in `Job`; `AbstractProject.performDelete` only disables and cancels) | `ItemListener.java` line 114; `hudson/model/AbstractProject.java` line 359 |
| A build's permissions are its job's: `Run.getACL()` returns `getParent().getACL()` | `hudson/model/Run.java`, line 1622 |
| `Jenkins.getItemByFullName(name, type)` returns `null` when the user lacks `Item.READ` on a containing folder | `jenkins/model/Jenkins.java`, lines 3163–3186 |
| `TransientActionFactory` (since 1.548) adds actions (and so URLs) to any model object; `RootAction` adds a top-level URL | `jenkins/model/TransientActionFactory.java` |
| `PluginServletFilter.addFilter` is public: a plugin can intercept any URL | `hudson/util/PluginServletFilter.java`, line 106 |

**Not verified:** how many plugins read `build.xml` or the `builds` directory directly (needed
before the JEP; see [risks](#risks)), and whether `HistoricalBuild` is meant to become public API.

## What is achievable now, and what needs a JEP

| Capability | Public extension point | Verdict |
|---|---|---|
| Keep an index of build summaries up to date | `RunListener`, `SaveableListener`, `ItemListener` | **Now** |
| Fill the index for existing builds | Iterating `Jenkins.allItems(Job.class)` and their builds (loads each build once) | **Now**, throttled |
| New history page, search API and trend data, served from the index | `TransientActionFactory<Job>` (per-job URL), `RootAction` (cross-job URL), an extra widget through `WidgetFactory` | **Now** |
| Make the stock history widget read the index | None: `WidgetFactory` only adds widgets, `HistoryWidget` reads `Run` objects, and `HistoricalBuild` is Beta | **JEP** (or a Beta API, owner decision) |
| Make `/api/json?tree=builds[...]` read the index | None. `PluginServletFilter` could intercept the URL, but the answer has to be byte-identical to Stapler's export of every plugin's `@Exported` actions, which a summary cannot reproduce | **No** (rejected) |
| Make start-up stop scanning build directories, or keep `build.xml` elsewhere | None: `AbstractLazyLoadRunMap` is `NoExternalUse` to subclass and assumes directories | **JEP** ([step 2](#step-2-pluggable-build-record-storage-needs-a-jep)) |

So milestone 1 makes **new** read paths fast and leaves every stock page exactly as it is.

## As planned (milestone 1)

### Scope

1. **The service** (`jr-history`): stores summaries, answers paged and filtered reads with
   bounded work. **Built**; see [as built](#as-built-milestone-1).
2. **The adapter** (`jr-history-adapter`, not built): a Jenkins plugin that feeds the index and
   serves the new pages. It follows the shared adapter rules (`jr-common-adapter`: channel, TLS,
   health, rollback, configuration in the UI and JCasC).

### How the adapter feeds the index

| Jenkins event | Call |
|---|---|
| `RunListener.onStarted` | `PutBuild` with `building = true` |
| `RunListener.onFinalized` | `PutBuild` with the final summary |
| `SaveableListener.onChange` for a `Run` (description, display name, keep-log) | `PutBuild` |
| `RunListener.onDeleted` | `DeleteBuild` (fired before the directory goes; see [failure modes](#failure-modes)) |
| `ItemListener.onLocationChanged` (each job below a moved folder gets its own event) | `RenameJob` |
| `ItemListener.onDeleted` for a job | `DeleteJob` |
| Backfill finished for a job | `SetJobIndexed(true)` |
| A copy was abandoned (spill full, service down for too long) | `SetJobIndexed(false)` for that job |

The summary carries exactly what `HistoryPageFilter` reads (see [data model](#data-model)). The
adapter computes the `toLowerCase(Locale.ROOT)` forms in Java, so the index never folds case
itself and cannot disagree with Jenkins about Unicode. It **never sends a sensitive value**: it
leaves out every `ParameterValue` with `isSensitive()` and every name in
`AbstractBuild.getSensitiveBuildVariables()`, exactly the values `HistoryPageFilter` skips.

Calls are queued per controller in event order (one ordered, bounded queue with spill, as the
other adapters do), so a later event for a build is never sent before an earlier one. Two service
rules also protect against late or repeated events: a summary with `building = true` never
replaces a finished one, and an explicit `revision` lower than the stored one is ignored.

**Backfill.** A background task walks the jobs, oldest change first, at a configured rate, and
for each job sends every build not yet in the index, then `SetJobIndexed(true)`. It loads each
build once (the same XStream cost a stock history search pays), and never holds a Jenkins lock
while calling the service.

### What it serves

| URL (new) | From the index | Permission check (in Java) |
|---|---|---|
| `/job/<job>/jr-history/` and its `api/json` | `ListBuilds`: the job's history with search, status filter, time range and paging past the widget's 30 builds | `Item.READ` on the job |
| `/job/<job>/jr-history/trend` | `ListBuilds` with `summaries_only`: durations and results of the last N builds, beyond the stock graph's 100 | `Item.READ` on the job |
| `/jr-history/search` | `SearchBuilds` across jobs | The adapter lists the jobs the user can read and names only those |

Builds that the index marks `building` are re-read from Jenkins (running builds are in memory),
so the page never shows a running build's state from an old event.

### Migration ladder

`jr-history` climbs the [migration ladder](../10-migration-plan.md#103-the-migration-ladder)
like the other adapters. Its "stock" side is the same query answered by `HistoryPageFilter`'s
rules over loaded `Run` objects, so equivalence is defined against stock behaviour:

| Stage (`mode`) | Writes | The new pages read from | Compared |
|---|---|---|---|
| Off | none | not shown | — |
| `SHADOW` | Events and backfill copied to `jr-history`, best effort | stock (`Run` objects) | nothing; copy completeness counted |
| `VERIFY` | as `SHADOW` | stock, with the index read in parallel | the list of build numbers and every returned field, for each compared request |
| `PRIMARY` | as `SHADOW` | the index, for jobs with `indexed = true`; stock for the rest and on any error | sampled, as `VERIFY` |

**Equivalence** for one request: the same build numbers in the same order, and for each build the
same display name, description, result, building flag, timestamp and duration as the loaded `Run`
reports at comparison time. A build whose `build.xml` changed after the last event (a mismatch
caused by a lost event) counts as a mismatch: that is exactly what `VERIFY` must catch.

The [automatic rollback triggers](../10-migration-plan.md#automatic-rollback-triggers) apply
unchanged (any mismatch, incomplete copies, error rate, p99 latency, version mismatch), through
`RollbackGuard` in `jr-common-adapter`. Every stage keeps stock data complete, so rolling back
never loses anything. `SearchBuilds` answers `too_broad` instead of an error, so a broad query
does not count against the error rate; the page then asks the user to narrow it.

### Non-goals

- Changing any stock page, API or widget. `/job/x/`, the build history widget, `api/json` and
  the trend graph stay stock and byte-identical.
- Storing `build.xml` or any `Action` data. The index holds summaries only.
- Replacing the start-up scan or the lazy loading. That is step 2, behind a JEP.
- Deciding who may see a build. Jenkins decides; the service only filters by the job names it is
  given.
- Being a second source of truth. Losing the index loses nothing: a backfill rebuilds it.
- Several `jr-history` processes writing one index. One service per index; the cache relies on it.

## Data model

One `BuildSummary` per build (`proto/jr/history/v1/history.proto`):

| Field | Jenkins source |
|---|---|
| `job` | `Item.getFullName()` |
| `number` | `Run.getNumber()` (at least 1) |
| `queue_id` | `Run.getQueueId()` |
| `display_name`, `display_name_folded` | `Run.getDisplayName()`, and its `toLowerCase(Locale.ROOT)` when different |
| `description`, `description_folded` | `Run.getDescription()` (raw, unset when null), and its folded form |
| `result` | `Run.getResult().toString()`, empty when null |
| `building` | `Run.isBuilding()` |
| `timestamp_millis`, `start_time_millis`, `duration_millis` | `getTimeInMillis()`, `getStartTimeInMillis()`, `getDuration()` |
| `built_on` | `AbstractBuild.getBuiltOnStr()` (empty for the built-in node) |
| `search_values` | Non-sensitive parameter values and build variables: `text`, `folded`, and `exact` for `Number` values |
| `revision` | Adapter-assigned update order; 0 means unordered |

**Matching** follows `HistoryPageFilter.fitsSearchParams` field by field: text values match as
substrings (of the folded form when the search is case-insensitive), the build number, queue id
and `exact` values only when equal to the whole search string, and a null description never
matches. The status filter follows `fitsStatus`. The time range is half-open,
`since_millis <= timestamp < until_millis`. The rules are pinned by unit tests in
`crates/jr-history/src/model.rs`, one per rule.

## gRPC API

`jr.history.v1.HistoryService`
([proto](https://github.com/IncepTools/jenkins-rust/blob/main/proto/jr/history/v1/history.proto)).
Every call is unary and does bounded work.

| RPC | Purpose |
|---|---|
| `PutBuild` | Store one summary (idempotent; `applied = false` when a rule kept the stored one) |
| `DeleteBuild`, `DeleteJob` | Remove a build, or a job with all its builds |
| `RenameJob` | Move a job's builds to its new full name; `FAILED_PRECONDITION` if the target has builds; safe to retry |
| `SetJobIndexed`, `GetJob` | The "index is complete" flag, and the job's size |
| `GetBuild` | One summary |
| `ListBuilds` | A job's builds, newest number first, filtered, paged by `older_than`; may return a short page with a next cursor when the scan budget is spent |
| `SearchBuilds` | Builds of the named jobs, newest timestamp first, filtered, paged by cursor; `too_broad` instead of a partial answer |
| `IsReady` | Storage answers and the service is not stopping |

Errors: invalid input is `INVALID_ARGUMENT`, a storage timeout `DEADLINE_EXCEEDED`, other
storage failures `UNAVAILABLE`, a corrupt record `DATA_LOSS`, an unknown record format `INTERNAL`.
The port also serves `grpc.health.v1.Health` and `jr.common.v1.InfoService`.

## Storage

The index lives in a `jr_storage::BlobStore`, like every other `jr-` service: a local directory
today, any object store through the `object-store` feature. For each job:

```text
hist/v1/<hh>/<sha256(full name)>/head          job name, indexed flag, per-chunk bounds
hist/v1/<hh>/<sha256(full name)>/c/<index>     up to 128 builds: numbers index*128+1 ..= index*128+128
```

Job names never become paths (any Unicode name is safe), and each record repeats the job name so
a read checks it belongs to its key. Records are versioned protobuf (`format_version = 1`) and
the bytes and keys are pinned by tests (rule R9). The head keeps, per chunk, the lowest and
highest build number and timestamp, so reads skip chunks without loading them. A bounded
least-recently-used cache (`cache_bytes`, 64 MiB by default) holds decoded records.

**Why not SQLite or PostgreSQL.** The workload is append-mostly and keyed by job and number, and
every query in milestone 1 is a scan of one job's newest chunks or a bounded merge over named
jobs. A blob layout serves that with one or two small writes per event, needs no new dependency
(SQLite would add C code to the build), and runs on the same backends as the other services. An
SQL engine becomes worth it when a query needs a secondary index the chunk bounds cannot give;
the [benchmarks](#benchmarks-what-it-must-win) decide that (rule R15). PostgreSQL belongs to step
2 and the native track. See [ADR-0008](../adr/0008-history-derived-read-index.md).

## Failure modes

| Failure | Effect | Handling |
|---|---|---|
| Service down or slow | Copies spill or are abandoned; reads fail | Pages fall back to stock; abandoned copies clear `indexed` for the job; rollback triggers |
| Event lost or delayed | Index differs from `build.xml` | `VERIFY` comparisons detect it; the job is re-backfilled; `PRIMARY` serves only `indexed` jobs |
| `onDeleted` fired but the directory delete failed | The index has dropped a build Jenkins still shows | A mismatch in `VERIFY`; the next backfill re-adds it (the index is never the source of truth) |
| Crash between two storage writes | — | Write order keeps the head's chunk bounds a superset of the content, and an unlisted chunk is never read, so no build is hidden and no deleted build returns (tested for every failure point) |
| Interrupted rename | Old or new name complete, or both | `RenameJob` again finishes it |
| Corrupt or newer-format record | That job's reads fail with `DATA_LOSS` or `INTERNAL` | Never guessed at; delete the job's index and backfill |
| Query too broad | `too_broad = true` | The page asks the user to narrow it; not counted as an error |
| Very long description (over `max_summary_bytes`, 64 KiB by default) | `PutBuild` is refused | The adapter clears `indexed` for that job, which stays on stock |

## Security

- **Jenkins decides permissions** (AGENTS.md rule 3). The adapter checks `Item.READ` on the job
  (as `getItemByFullName` does, which hides jobs in folders the user cannot read) before every
  per-job read. For `SearchBuilds` it names only jobs the user can read; the service returns
  builds of named jobs only, matched by exact name, never by prefix. Tested in
  `search_returns_only_named_jobs`.
- A build's permissions are its job's (`Run.getACL()`), so no per-build check is lost.
- **No sensitive values are stored.** The adapter leaves out sensitive parameters and build
  variables, the same ones stock search skips. Descriptions are stored raw; the adapter renders
  them through the configured `MarkupFormatter`, as stock pages do.
- The index holds the same information as `build.xml` summaries. Its storage needs the same
  protection as `JENKINS_HOME/jobs`.
- The gRPC port has no tokens: mutual TLS keeps every other client out, as for `jr-fingerprints`.
  Plaintext is refused on a non-loopback address unless explicitly allowed.
- Every input is validated (job name length and characters, build numbers, result and status
  names, summary size, number of search values and jobs) and every call's work is bounded.

## Benchmarks: what it must win

No performance number is claimed yet. The stock reference is the
[2.595 baseline](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md),
B5:

| Stock endpoint (B5) | p50 | p99 |
|---|---:|---:|
| Job JSON API, `tree=builds[...]` (`APIJOB`) | 7.5 ms | 10.1 ms |
| Build history widget (`HIST`) | 26.9 ms | 30.3 ms |
| Job page (`JOB`) | 27.7 ms | 33.4 ms |

These stay stock in milestone 1. With the adapter in `SHADOW`, their p50 must stay within the
run-to-run spread the baseline reports (3–11%). The proposed scenarios below are not in the bench
driver yet:

| Scenario (proposed) | Stock path it is measured against | Target |
|---|---|---|
| `HISTQ`: history search with a rare match, job with 5,000 builds, after a restart | `HistoryWidget` with `search=` | p99 below stock `HIST` (30.3 ms) and flat in the number of builds |
| `HISTF`: status filter `FAILURE`, same job | `HistoryWidget` with `status=FAILURE` | as `HISTQ` |
| `TREND`: durations of the last 1,000 builds | `allBuilds` with `tree=allBuilds[number,duration,result]{0,1000}` | p99 below stock `APIJOB` (10.1 ms) |
| `XJOB`: failed builds of the last 7 days across 200 jobs | none in stock (every build loaded) | p99 under 100 ms (estimate); no `too_broad` at default limits |
| `B2` with `SHADOW` | stock `B2` | controller CPU within the baseline spread |

Data: `jr-bench-gen` presets with 5,000 builds per job, which the S preset (50) does not have.

## As built (milestone 1)

Crate `crates/jr-history`
([source](https://github.com/IncepTools/jenkins-rust/tree/main/crates/jr-history)): a library
with a thin binary, configured by
[`config/jr-history.example.toml`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-history.example.toml)
(HTTP on 7450 for `/healthz`, `/readyz`, `/metrics`; gRPC on 7451).

| Part | File |
|---|---|
| Validation and the matching rules | `src/model.rs` |
| Record formats and keys | `src/record.rs` |
| Store, write order, cache, paging, cross-job merge | `src/store.rs` |
| gRPC API, limits, error mapping, metrics | `src/grpc.rs` |
| Health, TLS, binary | `src/health.rs`, `src/tls.rs`, `src/main.rs` |

Limits (all configurable): `max_summary_bytes` 64 KiB, `max_page_size` 1,000 (default 30),
`max_scan_builds` 50,000 builds per call, `max_search_jobs` 2,000, `storage_timeout_secs` 30,
`cache_bytes` 64 MiB.

Metrics: `jr_history_rpc_requests_total`, `jr_history_rpc_errors_total`,
`jr_history_rpc_duration_seconds`, `jr_history_search_too_broad_total`.

Tests: unit tests for every matching rule, record pins and limits; behaviour tests for writes,
paging, the scan budget, the cross-job order and crash safety (every failure point of put,
delete, delete-job and rename); a property test against an in-memory model with a cache small
enough to evict constantly; gRPC tests through the generated client; and a test of the real
binary (start, health, metrics, write, `SIGTERM`). There is no golden-corpus case yet, because
nothing users see changes until the adapter exists.

**Not built:** the adapter, the backfill, the pages, and the proposed bench scenarios.

## Step 2: pluggable build-record storage (needs a JEP)

Propose a core extension point, for example `RunStorage`, that abstracts how
`AbstractLazyLoadRunMap` finds, loads and saves `Run` XML. The default implementation is today's
filesystem code. With `jr-history` as a backend:

- `build.xml` content (opaque XStream XML, compressed) stored in a database,
- the index becomes authoritative for listing and lookup,
- start-up no longer scans build directories.

The JEP and core PR are written in Java. `jr-history` is one consumer of them. Milestone 1's
`VERIFY` data (how often the index and `build.xml` disagree, and why) is the evidence the JEP
needs.

## Risks

- Plugins that read `build.xml` or the builds directory directly (step 2 only). PCT plus a code
  search across `jenkinsci` will list them before the JEP. Not done yet.
- `Run` objects are mutable and saved from many places (`Run.save()`); some changes may not go
  through `save()`. `VERIFY` measures how often the index misses one.
- The cross-job page gives users a capability stock does not have. It must not reveal more than
  they can already open job by job, which the job-name rule above ensures.

## Open questions for the owner

1. May the adapter use the Beta `HistoricalBuild` API to feed the **stock** history widget from
   the index? It would speed up `HIST`, but Beta APIs can change in any release.
2. Which pages first: per-job history search, trends, or the cross-job search?
3. Is a backfill that loads every build once (stock cost, throttled) acceptable on the largest
   controllers, or should the first version index only builds made after installation?
4. Should step 1 data (summaries) ever leave the controller's trust boundary, for example to a
   shared object store? The design assumes the same protection as `JENKINS_HOME`.
