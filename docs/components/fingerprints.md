# `jr-fingerprints`: fingerprint storage

Status: **Service implemented** (Rust crate `crates/jr-fingerprints`, gRPC API
`jr.fingerprints.v1`); Java adapter implemented, stages 1 to 3 ([adapter](#adapter)) · Phase 1 · Order 3

This is the design. To install, configure, run and troubleshoot it, see the [operator guide](../user-guide/fingerprints.md).

## Problem

A fingerprint (`hudson.model.Fingerprint`) records which builds produced or used a file, keyed
by its MD5. By default each one is a separate XML file under
`$JENKINS_HOME/fingerprints/<xx>/<yy>/<rest of md5>.xml`. Busy controllers end up with millions
of tiny files, slow cleanup (`FingerprintCleanupThread`), and file-system strain.

## Extension point

**JEP-226 (pluggable fingerprint storage)**, in core:
`jenkins.fingerprints.FingerprintStorage`, configured through `GlobalFingerprintConfiguration`.

```java
public abstract void save(Fingerprint fp) throws IOException;
public abstract @CheckForNull Fingerprint load(String id) throws IOException;
public abstract void delete(String id) throws IOException;
public abstract boolean isReady();
public abstract void iterateAndCleanupFingerprints(TaskListener taskListener);
```

The stock implementation is `jenkins.fingerprints.FileFingerprintStorage`. Study the existing
Redis and PostgreSQL fingerprint storage plugins created for JEP-226 before starting the
adapter (not yet done; see [open questions](#open-questions)).

### Upstream facts (verified)

Checked in the pinned `jenkins/` submodule (commit `579a6e1b5202`). Paths are relative to
`jenkins/`.

| Fact | Where |
|---|---|
| `FingerprintStorage` is `@Restricted(Beta.class)`: an adapter must opt in to Beta APIs (`useBeta`) | `core/src/main/java/jenkins/fingerprints/FingerprintStorage.java` |
| The five abstract methods above, with these exact signatures. `iterateAndCleanupFingerprints` and `cleanFingerprint` are `@since 2.246` | same file |
| `isReady()` is documented as "Returns true if there's some data in the fingerprint database". Its only core caller for the configured storage is `FingerprintMap.isReady()`, which `FingerprintCheckAction` and `ProjectRelationshipAction` use to decide whether to offer their pages | same file; `core/src/main/java/hudson/model/FingerprintMap.java`; `core/src/main/java/jenkins/model/view/` |
| `cleanFingerprint(fp, listener)` (non-abstract) deletes a fingerprint that is not alive and has no facet blocking deletion, otherwise calls `fp.trim()` on the instance from `Jenkins._getFingerprint` | `FingerprintStorage.java` |
| `FingerprintCleanupThread.execute` calls the configured storage's `iterateAndCleanupFingerprints`, then also the file storage's when another storage is configured and the file storage `isReady()` | `core/src/main/java/hudson/model/FingerprintCleanupThread.java` |
| The id is `Fingerprint.getHashString()` = `Util.toHexString(md5sum)`, which uses `HexFormat.of()`: 32 **lowercase** hex characters | `core/src/main/java/hudson/model/Fingerprint.java`; `core/src/main/java/hudson/Util.java` |
| File layout: `fingerprints/` + `id[0..2]` + `/` + `id[2..4]` + `/` + `id[4..]` + `.xml` (the file name drops the first four characters); cleanup only visits two-character directories and files matching `[0-9a-f]{28}\.xml` | `core/src/main/java/jenkins/fingerprints/FileFingerprintStorage.java` |
| `FileFingerprintStorage.isReady()` is `new File(root, "fingerprints").exists()` | same file |
| A `Fingerprint` holds: `timestamp` (`Date`), `original` (`BuildPtr`, nullable: job full name + `int` number), `md5sum`, `fileName`, `usages` (`Hashtable<String, RangeSet>` keyed by job full name), and persisted facets (`PersistedList<FingerprintFacet>`) | `Fingerprint.java` |
| `Range` is `[start, end)` of `int`, immutable, constructor asserts `start < end`. `RangeSet` is a mutable list of ranges, kept sorted by `add(int)` and `add(RangeSet)` | `Fingerprint.java` (`Range`, `RangeSet`) |
| `RangeSet.fromString` (used when reading the compact XML form) does not sort or merge: `"1,2"` gives `[1,2),[2,3)`, `"5,1"` gives an unsorted list | `Fingerprint.java` (`RangeSet.fromString`) |
| `RangeSet.ConverterImpl.serialize` writes `1-3,5` for builds 1, 2, 3, 5 (inclusive `M-N`) | `Fingerprint.java` |
| `Fingerprint.load(id)`: if the configured (non-file) storage returns null and the file storage is ready, the file record is loaded, saved to the configured storage and deleted from disk: **lazy migration is built into core** | `Fingerprint.java` (`load`) |
| `Fingerprint.save()` and `Fingerprint.delete(id)` also delete the file copy when another storage is configured and the file storage is ready | `Fingerprint.java` (`save`, `delete`) |
| With no persisted facets, `FileFingerprintStorage.save` writes a hand-built XML fast path (JENKINS-16301); otherwise XStream through `XmlFile` | `FileFingerprintStorage.java` |
| `FileFingerprintStorage.iterateAndCleanupFingerprints` walks `fingerprints/xx/yy/*.xml` and, per file, reads it (`loadFingerprint`, XStream) and then, unless it deletes it, calls `getFingerprint(fp)` = `Jenkins._getFingerprint(id)` = `FingerprintMap.get(id)`, which reads the record **a second time** through `Fingerprint.load(id)` when core's in-memory map does not hold it. Its private `cleanFingerprint(File, …)` is the stock twin of the public `cleanFingerprint(Fingerprint, …)` | `FileFingerprintStorage.java`; `core/src/main/java/hudson/model/FingerprintMap.java`; `core/src/main/java/hudson/util/KeyedDataStorage.java` |
| What a storage can override for cleanup: `iterateAndCleanupFingerprints` (abstract, public), `cleanFingerprint(Fingerprint, TaskListener)` (public, not final) and `getFingerprint(Fingerprint)` (protected). Core calls only `iterateAndCleanupFingerprints`; the adapter overrides that one and keeps core's `cleanFingerprint` | `FingerprintStorage.java`; `FingerprintCleanupThread.java` |
| `Fingerprint.trim()` saves the record (`Fingerprint.save()` → configured storage `save`) only when it changed something; `cleanFingerprint` deletes through `Fingerprint.delete(id)` → configured storage `delete` | `Fingerprint.java` |

Not verified (no source in this repository): the Redis and PostgreSQL JEP-226 plugins; how
core reacts when `save()` throws during fingerprint recording. The earlier claim that "core
treats fingerprinting as unavailable when `isReady()` is false, so recording is skipped with a
warning" is **not** supported by the code above: `isReady()` only gates the two UI pages, and
`save()` errors propagate as `IOException`. The adapter must handle this
([failure behaviour](#failure-behaviour)).

## Design

- The adapter maps each `FingerprintStorage` method to one gRPC call. It sends the structured
  record (id, timestamp, original build, file name, per-job ranges) and each persisted facet
  serialised with Jenkins' own XStream as opaque bytes, so plugin `FingerprintFacet`s
  round-trip unchanged. Rust never needs to understand plugin facets.
- `jr-fingerprints` stores one versioned protobuf record per fingerprint in a
  `jr_storage::BlobStore` (local disk, or S3/GCS/Azure through `object_store`), sharded like
  Jenkins' files. It stores and returns exactly what it was sent.
- `iterateAndCleanupFingerprints` in the adapter pages through ids with `List`, loads each one
  and calls core's `cleanFingerprint`, which keeps all liveness and facet decisions in Java.

A relational layout (SQLite or PostgreSQL with a `fingerprint_usage` table, so cleanup could
become a set-based query) was the first plan. It is deferred: the blob layout needs no new
dependency, matches the other Phase 1 services, and cleanup still has to call Jenkins to decide
liveness. See [open questions](#open-questions).

## Implemented

### gRPC API

Contract: [`proto/jr/fingerprints/v1/fingerprints.proto`](https://github.com/IncepTools/jenkins-rust/blob/main/proto/jr/fingerprints/v1/fingerprints.proto),
service `jr.fingerprints.v1.FingerprintService`. The port also serves `grpc.health.v1.Health`
(service name `jr.fingerprints.v1.FingerprintService`) and `jr.common.v1.InfoService`.

| RPC | `FingerprintStorage` method | Behaviour |
|---|---|---|
| `Save(fingerprint)` | `save` | Replaces any record with the same id. `INVALID_ARGUMENT` for a bad id or a record above `max_record_bytes` |
| `Load(id)` | `load` | `found = false` when missing. `DATA_LOSS` if the stored record is corrupt or belongs to another id |
| `Delete(id)` | `delete` | Deleting a missing id is not an error |
| `IsReady()` | `isReady` | Live storage check; `ready = false` when storage fails or shutdown has begun. Never an error |
| `List(page_token, page_size)` | `iterateAndCleanupFingerprints` | Ids in ascending order, by continuation token |
| `LoadBatch(ids)` | `load`, for many ids (cleanup, sync) | Results in request order, for a prefix of the ids (at least one); the caller asks again for the rest. A record that can't be read is `failed = true` in its result, not an error of the call. More than `max_batch_ids` ids, or any invalid id: `INVALID_ARGUMENT`. Added 2026-12; an older service answers `UNIMPLEMENTED` |

Record fields: `id`, `timestamp_millis`, `original {job, number}` (unset = none), `file_name`,
`usages [{job, ranges [{start, end}]}]` (end exclusive, in the order sent), `facets [bytes]`.
Build numbers are `int32`, like Java `int`.

Error codes (`status_from`): `INVALID_ARGUMENT` (bad id, missing record, bad page token, too
large), `DEADLINE_EXCEEDED` (storage timeout), `UNAVAILABLE` (storage error), `DATA_LOSS`
(corrupt record), `INTERNAL` (record written by a newer format version).

### Ids and storage layout

- An id must be exactly 32 lowercase hex characters (`FingerprintId::parse`). Anything else
  is rejected at the boundary, so an id can never escape its key.
- Key: `fp/<id[0..2]>/<id[2..4]>/<id>`. Same two-level sharding as Jenkins; the full id is
  kept in the key so listing never has to rebuild it.
- Health probe key: `fp-health-probe` (read only; outside `fp/`).

### Record format

`StoredRecord { format_version: uint32 = 1, fingerprint: jr.fingerprints.v1.Fingerprint }`,
protobuf. The v1 wire message only gains fields, so newer services read older records. A
record with an unknown `format_version` is refused (`INTERNAL`), never guessed at. The encoded
bytes are pinned by a snapshot test (`tests/store.rs`, `record_format_is_pinned`), rule R9.
No compression: records are small.

### Ranges

`RangeSet` (in the library) ports `Fingerprint.Range` and `Fingerprint.RangeSet`: `add(int)`
and `add(RangeSet)` step for step, `includes`, and `ConverterImpl.serialize`
(`to_jenkins_string`). Property tests check them against a set-of-numbers model: on canonical
input, `add` and `add_set` give the canonical union, and `add_set` equals repeated `add`.
Non-canonical input is kept as Jenkins keeps it. One deliberate difference: adding build
`Integer.MAX_VALUE` is an error (Jenkins overflows into a negative end). The service itself
does not rewrite ranges; this is for future server-side updates and import.

### Pagination

`List` walks the 256 first-level shards (`fp/00` … `fp/ff`) in order, one storage `list` per
shard, at most `max_shards_per_list` shards per call. The token is the last id covered (opaque
to callers). Because the position is an id, not an offset, saves and deletes during an
iteration (cleanup deletes as it goes) never make it skip or repeat another id. A page can be
short or empty and still have a next token. Tested by a property test over random ids, page
sizes and shard caps, and by a delete-while-iterating test.

### Limits and timeouts

| Key | Default | Meaning |
|---|---|---|
| `max_record_bytes` | 4 MiB | Largest encoded record; the gRPC decode limit is this plus 64 KiB |
| `default_page_size` / `max_page_size` | 1000 / 10000 | `List` page size for 0 / cap |
| `max_shards_per_list` | 32 | Storage `list` calls per `List` |
| `max_batch_ids` | 1000 | Ids one `LoadBatch` request may name |
| `max_batch_bytes` | 4 MiB | Records in one `LoadBatch` response stay under this; one record up to `max_record_bytes` always fits |
| `batch_read_concurrency` | 16 | Storage reads one `LoadBatch` call runs at the same time (in request order) |
| `storage_timeout_secs` | 30 | Each storage operation |
| `grpc_max_concurrent_streams` | 256 | Calls in flight per connection |
| `shutdown_grace_secs` | 30 | Running calls after `SIGTERM` |
| `health_check_interval_secs` | 5 | Storage probe for `/readyz` and gRPC health |

Ports: HTTP `7430` (`/healthz`, `/readyz`, `/metrics`), gRPC `7431`. All keys:
[`config/jr-fingerprints.example.toml`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-fingerprints.example.toml).

### Metrics

`jr_fingerprints_rpc_requests_total{method}`, `jr_fingerprints_rpc_errors_total{method,code}`,
`jr_fingerprints_rpc_duration_seconds{method}`; `method` is `save`, `load`, `delete`, `is_ready`,
`list` or `load_batch`. No ids or job names in labels.

### Security note: no write tokens

Unlike `jr-logd`, there are no write tokens. The only caller is the controller's adapter;
agents never call this service. Access control is therefore the transport: in production set
`[tls] cert_file`, `key_file` **and** `client_ca_file` (mutual TLS), so only a client with a
certificate from that CA, the controller, can connect. Plaintext is refused on non-loopback
addresses unless `allow_plaintext = true`; TLS without `client_ca_file` starts with a loud
warning, because then any client that reaches the port can read, overwrite and delete
fingerprints. Jenkins decides permissions before the adapter calls (AGENTS.md rule 3).
Fingerprint ids and job names are not secrets but are kept out of metric labels and spans.

### Tests

`crates/jr-fingerprints/tests/`: `id.rs` (validation, key layout, property tests),
`store.rs` (round trip on memory and local disk, byte-exact facets, size limit, corrupt and
foreign records, pinned format, pagination property test, delete while iterating),
`ranges.rs` (Jenkins examples and model property tests), `grpc.rs` (end to end over
`127.0.0.1:0`; `LoadBatch` against `Load`, its id limit, byte budget and resume, and an
unreadable record reported per id), `binary.rs` (real binary: start, `/readyz`, `/metrics`, gRPC, `SIGTERM`, bad
configs).

### Known limits

- `LocalFsStore::list` walks the whole data directory and filters by prefix, so each shard
  listing costs O(all records) on local disk. Full cleanup iteration is 256 such walks. Object
  stores list by prefix natively. Fix belongs in `jr-storage`.
- One storage `list` returns a whole first-level shard (1/256 of all ids) in memory.
- No import or export command yet ([architecture §3.8](../03-architecture.md#38-data-ownership-and-migration)).
  Core's lazy migration in `Fingerprint.load` covers reads, but not cleanup of records never
  loaded.

## Adapter

Plugin [`java-adapters/jr-fingerprints-adapter`](https://github.com/IncepTools/jenkins-rust/tree/main/java-adapters/jr-fingerprints-adapter),
package `io.github.jenkinsrust.fingerprints`, built on `jr-common-adapter` (channel, TLS and
mutual TLS, loopback-only plaintext, health and `GetInfo` probe, `MigrationLadder`,
`RollbackGuard`, settings base class, monitor base class). **Off by default.**

### Why the stages work differently here

Core decides what happens around a configured storage (see [upstream facts](#upstream-facts-verified)):
when any storage other than the file storage is configured, `Fingerprint.save()` and
`Fingerprint.delete(id)` delete the stock file afterwards, and `Fingerprint.load(id)` moves a
stock file into the configured storage. So a "`FingerprintStorage` wrapper that writes to both"
([migration plan §10.4](../10-migration-plan.md#104-per-component-migration-notes)) can't keep a
stock copy: core deletes it right after every save. The adapter therefore keeps the stock storage
configured for stages 1 and 2, and only becomes the configured storage in stage 3, when an
administrator selects it.

| Stage (`mode`) | Configured storage | Writes | Reads | Comparison |
|---|---|---|---|---|
| Off (default) | stock file storage | stock | stock | none; no gRPC call |
| `SHADOW` | stock file storage | stock; every stock save copied in the background (`SaveableListener`), then read back | stock | each copy read back and compared; the daily sync copies missing records and deletes copies whose stock file is gone |
| `VERIFY` | stock file storage | as `SHADOW` | stock | as `SHADOW`, and each sync compares every stock fingerprint with its copy; a difference is a mismatch |
| `PRIMARY`, storage not selected | stock file storage | as `VERIFY` | stock | as `VERIFY` |
| `PRIMARY`, `JrFingerprintStorage` selected | jr-fingerprints | jr-fingerprints (core deletes the stock file) | jr-fingerprints; a record that still has a stock file is moved in by core; stock file served while jr-fingerprints is down | none |

Selecting the storage is core's own setting: **Manage Jenkins → System → Fingerprints**, or
JCasC `unclassified: fingerprints: storage: jrFingerprintStorage`. The adapter never changes it.

### Behaviour once selected

- `load(id)`: if a stock file still exists and jr-fingerprints is up, the adapter answers "not
  found", so core loads the stock file, saves it to jr-fingerprints and deletes the file. The
  stock file always wins over an older shadow copy: every save since the switch deleted it. If
  jr-fingerprints is down or the adapter is off, the stock file is served instead. Otherwise the
  record comes from jr-fingerprints; a failed call is an `IOException`, never "not found", because
  "not found" would make Jenkins start a new fingerprint and lose its history (AGENTS.md rule 5).
- `save` and `delete`: a failed call is an `IOException`. There is no fallback write: core would
  delete the stock copy right after it.
- `isReady()`: cached health or stock files present; never a network call (core calls it while
  rendering pages).
- `iterateAndCleanupFingerprints`: pages through `List`, reads the records of each page with
  `LoadBatch`, then per id does what core does for any storage: `Fingerprint.load(id)` and core's
  `cleanFingerprint`, so liveness, trimming and facet decisions stay in Jenkins. See
  [cleanup](#cleanup-one-call-per-page). Core's cleanup thread still runs the stock storage's
  cleanup too while stock files exist.
- Selected while the adapter is off, or while the mode is not `PRIMARY`: the administrative
  monitor says so. jr-fingerprints stays authoritative, because it holds the only copy of
  migrated fingerprints.

### Cleanup: one call per page

Before 2026-12 the cleanup made one blocking `Load` per record, and usually two: core's
`cleanFingerprint` reads the record again through `Jenkins._getFingerprint` when its in-memory map
does not hold it ([upstream facts](#upstream-facts-verified)). In the S comparison on Jenkins 2.595
that made the cleanup of 10,800 records take 39.3 s against 12.5 s for stock files, with the
controller's CPU nearly doubled (`bench/reports/2026-12-20-stock-vs-migrated-s.md`, B7).

Now, per `List` page:

1. **One `LoadBatch`** (`BatchReader`) reads the page's records, at most 256 ids per call. If the
   service answers a prefix (its byte budget), the rest is asked for again. At most one response
   is held in memory.
2. **Per id, core's own path.** The adapter calls `Fingerprint.load(id)` and core's
   `cleanFingerprint`. Both of core's loads of that id reach `JrFingerprintStorage.load`, which
   answers from the batch (`ScanCache`) instead of calling `Load`. The record is decoded each time,
   as the stock storage parses its file each time, so core gets fresh objects exactly as before.
   Deletes and trims go through core (`Fingerprint.delete`, `Fingerprint.trim` → `save`) as before.

What keeps it safe:

| Risk | Guard |
|---|---|
| A record changed after the batch read it (a build recorded a usage during the scan) | While a scan runs, every `save` and `delete` through the storage is numbered when its call ends. A batch record is served only if no write of its id ended after the batch call started; otherwise the load goes to `Load`. Test: `saveAfterTheBatchReadIsNotOverwrittenByTheStaleCopy` |
| Other threads | Only the cleanup thread sees batch records, and only for the id it is processing |
| Service older than `LoadBatch`, or a smaller `max_batch_ids` | `UNIMPLEMENTED` / `INVALID_ARGUMENT`: the rest of the run reads one record per call, as before, and the cleanup log says so |
| Deadline or outage mid-scan | The rest of the run reads one record per call. Nothing is deleted or saved on the strength of a batch alone: a delete or trim happens only through core, and fails as an `IOException` if the service is down (logged `Failed to process <id>`, the record is left) |
| A record the service can't read | Its result is `failed`; that id is loaded with `Load`, which reports the same error as before |

`LoadBatch` is not recorded for the [service triggers](#rollback-and-monitor): an older service
answers it `UNIMPLEMENTED`, which the triggers would take as a version mismatch and roll back for,
and its time grows with the number of records. The per-record calls the adapter falls back to are
recorded as usual. The sync's comparison (stock storage configured) reads the
jr-fingerprints records the same way, 1,000 stock files at a time; a difference is always read
again with `Load` before it counts.

Tests (`FingerprintCleanupTest`): the same data cleaned by the stock storage and by
jr-fingerprints gives the same deleted fingerprints, the same trimmed records and the same count,
with no `Load` (`cleanupMatchesTheStockStorageOnTheSameData`, covering a missing job, a job
without builds, builds below the first one, kept builds, an all-kept job, a dead original build, a
blocking and a non-blocking facet); 600 records in pages of 100 take 6 `LoadBatch` calls and no
`Load`; odd page, request and answer sizes process every id exactly once; refused batch size, a
service without `LoadBatch`, a deadline mid-scan, an outage mid-scan and an unreadable record all
end with the stock result or with the record left untouched; the sync compares 30 files with one
`LoadBatch`.

#### Local measurement (not a benchmark report)

**Local numbers, labelled as such:** a developer laptop (Apple silicon, 10 cores, Docker Desktop),
2026-12-23, not the benchmark VM. `FingerprintCleanupBenchmark` (run only when its system
properties are set) cleans 10,000 records per side in the B7 shape: every record points at an
existing build, so each is loaded, trimmed to no change and kept. Controller: `JenkinsRule` on JDK
21 in a Maven container. Service: the release build of `jr-fingerprints` at `bca0290`, plaintext
on loopback in its own container (the controller container shares its network namespace), data on
`tmpfs`. Each side has its own fresh ids. Run 1 finds core's in-memory fingerprint map cold for
that set (core reads every record twice); later runs find it warm (once). Time is the wall clock of
`iterateAndCleanupFingerprints`; CPU is the whole controller JVM's process CPU over that interval.
The stock side runs first, so its run 1 also pays for JIT warm-up. Page cache not dropped.

| Side | Run 1: time / CPU | Runs 2–6, median: time / CPU | `Load` calls per run | `LoadBatch` calls per run |
|---|---|---|---|---|
| Stock files | 4.72 s / 2.06 s | 1.47 s / 0.76 s | 0 | 0 |
| jr-fingerprints, one `Load` per load (before) | 5.83 s / 3.47 s | 2.32 s / 1.52 s | 20,000 (run 1), 10,000 | 0 |
| jr-fingerprints, `LoadBatch` (now) | 1.53 s / 1.07 s | 0.87 s / 0.52 s | 0 | 40 |

Ranges over runs 2–6: stock 1.23–1.99 s, before 2.25–2.33 s, now 0.87–0.99 s. The 20,000 `Load`
calls of a cold run confirm that core reads each record twice. A first, shorter run of the same
benchmark (3 runs per side) during heavy load from other builds on the same laptop was noisier:
now 1.38 and 1.85 s against stock 1.34 and 1.47 s in runs 2 and 3, with 0.87 and 1.32 s of CPU
against 0.78 and 0.79 s. So on this laptop the batched cleanup is about as fast as stock files or
faster, and uses about as much controller CPU or less. It was not run on the benchmark VM.
The B7 numbers in the comparison report are for the code before this change; a re-run there is
still needed.

To repeat it, start `jr-fingerprints` and run, from `java-adapters/`, where the controller can
reach both of its ports: `mvn -pl jr-fingerprints-adapter -am verify -Dtest=FingerprintCleanupBenchmark
-Dsurefire.failIfNoSpecifiedTests=false -Djr.cleanupBench.grpc=127.0.0.1:7431
-Djr.cleanupBench.http=127.0.0.1:7430 -Djr.cleanupBench.runs=6`. The table is written to
`jr-fingerprints-adapter/target/cleanup-bench.txt`.

### Record mapping

Only public core API and core's own XStream (`Fingerprint.getXStream()`):

- To a record: id, timestamp, file name, original build (read as SYSTEM, because
  `getOriginal()` hides it from users who can't see the job), usages sorted by job name (core's
  `Hashtable` order is not stable), ranges as `[start, end)`, and each persisted facet serialised
  on its own by core's XStream as opaque bytes. A subclass of `Fingerprint` is refused
  (`IOException`) rather than losing its extra fields.
- From a record: the adapter writes the XML the stock storage writes (`DateConverter` timestamp,
  `original`, `md5sum`, `fileName`, compact `1-3,5` ranges, then the facet elements) and reads it
  with core's XStream, as the stock storage reads its files. Plugin facets, the class filter and
  converters behave exactly as for stock files, and ranges come back exactly as the stock storage
  would return them. Tested: core's XStream output of a fingerprint with original build, odd job
  and file names, non-canonical ranges and plugin facets is identical before and after the round
  trip, and identical to the stock file read back.

### Sync job (backfill and one-shot migration)

`FingerprintSyncWork` runs once a day while the adapter is on; **Sync now** on the settings page
starts one run. Never two at once.

- Stock storage configured: walks `fingerprints/xx/yy/<28 hex>.xml` read-only, loads each through
  the stock storage, copies missing records, re-checks then re-copies different ones (counted as
  mismatches from `VERIFY` up), and deletes copies whose stock file is gone. The stock storage
  fires no event on delete, so this is how deletes reach jr-fingerprints. Loading a stock file
  through the stock storage deletes it if it is empty or malformed XML: that is the stock
  storage's own behaviour, which its daily cleanup applies anyway.
- `JrFingerprintStorage` selected: loads every remaining stock file through core
  (`Fingerprint.load`), which moves it into jr-fingerprints and deletes the file. Core's stock
  cleanup does the same for live fingerprints at its next daily run; this makes it happen now.

**A run needs jr-fingerprints up, and waits for the first probe.** Before it reads any file, a
run checks the adapter's health. If no probe of the configured address has finished yet (the
health is `UNKNOWN`, as in the first seconds after Jenkins starts), the run waits for one probe:
two calls, each with the configured deadline, so **at most twice the deadline** (default 10 s).
The run is on its own thread (a timer thread, or the periodic work's), holds no Jenkins lock, and
does not delay startup. If the service is then `DOWN` or `INCOMPATIBLE` the run does nothing: the
stock storage stays the truth, **Last sync** says `stopped: not run, jr-fingerprints is not up
(...)`, the system log has a warning, and the next run (daily, or **Sync now**) tries again. A
known `DOWN` is not probed again by the run; the 30 s health probe updates it. If the service goes
down during a migration run, each file left in place is counted as `skipped`, and a warning in the
log gives the count.

Before 2026-12 the run did not wait: in the S benchmark on Jenkins 2.595 a run right after
startup saw `UNKNOWN`, every `Fingerprint.load` served the stock file, and all 10,800 files were
counted as `skipped` with no other sign; only a manual **Sync now** migrated them. The shared
startup probe ([jr-logd](logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback)) now
also answers before builds start, so per-call decisions (`load`, `isReady`, the shadow copy) see a
real health too. Tests: `syncBeforeTheFirstProbeWaitsForItAndMigrates`,
`syncWhileDownIsSkippedVisiblyAndTheNextOneMigrates`.

### Rollback and monitor

Same rule and settings as `jr-logd` (`autoRollback`, `mismatchThresholdPercent` default 0,
`incompleteThresholdPercent` default 1, `minCopiesForRates` default 20): past a threshold the
adapter drops one stage and `FingerprintsMigrationMonitor` shows in **Manage Jenkins** with
**Reset after review**. Events: copy verified, copy read back different (mismatch), copy failed
or dropped because the queue (10,000 ids) was full (incomplete), sync comparison equal or
different. Saves while jr-fingerprints is down at the last probe are skipped, not counted (the
next sync catches up). **Exception:** once `JrFingerprintStorage` is selected the stage is not
dropped automatically (there is no stock copy left to fall back to); only the monitor shows.

The service triggers of §10.3 use the same path and the same exception: a service error rate
above 1 % over 5 minutes (or every call failing for 5 minutes, which the 30 s health probe alone
shows when jr-fingerprints is down), a p99 latency of `Save`, `Load`, `Delete`, `IsReady` and
`List` above 2 × the latency budget over 15 minutes, and a version mismatch. Before
`jrFingerprintStorage` is selected the stock files are the source of truth, so a drop loses
nothing; after, no trigger drops the stage. Settings and defaults: [§10.3 as built](../10-migration-plan.md#automatic-rollback-triggers).

### Configuration

`unclassified: jrFingerprints:` with the common keys (`enabled`, `address`, `deadlineSeconds`,
`tlsEnabled`, `tlsServerCaCertificate`, `tlsClientCredentialsId`, `allowPlaintext`) and `mode`,
`autoRollback`, `mismatchThresholdPercent`, `incompleteThresholdPercent`, `minCopiesForRates`, and
the service trigger keys `errorRateThresholdPercent`, `errorRateWindowMinutes`,
`latencyBudgetMillis`, `latencyBudgetMultiplier`, `latencyWindowMinutes`,
`minCallsForServiceRates`.
Saved as `io.github.jenkinsrust.fingerprints.JrFingerprintsConfiguration.xml`; the selected
storage is saved by core as `class="io.github.jenkinsrust.fingerprints.JrFingerprintStorage"`.
These names never change. Production: TLS with a client certificate (mutual TLS), because the
service has no write tokens ([security note](#security-note-no-write-tokens)).

### Adapter limits and open decisions

- **No way back from stage 3 yet.** Selecting the file storage again after the switch would hide
  every fingerprint core already moved. An export command (records back to stock files) is
  needed first ([architecture §3.8](../03-architecture.md#38-data-ownership-and-migration)).
- `save` in stage 3 fails the caller (for example fingerprint recording in a build) when
  jr-fingerprints is down. Whether core should log and continue instead is not the adapter's
  choice ([failure behaviour](#failure-behaviour)).
- Stage 2 compares in the daily sync, not on every read: with the stock storage configured,
  core offers no read hook. A read-path comparison would need the storage to be configured,
  which deletes the stock copy.
- `SaveableListener` is not fired by the adapter's own `save` (core leaves it to each storage;
  there is no `XmlFile` to pass). Same as other non-file storages.
- Every record is a full save over the network; an `AddUsage` call is still an open question.
- Saves and deletes made by the cleanup (trimmed or dead records) are still one call each: they
  happen inside core's `trim()` and `Fingerprint.delete`. In the benchmark shape nothing changes,
  so there are none; a deletion-heavy cleanup has not been measured.
- The shadow copier (stages 1 and 2) still makes a `Save` and a read-back `Load` per stock save,
  and the stage 3 migration one `Save` per stock file (core's lazy migration in
  `Fingerprint.load`). Both run once per save or once per file, not on every scan.
- Calls carry no `traceparent`: `FingerprintStorage` methods are not given the build.

## Security review

Date: 2026-12-20. Scope: the service (`crates/jr-fingerprints`) and the adapter
(`java-adapters/jr-fingerprints-adapter`, with the parts of `jr-common-adapter` it uses), against
the [security checklist](../08-security.md#85-security-review-checklist-per-component), following
the [jr-logd review](logd.md#security-review).

| Item | Status | Notes |
|---|---|---|
| Every read path checks Jenkins permissions in the adapter | Pass (adapter); **Gap (deployment)** (service) | The adapter adds no page of its own: `/fingerprint/<md5>/` and the fingerprint API keep core's checks, and reach the adapter through `FingerprintStorage`. "Sync now" is `@POST` with `Jenkins.ADMINISTER`, as are the configuration checks; the monitor's reset is `@RequirePOST` with `ADMINISTER`; views escape by default. The service has no tokens: every method is protected only by mutual TLS ([security note](#security-note-no-write-tokens)) |
| Every write path uses a scoped, expiring token | Not applicable (by design) | Only the controller calls the service; agents never do. Mutual TLS is the access control |
| No secret or credential in service logs or metrics labels | Pass | Fingerprints hold no secrets. Labels are `method` and `code`; ids and job names are not in labels or span fields |
| Input size limits on every endpoint | Pass | 4 MiB per record (decode limit plus 64 KiB), page size and shards per `List` capped, page tokens must be ids; the adapter's inbound limit is 8 MiB |
| Path and key validation for storage keys | Pass | Ids must be exactly 32 lowercase hex characters, checked by the service (`FingerprintId::parse`) and by the adapter before it builds a stock file path |
| TLS reviewed; insecure modes need an explicit flag | Pass | Plaintext only on loopback or with `allow_plaintext = true`; TLS without `client_ca_file` starts with a warning |
| `cargo deny` and `cargo audit` clean; Maven check clean | Pass (CI) | No new dependencies |
| Fuzz target for every parser | **Open** | `FingerprintId::parse` and the record decoder have unit and property tests but no `cargo fuzz` target yet |

Findings:

| # | Severity | Finding | Status |
|---|---|---|---|
| 1 | High if misconfigured | **Without mutual TLS, anyone who reaches the port owns the fingerprint records.** They can read, overwrite and delete them, and in stage 3 a crafted `Save` puts XML of their choice (job names, ranges, facet elements) into what the controller parses with `Fingerprint.getXStream()` (`FingerprintRecords.decode`). Core's XStream class filter still applies, as it does to files under `fingerprints/`, so this is the same power as write access to that directory | **Gap (deployment):** production needs `client_ca_file`. The service refuses plaintext on non-loopback addresses and warns for TLS without client certificates. Whether that warning should refuse to start is an [open question](#open-questions) |
| 2 | Low | Storage errors reach the caller in the gRPC status (for example the storage key and an I/O error). The only caller is the controller | Accepted |

Checked and not an issue:

- **Record decoding in the adapter.** The XML is built with the job and file names escaped and the
  id checked as hex; facets must be XML elements without a declaration; the decoded fingerprint
  must be a plain `hudson.model.Fingerprint` with the requested id. A record that breaks any of
  this is an `IOException`, not a partial fingerprint.
- **Stock file paths.** The sync job and the storage only build `fingerprints/<xx>/<yy>/<rest>.xml`
  from validated ids, and the stock walk accepts only names of the stock layout.
- **Resource use in the adapter.** The shadow copy queue holds at most 10 000 records; a full
  queue counts the copy as incomplete instead of blocking a build. Every call has a deadline.

## Compatibility

- `/fingerprint/<md5>/` pages and `Fingerprint` API calls return the same data, as long as the
  adapter rebuilds the `Fingerprint` from the stored record exactly (adapter work).
- An import command reads the existing `fingerprints/` tree. An export command writes it back.
  Neither exists yet.

## Failure behaviour

- `IsReady` returns `ready = false` when storage is down or the service is shutting down. In
  core this only hides the fingerprint-check and project-relationship pages (see upstream facts).
- `save`, `load` and `delete` failures reach Jenkins as `IOException` from the adapter. What
  the adapter does then (fail the step, or log and continue) is an adapter decision, not yet
  made; it must follow [architecture §3.7](../03-architecture.md#37-failure-modes).

## Open questions

- Is the gain large enough on its own, or should this ship together with `jr-history`'s database?
- Blob records versus the relational layout: does a set-based cleanup query justify a database
  dependency? Measure cleanup time on the Phase 0 data set first (R15).
- Should the service offer an `AddUsage(id, job, build)` call using `RangeSet`, so recording a
  use does not need a load and a full save over the network?
- Should `List` return the job names per id, so cleanup can skip loading fingerprints whose
  jobs all exist?
- Should TLS without `client_ca_file` refuse to start instead of warning?
