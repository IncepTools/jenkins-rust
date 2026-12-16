# `jr-cache`: content-addressed dependency cache

Status: **Draft** · Phase 1.5 · Native-features order 2 · Decision: [ADR-0004](../adr/0004-native-feature-scope.md)

## Problem

Ephemeral agents (Kubernetes pods, [microVM runners](microvm-runner.md)) start with an empty disk.
Every build downloads its dependencies again (`~/.cargo`, `~/.m2`, `node_modules`, Go modules), often
gigabytes and minutes. Today teams use the `jobcacher` plugin or hand-written `s3 sync` scripts.

## Extension point

Purely additive. Nothing changes for a build that doesn't use it.

- **Pipeline:** a new step provided by the adapter plugin, for example:

  ```groovy
  jrCache(key: 'cargo-{{ hashFiles("Cargo.lock") }}', paths: ['~/.cargo/registry', 'target']) {
      sh 'cargo build --locked'
  }
  ```

  The step API (`org.jenkinsci.plugins.workflow.steps.Step`) lives in the `workflow-step-api`
  plugin, not in core. Check its current signatures before coding.
- **Freestyle:** a `jenkins.tasks.SimpleBuildWrapper` (core).

## Design

```
agent ──(1) Lookup(key, restore_keys) ──► jr-cache ──► manifest (object store)
      ◄── signed URLs / stream of missing chunks ──┘
agent: restore paths, run body
agent ──(2) Save(key, chunk list) ──► jr-cache: upload only chunks not already stored
```

- **Content addressed:** files are split into chunks (content-defined chunking) and stored by
  BLAKE3 hash. Two caches that share most files share most chunks.
- **Keys:** a template hashed from lockfiles (`Cargo.lock`, `package-lock.json`, `go.sum`,
  `pom.xml`). `restore_keys` lets a build fall back to the nearest older key.
- **Data plane:** agents talk to `jr-cache` (or the object store via signed URLs) directly;
  bytes never pass through the controller.
- **Scope:** a cache belongs to one job (or a folder, if the admin allows it). A key from one
  job is never visible to another; the adapter issues scoped tokens
  ([Security §8.3](../08-security.md#83-token-format)).
- **Eviction:** LRU by last access, a size limit per scope, and a TTL.
- **Storage:** `jr-storage` (local disk, S3, GCS, Azure). Chunk storage is shared with
  [`jr-artifacts`](artifacts.md).

## Compatibility

- Off, or not used in a Jenkinsfile: no change.
- A cache miss or a service failure makes the step run the body with an empty cache and log a
  warning. The build result is the same, just slower. A cache never fails a build.
- Restoring never writes outside the listed paths: the agent side validates paths before
  extracting (no `..`, no absolute paths unless listed, no symlinks out of the tree).

## Security

- Cache poisoning: a pull-request build must not write a cache that a main-branch build reads.
  By default, PR builds can read the target branch's cache but only write to their own scope.
- Integrity: every chunk is verified against its hash on restore.

## Open questions

- Chunking parameters and whether to compress chunks (zstd) or whole archives.
- Should the step be compatible with the `jobcacher` plugin's syntax for easy migration?
