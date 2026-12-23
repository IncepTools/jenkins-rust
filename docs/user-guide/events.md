# jr-events: operator guide

Status: **Draft** · Observe, Deliver and Native stages built · no native event factories shipped

`jr-events` receives SCM webhooks (GitHub, GitLab, Gitea, Bitbucket), checks their signatures,
stores them in a durable queue and hands them to the controller, in order for each repository. The adapter subscribes
to the queue and, from the `DELIVER` stage on, re-posts each webhook to the SCM plugin's own
endpoint on the controller. Read the [overview](README.md) first: it covers what all four
components share. Design and reasons: [jr-events design](../components/events.md).

## Install

| Part | How |
|---|---|
| Service image | `docker build -f docker/jr-service.Dockerfile --build-arg SERVICE=jr-events -t jr-events:dev .` ([details](README.md#services-container-image)) |
| Service binary | `cargo build --release --locked -p jr-events`, then `jr-events --config <file>` or `JR_EVENTS_CONFIG=<file>` |
| Ports | HTTP 7440 (`/healthz`, `/readyz`, `/metrics`, `/status`), gRPC 7441 (`jr.events.v1.EventService`), webhooks 7442 (`POST /webhook/<provider>`) |
| Plugins | `jr-common-adapter.hpi` and `jr-events-adapter.hpi`; requires `credentials` and `plain-credentials`; `scm-api` is optional (Native stage) |

**Network.** Only the webhook port must be reachable by the SCM providers. It is plain HTTP: put a
TLS proxy or ingress in front of it. Keep the HTTP port (`/status`, `/metrics`) and the gRPC port
internal.

**One subscriber, one replica.** The queue lives in one process's data directory, and `jr-events`
accepts one subscriber at a time. Run one `jr-events` per controller; two controllers on one
queue take the stream from each other.

## Configure the service

Start from [`config/jr-events.example.toml`](https://github.com/IncepTools/jenkins-rust/blob/main/config/jr-events.example.toml),
which lists every key with its default. Besides the [keys every service has](README.md#service-configuration-file):

| Key | Default | Meaning |
|---|---|---|
| `webhook_listen` | `127.0.0.1:7442` | Webhook intake: `POST /webhook/<provider>` |
| `mode` | `"observe"` | `"observe"`: events are stored as `observe_only` and the adapter never forwards them. `"deliver"`: webhooks reach Jenkins only through `jr-events`. Stored with each event at intake |
| `max_payload_bytes` | 26214400 (25 MiB) | Largest webhook body |
| `webhook_read_timeout_secs` | 30 | Time to receive a webhook body |
| `max_concurrent_webhooks` | 256 | Webhooks processed at once; more get 503 |
| `max_webhook_connections` | 1024 | Connections open at once; more wait in the listen backlog |
| `webhook_connection_timeout_secs` | 60 | A connection's request must arrive within this |
| `max_queued_events` | 100000 | Queue limit; a full queue answers 503 with `Retry-After` |
| `max_queued_bytes` | 4294967296 (4 GiB) | Queue limit in payload and kept header bytes |
| `dedupe_window_secs` | 300 | A repeated delivery id within this window is answered 200 and not stored (0 = off) |
| `max_dedupe_entries` | 100000 | Delivery ids remembered (memory only) |
| `coalesce_window_secs` | 0 (off) | Merge pushes to the same repository and ref within this window. Drops the intermediate payloads, so it is opt-in |
| `rate_limit_per_repo_per_minute` | 0 (off) | Webhooks per repository and minute; over it, 429 with `Retry-After`. GitHub does not retry by itself, so leave it off unless the sender retries |
| `max_tracked_repos` | 10000 | Repositories the rate limit tracks |
| `default_max_in_flight` | 64 | Unacknowledged events per subscriber when it asks for 0 |
| `max_in_flight` | 1024 | Cap on unacknowledged events per subscriber |
| `[providers]` | none | One entry per accepted provider: `github`, `gitlab`, `gitea`, `bitbucket`, each `{ secret_file = "<path>" }` |

**Providers and secrets.** A provider without an entry is answered 404. Each secret is read once
at start-up, with surrounding whitespace removed; an empty file stops the service. Unsigned
webhooks are always rejected. The secret is the one you set in the provider's webhook (for GitLab,
the webhook token). In `DELIVER` the SCM plugin checks the signature again, so the plugin must hold
the **same** secret.

```toml
webhook_listen = "0.0.0.0:7442"
grpc_listen = "0.0.0.0:7441"
mode = "observe"

[providers]
github = { secret_file = "/run/secrets/jr-events-github-webhook-secret" }

[tls]
cert_file = "/run/secrets/jr-events-tls-cert"
key_file = "/run/secrets/jr-events-tls-key"
client_ca_file = "/run/secrets/jr-events-client-ca"
```

**There are no tokens.** As for `jr-fingerprints`, access to the gRPC port is controlled by mutual
TLS only; TLS without `client_ca_file` starts with a warning. In the `NATIVE` stage, mutual TLS is
the only protection of the events, because no SCM plugin checks their signatures again.

## Configure the adapter

**Manage Jenkins → System → jr-events (webhook gateway)**, or JCasC `unclassified: jrEvents:`. The
connection and service-trigger settings are the [common adapter settings](README.md#adapter-settings).
Specific to this adapter:

| UI label | JCasC key | Default | Accepted values |
|---|---|---|---|
| Mode | `mode` | `OBSERVE` | `OBSERVE`, `DELIVER`, `NATIVE` |
| Events in flight | `maxInFlight` | 64 | 1 to 1024 |
| Forward base URL | `forwardBaseUrl` | empty: the Jenkins URL | `http://` or `https://` URL of this controller as seen from itself, for example `http://localhost:8080/` |
| Forward concurrency | `forwardConcurrency` | 8 | 1 to 64 |
| Forward timeout (seconds) | `forwardTimeoutSeconds` | 30 | 1 to 300 |
| GitHub endpoint path | `githubPath` | empty: not compared, not forwarded | path below the base URL |
| GitLab endpoint path | `gitlabPath` | empty | as above |
| GitLab token for forwarded webhooks | `gitlabTokenCredentialsId` | empty | ID of a *secret text* credential; sent as `X-Gitlab-Token` |
| Gitea endpoint path | `giteaPath` | empty | as above |
| Bitbucket endpoint path | `bitbucketPath` | empty | as above |
| Roll back one stage automatically when a threshold is exceeded | `autoRollback` | `true` | |
| Mismatch threshold (%) | `mismatchThresholdPercent` | 0 | 0 to 100 |
| Failed-forward threshold (%) | `incompleteThresholdPercent` | 5 | 0 to 100 |
| Forwards before the failed-forward rate is judged | `minEventsForRates` | 20 | 1 or more |

A leading `/` in a path is removed. Only fixed paths work. The plugin endpoint paths below are the
ones the plugins document; they are **not verified** in this repository
([why](../components/events.md#supported-providers)):

| Provider | Plugin endpoint (unverified) |
|---|---|
| GitHub | `github-webhook/` (GitHub plugin) |
| GitLab | `gitlab-webhook/post` (GitLab Branch Source). Per-job endpoints (`project/<job>`) can't be used |
| Gitea | `gitea-webhook/post` (Gitea plugin) |
| Bitbucket | `bitbucket-scmsource-hook/notify` (Bitbucket Branch Source) |

Stage 1, service on the same host, GitHub only:

<!-- jcasc-example -->
```yaml
unclassified:
  jrEvents:
    enabled: true
    address: "localhost:7441"
    mode: OBSERVE
    githubPath: "github-webhook/"
```

Deliver stage, service on another host with mutual TLS, GitHub and GitLab. `gitlab-webhook-token`
is a secret text credential holding the GitLab webhook token; `jr-events-client` is a certificate
credential signed by the service's client CA.

<!-- jcasc-example -->
```yaml
unclassified:
  jrEvents:
    enabled: true
    address: "jr-events.example.internal:7441"
    mode: DELIVER
    forwardBaseUrl: "http://localhost:8080/"
    forwardConcurrency: 8
    githubPath: "github-webhook/"
    gitlabPath: "gitlab-webhook/post"
    gitlabTokenCredentialsId: "gitlab-webhook-token"
    tlsEnabled: true
    tlsServerCaCertificate: |
      -----BEGIN CERTIFICATE-----
      (PEM of the CA that signed the jr-events server certificate)
      -----END CERTIFICATE-----
    tlsClientCredentialsId: "jr-events-client"
    latencyBudgetMillis: 20
```

## Operate

### Stages

| Adapter `mode` | Service `mode` | Webhooks at the provider | What happens |
|---|---|---|---|
| `OBSERVE` (default) | `observe` | Sent to Jenkins **and** to `jr-events` | The adapter pairs each event with the delivery the stock endpoint got (by provider and delivery id, within 5 minutes) and acknowledges it. It never forwards. An event left alone is a discrepancy |
| `DELIVER` | `deliver` | Sent to `jr-events` **only** | Each event is re-posted, byte for byte with its signature headers, to `<forward base URL><provider path>`, and acknowledged only after a 2xx answer |
| `NATIVE` | `deliver` | Sent to `jr-events` only | Each event is first offered to installed native event factories; one that builds an SCM event wins and the event is fired inside Jenkins through scm-api. Everything else is forwarded as in `DELIVER` |

There is no stage 2: in `DELIVER` the endpoint's answer is the verification. The adapter ships no
native event factory, so `NATIVE` behaves like `DELIVER` until you install a plugin that provides
one ([why](../components/events.md#native-mode)).

### Stage 1: observe

1. Configure `[providers]` and start the service with `mode = "observe"`.
2. At the provider, **add** a second webhook to `https://<your ingress>/webhook/<provider>` with
   the same secret as the existing one. Keep the existing webhook to Jenkins.
3. Enable the adapter in `OBSERVE` with the endpoint path of each provider you use.
4. Watch **Status → Since start**: `matched` should follow the webhooks, with `only in
   jr-events` and `only at the stock endpoint` at 0. Each of those is a discrepancy, which counts
   as a mismatch and shows the monitor (there is no lower stage).

### Promote to DELIVER

The adapter's **Mode** field warns about this: if the provider still calls Jenkins directly, every
push is handled twice. We recommend this order, which may handle a few pushes twice but never
loses one:

1. Check: 7 days in `OBSERVE` with no discrepancies, no rollback recorded.
2. Set the adapter's `mode` to `DELIVER`. Events already queued as `observe_only` are still only
   compared.
3. Restart `jr-events` with `mode = "deliver"`. From now on new events are forwarded.
4. At the provider, **remove** the webhook that points at Jenkins directly. Between steps 3 and 4,
   pushes reach the plugin twice; most SCM plugins then only schedule indexing or polling twice
   (not verified for every plugin).
5. Watch `forwarded` grow and `stock endpoint deliveries` stop growing. Direct deliveries to the
   configured paths are counted while the adapter forwards, and shown in the monitor.

The forward must reach the plugin, not `jr-events`. If the forward base URL (or the Jenkins URL)
leads back to `jr-events`, for example through an ingress that routes the plugin's path there,
`jr-events` answers 421 and the adapter rolls back at once.

### Promote to NATIVE

Only with a native event factory installed, and with mutual TLS to `jr-events`. Set `mode: NATIVE`;
the **Mode** field tells you how many factories are installed. Without scm-api or without a
factory, every event is forwarded as in `DELIVER`.

### Forwarding speed and order

The adapter forwards up to **Forward concurrency** events at once (default 8), from different
repositories. Events of one repository go one at a time, in the order `jr-events` received them,
and the next one waits until the earlier one is acknowledged. Order between different
repositories is not kept; stock Jenkins does not keep it either. Acknowledgements are sent in
batches.

| Situation | What to change |
|---|---|
| `queued` on the service's `/status` keeps growing during bursts, and the endpoint answers quickly | Raise **Forward concurrency** (and keep **Events in flight** well above it) |
| The controller is busy (CPU, request threads) while a backlog drains | Lower **Forward concurrency**: the backlog then drains more slowly, and nothing is lost |
| Most traffic is one repository | Concurrency does not help: that repository's events go one at a time by design |

**Status → Since start** ends with the average forward and `Ack` times. An `Ack` that takes many
milliseconds on a fast network points at the network path to `jr-events`; a slow forward points
at the endpoint or the controller.

### Status

- **Status → Since start** (reset at every Jenkins start): received, acknowledged, observed
  (matched, only in jr-events, only at the stock endpoint, not comparable, waiting), forwarded,
  rejected by the endpoint, forward failures, held, native (fired, failed, forwarded instead),
  stock endpoint deliveries, subscriptions, the last problem, and the average forward and `Ack`
  times.
- **Status → Service**: the queue as the service reports it every 30 seconds.
- **`GET /status`** on the service's HTTP port: `mode`, `queued`, `in_flight`, `queued_bytes`,
  `subscribed`, `oldest_received_unix_millis`. A growing `queued` with an old
  `oldest_received_unix_millis` means events are not being acknowledged.

**Held events.** In `OBSERVE`, events not marked `observe_only` (the service is in `deliver`) are
not acknowledged: they stay queued in `jr-events` until the adapter runs in `DELIVER`. Events of a
provider with no endpoint path are held in `DELIVER` too.

### What a forward answer means

| Endpoint answer | Counts as | Acknowledged |
|---|---|---|
| 2xx | match | yes |
| 3xx or 4xx | mismatch (default threshold 0 %: rollback at once) | no: the stream is reopened and the event sent again |
| 5xx, timeout or I/O error, after 3 attempts | failed forward (default threshold 5 % after 20 forwards) | no, as above |

Delivery is **at least once**: if an acknowledgement is lost, the endpoint gets the webhook twice.
Redirects are not followed.

### Rollback

`NATIVE` → `DELIVER` → `OBSERVE`. Nothing is lost: unacknowledged events stay in `jr-events` and
are sent again. After a rollback to `OBSERVE`, events meant for delivery stay queued in `jr-events`
until an administrator resets the rollback in the **jr-events migration health** monitor; the
system log says so. A rollback does not re-route webhooks at the provider. For the service
triggers, every `Ack`, `GetStatus` and ended `Subscribe` stream counts for the error rate; `Ack`
and `GetStatus` are the latency samples. Reset: [Reset after review](README.md#reset-after-review).

### Backup

In `DELIVER` and `NATIVE` the queue holds webhooks not yet delivered
([overview](README.md#backup-and-restore)). The de-duplication set is in memory only and is lost on
restart. Keep the webhook secret files with your secrets.

## Troubleshooting

`jr_events_webhooks_total{provider,outcome}` counts every webhook by outcome. Outcomes and answers:

| `outcome` | HTTP answer | Cause | Fix |
|---|---|---|---|
| `accepted`, `coalesced` | 202 | Stored | |
| `duplicate` | 200 | Delivery id seen within `dedupe_window_secs` | Normal for provider retries |
| `not_configured` | 404 | No `[providers.<name>]` entry, or a wrong path. With none configured the service logs `no [providers.<name>] configured: every webhook is answered 404` | Add the provider; the path is `/webhook/github`, `/webhook/gitlab`, `/webhook/gitea` or `/webhook/bitbucket` |
| `bad_signature` | 401 | The provider's secret differs from `secret_file` | Set the same secret on both sides |
| `bad_request` | 400 | No event type header, or the body could not be read | Check the provider's webhook settings (content type, events) |
| `too_large` / `timeout` | 413 / 408 | Body over `max_payload_bytes`, or too slow | Raise the limit, or check the proxy in front |
| `headers_too_large` | 431 | The kept headers are over 16 KiB | Check what the proxy adds |
| `loop` | 421 | A forward from the adapter came back to `jr-events` | Point `forwardBaseUrl` (or the Jenkins URL) at Jenkins, not at the ingress route to `jr-events` |
| `rate_limited` | 429 | Over `rate_limit_per_repo_per_minute` | Raise or turn off the limit |
| `busy`, `queue_full` | 503 with `Retry-After` | All `max_concurrent_webhooks` slots in use, or the queue is full | Check `/status` and the adapter; a full queue means nothing acknowledges events |
| `unavailable` | 503 with `Retry-After` (500 for an internal error) | Storage failing, the service shutting down, or an internal error (logged) | Check `/readyz` and the service log |

Adapter side:

| Symptom | Cause | Fix |
|---|---|---|
| `only at the stock endpoint` grows in `OBSERVE` | The provider sends to Jenkins but not to `jr-events`, or `jr-events` refused it | Check the second webhook and the outcome counts above |
| `only in jr-events` grows in `OBSERVE` | No endpoint path set for that provider, a different path, or a webhook without a delivery id | Set the provider's path; webhooks without a delivery id are only counted |
| Nothing forwarded in `DELIVER`; `held` grows | The service is still in `observe` (events are `observe_only`), or the provider has no endpoint path | Restart the service with `mode = "deliver"`; set the path |
| System log: `jr-events adapter: <url> answered HTTP 403 to ...; not acknowledged, it stays queued in jr-events`, then a rollback | The plugin refused the forward: wrong secret in the plugin, wrong path, or missing GitLab token | Give the plugin the same secret as `jr-events`; check the path; set `gitlabTokenCredentialsId` |
| System log: `jr-events adapter: forward of ... failed after 3 attempt(s): ...` | Jenkins URL unreachable from the controller itself, or the endpoint is slow | Set `forwardBaseUrl` to `http://localhost:<port>/`; raise `forwardTimeoutSeconds` |
| **Forward base URL** says `Empty and no Jenkins URL is set: nothing can be forwarded.` | No Jenkins URL in **Manage Jenkins → System** | Set the Jenkins URL or `forwardBaseUrl` |
| Every push builds twice | The provider still calls Jenkins directly in `DELIVER` | Remove the direct webhook ([Promote to DELIVER](#promote-to-deliver)) |
| System log: `jr-events adapter: could not register the stock webhook observer; comparisons with the stock endpoints are unavailable` | The servlet filter could not be installed | Check the system log for the cause; observation needs it |
| Two controllers keep reconnecting (`subscriptions` grows) | Two controllers subscribe to one `jr-events` | One `jr-events` per controller |
| `queued` grows during bursts and drains slowly; **Status** shows `Ack` taking tens of milliseconds | A `jr-events` older than the `TCP_NODELAY` fix (each `Ack` waited for a delayed TCP acknowledgement), or a slow network path | Upgrade `jr-events`; check the path to its gRPC port |
| `queued` drains slowly and the forward time is high | The endpoint or the controller is slow, or **Forward concurrency** is 1 | Check the controller; raise **Forward concurrency** |
| Service log: `webhook secret file is readable by group or others; use chmod 600` | File mode | `chmod 600`, owner = the service user |
