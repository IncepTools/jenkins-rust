# ADR-0004: Add missing CI/CD capabilities as opt-in components; keep platform replacements for Phase 3

- **Status:** Proposed
- **Date:** 2026-12-16

## Context

Jenkins core leaves most modern CI/CD capabilities to plugins: SCM, Pipeline, container agents,
SSO and RBAC, workload identity, caching, provenance, observability. Research for this project
proposed building all of them natively in Rust, as a new CI/CD system with a YAML DAG engine,
PostgreSQL state, built-in RBAC and Wasm plugins.

That conflicts with [ADR-0001](0001-incremental-strangler-over-rewrite.md) (no rewrite) and the
no-functional-change rule. But several of the capabilities can be added **without** replacing any
Jenkins subsystem: they plug into public extension points, add something Jenkins doesn't do, and
change nothing when switched off.

## Options considered

1. **Build the full native platform now.** Pros: a modern product. Cons: it is a rewrite; it
   breaks the plugin ecosystem, the project's main promise; years before it is useful.
2. **Ignore the research.** Pros: focus. Cons: misses cheap, high-value additions such as a
   dependency cache and provenance that users currently script by hand.
3. **Sort each capability into a track** (see [feature gap analysis](../14-feature-gap-analysis.md)):
   opt-in components behind extension points now or in Phases 1.5–2; platform replacements
   recorded as the Phase 3 blueprint; capabilities that plugins already handle well stay out.

## Decision

Option 3. Add `jr-cache`, `jr-audit`, `jr-provenance` and `jr-identity` as opt-in components,
in that order, after the Phase 1 core. Add OpenTelemetry export to `jr-common` now. Native
pipelines, RBAC/SSO, a state database and a new plugin model are only built inside the optional
Phase 3, and only after its go/no-go ADR.

## Consequences

- Four new component designs and a "native features" roadmap track.
- Each new component follows the same rules: off by default, adapter on a public extension
  point, golden-corpus and upstream tests, a security review before beta.
- `jr-identity` handles credentials, so its threat model must be added to
  [Security](../08-security.md) and reviewed before any code.
- The Phase 3 blueprint names which Phase 1–2 crate each module grows from, so foundation work is
  reused if Phase 3 happens.

## Revisit when

Phase 0 benchmarks show a planned component isn't worth it, or the Phase 3 go/no-go ADR (M9) is
decided.
