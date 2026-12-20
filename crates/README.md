# Crates

The Rust workspace. Build order follows dependencies: foundation first, then services.

| Crate | Kind | Status | Purpose |
|---|---|---|---|
| [`jr-common`](jr-common/) | library | **Foundation, implemented** | Config loading, structured logging, `/healthz` + `/readyz`, Prometheus `/metrics`, graceful shutdown |
| [`jr-storage`](jr-storage/) | library | **Foundation, implemented** | `BlobStore` trait, validated `Key` (path-traversal safe), memory + local-FS backends |
| [`jr-proto`](jr-proto/) | library | **Implemented** | Generated gRPC code (tonic + prost) for the contracts in [`/proto`](../proto/); built with `protox`, no system `protoc` |
| [`jr-logd`](jr-logd/) | library + binary | **Core and gRPC API implemented** | Segmented, zstd-compressed, byte-exact console log storage, served over gRPC |
| [`jr-artifacts`](jr-artifacts/) | library + binary | **Service implemented** (adapter built) | JEP-202 artifact storage over gRPC: per-file uploads, atomic manifest commit, SHA-256-checked ranged reads; see [design](../docs/components/artifacts.md) |
| [`jr-fingerprints`](jr-fingerprints/) | library + binary | **Service implemented** (adapter built) | JEP-226 fingerprint storage over gRPC; see [design](../docs/components/fingerprints.md) |
| [`jr-events`](jr-events/) | library + binary | **Service implemented** (adapter built) | Webhook gateway: signed intake, durable queue, gRPC stream to the controller; see [design](../docs/components/events.md) |
| [`jr-jenkinsfile`](jr-jenkinsfile/) | library + binary | **Milestones 1 and 2 implemented** | Offline Jenkinsfile checker: Groovy syntax and Declarative structure errors with line and column; steps, parameters and Declarative extensions checked against a step catalogue exported from a controller; text, JSON and SARIF output; verdicts compared with the controller's validator. See [design](../docs/components/jenkinsfile.md#as-built-milestone-2) |
| [`jr-bench-gen`](../bench/gen/) | library + binary | **Implemented** (Phase 0) | Deterministic synthetic `JENKINS_HOME` generator |
| [`jr-bench-driver`](../bench/driver/) | library + binary | **Implemented** (Phase 0) | Load driver: build triggers, page reads, signed webhooks; latency report |
| [`jr-diff`](../tools/diff/) | library + binary | **Implemented** (Phase 0) | Equivalence checker: one scenario against stock and migrated controllers, every difference reported; see [tests/equivalence](../tests/equivalence/README.md) |

The two `jr-bench-*` crates and `jr-diff` are workspace members outside `crates/` and depend
on no other `jr-` crate.

Planned, created only when work on them starts (see [docs/04-roadmap.md](../docs/04-roadmap.md)):
`jr-history`,
`jr-xml`, `jr-vmm`.

## Dependency rules

```
jr-common   jr-storage   jr-proto     ← foundation: depend on no other jr- crate
     ▲          ▲           ▲
     └───── jr-logd ────────┘          ← services: depend on foundation crates only
```

- Foundation crates never depend on service crates.
- Service crates never depend on each other. Shared code moves down into a foundation crate.
- Every third-party version is declared once in the root `Cargo.toml` (`[workspace.dependencies]`).

## Adding a crate

1. `cargo new --lib crates/jr-<name>` (or `--bin`).
2. Use `version.workspace = true` etc. and `[lints] workspace = true`, as the existing crates do.
3. Add it to the table above, and to `docs/03-architecture.md` if it is a new service.
4. Follow [docs/12-rust-guidelines.md](../docs/12-rust-guidelines.md).
