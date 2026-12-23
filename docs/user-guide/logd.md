# jr-logd: operator guide

Status: **Draft** · stages 1 to 3 built

`jr-logd` keeps a copy of every **Pipeline** build's console log and, in stage 3, serves the
plain console text of verified builds. The adapter plugs into the `LogStorageFactory` extension
point of the `workflow-api` plugin, so only Pipeline builds are affected; freestyle builds keep
stock logs. Read the [overview](README.md) first: it covers what all four components share.
Design and reasons: [jr-logd design](../components/logd.md).

## Install

| Part | How |
|---|---|
| Service image | `docker build -f docker/jr-service.Dockerfile --build-arg SERVICE=jr-logd -t jr-logd:dev .` ([details](README.md#services-container-image)) |
| Service binary | `cargo build --release --locked -p jr-logd`, then `jr-logd --config <file>` or `JR_LOGD_CONFIG=<file>` |
| Ports | HTTP 7410 (`/healthz`, `/readyz`, `/metrics`), gRPC 7411 (`jr.logd.v1.LogService`) |
| Plugins | `jr-common-adapter.hpi` and `jr-logd-adapter.hpi`; requires `workflow-api` and `credentials`; `opentelemetry` is optional |

## Configure the service

Start from [`config/jr-logd.example.toml`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-logd.example.toml),
which lists every key with its default. Besides the [keys every service has](README.md#service-configuration-file):

| Key | Default | Meaning |
|---|---|---|
| `segment_size` | 1048576 (1 MiB) | Uncompressed bytes per stored segment |
| `compression_level` | 3 | zstd level |
| `token_key_file` | unset (random key per start) | Write-token signing key, at least 32 bytes. **Set it in production** |
| `token_ttl_secs` | 900 | Lifetime of a write token |
| `max_append_message_bytes` | 1048576 | Data bytes in one `Append` message |
| `max_read_bytes` | 4194304 | Cap on one `Read` |
| `max_open_logs` | 1024 | Logs held in memory (being written or tailed) |
| `max_tail_streams` | 1024 | Concurrent `Tail` streams |
| `tail_chunk_bytes` | 1048576 | Data bytes in one `Tail` message |
| `flush_interval_ms` | 2000 | Unflushed bytes of an open stream become readable within this long |
| `tail_idle_timeout_secs` | 300 | A `Tail` with no new bytes ends |
| `append_idle_timeout_secs` | 300 | An `Append` stream that sends nothing fails |
| `[tls] append_without_client_cert` | `false` | With mutual TLS, lets `Append` through with only a write token. For a future agent write path; the adapter does not need it |

A production `[tls]` table, with mutual TLS (paths are examples):

```toml
grpc_listen = "0.0.0.0:7411"
token_key_file = "/run/secrets/jr-logd-token-key"

[tls]
cert_file = "/run/secrets/jr-logd-tls-cert"
key_file = "/run/secrets/jr-logd-tls-key"
client_ca_file = "/run/secrets/jr-logd-client-ca"
```

## Configure the adapter

**Manage Jenkins → System → jr-logd (Pipeline log storage)**, or JCasC `unclassified: jrLogd:`.
The connection and service-trigger settings are the
[common adapter settings](README.md#adapter-settings). Specific to this adapter:

| UI label | JCasC key | Default | Accepted values |
|---|---|---|---|
| Mode | `mode` | `SHADOW` | `SHADOW`, `VERIFY`, `PRIMARY` |
| Roll back one stage automatically when a threshold is exceeded | `autoRollback` | `true` | |
| Mismatch threshold (%) | `mismatchThresholdPercent` | 0 | 0 to 100 |
| Incomplete-copy threshold (%) | `incompleteThresholdPercent` | 1 | 0 to 100 |
| Copies before the incomplete rate is judged | `minBuildsForRates` | 20 | 1 or more |

First stage, service on the same host:

<!-- jcasc-example -->
```yaml
unclassified:
  jrLogd:
    enabled: true
    address: "localhost:7411"
    mode: SHADOW
```

Service on another host, mutual TLS, stage 3. `jr-logd-client` is the ID of a certificate
credential signed by the service's client CA. The latency budget is raised because the service
is not on the same host; measure your own value.

<!-- jcasc-example -->
```yaml
unclassified:
  jrLogd:
    enabled: true
    address: "jr-logd.example.internal:7411"
    mode: PRIMARY
    tlsEnabled: true
    tlsServerCaCertificate: |
      -----BEGIN CERTIFICATE-----
      (PEM of the CA that signed the jr-logd server certificate)
      -----END CERTIFICATE-----
    tlsClientCredentialsId: "jr-logd-client"
    latencyBudgetMillis: 20
```

## Operate

### Which builds use jr-logd

The choice is made once per build, when it starts writing its log, from cached state (no network
call). A build uses stock log storage only when any of these is true:

- the adapter is off, has no address, or the last health probe was not `UP`. While Jenkins
  starts, the adapter probes the service before any build can start, and waits for at most the
  configured deadline (default 5 s) if the service does not answer
  ([Health at startup](README.md#health-at-startup));
- the build resumed after a controller restart with a non-empty log;
- 256 builds are already being copied;
- a copy of an earlier build with the same job name and number is still running;
- another `LogStorageFactory` is installed. The Jenkins OpenTelemetry plugin is the exception:
  while its log export is off the adapter stays active; with its log export on, the adapter stands
  aside.

### Stages

In every stage the stock log file is written first, so the build and what users see never depend
on `jr-logd`.

| Stage | Writes | Console reads | Promote when |
|---|---|---|---|
| `SHADOW` | Stock, then a background copy; at build end the copy's length and SHA-256 are compared with the stock file | Stock | 7 days, `incomplete` and `mismatched` stay 0, no rollback ([§10.3](../10-migration-plan.md#103-the-migration-ladder)) |
| `VERIFY` | As `SHADOW`; a verified build gets `jr-logd-verified.properties` in its build directory | Stock. In the background one range (up to 64 KiB) of the log is also read from `jr-logd` and compared | `comparedReads` at least 10,000 (or 7 days) with `readMismatches` 0 |
| `PRIMARY` | As `VERIFY` | Plain and raw console text (`/consoleText`) of **finished, verified** builds comes from `jr-logd`; any error continues from the stock file at the same offset. HTML console and per-step logs still come from the stock file. Running builds always read the stock file | Stage 4 is not built |

Only finished builds are compared, and only when someone reads their console. On a quiet
controller, stage 2 can take long to reach 10,000 compared reads.

### Status counters

**Status → Counters since start** (reset at every Jenkins start):

| Counter | Meaning | Healthy |
|---|---|---|
| `started` | Builds whose copy started | Grows with Pipeline builds |
| `matched` / `mismatched` | Copies identical / different at build end | `mismatched` 0 |
| `incomplete` | Copies abandoned | 0 |
| `stockFallbacks` | Builds that used stock only because `jr-logd` was not available at their start | 0 in normal operation |
| `spilledBytes` / `replayedBytes` | Bytes written to the spill file during an outage / sent after it | Equal after an outage |
| `droppedBytes` | Bytes of abandoned copies | 0 |
| `comparedReads` / `readMismatches` | Stage 2 and 3 compared reads / of which different | `readMismatches` 0 |
| `readFallbacks` | Stage 3 reads that used the stock file: the copy was missing or not usable, or a call failed | Low |
| `staleDeleted` | Old logs under the same job name and number deleted before a new copy | Expected after a job was deleted and re-created |

### When jr-logd is down

- **Builds that already started** keep running. The copy is retried; then the unsent bytes go to
  `jr-logd-spill.bin` in the build directory (at most 256 MiB per build) and are replayed when
  the service is back. The copy is abandoned (`incomplete`) if the spill file reaches 256 MiB, the
  in-memory queue (64 MiB) fills, the service rejects the log, or the service stays down for one
  hour after the build ended.
- **New builds** use stock storage once the next probe (within 30 s) sees the service down.
- **Stage 3 reads** continue from the stock file.
- After a whole error window (5 minutes by default) of failed calls, the adapter rolls back one
  stage ([service down](README.md#automatic-rollback)).

### Rollback

Mismatches and incomplete copies are counted since the last reset. With the defaults any single
mismatch rolls back one stage (`PRIMARY` → `VERIFY` → `SHADOW`); more than 1 % abandoned copies,
judged after 20 finished copies, does too. Builds with a marker file then read the stock log
again. For the latency trigger, `Open`, `Stat`, `Close` and `Delete` are control-plane calls
(budget `latencyBudgetMillis`, default 10 ms), and `Read` is a bulk read: the adapter reads pages
of at most 1 MiB, each judged by its time to arrive against `bulkLatencyBudgetMillis` (default
25 ms). `Append` and `Tail` are streams and are not timed. Monitor: **jr-logd migration health**.
Reset: [Reset after review](README.md#reset-after-review).

### Files and retention

| File | Where | Purpose |
|---|---|---|
| `io.github.jenkinsrust.logd.JrLogdConfiguration.xml` | `$JENKINS_HOME` | Settings and the recorded rollback |
| `jr-logd-verified.properties` | Build directory | Length and SHA-256 of a verified copy; stages 2 and 3 use only builds that have it |
| `jr-logd-spill.bin` | Build directory, during an outage only | Unsent bytes; deleted after replay or when the copy is abandoned |

When Jenkins deletes a **build**, the adapter deletes its copy in the background. When a whole
**job** is deleted, core does not report its builds to the adapter, so their logs stay in
`jr-logd` until a new job with the same name reaches the same build numbers. There is no cleanup
command for them yet.

### Backup

The stock log in each build directory stays complete in every built stage, so `jr-logd` data is a
copy ([overview](README.md#backup-and-restore)). Keep `token_key_file` with your secrets.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `started` stays 0 while Pipelines run | Adapter not `UP`, or another `LogStorageFactory` (for example the OpenTelemetry plugin with log export on) | Check **Status → Health**; see [Which builds use jr-logd](#which-builds-use-jr-logd) |
| System log: `jr-logd not up at start of ... (DOWN ...): using stock log storage only` | The service was down when the build started | Fix the service; later builds use it again |
| System log: `jr-logd not up at start of ... (UNKNOWN ...)` | No answer from the service yet: it did not answer within the startup wait, or the address changed without a save in the UI (JCasC reload) | Nothing to do if it is rare: a probe starts at once and later builds use it. If it happens on every start, check the service's startup time and the deadline ([Health at startup](README.md#health-at-startup)) |
| System log: `jr-logd copy MISMATCH for ...`, then a rollback | The copy differs from the stock log | Keep the stock log and the service log for the build; report it. Reset only after the cause is known |
| System log: `jr-logd compared read MISMATCH for ... at offset ...` | Stage 2 or 3 read differs from the stock log | As above |
| System log: `jr-logd copy of ... abandoned: ...` | Spill limit, queue full, the service refused the log, or a long outage | See [When jr-logd is down](#when-jr-logd-is-down). One-off abandons count towards the 1 % threshold |
| `jr-logd-spill.bin` files grow in build directories | `jr-logd` unreachable during builds | Fix the service; the files are replayed and deleted |
| Stage 3: `/consoleText` slow, `readFallbacks` rising, system log `jr-logd Read of ... failed (...); continuing from the stock log` | Service errors or slow reads | Check the service's `jr_logd_rpc_errors_total` and `jr_logd_read_duration_seconds` |
| Service log: `no token_key_file configured: using a random key; write tokens will not survive a restart` | `token_key_file` not set | Set it ([tokens](README.md#tls-mutual-tls-and-tokens)) |
| Service log: `token key file is readable by group or others; use chmod 600` | File mode | `chmod 600`, owner = the service user |
| Disk use of `jr-logd` keeps growing after jobs were deleted | Logs of deleted jobs are not removed ([retention](#files-and-retention)) | Known limit; no cleanup command yet |
