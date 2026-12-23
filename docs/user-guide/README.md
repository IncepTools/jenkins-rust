# Operator guide

Status: **Draft** · covers `jr-logd`, `jr-artifacts`, `jr-fingerprints` and `jr-events` as built

This guide is for the people who install and run the Phase 1 components on a Jenkins
controller. It says how to install, configure, operate and troubleshoot them. It does not
explain the design: each page links to the [component design](../components/README.md) for the
reasons behind a behaviour.

| Page | Component | Jenkins extension point |
|---|---|---|
| This page | What the four components share: install, settings, migration stages, rollback, health, TLS, backup | |
| [jr-logd](logd.md) | Pipeline console logs | `LogStorageFactory` (workflow-api) |
| [jr-artifacts](artifacts.md) | Archived artifacts | `ArtifactManagerFactory` (core) |
| [jr-fingerprints](fingerprints.md) | Fingerprints | `FingerprintStorage` (core) |
| [jr-events](events.md) | SCM webhooks | servlet filter for observation; the SCM plugins' own HTTP endpoints for delivery |

Every component has two parts:

- a **Rust service** (`jr-logd`, `jr-artifacts`, `jr-fingerprints`, `jr-events`), a separate
  process that stores the data, and
- a **Java adapter**, a Jenkins plugin (`jr-logd-adapter`, ...) that connects Jenkins to the
  service over gRPC. Every adapter needs the library plugin `jr-common-adapter`.

!!! warning "Before you start"
    - **Every adapter is off by default.** While it is off, Jenkins behaves exactly as stock
      ([migration plan §10.1](../10-migration-plan.md#101-what-no-functional-change-means)).
    - **Releases are on GitHub only.** Tagged releases publish container images to the GitHub
      Container Registry and the plugins and binaries as GitHub Release assets
      ([Download a release](#download-a-release)). Nothing is in the Jenkins update center. You
      can also build everything from this repository (below).
    - **The latency budgets were measured on one machine.** The defaults (10 ms per
      control-plane call, 25 ms to the first page of a bulk read, each × 2) come from
      adapter-side measurements with the services on the same host. Raise `latencyBudgetMillis`
      and `bulkLatencyBudgetMillis` if the service runs on another host
      ([§10.3](../10-migration-plan.md#latency-budgets)).
    - This is not an official Jenkins project.

## Install

### Requirements

| What | Requirement | Source |
|---|---|---|
| Jenkins | 2.580.3 or newer: the adapters are built against Jenkins 2.580.3 (`jenkins.version` in each adapter's `pom.xml`) | [`java-adapters/jr-logd-adapter/pom.xml`](https://github.com/IncepTools/jenkins-rust/blob/main/java-adapters/jr-logd-adapter/pom.xml) |
| Java on the controller | What your Jenkins version needs; the test controller uses JDK 21 | [`docker/jenkins.Dockerfile`](https://github.com/IncepTools/jenkins-rust/blob/main/docker/jenkins.Dockerfile) |
| Plugins | `credentials` for every adapter; `workflow-api` for `jr-logd-adapter`; `plain-credentials` for `jr-events-adapter`. Optional: `opentelemetry` (trace context), `scm-api` (`jr-events` Native stage), `configuration-as-code` (YAML) | the adapters' `pom.xml` files |
| Service data directory | A local, **case-sensitive** file system (the Linux default). On a case-insensitive one, such as the macOS default, keys that differ only by case share one file | `jr-storage` `LocalFsStore` |
| Service network | The controller reaches each service's gRPC port. Only `jr-events` needs a port that SCM providers reach | |

The service binaries store data on local disk only (`LocalFsStore` in every `main.rs`). The
`object_store` backend in `jr-storage` is not selectable from a service's configuration file yet.

### Download a release

Each release `vX.Y.Z` has, for the version `X.Y.Z` (the examples use `X.Y.Z`; put in a real one
from the [releases page](https://github.com/IncepTools/jenkins-rust/releases)):

| What | Where |
|---|---|
| Service images, `linux/amd64` and `linux/arm64` | `ghcr.io/inceptools/jenkins-rust/<service>:X.Y.Z` |
| Service binaries, statically linked, any Linux | `<service>-X.Y.Z-x86_64-unknown-linux-musl.tar.gz`, `...-aarch64-unknown-linux-musl.tar.gz` |
| Plugins | `jr-common-adapter.hpi` and one `.hpi` per adapter |
| Checks | `SHA256SUMS`, `SHA256SUMS.sigstore.json` (signature), one `<asset>.spdx.json` SBOM per asset |

`<service>` is `jr-logd`, `jr-artifacts`, `jr-fingerprints` or `jr-events`. The release notes list
each image's digest. How releases are made: [Releases](../16-releases.md).

```sh
# Images: pin the digest from the release notes, not only the tag.
docker pull ghcr.io/inceptools/jenkins-rust/jr-logd:X.Y.Z@sha256:<digest>

# Binaries and plugins (or download them from the release page).
gh release download vX.Y.Z --repo IncepTools/jenkins-rust \
  --pattern 'jr-*-adapter.hpi' --pattern 'jr-logd-X.Y.Z-x86_64-*' --pattern 'SHA256SUMS*'
tar -xzf jr-logd-X.Y.Z-x86_64-unknown-linux-musl.tar.gz
```

If the registry package or the repository is private, log in first (`docker login ghcr.io`,
`gh auth login`) with an account that can read it.

An image runs as described under [Services: container image](#services-container-image), a
binary as under [Services: binary](#services-binary). Install the plugins as under
[Adapter plugins](#adapter-plugins). Upgrade the services before the adapters
([Upgrades](#upgrades)).

### Verify a download

Check every file before you install it. The commands need
[cosign](https://docs.sigstore.dev/cosign/system_config/installation/) 3 or newer and the
[GitHub CLI](https://cli.github.com/). Signatures are keyless: they prove that the release
workflow of this repository, run for tag `vX.Y.Z`, built the file.

```sh
# 1. Checksums (on macOS: shasum -a 256 --ignore-missing -c SHA256SUMS).
sha256sum --ignore-missing -c SHA256SUMS

# 2. The checksum file was signed by the release workflow.
cosign verify-blob SHA256SUMS \
  --bundle SHA256SUMS.sigstore.json \
  --certificate-identity "https://github.com/IncepTools/jenkins-rust/.github/workflows/release.yml@refs/tags/vX.Y.Z" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com

# 3. Build provenance of a plugin or binary archive.
gh attestation verify jr-logd-adapter.hpi --repo IncepTools/jenkins-rust \
  --signer-workflow IncepTools/jenkins-rust/.github/workflows/release.yml
```

For an image, verify the signature and the provenance of the digest you run:

```sh
IMAGE=ghcr.io/inceptools/jenkins-rust/jr-logd@sha256:<digest>
cosign verify "$IMAGE" \
  --certificate-identity "https://github.com/IncepTools/jenkins-rust/.github/workflows/release.yml@refs/tags/vX.Y.Z" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
gh attestation verify "oci://$IMAGE" --repo IncepTools/jenkins-rust \
  --signer-workflow IncepTools/jenkins-rust/.github/workflows/release.yml

# The image's SBOM (SPDX), attached by the build.
docker buildx imagetools inspect "$IMAGE" --format '{{ json (index .SBOM "linux/amd64").SPDX }}'
```

!!! warning "A release without signatures"
    While the repository is private, a release may be published without signatures and
    attestations ([why](../16-releases.md#163-the-workflow)). Its release notes say so, and it
    has no `SHA256SUMS.sigstore.json`. Then only step 1 applies, and it only proves the files
    match `SHA256SUMS` from the same page.

### Build from source

The rest of this section builds the images, binaries and plugins yourself.

### Services: container image

One Dockerfile builds every service; `SERVICE` picks which one.

```sh
docker build -f docker/jr-service.Dockerfile --build-arg SERVICE=jr-logd \
  --build-arg JR_GIT_COMMIT="$(git rev-parse --short=12 HEAD)" -t jr-logd:dev .
```

`make docker SERVICE=jr-artifacts` does the same. `JR_GIT_COMMIT` is optional; the service
reports it in `GetInfo`, otherwise `unknown`.

| Image fact | Value |
|---|---|
| Base | `gcr.io/distroless/cc-debian13:nonroot`: no shell, no package manager |
| User | `nonroot` (uid 65532). Mounted key, secret and certificate files must be readable by this user |
| Entry point | `/usr/local/bin/jr-service --config /etc/jr/config.toml` |
| Built-in configuration | `config/<service>.container.toml`, copied to `/etc/jr/config.toml` |
| Data directory | `/var/lib/<service>`; mount a volume there |
| Ports | `jr-logd` 7410/7411, `jr-artifacts` 7420/7421, `jr-fingerprints` 7430/7431, `jr-events` 7440/7441 and webhooks 7442. The first of each pair is HTTP health and metrics, the second the gRPC API |

!!! danger "Replace the built-in configuration in production"
    The configuration baked into the image listens on all interfaces **without TLS**
    (`allow_plaintext = true`), for the local compose stack. Mount your own file over
    `/etc/jr/config.toml`, with a `[tls]` table. The entry point already passes `--config`, so
    mount the file at that path rather than adding a second `--config`.

The image has no shell, so a container health check cannot run `curl` inside it. Probe the
HTTP port from outside (see [Health checks](#health-checks)).

### Services: binary

A release has these binaries ready to download ([Download a release](#download-a-release)). To
build them:

```sh
cargo build --release --locked -p jr-logd -p jr-artifacts -p jr-fingerprints -p jr-events
target/release/jr-logd --config /etc/jr-logd/config.toml
```

Each binary takes one option, `--config <path>`, or the environment variable of the same meaning
(`JR_LOGD_CONFIG`, `JR_ARTIFACTS_CONFIG`, `JR_FINGERPRINTS_CONFIG`, `JR_EVENTS_CONFIG`). Without
either, the built-in defaults are used: loopback addresses and a `data/<service>` directory
relative to the working directory. `--help` and `--version` work as usual.
[Development setup](../13-development-setup.md) covers the toolchain; `make run-logd` (and
`run-artifacts`, `run-fingerprints`, `run-events`) runs a service with its example configuration.

The service handles `SIGTERM`: it stops taking new calls and gives running calls
`shutdown_grace_secs` (default 30) before it exits.

### Adapter plugins

A release has the `.hpi` files ready to download ([Download a release](#download-a-release)). To
build them:

```sh
cd java-adapters
./mvnw -B -ntp package          # add -DskipTests to skip the test suites
```

Each module writes `<module>/target/<module>.hpi`. The version is `0.0.0-SNAPSHOT` unless you pass
`-Dchangelist=X.Y.Z` ([versions](../16-releases.md#162-versions)). Install `jr-common-adapter.hpi` and the
adapters you need:

- **Plugin manager:** **Manage Jenkins → Plugins → Advanced settings → Deploy Plugin**, one file
  at a time, `jr-common-adapter` first. Install the required plugins from the table above first.
- **Container image of the controller:** copy each file to
  `/usr/share/jenkins/ref/plugins/<module>.jpi`, as the repository's test controller does
  ([`docker/jenkins.Dockerfile`](https://github.com/IncepTools/jenkins-rust/blob/main/docker/jenkins.Dockerfile)).

Restart Jenkins. Nothing changes until you enable an adapter.

## Configure

### Service configuration file

Each service reads one TOML file at start-up. Rules that apply to all four:

- Every key is optional. A missing key takes its default; a missing file means all defaults.
- **Unknown keys are refused.** A typo stops the service at start-up with
  `invalid config file <path>: ...`.
- The example files list every key with its default, and a unit test in each service fails if
  they differ from the code:
  [`jr-logd`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-logd.example.toml),
  [`jr-artifacts`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-artifacts.example.toml),
  [`jr-fingerprints`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-fingerprints.example.toml),
  [`jr-events`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-events.example.toml).
  Start from them.
- Limits are bounded: a 0 is raised to the minimum.
- The file is read once. A change needs a restart.

Keys every service has:

| Key | Default | Meaning |
|---|---|---|
| `listen` | `127.0.0.1:74x0` | HTTP: `/healthz`, `/readyz`, `/metrics` (and `/status` on `jr-events`) |
| `grpc_listen` | `127.0.0.1:74x1` | gRPC API, gRPC health and `jr.common.v1.InfoService` |
| `data_dir` | `data/<service>` | Local data directory |
| `log_format` | `"text"` | `"text"` or `"json"` (the container configuration uses `json`) |
| `grpc_max_concurrent_streams` | 256 | HTTP/2 streams per gRPC connection |
| `storage_timeout_secs` | 30 | Each storage operation |
| `shutdown_grace_secs` | 30 | Time for running calls after `SIGTERM` |
| `health_check_interval_secs` | 5 | How often storage is checked for `/readyz` and gRPC health |
| `[tls]` `cert_file`, `key_file`, `client_ca_file`, `allow_plaintext` | unset, unset, unset, `false` | TLS on the gRPC port ([TLS](#tls-mutual-tls-and-tokens)) |
| `[telemetry]` `otlp_endpoint`, `sample_ratio`, `export_timeout_secs` | unset, `1.0`, `10` | OpenTelemetry trace export over OTLP/HTTP ([Logs and traces](#logs-and-traces)) |

`x` is 1 for `jr-logd`, 2 for `jr-artifacts`, 3 for `jr-fingerprints` and 4 for `jr-events`.
Each component page lists the keys of its own service.

| Environment variable | Effect |
|---|---|
| `JR_LOGD_CONFIG`, `JR_ARTIFACTS_CONFIG`, `JR_FINGERPRINTS_CONFIG`, `JR_EVENTS_CONFIG` | Configuration file, if `--config` is not given |
| `RUST_LOG` | Log level filter, for example `info,jr_logd=debug`. Default `info` |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Turns on trace export when `[telemetry] otlp_endpoint` is not set |

### Adapter settings

Each adapter has a section in **Manage Jenkins → System**, and a key under `unclassified:` in
Configuration as Code (JCasC): `jrLogd`, `jrArtifacts`, `jrFingerprints`, `jrEvents`. Changing a
setting needs the Administer permission. The settings below are the same in every adapter
(class `AbstractServiceConfiguration` in `jr-common-adapter`); each component page lists the rest.

| UI label | JCasC key | Default | Accepted values |
|---|---|---|---|
| Enable the ... adapter | `enabled` | `false` | |
| Service address | `address` | empty | `host:port` or a gRPC target URI; no spaces |
| Deadline per call (seconds) | `deadlineSeconds` | 5 | 1 to 300 |
| Use TLS | `tlsEnabled` | `false` | |
| Server CA certificate (PEM) | `tlsServerCaCertificate` | empty: the JVM's default trust store | PEM text, one or more certificates |
| Client certificate for mutual TLS | `tlsClientCredentialsId` | empty: no client certificate | ID of a Jenkins *certificate* credential |
| Allow plaintext to a non-loopback address (insecure) | `allowPlaintext` | `false` | |
| Mode | `mode` | lowest stage | see [Migration stages](#migration-stages) |
| Roll back one stage automatically when a threshold is exceeded | `autoRollback` | `true` | |
| Mismatch threshold (%) | `mismatchThresholdPercent` | 0 (any mismatch) | 0 to 100 |
| Service error-rate threshold (%) | `errorRateThresholdPercent` | 1 | 0 to 100 |
| Error-rate window (minutes) | `errorRateWindowMinutes` | 5 | 1 to 1440 |
| Latency budget per control-plane call (ms) | `latencyBudgetMillis` | 10 (a saved 5, the old default, loads as 10) | 1 to 60000 |
| Latency budget per bulk read, time to the first page (ms) | `bulkLatencyBudgetMillis` | 25 | 1 to 60000 |
| Roll back when p99 is above the budget times | `latencyBudgetMultiplier` | 2 | 1 to 100 |
| Latency window (minutes) | `latencyWindowMinutes` | 15 | 1 to 1440 |
| Calls before the error rate and p99 are judged | `minCallsForServiceRates` | 100 (per kind of call for the p99) | 1 or more |

- The UI checks each value as you type. JCasC does not refuse out-of-range numbers: the setters
  **clamp** them (a deadline of 0 or less becomes 5, a deadline above 300 becomes 300; a window
  of 0 or less becomes its default).
- The adapter is in use only when it is enabled **and** has an address.
- **Test connection** probes the service with the values in the form, before you save, and names
  the problem if there is one.
- Health is probed every 30 s, after a save in the UI, and once while Jenkins starts
  ([Health at startup](#health-at-startup)).
- The rollback state (stage rolled back to, reason, time) is saved with the settings but has **no
  JCasC key**: YAML can't set or clear it ([Reset after review](#reset-after-review)).
- Every adapter's JCasC example in this guide is loaded by a test of that adapter
  (`UserGuideJcascTest`), so the keys shown are the keys the plugin accepts.

**Values from files in JCasC.** Configuration as Code can read a value from a file with
`${readFile:<path>}`; the repository's test controller uses it for its admin password
([`docker/jenkins/casc.yaml`](https://github.com/IncepTools/jenkins-rust/blob/main/docker/jenkins/casc.yaml)).
You can use it for `tlsServerCaCertificate`. Never put private keys in `tlsServerCaCertificate`:
the client key belongs in the certificate credential.

## Operate

### Migration stages

Each component moves through the stages of the
[migration ladder](../10-migration-plan.md#103-the-migration-ladder) one at a time. The stage is
the `mode` setting.

| Stage | `jr-logd`, `jr-artifacts`, `jr-fingerprints` | `jr-events` |
|---|---|---|
| 1 | `SHADOW` (default): stock is the source of truth; a copy goes to the service in the background and is checked | `OBSERVE` (default): webhooks still reach Jenkins directly; the adapter compares and never forwards |
| 2 | `VERIFY`: as `SHADOW`, and reads are also compared | none |
| 3 | `PRIMARY`: reads come from the service for verified data, stock kept as fallback | `DELIVER`: webhooks reach Jenkins only through `jr-events` |
| Native | | `NATIVE`: as `DELIVER`, but events an installed factory takes are fired inside Jenkins |

Stage 4 ("Rust only", no stock copy) is not built for any component.

**How to promote.**

1. Check the exit gate of the current stage in
   [§10.3](../10-migration-plan.md#103-the-migration-ladder): for example 7 days in stage 1 with
   no lost records, and 0 mismatches over at least 10,000 compared reads in stage 2. Read the
   counters under **Status** in the adapter's section (each component page explains them).
2. Make sure no rollback is recorded: **Status** shows no "Rolled back from ..." line and no
   migration monitor shows in **Manage Jenkins**. If one does, review it and
   [reset](#reset-after-review) first.
3. Set `mode` to the next stage, in the UI (**Save**) or in JCasC. It applies at once; there is
   no restart.
4. Watch **Effective mode** under **Status**: it must show the new stage.

Read the component page before you promote: `jr-artifacts` and `jr-fingerprints` need a second
setting, and `jr-events` needs changes at the SCM provider and in the service.

**How to demote by hand.** Set `mode` to a lower stage. Every stage below stage 3 keeps the stock
copy complete, so this loses nothing. Exception: once `jrFingerprintStorage` is the selected
fingerprint storage there is no way back yet ([jr-fingerprints](fingerprints.md#stage-3-is-one-way)).

**Turning a component off** (stage 0) is unticking **Enable**. It is never done automatically.

### Automatic rollback

Every adapter watches its own results and the service, and drops **one stage** by itself when a
threshold is exceeded ([§10.3 as built](../10-migration-plan.md#automatic-rollback-triggers)).

| Trigger | Fires when (defaults) | Settings |
|---|---|---|
| Mismatch | The mismatch rate since the last reset is above 0 %: any copy or compared read that differs | `mismatchThresholdPercent` |
| Incomplete copies | Abandoned copies (failed forwards for `jr-events`) are above 1 % (5 % for `jr-events`) once 20 have finished | `incompleteThresholdPercent`, plus `minBuildsForRates`, `minCopiesForRates` or `minEventsForRates` |
| Service error rate | More than 1 % of calls failed over 5 minutes, judged once the window holds 100 calls | `errorRateThresholdPercent`, `errorRateWindowMinutes`, `minCallsForServiceRates` |
| Service down | Every call failed for a whole error window. The 30 s health probe alone is enough, so this fires on an idle controller too | as the error rate |
| p99 latency | Control-plane calls: more than 1 % took longer than 2 × 10 ms over 15 minutes. Bulk reads: more than 1 % took longer than 2 × 25 ms to their first page. Each kind is judged on its own once its window holds 100 calls, and only when the slow calls fall in at least 3 separate 30-second intervals, so one pause that slows every call at once does not roll back | `latencyBudgetMillis`, `bulkLatencyBudgetMillis`, `latencyBudgetMultiplier`, `latencyWindowMinutes`, `minCallsForServiceRates` |
| Version mismatch | The health probe finds the service `INCOMPATIBLE`, or a call is answered `UNIMPLEMENTED` | always on |

What you see after a rollback:

- **Status** in the adapter's section: "Effective mode" is one stage lower than "Mode", and a line
  `Rolled back from <stage> to <stage>: <reason>`.
- A `WARNING` in the Jenkins system log: `<service> adapter rolled back from <stage> to <stage>: <reason>`.
- The administrative monitor **`<service>` migration health** in **Manage Jenkins**.

At the lowest stage there is nothing to drop to, so a threshold only shows the monitor. With
`autoRollback: false` every trigger only shows the monitor. The recorded rollback survives a
restart; the counters and windows do not. Nothing ever moves a stage up by itself.

#### Reset after review

The migration monitor has a **Reset after review** button (Administer permission). It clears the
recorded rollback, which returns the adapter to the configured `mode`, and starts new counters and
windows. Find and fix the cause first, or the same trigger drops the stage again.

The button posts to `<jenkins-url>/administrativeMonitor/<monitor class>/reset`, for example
`io.github.jenkinsrust.logd.LogdMigrationMonitor`, `...artifacts.ArtifactsMigrationMonitor`,
`...fingerprints.FingerprintsMigrationMonitor` and `...events.EventsMigrationMonitor`. A script
can make the same POST with an administrator's API token.

!!! warning "Lowering `mode` hides a rollback; it does not clear it"
    A rollback is in force only while its stage is below the configured `mode`. If you lower
    `mode` to the rolled-back stage, the monitor goes away, but the rollback stays recorded. When
    you raise `mode` again, the old rollback is back in force and **Effective mode** stays low.
    Use **Reset after review** before promoting.

### Health checks

**Services.** On the HTTP port (`listen`):

| Endpoint | Answers |
|---|---|
| `GET /healthz` | 200 while the process serves HTTP (liveness) |
| `GET /readyz` | 200 while storage answers and the service is not shutting down; otherwise 503 (readiness) |
| `GET /metrics` | Prometheus text format |
| `GET /status` | `jr-events` only: JSON with `mode`, `queued`, `in_flight`, `queued_bytes`, `subscribed`, `oldest_received_unix_millis` |

The gRPC port serves the standard `grpc.health.v1.Health` service, with the same state as
`/readyz`. With mutual TLS a gRPC probe needs a client certificate, so point container and
Kubernetes probes at the HTTP port, which needs none and carries no build data
([details](../components/logd.md#tls-and-mutual-tls)).

**Adapters.** Each adapter probes its service every 30 seconds, after every save, and when you
press **Test connection**. A probe checks `grpc.health.v1.Health` and `GetInfo`. **Status →
Health** shows the result:

| Health | Meaning | Effect |
|---|---|---|
| `UNKNOWN` | Not probed yet, or the adapter is off | Not in use |
| `UP` | Reachable, serving, and the service lists the API the adapter needs (`jr.logd.v1`, ...) | In use |
| `DOWN` | Not reachable, not serving, or the TLS settings can't be used | New work uses stock; counts towards the "service down" trigger |
| `INCOMPATIBLE` | Reachable, but the service does not offer the adapter's API | Not in use; version mismatch trigger |

**Status → Service calls** shows the counts in the error-rate and latency windows.

### Health at startup

Each adapter decides from the **last health probe** whether to use its service (for example,
whether a build's log goes to `jr-logd`). The periodic probe runs every 30 s, and its first run
comes at a random time within the first 30 s. So that the first builds after a restart do not
fall back to stock for no reason, every enabled adapter also probes its service while Jenkins
starts, before any build can start:

- All enabled adapters are probed in parallel.
- Jenkins waits for the answers for **at most the largest `deadlineSeconds`** among them
  (default 5 s). It waits that long only if a service does not answer at all; a refused
  connection or an answer ends the wait at once. A disabled adapter adds nothing.
- If the wait ends without an answer, the probe finishes in the background. A build that starts
  before it has finished uses stock, and the adapter starts another probe at once.
- A service that is down at startup is `DOWN`: builds use stock, exactly as when it goes down
  later.

The system log shows one line per enabled adapter, for example `jr-logd at startup: UP (...)`.
The same "probe at once" applies after a JCasC reload that changes an address, which does not
go through the configuration page.

### Metrics

Each service exports Prometheus metrics at `GET /metrics` on its HTTP port. Labels never carry
job names, tokens, repository names or secrets.

| Service | Metrics | Reference |
|---|---|---|
| `jr-logd` | `jr_logd_append_bytes_total`, `jr_logd_active_writers`, `jr_logd_active_tails`, `jr_logd_rpc_requests_total{method}`, `jr_logd_rpc_errors_total{method,code}`, `jr_logd_read_duration_seconds` | [design](../components/logd.md#metrics) |
| `jr-artifacts` | `jr_artifacts_upload_bytes_total`, `jr_artifacts_read_bytes_total`, `jr_artifacts_active_uploads`, `jr_artifacts_active_reads`, `jr_artifacts_hash_mismatches_total`, `jr_artifacts_rpc_requests_total{method}`, `jr_artifacts_rpc_errors_total{method,code}`, `jr_artifacts_gc_uploads_reclaimed_total`, `jr_artifacts_gc_bytes_reclaimed_total`, `jr_artifacts_gc_errors_total` | [design](../components/artifacts.md#metrics) |
| `jr-fingerprints` | `jr_fingerprints_rpc_requests_total{method}`, `jr_fingerprints_rpc_errors_total{method,code}`, `jr_fingerprints_rpc_duration_seconds{method}` | [design](../components/fingerprints.md#metrics) |
| `jr-events` | `jr_events_webhooks_total{provider,outcome}`, `jr_events_webhook_duration_seconds{provider}`, `jr_events_queue_events`, `jr_events_queue_bytes`, `jr_events_delivered_total`, `jr_events_acked_total`, `jr_events_corrupt_records_total`, `jr_events_rpc_requests_total{method}`, `jr_events_rpc_errors_total{method,code}`, `jr_events_rpc_duration_seconds{method}` | [design](../components/events.md#metrics) |

Good first alerts: `/readyz` not 200; a rising `*_rpc_errors_total`; any
`jr_artifacts_hash_mismatches_total` or `jr_events_corrupt_records_total`; `jr_events_queue_events`
growing while the adapter is subscribed.

The adapters export no metrics of their own. Their counters (since the last Jenkins start) are
under **Status** in each adapter's section, and every rollback is a `WARNING` in the system log.

### TLS, mutual TLS and tokens

The `[tls]` table secures the **gRPC port** of each service. The HTTP port carries only health and
metrics and stays plaintext; the `jr-events` webhook port has no TLS of its own, so put a TLS
proxy or ingress in front of it.

| Service `[tls]` | Service behaviour | Adapter settings |
|---|---|---|
| none (default) | Plaintext. On a non-loopback `grpc_listen` the service **refuses to start** unless `allow_plaintext = true`, and then logs an `INSECURE` warning | `tlsEnabled: false`; the address must be loopback (`localhost`, `127.0.0.0/8`, `::1`), otherwise also `allowPlaintext: true` |
| `cert_file` + `key_file` | Server-only TLS; the service logs a warning that any client reaching the port can use it | `tlsEnabled: true`; `tlsServerCaCertificate` = the CA that signed the server certificate (or leave it empty if the JVM trusts that CA) |
| + `client_ca_file` | Mutual TLS: every client needs a certificate signed by that CA | as above, plus `tlsClientCredentialsId` = a certificate credential signed by that client CA |

**Use mutual TLS in production.** The services make no access decisions: Jenkins checks
permissions in the adapter, and the service trusts whoever holds a certificate from its client CA.
`jr-fingerprints` and `jr-events` have no tokens at all, so without mutual TLS anyone who reaches
the gRPC port can read and change their data.

- The adapter's server name check is the standard one: the server certificate must name the
  host in `address`.
- The loopback check uses literal addresses and `localhost` only; names are never resolved for it.
- The client certificate is a Jenkins *certificate* credential (for example an uploaded PKCS#12
  file). The adapter stores only its ID and rebuilds the channel within 30 s when the certificate
  behind the ID changes, so renewing it needs no restart.
- A service reads its certificate files at start-up only: replace them and restart the service.
- How to issue, rotate and revoke certificates, including with cert-manager:
  [Issuing and rotating certificates](../components/logd.md#issuing-and-rotating-certificates).
  The same steps apply to every service.

**Write tokens** (`jr-logd`, `jr-artifacts`). The service signs short-lived write tokens with a
key from `token_key_file` (at least 32 bytes; a trailing newline is ignored). Without the file the
service makes a random key at start-up, and tokens issued before a restart are rejected after it.
Set it in production:

```sh
head -c 32 /dev/urandom > token.key && chmod 600 token.key
```

A key file, or a `jr-events` webhook secret file, that group or others can read is accepted with a
warning (`use chmod 600`). In the container the owner must be uid 65532.

### Logs and traces

- **Service logs** go to standard output. `log_format = "json"` gives one JSON object per line;
  inside a gRPC call each line carries `trace_id` and `span_id`. `RUST_LOG` sets the level.
- **Adapter logs** go to the Jenkins system log, under the loggers `io.github.jenkinsrust.common`
  and `io.github.jenkinsrust.<logd|artifacts|fingerprints|events>`. Add a log recorder for them
  at `FINE` while you debug.
- **Traces.** A service exports spans when `[telemetry] otlp_endpoint` (or
  `OTEL_EXPORTER_OTLP_ENDPOINT`) is set, to `<endpoint>/v1/traces` over OTLP/HTTP.
  With the Jenkins OpenTelemetry plugin installed, the `jr-logd` and `jr-artifacts` adapters send
  the build's W3C `traceparent`, so the service's spans join the build's trace.

### Backup and restore

The service data is in `data_dir` (`/var/lib/<service>` in the container). Nothing else in the
service needs a backup, except the files you made yourself: the configuration file, `token_key_file`,
certificates and webhook secrets.

| Component and stage | What the service holds | Backup need |
|---|---|---|
| `jr-logd`, `jr-artifacts`: every stage built | A copy. The stock log and archive in the build directory stay complete | Optional: losing the data loses no build data |
| `jr-fingerprints` before `jrFingerprintStorage` is selected | A copy of the stock fingerprint files | Optional |
| `jr-fingerprints` after `jrFingerprintStorage` is selected | **The only copy** of every fingerprint moved in | **Required** |
| `jr-events` in `OBSERVE` | Mirrored webhooks waiting to be compared | Optional |
| `jr-events` in `DELIVER` or `NATIVE` | **Webhooks not yet delivered** | Recommended: a lost queue loses the build triggers in it |

How:

- Take a point-in-time snapshot of the volume (file system or storage snapshot), or copy the
  directory while the service is stopped. A file-by-file copy of a running service is not tested.
- Back up the Jenkins side as you do today. The adapter settings are in `$JENKINS_HOME`, in
  `io.github.jenkinsrust.<component>.Jr<Component>Configuration.xml` (for example
  `io.github.jenkinsrust.logd.JrLogdConfiguration.xml`), including the recorded rollback. Some
  adapters also write small files into build directories (see each component page).
- **After a restore**, the service holds older data than Jenkins expects. Set `mode` to the lowest
  stage, check the counters, and promote again.

### Upgrades

- The adapter checks at every probe that the service offers its API (`jr.logd.v1`, ...). Within
  a major version the contracts stay backwards compatible (fields are added, never removed or
  renumbered), so **upgrade the service first**,
  then the adapters. An adapter newer than its service may call a method the service does not
  have; that call is answered `UNIMPLEMENTED` and counts as a version mismatch, which rolls back.
- During a service restart, adapters fall back as described on each component page, and the
  "service down" trigger fires if the service stays down for a whole error window (5 minutes by
  default).
- The settings' saved file names, JCasC keys and `mode` names are kept stable on purpose; tests
  pin them.

## Troubleshooting

Problems common to every component. Each component page has its own table.

| Symptom | Cause | Fix |
|---|---|---|
| Service exits at start: `invalid config file ...: unknown field ...` | A typo or a key from another service | Compare with the example file; every key is listed there |
| Service exits: `gRPC listen address ... is not loopback and TLS is off` | Non-loopback `grpc_listen` without `[tls]` | Configure `[tls]`, or set `allow_plaintext = true` on a trusted network only |
| Service exits: `reading token key file ...` or `token key file ...` | File missing, unreadable, or shorter than 32 bytes | Fix the path and permissions (uid 65532 in the container); make a 32-byte key |
| Service exits: `opening data directory ...` | The directory can't be created or written | In the container, mount a volume owned by uid 65532 at `/var/lib/<service>` |
| Status: `DOWN ...: <service> not reachable` | Wrong address, service down, or a firewall | Check `address` and the service's `grpc_listen`; use **Test connection** |
| System log at startup: `<service>: no health answer within ... ms; the probe goes on in the background` | The service did not answer within the deadline while Jenkins started; the first builds may use stock | Check that the service starts before Jenkins, and its address ([Health at startup](#health-at-startup)) |
| Status: `DOWN ...: adapter TLS configuration: plaintext to ... is refused because it is not a loopback address` | TLS off and a non-loopback address | Turn on TLS (recommended), or tick **Allow plaintext** |
| `TLS handshake with <service> failed: ... (<service> requires a client certificate ...)` | Mutual TLS on the service; no client certificate, or one from another CA | Choose a certificate credential signed by the service's `client_ca_file` CA |
| `TLS handshake ... (the server certificate is not signed by the configured server CA)` | Wrong or missing `tlsServerCaCertificate` | Paste the CA that signed the server certificate |
| `TLS handshake ... (the server certificate does not match the address)` | The certificate does not name the host in `address` | Use the name in the certificate's subjectAltName, or reissue it |
| `TLS handshake ... (the service does not speak TLS on this port ...)` | **Use TLS** on, but the service has no `[tls]` | Configure `[tls]` on the service, or turn TLS off on loopback only |
| `adapter TLS configuration: certificate credential '<id>' not found` | The ID does not exist, or is not a certificate credential | Create a certificate credential (Credentials plugin) and choose it |
| Status: `INCOMPATIBLE ...: <service> is not compatible with this adapter: ...` | The service is older than the adapter, or the address points at another service | Upgrade the service; check the port |
| Rolled back with `service error rate 100 % ...` | The service was down for a whole error window | Fix the service, then **Reset after review** |
| Rolled back with `p99 latency is above ...` | Control-plane calls were slower than 2 × the budget, in a sustained way, often because the service runs on another host | Raise `latencyBudgetMillis` to a value you measured, then reset |
| Rolled back with `p99 time to first byte of bulk reads is above ...` | Pages or chunks took longer than 2 × the bulk budget to start arriving: a slow disk or object store behind the service, or a slow network | Raise `bulkLatencyBudgetMillis` to a value you measured, then reset |
| **Effective mode** stays below **Mode** after you raised `mode` | An older rollback is still recorded | **Reset after review** ([why](#reset-after-review)) |
| The enable checkbox shows `Not enabled in practice: INCOMPATIBLE ...` | As `INCOMPATIBLE` above | Upgrade the service |
| Keys that differ only by case overwrite each other in the service | Data directory on a case-insensitive file system | Use a case-sensitive file system |
