# Benchmarks

Status: **Phase 0 done for size S** (roadmap 0.1–0.6). The stock baseline for Jenkins 2.595 with
the pinned plugins, scenarios B1–B7 with JFR and async-profiler, is in
[`reports/baseline-2.595.md`](reports/baseline-2.595.md). Not run yet: sizes M and L, B8, the LTS
line (the pinned plugins need Jenkins 2.589 or later) and JDK 25.

The rules and scenarios are in [docs/06-benchmarking.md](../docs/06-benchmarking.md). No
performance claim is made without a report in [`reports/`](reports/).

## Layout

| Path | What |
|---|---|
| [`gen/`](gen/) | `jr-bench-gen`: writes a synthetic, deterministic `JENKINS_HOME` (workspace crate) |
| [`driver/`](driver/) | `jr-bench-driver`: fixed-rate build triggers, page reads and signed webhooks, with a JSON latency report (workspace crate) |
| [`plugins.txt`](plugins.txt) | Top-100 plugin set for `jenkins-plugin-manager`, ranked from Jenkins Statistics and pinned to the update center snapshot |
| [`reports/`](reports/) | Benchmark reports; start from [`reports/TEMPLATE.md`](reports/TEMPLATE.md) |
| `results/` | Raw run output (ignored by git) |

Both tools are ordinary workspace members, so `cargo build`, `cargo test` and `cargo clippy`
cover them. Their crate names use the `jr-` prefix like every other crate.

## Data generator: `jr-bench-gen`

```sh
# Look first: prints the resolved settings and an estimate of the bytes it would write.
cargo run --release -p jr-bench-gen -- --preset s --out /tmp/jh-s --dry-run
# Write it. The directory must be missing or empty.
cargo run --release -p jr-bench-gen -- --preset s --seed 1 --out /tmp/jh-s
```

| Option | Meaning |
|---|---|
| `--preset tiny\|s\|m\|l` | Sizes from [docs/06 §6.2](../docs/06-benchmarking.md#62-data-generator-benchgen); `tiny` is for tests |
| `--seed N` | Same seed and options give byte-identical files (default 1) |
| `--jobs`, `--folders`, `--max-folder-depth`, `--builds` | Item tree and history overrides |
| `--log-bytes`, `--log-shape plain\|ansi\|pipeline` | Average log size (each build 50–150% of it) and line shape |
| `--full-log-builds`, `--old-log-bytes` | How many of each job's newest builds get `--log-bytes` logs, and the average log size of the older ones (M and L: 5 and 1 full, 2 KiB older; S: every build full) |
| `--artifacts`, `--artifact-bytes` | Archived files per build and their size |
| `--artifact-builds` | How many of each job's newest builds keep artifacts; older ones have none (M: 5, L: 2; S: every build) |
| `--fingerprints` | Records under `fingerprints/` |
| `--pipeline-percent` | Share of Pipeline jobs; the rest are freestyle (default 80) |

**Sizes.** `--dry-run` prints the estimated files, directories, bytes and disk use (4 KiB
blocks), and each preset's budget. Estimated disk use: `s` 21.8 GiB (mostly artifacts; use
`--artifacts 0` unless the scenario is B4), `m` 30.4 GiB and 2.26M files and directories, `l`
48.5 GiB and 4.59M. M and L are held to budgets of 40 GiB / 3M and 56 GiB / 5M by tests, so
they fit the benchmark VM; check `df -h` and `df -i` first. Overrides can exceed a budget, and
`--dry-run` says so. Generation takes an estimated 3 to 6 minutes for `m` and 10 to 15 for `l`.
[docs/06 §6.2](../docs/06-benchmarking.md#62-data-generator-benchgen) has the evidence for
each number, the rules for older builds, and the M and L definitions before 2026-12-23
(about 10 TiB and 1 PiB).

### What it writes

```text
<out>/
  jobs/<folder>/config.xml                          CloudBees folder
  jobs/<folder>/jobs/<job>/config.xml               freestyle <project> or Pipeline <flow-definition>
  jobs/.../<job>/nextBuildNumber                    "<n>\n"
  jobs/.../<job>/builds/<n>/build.xml               <build> or <flow-build>
  jobs/.../<job>/builds/<n>/log                     console log
  jobs/.../<job>/builds/<n>/log-index               Pipeline only: "<offset> <node>" lines
  jobs/.../<job>/builds/<n>/workflow-completed/flowNodeStore.xml   Pipeline only: flow graph
  jobs/.../<job>/builds/<n>/archive/target/artifact-<k>.bin
  fingerprints/<xx>/<yy>/<28 hex>.xml
```

Times start at 2026-01-01 UTC and never depend on the clock. Artifacts and fingerprint ids
are pseudo-random bytes from the seed (`SplitMix64`, written out in the crate so the output
can't change with a dependency update).

### Where each format was checked

| File | Checked against |
|---|---|
| Freestyle `config.xml` | `jenkins/` core: `<project>` alias in `hudson.model.Items`, fields of `AbstractProject`/`Project`, `hudson.tasks.Shell` (`CommandInterpreter.command`), `ArtifactArchiver` fields; layout of the test resource `hudson/model/CauseTest/jobs/fs/config.xml` |
| Freestyle `build.xml` | `<build>` alias in `hudson.model.Run`; `Run`/`AbstractBuild` fields; `CauseAction.causeBag`, `Cause$UserIdCause`, `TimerTrigger$TimerTriggerCause`; layout of `CauseTest/jobs/fs/builds/1/build.xml` |
| `nextBuildNumber` | `Job.onLoad` reads it with `readTrim`; test resources hold `"<n>\n"` |
| `builds/<n>/log`, `archive/` | `Run.getLogFile` (`log`), `Run.getArtifactsDir` (`archive`) and the default `StandardArtifactManager` |
| Fingerprints | `FileFingerprintStorage.save` (fast path, written line by line) and `getFingerprintFile` (`xx/yy/<rest>.xml`); `RangeSet` serialization; date pattern from XStream 1.4.21's `DateConverter` (`yyyy-MM-dd HH:mm:ss.S z`, UTC) |
| Console notes | `ConsoleNote` (`encodeToBytes`/`readFrom`): `PREAMBLE_STR`/`POSTAMBLE_STR` around base64 of the signed layout (MAC length -32, a 32-byte MAC, payload length, payload). Lengths are consistent and the payload is at most 256 bytes. The MAC and payload are random, because the signing key is the controller's secret, so Jenkins fails the MAC check and drops the note cheaply |
| Pipeline `config.xml`, `build.xml`, `flowNodeStore.xml`, `log-index` | Not in `jenkins/` (plugins). Checked against the workflow-support 1035 **test resources** (sample `JENKINS_HOME`s inside its tests jar), `javap` on the workflow-job 1624, workflow-api 1429 and workflow-cps 4403 jars (`flow-build` alias, `FlowEndNode`/`BlockEndNode`/`StepStartNode` fields, `CpsFlowExecution` fields and the `workflow-completed` directory name), and the `log-index` reader in workflow-api's `FileLogStorage` |
| Folder `config.xml` | **Not checked** against source (only the compiled cloudbees-folder jar was available). Minimal: description, properties, health metrics; the plugin is expected to fill in default views |

Known gaps, all to be confirmed by loading a generated home in a real Jenkins (roadmap 0.5):

- **Multibranch projects** are not generated (they need branch-api's layout and an SCM
  source). docs/06 asks for 20%; that share is Pipeline for now.
- Pipeline builds are completed scripted runs of one stage and one `sh` step, not Declarative
  graphs. Builds carry a cause only: no git `BuildData` or JUnit results (plugin formats not
  checked yet), so heap per build is lower than in a real controller.
- Fingerprint records are independent of the artifacts (random ids, realistic usages).
- No `plugin="name@version"` attributes are written: the generator doesn't invent versions.

## Load driver: `jr-bench-driver`

Open-loop: request *i* is due at `start + i / rate`. When `--concurrency` requests are already
in flight, the slot is skipped and counted (`skipped_saturated`) instead of delayed, so an
overloaded controller shows up in the report. Latency is measured from the due time.

```sh
export JR_BENCH_JENKINS_USER=bench          # API-token auth; never put tokens in flags
export JR_BENCH_JENKINS_TOKEN=...           # read from the environment only, never logged
jr-bench-driver builds --jenkins http://localhost:8080 --jobs-file jobs.txt \
  --rate 5 --duration-secs 120 --concurrency 32 --out results/b2-builds.json

jr-bench-driver pages --jenkins http://localhost:8080 \
  --path '/job/folder-0001/job/job-00001/' --path '/api/json?tree=jobs[name]' \
  --rate 20 --duration-secs 60

export JR_BENCH_WEBHOOK_SECRET=...          # the secret configured in the GitHub plugin
jr-bench-driver webhooks --url http://localhost:8080/github-webhook/ \
  --rate 200 --duration-secs 120 --concurrency 256 --repos 100     # B6
```

| Mode | Request |
|---|---|
| `builds` | `POST /job/<a>/job/<b>/build?delay=0sec`, round-robin over the jobs. A crumb from `/crumbIssuer/api/json` (and its session cookie) is sent when the controller issues one |
| `pages` | `GET <path>`, round-robin over the paths; the body is read fully |
| `webhooks` | `POST` of a GitHub `push` event with `X-GitHub-Event`, `X-GitHub-Delivery` and `X-Hub-Signature-256` (HMAC-SHA256 of the body). Payloads use placeholder repositories on `example.invalid` |

The report (stdout or `--out`) has `planned`, `sent`, `ok`, `skipped_saturated`, `errors` by
kind (`http_<status>`, `connect`, `timeout`, ...), `latency_ms` (`min`, `p50`, `p95`, `p99`,
`max`, `mean`) and `achieved_rate`. Redirects are not followed: a redirect to a login page is
an answer, not a success in disguise; check `ok` against your expectations.

Tests run the driver only against a local fake server (axum on `127.0.0.1`); nothing contacts
a real Jenkins or the network.

## Profiling runs and the baseline

The S baseline ran on a dedicated VM ([report](reports/baseline-2.595.md), which lists the
setup in full). The core commands (`<...>` are placeholders):

```sh
# 1. Data (size S, without the 20 GiB of artifacts for the non-artifact scenarios).
cargo run --release -p jr-bench-gen -- --preset s --seed 1 --artifacts 0 --out /srv/bench/jh-s

# 2. Plugins (after plugins.txt is refreshed and pinned).
jenkins-plugin-cli --war jenkins.war --plugin-file bench/plugins.txt \
  --plugin-download-directory /srv/bench/jh-s/plugins

# 3. Jenkins with JFR (docs/06 §6.4); fixed heap per scenario.
JENKINS_HOME=/srv/bench/jh-s java -Xms4g -Xmx4g \
  -XX:StartFlightRecording=duration=600s,filename=results/<scenario>.jfr,settings=profile \
  -jar jenkins.war --httpPort=8080

# 4. async-profiler on the running controller: CPU, alloc, lock and wall.
asprof -e cpu   -d 120 -f results/<scenario>-cpu.html   <jenkins-pid>
asprof -e alloc -d 120 -f results/<scenario>-alloc.html <jenkins-pid>
asprof -e lock  -d 120 -f results/<scenario>-lock.html  <jenkins-pid>
asprof -e wall  -d 120 -f results/<scenario>-wall.html  <jenkins-pid>

# 5. Load, then write bench/reports/baseline-<jenkins-version>.md from reports/TEMPLATE.md.
```

Run each scenario at least 5 times (docs/06 §6.1) and keep JFR files and flame graphs out of
git (release assets).

Lessons from the S run:

- Before a024626 the `pipeline` log shape wrote console notes with random payloads.
  `ConsoleNote.readFrom` sized arrays from those bytes, so the HTML console page allocated up to
  GiBs. Notes are now well-formed and bounded. Regenerate older homes before measuring `/console`.
- `archiveArtifacts` stores a symbolic link as a link. Copy the file into the workspace for B4.
- B7 deletes nothing when every fingerprint points at an existing build; it then measures the
  scan only.
- Attaching async-profiler makes the JVM recompile; the first CPU window is mostly C2 compiler
  threads. Read Java-thread samples, or profile later in the run.
