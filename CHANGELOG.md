# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project will use
[Semantic Versioning](https://semver.org/) once components are released.

## [Unreleased]

### Added

- Project README, vision, and constraints: why the project replaces Jenkins subsystems
  incrementally instead of rewriting the controller.
- Design documentation: core anatomy (checked against Jenkins `2.596-SNAPSHOT`), architecture,
  roadmap, benchmarking, compatibility and testing, security, contributing, glossary.
- Component designs: `jr-logd`, `jr-artifacts`, `jr-fingerprints`, `jr-events`, `jr-history`,
  `jr-jenkinsfile`, and the microVM runner toggle (`jr-microvm-cloud`).
- Migration plan: five-stage, zero-functional-change migration ladder with automatic rollback and
  equivalence testing.
- MicroVM isolation plan: microVM build agents, isolated testing, snapshot-restored controllers.
- ADR-0001 (incremental replacement), ADR-0002 (out-of-process gRPC), ADR-0003 (Kata-first microVM agents).
- Open-source repository setup: MIT license, contributing guide, code of conduct, security policy,
  governance, support, issue and pull request templates, docs CI.

### Added (Rust)

- Cargo workspace with shared versions, strict shared lints, release profile, `rustfmt`, `clippy`
  and `cargo-deny` configuration, and a tiered `Makefile`.
- `jr-common`: config loading, structured logging, health endpoints, graceful shutdown.
- `jr-storage`: validated `Key` (path-traversal safe), `BlobStore` trait, memory and local
  filesystem backends, shared contract tests.
- `jr-logd`: segmented, zstd-compressed, byte-exact log storage with manifest, resume after
  restart, delete, corruption detection, behaviour and property tests; service binary with
  health endpoints.
- Rust guidelines (docs/12) with top rules, build order and testing tiers; Rust CI workflow.

### Added (developer setup)

- Development setup guide (docs/13) for Linux, macOS, WSL2, dev container and Docker.
- `scripts/setup.sh` (dry run by default, user-level, no sudo) and `scripts/doctor.sh`.
- Git hooks: pre-commit (fmt + compile check, secrets guard), commit-msg, pre-push.
- Dev container, shared VS Code settings, Cargo aliases.
- `jr-logd` container image (multi-stage, distroless, non-root), `compose.yaml`, `.dockerignore`.

### Fixed

- `jenkins/` is now a registered submodule pointing to `jenkinsci/jenkins` (it was recorded
  without a `.gitmodules` entry, so fresh clones could not fetch it).

[Unreleased]: https://github.com/IncepTools/jenkins-rust/commits/main
