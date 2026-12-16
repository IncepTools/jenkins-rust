# Crates

The Rust workspace. Build order follows dependencies: foundation first, then services.

| Crate | Kind | Status | Purpose |
|---|---|---|---|
| [`jr-common`](jr-common/) | library | **Foundation, implemented** | Config loading, structured logging, `/healthz` + `/readyz`, graceful shutdown |
| [`jr-storage`](jr-storage/) | library | **Foundation, implemented** | `BlobStore` trait, validated `Key` (path-traversal safe), memory + local-FS backends |
| [`jr-logd`](jr-logd/) | library + binary | **Core implemented**; gRPC API next | Segmented, zstd-compressed, byte-exact console log storage |

Planned, created only when work on them starts (see [docs/04-roadmap.md](../docs/04-roadmap.md)):
`jr-proto` (gRPC contracts), `jr-artifacts`, `jr-fingerprints`, `jr-events`, `jr-history`,
`jr-xml`, `jr-jenkinsfile`, `jr-vmm`.

## Dependency rules

```
jr-common   jr-storage          ← foundation: depend on no other jr- crate
     ▲          ▲
     └── jr-logd ┘              ← services: depend on foundation crates only
```

- Foundation crates never depend on service crates.
- Service crates never depend on each other. Shared code moves down into a foundation crate.
- Every third-party version is declared once in the root `Cargo.toml` (`[workspace.dependencies]`).

## Adding a crate

1. `cargo new --lib crates/jr-<name>` (or `--bin`).
2. Use `version.workspace = true` etc. and `[lints] workspace = true`, as the existing crates do.
3. Add it to the table above, and to `docs/03-architecture.md` if it is a new service.
4. Follow [docs/12-rust-guidelines.md](../docs/12-rust-guidelines.md).
