# ADR-0001: Replace subsystems incrementally instead of rewriting the controller

- **Status:** Accepted
- **Date:** 2026-12-16

## Context

The original goal was "Jenkins core rewritten in Rust, running all existing plugins." Facts
from upstream (see [Core anatomy](../02-jenkins-core-anatomy.md)):

- Plugins extend and call core Java classes directly; core has ~136 extension point types and
  479 `@Extension` registrations, and plugins also use non-API internals.
- The UI is Stapler URL-to-object binding plus Jelly/Groovy views over Java objects.
- `JENKINS_HOME` is XStream XML tied to Java class and field names.
- Remoting and Pipeline (`workflow-cps`) depend on Java serialization.
- The main performance problems are storage and data-flow design, not JVM speed.

## Options considered

1. **Full rewrite in Rust, embedding a JVM for plugins.** The JVM side would have to
   re-implement nearly all of core's Java API with identical behaviour, which amounts to
   a second Jenkins core. Years of work before users get any benefit; high risk.
2. **Clean-room Rust CI server with partial plugin support.** A new product, not Jenkins; drops
   the plugin ecosystem that is Jenkins' main value.
3. **Incremental replacement ("strangler fig"):** move I/O- and data-heavy subsystems into
   Rust services behind existing or new extension points, keeping the Java controller as
   plugin host. Value in months; each step measurable and reversible.

## Decision

Option 3. A standalone controller (option 1 or 2) stays a possible Phase 3, only after an
explicit go/no-go ADR backed by Phase 1–2 results.

## Consequences

- The Java controller remains. Rust gains are limited to what passes through extension points.
- Some bottlenecks (build-record storage, freestyle logs) need upstream JEPs and Java core PRs.
- The project can deliver and be adopted one piece at a time.

## Revisit when

Phase 2 is complete, or upstream makes a decision that opens or closes extension points this
plan depends on.
