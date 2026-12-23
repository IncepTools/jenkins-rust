# jr-fingerprints: operator guide

Status: **Draft** · stages 1 to 3 built · stage 3 is one-way for now

`jr-fingerprints` stores Jenkins fingerprints (the MD5 records that track which builds produced
and used a file). The adapter is a `FingerprintStorage` (core). Read the [overview](README.md)
first: it covers what all four components share. Design and reasons:
[jr-fingerprints design](../components/fingerprints.md).

!!! danger "Stage 3 can't be undone yet"
    Once `jr-fingerprints` is selected as the fingerprint storage, core moves fingerprints out of
    the stock files into the service and deletes the files. There is no export back to stock
    files yet, and no automatic rollback from that point. Back up the service's data before and
    after.

## Install

| Part | How |
|---|---|
| Service image | `docker build -f docker/jr-service.Dockerfile --build-arg SERVICE=jr-fingerprints -t jr-fingerprints:dev .` ([details](README.md#services-container-image)) |
| Service binary | `cargo build --release --locked -p jr-fingerprints`, then `jr-fingerprints --config <file>` or `JR_FINGERPRINTS_CONFIG=<file>` |
| Ports | HTTP 7430 (`/healthz`, `/readyz`, `/metrics`), gRPC 7431 (`jr.fingerprints.v1.FingerprintService`) |
| Plugins | `jr-common-adapter.hpi` and `jr-fingerprints-adapter.hpi`; requires `credentials` |

## Configure the service

Start from [`config/jr-fingerprints.example.toml`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-fingerprints.example.toml),
which lists every key with its default. Besides the [keys every service has](README.md#service-configuration-file):

| Key | Default | Meaning |
|---|---|---|
| `max_record_bytes` | 4194304 (4 MiB) | Largest encoded fingerprint `Save` accepts |
| `default_page_size` | 1000 | Ids per `List` page when the request asks for 0 |
| `max_page_size` | 10000 | Cap on the `List` page size |
| `max_shards_per_list` | 32 | First-level shards (of 256) one `List` call reads |
| `max_batch_ids` | 1000 | Ids one `LoadBatch` request may name (cleanup and sync read records in batches) |
| `max_batch_bytes` | 4194304 (4 MiB) | Records in one `LoadBatch` response stay under this; one record always fits |
| `batch_read_concurrency` | 16 | Storage reads one `LoadBatch` call runs at once |

**There are no write tokens.** Only the controller's adapter calls this service, so access
control is the transport. In production set `cert_file`, `key_file` **and** `client_ca_file`
(mutual TLS). TLS without `client_ca_file` starts with a warning: any client that reaches the
port can then read, overwrite and delete fingerprints.

## Configure the adapter

**Manage Jenkins → System → jr-fingerprints (fingerprint storage)**, or JCasC
`unclassified: jrFingerprints:`. The connection and service-trigger settings are the
[common adapter settings](README.md#adapter-settings). Specific to this adapter:

| UI label | JCasC key | Default | Accepted values |
|---|---|---|---|
| Mode | `mode` | `SHADOW` | `SHADOW`, `VERIFY`, `PRIMARY` |
| Roll back one stage automatically when a threshold is exceeded | `autoRollback` | `true` | |
| Mismatch threshold (%) | `mismatchThresholdPercent` | 0 | 0 to 100 |
| Failed-copy threshold (%) | `incompleteThresholdPercent` | 1 | 0 to 100 |
| Copies before the failed-copy rate is judged | `minCopiesForRates` | 20 | 1 or more |
| **Sync now** (button) | none | | Starts one sync run ([Sync](#sync)) |

The second setting, for stage 3 only, is core's own: **Manage Jenkins → System → Fingerprints →
Fingerprint Storage Engine → jr-fingerprints (Jenkins Rust service)**, or JCasC
`unclassified: fingerprints: storage: jrFingerprintStorage`. The adapter never changes it.

Stages 1 and 2, service on the same host:

<!-- jcasc-example -->
```yaml
unclassified:
  jrFingerprints:
    enabled: true
    address: "localhost:7431"
    mode: SHADOW
```

Stage 3, service on another host with mutual TLS. **This moves fingerprints out of the stock
files; read [Stage 3 is one-way](#stage-3-is-one-way) first.** `jr-fingerprints-client` is the
ID of a certificate credential signed by the service's client CA.

<!-- jcasc-example -->
```yaml
unclassified:
  fingerprints:
    storage: jrFingerprintStorage
  jrFingerprints:
    enabled: true
    address: "jr-fingerprints.example.internal:7431"
    mode: PRIMARY
    tlsEnabled: true
    tlsServerCaCertificate: |
      -----BEGIN CERTIFICATE-----
      (PEM of the CA that signed the jr-fingerprints server certificate)
      -----END CERTIFICATE-----
    tlsClientCredentialsId: "jr-fingerprints-client"
    latencyBudgetMillis: 20
```

## Operate

### Stages

Core deletes the stock file after every save when any storage other than the file storage is
configured, so the adapter can't keep a stock copy while it is the configured storage. That is
why the file storage stays configured in stages 1 and 2
([details](../components/fingerprints.md#why-the-stages-work-differently-here)).

| Stage | Configured storage | What happens | Promote when |
|---|---|---|---|
| `SHADOW` | stock files | Every stock save is copied in the background and read back; the daily sync copies missing records and removes copies whose stock file is gone | 7 days, `mismatched` and `failed` stay 0 ([§10.3](../10-migration-plan.md#103-the-migration-ladder)) |
| `VERIFY` | stock files | As `SHADOW`; each sync also compares every stock fingerprint with its copy | 7 days, or at least 10,000 compared fingerprints, with `repaired` 0 and no rollback (the comparison runs in the sync, not on reads) |
| `PRIMARY`, storage not selected | stock files | As `VERIFY`. The **Mode** field warns that it takes effect only once the storage is selected | |
| `PRIMARY`, `jrFingerprintStorage` selected | `jr-fingerprints` | Reads and writes go to the service; a fingerprint still in a stock file is moved in by core when it is loaded. While the service is unreachable, fingerprints still in stock files are served from them, and saving fails | Stage 4 is not built |

### Stage 3 is one-way

Before selecting the storage:

1. Run in `VERIFY` until syncs find nothing to repair, and press **Sync now** once more.
2. Back up the service's data directory and `$JENKINS_HOME/fingerprints/`.
3. Set `mode: PRIMARY`, then select **jr-fingerprints** as the fingerprint storage.
4. Press **Sync now**: it loads every remaining stock file through core, which moves it into the
   service (`migrated` under **Last sync**). Core's own daily cleanup would do the same for live
   fingerprints later.

After that:

- **jr-fingerprints holds the only copy** of every fingerprint moved in. Back it up like a
  database.
- **No trigger rolls back.** A threshold or service trigger only shows the monitor and logs
  `jr-fingerprints adapter: ... Not rolling back automatically: jr-fingerprints is the selected
  fingerprint storage and holds the only copy of migrated fingerprints`.
- **If the service fails,** saving a fingerprint fails (an `IOException` to the caller, for
  example a build recording fingerprints). A failed load of a moved fingerprint is an error too,
  never "not found", which would make Jenkins start a new fingerprint and lose its history.
  Fingerprints still in stock files are served from them while the service is down.
- **Selecting the file storage again** would hide every fingerprint already moved. Don't, until an
  export command exists ([architecture §3.8](../03-architecture.md#38-data-ownership-and-migration)).
- **Turning the adapter off, or a `mode` below `PRIMARY`,** while the storage is selected does not
  make stock authoritative again: the monitor says so. While the adapter is off, fingerprints
  still in stock files are served from them, all others can't be loaded, and saving fails with
  `can't save fingerprint ...: jr-fingerprints is the selected fingerprint storage, but the
  jr-fingerprints adapter is disabled or has no address`.

### Sync

The sync job runs once a day while the adapter is on; **Sync now** starts one run, and two never
run at once. **Status → Last sync** shows the time and the result: `stock files`, `equal`,
`copied`, `repaired` (copies that differed and were copied again; mismatches from `VERIFY` up),
`orphans deleted` (copies whose stock file is gone), `migrated` (stage 3), `skipped` and `errors`.

A run needs the service. If no health probe has answered yet (right after Jenkins starts), the
run waits for one, at most twice the configured deadline (default 10 s). If the service is down
or incompatible, the run does nothing and **Last sync** says `stopped: not run, jr-fingerprints
is not up (...)`; the next run tries again. In stage 3, files left in place because the service
went down during a run are counted as `skipped` and logged as a warning.

Loading a stock file through the stock storage deletes it if it is empty or not valid XML. That is
the stock storage's own behaviour, which its daily cleanup applies anyway.

### Cleanup

Core's daily fingerprint cleanup works as with stock files and gives the same result. With
`jrFingerprintStorage` selected it reads each page of fingerprints with one `LoadBatch` call. If
the service is older than that call, refuses the batch size, or fails during the cleanup, the
rest of that cleanup reads one fingerprint per call and its log says `jr-fingerprints: LoadBatch
...; the rest was read one record per call`. Update the service before or together with the
plugin to get the batched cleanup.

### Status counters

**Status → Copies since start** (reset at every Jenkins start): `queued`, `verified`,
`mismatched` (a copy read back different), `failed`, `dropped` (the queue of 10,000 ids was full;
`failed` and `dropped` both count towards the failed-copy threshold), `skipped while down` (saves while the last probe found the service down;
the next sync catches up, and they don't count for the threshold) and `waiting`.

### Rollback

Same rule as the other adapters ([overview](README.md#automatic-rollback)): with the defaults any
mismatch, or more than 1 % failed copies after 20, drops one stage (`PRIMARY` → `VERIFY` →
`SHADOW`), except once `jrFingerprintStorage` is selected (above). Latency samples are `Save`,
`Load`, `Delete`, `IsReady` and `List`. `LoadBatch` (the batched cleanup and sync read) is not
recorded for any trigger: a service older than that call is not a version mismatch. Monitor: **jr-fingerprints migration health**. Reset:
[Reset after review](README.md#reset-after-review).

### Files

| File | Where | Purpose |
|---|---|---|
| `io.github.jenkinsrust.fingerprints.JrFingerprintsConfiguration.xml` | `$JENKINS_HOME` | Settings and the recorded rollback |
| `jenkins.fingerprints.GlobalFingerprintConfiguration.xml` | `$JENKINS_HOME` | Core's fingerprint settings; with stage 3, `class="io.github.jenkinsrust.fingerprints.JrFingerprintStorage"` |
| `fingerprints/xx/yy/<id>.xml` | `$JENKINS_HOME` | Stock fingerprint files: read only in stages 1 and 2; moved out in stage 3 |

### Backup

Before `jrFingerprintStorage` is selected, the service holds a copy. After, it holds the only copy:
back it up ([overview](README.md#backup-and-restore)). Fingerprint calls carry no build, so there
is no trace context.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| **Mode** is `PRIMARY` but the stock files are still used | `jrFingerprintStorage` is not selected; `PRIMARY` then behaves as `VERIFY` | Expected; select the storage only when ready ([Stage 3 is one-way](#stage-3-is-one-way)) |
| **Sync now** says `Enable the adapter and set an address first (and save).` | The settings were not saved | Save, then press it again |
| **Sync now** says `A sync is already running.` | The daily or an earlier run is still going | Wait; the result appears under **Last sync** |
| **Last sync**: `stopped: not run, jr-fingerprints is not up (DOWN ...)` | The service was down or incompatible when the run started | Fix the service, then press **Sync now** (or wait for the daily run) |
| **Last sync**: `stopped: not run, jr-fingerprints is not up (UNKNOWN ...)` | The service did not answer the probe within twice the deadline | Check the service and the address; press **Sync now** |
| **Last sync** in stage 3 shows `skipped` above 0 | The service went down during the run; those stock files stay and are served from disk | Press **Sync now** once the service is back |
| **Last sync** shows `repaired` above 0 | Copies differed from the stock files | In `VERIFY` each one is a mismatch and rolls back. Look for a plugin writing fingerprints in a way the copy misses; report it |
| System log: `copy of fingerprint ... failed` | A `Save` failed, for example the service was down or the record was over `max_record_bytes` | Check the service log and `jr_fingerprints_rpc_errors_total`; the next sync copies it again |
| Builds fail recording fingerprints after stage 3 | The service is unreachable: saves have no fallback | Restore the service; there is no automatic fallback by design |
| Error: `jr-fingerprints stores hudson.model.Fingerprint only, not ...` | A plugin uses its own `Fingerprint` subclass | That plugin's fingerprints can't be stored in stage 3; stay in stages 1 and 2 |
| Service log warns about TLS without client certificates | `[tls]` has no `client_ca_file` | Add `client_ca_file` (mutual TLS) |
| Sync is slow on a large store | The local store lists the whole data directory per shard ([known limit](../components/fingerprints.md#known-limits)) | Known limit |
