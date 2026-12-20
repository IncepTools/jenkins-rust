# Phase 0 S baseline: interim report (stock Jenkins and the Rust services)

**Interim.** Taken on 2026-12-20 while the Phase 0 S baseline was still running. The final
report, `baseline-<jenkins-version>.md`, replaces this one when the run ends. Medians are across
5 runs unless stated.

This report answers two questions:

- **A. How fast is stock Jenkins?** This is the baseline every component is compared against.
- **B. How fast are the Rust services on their own?** Each service is called directly over gRPC,
  with no Jenkins in front.

It does **not** yet answer "is Jenkins with the Rust services faster than stock?". That needs the
same page tests run on a controller with the adapters on; see [What is still missing](#what-is-still-missing).

## Summary

| Area | Result |
|---|---|
| Stock startup | Ready in 9.9 s, first page served in 10.5 s, spread ±0.2 s over 5 runs |
| Stock JSON API and fingerprint pages | p99 10–12 ms at 20 requests/s, no errors |
| Stock job page, build history, artifact list | p99 28–33 ms |
| **Stock console page (HTML)** | **Saturated: 2.6 of 20 requests/s served, p50 10.9 s, p99 24 s** |
| Stock webhooks, 200/s for 2 minutes | 120,000 delivered over 5 runs, 0 errors, p99 3.7–4.3 ms; page latency unchanged during the burst |
| Stock cleanup scan of 10,000 build records | About 4.0 s (9.0 s from cold) |
| Rust services directly, 500 calls/s | Reads p99 0.6–2.9 ms, writes p99 3.0–3.3 ms; 20 of 349,833 calls failed, all at the end of a run |

**Main finding:** the rendered console page is the one stock page that falls over at this load,
and it is what `jr-logd` replaces. The Rust services answer far inside the 5 ms latency budget
the §10.3 rollback triggers use, so that estimate can now be replaced with measured per-call
values.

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
not in reading the log.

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

The failed calls are `Unavailable` with "use of closed network connection": `ghz` closing its
connection when each 20 s run ends, not a service error. Reads (`Stat`, `List`, `Load`) stay under
0.7 ms p50 and 2.6 ms p99; writes that sync to disk (`Open`, `Save`) are about 2 ms p50 and
3.3 ms p99.

**Effect on the rollback triggers.** The §10.3 latency trigger uses a 5 ms p99 budget with a 2×
multiplier, taken from the §10.7 estimate. Every measured call has a p99 under 3.3 ms, so the
estimate was safe. The budget can now be set per call from these numbers instead.

## What these numbers do and do not show

- **A and B are not directly comparable.** A times a full Jenkins request; B times one service
  call with no Jenkins in front. With the adapters on, a page still goes through Jenkins and the
  adapter, so its real latency will be somewhere between the two columns.
- **Where a gain is likely:** the console page (2.6 requests/s, p99 24 s on stock), because
  `jr-logd` answers its calls in about 3 ms p99. This is the first Phase 1 comparison to run.
- **Where little gain is expected:** pages already at 10–12 ms p99 on stock. The extra network
  hop could make them slightly slower, and the comparison must show this too.
- **Already good on stock:** webhooks at 200/s. The case for `jr-events` is durability and taking
  the work off the controller, not latency at this rate.

## What is still missing

| Item | State |
|---|---|
| B2–B4 (build throughput, triggered builds) | Running. B2 run 1 got HTTP 404 on all 900 requests, so it measured nothing and will be re-run |
| B7 cleanup | Re-check whether it is meant to delete records (see above) |
| Console page cost by frame | From the async-profiler recordings, in the final report |
| Stock versus migrated controller | Not started: the same B5/B6 runs on a controller with the four adapters at their top stage |
| M and L presets | Not started |
| PCT and ATH | Not started |

Raw results (per-run JSON, `pidstat`, `iostat`, JFR and async-profiler recordings) are kept off the
repository because of their size.
