# Stock Jenkins smoke profile: tiny home

This is a profiling smoke run, not the Phase 0 baseline or a Phase 1 sign-off. It validates
the real-controller path before spending the disk required by the documented S/M/L scenarios.

## Setup

Jenkins 2.595 · JDK 21.0.13 · fixed 1 GiB heap · `plugins.txt`
`a370eed476fb58b92d743d486fb250b9a7f98616a530f3b108c7bc3aca32e703` · tiny data home ·
Docker on macOS arm64 (`Mac16,12`, 10 logical CPUs, 16 GiB RAM).

The generated home used seed 1, 4 jobs, 2 folders, 8 builds, 8 artifacts, 5 fingerprints,
and 65,510 bytes. The controller ran in `jenkins/jenkins:2.595-jdk21`; the 100 pinned plugins
were installed successfully.

## Bounded page load

`jr-bench-driver pages`, 30 seconds, 5 requests/second, alternating `/login` and
`/api/json?tree=jobs[name]`:

| Metric | Result |
|---|---:|
| Planned / sent / successful | 150 / 150 / 150 |
| Achieved rate | 5.03 requests/s |
| p50 | 9.30 ms |
| p95 | 16.40 ms |
| p99 | 17.95 ms |
| Maximum | 34.99 ms |
| Mean | 10.56 ms |

Raw result: `baseline-tiny-pages.json` in the external run directory.

## JFR

JFR ran for 120 seconds with `settings=profile`; the recording is retained outside Git as
`baseline-tiny.jfr`. It contains 5,506 native samples, 1,952 allocation samples, 60 execution
samples, and 119 CPU-load samples. These counts are capture metadata, not bottleneck findings.

## Limits and next run

The host has about 28 GiB free, while the documented S preset is approximately 21 GiB before
Jenkins/plugin overhead. This smoke run therefore does not establish the S/M/L baseline,
async-profiler flame graphs, or a top-five bottleneck list. The next safe step is a dedicated
benchmark host or volume, then five repetitions per scenario with JFR and async-profiler.
