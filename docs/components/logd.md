# `jr-logd`: console log storage and streaming

Status: **Draft** · Phase 1 · Order 1

## Problem

Every Pipeline step writes console output through the controller to
`jobs/<job>/builds/<n>/log` (plus a `log-index` file for step boundaries). On a busy controller this
causes:

- constant small writes to controller disk,
- controller heap and threads spent copying log bytes,
- slow "Console Output" pages for large logs, and expensive full-text search,
- disk filling up with old logs that are rarely read.

## Extension point

Pipeline log handling can be replaced through **JEP-210 (external log storage for Pipeline)**,
implemented in the `workflow-api` plugin:

- `org.jenkinsci.plugins.workflow.log.LogStorageFactory`: picks a storage for a build
- `org.jenkinsci.plugins.workflow.log.LogStorage`: gives `BuildListener`/`TaskListener`
  instances for writing and an `AnnotatedLargeText` for reading, overall and per step (node)

Reference implementations to study before coding: `pipeline-cloudwatch-logs` and the
Elasticsearch/OpenSearch log plugins.

**Freestyle jobs are out of scope for Phase 1.** Their logs go through `Run.getLogFile()` with no
extension point (see [Core anatomy §2.5](../02-jenkins-core-anatomy.md#25-hot-paths-and-the-extension-points-that-touch-them)).
They need a Phase 2 JEP.

## Design

```
agent (JVM)                       controller (JVM)                       jr-logd (Rust)
───────────                       ────────────────                       ──────────────
step output ──► adapter's remote  ──── (metadata only) ────────────────►  Open(build, node)
               TaskListener                                               returns write token
               │
               └──────────── log chunks over gRPC stream / HTTP/2 ──────► Append(token, bytes)
                                                                           │
Browser ──► /job/x/42/console ──► adapter.overallLog() ──── Read(offset) ─► ▼
                                   (permission check in Java)          segment store
                                                                       (zstd, object store
                                                                        or local disk)
```

### Write path

1. When a build starts, the adapter calls `Open(job, build, [node])` and gets a write token.
2. Agents write output **directly** to `jr-logd` with the token. The adapter's listener is
   serialisable so it travels to the agent the same way existing external log plugins do.
3. `jr-logd` appends to an in-memory buffer per build and flushes **segments** (e.g. every 1 MiB
   or 2 s) compressed with zstd. Each segment has an index of byte offset → step (node) id.
4. At build end, the adapter calls `Close`, and the service writes a final manifest.

### Read path

- `Read(build, offset, limit, [node])` returns plain bytes plus Jenkins console notes (the
  `ConsoleNote` markup stays inside the byte stream, so annotation keeps working).
- Live tailing: `Tail(build, offset)` server stream for the progressive console page.
- Optional `Search(build | job, query)` over decompressed segments (Phase 1.5).

### Storage layout

```
logs/<hex(job full name)>/<build-number>/      # implemented in crates/jr-logd
├── manifest.json        # segments, total length, per-node offsets, closed flag
├── seg-000000.zst
├── seg-000001.zst
└── ...
```

Retention follows the Jenkins build discarder: when a build is deleted, the adapter calls `Delete`.

## Expected gain (to be confirmed in Phase 0)

- Less controller disk write I/O per Pipeline build.
- Fewer controller threads and less heap spent on logs.
- Faster console pages for large logs (seek by segment instead of scanning).
- 5–10× smaller logs on disk (typical zstd ratio for build output; to be measured).

## Compatibility

- `Run.getLogText()`, `getLogInputStream()`, the `/consoleText` URL, and the progressive console
  must return the same bytes as stock storage. Covered by a byte-for-byte comparison test.
- Builds started before enabling keep their file-based logs.
- Plugins that read `Run.getLogFile()` directly (bypassing `LogStorage`) are a known gap in
  every JEP-210 implementation. List them from PCT runs and document them.

## Failure behaviour

- Service down at build start: use stock file storage for that build.
- Service down mid-build: the adapter buffers up to a limit, then spills to a local fallback file
  and links it in the manifest when the service returns.

## Open questions

- Is the per-build gRPC stream from each agent better than HTTP/2 chunked POSTs? Benchmark both.
- Where do log-index (step boundary) semantics live, in the service or in the adapter?
- Search: built-in, or export to OpenSearch?
