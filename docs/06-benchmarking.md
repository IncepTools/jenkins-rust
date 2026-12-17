# 6. Benchmarking

Status: **Draft**

**Rule:** no performance claim goes into a release note, README, or JEP without a benchmark
report in `bench/reports/` that compares it against the stock baseline on the same hardware,
Jenkins version, and plugin set.

## 6.1 Test environment

| Item | Value |
|---|---|
| Jenkins | Current LTS **and** latest weekly, same version for baseline and candidate |
| JDK | Temurin 21 (and 25 as a second run) |
| Heap | Fixed `-Xms`=`-Xmx` per scenario so GC behaviour is comparable |
| Plugins | Pinned `bench/plugins.txt` (~100 most-installed), installed with `jenkins-plugin-manager`. **The current file is a placeholder**: written offline, not ranked by real install counts, versions not pinned yet |
| Hardware | Recorded in every report: CPU model, cores, RAM, disk type, network |
| Agents | Docker inbound agents on the same network; count recorded |
| Runs | Each scenario run at least 5 times; report median and p95, plus spread |

## 6.2 Data generator (`bench/gen`)

Builds a `JENKINS_HOME` of a chosen size, written in the stock format:

| Size | Jobs | Folders | Builds/job | Avg log | Artifacts/build | Fingerprints |
|---|---|---|---|---|---|---|
| S | 200 | 20 | 50 | 200 KiB | 2 × 1 MiB | 10k |
| M | 2,000 | 200 | 200 | 1 MiB | 5 × 5 MiB | 500k |
| L | 10,000 | 1,000 | 500 | 5 MiB | 10 × 20 MiB | 5M |

Job mix: 60% Pipeline (Declarative), 20% multibranch, 20% freestyle. Builds carry real-looking
actions (JUnit results, git `BuildData`, causes) so heap use is realistic.

**Built:** `jr-bench-gen` ([bench/README.md](https://github.com/IncepTools/jenkins-rust/blob/main/bench/README.md#data-generator-jr-bench-gen)).
It writes these sizes as presets `s`, `m` and `l` (plus `tiny` for tests), deterministically
from a seed, with overrides for every column and for the log shape (plain, ANSI colour,
Pipeline console notes). Differences from the plan above, until they are added:

- No multibranch projects: the mix is 80% Pipeline, 20% freestyle (`--pipeline-percent`).
- Pipeline builds are scripted, one stage and one `sh` step; builds carry causes only, no
  JUnit or git `BuildData` actions, so heap per build is lower than planned.
- The sizes are dominated by artifacts: S is about 21 GiB, M about 10 TiB, L about 1 PiB.
  Scenarios other than B4 should use `--artifacts 0` or smaller artifacts.

Where each file format was checked is listed in [bench/README.md](https://github.com/IncepTools/jenkins-rust/blob/main/bench/README.md#where-each-format-was-checked).

## 6.3 Scenarios

| ID | Scenario | Main metrics | Goal |
|---|---|---|---|
| B1 | Cold start | Time to `COMPLETED` milestone and to first HTTP 200; time per `InitMilestone` | G2 |
| B2 | Steady build load | Builds/min at fixed agent count; controller CPU; heap after full GC; disk write bytes/build | G1, G3 |
| B3 | Log heavy | 50 concurrent builds each writing 10 MiB/min; controller I/O wait; console page p99 | G3, G4 |
| B4 | Artifact heavy | 20 concurrent builds archiving 500 MiB; controller network bytes; time to archive | G3 |
| B5 | UI and API read | p50/p99 for job page, build history, `/api/json?tree=...`, console, artifact listing | G4 |
| B6 | Webhook storm | 200 events/s for 2 min; event-to-queue latency; UI p99 during storm | G5 |
| B7 | Fingerprint cleanup | Duration of cleanup on size L; controller CPU | G1 |
| B8 | Long run | 24 h of B2; heap trend, file count trend | G1 |

## 6.4 Tools

- **JDK Flight Recorder:** `-XX:StartFlightRecording=duration=…,filename=…,settings=profile`
- **async-profiler:** CPU, allocation, lock and wall-clock flame graphs
- **Load:** `k6` (HTTP), and `jr-bench-driver` (`bench/driver`, **built**): fixed-rate,
  open-loop build triggers (API token and crumb), page reads, and GitHub webhooks signed with
  `X-Hub-Signature-256`; JSON report with p50/p95/p99 and errors
  ([usage](https://github.com/IncepTools/jenkins-rust/blob/main/bench/README.md#load-driver-jr-bench-driver))
- **System:** `pidstat`, `iostat`, cgroup stats when containerised
- **Jenkins:** the Metrics plugin and Prometheus plugin for queue length, executor usage, and HTTP timings

## 6.5 Report template (`bench/reports/<date>-<component>.md`)

A copy to start from is in [bench/reports/TEMPLATE.md](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/TEMPLATE.md).

```
# <Component> vs baseline: <scenario IDs>

## Setup
Jenkins <ver> · JDK <ver> · heap <n> · plugins.txt <hash> · data size <S/M/L> · hardware <...>

## Results
| Metric | Baseline (median / p95) | Candidate (median / p95) | Change |
|---|---|---|---|

## Profiles
Links to flame graphs and JFR files (stored as release assets, not in git).

## Conclusion
Does it meet the goal? Anything that got worse?
```

## 6.6 Regression guard

Once a component ships, CI runs a short form of its scenarios (size S) on each release candidate
and fails when a tracked metric gets worse by more than a set threshold (for example 10%) against
the last release.
