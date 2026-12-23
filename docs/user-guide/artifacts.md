# jr-artifacts: operator guide

Status: **Draft** · stages 1 to 3 built

`jr-artifacts` keeps a copy of the files builds archive (`archiveArtifacts`, the *Archive the
artifacts* post-build step) and, in stage 3, serves verified builds' artifacts from that copy. The
adapter is an `ArtifactManagerFactory` (core). `stash`/`unstash` is not covered and stays stock.
Read the [overview](README.md) first: it covers what all four components share. Design and
reasons: [jr-artifacts design](../components/artifacts.md).

## Install

| Part | How |
|---|---|
| Service image | `docker build -f docker/jr-service.Dockerfile --build-arg SERVICE=jr-artifacts -t jr-artifacts:dev .` ([details](README.md#services-container-image)) |
| Service binary | `cargo build --release --locked -p jr-artifacts`, then `jr-artifacts --config <file>` or `JR_ARTIFACTS_CONFIG=<file>` |
| Ports | HTTP 7420 (`/healthz`, `/readyz`, `/metrics`), gRPC 7421 (`jr.artifacts.v1.ArtifactService`) |
| Plugins | `jr-common-adapter.hpi` and `jr-artifacts-adapter.hpi`; requires `credentials`; `opentelemetry` is optional |

Size the data directory for a second copy of every archive made while the adapter is on: in
stages 1 to 3 the stock archive under `builds/<n>/archive/` is kept as well.

## Configure the service

Start from [`config/jr-artifacts.example.toml`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-artifacts.example.toml),
which lists every key with its default. Besides the [keys every service has](README.md#service-configuration-file):

| Key | Default | Meaning |
|---|---|---|
| `chunk_bytes` | 4194304 (4 MiB) | Bytes per stored chunk; memory per upload is about this. Keep the default: the adapter reads in 4 MiB windows aligned to it, and each read fetches and verifies every chunk it touches ([read path performance](../components/artifacts.md#read-path-performance)) |
| `max_file_bytes` | 8589934592 (8 GiB) | Largest file accepted |
| `max_files_per_build` | 100000 | Files in one build's archive |
| `max_commit_uploads` | 10000 | Uploads named by one `Commit` |
| `token_key_file` | unset (random key per start) | Write-token signing key, at least 32 bytes. **Set it in production** |
| `token_ttl_secs` | 900 | Lifetime of a write token from `BeginArchive` |
| `max_upload_message_bytes` | 1048576 | Data bytes in one `Upload` message |
| `read_message_bytes` | 1048576 | Data bytes in one `Read` message |
| `max_list_entries` | 1000 | Cap on one `List` page |
| `max_concurrent_uploads` | 64 | Concurrent `Upload` streams |
| `max_concurrent_reads` | 256 | Concurrent `Read` streams |
| `upload_idle_timeout_secs` | 300 | An `Upload` stream that sends nothing fails |
| `read_idle_timeout_secs` | 300 | A `Read` client that takes nothing is dropped |
| `upload_gc_ttl_secs` | 86400 (24 h) | Uploads never committed are deleted after this long; raised to `token_ttl_secs` if lower |
| `upload_gc_interval_secs` | 3600 | Time between cleanup sweeps; `0` turns the cleanup off |
| `[tls] upload_without_client_cert` | `false` | With mutual TLS, lets `Upload` through with only a write token. For a future agent upload path; the adapter uploads from the controller and does not need it |

The cleanup of uncommitted uploads never deletes committed files
([how it works](../components/artifacts.md#cleanup-of-uncommitted-uploads)). With more than one
replica on the same data, run it on one replica only (`upload_gc_interval_secs = 0` on the
others), or keep the TTL far above the longest upload.

## Configure the adapter

Two settings are needed, and the adapter is in use only when both are set:

1. **Manage Jenkins → System → jr-artifacts (artifact storage)**, or JCasC `unclassified: jrArtifacts:`.
2. **Manage Jenkins → System → Artifact Management for Builds**: add **jr-artifacts**, or JCasC
   `unclassified: artifactManager: artifactManagerFactories: [jrArtifacts]`. The entry has no
   settings of its own. A factory listed before it, for example `artifact-manager-s3`, wins for
   every build it claims; the adapter never wraps another plugin's manager.

If you enable the adapter without step 2, the enable checkbox shows `Not in use yet: add
"jr-artifacts" under Artifact Management for Builds.`

The connection and service-trigger settings are the
[common adapter settings](README.md#adapter-settings). Specific to this adapter:

| UI label | JCasC key | Default | Accepted values |
|---|---|---|---|
| Mode | `mode` | `SHADOW` | `SHADOW`, `VERIFY`, `PRIMARY` |
| Deadline per file upload (seconds) | `transferDeadlineSeconds` | 600 | 1 to 21600 (6 h). The deadline of one `Upload` stream, which carries one whole file |
| Roll back one stage automatically when a threshold is exceeded | `autoRollback` | `true` | |
| Mismatch threshold (%) | `mismatchThresholdPercent` | 0 | 0 to 100 |
| Incomplete-copy threshold (%) | `incompleteThresholdPercent` | 1 | 0 to 100 |
| Copies before the incomplete rate is judged | `minBuildsForRates` | 20 | 1 or more |

First stage, service on the same host:

<!-- jcasc-example -->
```yaml
unclassified:
  artifactManager:
    artifactManagerFactories:
      - jrArtifacts
  jrArtifacts:
    enabled: true
    address: "localhost:7421"
    mode: SHADOW
```

Service on another host, mutual TLS, stage 3, large artifacts. `jr-artifacts-client` is the ID of
a certificate credential signed by the service's client CA.

<!-- jcasc-example -->
```yaml
unclassified:
  artifactManager:
    artifactManagerFactories:
      - jrArtifacts
  jrArtifacts:
    enabled: true
    address: "jr-artifacts.example.internal:7421"
    mode: PRIMARY
    transferDeadlineSeconds: 3600
    tlsEnabled: true
    tlsServerCaCertificate: |
      -----BEGIN CERTIFICATE-----
      (PEM of the CA that signed the jr-artifacts server certificate)
      -----END CERTIFICATE-----
    tlsClientCredentialsId: "jr-artifacts-client"
    latencyBudgetMillis: 20
```

## Operate

### Which builds use jr-artifacts

Core picks a build's artifact manager the first time the build archives, and saves the choice in
the build's `build.xml`. The adapter claims the build only if it is enabled, has an address, and
the last health probe found the service `UP`. Otherwise the build gets the stock manager (counted
as `stockFallbacks`). Builds that never archive are not affected. While Jenkins starts, the
adapter probes the service before any build can start ([Health at startup](README.md#health-at-startup)).

### Stages

In every stage the stock manager archives first, unchanged, and the stock archive is kept. The
build never waits for `jr-artifacts` and never fails because of it; nothing is written to the
build log. Uploads run on the controller, from the stock archive.

| Stage | Archiving | Browsing, downloads, `copyArtifacts` | Promote when |
|---|---|---|---|
| `SHADOW` | Stock, then a background copy; when the build is finalized every file's path, size and SHA-256 is compared | Stock | 7 days, `incomplete` and `mismatched` stay 0, no rollback ([§10.3](../10-migration-plan.md#103-the-migration-ladder)) |
| `VERIFY` | As `SHADOW` | Stock. The first time a verified build's artifacts are looked at (per Jenkins start), every file is read back from `jr-artifacts` in the background and compared | `comparedReads` at least 10,000 (or 7 days) with `readMismatches` 0 |
| `PRIMARY` | As `SHADOW` | For **verified** builds: names, sizes, listings and bytes from `jr-artifacts`, falling back to the stock archive on any error. Timestamps and file modes still come from the stock archive. URLs do not change. Zip downloads are byte for byte the stock zip | Stage 4 is not built |

Stage 3 serves a build from the stock archive when its archive holds a symbolic link, a `@tmp`
directory or an empty directory, or when the job was renamed after the copy
([why](../components/artifacts.md#known-limits-of-this-version)).

### Status counters

**Status → Counters since start** (reset at every Jenkins start): `managed` (builds the adapter
claimed), `stockFallbacks` (builds that got the stock manager because the service was not up),
`filesCopied`, `bytesCopied`, `matched`, `mismatched`, `incomplete`, `comparedReads`,
`readMismatches`, `comparesSkipped` (stage 2 comparisons dropped because the queue of 100 was
full), `primaryReads`, `readFallbacks` (stage 3 operations that used the stock archive) and
`deleteFailures`. Healthy: `mismatched`, `incomplete` and `readMismatches` stay 0.

### When jr-artifacts is down

| When | Effect |
|---|---|
| A build first archives | Stock manager for that build (`stockFallbacks`) |
| An upload or commit fails during the copy | The build is not affected; the copy is recorded `INCOMPLETE` |
| Stage 3 browsing or download | That operation uses the stock archive; not a mismatch, but it counts for the service error rate |
| Down for a whole error window (5 minutes by default) | Rolls back one stage ([service down](README.md#automatic-rollback)) |

Background work is bounded: two copy threads with a queue of 1,000 builds (a copy that can't be
queued is recorded `INCOMPLETE`) and one comparison thread with a queue of 100.

### Rollback

With the defaults any mismatch, at finalization or on a read-back, rolls back one stage
(`PRIMARY` → `VERIFY` → `SHADOW`), and so does more than 1 % incomplete copies after 20. A stage 3
`Read` answered `DATA_LOSS` counts as a read mismatch. For the latency trigger, `BeginArchive`,
`Commit`, `List`, `Stat` and `Delete` are control-plane calls (budget `latencyBudgetMillis`, default
10 ms), and `Read` is a bulk read: the adapter reads windows of up to 4 MiB, each judged by the time
to its first message against `bulkLatencyBudgetMillis` (default 25 ms). `Upload` is a stream and is
not timed. The stock archive is always kept, so a rollback loses nothing. Monitor:
**jr-artifacts migration health**. Reset: [Reset after review](README.md#reset-after-review).

### Files

| File | Where | Purpose |
|---|---|---|
| `io.github.jenkinsrust.artifacts.JrArtifactsConfiguration.xml` | `$JENKINS_HOME` | Settings and the recorded rollback |
| `jenkins.model.ArtifactManagerConfiguration.xml` | `$JENKINS_HOME` | Core's list of artifact manager factories |
| `jr-artifacts.properties` | Build directory | The copy's state (`VERIFIED`, `MISMATCH`, `INCOMPLETE`), the job name and number it is stored under, and `stockOnly` |
| `<artifactManager class="io.github.jenkinsrust.artifacts.JrArtifactManager"/>` | The build's `build.xml` | Core's record that the adapter manages the build |

When Jenkins deletes a build, the stock archive is deleted, the state file is removed at once,
and the copy is deleted in the background. While the adapter is off, copies of deleted builds
stay in `jr-artifacts` (logged).

### Turning it off

Untick **Enable**: every build, including builds made with the adapter, is served from its stock
archive again, and new builds get the stock manager. Removing the plugin leaves an
`artifactManager` element core cannot load in those builds' `build.xml`; core is expected to use
the stock manager then, which is not covered by a test.

### Backup

The stock archive stays complete in every built stage, so `jr-artifacts` data is a copy
([overview](README.md#backup-and-restore)). Keep `token_key_file` with your secrets.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `managed` stays 0; the enable checkbox says `Not in use yet` | `jr-artifacts` is not listed under **Artifact Management for Builds** | Add it ([Configure the adapter](#configure-the-adapter)) |
| `managed` stays 0 and it is listed | Another factory listed before it claims the builds, or the adapter is not `UP` | Move **jr-artifacts** first, or remove the other factory; check **Status → Health** |
| System log: `jr-artifacts copy of ... abandoned: ...` with a deadline error | A file took longer than `transferDeadlineSeconds` to upload | Raise **Deadline per file upload** |
| System log: `jr-artifacts copy of ... abandoned: ...` for a very large archive | A limit of the service: `max_file_bytes`, `max_files_per_build` | Raise the limit in the service configuration if the disk allows it |
| System log: `jr-artifacts copy of ... abandoned: the copy queue is full (1000 builds)` | More builds archive than two copy threads keep up with | Check the service's speed (`jr_artifacts_upload_bytes_total`); the build itself is not affected |
| System log: `jr-artifacts copy of ... differs from the stock archive: ...`, then a rollback | The copy differs | Keep the build's archive and the service log; report it. Reset only after the cause is known |
| System log: `jr-artifacts read-back of ... differs from the stock archive: ...` | A stage 2 read-back differs | As above. Also check `jr_artifacts_hash_mismatches_total` on the service: stored data that fails its SHA-256 |
| Stage 3 serves a build from the stock archive | The build is not `VERIFIED`, holds links or empty directories, or its job was renamed | Expected; see [Stages](#stages) |
| Service disk keeps growing with uploads no build uses | Cleanup turned off, or a long TTL | Check `upload_gc_interval_secs` and `jr_artifacts_gc_*` metrics |
| Service log: `token key file is readable by group or others; use chmod 600` | File mode | `chmod 600`, owner = the service user |
