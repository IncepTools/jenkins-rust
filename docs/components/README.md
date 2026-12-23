# Components

Each Rust service that replaces a Jenkins subsystem, and the design behind it.
Nothing here is finished unless [Project status](../15-project-status.md) says
so — these are designs first, code second.

Services are named `jr-*` and speak gRPC to Java adapters running inside the
controller, as set out in [ADR-0002](../adr/0002-out-of-process-grpc-over-jni.md).

| Service | What it replaces |
|---|---|
| [`jr-logd`](logd.md) | Console log storage and streaming. |
| [`jr-history`](history.md) | A derived build history index fed by listener events, for new history and search pages; service built (milestone 1), adapter not yet. |
| [`jr-artifacts`](artifacts.md) | Artifact storage. |
| [`jr-fingerprints`](fingerprints.md) | Fingerprint storage — the millions of tiny XML files. |
| [`jr-cache`](cache.md) | A content-addressed dependency cache. |
| [`jr-events`](events.md) | The webhook gateway, so webhook storms stop stalling the UI. |
| [`jr-audit`](audit.md) | A tamper-evident audit trail. |
| [`jr-identity`](identity.md) | Short-lived workload identity and secret redaction. |
| [`jr-provenance`](provenance.md) | SLSA provenance and artifact signing. |
| [`jr-jenkinsfile`](jenkinsfile.md) | Jenkinsfile parser, linter and language server. |
| [MicroVM runner](microvm-runner.md) | Opt-in isolated build agents — see [ADR-0003](../adr/0003-microvm-agents-kata-first.md). |
