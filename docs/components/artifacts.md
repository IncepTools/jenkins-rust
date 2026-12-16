# `jr-artifacts`: artifact storage

Status: **Service implemented** (`crates/jr-artifacts`, gRPC API `jr.artifacts.v1`); Java adapter not started · Phase 1 · Order 2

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

## Implemented

The service side exists in [`crates/jr-artifacts`](../../crates/jr-artifacts) (library and
binary), with the contract in
[`proto/jr/artifacts/v1/artifacts.proto`](../../proto/jr/artifacts/v1/artifacts.proto). It follows
the `jr-logd` pattern: one gRPC port (default `7421`) that also serves `grpc.health.v1.Health` and
`jr.common.v1.InfoService`, an HTTP port (default `7420`) with `/healthz`, `/readyz` and
`/metrics`, TLS or mutual TLS, a TOML config
([`config/jr-artifacts.example.toml`](../../config/jr-artifacts.example.toml)) and graceful
shutdown. The Java adapter (`ArtifactManagerFactory`) is not written yet.

This first version differs from the design above in one way: **bytes flow through the
service.** Agents stream files to `jr-artifacts` over gRPC, and downloads stream back the same
way. Presigned URLs straight to the object store, and deduplication, are later steps.

### API (`jr.artifacts.v1.ArtifactService`)

| RPC | Caller | JEP-202 use | What it does |
|---|---|---|---|
| `BeginArchive(build)` | adapter | `archive()` | Returns a write token for one build (HMAC-SHA256, 15 min by default) and the size limits. Creates nothing |
| `Upload(stream)` | agent | `archive()` | One file per stream: a header (token, relative path), data messages (≤ 1 MiB each), an optional SHA-256 to check. Returns an upload id, the size and the SHA-256 |
| `Commit(build, upload_ids[])` | adapter | `archive()` | Adds the uploads to the build's manifest in one atomic write. A file at the same path is replaced. Committing twice is not an error |
| `List(build, dir, page_token, limit, recursive)` | adapter | `VirtualFile.list()`, `Run.getArtifacts()` | Direct children of a directory (files and implied directories) or, with `recursive`, every file below it; sorted, paged (≤ 1000 per page) |
| `Stat(build, path)` | adapter | `VirtualFile.isFile()`/`isDirectory()`/`length()` | File, directory or nothing, with size and SHA-256. `archived = false` means the build has no manifest, so the adapter uses stock storage |
| `Read(build, path, offset, limit)` | adapter | `VirtualFile.open()`, ranged downloads | Streams the bytes (≤ 1 MiB per message). Every chunk is checked against its SHA-256 first; a mismatch ends the stream with `DATA_LOSS` |
| `Delete(build)` | adapter | `delete()` | Removes everything of the build, committed or not |

**Why upload-then-commit, and not one stream per `archive()` call?** `archive()` may run
several times for one build, and agents send files in parallel. A per-file stream keeps each
upload small and retryable. The single `Commit` gives the all-or-nothing visibility that stock
Jenkins has when `archive()` returns: no reader ever sees half of an archive step.

**No copy RPC.** `ArtifactManager.onLoad(Run)` only binds the manager to a loaded build; it
copies nothing (upstream javadoc: `core/src/main/java/jenkins/model/ArtifactManager.java`). Plugins that copy artifacts (`copyArtifacts`) read through `VirtualFile`, which
`List` and `Read` serve. A server-side copy can be added later without breaking v1.

**Who may call what.** Jenkins decides permissions ([AGENTS.md rule 3](../../AGENTS.md)). Only
`Upload` is a data-plane call, and it is bound by its token to one build: the upload is stored
under the token's build, so it can only be committed there. With mutual TLS and
`upload_without_client_cert = true`, every other call needs a client certificate.

### Storage layout

```text
artifacts/<hex(job full name)>/<build number>/manifest.json
artifacts/<hex(job full name)>/<build number>/uploads/<upload id>/meta.json
artifacts/<hex(job full name)>/<build number>/uploads/<upload id>/c-000000   (4 MiB chunks)
```

- **Paths are validated at the boundary.** An artifact path is relative and `/`-separated. It is
  rejected if it is empty, starts or ends with `/`, has an empty, `.` or `..` segment, contains
  `\` or a control character, starts with a drive (`C:`), has a segment over 255 bytes or is over
  4096 bytes. Paths live only inside the manifest; stored keys use the server's upload ids, so a
  path never becomes a storage key. Job names are hex-encoded, as in `jr-logd`.
- **Content hashes.** Each chunk and each whole file has a SHA-256. `meta.json` lists the chunk
  hashes; the manifest records each file's size and SHA-256. Hashing runs off the async runtime.
- **Write order** ([R8](../12-rust-guidelines.md#121-the-top-rules-always-follow-these)): chunks,
  then `meta.json`, then the manifest. Each write is atomic in the store. A crash leaves at most
  invisible uploads, never a manifest that points at missing data. Commits and deletes of one build
  are serialised in the process.
- **Formats are versioned:** `manifest.json` and `meta.json` carry `format: 1`; a test pins the
  manifest's JSON.

### Limits and timeouts

Every value is configurable and bounded: chunk size (4 MiB), largest file (8 GiB), files per
build (100 000), uploads per commit (10 000), concurrent uploads (64; memory is about this times
the chunk size) and reads (256), message sizes (1 MiB), list page (1000). Every storage call has
a timeout (30 s); an idle `Upload` stream fails after 300 s, and a `Read` client that takes
nothing for 300 s is dropped.

### Errors

| Error | gRPC code |
|---|---|
| Bad build, path or upload id; sender's SHA-256 does not match | `INVALID_ARGUMENT` |
| Bad, expired or foreign write token | `UNAUTHENTICATED` |
| No such file | `NOT_FOUND` |
| `Commit` names an unknown upload (for example one from another build) | `FAILED_PRECONDITION` |
| A limit is exceeded | `RESOURCE_EXHAUSTED` |
| Stored data does not match its SHA-256, or metadata is inconsistent | `DATA_LOSS` |
| Storage timed out / unreachable | `DEADLINE_EXCEEDED` / `UNAVAILABLE` |

### Metrics

`jr_artifacts_upload_bytes_total`, `jr_artifacts_read_bytes_total`,
`jr_artifacts_active_uploads`, `jr_artifacts_active_reads`,
`jr_artifacts_hash_mismatches_total`, `jr_artifacts_rpc_requests_total{method}`,
`jr_artifacts_rpc_errors_total{method,code}`.

### Not yet done

- The Java adapter (`ArtifactManagerFactory`, `VirtualFile`), and its upstream test manifest
  and golden corpus entries.
- Presigned upload and download URLs; deduplication; per-job quotas.
- Cleanup of uploads that were never committed. Today they are invisible and are removed only
  when the build is deleted.
- The listing reads the whole manifest. Fine for the default 100 000 files; a listing index
  (see above) is a later optimisation, only if a benchmark shows the need.
- Commits are serialised per build inside one process. Several `jr-artifacts` replicas writing
  the same build need a store-level conditional write first.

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
