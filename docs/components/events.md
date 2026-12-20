# `jr-events`: webhook gateway

Status: **Service implemented** (Rust crate `crates/jr-events`, gRPC API `jr.events.v1`,
Forward mode only); **Java adapter implemented** (`java-adapters/jr-events-adapter`, Observe and
Deliver stages) · Phase 1 · Order 4

## Problem

SCM webhooks (GitHub, GitLab, Bitbucket, Gitea) arrive at plugin endpoints on the controller,
such as `/github-webhook/`. During busy periods, for example a monorepo push, many repositories
at once, or a replay after an outage, the controller:

- spends request threads on signature checks and JSON parsing,
- fires many `SCMEvent`s that each trigger branch indexing or polling,
- can slow down the UI and the Queue for everyone.

## Design

`jr-events` sits **in front** of the controller for webhook traffic only:

```
SCM ──► jr-events (Rust, stateless, horizontally scalable)
          1. verify signature (per-provider secret)
          2. parse + normalise (repo, ref, event type, commit)
          3. de-duplicate (same repo+ref within window)
          4. coalesce bursts (N pushes to one ref → 1 event with latest head)
          5. rate-limit per repo / per org
          6. persist to a small durable queue (SQLite / PostgreSQL)
          │
          ▼  gRPC stream, at a pace the controller can take
jr-events-adapter (Java) ──► fires SCMHeadEvent / SCMSourceEvent through scm-api
                             (or forwards the original payload to the plugin's endpoint)
```

Two integration modes, chosen per provider:

| Mode | How | Pros | Cons |
|---|---|---|---|
| **Forward** | Re-POST the original, verified payload to the plugin's endpoint at a controlled rate | Zero plugin-specific code in the adapter; identical behaviour | Controller still parses each forwarded payload |
| **Native** | Adapter builds `SCMEvent`s from normalised data | Much cheaper for the controller | Must match each SCM plugin's event semantics exactly |

Start with **Forward**: it is safe and already absorbs bursts. Add **Native** per provider only
where benchmarks show a need.

## Implemented

The Rust service (`crates/jr-events`) implements steps 1–6 of the design for **Forward** mode.
**Native** mode is not built. The Java adapter is described in [Adapter](#adapter). Run it with
`make run-events` (config: [`config/jr-events.example.toml`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-events.example.toml)).

### Ports

| Port | Default | Serves |
|---|---|---|
| `listen` | `127.0.0.1:7440` | HTTP `/healthz`, `/readyz`, `/metrics`, `/status` (JSON: mode, queue depth, subscriber) |
| `grpc_listen` | `127.0.0.1:7441` | gRPC `jr.events.v1.EventService`, `grpc.health.v1.Health`, `jr.common.v1.InfoService` |
| `webhook_listen` | `127.0.0.1:7442` | HTTP `POST /webhook/<provider>`: the only port SCM providers need to reach |

The webhook port is plain HTTP: terminate TLS in front of it (ingress or proxy). The gRPC port
follows the same TLS rules as the other services: plaintext only on loopback unless
`allow_plaintext = true`; mutual TLS recommended.

### Providers and signatures

| Provider | Path | Event header | Delivery id | Signature |
|---|---|---|---|---|
| GitHub | `/webhook/github` | `X-GitHub-Event` | `X-GitHub-Delivery` | `X-Hub-Signature-256: sha256=<hex HMAC-SHA256>` |
| GitLab | `/webhook/gitlab` | `X-Gitlab-Event` | `X-Gitlab-Event-UUID` | `X-Gitlab-Token` (shared token, constant-time compare) |
| Gitea | `/webhook/gitea` | `X-Gitea-Event` | `X-Gitea-Delivery` | `X-Gitea-Signature: <hex HMAC-SHA256>` |
| Bitbucket | `/webhook/bitbucket` | `X-Event-Key` | `X-Request-UUID`, else `X-Request-Id` | `X-Hub-Signature: sha256=<hex HMAC-SHA256>` |

A provider is accepted only when `[providers.<name>] secret_file` is set; others get 404.
Unsigned webhooks are always rejected. Header names and formats follow each provider's public
documentation and are pinned by unit tests (including GitHub's published test vector). They
are **not yet checked against recorded deliveries** from every provider.

### Intake, in order

| Step | Failure answer |
|---|---|
| Service not shutting down | 503 |
| Provider known and configured | 404 |
| Free intake slot (`max_concurrent_webhooks`) | 503 + `Retry-After` |
| Body within `max_payload_bytes` (25 MiB) and `webhook_read_timeout_secs` | 413 / 408 |
| Event type header present | 400 |
| Signature matches (checked before the body is parsed) | 401 |
| Per-repository rate limit (off by default) | 429 + `Retry-After` |
| Stored durably (queue limits, storage) | 503 + `Retry-After` |
| Accepted: **202**; repeated delivery id: **200**, not stored again | |

Signature checks and JSON parsing run on `spawn_blocking`. Every outcome is counted in
`jr_events_webhooks_total{provider,outcome}`, so no webhook is dropped silently.

### Normalisation

Only used for coalescing, rate limits and the status page; the adapter forwards the original
payload. A payload that cannot be read is still queued, without these fields, and never
coalesced.

| Provider | Push event | Repository | Ref, head |
|---|---|---|---|
| GitHub, Gitea | `push` | `repository.full_name` | `ref`, `after` |
| GitLab | `Push Hook` | `project.path_with_namespace` | `ref`, `after` |
| Bitbucket Data Center | `repo:refs_changed` with exactly one change | `repository.project.key/slug` | `changes[0].ref.id`, `changes[0].toHash` |
| Bitbucket Cloud | `repo:push` | `repository.full_name` | not read |

### Durable queue

- One versioned protobuf record per event (`StoredEvent { format_version = 1, event }`, pinned
  by a snapshot test) under `events/q/<20-digit sequence>` in a `jr_storage::BlobStore` (local
  disk in the binary). An in-memory index (no payloads) is rebuilt from storage on start.
- **Write first, then index:** the webhook is answered 202 only after its record is stored.
- **Order:** delivery in sequence order; it stops at an event whose record is still being
  written, so a slow write is never overtaken.
- **At least once:** events stay until acknowledged. Unacknowledged events are sent again when
  the subscriber changes or the service restarts (`delivery_attempt` counts redeliveries).
- **Bounded:** `max_queued_events` (100,000) and `max_queued_bytes` (4 GiB). A full queue
  answers 503 and stores nothing.
- **De-duplication:** a delivery id seen within `dedupe_window_secs` (300 s) is answered 200
  and not stored. The seen-id set is in memory only (bounded by `max_dedupe_entries`).
- **Coalescing (off by default, `coalesce_window_secs = 0`):** a push that updates the same
  repository and ref as a queued push received within the window replaces that push's record:
  one event with the latest head and payload, `coalesced` counting the merged ones. Only plain
  updates are merged (never ref creation or deletion), and only into events never sent, so an
  acknowledgement can never remove a newer payload. Coalescing drops the intermediate payloads
  (for example their `commits` lists); that is why it is opt-in.
- Records that cannot be read are logged, counted (`jr_events_corrupt_records_total`) and
  skipped, but never deleted.

### gRPC API (`proto/jr/events/v1/events.proto`)

| RPC | Behaviour |
|---|---|
| `Subscribe(max_in_flight)` → stream `Event` | Queue order; at most `max_in_flight` unacknowledged (default 64, cap 1024). One subscriber: a new `Subscribe` takes over and the old stream ends. Streams end on shutdown |
| `Ack(sequences)` | Removes handled events; unknown sequences are ignored, so it is safe to retry. At most 10,000 per call |
| `GetStatus` | Queue depth, in-flight count, bytes, mode, subscriber, oldest event time |

Each `Event` carries the original payload byte for byte, the headers the plugin needs (content
type, event type, delivery id, signature; **never** `X-Gitlab-Token`), the normalised fields,
`coalesced`, `delivery_attempt` and `observe_only`.

Errors: `QueueFull` → `RESOURCE_EXHAUSTED`, storage timeout → `DEADLINE_EXCEEDED`, storage
error → `UNAVAILABLE`, corrupt record → `DATA_LOSS`.

### Modes

| `mode` | Use | Events |
|---|---|---|
| `observe` (default) | Migration stage 1: webhook traffic is mirrored to `jr-events` and still reaches the controller directly | `observe_only = true`: the adapter compares them with what the plugin endpoint produced and **never forwards** them (no double-triggered builds) |
| `deliver` | Webhooks reach the controller only through `jr-events` | The adapter forwards them |

The flag is stored with each event at intake, so switching modes never delivers events that
were accepted while observing.

### Metrics

`jr_events_webhooks_total`, `jr_events_webhook_duration_seconds`, `jr_events_queue_events`,
`jr_events_queue_bytes`, `jr_events_delivered_total`, `jr_events_acked_total`,
`jr_events_corrupt_records_total`, and the usual `jr_events_rpc_*` counters and histogram.
No repository names, delivery ids or secrets in labels.

### Tests

Unit tests (signatures, normalisation, rate limiter, record format pin, error mapping, config
defaults) and integration tests: `tests/queue.rs` (order, in-flight limit, redelivery,
takeover, de-duplication, coalescing, limits, restart recovery, corrupt records, storage
failures and timeouts, shutdown), `tests/webhook.rs` (real HTTP: every status code above,
byte-exact payloads, token never stored), `tests/grpc.rs` (real gRPC: subscribe, ack, status,
takeover, errors, shutdown, health, version, storage probe) and `tests/binary.rs` (the real
binary: start, signed webhook in, event out over gRPC, `SIGTERM` with an open stream, bad
configs refused).

### Known limits

- Single replica per data directory: the queue is local to one process. Several replicas need
  a shared queue (the PostgreSQL option in the design); not built.
- The de-duplication set is lost on restart.
- Only the body read has a timeout on the webhook port; slow request headers are left to the
  ingress in front of it.
- No replay-after-outage policy yet (see Open questions).

## Adapter

`java-adapters/jr-events-adapter` (package `io.github.jenkinsrust.events`, JCasC
`unclassified: jrEvents:`) is the subscriber of the gRPC API. It is **off by default**: while off
it makes no gRPC call, starts no thread and installs no servlet filter, so webhooks reach the SCM
plugin endpoints exactly as in stock Jenkins. Shared code (channel, TLS, health and version
probe, rollback rule, monitor base) comes from `jr-common-adapter`.

### Stages

| Stage (`mode`) | jr-events `mode` | What the adapter does |
|---|---|---|
| `OBSERVE` (default) | `observe` | Subscribes and acknowledges each `observe_only` event after comparing it with the deliveries the stock endpoints received. Never forwards, never triggers a build. Events not marked `observe_only` are **held**: not acknowledged, so they stay queued in jr-events |
| `DELIVER` | `deliver` | Re-posts each event that is not `observe_only` to the endpoint configured for its provider and acknowledges it after a 2xx answer. `observe_only` events are still only compared |

There is no stage 2: a forwarded webhook either reaches the plugin endpoint or it does not, and the
endpoint's answer is the verification. Automatic rollback drops `DELIVER` to `OBSERVE`; nothing
is lost, because events meant for delivery are then held in jr-events until an administrator
resets the rollback in the **jr-events migration health** monitor.

Besides forward results, the §10.3 service triggers drop `DELIVER` to `OBSERVE` the same way: a
service error rate above 1 % over 5 minutes (every `Ack`, `GetStatus` and ended `Subscribe` stream
counts, and every 30 s health probe, so jr-events being down for 5 minutes is enough), a p99 of
`Ack` and `GetStatus` above 2 × the latency budget over 15 minutes, and a version mismatch. The
settings (`errorRateThresholdPercent`, `errorRateWindowMinutes`, `latencyBudgetMillis`,
`latencyBudgetMultiplier`, `latencyWindowMinutes`, `minCallsForServiceRates`) and their defaults
are in [§10.3 as built](../10-migration-plan.md#automatic-rollback-triggers). A rollback does not re-route webhooks: it only changes what the adapter does
with the events queued in jr-events.

### Forwarding (Forward mode)

The adapter posts the original body byte for byte, with the headers jr-events kept (content type,
event type, delivery id, signature), to `<forward base URL><provider path>`. The base URL defaults
to the Jenkins URL; `http://localhost:<port>/` avoids the external route. The plugin checks the
signature itself, so it must hold the same shared secret as jr-events. The adapter adds
`X-Jr-Events-Forwarded: <sequence>/<attempt>` and, for GitLab, `X-Gitlab-Token` from a Jenkins
secret text credential (jr-events never stores the token). Redirects are not followed. This uses
only each plugin's public HTTP endpoint, so it needs no plugin-specific code and no dependency on
the plugins.

| Answer | Counts as | Acknowledged |
|---|---|---|
| 2xx | match | yes |
| 3xx or 4xx | mismatch (default threshold 0 %: rollback at once) | no, the stream is reopened and jr-events sends it again |
| 5xx, timeout or I/O error, after 3 attempts | incomplete (default threshold 5 % after 20 forwards) | no, as above |

Not acknowledging a failed event and reopening the stream keeps queue order: jr-events sends the
unacknowledged events again, oldest first. Delivery is **at least once**: if an Ack is lost, the
endpoint gets the webhook twice (most SCM plugins only schedule indexing or polling, which is
idempotent; this is not verified for every plugin).

**Disable the stock webhooks before `DELIVER`.** If a provider still calls the controller's
endpoint directly, every push is handled twice. The adapter counts direct deliveries to the
configured paths while it forwards and shows them in the monitor.

### Supported providers

Endpoint paths are settings (`githubPath`, `gitlabPath`, `giteaPath`, `bitbucketPath`); a provider
without a path is neither compared nor forwarded (its events are held in `DELIVER`). Only
fixed paths work. The paths below are the ones the plugins document; they are **not verified** in
this repository, because the SCM plugins are not part of the `jenkins/` submodule.

| Provider | Plugin endpoint (unverified) | Notes |
|---|---|---|
| GitHub | `github-webhook/` (GitHub plugin) | Signature `X-Hub-Signature-256` is checked by the plugin with its own secret |
| GitLab | `gitlab-webhook/post` (GitLab Branch Source) | Set `gitlabTokenCredentialsId`. Per-job endpoints of the GitLab plugin (`project/<job>`) can't be used |
| Gitea | `gitea-webhook/post` (Gitea plugin) | |
| Bitbucket | `bitbucket-scmsource-hook/notify` (Bitbucket Branch Source) | |

### Observation

`StockWebhookFilter` is registered through core's public `hudson.util.PluginServletFilter`
(`addFilter`, `removeFilter`, `hasFilter`, checked in `jenkins/core`) only while the adapter is
active. For POST requests to a configured path it reads the delivery id header (the same headers
as in [Providers and signatures](#providers-and-signatures)); it never reads the body and always
passes the request on. `ObservationLedger` pairs stock deliveries with `observe_only` events by
provider and delivery id within 5 minutes. A pair is a match; an entry left alone is a
discrepancy, which in `OBSERVE` counts for the mismatch threshold and shows the monitor (there is
no lower stage to roll back to). Webhooks without a delivery id are only counted.

### Why not Native mode

Firing `jenkins.scm.api.SCMHeadEvent` / `SCMSourceEvent` would skip re-parsing, but these classes
are in the `scm-api` plugin, not core (no `SCMEvent` in `jenkins/core`), and each SCM plugin
builds its own event subclasses with plugin-specific semantics. Matching them exactly is
per-plugin work that this design defers until a benchmark shows the need; that the event classes
are a stable public API is **not verified** here.

### Threads, deadlines and bounds

- One daemon thread holds the `Subscribe` stream. The stream has no deadline; it is cancelled on
  a settings change, a rollback, shutdown, or when `GetStatus` reports no subscriber although the
  stream looks open (connection lost without notice). Reconnects back off from 1 s to 60 s.
- `Ack` and `GetStatus` (polled every 30 s for the status page) carry the configured deadline.
  Each forward has its own timeout (`forwardTimeoutSeconds`, default 30 s).
- No Jenkins lock is held during network I/O. gRPC flow control keeps at most one event buffered
  beyond the one being handled, and jr-events sends at most `maxInFlight` (default 64)
  unacknowledged events. The comparison and held-event tables keep at most 10,000 entries each.
- jr-events allows **one subscriber**: connect one controller per jr-events queue, or the two take
  the stream from each other.

### Adapter tests

`EventsAdapterTest` (JenkinsRule, in-process fake `EventService`, a test webhook endpoint on the
Jenkins under test): off by default, observe comparisons, held events, byte-exact ordered
forwarding, rejection and rollback, service error-rate rollback, retries and redelivery, GitLab token, missing paths, double
delivery warning, reconnect after stream end, outage and lost connection, disabling.
`ObservationLedgerTest` (pairing, expiry, bounds), `ConfigurationAsCodeTest` (import, export,
stable XML names).

## Compatibility

- Existing webhook URLs keep working. Admins point SCM webhooks at `jr-events` (or route the
  paths there in the ingress) when they want to.
- Events are never dropped silently. Rejected and coalesced events are counted in metrics and
  visible in a small status page.

## Failure behaviour

- Controller down or slow: events wait in the durable queue and are delivered in order per repository.
- `jr-events` down: SCM providers retry by themselves. Admins can point webhooks back at the controller.

## Open questions

- Coalescing window default (for example 2–5 s): measure the effect on branch indexing time.
- Should replay after an outage trigger a full re-index instead of replaying every event?
