# Equivalence scenarios (`jr-diff`)

`jr-diff` (source: [`tools/diff/`](../../tools/diff/)) runs one scripted workload against two
controllers started from the same `JENKINS_HOME` snapshot: **left** is stock, **right** has
the component enabled. It diffs HTTP status codes and headers, API JSON, console bytes, artifact
hashes and CLI output.

Each scenario is a file here: `<component>-<name>.toml` with the workload steps, the surfaces to
compare, and the reviewed list of normalised volatile fields.

Design: [Migration plan §10.5](../../docs/10-migration-plan.md#105-equivalence-verification).

## Running it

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

- **Starting the controllers.** `jr-diff` takes two URLs. Restoring both from one snapshot,
  each in its own microVM, is the job of the microVM runner
  ([§11.5](../../docs/11-microvm-isolation.md#115-use-case-b-isolated-testing-for-this-project)),
  which does not exist yet.
- **The golden jobs.** [`jr-logd-unicode-ansi.toml`](jr-logd-unicode-ansi.toml) is the
  first scenario. Its job comes from the golden corpus jobs, which are still to be built in
  Phase 0. Its normalise list must be reviewed again after the first real run.
- **Request bodies.** Steps send no request body: only `GET` and `POST` with a query string.
