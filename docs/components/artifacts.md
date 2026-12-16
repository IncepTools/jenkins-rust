# `jr-artifacts`: artifact storage

Status: **Draft** · Phase 1 · Order 2

## Problem

With the default `ArtifactManager`, `archiveArtifacts` copies files from the agent workspace
**through the controller** into `builds/<n>/archive/`. Downloads are served by the controller too.
Large artifacts mean controller network traffic, disk use, and heap pressure.

## Extension point

**JEP-202 (external artifact storage)**, in core:

- `jenkins.model.ArtifactManagerFactory` (configured globally in `ArtifactManagerConfiguration`)
- `jenkins.model.ArtifactManager`:
  - `archive(FilePath workspace, Launcher, BuildListener, Map<String,String> artifacts)`
  - `root()`: returns a `jenkins.util.VirtualFile` for browsing and downloading
  - `delete()`, `onLoad(Run)`

Reference implementation to study: `artifact-manager-s3`, which also gives `stash`/`unstash`
support through `workflow-api`'s `StashManager`.

## Design

```
agent ─── archive() runs a MasterToSlaveFileCallable on the agent ──┐
                                                                    │ upload directly with
                                                                    │ signed URLs / token
controller adapter: permission check, asks jr-artifacts for         ▼
signed upload targets, records the artifact list in the build ──► jr-artifacts ──► object store
                                                                    ▲
browser: /job/x/42/artifact/foo.zip → adapter VirtualFile ──────────┘ 302 redirect to signed
                                                                       download URL (or proxied)
```

- **Control plane (gRPC):** `PrepareUpload(build, paths[]) → targets[]`,
  `Commit(build, manifest)`, `List(build, prefix)`, `Stat`, `PrepareDownload`, `Delete(build)`.
- **Data plane:** if the backend is S3/GCS/Azure, agents upload straight to the backend with
  presigned URLs and `jr-artifacts` only signs. For local or NFS backends, `jr-artifacts` serves
  the bytes itself over HTTP with range support.
- **Deduplication (optional, later):** content-addressed storage keyed by SHA-256, with the
  per-build manifest mapping paths to hashes. Saves space when builds re-archive the same files.

## Why a Rust service and not just `artifact-manager-s3`?

`artifact-manager-s3` already moves bytes off the controller for S3. `jr-artifacts` adds:

- one implementation for S3, GCS, Azure, MinIO and local disk (`object_store`),
- deduplication and per-job quotas,
- a fast listing index (the `VirtualFile` tree browse is a database query, not a bucket listing),
- the same token and observability model as the other `jr-` services.

If Phase 0 shows that `artifact-manager-s3` already gives most of the gain, this component drops
in priority. That decision gets recorded in an ADR.

## Compatibility

- `/artifact/` URLs, `*zip*` downloads, `Run.getArtifacts()`, `copyArtifacts` plugin, `stash`/`unstash`
  must behave the same.
- Fingerprinting of archived artifacts still works (it computes MD5s on the agent).
- Old builds keep `archive/` on disk; `root()` falls back to stock for builds without a manifest.

## Failure behaviour

- Service down: `archiveArtifacts` fails with a clear error, or falls back to stock if the admin
  chose "fallback to controller" (off by default for large artifacts).
- Backend errors are reported in the build log, never as silent loss.

## Open questions

- Do we implement `StashManager` in the first release or after?
- Proxy downloads through `jr-artifacts`, or always redirect to the backend? (Security trade-off.)
