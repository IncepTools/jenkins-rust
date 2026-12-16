# `jr-events`: webhook gateway

Status: **Draft** · Phase 1 · Order 4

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
