# Phase 0 S benchmark: stock Jenkins and Rust-service comparison

> **Superseded** by [baseline-2.595.md](baseline-2.595.md), the final report of these runs. It
> corrects the console-page and B4 findings below and answers the B7 question.

**Interim comparison, updated 2026-12-20 after syncing the latest run data.** Stock baseline
scenarios are complete where noted below; B2 has three valid runs. The Rust services were
benchmarked directly, without Jenkins adapters in the request path. This is not yet a
stock-versus-migrated-controller result. Medians are across 5 runs unless stated.

This report distinguishes three questions:

- **A. How fast is stock Jenkins?** These are full Jenkins request-path baselines.
- **B. How fast are the Rust services on their own?** Each service is called directly over gRPC,
  with no Jenkins or adapter in front.
- **C. How much faster is Jenkins with the Rust services?** Not measured yet. That requires
  running the same end-to-end scenarios on a controller with the adapters enabled.

Do not treat a fast service RPC as an end-to-end Jenkins improvement. The adapter, controller
work, data path, and complete user request must be included in the comparison.

## Summary

| Area | Result |
|---|---|
| Stock startup | Ready in 9.9 s, first page served in 10.5 s, spread ±0.2 s over 5 runs |
| Stock JSON API and fingerprint pages | p99 10–12 ms at 20 requests/s, no errors |
| Stock job page, build history, artifact list | p99 28–33 ms |
| **Stock console page (HTML)** | **Saturated: 2.6 of 20 requests/s served, p50 10.9 s, p99 24 s** |
| Stock webhooks, 200/s for 2 minutes | 120,000 delivered over 5 runs, 0 errors, p99 3.7–4.3 ms; page latency unchanged during the burst |
| Stock cleanup scan of 10,000 build records | About 4.0 s (9.0 s from cold) |
| Stock build-trigger test (B2) | 3 runs; 900/900 trigger requests succeeded per run; 900 builds completed per run |
| Rust services directly, 500 calls/s | 349,833 calls; p99 0.6–3.3 ms; 20 end-of-run client disconnect/cancellation outcomes |
| **Measured end-to-end improvement from Rust adapters** | **Not determined: no paired migrated-controller run is present in the captured data** |

**Main finding:** the stock HTML console page is the obvious outlier, but that does not prove
`jr-logd` will remove its bottleneck. A plain-text console request is already fast, and the
controller profile points to HTML rendering and template/object lookup work. The Rust RPC results
show that the service calls are fast in isolation; only the paired end-to-end run can measure the
user-visible gain or regression.

## Setup

| Item | Value |
|---|---|
| Jenkins | 2.595 (`jenkins/jenkins:2.595-jdk21`) |
| Java | OpenJDK 21.0.13.1 |
| Plugins | the 100 pinned in [`plugins.txt`](../plugins.txt) |
| Data | S home from `jr-bench-gen` |
| Machine | dedicated VM: 24 vCPU Intel Xeon Platinum 8168 (QEMU), 62 GiB RAM, 150 GB disk, Ubuntu 26.04, Linux 7.0, Docker 29.1.3 |
| Disk (fio) | 4k random 70/30: 102k read and 43.6k write IOPS; 1 MiB sequential: about 3.2 GB/s write and 3.4 GB/s read |
| Page and webhook load | `jr-bench-driver` |
| gRPC load | `ghz`, 500 calls/s for 20 s per run, services on localhost |
| Profiling | JFR on the controller plus async-profiler (cpu, wall, alloc, lock) in a separate run, so profiled numbers never mix with measured ones |
| Exposure | Jenkins and service ports bound to localhost on the VM |

## What differs between the two systems

| Area | Stock Jenkins | Jenkins with the Rust adapters (comparison configuration) |
|---|---|---|
| Controller and plugins | Jenkins 2.595 on Java 21 handles requests and runs the existing plugins | The same Jenkins controller, Java runtime, plugins, and Jenkins extension points remain |
| Console logs | Jenkins/plugin log storage and controller-side reads | `jr-logd` is intended to own the migrated log path; the Jenkins adapter still handles Jenkins-facing behavior |
| Artifacts | Default archive data and downloads pass through Jenkins and its local storage | `jr-artifacts` handles the migrated artifact path through its adapter |
| Fingerprints | Jenkins' file-based XML fingerprint store | `jr-fingerprints` handles the migrated fingerprint path through its adapter |
| Webhooks | Provider plugin endpoints and event handling run on Jenkins | `jr-events` accepts and queues events, then `DELIVER` forwards them to plugin endpoints; it does not replace plugin behavior |
| Build execution, queue, UI | Java/Jenkins | Still Java/Jenkins; these are not replaced by the four services |
| Data and request path | The controller is the storage and execution path for the tested stock features | Some operations add an adapter-to-service gRPC hop; depending on the operation, data may also traverse the service |

The planned comparison sets logd, artifacts, and fingerprints to their `PRIMARY` stage and
events to `DELIVER`. The build data must be created through that migrated controller: previously
generated stock build data is not automatically in the Rust stores, and falling back to stock
data would make a supposed Rust comparison misleading.

The services are not a Rust rewrite of Jenkins. Jenkins still owns job/config loading, queue and
scheduling, Pipeline execution, permissions, and the Stapler/Jelly UI. The intended gain is to
move selected storage or webhook work away from the controller. The trade-off is that an adapter
and service call can add latency; the benefit, if any, must appear in complete request latency,
controller resource use, or both.

## A. Stock Jenkins

### B1: controller startup

| Milestone | Median (s) | Min | Max |
|---|---:|---:|---:|
| Started initialization | 3.05 | 3.00 | 3.19 |
| Listed all plugins | 3.33 | 3.27 | 3.47 |
| Prepared all plugins | 7.18 | 7.00 | 7.26 |
| Started all plugins | 7.20 | 7.02 | 7.28 |
| System config loaded | 8.31 | 8.22 | 8.49 |
| Loaded all jobs | 8.59 | 8.39 | 8.70 |
| Completed initialization | 9.94 | 9.74 | 10.05 |
| First HTTP 200 | 10.52 | 10.25 | 10.57 |

Preparing the 100 plugins takes about 3.9 s, the largest single step. With the profilers attached,
startup took 11.84 s to the first HTTP 200.

### B2: build trigger and completion (3 valid runs)

Each run targeted 5 build triggers/s for 180 s (900 planned requests), round-robin over 100 jobs.
All 900 trigger requests succeeded and all 900 corresponding builds were recorded as `SUCCESS`
in each run. These are stock-controller results, not a comparison with Rust; build scheduling and
execution remain in Jenkins in the planned hybrid system.

| Run | Trigger p50 ms | Trigger p95 ms | Trigger p99 ms | Trigger rate/s | Builds completed | Median build duration ms | Median queue time ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1 | 8.65 | 10.93 | 21.16 | 5.005 | 900 | 1,332 | 1 |
| 2 | 9.02 | 11.54 | 21.37 | 5.005 | 900 | 1,326 | 1 |
| 3 | 7.93 | 9.63 | 11.44 | 5.005 | 900 | 1,326 | 1 |

The earlier failed attempt is not included. The currently synced `trigger-1..3.json` and
`builds-1..3.json` are valid successful runs; B2 has three runs, not the five used for the other
baseline scenarios.

### B5: page and API latency

Each scenario: target 20 requests/s for 45 s (900 planned), concurrency 32.

| Scenario | Achieved rate/s | Sent | Skipped (all slots busy) | Errors (5 runs) | p50 ms | p95 ms | p99 ms | max ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Job JSON API (`APIJOB`) | 20.02 | 900 | 0 | 0 | 7.5 | 8.8 | 10.1 | 62.2 |
| Root JSON API (`APIROOT`) | 20.02 | 900 | 0 | 0 | 9.3 | 11.0 | 12.0 | 57.3 |
| Artifact download (`ARTGET`) | 20.02 | 900 | 0 | 0 | 11.3 | 13.6 | 14.7 | 68.0 |
| Artifact list (`ARTLIST`) | 20.01 | 900 | 0 | 0 | 25.5 | 27.2 | 28.4 | 84.8 |
| **Console page, HTML (`CONSOLE`)** | **2.62** | **148** | **752** | **3** | **10,908** | **22,965** | **24,030** | **27,900** |
| Console text (`CTEXT`) | 20.02 | 900 | 0 | 0 | 8.4 | 17.7 | 19.0 | 30.8 |
| Fingerprint page (`FP`) | 20.02 | 900 | 0 | 0 | 7.3 | 8.5 | 11.3 | 63.4 |
| Build history (`HIST`) | 20.01 | 900 | 0 | 0 | 26.9 | 28.3 | 30.3 | 45.0 |
| Job page (`JOB`) | 20.01 | 900 | 0 | 0 | 27.7 | 30.4 | 33.4 | 57.2 |

The console page is the outlier by three orders of magnitude. The same log as plain text
(`CTEXT`) is served at full rate with a 19 ms p99, so the cost is in rendering the HTML page,
not simply in reading the log. This is important when evaluating `jr-logd`: moving log storage
may reduce storage work, but the available profile suggests Jenkins-side rendering work remains.

A profiled run mixing all scenarios for 125 s reached only 13.1 of 20 requests/s (p50 41 ms,
p99 11.7 s): the console requests hold the request slots and slow everything else down.

### B6: webhook storm

200 webhooks/s for 120 s (24,000 per run), concurrency 256, with page latency measured before
(quiet) and during (storm) the burst.

| Run | Sent | OK | p50 ms | p95 ms | p99 ms | max ms | Page p99, quiet | Page p99, storm |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 24,000 | 24,000 | 2.19 | 3.25 | 3.66 | 639.9 | 41.3 ms | 39.4 ms |
| 2 | 24,000 | 24,000 | 2.55 | 3.29 | 3.71 | 14.7 | 32.8 ms | 32.9 ms |
| 3 | 24,000 | 24,000 | 3.07 | 4.09 | 4.26 | 16.6 | 34.0 ms | 29.9 ms |
| 4 | 24,000 | 24,000 | 2.97 | 3.86 | 4.25 | 14.5 | 32.1 ms | 29.9 ms |
| 5 | 24,000 | 24,000 | 3.25 | 4.18 | 4.33 | 18.1 | 29.3 ms | 30.7 ms |

During the storm the controller used a median of 47% of one CPU (short peaks of about 8 CPUs),
up to 5.7 GiB resident memory, and wrote about 5 MB per run. At this rate webhooks are not a
stock bottleneck. The run 1 maximum of 640 ms is a one-off from the first run.

### B7: build-record cleanup scan

| Run | Duration (ms) | Records before | Records after |
|---|---:|---:|---:|
| 1 | 9,047 | 10,000 | 10,000 |
| 2 | 3,964 | 10,000 | 10,000 |
| 3 | 4,031 | 10,000 | 10,000 |
| 4 | 4,393 | 10,000 | 10,000 |
| 5 | 3,841 | 10,000 | 10,000 |

Median 4.0 s; run 1 included a cold cache. Each run read about 41 MB from disk, with the controller
using a median of 0.8 CPU. **Open:** the record count does not change, so the scan deleted
nothing. The final report must say whether this is a measure-only scan by design or a broken
cleanup.

### Controller profile (mixed B5 run)

The hottest Java methods in the controller's JFR recording were collection and string work:
`HashMap` iteration, lookup, resize and insert (about 18% of samples together), `String.equals`
and `hashCode` (about 8%), `PluginManager.getPlugin` (1.9%) and Apache Commons Jelly tags (about
3%). That pattern is page rendering: Jelly templates looking up plugins and objects per request.
GC pauses stayed short, the longest old-generation pause being 83.5 ms. The final report will
attribute the console page's cost to specific frames using the async-profiler wall and lock
recordings.

## B. Rust services called directly

500 calls/s for 20 s per run with `ghz`, 5 runs per call, services on the same VM.

| Call | Runs | Calls/s | Total calls | p50 ms | p95 ms | p99 ms | Slowest ms | Failed |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `jr-logd` `Open` | 5 | 500 | 49,981 | 1.80 | 2.96 | 3.12 | 18.7 | 4 |
| `jr-logd` `Stat` | 5 | 500 | 49,984 | 0.37 | 0.57 | 0.67 | 3.5 | 0 |
| `jr-artifacts` `BeginArchive` | 5 | 500 | 49,985 | 0.40 | 2.89 | 2.98 | 4.6 | 3 |
| `jr-artifacts` `List` | 5 | 500 | 49,946 | 0.32 | 0.53 | 0.60 | 3.3 | 1 |
| `jr-fingerprints` `Load` | 5 | 500 | 49,994 | 0.38 | 0.63 | 2.58 | 8.6 | 2 |
| `jr-fingerprints` `Save` | 5 | 500 | 49,992 | 2.03 | 3.07 | 3.25 | 22.7 | 6 |
| `jr-events` `GetStatus` | 5 | 500 | 49,951 | 1.33 | 2.81 | 2.91 | 4.4 | 4 |

The 20 non-OK outcomes comprise 19 `Unavailable` errors with "use of closed network connection"
and one `Canceled` result ("the client connection is closing"). They occur at the timed run
boundary (`ghz` reports `endReason: timeout`); treat them as client teardown outcomes, not as
zero-error service evidence. Reads (`Stat`, `List`, `Load`) stay under 0.7 ms p50 and 2.6 ms p99;
writes that sync to disk (`Open`, `Save`) are about 2 ms p50 and 3.3 ms p99.

**Effect on the rollback triggers.** The §10.3 latency trigger uses a 5 ms p99 budget with a 2×
multiplier, taken from the §10.7 estimate. Every measured call has a p99 under 3.3 ms, so the
estimate was safe. The budget can now be set per call from these numbers instead.

## How much improvement is measured?

**No end-to-end improvement percentage can be calculated from the current data.** The stock
numbers time full Jenkins requests, while the Rust figures time individual localhost gRPC calls
at a different offered load. Subtracting or dividing those values would compare different work
and would omit the adapter, Jenkins rendering, serialization, and any extra data movement.

| Area | What is measured | What can be concluded now |
|---|---|---|
| Console HTML | Stock p99 24.0 s at a 20/s target; only 2.62/s achieved. Plain text p99 is 19 ms at the full target rate. `jr-logd` `Open` p99 is 3.12 ms in a direct 500/s RPC test. | A severe stock HTML-path problem exists. The `Open` RPC is not the console request, so no page speedup or percentage is established. Profile evidence points to rendering/template work that remains in Jenkins. |
| Job/API/fingerprint pages | Stock p99 10–12 ms for the faster endpoints; `jr-fingerprints` direct `Load` p99 is 2.58 ms. | The RPC is quick in isolation. No comparable adapter-backed page measurement exists; the extra hop could erase or exceed the service-side saving. |
| Artifact list and download | Stock p99 28.4 ms for list and 14.7 ms for download; direct `List` p99 0.60 ms and `BeginArchive` p99 2.98 ms. | These are different calls and `BeginArchive` is not a download. No end-to-end gain is established. |
| Webhooks | Stock Jenkins receives 200/s for 120 s in each of 5 runs, with 0 errors and p99 3.66–4.33 ms. The Rust test measured `GetStatus`, not webhook intake/delivery. | Stock is already fast at this tested rate. For `jr-events`, measure durability, delivery behavior, and controller CPU/thread relief as well as latency. |
| Build triggers | Stock completed 900/900 triggers and builds in each of 3 runs at 5/s. | No Rust service owns build execution; this is a stock reference, not a measured improvement. |
| Controller resources | Stock resource snapshots exist for selected runs. No paired stock-versus-adapter CPU, memory, or disk measurements are present. | Resource savings are also unquantified. |

All seven direct RPC p99s are below the current 5 ms rollback-budget estimate; the slowest is
`jr-fingerprints.Save` at 3.25 ms, 1.75 ms below that estimate. This validates the standalone
RPC latency against that provisional budget, not the full adapter request path.

## What is still missing

| Item | State |
|---|---|
| B2 (build triggers) | Three valid stock runs captured; five-run target not yet met |
| B3 and B4 | No corresponding run results are in the synced data |
| B7 cleanup | Records remain 10,000 before and after each run; establish whether this is intentionally a scan-only test or a broken deletion test |
| Console page cost by frame | JFR/async-profiler files exist, but the current report only has aggregate profile findings; inspect the flame graphs before attributing the full console delay |
| Stock versus migrated controller | Not present. Run the same full B5/B6 scenarios with the adapters enabled and prove calls hit the Rust services using counters |
| Controller/service CPU, memory, disk | No paired measurements for the migrated setup |
| M and L presets | Not run |
| PCT and ATH | Not run |

Raw results (per-run JSON, `pidstat`, `iostat`, JFR and async-profiler recordings) are kept off the
repository because of their size.
