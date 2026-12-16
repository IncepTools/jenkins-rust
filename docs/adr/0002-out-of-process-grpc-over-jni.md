# ADR-0002: Connect Java and Rust over gRPC between processes, not JNI in one process

- **Status:** Accepted
- **Date:** 2026-12-16

## Context

Java adapter plugins need to call Rust code. Options for crossing the language boundary:

1. **JNI / Panama (FFM) in the controller JVM:** load a Rust `cdylib` into the JVM.
2. **Out-of-process with gRPC:** Rust runs as its own process; adapters talk gRPC (`grpc-java` ↔ `tonic`).
3. **Out-of-process with REST/JSON.**

## Decision

Option 2: separate processes, gRPC with Protocol Buffers for the control plane; plain HTTP
for bulk data where streaming is simpler.

## Reasons

- **Isolation:** a panic, memory bug, or memory leak in Rust can't crash or bloat the controller JVM.
- **Independent lifecycles:** services can be upgraded, restarted, or scaled without restarting Jenkins.
- **Scaling:** stateless services (`jr-events`, artifact data plane) can run multiple replicas.
- **Plugin rules:** shipping native libraries inside `.hpi` files for every OS and CPU is
  awkward and needs extra security review in the Jenkins update center.
- **Typed, versioned contracts:** `.proto` files with `buf breaking` checks are better than
  hand-written JNI signatures.
- gRPC over Unix sockets keeps the overhead low (well under a millisecond per call; to be
  confirmed in Phase 0).

## Consequences

- More moving parts to deploy. Mitigated with single binaries, container images, and a Helm chart.
- Every adapter needs timeouts, circuit breakers, and fallbacks ([Architecture §3.7](../03-architecture.md#37-failure-modes)).
- Very chatty, fine-grained calls are too slow over the network, so interfaces must be designed
  for batching and streaming.

## Revisit when

A benchmark shows that cross-process overhead dominates a component's cost.
