# Equivalence scenarios (`jr-diff`)

`jr-diff` (source: [`tools/diff/`](../../tools/diff/)) runs one scripted workload against two
controllers: **left** is stock, **right** has the component enabled. It diffs HTTP status codes
and headers, API JSON, console bytes, artifact hashes and CLI output.

Each scenario is a file here: `<component>-<name>.toml` with the workload steps, the surfaces to
compare, and the reviewed list of normalised volatile fields.

Design: [Migration plan §10.5](../../docs/10-migration-plan.md#105-equivalence-verification).

## Run every scenario locally: `make equivalence`

```bash
make equivalence                            # build, start, run the golden jobs, diff every scenario
docker compose --profile equivalence down   # stop, keeping the volumes
```

| Step | What happens |
|---|---|
| 1. `make up-equivalence` | Starts the compose profile `equivalence` ([`compose.yaml`](../../compose.yaml)): `jenkins-stock` on `127.0.0.1:18080`, `jenkins-migrated` on `127.0.0.1:18081`, and four services `eq-jr-*` used only by the migrated controller |
| 2. `jr-diff check` | Validates every scenario against the [golden corpus](../golden/corpus.toml) |
| 3. [`run_golden.py`](../golden/run_golden.py) | Waits for both controllers and for the migrated adapters to report their services UP, deletes and recreates the [golden jobs](../golden/jobs/) through the REST API (so each run replaces the adapters' stale copies of build 1), runs build 1 of each on both, and fails unless the migrated adapters verified every build's copies |
| 4. `jr-diff run` | Runs every scenario; `*-anonymous.toml` without credentials, the others as `admin`. Reports go to stdout and `target/equivalence/<scenario>.json` |

The admin password comes from `.env.jenkins-admin-password`, the git-ignored file `make
up-jenkins` generates; it is never printed or passed as a flag.

### Setup choices

| Choice | Decision | Why |
|---|---|---|
| Stock side | Adapters **not installed**: image target `stock` of [`docker/jenkins.Dockerfile`](../../docker/jenkins.Dockerfile), the same image minus the adapter plugins | "Installed but disabled" is itself something to prove equal to stock (corpus case `microvm-toggle-off` asks the same of the microVM plugin). A reference that already contains the adapters could hide a difference they cause just by being loaded |
| Migrated side | `PRIMARY` for jr-logd, jr-artifacts and jr-fingerprints (with `jrFingerprintStorage` selected), `DELIVER` for jr-events ([`migrated.yaml`](../../docker/jenkins/equivalence/migrated.yaml)) | The furthest stage each adapter implements. Stage 4 does not exist yet. `DELIVER` forwards nothing here: no provider is configured and no SCM can reach a laptop, but its filter and subscriber run |
| Configuration | One JCasC file for both ([`common.yaml`](../../docker/jenkins/equivalence/common.yaml)) plus one small file per side; mounted, not baked into the image | The only intended difference between the sides is the adapters. Location URLs differ because the ports differ |
| Services | Own `eq-jr-*` services and volumes, nothing shared with `make up` / `make up-jenkins` | A copy stored by the `jenkins` profile controller under the same job name would collide with the migrated controller's copies |
| Golden jobs | Pipeline scripts in [`tests/golden/jobs/`](../golden/jobs/), listed in [`jobs.toml`](../golden/jobs/jobs.toml), created with `POST /createItem` and a generated `config.xml` | No extra plugin (Job DSL is not installed) and no Groovy run at startup: the jobs are created through the same public REST API a user would use, and re-created on every run so each run compares build 1 |
| Repeat runs | Builds are deleted one by one before their job | Deleting a job does not call `RunListener.onDeleted` for its builds (core `AbstractItem.performDelete`), so jr-logd would keep the old build 1; see bug 3 below |
| Waiting for verification | `run_golden.py` reads the marker files in the migrated build directories | jr-logd and jr-artifacts serve a build from Rust only after verifying its copy; comparing earlier would test the stock read path |
| Memory | Both controllers get `-Xmx768m` | Without a cap, two default JVMs next to another container exhausted Docker Desktop's VM and the kernel killed a controller mid-run |

Both controllers start from empty homes configured by the same JCasC, not from one copied
`JENKINS_HOME` snapshot as §10.5 describes. Snapshots, each side in its own microVM, are the job of
the microVM runner ([§11.5](../../docs/11-microvm-isolation.md#115-use-case-b-isolated-testing-for-this-project)).

### Coverage of the golden corpus

| Corpus case | Scenario | Status |
|---|---|---|
| `log-unicode-ansi` | [`jr-logd-unicode-ansi`](jr-logd-unicode-ansi.toml) | Covered; equal |
| `log-long-lines` | [`jr-logd-long-lines`](jr-logd-long-lines.toml) | Covered; equal |
| `log-large` | none | **Not covered**: 2 GiB over 30 minutes is too long and too large for a default local run |
| `log-masked-secret` | [`jr-logd-masked-secret`](jr-logd-masked-secret.toml) | Covered; equal. "Never present in jr-logd storage" is shown indirectly: the copy jr-logd holds was verified equal (length and SHA-256) to the stock log, and `run_golden.py` checks the secret is absent from that log |
| `log-parallel-steps` | [`jr-logd-parallel-steps`](jr-logd-parallel-steps.toml) | Covered; equal. Overall log and five per-step logs |
| `artifact-edge-names` | [`jr-artifacts-edge-names`](jr-artifacts-edge-names.toml) | Covered; equal |
| `artifact-empty-and-huge` | [`jr-artifacts-empty-and-huge`](jr-artifacts-empty-and-huge.toml) | Partly: 64 MiB instead of 5 GiB (about 25 GiB of disk across both sides and the service). Equal, Range requests and zip included |
| `artifact-symlinks` | [`jr-artifacts-symlinks`](jr-artifacts-symlinks.toml) | Covered; equal (the build is served from the stock archive in stage 3, see below) |
| `artifact-stash-unstash` | [`jr-artifacts-stash-unstash`](jr-artifacts-stash-unstash.toml) | Partly: one node, no agents. Equal, restored tree and zip included |
| `fingerprint-upstream-downstream` | [`jr-fingerprints-upstream-downstream`](jr-fingerprints-upstream-downstream.toml) | Covered; equal. `run_golden.py` also checks the migrated controller kept no stock fingerprint file |
| `events-native-push` | none | **Not covered**: needs an SCM plugin, a native event factory for it, and a provider that signs deliveries; none is available offline. The service fields are checked by `events_native_push_fields_reach_the_subscriber` (`crates/jr-events/tests/webhook.rs`) and the adapter side by `eventsNativePushFiresScmEventsAndForwardsTheRest` (`EventsAdapterTest`, with a test factory) |
| `history-deep-folders` | none | **Not covered**: `jr-history` does not exist yet |
| `permissions-matrix` | [`jr-logd-permissions-anonymous`](jr-logd-permissions-anonymous.toml), [`jr-artifacts-permissions-anonymous`](jr-artifacts-permissions-anonymous.toml), [`jr-fingerprints-permissions-anonymous`](jr-fingerprints-permissions-anonymous.toml) | Partly: anonymous (denied) and `admin` (allowed, every other scenario) only. Users with Item/READ but not Run/ARTIFACTS need the Matrix Authorization plugin and more users. Equal |
| `microvm-toggle-off` | none | **Not covered**: `jr-microvm-cloud` does not exist yet |
| `microvm-toggle-on-labels` | none | **Not covered**: as above; also needs agents |

jr-events has no scenario: a webhook case needs SCM plugins and a provider that can sign
deliveries, which this setup does not have.

### Results (2026-12-20)

**Latest run: all 12 scenarios equal.** Two full runs of `make equivalence` after the fixes below,
Jenkins 2.580.3, with the normalisation rules below and no new rule. `run_golden.py` confirmed
that the migrated adapters verified every build's copies, so the migrated side was served by the
Rust services. In the second run `run_golden.py` deleted each job whole (no longer each build
first), and jr-logd replaced the stale log of every build 1 (`ShadowSession#replaceStale`, ten
times), as fix 3 intends.

| Scenario | First run | Latest run |
|---|---|---|
| `jr-artifacts-edge-names` | differs (1) | equal |
| `jr-artifacts-empty-and-huge` | differs (1) | equal |
| `jr-artifacts-permissions-anonymous` | equal | equal |
| `jr-artifacts-stash-unstash` | differs (1) | equal |
| `jr-artifacts-symlinks` | differs (1, 2) | equal |
| `jr-fingerprints-permissions-anonymous` | equal | equal |
| `jr-fingerprints-upstream-downstream` | equal | equal |
| `jr-logd-long-lines` | equal | equal |
| `jr-logd-masked-secret` | equal | equal |
| `jr-logd-parallel-steps` | equal | equal |
| `jr-logd-permissions-anonymous` | equal | equal |
| `jr-logd-unicode-ansi` | equal | equal |

The first run (four full runs, the last two with the same result) found three real bugs, not
volatile values. All three are fixed:

1. **Zip downloads differed** (`*zip*/…`, every artifact scenario). `RustVirtualFile` did not
   override `VirtualFile.zip`, so core's generic version ran: entries came in the order of
   `list()` instead of stock's directory-scanner order, carried no Unix mode (entries made by
   "FAT", external attributes 0 instead of `0644`), and symbolic links inside the archive were
   included where stock's `FilePath.ignoringSymlinks` leaves them out (`artifact-symlinks`:
   678 bytes vs 517). The file contents and times were equal. **Fix:** `RustVirtualFile.zip` runs
   core's `DirScanner.Glob` over the stock archive directory and writes each entry as core's
   `ZipArchiver` does; only the bytes come from jr-artifacts
   ([artifacts.md, Stage 3 view](../../docs/components/artifacts.md#what-each-stage-does)).
2. **Symbolic links** (`artifact-symlinks`). The build's artifact list (`/api/json?tree=artifacts`)
   had 4 entries instead of stock's 7: stock lists `link-dangling`, `link-outside-absolute` and
   `link-outside-relative` because they are in the stock archive, while the copy skips them. And
   `follow/link-inside.txt` answered 200 with the target's content where stock answers 404,
   because `DirectoryBrowserSupport` asks `hasSymlink(NOFOLLOW_LINKS)`. **Fix:** core's link
   handling is in restricted `VirtualFile` methods an adapter may not override, so an archive
   with a symbolic link (or a `@tmp` or empty directory) is served from the stock archive in
   stage 3; verification records `stockOnly=true`. The symlinks scenario is therefore equal by
   serving stock, not by reproducing stock from the copy.
3. **jr-logd kept the logs of a deleted job.** Found while making runs repeatable, not by a
   scenario. Deleting a job removes its directory without calling `RunListener.onDeleted` for its
   builds (core `AbstractItem.performDelete`), so jr-logd kept `<job>#1`. When a job with the same
   name ran build 1 again, `Open` answered `FAILED_PRECONDITION` ("log is closed") and the copy
   was abandoned. **Fix:** before its first successful `Open`, a copy deletes a log it finds and
   opens it again ([logd.md, Java adapter](../../docs/components/logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback),
   "Retention"). Still open: a deleted job's logs stay in jr-logd until its name is used again.

Also seen, and expected: builds that start in the first seconds after the controller starts use
stock storage only, because each adapter's health is `UNKNOWN` until its first probe
([logd.md, Failure behaviour](../../docs/components/logd.md#failure-behaviour)).
`run_golden.py` waits for every adapter to report UP before it runs a build.

The reviewed normalisation rules, all scoped to the steps that need them:

| Rule | Scenarios | Why the value differs between any two controllers |
|---|---|---|
| Encoded console notes in `progressiveText` | the three logd scenarios that read it | Each note is signed with the controller's own key (core `ConsoleNote.MAC`). Only the encoded note is hidden; `consoleText`, `X-Text-Size` and the decoded notes in `progressiveHtml` are compared unnormalised |
| `/static/<hash>` and crumb in HTML error pages | `jr-artifacts-symlinks`, `jr-artifacts-edge-names` (404 steps) | The resource path hash is new at each start; the crumb is per session |
| Fingerprint `timestamp` | `jr-fingerprints-upstream-downstream` | When build A recorded it on each controller |

## Running `jr-diff` by hand

```bash
# Validate every scenario offline (also checks each names a golden-corpus case for its component)
cargo run -p jr-diff -- check tests/equivalence/*.toml

# Run one scenario against two controllers
export JR_DIFF_USER=admin JR_DIFF_TOKEN=...   # optional; never pass credentials as flags
cargo run -p jr-diff -- run \
  --left http://127.0.0.1:18080 --right http://127.0.0.1:18081 \
  tests/equivalence/jr-logd-unicode-ansi.toml

# Scenarios with CLI steps also need the CLI launcher; {url} becomes each side's base URL
cargo run -p jr-diff -- run --left ... --right ... \
  --cli java --cli-arg=-jar --cli-arg=jenkins-cli.jar --cli-arg=-s --cli-arg={url} \
  tests/equivalence/<scenario>.toml
```

| Exit status | Meaning |
|---|---|
| 0 | Every step ran and nothing differs |
| 1 | At least one step differs |
| 2 | A scenario is invalid, or a step could not be compared (transport error, timeout, size limit) |

The report goes to stdout as text, or as JSON with `--format json`. `--out FILE` also writes
the JSON report to a file. Other flags: `--request-timeout-secs` (default 30, connect and idle
read), `--step-timeout-secs` (default 600), `--max-buffered-bytes` (default 64 MiB), and
`--corpus` (default `tests/golden/corpus.toml`). Credentials never appear in a report.
Redirects are not followed: a redirect is an answer to compare.

## Scenario format

```toml
version = 1                       # format version
component = "jr-logd"             # must match the file name prefix
case = "log-unicode-ansi"         # golden-corpus case id that lists this component
what = "one line on what the scenario proves"

[[step]]                          # steps run in order, on both sides at once
name = "trigger"                  # unique; used in reports and by `steps` in rules
method = "POST"                   # GET (default) or POST; POST sends each side's CSRF crumb
path = "/job/x/build?delay=0sec"  # one leading '/', visible ASCII, no fragment
headers = ["Location"]            # response headers to compare; others are ignored
body = "ignore"                   # bytes | sha256 | json | text | ignore

[[step]]
name = "wait"
path = "/job/x/1/api/json?tree=building,result"
body = "json"
# Repeat the GET on each side until the field has the value, then compare the last answer.
until = { pointer = "/building", equals = false, timeout_secs = 300, interval_ms = 1000 }

[[step]]
name = "first-bytes"
path = "/job/x/1/artifact/big.bin"
headers = ["Content-Range", "Content-Length"]
body = "bytes"
range = "bytes=0-99"              # optional Range request header (GET, no until); bytes= digits - , only

[[step]]
name = "who"
cli = ["who-am-i"]                # CLI step: arguments after the --cli launcher
body = "text"                     # applies to stdout; the exit code and stderr are always compared

[[normalise]]                     # the reviewed list: every entry needs a reason
pointer = "/builds/*/timestamp"   # JSON Pointer; '*' matches any one key or index
steps = ["wait"]                  # optional; empty means every step
reason = "Build start time differs between the two runs."

[[normalise]]
regex = 'data-crumb-value="([0-9a-f]+)"'  # first capture group is replaced, or the whole match
reason = "CSRF crumb, new for each session."
```

| Body mode | Compares | Normalisation | Memory |
|---|---|---|---|
| `bytes` | Byte for byte; reports both lengths and the first differing offset, with 32 bytes of each side | None | Streamed |
| `sha256` | Length and SHA-256 of each side (artifacts, multi-GiB logs) | None | Streamed |
| `json` | By structure: object key order ignored, array order compared; reports each differing JSON Pointer | `pointer` rules | Buffered |
| `text` | Byte for byte after normalisation (HTML pages, CLI output) | `regex` rules | Buffered |
| `ignore` | Nothing (status and named headers only) | — | Not read |

Every step always compares the HTTP status or the CLI exit code. `regex` rules also apply to
the compared header values and to CLI stderr. A matched value is replaced with
`<normalised by jr-diff>`. It is never replaced with a value from the scenario, so a rule can
hide a value but cannot make one side look like the other. A pointer that matches a field on
only one side still reports that field as missing on the other.

A `json` step whose body is not JSON on one side is compared as bytes, and the report adds a
note. If a step fails, the steps after it are reported as skipped. A step that only differs
does not stop the run.

CLI steps run `<launcher> <launcher args> <step args>`. The child process gets `JENKINS_URL`.
With credentials, it also gets `JENKINS_USER_ID` and `JENKINS_API_TOKEN`, the variables that
`jenkins-cli.jar` reads (`cli/src/main/java/hudson/cli/CLI.java`). Its stdin is empty, and it
is killed at the step timeout.

## Not done yet

- **One snapshot, two microVMs.** The local setup above starts both controllers from empty
  homes. The microVM runner
  ([§11.5](../../docs/11-microvm-isolation.md#115-use-case-b-isolated-testing-for-this-project))
  is still to be built.
- **The uncovered corpus cases** listed above.
- **Request bodies and headers.** Steps send no request body and only one request header,
  `range`: only `GET` and `POST` with a query string.
