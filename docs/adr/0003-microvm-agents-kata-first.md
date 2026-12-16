# ADR-0003: Start microVM agents with Kata Containers; build `jr-vmm` only if needed

- **Status:** Accepted
- **Date:** 2026-12-16

## Context

We want build agents that run in microVMs for stronger isolation and safe Docker-in-build (see
[microVM plan](../11-microvm-isolation.md)). Options:

1. **Kata Containers + the existing Jenkins Kubernetes plugin.** Pods run inside microVMs through a
   `RuntimeClass`. No new Jenkins plugin; needs Kubernetes nodes with KVM.
2. **Native Rust orchestrator (`jr-vmm`) + a new `Cloud` plugin.** Direct control over Firecracker
   snapshots, warm pools, networking and caches. Works without Kubernetes. Much more to build and run.
3. **Use a third-party microVM platform.** Less work, but adds an external dependency and possibly cost.

## Decision

Start with option 1 to measure the real benefit and overhead with little effort. Build option 2
only if benchmarks show option 1 can't meet the start-time or density targets, or if users
without Kubernetes ask for it. Record that go/no-go in a new ADR.

## Consequences

- MicroVM agents become available early, using components the Jenkins community already knows.
- Snapshot-based fast start (sub-2-second target) waits until `jr-vmm`.
- The project's own testing (`tools/vmtest`) uses Firecracker directly from the start. That's
  internal tooling, not a user-facing product, so this decision doesn't apply to it.

## Revisit when

V1 benchmarks are in ([microVM plan §11.11](../11-microvm-isolation.md#1111-plan-and-milestones)).
