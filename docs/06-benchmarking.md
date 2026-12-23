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
| Plugins | Pinned `bench/plugins.txt` (top 100 by the Jenkins Statistics install-count snapshot dated 2026-03-01), installed with `jenkins-plugin-manager`; the file hash is recorded in each report |
| Hardware | Recorded in every report: CPU model, cores, RAM, disk type, network |
| Agents | Docker inbound agents on the same network; count recorded |
| Runs | Each scenario run at least 5 times; report median and p95, plus spread |

## 6.2 Data generator (`bench/gen`)

Builds a `JENKINS_HOME` of a chosen size, written in the stock format. Each size must fit on
the benchmark machine (150 GB disk, about 78 GB free beside the S home and the tools), so M and L
scale the **counts** that load the controller (jobs, folders, build records, artifacts,
fingerprints) and keep full-size logs and artifacts only on each job's newest builds:

| Size | Jobs | Folders | Builds/job (total) | Console logs | Artifacts | Fingerprints | Disk (est.) | Files + dirs (est.) |
|---|---|---|---|---|---|---|---|---|
| S | 200 | 20 | 50 (10k) | 200 KiB on every build | 2 × 1 MiB on every build (20k) | 10k | 21.8 GiB | 0.11M |
| M | 2,000 | 200 | 150 (300k) | 1 MiB on the newest 5, 2 KiB on older builds | 5 × 256 KiB on the newest 5 (50k) | 500k | 30.4 GiB | 2.26M |
| L | 10,000 | 1,000 | 60 (600k) | 2 MiB on the newest 1, 2 KiB on older builds | 10 × 64 KiB on the newest 2 (200k) | 1M | 48.5 GiB | 4.59M |

Log sizes are averages; each build's log is 50% to 150% of it. "Disk" is the generator's
estimate with 4 KiB blocks (every file rounded up to whole blocks, every directory one block);
`jr-bench-gen --dry-run` prints it. Tests hold each preset to a **budget**: M at most 40 GiB
and 3M files and directories, L at most 56 GiB and 5M. The budgets leave room for the S home
(about 22 GB), the plugins and B4's archives (10.5 GiB per run in the
[S baseline](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md)).
The inode limit matters as much as bytes: a default ext4 file system has one inode per
16 KiB, about 9.2M on a 150 GB disk (an estimate; the VM's file system options were not
recorded, so check `df -i` before generating L).

**S is unchanged** since the Phase 0 baseline, so its reports stay comparable. Its estimate
(21.49 GiB in files) matches the 21.5 GiB the baseline report measured.

**M and L before 2026-12-23** were 2,000 jobs × 200 builds with 1 MiB logs and 5 × 5 MiB
artifacts on every build (about 10 TiB), and 10,000 jobs × 500 builds with 5 MiB logs,
10 × 20 MiB artifacts and 5M fingerprints (about 1 PiB). Neither could run on any machine the
project has, and L would also have needed over 30M inodes.

### 6.2.1 Where the numbers come from

| Dimension | Evidence | Choice |
|---|---|---|
| Jobs | Jenkins usage statistics for February 2026: 90,717,975 jobs on 248,133 reporting installations ([jobs](https://stats.jenkins.io/jenkins-stats/svg/202602-jobs.svg), [installations](https://stats.jenkins.io/jenkins-stats/svg/total-jenkins.csv)), a mean of about 366 jobs per installation (our arithmetic; no distribution per installation is published). The jenkins.io [scaling guide](https://www.jenkins.io/doc/book/scaling/architecting-for-scale/) sizes one controller at 500 jobs | Unchanged: S (200) is below the mean, M (2,000) is 4× and L (10,000) 20× the guide's controller |
| Folders | Same statistics: 3,438,672 folders, about 3.8 per 100 jobs | 10 per 100 jobs, as in S, so the item tree is a little deeper than average |
| Job mix | Same statistics: Pipeline 70.9%, freestyle 20.1%, multibranch 2.5%, Maven 1.7% | 80% Pipeline, 20% freestyle (multibranch is not generated yet) |
| Builds per job | **No public data** (the statistics don't count builds or retention settings) | An estimate: enough history that build records outnumber jobs by 50 to 150, within the inode budget |
| Log size | **No public data** | An estimate: S keeps 200 KiB; M and L keep 1 and 2 MiB on each job's newest builds (point console reads at `lastBuild`) and 2 KiB on older ones |
| Artifacts | **No public data** on sizes | Count grows with size; bytes per file shrink. B4 measures archive bytes over the wire with live builds (500 MiB each), not stored history, so stored artifacts only need to exist and be listed |
| Fingerprints | **No public data** | M unchanged (500k); L 1M instead of 5M, because each record is a file of about 560 bytes that takes its own 4 KiB block and inode |
| Plugins | Top 100 by install count, snapshot 2026-03-01 ([`bench/plugins.txt`](https://github.com/IncepTools/jenkins-rust/blob/main/bench/plugins.txt)) | Same set for every size |

Two budget rules shape the history of M and L. Both are properties of the generated data, not
Jenkins features, and both are recorded in the spec that a report quotes:

- **Older builds keep no artifacts** (`--artifact-builds`), the state a `LogRotator` with
  `artifactNumToKeep` leaves behind (`jenkins/core/src/main/java/hudson/tasks/LogRotator.java`).
  The job config carries no build discarder, so Jenkins deletes nothing during a benchmark.
- **Older builds have short logs** (`--full-log-builds`, `--old-log-bytes`). Jenkins never
  shortens a stored log; this only saves disk. Scenarios that read old builds' consoles must say
  so in their report.

**Generation time (estimate).** `jr-bench-gen` is single-threaded and spends most of its time
creating files. On an Apple M4 laptop (APFS, not the benchmark VM), one tenth of M (200 jobs,
50k fingerprints, 2.4 GiB) took 18 to 32 s in two runs, and one twentieth of L (500 jobs, 50k
fingerprints, 1.8 GiB) 29 to 43 s. Scaled up, **M takes about 3 to 6 minutes and L about 10 to
15 minutes**. This is an extrapolation, not a benchmark result; time the real run and record it
in the report.

Job mix: 60% Pipeline (Declarative), 20% multibranch, 20% freestyle. Builds carry real-looking
actions (JUnit results, git `BuildData`, causes) so heap use is realistic.

**Built:** `jr-bench-gen` ([bench/README.md](https://github.com/IncepTools/jenkins-rust/blob/main/bench/README.md#data-generator-jr-bench-gen)).
It writes these sizes as presets `s`, `m` and `l` (plus `tiny` for tests), deterministically
from a seed, with overrides for every column and for the log shape (plain, ANSI colour,
Pipeline console notes). Differences from the plan above, until they are added:

- No multibranch projects: the mix is 80% Pipeline, 20% freestyle (`--pipeline-percent`).
- Pipeline builds are scripted, one stage and one `sh` step; builds carry causes only, no
  JUnit or git `BuildData` actions, so heap per build is lower than planned.
- S is dominated by artifacts (about 20 of its 21.5 GiB). Scenarios other than B4 can use
  `--artifacts 0`; M and L fit their budgets as they are.
- Pipeline console notes are well-formed but not validly signed: the signing key is the
  controller's own secret, which the generator must never read. Jenkins reads each note's
  length fields (MAC 32 bytes, payload at most 256 bytes), fails the MAC check and drops the
  note, so the HTML console page shows the text without the note's markup. Before this fix the
  payload was random, its decoded length was random, and `ConsoleNote.readFrom` allocated up
  to 2 GiB per note. Logs generated by an older `jr-bench-gen` still have that defect:
  regenerate them before measuring `/console`.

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
