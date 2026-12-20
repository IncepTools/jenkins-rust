# Stock Jenkins S baseline: interim results (B1, B5, part of B6)

**Interim.** The Phase 0 S baseline was still running when these numbers were taken
(2026-12-20). The final report, `baseline-<jenkins-version>.md`, replaces this one when the run
ends. Medians are across 5 runs unless stated.

## Setup

Jenkins 2.595 (`jenkins/jenkins:2.595-jdk21`) · OpenJDK 21.0.13.1 · the 100 pinned plugins in
[`plugins.txt`](../plugins.txt) · S data home from `jr-bench-gen` · dedicated benchmark VM:
24 vCPU Intel Xeon Platinum 8168 (QEMU), 62 GiB RAM, 150 GB disk, Ubuntu 26.04, Docker 29.1.3.
Disk (fio): 4k random 70/30 at 102k read and 43.6k write IOPS; 1 MiB sequential at about
3.2 GB/s write and 3.4 GB/s read. Jenkins ports were bound to localhost on the VM.

## Results

### B1: controller startup (5 runs, no profiler)

| Milestone | Median (s) | Min | Max |
|---|---:|---:|---:|
| Prepared all plugins | 7.18 | 7.00 | 7.26 |
| System config loaded | 8.31 | 8.22 | 8.49 |
| Loaded all jobs | 8.59 | 8.39 | 8.70 |
| Completed initialization | 9.94 | 9.74 | 10.05 |
| First HTTP 200 | 10.52 | 10.25 | 10.57 |

With async-profiler and JFR attached, startup took 11.84 s to the first HTTP 200.

### B5: page and API latency, 20 requests/s target, 45 s, concurrency 32

| Scenario | Achieved rate/s | Errors (5 runs) | p50 ms | p95 ms | p99 ms |
|---|---:|---:|---:|---:|---:|
| Job JSON API (`APIJOB`) | 20.02 | 0 | 7.5 | 8.8 | 10.1 |
| Root JSON API (`APIROOT`) | 20.02 | 0 | 9.3 | 11.0 | 12.0 |
| Artifact download (`ARTGET`) | 20.02 | 0 | 11.3 | 13.6 | 14.7 |
| Artifact list (`ARTLIST`) | 20.01 | 0 | 25.5 | 27.2 | 28.4 |
| Console page (HTML) (`CONSOLE`) | 2.62 | 3 | 10907.8 | 22964.9 | 24030.1 |
| Console text (`CTEXT`) | 20.02 | 0 | 8.4 | 17.7 | 19.0 |
| Fingerprint page (`FP`) | 20.02 | 0 | 7.3 | 8.5 | 11.3 |
| Build history (`HIST`) | 20.01 | 0 | 26.9 | 28.3 | 30.3 |
| Job page (`JOB`) | 20.01 | 0 | 27.7 | 30.4 | 33.4 |

### B6: webhook storm (2 runs so far)

The columns are read from the run script's summary line (count, errors, p50, p95, p99, rate);
the final report will confirm them against the per-run files.

| Run | Webhooks | Errors | Rate/s | p50 ms | p95 ms | p99 ms | UI p99 quiet | UI p99 during storm |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 24,000 | 0 | 200 | 2.19 | 3.25 | 3.66 | 41.3 ms | 39.4 ms |
| 2 | 24,000 | 0 | 200 | 2.55 | 3.29 | 3.71 | 32.8 ms | 32.9 ms |

## Profiles

JFR plus async-profiler (cpu, wall, alloc, lock) were recorded during a mixed B5 run. The
recordings are kept with the raw results off the repository; the final report will name the
hot frames.

## Conclusion (interim)

- **The rendered console page is the clear bottleneck.** At a 20 requests/s target the
  controller completed only about 2.6 requests/s, with a median of about 11 s and a p99 of
  about 24 s; the driver skipped about 84% of planned requests because all 32 slots were busy.
  The plain-text console stays at a 19 ms p99. This is the `jr-logd` target for Phase 1.
- JSON API and fingerprint pages: 10–12 ms p99. Job page, build history and artifact list:
  28–33 ms p99. No errors outside the console page.
- Webhooks at 200/s are answered in under 4 ms p99 and do not move UI latency.
- These are stock numbers only; no component has been measured against them yet.
