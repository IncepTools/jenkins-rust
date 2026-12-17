# `jr-audit`: tamper-evident audit trail

Status: **Draft** · Phase 1.5 · Native-features order 3 · Decision: [ADR-0004](../adr/0004-native-feature-scope.md)

## Problem

To answer questions like "who changed this job?", "who triggered this production deployment?" or
"who logged in from where?", admins install the `audit-trail` plugin, which writes plain log lines
that anyone with disk access can edit. Compliance needs a record that can be shown to be
complete and unaltered.

## Extension point

Read-only listeners in Jenkins core (verified in `jenkins/core`):

| Event | Core class |
|---|---|
| Login, logout, failed login, user created | `jenkins.security.SecurityListener` |
| Any configuration saved or deleted (`config.xml`) | `hudson.model.listeners.SaveableListener` (`onChange`, `onDeleted`) |
| Build started, completed, deleted; cause (who triggered it) | `hudson.model.listeners.RunListener` |
| Job created, renamed, moved, deleted | `hudson.model.listeners.ItemListener` |

Listeners observe; they never change what Jenkins does. Events are queued in memory (bounded) and
sent to `jr-audit` from a background thread, never under a Jenkins lock.

## Design

- **Append-only, hash-chained log:** each record holds the hash of the previous record. Every N
  records (or every minute) a signed checkpoint is written. Removing or editing a record
  breaks the chain, and `jr-audit verify` reports where.
- **Record:** time, actor (user id), source IP if known, event type, object (job full name, build
  number), and for config changes a hash of the old and new `config.xml`. **Never** secret
  values: config content is hashed, not stored.
- **Storage:** `jr-storage` segments, the same layout as `jr-logd`. Object-lock / WORM buckets are
  supported for immutability.
- **Query:** the adapter adds an admin page and a REST endpoint with filters by actor, object and
  time. Jenkins checks `Jenkins.ADMINISTER` (or a dedicated permission) before calling the service.
- **Export:** JSON Lines and an OpenTelemetry log stream for SIEM tools.

## Compatibility

- Off: no listeners registered; no change.
- Service down: events are buffered up to a limit, then written to a local spill file and replayed
  later. A gap is recorded as an explicit "gap" record, never silently
  ([AGENTS.md rule 5](https://github.com/IncepTools/jenkins-rust/blob/main/AGENTS.md#2-non-negotiable-rules)).

## Open questions

- Which key signs checkpoints, and where it lives (KMS or a local key file outside `JENKINS_HOME/secrets/`).
- Should approval-gate events (`input` step) be captured? That needs a Pipeline-side listener, not core.
