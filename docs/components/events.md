# `jr-events`: webhook gateway

Status: **Service implemented** (Rust crate `crates/jr-events`, gRPC API `jr.events.v1`);
**Java adapter implemented** (`java-adapters/jr-events-adapter`, Observe, Deliver and Native
stages). **Native mode** is built as an extension point: the adapter fires the SCM events that
installed factories build, but ships no factory for any SCM plugin ([Native mode](#native-mode)) ·
Phase 1 · Order 4

This is the design. To install, configure, run and troubleshoot it, see the [operator guide](../user-guide/events.md).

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

The Rust service (`crates/jr-events`) implements steps 1–6 of the design. The service is the
same for both integration modes: it queues the original webhook and the normalised fields, and the
adapter decides per event whether to forward it or deliver it natively. The Java adapter is
described in [Adapter](#adapter). Run it with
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
| Not a webhook the adapter forwarded (`X-Jr-Events-Forwarded`): a forwarding loop | 421 |
| Kept headers at most 16 KiB (`MAX_KEPT_HEADER_BYTES`) | 431 |
| Free intake slot (`max_concurrent_webhooks`) | 503 + `Retry-After` |
| Body within `max_payload_bytes` (25 MiB) and `webhook_read_timeout_secs` | 413 / 408 |
| Event type header present | 400 |
| Signature matches (checked before the body is parsed) | 401 |
| Per-repository rate limit (off by default) | 429 + `Retry-After` |
| Stored durably (queue limits, storage) | 503 + `Retry-After` |
| Accepted: **202**; repeated delivery id: **200**, not stored again | |

Signature checks and JSON parsing run on `spawn_blocking`. Every outcome is counted in
`jr_events_webhooks_total{provider,outcome}`, so no webhook is dropped silently.

Connections to the webhook port are bounded before any request is read: at most
`max_webhook_connections` (1,024) are open, and further ones wait in the listen backlog; a
connection can be read from for `webhook_connection_timeout_secs` (60 s) after it was accepted,
so its request's headers and body must arrive within that time. A webhook whose sender hangs up
while it is being stored is still stored completely (the write runs on its own task).

### Normalisation

Used for coalescing, rate limits and the status page, and sent with each event: Forward mode
re-posts the original payload, Native mode builds the Jenkins event from these fields. A payload
that cannot be read is still queued, without these fields, and never coalesced.

| Provider | Push event | Repository | Ref, head |
|---|---|---|---|
| GitHub, Gitea | `push` | `repository.full_name` | `ref`, `after` |
| GitLab | `Push Hook` | `project.path_with_namespace` | `ref`, `after` |
| Bitbucket Data Center | `repo:refs_changed` with exactly one change | `repository.project.key/slug` | `changes[0].ref.id`, `changes[0].toHash` |
| Bitbucket Cloud | `repo:push` | `repository.full_name` | not read |

**Ref change** (`ref_change`): for GitHub, Gitea and GitLab pushes an all-zero `before` is a
created ref, an all-zero `after` a deleted one, two commits an update. For Bitbucket Data Center
`changes[0].type` `ADD`, `UPDATE` or `DELETE` decides, with a commit on the side that must exist.
Anything else (and every non-push event) is `REF_CHANGE_UNSPECIFIED`. Only updates are coalesced.

**Repository URLs** (`repository_urls`, at most 8, no repeats, in this order):

| Provider | Web page | HTTPS clone | SSH clone |
|---|---|---|---|
| GitHub, Gitea | `repository.html_url` | `repository.clone_url` | `repository.ssh_url` |
| GitLab | `project.web_url` | `project.git_http_url` | `project.git_ssh_url` |
| Bitbucket | `repository.links.html.href` | every `href` in `repository.links.self`, then in `repository.links.clone` (any scheme, in payload order) | |

These field names come from each provider's public payload documentation, like the table above;
they are **not yet checked against recorded deliveries**. Both fields are read for every event
type, at intake: events queued by an older jr-events carry neither, and a factory sees
`UNKNOWN` and no URLs for them.

### Durable queue

- One versioned protobuf record per event (`StoredEvent { format_version = 1, event }`, pinned
  by a snapshot test) under `events/q/<20-digit sequence>` in a `jr_storage::BlobStore` (local
  disk in the binary). An in-memory index (no payloads) is rebuilt from storage on start.
- **Write first, then index:** the webhook is answered 202 only after its record is stored.
- **Order:** delivery in sequence order; it stops at an event whose record is still being
  written, so a slow write is never overtaken.
- **At least once:** events stay until acknowledged. Unacknowledged events are sent again when
  the subscriber changes or the service restarts (`delivery_attempt` counts redeliveries).
- **Bounded:** `max_queued_events` (100,000) and `max_queued_bytes` (4 GiB of payload and kept
  header bytes). A full queue answers 503 and stores nothing.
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
| `Ack(sequences)` | Removes handled events; unknown sequences are ignored, so it is safe to retry. At most 10,000 per call. The adapter acknowledges in batches |
| `GetStatus` | Queue depth, in-flight count, bytes, mode, subscriber, oldest event time |

Each `Event` carries the original payload byte for byte, the headers the plugin needs (content
type, event type, delivery id, signature; **never** `X-Gitlab-Token`), the normalised fields
(`repository`, `git_ref`, `head`, `ref_change`, `repository_urls`), `coalesced`,
`delivery_attempt` and `observe_only`. `ref_change` and `repository_urls` (fields 14 and 15) were
added for Native mode; the stored record keeps format 1, because protobuf readers skip fields they
do not know, so an older jr-events still reads records written by a newer one.

Errors: `QueueFull` → `RESOURCE_EXHAUSTED`, storage timeout → `DEADLINE_EXCEEDED`, storage
error → `UNAVAILABLE`, corrupt record → `DATA_LOSS`.

### Modes

| `mode` | Use | Events |
|---|---|---|
| `observe` (default) | Migration stage 1: webhook traffic is mirrored to `jr-events` and still reaches the controller directly | `observe_only = true`: the adapter compares them with what the plugin endpoint produced and **never forwards** them (no double-triggered builds) |
| `deliver` | Webhooks reach the controller only through `jr-events` | The adapter forwards them, or delivers them natively in its `NATIVE` stage |

The flag is stored with each event at intake, so switching modes never delivers events that
were accepted while observing.

### Metrics

`jr_events_webhooks_total`, `jr_events_webhook_duration_seconds`, `jr_events_queue_events`,
`jr_events_queue_bytes`, `jr_events_delivered_total`, `jr_events_acked_total`,
`jr_events_corrupt_records_total`, and the usual `jr_events_rpc_*` counters and histogram.
No repository names, delivery ids or secrets in labels.

### Tests

Unit tests (signatures, normalisation including ref change and repository URLs, rate limiter,
record format pin and the Native fields keeping format 1, error mapping, config defaults) and
integration tests: `tests/queue.rs` (order, in-flight limit, redelivery,
takeover, de-duplication, coalescing, limits, restart recovery, corrupt records, storage
failures and timeouts, shutdown), `tests/webhook.rs` (real HTTP: every status code above,
byte-exact payloads, token never stored, connection limits, a sender hanging up mid-write, and
`events_native_push_fields_reach_the_subscriber` for
the `events-native-push` golden case), `tests/grpc.rs` (real gRPC: subscribe, ack, status,
takeover, errors, shutdown, health, version, storage probe) and `tests/binary.rs` (the real
binary: start, signed webhook in, event out over gRPC, `SIGTERM` with an open stream, bad
configs refused).

### Known limits

- Single replica per data directory: the queue is local to one process. Several replicas need
  a shared queue (the PostgreSQL option in the design); not built.
- The de-duplication set is lost on restart.
- The connection limits of the webhook port are per process, not per sender: one sender can
  still take every connection slot for `webhook_connection_timeout_secs` at a time. Limits per
  source address belong in the ingress in front of it.
- No replay-after-outage policy yet (see Open questions).

## Adapter

`java-adapters/jr-events-adapter` (package `io.github.jenkinsrust.events`, JCasC
`unclassified: jrEvents:`) is the subscriber of the gRPC API. It is **off by default**: while off
it makes no gRPC call, starts no thread and installs no servlet filter, so webhooks reach the SCM
plugin endpoints exactly as in stock Jenkins. Shared code (channel, TLS, health and version
probe, rollback rule, monitor base) comes from `jr-common-adapter`.

Health right after Jenkins starts: the subscriber thread probes on its own before it opens the
stream, and no webhook decision reads the health (the stock webhook filter follows the mode), so
the adapter had no startup gap. The shared startup probe
([jr-logd](logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback)) still probes it,
and the status poller starts a probe instead of reporting `not polled: UNKNOWN` for up to 30 s.

### Stages

| Stage (`mode`) | jr-events `mode` | What the adapter does |
|---|---|---|
| `OBSERVE` (default) | `observe` | Subscribes and acknowledges each `observe_only` event after comparing it with the deliveries the stock endpoints received. Never forwards, never triggers a build. Events not marked `observe_only` are **held**: not acknowledged, so they stay queued in jr-events |
| `DELIVER` | `deliver` | Re-posts each event that is not `observe_only` to the endpoint configured for its provider and acknowledges it after a 2xx answer. `observe_only` events are still only compared |
| `NATIVE` | `deliver` | Offers each event that is not `observe_only` to the installed native event factories first; fires the event one of them builds and acknowledges the webhook. Events no factory takes are forwarded as in `DELIVER` ([Native mode](#native-mode)) |

There is no stage 2: a forwarded webhook either reaches the plugin endpoint or it does not, and the
endpoint's answer is the verification. Automatic rollback drops one stage: `NATIVE` to `DELIVER`
(every event is then forwarded), `DELIVER` to `OBSERVE`. Nothing is lost: events not yet
acknowledged stay in jr-events and are sent again, and in `OBSERVE` events meant for delivery are
held there until an administrator resets the rollback in the **jr-events migration health**
monitor. `NATIVE` is off unless an administrator selects it; the default stage stays `OBSERVE`.

Besides forward and native results, the §10.3 service triggers drop one stage the same way: a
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

Not acknowledging a failed event and reopening the stream keeps the order of each repository:
the later events of the failed event's repository were never started, and jr-events sends the
unacknowledged events again, oldest first. Delivery is **at least once**: if an Ack is lost, the
endpoint gets the webhook twice (most SCM plugins only schedule indexing or polling, which is
idempotent; this is not verified for every plugin).

A forward must reach the plugin, not jr-events. If the forward base URL (or the Jenkins URL, its
default) leads back to jr-events, for example through an ingress that routes the plugin's path
there, jr-events refuses the forward with 421 (forwarding loop). That counts as a mismatch, so
the adapter rolls back one stage at once. Without that check jr-events would answer 200
"duplicate" and the adapter would acknowledge a webhook no plugin received.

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
as in [Providers and signatures](#providers-and-signatures)) and, after the endpoint answered, its
status; it never reads the body and always passes the request on. A request the endpoint refused
(status 400 or more, for example a forged one without a valid signature: the stock endpoints are
public) can still pair with an event, but alone it is no discrepancy and no double delivery; it
is only counted, and has its own bound so it cannot push out real entries. `ObservationLedger` pairs stock deliveries with `observe_only` events by
provider and delivery id within 5 minutes. A pair is a match; an entry left alone is a
discrepancy, which in `OBSERVE` counts for the mismatch threshold and shows the monitor (there is
no lower stage to roll back to). Webhooks without a delivery id are only counted.

### Native mode

In the `NATIVE` stage the adapter skips the HTTP request, and the SCM plugin's signature check and
payload parsing, for each event an installed **native event factory** takes. Everything else is
forwarded exactly as in `DELIVER`, so `NATIVE` with no factory installed behaves like `DELIVER`.

**What is built.**

| Part | Where | What it does |
|---|---|---|
| Normalised fields | jr-events, `ref_change` and `repository_urls` on `Event` | What a factory needs to build a push event without parsing the payload ([Normalisation](#normalisation)) |
| `NativeEventFactory` | Adapter, public `hudson.ExtensionPoint` | `create(NativeWebhook)` returns an `SCMHeadEvent`, `SCMSourceEvent` or `SCMNavigatorEvent`, or null to have the webhook forwarded. Factories are asked in extension order; the first event wins |
| `NativeWebhook` | Adapter, public | Read-only view of one event: provider, event type, delivery id, repository, ref, head, ref change, repository URLs, received time, headers, a copy of the payload. It hides the relocated protocol classes. `NativeWebhook.ORIGIN` (`jr-events`) is the origin to give events |
| Dispatch | Adapter (`NativeDelivery`, `NativeDispatcher`) | Fires the event with scm-api's `SCMHeadEvent.fireNow`, `SCMSourceEvent.fireNow` or `SCMNavigatorEvent.fireNow`, then acknowledges the webhook |

**What is not built: factories for the SCM plugins.** The adapter ships none, because an event
must match the one the SCM plugin's own endpoint fires, and that cannot be done from scm-api alone:

- `SCMHead.equals` compares classes (`getClass()`, checked in scm-api 732.v830c71a_cfed3), so
  `heads(SCMSource)` must return the plugin's own head classes (for example a GitHub branch
  head), which live in that plugin.
- `SCMHeadEvent.isMatch(SCMSource)` must recognise the plugin's own source; `SCMSource` has no
  public, plugin-neutral accessor for the repository it reads (checked: its public methods are
  id, owner, traits, fetch, build and probe).
- No SCM provider plugin (GitHub Branch Source, GitLab Branch Source, Gitea, Bitbucket Branch
  Source) is in the local Maven cache, so none of their event classes could be checked here.

A factory therefore belongs next to the plugin it imitates: in that plugin, or in a small bridge
plugin that depends on it and on this adapter. Writing one per provider, and proving it equal to
the plugin's endpoint (the `events-native-push` golden case), is the open work.

**Facts checked** (scm-api 732.v830c71a_cfed3, the version the Jenkins 2.580.x BOM resolves; its
sources and tests jars): `SCMHeadEvent`, `SCMSourceEvent` and `SCMNavigatorEvent` are public
abstract classes with public static `fireNow` methods, none deprecated or `@Restricted`; the
constructor `(Type, long timestamp, P payload, String origin)` is public and not deprecated (the
ones without an origin are); `SCMEventListener` is a public `ExtensionPoint`; `fireNow` only
queues the event on scm-api's own `ScheduledThreadPoolExecutor`, wrapped to run as `ACL.SYSTEM2`;
`SCMEvent.Type` is `CREATED`, `UPDATED`, `REMOVED`.

**Dependency.** scm-api is an **optional** dependency of the adapter: without it the adapter
installs and runs as before, and `NATIVE` forwards every event (the status page counts them).
Only `NativeDispatcher` and `NativeEventFactory` name scm-api classes, and the adapter loads them
only after checking that the plugin is active.

**Outcomes.**

| Outcome | Counts as | Acknowledged |
|---|---|---|
| A factory built an event and it was fired | match | yes |
| No factory took it, or scm-api is not active | not counted; forwarded, and the forward counts as in `DELIVER` | as the forward |
| A factory threw, built an unsupported event class, or firing failed | incomplete (default threshold 5 % after 20 events) | no, the stream is reopened and jr-events sends it again |

Firing is fire-and-forget: scm-api's listeners run later on its own threads, so the adapter cannot
see whether the event matched any job. That is the factory's correctness, checked by the golden
case, not by the adapter at run time. Delivery stays **at least once**: if an Ack is lost the event
is fired twice.

**Security.** In `NATIVE` the SCM plugin never sees the webhook's signature: jr-events checked it
at intake, and is the only check ([security](../08-security.md#82-threat-model-summary)). The
adapter trusts events because they arrive over its gRPC channel. Use mutual TLS to jr-events (the
form check for `NATIVE` says so). Events are dispatched as `SYSTEM` by
scm-api, as webhook endpoints usually are; that SCM plugins' endpoints run as `SYSTEM` is **not
verified** here. Permissions are still decided by Jenkins: the listeners and the jobs they
schedule are Jenkins code.

**Settings.** Only `mode: NATIVE`; there is no per-provider switch. Which providers are delivered
natively is decided by which factories are installed. The endpoint paths still matter: they are
the fallback for events no factory takes.

**Rollback.** Automatic: any incomplete-rate, error-rate, latency or version trigger drops
`NATIVE` to `DELIVER` through the shared `RollbackGuard`; reset in the monitor. By hand: set `mode`
to `DELIVER` (or uninstall the factory plugin); no event is lost either way, because events are
acknowledged only after they were fired or forwarded.

### Threads, deadlines and bounds

- One daemon thread holds the `Subscribe` stream and hands each event to a pool of
  `forwardConcurrency` forwarder threads (default 8, at most 64), started with the stream and
  stopped with it ([Forwarding throughput](#forwarding-throughput)). The stream has no deadline;
  it is cancelled on a settings change, a rollback, shutdown, a failed forward or `Ack`, or when
  `GetStatus` reports no subscriber although the stream looks open (connection lost without
  notice). Reconnects back off from 1 s to 60 s. A new stream is opened only after the forwarders
  finished the events of the old one, so two streams never overlap.
- `Ack` and `GetStatus` (polled every 30 s for the status page) carry the configured deadline.
  Each forward has its own timeout (`forwardTimeoutSeconds`, default 30 s).
- No Jenkins lock is held during network I/O. jr-events sends at most `maxInFlight` (default 64)
  unacknowledged events, which bounds the events the adapter holds; it also stops reading the
  stream while the events it holds carry more than 64 MiB of payload (one event is always
  admitted), and gRPC flow control then keeps the rest in jr-events. The comparison and
  held-event tables keep at most 10,000 entries each.
- jr-events allows **one subscriber**: connect one controller per jr-events queue, or the two take
  the stream from each other.

### Forwarding throughput

**Problem.** In the [2026-12-20 comparison](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/2026-12-20-stock-vs-migrated-s.md#b6-webhook-storm)
(B6), jr-events took 24,000 webhooks at 200/s, but the adapter forwarded them at only
27–32 events/s, so the controller needed 629–761 s after the storm to see them all. The adapter
then handled one event at a time: forward, wait for the answer, `Ack`, wait for the answer, next.

**Where the time went.** Measured locally with the real jr-events binary on loopback, the
adapter in a JenkinsRule controller and a test endpoint (3,000 signed webhooks, 100
repositories): **`Ack` took 23.7 ms on average, the forward 2.5 ms, waiting for the next event
on the stream almost nothing** (0.2 s in total). The `Ack` time was not jr-events' work. Its gRPC
port is served through `serve_with_incoming_shutdown`, for which tonic ignores its `tcp_nodelay`
option, so the accepted connections kept Nagle's algorithm on. A unary answer is written as
several small TCP writes (headers, data, trailers), and Nagle held the last one back until the
client acknowledged the previous segment, which Linux delays by up to 40 ms. The same serial
adapter against a grpc-java test server on loopback TCP (which sets `TCP_NODELAY`) took 0.4 ms per
forward and 0.2 ms per `Ack`, about 1,500 events/s one at a time. jr-logd had the same cause behind its p99 step; the shared fix is
`jr_common::grpc_incoming`.

**What changed.**

| Change | Effect |
|---|---|
| jr-events serves gRPC through `jr_common::grpc_incoming`, which sets `TCP_NODELAY` on every accepted connection | `Ack` (and every other unary call) answers in about 1 ms instead of ~24 ms (numbers below). Pinned by `accepted_connections_have_nodelay` (`jr-common`); `ack_round_trip_stays_small` (`tests/grpc.rs`) guards the round trip |
| A pool of `forwardConcurrency` forwarder threads (`ForwardingDispatcher`) | Events of different repositories are forwarded in parallel, so a slow endpoint no longer sets the pace for every repository |
| Batched acknowledgements | The forwarder that finds no `Ack` running sends every sequence waiting at that moment in one call; at most one `Ack` runs at a time. Under load one call covers many events. No proto change: `Ack` always took a list |
| Forward HTTP client | Unchanged: one shared JDK `HttpClient` (HTTP/1.1, keep-alive), which keeps a connection per concurrent forward |

The loopback HTTP forward stays. Calling a plugin endpoint in-process would need either the
plugin's own classes (plugin-specific code, which this adapter avoids) or Jenkins internals to
dispatch a request without a socket (not allowed, AGENTS rule 2). Native mode is the public
in-process path, for SCM plugins that have a factory.

**Order: per repository.** Stock Jenkins gives webhooks no order at all: each one is its own HTTP
request, and the controller's web server handles concurrent requests on separate threads (B6
sent 256 at once to the stock endpoint). This design promised more, "delivered in order per
repository" ([Failure behaviour](#failure-behaviour)), and the adapter keeps that promise:

- Each event belongs to a lane named by its provider and `repository`. A lane runs one event at
  a time, in queue order. Events without a repository share one lane per provider.
- The next event of a lane starts only after the earlier one was **acknowledged**, not only
  forwarded. Otherwise a lost `Ack` would make jr-events send the earlier event again after the
  later one had reached the plugin.
- Order between repositories is not kept, as in stock. A push followed by a branch deletion in
  one repository still arrives in that order, which matters to SCM plugins that act on the event
  type (created, updated, removed) rather than only scheduling a scan (not verified for every
  plugin).

**Failure.** A rejected or failed forward, a native failure, or a failed `Ack` stops the pool:
events not started are dropped, unacknowledged; forwards already running finish, and those
accepted are acknowledged; then the stream is reopened and jr-events sends the rest again in
queue order. The later events of the failed event's repository never start before it, so the
order of each repository survives a failure. Forward and native outcomes count for the rollback
rule against the stage that handled them: when several fail together, the first drops one stage
and the others no longer count, so the adapter drops one stage, not two (test
`rejectionsInFlightTogetherRollBackOneStage`).

**Numbers (local, not a benchmark report).** A laptop (Apple silicon, Docker Desktop), the
adapter in a JenkinsRule controller in a Linux container with a test endpoint (no GitHub plugin),
the real jr-events binary, and 3,000 signed 6 KiB pushes over 100 repositories, sent by 32
threads as fast as jr-events takes them (about 0.5 s). "Time to forward" counts from the first
webhook sent until jr-events reports an empty queue.

| Build | jr-events | Forwarded per second | `Ack` average | Time to forward all 3,000 |
|---|---|---|---|---|
| Before: serial forwarder | release image, same container (loopback), Nagle on | 38 | 23.7 ms per event | 79 s |
| `TCP_NODELAY` only (`forwardConcurrency` 1) | debug build on the host, through Docker Desktop's network | 518 | 0.89 ms per event | 5.8 s |
| After: 8 forwarders, batched `Ack`, `TCP_NODELAY` | as above | 1,397 | 2.56 ms per call, about 9 events per call | 2.2 s |

The after rows cross Docker Desktop's network to the host, which only adds time, and use an
unoptimised jr-events. At the B6 rate (200/s) the adapter now keeps up with intake on this
laptop with room to spare; the endpoint (the GitHub plugin and the controller's own work) is then
the limit, as on stock.

The B6 comparison has to be run again on the benchmark machine to give the controller-side
numbers (drain time, CPU per event) for the report.

### Adapter tests

`EventsAdapterTest` (JenkinsRule, in-process fake `EventService`, a test webhook endpoint on the
Jenkins under test): off by default, observe comparisons, held events, byte-exact ordered
forwarding, rejection and rollback, service error-rate rollback, retries and redelivery, GitLab token, missing paths, double
delivery warning, stock requests the endpoint refused (no discrepancy, no double delivery), reconnect after stream end, outage and lost connection, disabling. Native mode,
with a test factory and a test `SCMEventListener`: events fired through scm-api with the
normalised fields and acknowledged without a forward, events no factory takes forwarded byte for
byte (golden case `events-native-push`), a failing factory rolls `NATIVE` back to `DELIVER` and the
event is redelivered and forwarded, and the form check names the installed factories.
`EventsForwardingThroughputTest` (same harness, an endpoint that can be slow, fail or reject):
parallel forwarding within a time bound one-at-a-time forwarding cannot meet, one forwarder with
`forwardConcurrency` 1, queue order per repository, a failed event redelivered while its
repository keeps its order and nothing is acknowledged without a 2xx, and rejections in flight
together dropping one stage. `ForwardingDispatcherTest` (the pool without Jenkins): parallelism,
order and no overlap within a repository, the next event waiting for the earlier `Ack`, batching,
failure and failed `Ack` leaving later events unacknowledged, held events, the payload budget,
and finishing or interrupting running forwards.
`ObservationLedgerTest` (pairing, expiry, bounds), `ConfigurationAsCodeTest` (import, export,
stable XML names).

## Security review

Date: 2026-12-20. Scope: the service (`crates/jr-events`) and the adapter
(`java-adapters/jr-events-adapter`, with the parts of `jr-common-adapter` it uses), Native mode
included, against the [security checklist](../08-security.md#85-security-review-checklist-per-component),
following the [jr-artifacts review](artifacts.md#security-review). The webhook port is the one
port of this project that faces the internet.

| Item | Status | Notes |
|---|---|---|
| Every read path checks Jenkins permissions in the adapter | Pass (adapter); **Gap (deployment)** (service) | The adapter's only Stapler methods are the configuration's `doCheck*` and `doFillGitlabTokenCredentialsIdItems` (`@POST` with `Jenkins.ADMINISTER`; the fill method shows only the current value to others), `doFillModeItems` (a constant list) and the monitor's reset (`@RequirePOST` with `ADMINISTER`, in `jr-common-adapter`). Views escape by default. The service makes no access decisions: `Subscribe`, `Ack` and `GetStatus` are protected only by mutual TLS. Whoever reaches the gRPC port without it can take over the stream (one subscriber) and acknowledge, that is delete, queued webhooks |
| Every write path uses a scoped, expiring token | Not applicable | The only write path is a webhook, checked by its provider's signature or token. There is no publish RPC: nothing enters the queue except through the webhook port |
| No secret or credential in service logs or metrics labels | Pass | Secrets print `<redacted>`; signatures, bodies and tokens are never logged; `X-Gitlab-Token` is never stored, and the adapter adds it from a credential and never logs it. Metric labels are provider, outcome, method and code. Logs and the status page show event type and delivery id, which the provider does not sign; header values are visible ASCII only, so they cannot break a log line |
| Input size limits on every endpoint | Pass, one open item | Connections (1,024) and the time a connection can be read from (60 s); body 25 MiB with a read timeout; kept headers 16 KiB; concurrent intake 256; JSON read only after the signature check, with serde_json's nesting limit (128); normalised strings 1,024 bytes, at most 8 URLs; queue events and bytes (headers now included); rate-limit and de-duplication tables; `Ack` 10,000 sequences; gRPC message limits. Open: memory for bodies being read before their signature is checked (below) |
| A caller is authenticated before it holds a bounded resource | **Partly** | An HMAC covers the body, so a body must be read before it can be checked: an unauthenticated sender holds an intake slot and up to 25 MiB of memory for up to the read timeout. GitLab's token is a header and could be checked first. See finding 6 |
| Data stored under a name that can change | Not applicable | Events are keyed by sequence number only |
| Path and key validation for storage keys | Pass | Keys are `events/q/<20-digit sequence>`; nothing from a request reaches a key |
| TLS reviewed; insecure modes need an explicit flag | Pass, one open item | gRPC: plaintext only on loopback or with `allow_plaintext = true` and a warning; TLS without `client_ca_file` warns. The webhook port is plain HTTP by design: TLS ends at the ingress. Open: `NATIVE` over a plaintext adapter connection (finding 5) |
| `cargo deny` and `cargo audit` clean; Maven check clean | Pass (CI) | No new dependencies. Both run in CI; SpotBugs runs on the adapter |
| Fuzz target for every parser | Pass | New `webhook_verify` target (signature check and payload normalisation) in the nightly matrix. The config file is not fuzzed: only the operator writes it |

Findings:

| # | Severity | Finding | Status |
|---|---|---|---|
| 1 | High | **A sender that hung up during the queue write stopped all delivery.** Hyper drops the request when its connection closes, and with it the write of the reserved queue slot, which then stayed "writing" for ever: delivery stops at an event that is still being written, so every later webhook waited until a restart. GitHub gives up after 10 s; `storage_timeout` is 30 s, so a slow disk was enough, and a replayed delivery could aim for it | **Fixed:** the write and its bookkeeping run on their own task. Tests `a_push_cancelled_mid_write_never_blocks_the_queue`, `a_sender_that_hangs_up_mid_write_never_blocks_delivery` |
| 2 | Medium | **No header timeout and no connection limit on the webhook port.** `axum::serve` sets neither, so a sender that opens connections and never completes a request keeps them, and their file descriptors, for ever. Enough of them make `accept`, storage writes and the gRPC port fail | **Fixed:** `WebhookListener` caps open connections (`max_webhook_connections`, 1,024) and how long a connection can be read from (`webhook_connection_timeout_secs`, 60 s). Tests `a_connection_that_never_finishes_its_request_is_closed`, `connections_beyond_the_limit_wait_for_a_free_one`. Per-address limits stay with the ingress |
| 3 | Medium | **A forward that came back to jr-events was lost silently.** The Compatibility section suggests routing the plugin's paths to jr-events in the ingress; the forward base URL defaults to the Jenkins URL, so the adapter's forward went to jr-events again, was answered 200 "duplicate", and was acknowledged although no plugin received it | **Fixed:** jr-events refuses requests that carry `X-Jr-Events-Forwarded` with 421; the adapter counts that as a mismatch and rolls back. Test `a_forwarded_webhook_coming_back_is_refused_as_a_loop` |
| 4 | Low | **Kept headers were unbounded and not counted against `max_queued_bytes`.** Headers are not signed: a replayed delivery could carry up to hyper's limit (about 400 KiB) of kept headers. With a large payload the record exceeded the gRPC message limit (payload limit + 256 KiB), so `Subscribe` failed on it each time and delivery stopped there (found by reading, not reproduced); and the disk could grow past the byte limit | **Fixed:** kept headers at most 16 KiB (431), counted in `max_queued_bytes`. Tests `oversized_kept_headers_are_refused`, `kept_headers_count_against_the_byte_limit` |
| 5 | Medium (`NATIVE` only) | **`NATIVE` over a plaintext channel trusts unsigned data.** With `allowPlaintext` to a non-loopback address, whoever can change traffic on that path can inject events, and in `NATIVE` they are fired as `SYSTEM` with no signature check anywhere. In `DELIVER` the plugin's own check would reject them | **Open:** refuse `NATIVE` (fall back to `DELIVER`) unless the channel uses TLS or a loopback address; an owner decision. The form check warns today |
| 6 | Medium | **Memory for unauthenticated bodies.** 256 intake slots × 25 MiB means up to 6.4 GiB of bodies read before any signature is checked; a sender with enough bandwidth can push a small host out of memory | **Open:** a byte budget for bodies in flight, smaller defaults, or a GitLab token check before the body; the defaults are an owner decision |
| 7 | Low | **Replay.** De-duplication is by delivery id, which the provider does not sign, and lasts 5 minutes in memory. A captured delivery (repository admins can see recent deliveries at the provider) can be replayed with a new id at any time; in `NATIVE` its event is fired again. The stock endpoints behave the same, and GitHub signs no timestamp | **Open (accepted for stage 1):** no fix exists at this layer for GitHub; record it for providers that sign a timestamp |
| 8 | Low | **`StockWebhookFilter` counted forged requests.** It recorded every POST to a configured stock path before the plugin checked it, so anyone could post made-up delivery ids: false discrepancies in `OBSERVE`, false double-delivery warnings in `DELIVER`, and a flood (10,000) pushed real entries out of the comparison | **Fixed:** the filter judges after the endpoint answered; refused requests can pair but alone are only counted, with their own bound. Tests `stockRequestsTheEndpointRefusedAreNoDiscrepancy`, `refusedStockRequestsWhileDeliveringAreNoDoubleDelivery`, `refusedStockRequestsPairButAloneAreNoDiscrepancy` |
| 9 | Low | A webhook secret file readable by group or others started quietly; whoever reads it can sign webhooks, which in `NATIVE` nothing checks again | **Fixed:** a startup warning, as in jr-logd and jr-artifacts. Test `shared_secret_files_are_noticed` |
| 10 | Low | Storage errors reach the gRPC caller in the status message (for example a path). Callers are the controller (mutual TLS) | Accepted, as in jr-artifacts |

Checked and not an issue:

- **Signature checks.** GitHub (`X-Hub-Signature-256`), Gitea (`X-Gitea-Signature`) and Bitbucket
  (`X-Hub-Signature`) need `sha256=` where the provider sends it, exactly 32 bytes of hex, and are
  compared with `verify_slice` (constant time); GitHub's published test vector is pinned. The SHA-1
  `X-Hub-Signature` of GitHub is never trusted. GitLab's token is compared in constant time except
  for its length, which reveals only the length of a random token. A provider without a secret is
  404, and an empty secret file refuses to start. Only the first value of a repeated signature
  header is checked; the plugin checks its own copy in Forward mode.
- **Unsigned headers.** The event type and delivery id are headers the providers do not sign. A
  replay can relabel a signed body, but the plugin endpoints dispatch on the same header, so
  Native mode adds nothing here.
- **Native-mode data.** `NativeWebhook` has a package-private constructor and is built only from
  events that arrived on the gRPC stream, are not `observe_only`, and only in `NATIVE`. Its
  fields were checked by jr-events: `ref_change` is an enum; repository, ref, head and each of at
  most 8 repository URLs are at most 1,024 bytes without control characters. URLs are not checked
  for their scheme; factories must only compare them with configured sources, never fetch them.
- **`fireNow` as `SYSTEM`.** scm-api runs the listeners as `ACL.SYSTEM2`. That lets an event make
  any matching multibranch project or organisation folder index, or treat a branch as removed,
  just as the plugin's endpoint can for a signed webhook; it does not let a factory's caller pick
  the job beyond what `isMatch` accepts.
- **Forward mode.** The URL is the configured base and path only; nothing from a webhook reaches
  it, redirects are not followed, and only `http` and `https` are used, so there is no SSRF from
  webhook data. Header names are an allow-list per provider, values are visible ASCII (no CR or
  LF), and hop-by-hop, `Host`, `X-Gitlab-Token` and `X-Jr-Events-Forwarded` from the event are
  dropped. The GitLab token comes only from the configured credential and goes only to the
  configured endpoint; plain HTTP to a non-loopback host gets a form warning.
- **`StockWebhookFilter` never blocks.** It always passes the request on, catches its own errors,
  and does not read the body. A request carrying `X-Jr-Events-Forwarded` is counted as a forward;
  a sender gains nothing by adding it. Path variants (`;` parameters, percent-encoding) are not
  recognised and are simply not counted.
- **`Subscribe` and `Ack`.** One subscriber; a new one takes over and the old stream ends.
  Unknown sequences are ignored, so a stale or forged `Ack` cannot remove an event that is not
  queued. Both rely on mutual TLS for who may call them (table above).
- **Disk.** The queue is bounded by events and bytes; with headers counted and the normalised
  fields bounded, a full queue stays within the byte limit plus under 30 KiB per event.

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
