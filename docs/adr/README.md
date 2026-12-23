# Architecture decisions

Why the significant choices were made, and what was given up for them. An ADR
records the reasoning at the time it was decided; where a decision has since
changed, the newer record supersedes the older rather than editing it.

Use [the template](0000-template.md) for a new one.

| ADR | Decision |
|---|---|
| [ADR-0001](0001-incremental-strangler-over-rewrite.md) | Replace subsystems incrementally instead of rewriting the controller. |
| [ADR-0002](0002-out-of-process-grpc-over-jni.md) | Connect Java and Rust over gRPC between processes, not JNI in one. |
| [ADR-0003](0003-microvm-agents-kata-first.md) | Start microVM agents with Kata Containers; build `jr-vmm` only if needed. |
| [ADR-0004](0004-native-feature-scope.md) | Add missing CI/CD capabilities as opt-in components; platform replacements wait for Phase 3. |
| [ADR-0005](0005-logd-write-tokens.md) | Write tokens for `jr-logd`: service-issued HMAC now, adapter-signed Ed25519 before agents write directly. |
| [ADR-0006](0006-relocate-protobuf-and-grpc-in-adapters.md) | Accepted: relocate protobuf and gRPC inside the adapter plugins so other plugins' copies cannot break them. |
| [ADR-0007](0007-agent-direct-writes.md) | Proposed: agents write logs and artifacts directly to the services over HTTPS with adapter-signed Ed25519 tokens, falling back to the controller path. |
| [ADR-0008](0008-history-derived-read-index.md) | Proposed: `jr-history` is a derived read index fed by listener events, serving new pages only, on `BlobStore`; `build.xml` stays authoritative. |
