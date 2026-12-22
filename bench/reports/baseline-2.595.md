# Stock Jenkins baseline: B1–B7, size S

Phase 0 baseline (roadmap 0.5 and 0.6) for stock Jenkins 2.595 with the pinned plugin set on
the S data preset. It replaces the interim report of the same runs,
[`2026-12-20-stock-s-interim.md`](2026-12-20-stock-s-interim.md), and corrects two findings in
it (the console page, and B4). Every number below comes from these runs; estimates are labelled.

This report answers three different questions and keeps them apart:

- **A. How fast is stock Jenkins?** Full Jenkins request paths, measured end to end.
- **B. How fast are the Rust services on their own?** Each service called directly over gRPC,
  with no Jenkins or adapter in front.
- **C. How much faster is Jenkins with the Rust services?** Not measured here. That needs the
  same end-to-end scenarios on a controller with the adapters enabled, and is the subject of a
  separate comparison report.

A fast service call is not an end-to-end Jenkins improvement. The adapter, the work that stays
on the controller, the data path and the whole user request all count.

## Summary

| Area | Result |
|---|---|
| B1 startup | `COMPLETED` milestone at 9.94 s, first HTTP 200 at 10.52 s (median of 5; spread 3%) |
| B2 steady build load | 5 builds/s offered for 180 s: 900 of 900 builds done per run, 298 builds/min (the offered rate), queue wait p50 1 ms, about 0.5 CPU on the controller, 200 KiB written per build |
| B3 log heavy | 50 builds × 10 MiB/min for 3 min: all logs complete (31.4 MiB each), console page of a running build p50 26.7 ms, p99 33.8 ms; controller 1.33 CPU, I/O wait median 0.5% |
| B4 artifact heavy | 20 builds × 500 MiB at once: time to archive p50 74 s, slowest 97 s; controller **5.7 CPU** for the whole transfer; 10.5 GiB received per run |
| B5 page and API reads | JSON API and fingerprint pages p99 10–12 ms; job page, build history and artifact list p99 28–33 ms; console HTML p99 66 ms (see [the correction](#the-console-page-correction)) |
| B6 webhook storm | 200 webhooks/s for 120 s: 120,000 of 120,000 accepted, p99 4.25 ms; page p99 unchanged during the storm |
| B7 fingerprint cleanup | 10,000 records scanned in 4.0 s (9.0 s from a cold cache); nothing deleted, by construction ([why](#b7-fingerprint-cleanup)) |
| Rust services directly | 7 calls at 500/s: p99 0.60–3.25 ms service-side; the adapter-side latency trigger still fired under load ([budget](#rollback-latency-budget)) |
| Improvement from the Rust adapters | **Not measured in this report** (question C) |

## Setup

Jenkins `2.595` (`jenkins/jenkins:2.595-jdk21`) · JDK `21.0.13.1` (Temurin) · heap `-Xms4g
-Xmx4g` (G1) · `plugins.txt`
`a370eed476fb58b92d743d486fb250b9a7f98616a530f3b108c7bc3aca32e703` (100 pinned, 105 installed
with dependencies, none failed) · data size `S`, generator seed `1` · hardware: 24 vCPU QEMU
VM, Intel Xeon Platinum 8168, 62 GiB RAM, NVMe-class virtual disk (fio, direct I/O: 4k random
70/30 gave 102k read and 44k write IOPS; 1 MiB sequential 3.2 GB/s write and 3.4 GB/s read),
Ubuntu 26.04, Linux 7.0, Docker 29.1.3; all traffic on the VM's loopback and a Docker bridge.

| Item | Value |
|---|---|
| Jenkins versions | **Weekly 2.595 only.** docs/06 asks for the LTS too, but the pinned plugin set does not install on LTS 2.580.3: `junit 1474.va_7f529db_3255` requires Jenkins 2.589. A baseline with a different plugin set would not be comparable, so LTS was skipped |
| JDK 25 | Not run (docs/06 lists it as a second run) |
| Controller | One Docker container, port bound to `127.0.0.1`, `--security-opt seccomp=unconfined` and `SYS_ADMIN` so async-profiler can use perf events. Security on (local user, API token, CSRF crumbs), built-in node with 0 executors, usage statistics off |
| Setup script | An `init.groovy.d` script sets security, agents and the GitHub webhook secret on every start. It runs before `COMPLETED`, so it is inside the B1 time |
| Data | `jr-bench-gen --preset s --seed 1`: 200 jobs (161 Pipeline, 39 freestyle) in 20 folders, 50 builds each (10,000 builds), 200 KiB average log in the `pipeline` shape, 2 × 1 MiB artifacts per build, 10,000 fingerprints; 21.5 GiB. The console re-run used `--log-shape ansi --artifacts 0` (1.9 GiB) |
| Agents (B2–B4) | 10 Docker inbound agents (`jenkins/inbound-agent:latest-jdk21`, WebSocket), 5 executors each, on the same VM. Agents share the 24 vCPUs with the controller |
| Load | `jr-bench-driver` (open loop, latency from the due time). gRPC: `ghz` 0.120.0 |
| Profiling | JFR (`settings=profile`) and async-profiler 4.6 (cpu, alloc, lock, wall, each for a quarter of the window) in **a sixth, separate run** per scenario, so profiled numbers never mix with measured ones. B1 profiled from JVM start with the agent on the command line |
| System | `pidstat` (controller process), `iostat -x`, `/proc/<pid>/io`, `jcmd GC.heap_info` after a forced full GC |
| Runs | 5 measured runs per scenario. Tables give the **median of the per-run values**; *spread* is (max − min) / median of those 5 values. With 5 values, a p95 across runs is the maximum |

## What differs between the two systems

The planned comparison (question C) changes only the parts below. This table is carried over
from the interim report.

| Area | Stock Jenkins | Jenkins with the Rust adapters (comparison configuration) |
|---|---|---|
| Controller and plugins | Jenkins 2.595 on Java 21 handles requests and runs the existing plugins | The same Jenkins controller, Java runtime, plugins, and Jenkins extension points remain |
| Console logs | Jenkins/plugin log storage and controller-side reads | `jr-logd` is intended to own the migrated log path; the Jenkins adapter still handles Jenkins-facing behavior |
| Artifacts | Default archive data and downloads pass through Jenkins and its local storage | `jr-artifacts` handles the migrated artifact path through its adapter |
| Fingerprints | Jenkins' file-based XML fingerprint store | `jr-fingerprints` handles the migrated fingerprint path through its adapter |
| Webhooks | Provider plugin endpoints and event handling run on Jenkins | `jr-events` accepts and queues events, then `DELIVER` forwards them to plugin endpoints; it does not replace plugin behavior |
| Build execution, queue, UI | Java/Jenkins | Still Java/Jenkins; these are not replaced by the four services |
| Data and request path | The controller is the storage and execution path for the tested stock features | Some operations add an adapter-to-service gRPC hop; depending on the operation, data may also traverse the service |

Jenkins still owns job and configuration loading, the queue, Pipeline execution, permissions and
the Stapler/Jelly UI. Any gain has to show up in whole-request latency, controller resource use,
or both. At stage 3 (`PRIMARY`) the adapters still let the stock path write first: logs reach
the controller over remoting, and artifacts are archived to the stock archive before the copy
([user guide](../../docs/user-guide/README.md)). The B3 and B4 costs below are therefore not
removed by the stage-3 adapters as built.

## A. Stock Jenkins

### B1: cold start

Page cache dropped before each run; time from `docker run` of an existing home.

| Milestone | Median (s) | Max (s) | Spread |
|---|---:|---:|---:|
| Started initialization | 3.05 | 3.19 | 6.3% |
| Listed all plugins | 3.33 | 3.47 | 6.0% |
| Prepared all plugins | 7.18 | 7.26 | 3.6% |
| Started all plugins | 7.20 | 7.28 | 3.6% |
| System config loaded | 8.31 | 8.49 | 3.2% |
| Loaded all jobs | 8.59 | 8.70 | 3.7% |
| Completed initialization | 9.94 | 10.05 | 3.1% |
| First HTTP 200 (`/login`) | 10.52 | 10.57 | 3.0% |

Preparing the plugins (3.3 s → 7.2 s) is the largest step. Loading 200 jobs takes 0.3 s because
builds load lazily. The profiled run reached HTTP 200 at 11.84 s.

### B2: steady build load

Trivial Pipeline builds (one `sh` step printing 200 lines, then `sleep 1`), 5 triggers/s for
180 s round-robin over 100 jobs, 50 executors.

| Metric | Median | Min | Max | Spread |
|---|---:|---:|---:|---:|
| Triggers accepted | 900 / 900 | 900 | 900 | 0% |
| Builds completed (all `SUCCESS`) | 900 | 900 | 900 | 0% |
| Builds per minute | 298.1 | 298.1 | 298.2 | 0.0% |
| Trigger request p50 / p99 (ms) | 8.15 / 11.44 | 7.89 / 10.36 | 9.02 / 21.37 | 14% / 96% |
| Queue wait p50 / p95 (ms) | 1 / 2 | 1 / 2 | 1 / 2 | 0% |
| Build duration p50 / p95 (ms) | 1,326 / 1,349 | 1,321 / 1,338 | 1,332 / 1,366 | 0.8% / 2.1% |
| Controller CPU, median of 1 s samples | 0.50 CPU | 0.45 | 0.64 | 38% |
| Controller RSS, max | 3,707 MiB | 3,185 | 3,881 | 19% |
| Heap used after full GC | 244 MiB | 179 | 262 | 34% |
| Controller disk writes per build | 200 KiB | 200 KiB | 200 KiB | 0% |
| I/O wait (host), median | 2.3% | 2.3% | 2.35% | 2% |

The builds-per-minute figure equals the offered rate: at 5 builds/s the controller keeps up with
no queueing. This is not a capacity limit; no saturation run was made. The 200 KiB written per
trivial build is Pipeline state (`program.dat`, flow nodes, `build.xml`) and the 16 KiB log.

### B3: log heavy

50 concurrent Pipeline builds, each writing 10 MiB/min (base64 text, 120-character lines) for 180
s. During the builds, `/job/.../lastBuild/console` of the running builds was read at 10/s for
150 s.

| Metric | Median | Min | Max | Spread |
|---|---:|---:|---:|---:|
| Builds completed / log bytes stored | 50 / 1,500.7 MiB | | | 0% |
| Build duration p50 (s) | 181.5 | 181.3 | 181.5 | 0.1% |
| Console page p50 / p95 / p99 (ms) | 26.7 / 30.3 / 33.8 | 25.6 / 29.1 / 33.2 | 27.0 / 32.6 / 92.8 | 5% / 12% / 176% |
| Console page requests served | 1,500 / 1,500 | | | |
| Controller CPU, median / max (CPUs) | 1.33 / 3.24 | 1.29 / 2.16 | 1.34 / 8.98 | 4% |
| Controller RSS, max | 4,237 MiB | 4,198 | 4,265 | 2% |
| Controller disk writes per run | 1,588 MiB | | | 0% |
| I/O wait (host), median / max | 0.46% / 6.8% | 0.46% / 6.5% | 0.46% / 7.8% | |

Every log arrived complete and on time; the disk is not the limit (I/O wait under 1%). The cost
is CPU: 1.33 controller CPUs to receive about 8.3 MiB/s of log text, which is about 0.16 CPU
seconds per MiB (derived from the two medians above).

### B4: artifact heavy

20 concurrent Pipeline builds, each copying a 500 MiB random file into its workspace and
archiving it with `archiveArtifacts` (stock artifact manager).

| Metric | Median | Min | Max | Spread |
|---|---:|---:|---:|---:|
| Builds completed / bytes archived | 20 / 10,000 MiB | | | 0% |
| Time to archive (build duration) p50 (s) | 74.2 | 62.1 | 77.6 | 21% |
| Slowest build (s) | 97.5 | 79.0 | 100.5 | 22% |
| Controller network received | 10,770 MiB | 10,768 | 10,777 | 0.1% |
| Controller CPU, median / max (CPUs) | **5.69** / 6.44 | 5.46 / 6.00 | 5.89 / 8.34 | 8% |
| Controller RSS, max | 3,451 MiB | 3,371 | 3,484 | 3% |
| I/O wait (host), max | 34.9% | 19.0% | 41.8% | |
| Build trigger p99 during the run (ms) | 1,341 | 197 | 1,761 | 117% |

The aggregate rate is about 135 MiB/s (10 GB in about 75 s), against a disk that writes 3.2 GB/s.
Each 500 MiB artifact crosses the remoting channel as a tar stream, and the controller spends
almost 6 CPUs on it. While it does, other requests slow down: trigger requests, normally 8 ms,
reached 1.3 s at p99.

> **Correction.** The first B4 attempt archived a symbolic link (`ln -s`), which
> `archiveArtifacts` stored as a link instead of following it: 280 bytes per run instead of
> 10 GB. Those results (raw data `b4/`, not in the interim report) are void. The numbers above are from the
> re-run with a real copy (`b4r/`).

### B5: page and API reads

Each endpoint was read on its own at 20 requests/s for 45 s (900 requests), concurrency 32,
round-robin over 40 jobs (or 200 fingerprints), after a 10 s warm-up that loads the builds.

| Endpoint | p50 ms | p95 ms | p99 ms | Spread p50 / p99 | Served |
|---|---:|---:|---:|---:|---:|
| Job JSON API, `tree=builds[...]` (`APIJOB`) | 7.5 | 8.8 | 10.1 | 11% / 58% | 4,500 / 4,500 |
| Fingerprint page, `/fingerprint/<md5>/api/json` (`FP`) | 7.3 | 8.5 | 11.3 | 12% / 625% ¹ | 4,500 / 4,500 |
| Console text, `/consoleText` (`CTEXT`) | 8.4 | 17.7 | 19.0 | 10% / 7% | 4,500 / 4,500 |
| Root JSON API, two levels (`APIROOT`) | 9.3 | 11.0 | 12.0 | 11% / 11% | 4,500 / 4,500 |
| Artifact download, 1 MiB (`ARTGET`) | 11.3 | 13.6 | 14.7 | 4% / 6% | 4,500 / 4,500 |
| Artifact listing (`ARTLIST`) | 25.5 | 27.2 | 28.4 | 6% / 20% | 4,500 / 4,500 |
| Build history widget (`HIST`) | 26.9 | 28.3 | 30.3 | 3% / 10% | 4,500 / 4,500 |
| Job page (`JOB`) | 27.7 | 30.4 | 33.4 | 3% / 29% | 4,500 / 4,500 |
| **Console page, HTML (`CONSOLE`)** ² | **58.1** | **62.4** | **65.6** | 4% / 28% | 4,500 / 4,500 |

¹ One run had an 80 ms p99; the other four were 10.1–16.7 ms.
² From the re-run on note-free logs ([below](#the-console-page-correction)).

The HTML pages cost about 18–20 ms more than JSON of similar data: that is page rendering
(Jelly and JEXL), not data access.

#### The console page correction

The interim report found the console page saturated (2.6 of 20 requests/s served, p50 10.9 s).
**That was an artifact of the generated data, not a Jenkins bottleneck.** The `pipeline` log
shape of `jr-bench-gen` writes console notes whose payload is random base64.
`ConsoleNote.readFrom` reads the first decoded bytes as a length and allocates a byte array of
that size (`jenkins/core/src/main/java/hudson/console/ConsoleNote.java`, lines 248–262) before
it checks the MAC. Random lengths meant arrays of up to 2 GiB per note. Evidence from the
profiled run: 97.1% of 74 GB allocated in 30 s came from `ConsoleNote.readFrom`, and the JFR
recording holds 157 full GCs (cause "G1 Compaction Pause") and 375 humongous-allocation GCs,
with 22.3 s of GC pause in about 2 minutes.

Re-run on an S home with `--log-shape ansi` (no notes): **p50 58.1 ms, p99 65.6 ms, all 4,500
requests served.** The mixed profiled run went from 13.1 req/s with a 11.7 s p99 to the full
20 req/s with a 160 ms p99. The real cost of the console page is line-by-line annotation:
about 50 ms more than `/consoleText` for the same 200 KiB log.

Two follow-ups, not done here: the generator should write well-formed notes (or none) by
default, and the allocation sized by unchecked note bytes may be worth raising upstream. Real
notes carry a valid MAC, but the length is read before the MAC is checked. This report has not
checked whether a build can write such a note into its own log; treat it as unverified.

### B6: webhook storm

Signed GitHub `push` events at 200/s for 120 s (24,000 per run), concurrency 256, 100
placeholder repositories. Page reads (job pages and a root API call, 10/s) ran for 30 s before
the storm (quiet) and through it (storm).

| Metric | p50 ms | p95 ms | p99 ms | Worst run p99 | Spread p50 / p99 |
|---|---:|---:|---:|---:|---:|
| Webhook POST | 2.97 | 3.86 | 4.25 | 4.33 | 36% / 16% |
| Page reads, quiet | 27.35 | 29.37 | 32.83 | 41.30 | 10% / 37% |
| Page reads, during the storm | 26.66 | 28.82 | 30.69 | 39.45 | 8% / 31% |

Every run sent and completed 24,000 webhooks with no errors, at 200.0/s. (The interim report's
per-run tuple `[24000, {}, p50, p95, p99, rate]` is `[ok, errors, ...]`; in every run `planned`,
`sent` and `ok` were all 24,000, so reading it as a count changes nothing.) The controller used a
median of 0.50 CPU (0.43–0.53) and wrote 5 MB per run. No job has a GitHub trigger for these
repositories, so each event is matched against all items and dropped: this measures intake,
not event-to-queue latency, which needs a reachable Git server.

### B7: fingerprint cleanup

`FingerprintStorage.get().iterateAndCleanupFingerprints(listener)`, the work of core's daily
cleanup, run from the script console. Page cache dropped and `fingerprints/` restored before each
run.

| Run | 1 | 2 | 3 | 4 | 5 | Median |
|---|---:|---:|---:|---:|---:|---:|
| Duration (ms) | 9,047 | 3,964 | 4,031 | 4,393 | 3,841 | **4,031** |
| Disk read (MB) | 108.9 | 41.1 | 41.1 | 41.1 | 41.1 | 41.1 |

Controller CPU median 0.82 (0.81–1.02). Spread across runs is 129% because run 1 was the first
cleanup after start; runs 2–5 span 13%.

**Nothing was deleted, by construction, not by a broken cleanup.** `cleanFingerprint` deletes a
record only when `Fingerprint.isAlive()` is false, and `Fingerprint.trim()` removes a usage only
when its job is gone or its build number is below the job's first build
(`jenkins/core/src/main/java/hudson/model/Fingerprint.java`, `trim()`). Every generated record
points at a job and build that exist (checked: no referenced job is missing, and every job keeps
builds 1–50), so each record is loaded, trimmed to no change and kept. B7 therefore measures the
**scan** cost: about 0.4 ms per record, most of it XStream parsing each XML file (JFR: the
`XStream.fromXML` → `StaxDriver.createParser` frames under `FileFingerprintStorage.load`). A
deletion-heavy variant needs records that point at deleted builds; it was not run.

## B. Rust services called directly

`ghz`, 500 calls/s for 20 s per run, concurrency 16, 5 runs per call; services built from this
repository's commit on the same VM, listening on loopback, no Jenkins involved.

| Call | p50 ms | p95 ms | p99 ms | Worst run p99 | Calls | Non-OK |
|---|---:|---:|---:|---:|---:|---:|
| `jr-logd` `Open` | 1.80 | 2.96 | 3.12 | 3.20 | 49,981 | 4 |
| `jr-logd` `Stat` | 0.37 | 0.57 | 0.67 | 1.91 | 49,984 | 0 |
| `jr-artifacts` `BeginArchive` | 0.40 | 2.89 | 2.98 | 3.04 | 49,985 | 3 |
| `jr-artifacts` `List` | 0.32 | 0.53 | 0.60 | 0.63 | 49,946 | 1 |
| `jr-fingerprints` `Load` | 0.38 | 0.63 | 2.58 | 2.76 | 49,994 | 2 |
| `jr-fingerprints` `Save` | 2.03 | 3.07 | 3.25 | 3.28 | 49,992 | 6 |
| `jr-events` `GetStatus` | 1.33 | 2.81 | 2.91 | 2.94 | 49,951 | 4 |

The 20 non-OK results are 19 `Unavailable` ("use of closed network connection") and 1
`Canceled`, at the end of each timed run (`ghz` reports `endReason: timeout`). They are client
teardown, but they are not proof of zero service errors either.

### Rollback latency budget

The rollback trigger ([migration plan §10.3](../../docs/10-migration-plan.md#automatic-rollback-triggers))
fires when more than 1% of unary calls take longer than `latencyBudgetMillis` ×
`latencyBudgetMultiplier` (defaults 5 ms × 2). Measured p99 per component, worst call of each,
same host:

| Adapter | Calls in the latency sample measured here | Worst p99 (median of runs) | Worst single-run p99 |
|---|---|---:|---:|
| `jr-logd` | `Open`, `Stat` (`Close`, `Delete` not measured) | 3.12 ms | 3.20 ms |
| `jr-artifacts` | `BeginArchive`, `List` (`Commit`, `Stat`, `Delete` not measured) | 2.98 ms | 3.04 ms |
| `jr-fingerprints` | `Load`, `Save` | 3.25 ms | 3.28 ms |
| `jr-events` | `GetStatus` (`Ack` not measured) | 2.91 ms | 2.94 ms |

Service-side, the 5 ms estimate holds: every measured p99 is under 3.3 ms, so the trigger at
10 ms sits about 3× above the services' own behaviour.

**Adapter-side, it does not.** In the stock-versus-migrated runs on the same VM
([report](2026-12-20-stock-vs-migrated-s.md)), the `jr-artifacts` adapter rolled itself back
from `PRIMARY` with the default budget twice: "4 of 100 calls (4.00 %) in the last 15 min took
longer" than 10 ms while builds ran at 2 builds/s, and "73 of 800 calls (9.13 %)" under 20 page
reads/s. The adapter's time includes its gRPC client, the controller's thread scheduling and
CPU contention, none of which the direct `ghz` test sees. So these numbers are not enough to set
the budget. Do not lower it below 5 ms, and measure the adapter-side p99 under load before
relying on the latency trigger for `jr-artifacts`.

## Profiles

Raw recordings are kept with the run output (`bench/results/`, not in Git): per scenario,
`controller.jfr` and async-profiler `ap-{cpu,alloc,lock,wall}.{jfr,html,collapsed}`, plus
`ap-alloc-bytes.*` weighted by bytes.

**Caveat on the CPU recordings.** In B1, B2 and the B5 console re-run, 69–83% of CPU samples are
in C2 compiler threads (`CompileBroker::compiler_thread_loop`), because attaching the profiler and
starting JFR made the JVM recompile. The shares below are of Java-thread samples only.

## Top five bottlenecks

| # | Bottleneck | Scenario | Evidence |
|---|---|---|---|
| 1 | **Artifact transfer through the remoting channel** | B4 | 5.7 controller CPUs for about 135 MiB/s. CPU profile: 61% remoting (`SingleLaneExecutorService`, `PipeWriter`, WebSocket frames), 16% `ArtifactArchiver.perform` → `StandardArtifactManager.archive` → `FilePath.copyRecursiveTo` → `readFromTar`. Other requests suffer: trigger p99 1.3 s instead of 11 ms |
| 2 | **Pipeline log streaming through the remoting channel** | B3 | 1.33 CPUs for 8.3 MiB/s of logs. CPU profile: 51% remoting, 30% `DurableTaskStep$Execution$NewlineSafeTaskListener$1.write`, 15% `FileLogStorage$IndexOutputStream.write`. Disk is idle (I/O wait 0.46%) |
| 3 | **Per-page rendering (Jelly/JEXL), including the console annotation** | B5, B6 | HTML pages cost 18–20 ms more than JSON of the same data; console page 58 ms vs 8 ms for `/consoleText`. B5 mixed profile: 44% Jelly/Stapler, 17% console annotation (`AnnotatedLargeText.writeRawLogTo` → `ConsoleAnnotationOutputStream.eol` → `ConsoleAnnotator$ConsoleAnnotatorAggregator.annotate`). In B6, `ManageJenkinsAction.getBadge` → `UpdateSiteWarningsMonitor.getActiveWarnings` was 16% of CPU: every page header re-evaluates update-site warnings for all plugins |
| 4 | **XStream loading of build and fingerprint records** | B5, B7 | 13% of Java CPU in the B5 mixed run is lazy build loading (`RunMap.retrieve` → `XmlFile.unmarshal`); B7 is about 0.4 ms per fingerprint, mostly XStream parsing |
| 5 | **Pipeline per-build overhead** | B2 | 200 KiB written per one-step build; Java CPU 34% CPS (`CpsThreadGroup.run`, `saveProgram`) and 24% remoting. Cheap at 5 builds/s (0.5 CPU), but it scales with build count |

The lock and wall recordings show no contended Jenkins lock in any scenario: over 97% of lock
samples are idle Jetty reserved threads waiting on a semaphore.

### What this means for the Phase 1 components

Roadmap exit gate: each Phase 1 component is confirmed by the data or dropped. The data says:

| Component | Stock cost found | Does the stage-3 design remove it? |
|---|---|---|
| `jr-artifacts` | Largest controller cost measured (bottleneck 1) | **Not as built.** Stage 3 still archives to the stock archive over remoting first, then uploads from the controller. The gain needs agents to upload to the service directly |
| `jr-logd` | Second largest (bottleneck 2) | **Not as built.** Logs still reach the controller over remoting and are written to the stock file first. Stage-3 reads move only `/consoleText`, which is already 8 ms |
| `jr-fingerprints` | Scan 0.4 ms per record (about 33 min for the 5M of size L, **estimate**, linear extrapolation); page reads 7 ms | Possible gain for cleanup at size L; nothing to gain at size S |
| `jr-events` | Intake p99 4.25 ms at 200/s, no effect on page latency | Nothing to gain on latency at this rate; the case rests on durability and decoupling |

Whether to keep or drop each component is a decision for the maintainers; these rows are the
evidence for it.

## Reproducibility

The exit gate asks that a re-run land within ±10%. Medians that meet it across the 5 runs:
startup (3%), B2 throughput and durations (under 3%), B3 durations, CPU and console p50 (under
6%), B5 p50 (3–12%), B7 runs 2–5 (13%, just above). Tail values do not: p99 spreads run from
6% to 176%, usually because of a single run. B4 durations vary by 21%. The tails need more runs
or longer windows before they can be used as regression thresholds.

## Limits

- Weekly 2.595 only (LTS incompatible with the pinned plugins); no JDK 25 run.
- Size S only. M and L, and B8 (24 h), were not run.
- Agents run on the same VM as the controller. B3 and B4 compete with agent CPU and with the
  agents' own disk writes.
- B2 measured a fixed 5 builds/s, not maximum throughput.
- B6 measures webhook intake; no job reacts to the events.
- B7 measures the scan; no records were deletable.
- The generator differs from docs/06: no multibranch jobs, no JUnit or git `BuildData` actions,
  and console notes that are invalid (see the correction above).
- The B5 tables for the other endpoints come from the `pipeline`-shaped home; only `CONSOLE`
  reads notes, so they are unaffected.
- The profiles are single 2–3 minute windows, one per scenario.

## Run facts

| Item | Value |
|---|---|
| Benchmark time | About 2 h 50 min of active runs (B1–B7, gRPC, the console and B4 re-runs) |
| Disk | Peak 67 GB used by the benchmark (generated homes 22 + 23 + 2.5 GB, B4 archives 10 GB per run, deleted after each run) |
| Raw results | On the VM under `~/bench-results/`, copied to `bench/results/` (git-ignored): 0.36 GB |
