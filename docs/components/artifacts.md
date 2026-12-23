# `jr-artifacts`: artifact storage

Status: **Service implemented** (`crates/jr-artifacts`, gRPC API `jr.artifacts.v1`); Java adapter implemented (stages 1 to 3, automatic rollback) · Phase 1 · Order 2

This is the design. To install, configure, run and troubleshoot it, see the [operator guide](../user-guide/artifacts.md).

## Problem

With the default `ArtifactManager`, `archiveArtifacts` copies files from the agent workspace
**through the controller** into `builds/<n>/archive/`. Downloads are served by the controller too.
Large artifacts mean controller network traffic, disk use, and heap pressure.

## Extension point

**JEP-202 (external artifact storage)**, in core:

- `jenkins.model.ArtifactManagerFactory` (configured globally in `ArtifactManagerConfiguration`)
- `jenkins.model.ArtifactManager`:
  - `archive(FilePath workspace, Launcher, BuildListener, Map<String,String> artifacts)`
  - `root()`: returns a `jenkins.util.VirtualFile` for browsing and downloading
  - `delete()`, `onLoad(Run)`

Reference implementation to study: `artifact-manager-s3`, which also gives `stash`/`unstash`
support through `workflow-api`'s `StashManager`.

## Design

```
agent ─── archive() runs a MasterToSlaveFileCallable on the agent ──┐
                                                                    │ upload directly with
                                                                    │ signed URLs / token
controller adapter: permission check, asks jr-artifacts for         ▼
signed upload targets, records the artifact list in the build ──► jr-artifacts ──► object store
                                                                    ▲
browser: /job/x/42/artifact/foo.zip → adapter VirtualFile ──────────┘ 302 redirect to signed
                                                                       download URL (or proxied)
```

- **Control plane (gRPC):** `PrepareUpload(build, paths[]) → targets[]`,
  `Commit(build, manifest)`, `List(build, prefix)`, `Stat`, `PrepareDownload`, `Delete(build)`.
- **Data plane:** if the backend is S3/GCS/Azure, agents upload straight to the backend with
  presigned URLs and `jr-artifacts` only signs. For local or NFS backends, `jr-artifacts` serves
  the bytes itself over HTTP with range support.
- **Deduplication (optional, later):** content-addressed storage keyed by SHA-256, with the
  per-build manifest mapping paths to hashes. Saves space when builds re-archive the same files.

## Implemented

The service side exists in [`crates/jr-artifacts`](https://github.com/IncepTools/jenkins-rust/tree/main/crates/jr-artifacts) (library and
binary), with the contract in
[`proto/jr/artifacts/v1/artifacts.proto`](https://github.com/IncepTools/jenkins-rust/blob/main/proto/jr/artifacts/v1/artifacts.proto). It follows
the `jr-logd` pattern: one gRPC port (default `7421`) that also serves `grpc.health.v1.Health` and
`jr.common.v1.InfoService`, an HTTP port (default `7420`) with `/healthz`, `/readyz` and
`/metrics`, TLS or mutual TLS, a TOML config
([`config/jr-artifacts.example.toml`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-artifacts.example.toml)) and graceful
shutdown. The Java adapter is described in [Java adapter](#java-adapter-implemented-stages-1-to-3-automatic-rollback).

This first version differs from the design above in one way: **bytes flow through the
service.** Agents stream files to `jr-artifacts` over gRPC, and downloads stream back the same
way. Presigned URLs straight to the object store, and deduplication, are later steps.

### API (`jr.artifacts.v1.ArtifactService`)

| RPC | Caller | JEP-202 use | What it does |
|---|---|---|---|
| `BeginArchive(build)` | adapter | `archive()` | Returns a write token for one build (HMAC-SHA256, 15 min by default) and the size limits. Creates nothing |
| `Upload(stream)` | agent | `archive()` | One file per stream: a header (token, relative path), data messages (≤ 1 MiB each), an optional SHA-256 to check. Returns an upload id, the size and the SHA-256 |
| `Commit(build, upload_ids[])` | adapter | `archive()` | Adds the uploads to the build's manifest in one atomic write. A file at the same path is replaced. Committing twice is not an error |
| `List(build, dir, page_token, limit, recursive)` | adapter | `VirtualFile.list()`, `Run.getArtifacts()` | Direct children of a directory (files and implied directories) or, with `recursive`, every file below it; sorted, paged (≤ 1000 per page) |
| `Stat(build, path)` | adapter | `VirtualFile.isFile()`/`isDirectory()`/`length()` | File, directory or nothing, with size and SHA-256. `archived = false` means the build has no manifest, so the adapter uses stock storage |
| `Read(build, path, offset, limit)` | adapter | `VirtualFile.open()`, ranged downloads | Streams the bytes (≤ 1 MiB per message). Every chunk is checked against its SHA-256 first; a mismatch ends the stream with `DATA_LOSS` |
| `Delete(build)` | adapter | `delete()` | Removes everything of the build, committed or not |

**Why upload-then-commit, and not one stream per `archive()` call?** `archive()` may run
several times for one build, and agents send files in parallel. A per-file stream keeps each
upload small and retryable. The single `Commit` gives the all-or-nothing visibility that stock
Jenkins has when `archive()` returns: no reader ever sees half of an archive step.

**No copy RPC.** `ArtifactManager.onLoad(Run)` only binds the manager to a loaded build; it
copies nothing (upstream javadoc: `core/src/main/java/jenkins/model/ArtifactManager.java`). Plugins that copy artifacts (`copyArtifacts`) read through `VirtualFile`, which
`List` and `Read` serve. A server-side copy can be added later without breaking v1.

**Who may call what.** Jenkins decides permissions ([AGENTS.md rule 3](https://github.com/IncepTools/jenkins-rust/blob/main/AGENTS.md)). Only
`Upload` is a data-plane call, and it is bound by its token to one build: the upload is stored
under the token's build, so it can only be committed there. With mutual TLS and
`upload_without_client_cert = true`, every other call needs a client certificate.

### Storage layout

```text
artifacts/<hex(job full name)>/<build number>/manifest.json
artifacts/<hex(job full name)>/<build number>/uploads/<upload id>/meta.json
artifacts/<hex(job full name)>/<build number>/uploads/<upload id>/c-000000   (4 MiB chunks)
```

- **Paths are validated at the boundary.** An artifact path is relative and `/`-separated. It is
  rejected if it is empty, starts or ends with `/`, has an empty, `.` or `..` segment, contains
  `\` or a control character, starts with a drive (`C:`), has a segment over 255 bytes or is over
  4096 bytes. Paths live only inside the manifest; stored keys use the server's upload ids, so a
  path never becomes a storage key. Job names are hex-encoded, as in `jr-logd`.
- **Content hashes.** Each chunk and each whole file has a SHA-256. `meta.json` lists the chunk
  hashes; the manifest records each file's size and SHA-256. Hashing runs off the async runtime,
  with `ring`'s SHA-256 (see [Read path performance](#read-path-performance)).
- **Write order** ([R8](../12-rust-guidelines.md#121-the-top-rules-always-follow-these)): chunks,
  then `meta.json`, then the manifest. Each write is atomic in the store. A crash leaves at most
  invisible uploads, never a manifest that points at missing data. Commits and deletes of one build
  are serialised in the process.
- **Formats are versioned:** `manifest.json` and `meta.json` carry `format: 1`; a test pins the
  manifest's JSON.

### Cleanup of uncommitted uploads

An upload that no `Commit` ever names (an aborted build, a cancelled stream, a controller
restart between `Upload` and `Commit`) is invisible but uses space. A background task, the
**upload collector** (`UploadGc`), deletes such uploads after a time to live (TTL).

| Setting | Default | Meaning |
|---|---|---|
| `upload_gc_ttl_secs` | `86400` (24 h) | An upload must stay uncommitted this long before it is deleted. Raised to `token_ttl_secs` if lower |
| `upload_gc_interval_secs` | `3600` (1 h) | Time between sweeps. `0` turns the collector off |

Both keys are optional, so configuration files written before the collector existed still load.

How a sweep works:

1. List the store in 256 shards (`artifacts/00` … `artifacts/ff`, the first byte of the
   hex-encoded job name), so no single listing holds the whole store.
2. For each build with uploads, read the manifest. Uploads it references are committed and are
   never candidates.
3. The store has no modification times, so the collector keeps its own clock: an upload's age
   starts when a sweep first sees it uncommitted. A restart resets every clock; it can delay a
   deletion but never make one early. At most 100 000 uploads are tracked at once.
4. Once an upload is older than the TTL, take the build's lock (the same lock `Commit` holds),
   read the manifest again, and delete the upload only if it is still unreferenced:
   `meta.json` first, then the chunks.

Safety rules:

- **Committed files are never deleted.** A `Commit` that runs before the delete keeps its
  upload; a `Commit` that runs after it fails with `FAILED_PRECONDITION` (unknown upload), never
  with a manifest that points at deleted data. Because `meta.json` goes first, a delete that
  stops part-way still leaves nothing a `Commit` can reference.
- **When unsure, keep.** A manifest that cannot be read, keys that do not map back exactly to a
  build, and uploads still being written by this process are skipped.
- **Shutdown.** The task stops on the same signal as the servers. A sweep in progress is
  abandoned; every delete is idempotent, and the next start finishes the job after the TTL.

The build lock is per process, like the commit lock. With several replicas, a replica could
delete an upload that another replica is still writing, if that upload is older than the TTL.
Keep the TTL far above the longest upload, or run the collector on one replica only
(`upload_gc_interval_secs = 0` on the others).

### Limits and timeouts

Every value is configurable and bounded: chunk size (4 MiB), largest file (8 GiB), files per
build (100 000), uploads per commit (10 000), concurrent uploads (64; memory is about this times
the chunk size) and reads (256), message sizes (1 MiB), list page (1000). Every storage call has
a timeout (30 s); an idle `Upload` stream fails after 300 s, and a `Read` client that takes
nothing for 300 s is dropped.

### Read path performance

The [2026-12-20 comparison](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/2026-12-20-stock-vs-migrated-s.md) found a 1 MiB
artifact download (B5 ARTGET) through the adapter in `PRIMARY` at p50 61.5 ms and p99 103.6 ms,
against 11.1 ms and 14.4 ms for stock, and the service spending about 13.8 ms of CPU per MiB
served. Measuring the read path on one machine found three causes, all fixed without changing
what is verified:

| Cause | Evidence (local) | Fix |
|---|---|---|
| **Nagle's algorithm on the gRPC port.** tonic ignores its `tcp_nodelay` option for `serve_with_incoming_shutdown`, so accepted connections kept Nagle on. The last small write of an answer waited for the client's delayed TCP acknowledgement, up to 40 ms on Linux | In the comparison, a near-constant p99 step of about 45 ms on the pages read from `jr-logd` and `jr-artifacts`; local before and after below | `jr_common::grpc_incoming` sets `TCP_NODELAY` on every accepted connection. Test `answers_are_not_held_back_by_nagle` |
| **Slow SHA-256.** Every read checks each stored chunk. The portable `sha2` code does not use the CPU's SHA or vector instructions | 1 MiB: `sha2` 1.80 ms, `ring` 0.31 ms. A whole 1 MiB `Read` through tonic: p50 2.54 → 1.12 ms | Hash with `ring` (already linked in for TLS). Same digest: known-answer tests and a comparison with `sha2` pin it |
| **Read windows smaller than chunks.** The adapter read in 1 MiB windows; the service fetches and verifies the whole 4 MiB chunk for every `Read` that touches it, so each chunk was read and hashed four times | A 32 MiB file: 75 ms in 1 MiB windows, 31 ms in 4 MiB windows | The adapter reads in 4 MiB windows that end on multiples of 4 MiB, the default `chunk_bytes`. Test `primaryServesVerifiedBuildsFromJrArtifacts` checks the window ranges after a `skip()` |

Two smaller copies went too: `Read` messages are slices of the verified chunk (`bytes::Bytes`)
instead of a copy each (about 10 % less CPU in the harness), and the adapter keeps a window as the
received protobuf `ByteString`s and copies it once, into the caller's buffer, instead of three
times.

**Integrity is unchanged.** Every `Read` still fetches each stored chunk it touches, checks its
length and SHA-256 before sending any of its bytes, and ends the stream with `DATA_LOSS` on a
mismatch; the adapter then serves the stock file and rolls back
([§8](../08-security.md)). No hash is cached and nothing is verified less often, so there is no
integrity trade-off to document. Tests `corrupted_chunk_ends_read_with_data_loss` and
`stored_chunk_hash_mismatch_detected_on_read` still cover a tampered chunk.

**Local numbers.** These are from one development machine (Apple M-series laptop, Docker Desktop
for Linux), not the benchmark VM; they compare before and after on that machine only.

The service alone (`read_latency` harness, macOS, 1,000 sequential reads after 100 warm-up):

| Build | 1 MiB `Read` p50 | p99 |
|---|---|---|
| Before (`sha2`) | 2.54 ms | 2.80 ms |
| After (`ring`) | 1.12 ms | 1.80 ms |

The whole page, `ReadLatencyBenchTest` (Linux in Docker Desktop, 500 requests per side, the two
sides alternating; each line is one run, and the machine was shared with other builds, so runs
differ from each other):

| Run | Pacing | Stock p50 / p99 | `PRIMARY` p50 / p99 |
|---|---|---|---|
| Before, run 1 | back to back | 5.07 / 34.68 ms | 12.51 / 60.93 ms |
| Before, run 1 | one every 50 ms | 4.16 / 50.98 ms | 10.44 / 81.84 ms |
| Before, run 2 | back to back | 2.08 / 6.29 ms | 5.23 / 46.04 ms |
| Before, run 2 | one every 50 ms | 4.02 / 23.50 ms | 9.49 / 54.99 ms |
| `ring`, `Bytes` and the adapter changes, Nagle still on | back to back | 1.55 / 3.12 ms | 2.68 / 6.61 ms |
| `ring`, `Bytes` and the adapter changes, Nagle still on | one every 50 ms | 5.89 / 11.87 ms | 12.04 / 21.86 ms |
| After, run 1 | back to back | 2.36 / 7.98 ms | 3.68 / 11.13 ms |
| After, run 1 | one every 50 ms | 3.21 / 10.84 ms | 5.22 / 20.19 ms |
| After, run 2 | back to back | 2.46 / 7.33 ms | 4.09 / 11.60 ms |
| After, run 2 | one every 50 ms | 3.46 / 18.02 ms | 5.56 / 15.40 ms |

What this shows, locally: before, `PRIMARY` was about 2.5× stock at p50 and its p99 was
46–82 ms. After, its p99 is 11–20 ms. At one request every 50 ms (the B5 rate) the p99 overlaps
stock's range across the two runs (stock 10.8–18.0 ms, `PRIMARY` 15.4–20.2 ms); back to back it is
still about 1.5× stock's (11.1–11.6 against 7.3–8.0 ms). `PRIMARY` is still about
1.3–2.1 ms slower than stock at p50: the `Stat` and `Read` round trips, and the whole 1 MiB moving
over gRPC before the first byte goes out to the browser. In the one run without the `TCP_NODELAY` fix, the paced p50 was about 6 ms above stock.

The same `Read` with Nagle on and off (`answers_are_not_held_back_by_nagle`, Linux in Docker):
median small `Read` 40.8 ms with Nagle on; the test passes (under 8 ms) with the fix.

**Reproduce.** The service alone (tonic client, in-process server over the local file system):

```sh
cargo test --release -p jr-artifacts --test read_latency -- --ignored --nocapture
```

The whole page (`/job/p/<n>/artifact/a-1.bin` over HTTP, stock archive and jr-artifacts in
`PRIMARY` alternating on one controller, back to back and then one request every 50 ms) is
`ReadLatencyBenchTest` in the adapter. It is skipped unless given a Linux `jr-artifacts` binary:

```sh
docker run --rm -v "$PWD":/src -v jr-m2-artifacts:/root/.m2 -v /path/to/bin:/b \
  -w /src/java-adapters maven:3.9-eclipse-temurin-21 mvn -B -ntp -pl jr-artifacts-adapter -am \
  verify -Dtest=ReadLatencyBenchTest -Dsurefire.failIfNoSpecifiedTests=false \
  -Djr.bench.artifacts.binary=/b/jr-artifacts
```

The VM comparison has not been re-run with these changes.

### Errors

| Error | gRPC code |
|---|---|
| Bad build, path or upload id; sender's SHA-256 does not match | `INVALID_ARGUMENT` |
| Bad, expired or foreign write token | `UNAUTHENTICATED` |
| No such file | `NOT_FOUND` |
| `Commit` names an unknown upload (for example one from another build) | `FAILED_PRECONDITION` |
| A limit is exceeded | `RESOURCE_EXHAUSTED` |
| Stored data does not match its SHA-256, or metadata is inconsistent | `DATA_LOSS` |
| Storage timed out / unreachable | `DEADLINE_EXCEEDED` / `UNAVAILABLE` |

### Metrics

`jr_artifacts_upload_bytes_total`, `jr_artifacts_read_bytes_total`,
`jr_artifacts_active_uploads`, `jr_artifacts_active_reads`,
`jr_artifacts_hash_mismatches_total`, `jr_artifacts_rpc_requests_total{method}`,
`jr_artifacts_rpc_errors_total{method,code}`, and for the upload collector
`jr_artifacts_gc_uploads_reclaimed_total`, `jr_artifacts_gc_bytes_reclaimed_total` (exact for
finished uploads, estimated from the chunk count for unfinished ones) and
`jr_artifacts_gc_errors_total`.

### Not yet done

- Golden corpus cases run against the adapter (the cases exist; no runner drives them yet).
- Presigned upload and download URLs; deduplication; per-job quotas.
- The listing reads the whole manifest. Fine for the default 100 000 files; a listing index
  (see above) is a later optimisation, only if a benchmark shows the need.
- Commits are serialised per build inside one process. Several `jr-artifacts` replicas writing
  the same build need a store-level conditional write first.

## Java adapter (implemented: stages 1 to 3, automatic rollback)

The adapter is the Jenkins plugin [`java-adapters/jr-artifacts-adapter`](https://github.com/IncepTools/jenkins-rust/tree/main/java-adapters/jr-artifacts-adapter).
It implements JEP-202 in core: `ArtifactManagerFactory`, `ArtifactManager` and a `VirtualFile`.
It is **off by default**, and it shares the channel, TLS, health probe, minimum-version check,
trace propagation, connection settings and rollback counting with the other adapters through
[`jr-common-adapter`](https://github.com/IncepTools/jenkins-rust/tree/main/java-adapters/jr-common-adapter).

**Checked against upstream** (`jenkins/` submodule, `core/src/main/java`):
`Run.pickArtifactManager()` asks each factory in `ArtifactManagerConfiguration` in order, while
holding the build's lock, the first time a build archives; the first non-null manager is saved in
`build.xml` and bound again with `onLoad(Run)` when the build loads. Builds that never archive, and
builds that no factory claimed, use `StandardArtifactManager`, which is not saved.
`ArtifactArchiver` calls `build.pickArtifactManager().archive(...)`. `StandardArtifactManager` is
public; its `delete()` and `onLoad()` are `final`, so the adapter wraps it instead of extending it.
Several `VirtualFile` methods (`hasSymlink`, `list(OpenOption...)`, `open(OpenOption...)`,
`isDescendant`, `supportsQuickRecursiveListing`) are `@Restricted(NoExternalUse.class)`; the adapter
does not override them and keeps core's defaults.

### Turning it on

Two settings, both needed:

1. **Manage Jenkins → System → jr-artifacts**: `enabled`, `address` and the stage
   (`unclassified: jrArtifacts:` in JCasC).
2. **Manage Jenkins → System → Artifact Management for Builds**: add "jr-artifacts"
   (`unclassified: artifactManager: artifactManagerFactories: [jrArtifacts]`). The entry has no
   settings. A factory listed before it (for example `artifact-manager-s3`) wins; the adapter
   never wraps another plugin's manager.

```yaml
unclassified:
  artifactManager:
    artifactManagerFactories:
      - jrArtifacts
  jrArtifacts:
    enabled: true
    address: "localhost:7421"
    mode: SHADOW
```

| Setting | UI and JCasC key (`unclassified: jrArtifacts:`) | Default |
|---|---|---|
| On/off | `enabled` | `false` |
| Service address | `address` (`host:port` or gRPC target) | empty |
| Mode (migration stage) | `mode`: `SHADOW`, `VERIFY` or `PRIMARY` | `SHADOW` |
| Deadline per call | `deadlineSeconds` (1–300) | 5 |
| Deadline per file upload | `transferDeadlineSeconds` (1–21600) | 600 |
| Automatic rollback | `autoRollback` | `true` |
| Mismatch threshold | `mismatchThresholdPercent` (0–100) | 0 (any mismatch) |
| Incomplete-copy threshold | `incompleteThresholdPercent` (0–100) | 1 |
| Copies before the incomplete rate is judged | `minBuildsForRates` | 20 |
| Service error-rate threshold | `errorRateThresholdPercent` (0–100) | 1 |
| Error-rate window | `errorRateWindowMinutes` (1–1440) | 5 |
| p99 latency budget per control-plane call | `latencyBudgetMillis` (1–60000) | 10 ([§10.3](../10-migration-plan.md#latency-budgets)) |
| p99 latency budget per bulk read (`Read` of one window, time to the first message) | `bulkLatencyBudgetMillis` (1–60000) | 25 |
| Roll back when p99 is above the budget times | `latencyBudgetMultiplier` (1–100) | 2 |
| Latency window | `latencyWindowMinutes` (1–1440) | 15 |
| Calls before the error rate and p99 are judged | `minCallsForServiceRates` | 100 |
| TLS, server CA, client certificate, plaintext rule | `tlsEnabled`, `tlsServerCaCertificate`, `tlsClientCredentialsId`, `allowPlaintext` | as for [jr-logd](logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback) |

The rollback state is saved with the configuration but has no JCasC key.

**Stable saved names.** These are written to disk and must never change: the configuration file
`io.github.jenkinsrust.artifacts.JrArtifactsConfiguration.xml`; the factory element
`<io.github.jenkinsrust.artifacts.JrArtifactManagerFactory/>` in
`jenkins.model.ArtifactManagerConfiguration.xml`; the manager element
`<artifactManager class="io.github.jenkinsrust.artifacts.JrArtifactManager"/>` in a build's
`build.xml` (no fields); the `Mode` constant names; the monitor ID `ArtifactsMigrationMonitor`; and
the per-build state file `jr-artifacts.properties`. Tests pin the first three.

### How a build's manager is chosen

`managerFor(build)` returns `null` (the stock manager, nothing saved in `build.xml`) when the
adapter is off, has no address, or the last health probe did not find jr-artifacts `SERVING` and
listing `jr.artifacts.v1`. It reads only cached state: core calls it under the build's lock, so it
does no I/O. Otherwise the build gets `JrArtifactManager`, which wraps the build's
`StandardArtifactManager`.

The choice is saved in `build.xml`, so a build that got the stock manager keeps it. Right after
Jenkins starts, the health is not `UNKNOWN` when the first builds archive: the shared startup
probe answers first, waiting at most the configured deadline (default 5 s); see
[jr-logd: health right after Jenkins starts](logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback). Before 2026-12 the first periodic
probe ran at a random delay of up to 30 s, and builds that archived before it got the stock
manager. If the health is still not known for the configured address when a build archives, that
build gets the stock manager and the adapter starts one probe at once. Tests: `StartupHealthTest`.

### What each stage does

In **every** stage the stock manager archives first, unchanged (same transfer from the agent,
same errors, same `builds/<n>/archive/`), and the stock archive is kept. The build never waits for
jr-artifacts and never fails because of it, and nothing is written to the build log.

| Stage | `archive()` | `root()` (browse, download, `Run.getArtifacts()`, `copyArtifacts`) | Comparison |
|---|---|---|---|
| `SHADOW` | stock, then a background copy | the stock archive: the very `VirtualFile` the stock manager returns | at finalization: every file's path, size and SHA-256 against a recursive `List` |
| `VERIFY` | as `SHADOW` | the stock archive | as `SHADOW`; plus, the first time a verified build's artifacts are looked at, every file is read back with `Read` and its size and SHA-256 compared with the stock file, in the background |
| `PRIMARY` | as `SHADOW` | for a build whose copy was verified, a view served from jr-artifacts (`Stat`, `List`, `Read`), falling back to the stock archive on any error; otherwise the stock archive | as `SHADOW` |

**Copy.** After `archive()` returns, the paths it archived are queued. A background thread reads
each file from the stock archive on the controller and sends it: `BeginArchive` for a write token
(renewed at half its lifetime), one `Upload` stream per file with flow control and the SHA-256 in
the finish message, then one `Commit` per `archive()` call (in steps of 10 000 uploads, the
service's limit). The copies of one build run in order, so a later `archive()` of the same path
replaces the earlier one, as in stock. Before the first copy of a build, the adapter deletes
anything jr-artifacts holds under the same job name and number (left by a deleted or renamed job).
A path that is not a regular file inside the stock archive (for example a symbolic link that
dangles or leaves it) is not copied; an archive with such a path is served from the stock archive
in stage 3 (see below).

**Verification.** When the build is finalized (`RunListener.onFinalized`), the stock archive is
walked and every file hashed by streaming, and compared with a recursive `List` of the copy (which
carries the SHA-256 the service computed when it stored the file). The result is written to
`builds/<n>/jr-artifacts.properties` with the job name and number the copy is stored under:
`VERIFIED`, `MISMATCH` or `INCOMPLETE` (a copy failed, the queue was full, the adapter was turned
off, or the controller restarted during the build). Stages 2 and 3 use only `VERIFIED` copies.

**Stage 3 view.** Names, kinds, sizes, listings and bytes come from jr-artifacts. The view's
identity (`getName`, `toURI`, so `equals`) is the stock file's, so URLs do not change. Timestamps
and file modes come from the stock archive, because the v1 contract does not carry them. A path
jr-artifacts does not know is looked up in the stock archive. Files are read in windows of up to
4 MiB that end on multiples of 4 MiB (the default chunk size, so each stored chunk is fetched and
verified once), one `Read` per window with the per-call deadline, so a slow browser never holds a
call open; `skip()` moves the offset without reading, which serves ranged downloads. At most one
window per open download is in the controller's memory. On any error the stream switches
to the stock file at the same offset. `toExternalURL()` stays `null` (bytes are proxied through the
controller, see open questions).

**Zip downloads in stage 3** (`*zip*`) are byte for byte the stock zip. Core's
`VirtualFile.forFile(...).zip` scans the archive directory with `DirScanner.Glob` (Ant's
`DirectoryScanner`, in the file system's order) and writes each entry with `ZipArchiver`: Unix mode,
time and size of the file, the directory bit, the platform file name encoding, Zip64 as needed.
`RustVirtualFile.zip` runs the same scan over the stock archive directory and writes the entries the
same way with the same `org.apache.tools.zip` classes; only each file's bytes come from jr-artifacts
(sizes from one recursive `List`, bytes by `Read`). If that `List` fails, the stock archive writes
the whole zip.

**Archives the stage 3 view does not serve.** Core handles symbolic links and `@tmp` directories
in `VirtualFile` methods that are `@Restricted(NoExternalUse.class)` (`hasSymlink`,
`list(OpenOption...)`, `open(OpenOption...)`, `containsSymLinkChild`, the glob `list` with open
options), which an adapter may not override. With `DirectoryBrowserSupport`'s default
`NOFOLLOW_LINKS` they hide links from directory pages, globs and zips and answer 404 for a link,
while `Run.getArtifacts()` lists every link, dangling or leaving the archive, as an artifact
(`FileVF.isIllegalSymlink`). And the copy cannot hold a link (it holds the target's bytes, or
nothing) or an empty directory (directories are implied by file paths). So at verification the
adapter walks the stock archive without following links, and records `stockOnly=true` in
`jr-artifacts.properties` if it holds a symbolic link, any other non-regular file, a `@tmp`
directory or an empty directory. Stage 3 then serves that build from the stock archive, where core's
own code runs. A state file written by an earlier version has no `stockOnly`; stage 3 then walks
the archive once per load of the build (local I/O only) and keeps the answer in memory.

**Delete.** `delete()` runs the stock delete, removes the state file at once (so stages 2 and 3
stop using the copy), and deletes the copy with `Delete` in the background. With the adapter off,
the copy stays in jr-artifacts and is logged.

**Turning it off.** With the adapter disabled, `root()` returns the stock archive for every build,
including builds made with the adapter, and new builds get the stock manager. Removing the plugin
leaves an element core cannot load in those builds' `build.xml`; core then uses the stock manager
and serves the stock archive (expected from core's loading code; not covered by a test).

### Where uploads run

**Decision: on the controller, for stages 1 to 3.** The copy reads the files from the stock
archive on the controller, after the stock manager has already brought them there from the agent.

| Option | For | Against |
|---|---|---|
| Controller (chosen) | No new requirement on agents: no network path from agents to jr-artifacts, no gRPC classes sent to agents over Remoting, no client certificate or token on agents. Copies exactly the bytes stock stored, which is what is compared. Runs after `archive()` returned, so builds do not wait | The controller reads each archived file a second time and sends it again; no load is taken off the controller yet |
| Agent (`MasterToSlaveFileCallable` with the write token) | Bytes go from the agent straight to jr-artifacts: the actual goal of this component | Every agent needs a route and TLS trust to jr-artifacts; grpc-java (several MiB) would be loaded on agents through Remoting; the copy would race with the stock transfer from the same workspace |

While the stock archive is the source of truth (stages 1 to 3), the controller already carries
every byte, so an agent-side upload would add requirements without removing load. Agent-side upload
belongs to **stage 4** (Rust only), where it is the point. The code is ready for it: `Uploader`
uses only the write token, which `BeginArchive` scopes to one build for 15 minutes and which needs
no client certificate when the service sets `upload_without_client_cert`. A stage 4 `archive()`
would call `BeginArchive` on the controller, pass the token to a callable on the agent, and
`Commit` the returned upload ids on the controller. How agents upload is designed in
[Stage 4](#stage-4-agent-direct-writes-planned): HTTPS to the service with the JDK client,
[ADR-0007](../adr/0007-agent-direct-writes.md) (Proposed).

### Adapter failure behaviour

| Failure | Effect |
|---|---|
| jr-artifacts down when a build first archives | Stock manager; counted as a stock fallback |
| An upload or commit fails during the build | The build is not affected; the copy is recorded `INCOMPLETE` |
| Copy differs at finalization | `MISMATCH`; any mismatch rolls back one stage (default threshold 0 %) |
| Stage 2 read-back differs, or stage 3 `Read` answers `DATA_LOSS` | Counted as a read mismatch; rolls back one stage. The reader still gets the stock bytes |
| jr-artifacts unavailable in stage 3 | That operation falls back to the stock archive; not a mismatch. It counts for the service error rate |
| Service error rate above 1 % over 5 min, every call failing for 5 min, p99 of a call kind above 2 × its budget over 15 min, or an incompatible service | Rolls back one stage ("Rolled back from PRIMARY to VERIFY: ..."); the stock archive is always kept, so nothing is lost. The unary calls are control calls; `Read` is a bulk read, timed to its first message; `Upload` is never a latency sample. Rules and defaults: [§10.3 as built](../10-migration-plan.md#automatic-rollback-triggers) |

The migration monitor in **Manage Jenkins** shows threshold problems and rollbacks, with
**Reset after review**. Every gRPC call has a deadline. All background work is bounded: two copy
threads with a queue of 1000 builds (a copy that cannot be queued is recorded `INCOMPLETE`), one
comparison thread with a queue of 100 (a comparison that cannot be queued is counted as skipped).

### Known limits of this version

- Not covered: `stash`/`unstash` (`StashManager`) stays stock.
- The latency budgets (`latencyBudgetMillis`, default 10 ms; `bulkLatencyBudgetMillis`, default 25 ms) are estimates from
  [§10.7](../10-migration-plan.md#107-optimisation-playbook), not a measured number.
- Stage 2 compares on first access per build since Jenkins started, the whole archive, not a
  sample per read.
- A job renamed after its builds were copied keeps its copies under the old name; the state file
  remembers it, so deletes still find them. Stages 2 and 3 use a copy only while it is stored under
  the build's current job name and number: a new job with the old name stores its builds under the
  same reference and replaces the copy, so a renamed job's builds are served from the stock archive
  (see [Security review](#security-review)).
- A build whose archive holds a symbolic link, a `@tmp` directory or an empty directory is served
  from the stock archive in stage 3 (see "Archives the stage 3 view does not serve"). Such builds
  gain nothing from stage 3 until a contract version can describe links and core's link handling
  can be reproduced through public methods.
- Files another plugin writes into the stock archive directory after verification are not in the
  copy: the stage 3 listing does not show them, although `child()` finds them.

## Stage 4: agent-direct writes (planned)

Status: **design, not built.** Decision record: [ADR-0007](../adr/0007-agent-direct-writes.md)
(Proposed). Nothing in this section exists in code yet.

**Why.** Artifact transfer through Remoting is the largest controller cost the Phase 0 baseline
found: in B4 (20 builds × 500 MiB) the controller used 5.69 CPUs (median), 61 % of the profile
in Remoting, and build-trigger p99 rose to 1,341 ms
([baseline, bottleneck 1](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md#top-five-bottlenecks)).
Stages 1 to 3 keep that cost ([Where uploads run](#where-uploads-run)). Stage 4 moves the bytes
from the agent to `jr-artifacts` without passing through the controller, the same shape
`artifact-manager-s3` uses with presigned URLs
([`JCloudsArtifactManager.archive`](https://github.com/jenkinsci/artifact-manager-s3-plugin/blob/fd669e19b3468b71356c1d7dc6415a46e3fb0c53/src/main/java/io/jenkins/plugins/artifact_manager_jclouds/JCloudsArtifactManager.java#L121-L191)).

### `archive()` in stage 4

```text
controller: archive(workspace, launcher, listener, artifacts)
  1. agent:      Plan callable ── stat every path: regular file? size, mode, mtime
  2. controller: BeginArchive(build, bid) over mTLS; sign v2 token
                 (aud jr-artifacts, op artifacts.upload, lim = {bytes, files})
  3. agent:      Upload callable ── PUT /v1/uploads per file (HTTPS, JDK client) ──► jr-artifacts
                 returns path → upload id, size, SHA-256; failed paths
  4. controller: failed paths only: read through Remoting, gRPC Upload (stage-3 path)
  5. controller: Commit(build, upload ids) over mTLS
```

1. **Plan** (a `MasterToSlaveFileCallable`). For each workspace path in `artifacts`: is it a
   regular file, its size, its permission bits and its modification time. Stock keeps both:
   `FilePath.readFromTar` sets the file's time from the tar entry and `chmod`s `mode & 0777`
   (not on Windows) ([`FilePath.java` L3197–L3201](https://github.com/jenkinsci/jenkins/blob/579a6e1b52029e3cbd65b58e292cccb247db590a/core/src/main/java/hudson/FilePath.java#L3197-L3201)).
   Stage 4 must reproduce them, so the contract gains `mode` and `mtime` per file (below). If any
   path is a symbolic link or another non-regular file, **that whole `archive()` call** goes to
   the stock manager, unchanged, and the build is marked as having stock parts, as stage 3 already
   does for such archives ([Archives the stage 3 view does not serve](#java-adapter-implemented-stages-1-to-3-automatic-rollback)).
2. **Token.** The adapter calls `BeginArchive` (now with the build id `bid`) and signs a `v2`
   token with `lim.files` = the number of files and `lim.bytes` = their total size plus a margin
   (default 10 % + 1 MiB, an estimate) for files still growing. This is the **byte budget**
   that [security finding 4](#security-review) asks for: the service counts bytes per `jti`
   across all uploads, committed or not, and refuses more with `413`.
3. **Upload** (a second `MasterToSlaveFileCallable`, carrying the token, the data URL and the
   service CA certificate). Up to 4 files at once (default). Each file is one request; the agent
   hashes while reading and compares with the SHA-256 the service returns. A mismatch is retried
   once, then the file goes to step 4.
4. **Controller path for failed files.** The controller opens the file through `FilePath.read()`
   (Remoting) and sends it with the existing gRPC `Upload`. Only the failed files cost Remoting.
   Each is counted per build and per agent, never printed to the build log (stock's
   `StandardArtifactManager.archive` prints nothing, and the console must stay byte-equal).
5. **Commit** as today (steps of 10,000 uploads). If a file fails on both paths, `archive()`
   throws `IOException`, as stock does when a transfer fails, and commits nothing for that call.
   Stock may leave some files of a failed call in `archive/`; stage 4 shows none. This is a
   difference to document or remove ([open questions](#open-questions)).

`stash`/`unstash` stay stock in stage 4 (the adapter does not implement `StashManager`).

### Data endpoint: `PUT /v1/uploads`

On a new HTTP port, `data_listen` (default `127.0.0.1:7422`; TLS required off loopback).

| Request header | Meaning |
|---|---|
| `Authorization: Bearer v2....` | Checked first, before the body is read or a permit is taken |
| `Jr-Path` | Archive path, percent-encoded UTF-8; validated like `ArtifactPath` |
| `Jr-Mode`, `Jr-Mtime` | Permission bits (octal, `& 0777`) and modification time in milliseconds, from the plan |
| `Content-Length` | Required; at most the per-file limit (8 GiB) and within the token's remaining budget |
| Body | The file's bytes |

| Response | When |
|---|---|
| `201` with `{"upload_id", "size", "sha256"}` | Stored as an uncommitted upload (chunks, then `meta.json`, as today) |
| `401` | Token missing, bad, expired, wrong `aud`/`op`/`bid`, untrusted `kid` |
| `413` | File or budget limit |
| `400` | Bad path or headers |
| `429`, `503` with `Retry-After` | Too many uploads, storage unavailable |

Error bodies are short fixed texts: no storage paths, no internal errors (closes the
agent-facing part of [finding 7](#security-review)). There is no read, list or delete on this
port.

**Contract additions** (`jr.artifacts.v1`, additive): `bid` on `BeginArchive`; `mode` and
`mtime_millis` on uploads and in the manifest (`format: 2`, read by the same code that reads
`format: 1`); per-`jti` byte accounting; `GetInfo` lists trusted `kid`s.

### Reads in stage 4

Builds archived in stage 4 are served from `jr-artifacts` by the stage-3 view, with names,
sizes, modes and times from the manifest instead of the stock archive. Zip downloads keep the
stage-3 method (the same `ZipArchiver` entries), with the scan done over the manifest. Whether
the zip stays byte-equal to stock depends on reproducing the stock directory scan order without
a directory to scan; this needs a golden case before `ONLY`. The stock-vs-migrated report measured
artifact download p50 5.5× slower than stock through the stage-3 view
([report](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/2026-12-20-stock-vs-migrated-s.md)):
that must be fixed before `DIRECT`, because `ONLY` builds have no stock archive to fall back on.
`toExternalURL()` stays `null` (downloads are proxied); signed download redirects are a separate
decision.

### Stages `DIRECT` and `ONLY`

| Stage | `archive()` | Stock copy | `root()` | Way back |
|---|---|---|---|---|
| `DIRECT` (4a) | Agent-direct as above | After `Commit`, the adapter exports the call's files from `jr-artifacts` into `builds/<n>/archive/` in the background (with mode and time), checks each SHA-256, and records the result in `jr-artifacts.properties` | `jr-artifacts`; stock archive after an error once the export finished | Lower `mode`; exported builds are complete on disk |
| `ONLY` (4b) | As `DIRECT` | None | `jr-artifacts` only | Lower `mode` for new builds; `ONLY` builds stay in `jr-artifacts`; export before turning the adapter off (the adapter lists them and offers **Export now**) |

`DIRECT` costs the controller a disk write and a download from the service per archived byte,
but no Remoting; the full gain is measured in `ONLY`.

**Entry gate for `DIRECT`:** stage-3 exit gate met; `v2` tokens shipped and trusted; per-token
budgets and the sanitised errors shipped; download no slower than stock on S; the tests below
green.

**Exit gate `DIRECT` → `ONLY`:** 14 days; 0 export or hash mismatches; controller-path share
below 5 % of files (or explained); zip downloads byte-equal in the golden corpus; the B4
benchmark below committed.

**Automatic rollback (one stage down):** the four existing triggers, plus any SHA-256 mismatch
the agent or the export finds, and a controller-path error rate above 1 % over 5 minutes. A high
controller-path share is shown, not rolled back.

### Test plan

| Level | What | Pass condition |
|---|---|---|
| Rust unit and property | Budget accounting under concurrent uploads, resends and expiry; path and header validation | Budget never exceeded; no upload visible before `Commit` |
| Fuzz | `v2` token parser, `Jr-*` header parsing | No panics; nightly CI |
| Adapter (`JenkinsRule` with real agent JVMs) | Direct upload; service unreachable from the agent → controller path; budget exceeded by a growing file → controller path; token renewal during a long upload; `archive()` twice for the same path | `Run.getArtifacts()`, `/artifact/` bytes, modes and times equal stock |
| Golden corpus | Existing `artifact-edge-names`, `artifact-empty-and-huge`, `artifact-symlinks`, `artifact-stash-unstash`; new cases to add with the code: mode and time round trip, zip byte equality without a stock archive, failed transfer mid-call | Byte and listing equality with stock; symlinks take the stock path |
| `jr-diff` | S workload with artifacts, stock vs `DIRECT`, then vs `ONLY` | No unexplained difference |
| PCT | `copyartifact`, `pipeline-utility-steps`, `workflow-basic-steps`, `pipeline-graph-view`, `artifact-manager-s3` installed but not selected | Green, or the same failure on stock |
| ATH | `ArtifactArchiver` and fingerprint tests | Pass |
| Failure injection (microVMs) | Partition agent ↔ `jr-artifacts`; kill the service mid-upload; key revoked; disk full on the service | `archive()` either succeeds with every byte or fails as stock does; nothing committed half |

### Benchmark scenario and expected results

| Run | Measured today (B4, stock) | Expected (**estimates**, to be replaced by the report) |
|---|---|---|
| B4 `DIRECT` | 5.69 CPUs median; archive p50 74.2 s; trigger p99 1,341 ms | Controller CPU well below stock but not near zero: it still writes 10 GiB to disk and reads it from the service (no Remoting); trigger p99 lower than stock |
| B4 `ONLY` | as above | Controller CPU under 0.5 during the run; trigger p99 under 50 ms; archive time set by `jr-artifacts` ingest (SHA-256 and chunk writes), expected at or below 74.2 s on the same VM |

Agents share the VM's CPUs with the controller and the services in the baseline, so the B4 runs
also report agent and service CPU, and are repeated with agents on another host when one is
available.

### Work items (jr-artifacts)

1. `PUT /v1/uploads` on `data_listen`; per-`jti` byte and file budgets; sanitised errors.
2. Contract: `bid`, `mode`, `mtime_millis`, manifest `format: 2`; `v2` verification through the
   shared `[tokens]` module.
3. Read path: download speed at least stock's; zip from the manifest with stock-equal bytes.
4. Adapter: plan and upload callables (JDK classes only), controller path, renewal callable,
   `DIRECT` export, `ONLY`, counters, monitor entries, settings in the UI and JCasC.
5. `jr-artifacts export` command (service → stock `archive/`), also used by `DIRECT`.

Milestones shared with `jr-logd`: [migration plan §10.4](../10-migration-plan.md#stage-4-agent-direct-writes-planned).

## Security review

Date: 2026-12-20. Scope: the service (`crates/jr-artifacts`) and the adapter
(`java-adapters/jr-artifacts-adapter`, with the parts of `jr-common-adapter` it uses), against the
[security checklist](../08-security.md#85-security-review-checklist-per-component), following the
[jr-logd review](logd.md#security-review).

| Item | Status | Notes |
|---|---|---|
| Every read path checks Jenkins permissions in the adapter | Pass (adapter); **Gap (deployment)** (service) | The adapter adds no HTTP endpoint. `/artifact/`, `*zip*` and `Run.getArtifacts()` reach `root()` only after core's own check (`Run.doArtifact` checks `Run.ARTIFACTS`). Configuration checks are `@POST` with `Jenkins.ADMINISTER`; the monitor's reset is `@RequirePOST` with `ADMINISTER`; views escape by default. The service makes no access decisions: `List`, `Stat`, `Read`, `Commit` and `Delete` are protected only by mutual TLS |
| Every write path uses a scoped, expiring token | **Open (decision proposed)** | `Upload` needs an HMAC write token for one build (15 min), with no `op` claim and no key rotation, as for jr-logd ([ADR-0005](../adr/0005-logd-write-tokens.md), Proposed). A token can be used for any number of uploads to its build until it expires; uploads stay invisible until a `Commit`, which needs mutual TLS. `BeginArchive`, `Commit` and `Delete` rely on mutual TLS |
| No secret or credential in service logs or metrics labels | Pass | The write token and the key are never logged (`TokenKey` prints `<redacted>`; the adapter never logs the token). Metric labels are `method` and `code`; spans hold the RPC path only |
| Input size limits on every endpoint | Pass, one open item | Message, file (8 GiB), files per build (100 000), uploads per commit, list page, token (4 KiB) and page token limits; idle timeouts on both streams. Open: no limit on the bytes of uncommitted uploads per token, and none on the manifest's size in bytes (below) |
| Path and key validation for storage keys | Pass | `ArtifactPath` rejects empty, absolute, `.`/`..`, `\`, control characters, drives and overlong paths; paths live only in the manifest, never in a key. Upload ids are checked as 32 lowercase hex. Job names are hex-encoded |
| TLS reviewed; insecure modes need an explicit flag | Pass | Plaintext only on loopback or with `allow_plaintext = true` and a warning. TLS without `client_ca_file` now starts with a warning too |
| `cargo deny` and `cargo audit` clean; Maven check clean | Pass (CI) | No new dependencies in the build: `ring` (SHA-256 since the read path work) was already linked in through rustls. Both run in CI; SpotBugs runs on the adapter |
| Fuzz target for every parser | **Open** | The token parser, `ArtifactPath`, and the manifest and upload record JSON have unit and property tests but no `cargo fuzz` target yet |

Findings:

| # | Severity | Finding | Status |
|---|---|---|---|
| 1 | High | **A renamed job's build could be served another job's artifacts.** Copies are stored under the job name recorded at the first copy. After a rename, a new job with the old name copies its build #n under the same name and number, replacing the copy. Stage 3 then served the renamed job's build #n with the new job's file names and bytes (to users who may hold `Run.ARTIFACTS` on one job only, and as wrong bytes for a release download), and stage 2 read it back as a mismatch | **Fixed:** stages 2 and 3 use a copy only while `CopyState.isFor(build)` (the recorded job name and number are the build's current ones); otherwise the stock archive. Test `renamedJobIsNotServedAnotherJobsCopy` |
| 2 | Medium | **`Upload` took its permit before checking the write token.** It is the one call open without a client certificate (`upload_without_client_cert`). A client with no token could open 64 streams, send nothing, and hold every permit for the 300 s idle timeout, so every real upload failed with `RESOURCE_EXHAUSTED`, repeatedly | **Fixed:** the header and token are checked first; waiting for a header holds no permit and no buffer. Test `upload_without_token_holds_no_upload_permit` |
| 3 | Low | TLS without `client_ca_file` started quietly (an `info` line), although then any client that reaches the port can get write tokens, read and delete artifacts | **Fixed:** a startup warning, as in jr-fingerprints. Test `tls_without_client_certificates_warns` |
| 4 | Medium (stage 4) | **No byte budget for uncommitted uploads.** A token holder can upload any number of files of up to 8 GiB each for the token's lifetime; they use disk until the upload collector's TTL (24 h). In stages 1 to 3 only the controller holds tokens | **Open; designed:** a per-token byte and file budget (`lim` claim), [Stage 4](#stage-4-agent-direct-writes-planned) |
| 5 | Low | **Manifest size is bounded by file count, not bytes.** 100 000 files with 4096-byte paths make a manifest of about 420 MB, and every `Stat`, `List` and `Read` parses all of it; a job that archives that many long paths can push the service towards running out of memory under stage 3 browsing | **Open:** a `max_manifest_bytes` limit, or the listing index (see [Not yet done](#not-yet-done)); the default is an owner decision |
| 6 | Low | After a rename, deleting the renamed build deletes the copy a new job with the old name may now own. That build then falls back to the stock archive, and in stage 2 its read-back counts as a mismatch (a needless rollback) | **Open:** needs a key that survives renames (for example a random id in the state file); a contract decision |
| 7 | Low | Storage errors reach the caller in the gRPC status (for example `I/O error on <absolute path>`). Callers are the controller (mutual TLS) or a token holder | Accepted for stages 1 to 3; revisit with agent uploads |

Checked and not an issue:

- **Copy and verification walk with symbolic links.** The copy reads each archived path through
  core's `VirtualFile.forFile`, whose `isFile` and `open` refuse a link that leaves the archive;
  such a path is skipped. The `stockOnly` walk does not follow links, stops at the first link,
  other non-regular file, `@tmp` or empty directory, and on any error answers "stock only"
  (fails closed). Stage 3 never serves such an archive.
- **Stage 3 paths.** `child()` with `..` or an absolute name is rejected by the service
  (`INVALID_ARGUMENT`) and falls back to the stock archive, where core's checks apply.
- **TLS off or misconfigured.** The service refuses plaintext on a non-loopback address without
  `allow_plaintext`, and refuses half-configured TLS. The adapter refuses plaintext to a
  non-loopback address unless `allowPlaintext` is set ([jr-logd adapter](logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback)).

## Why a Rust service and not just `artifact-manager-s3`?

`artifact-manager-s3` already moves bytes off the controller for S3. `jr-artifacts` adds:

- one implementation for S3, GCS, Azure, MinIO and local disk (`object_store`),
- deduplication and per-job quotas,
- a fast listing index (the `VirtualFile` tree browse is a database query, not a bucket listing),
- the same token and observability model as the other `jr-` services.

If Phase 0 shows that `artifact-manager-s3` already gives most of the gain, this component drops
in priority. That decision gets recorded in an ADR.

## Compatibility

- `/artifact/` URLs, `*zip*` downloads, `Run.getArtifacts()`, `copyArtifacts` plugin, `stash`/`unstash`
  must behave the same.
- Fingerprinting of archived artifacts still works (it computes MD5s on the agent).
- Old builds keep `archive/` on disk; `root()` falls back to stock for builds without a manifest.

## Failure behaviour

- Service down: `archiveArtifacts` fails with a clear error, or falls back to stock if the admin
  chose "fallback to controller" (off by default for large artifacts).
- Backend errors are reported in the build log, never as silent loss.
- Stage 4 (planned): an agent that cannot reach the service uploads through the controller
  instead; see [Stage 4](#stage-4-agent-direct-writes-planned).

## Open questions

- Do we implement `StashManager` in the first release or after? (Not in the first adapter.)
- Proxy downloads through `jr-artifacts`, or always redirect to the backend? (Security trade-off.)
  The adapter proxies today; `toExternalURL()` returns `null`.
- **Presigned URLs** for agent uploads and browser downloads: not implemented. For agent
  uploads, [ADR-0007](../adr/0007-agent-direct-writes.md) proposes uploads to the service first
  and presigned object-store URLs only if service bandwidth becomes the limit. Browser download
  redirects (`toExternalURL()`) are still undecided.
- **A failed `archive()` call in stage 4** commits none of its files, while stock may leave some
  in `archive/`. Document it as an allowed difference, or copy stock's partial result? Owner decision.
