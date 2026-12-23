# 4. Roadmap

Status: **Draft** · All durations are estimates for 1–3 part-time contributors.

## 4.1 Phases at a glance

```
Phase 0: Measure            ██████ (2–4 weeks)
Phase 1: Sidecars                  ████████████████████████ (3–6 months)
Phase 2: JEP-level changes                                  ████████████████████████████████ (6–12 months)
Phase 3: Rust controller (optional)                                                         ··········· (open-ended)

Parallel tracks:
MicroVM track (§4.6a)              ··········████████████████████████████████
Native features track (§4.6b)                    ··········████████████████████████████████
```

Each phase has an **exit gate**. The next phase starts only when the gate is met. If Phase 0
shows that the planned components wouldn't help, the plan changes. That is the purpose of measuring first.

---

## 4.2 Phase 0: Measure (2–4 weeks)

**Goal:** know exactly where a large Jenkins controller spends its time, memory, and I/O.

### Deliverables

| # | Deliverable | Details |
|---|---|---|
| 0.1 | Repo skeleton | `.gitignore`, license, `bench/` folder, CI that builds the docs |
| 0.2 | Data generator | Creates a `JENKINS_HOME` with configurable jobs, folders, builds, log sizes, artifacts, fingerprints (see [Benchmarking](06-benchmarking.md)) |
| 0.3 | Plugin set | A pinned `plugins.txt` with the ~100 most-installed plugins, installed with `jenkins-plugin-manager` |
| 0.4 | Load driver | Triggers builds, hits UI and API pages, sends webhooks at a set rate |
| 0.5 | Profiling runs | JFR + async-profiler (CPU, alloc, lock, wall) for each scenario |
| 0.6 | Baseline report | `bench/reports/baseline-<jenkins-version>.md`: numbers, flame graphs, top 5 bottlenecks |

**Status (2026-12-21):**

| # | Status |
|---|---|
| 0.1 | Done: `bench/` with README, report template |
| 0.2 | Done: `jr-bench-gen` ([bench/README](https://github.com/IncepTools/jenkins-rust/blob/main/bench/README.md)); no multibranch jobs, actions limited to causes |
| 0.3 | Done: `bench/plugins.txt` holds the top 100 by install count (Jenkins Statistics snapshot 2026-03-01), versions pinned |
| 0.4 | Done: `jr-bench-driver` (builds, pages, signed webhooks); k6 is not scripted |
| 0.5, 0.6 | Done for size S: stock Jenkins 2.595, B1–B7, 5 runs each, JFR and async-profiler ([report](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md)). Not run: sizes M and L, B8, the LTS line (the pinned plugins need 2.589 or later), JDK 25 |

### Exit gate

- The baseline report exists and the runs are reproducible (re-running is within ±10%).
- Each Phase 1 component is either confirmed by the data or dropped.

---

## 4.3 Phase 1: Sidecars on existing extension points (3–6 months)

**Goal:** first real gains, with no change to Jenkins core.

Recommended order: largest expected gain and lowest risk first.

| Order | Component | Extension point | Why this order |
|---|---|---|---|
| 1 | [`jr-logd`](components/logd.md) | Pipeline `LogStorage` (JEP-210) | Logs are usually the biggest I/O cost; well-defined API; existing reference implementations to compare against |
| 2 | [`jr-artifacts`](components/artifacts.md) | `ArtifactManagerFactory` (JEP-202) | Large bytes off the controller; reference plugin `artifact-manager-s3` exists |
| 3 | [`jr-fingerprints`](components/fingerprints.md) | `FingerprintStorage` (JEP-226) | Small, clear API; removes many tiny files |
| 4 | [`jr-events`](components/events.md) | Webhook endpoints, `SCMEvent` | Protects the controller from webhook storms |

Shared work, done before or alongside item 1:

- `jr-common`, `jr-proto`, `jr-storage` crates
- `jr-common-adapter` plugin: gRPC channel, health checks, admin monitor, JCasC
- CI: `cargo fmt`, `clippy -D warnings`, `cargo test`, `cargo deny`, `buf lint` and `buf breaking`, Maven `verify` for adapters
- A test controller in Docker Compose with each service enabled

### Definition of done (per component)

- [ ] Beats its baseline on the target metric, with the benchmark report committed
- [ ] PCT run against the plugin set is green, or every failure is shown to also fail on stock Jenkins
- [ ] Relevant ATH tests pass
- [ ] Import, export, and disable-and-roll-back tested
- [ ] Failure modes from [Architecture §3.7](03-architecture.md#37-failure-modes) tested
- [ ] Security review against [Security](08-security.md) done
- [ ] User docs: install, configure (UI + JCasC), operate, troubleshoot

### Exit gate

- At least two components are done and in use on at least one real (non-test) controller.
- Community feedback collected on community.jenkins.io.

---

## 4.4 Phase 2: Changes that need a JEP (6–12 months)

**Goal:** fix the bottlenecks that no current extension point reaches.

| Item | Needs | Notes |
|---|---|---|
| Pluggable build-record storage | JEP + core PR (Java) | Generalises `AbstractLazyLoadRunMap` loading so `build.xml` can live in a database. Biggest heap and startup win, and the hardest to get accepted |
| [`jr-history`](components/history.md) | The above, or a read-only index first | Can start as a read-only index that speeds up history and search pages without changing storage |
| Freestyle log storage | JEP + core PR | Extends `LogStorage`-style pluggability to `Run.getLogText()` for non-Pipeline jobs |
| [`jr-jenkinsfile`](components/jenkinsfile.md) | Nothing from upstream | Standalone CLI and LSP; can start any time, good for new contributors |
| Rust launcher | Nothing from upstream | Fast supervisor for `jenkins.war`: health checks, restarts, warm-up |

### JEP process

1. Discuss in the Platform SIG and on community.jenkins.io.
2. Write a draft JEP in `jenkinsci/jep` with motivation, specification, compatibility, and reference implementation.
3. Build the reference implementation **in Java** as a core PR, with a default implementation identical to today's behaviour.
4. Point to the Rust service as one consumer, not the only one.

### Exit gate

- Build-record storage JEP accepted (or rejected, with the decision recorded in an ADR).
- At least one Phase 2 item released.

---

## 4.5 Phase 3: Standalone Rust controller (optional)

Start only if Phases 1–2 show clear demand and the project has enough contributors.

**Sketch:**

- `jenkins-rs` controller in Rust: queue, scheduler, storage, REST API, and a new UI.
- **JVM plugin host:** a separate Java process that provides a reduced `hudson.*` / `jenkins.*`
  API, backed by the Rust controller over gRPC. It does not embed the JVM in Rust (see [ADR-0002](adr/0002-out-of-process-grpc-over-jni.md)).
- Pipeline: run `workflow-cps` inside the plugin host at first; any native engine comes later.
- Agents: Remoting stays the agent protocol, served by the plugin host.
- `JENKINS_HOME` import and export.

**Compatibility target:** measured, not promised. Start with the top 50 plugins by install
count, then 200. Publish a compatibility table generated by PCT. Expect a long tail of plugins
that never work.

**Main risks:** API surface size, Stapler/Jelly UI coverage, contributor time. Only start
with an explicit go/no-go ADR.

**Blueprint:** if Phase 3 starts, it is built from the modules in
[Feature gap analysis §14.4](14-feature-gap-analysis.md#144-native-track-blueprint-phase-3)
(typed YAML pipelines with a DAG engine, PostgreSQL state, SSO and policy RBAC, OCI and Wasm
extensions, a single `server`/`worker`/`lint` binary). Each module grows from a Phase 1–2 crate.

---

## 4.6 Milestone checklist

| Milestone | Phase | Target (estimate) |
|---|---|---|
| M0: docs and repo skeleton | 0 | Week 1 |
| M1: baseline report published | 0 | Week 4 |
| M2: `jr-common`, proto, CI | 1 | Month 2 |
| M3: `jr-logd` beta | 1 | Month 3 |
| M4: `jr-artifacts` beta | 1 | Month 4 |
| M5: `jr-fingerprints` + `jr-events` beta | 1 | Month 6 |
| M6: build-record storage JEP draft | 2 | Month 7 |
| M7: `jr-jenkinsfile` 0.1 | 2 | Month 8 |
| M8: `jr-history` read-only index | 2 | Month 10 |
| M9: Phase 3 go/no-go ADR | 3 | Month 12 |

The stage-by-stage migration of each component (shadow → dual-write → Rust primary → Rust only)
is in the [Migration plan](10-migration-plan.md#108-mapping-to-the-roadmap).
For `jr-logd` and `jr-artifacts`, Stage 4 needs agents to write to the services directly; it
has its own milestones, S4-M0 to S4-M6, within M6–M8
([migration plan, stage 4](10-migration-plan.md#stage-4-agent-direct-writes-planned)).

## 4.6a MicroVM track (runs in parallel)

| Milestone | Phase | Deliverable |
|---|---|---|
| V0 | 0 | `tools/vmtest`: Firecracker-based isolated test and benchmark runner |
| V1 | 1 | MicroVM runner toggle (T1–T3) with the Kata Containers backend; see [design](components/microvm-runner.md) |
| V2 | 1 | Snapshot-restored test controllers in nightly CI |
| V3 | 2 (conditional) | Native `jr-vmm` + `jr-microvm-cloud` plugin |

Details: [MicroVM isolation](11-microvm-isolation.md#1111-plan-and-milestones).

## 4.6b Native features track

Capabilities that Jenkins core leaves to plugins, added as **opt-in** components on public
extension points ([ADR-0004](adr/0004-native-feature-scope.md),
[gap analysis](14-feature-gap-analysis.md)). Ordered by value, reuse and risk: cheap and additive
first, security-critical last.

| Order | Milestone | Starts after | Deliverable | Design |
|---|---|---|---|---|
| 1 | N1 | M2 | OpenTelemetry traces exported from every service (`jr-common`), joined with the Jenkins OpenTelemetry plugin's traces. **Status:** export and `traceparent` propagation done in `jr-common` and used by `jr-logd`; the adapter sends `traceparent` (from the Jenkins OpenTelemetry plugin's root span) on the calls for running builds; health probes and finished-build reads carry no trace context | [Architecture §3.9](03-architecture.md#39-observability) |
| 2 | N2 | M4 (`jr-artifacts` beta) | `jr-cache` beta: `jrCache` Pipeline step, content-addressed chunks shared with artifacts | [cache](components/cache.md) |
| 3 | N3 | M3 | `jr-audit` beta: hash-chained audit log from core listeners, admin query page | [audit](components/audit.md) |
| 4 | N4 | M5 + N3 | `jr-provenance` beta: signed SLSA provenance per opted-in build | [provenance](components/provenance.md) |
| 5 | N5 | Threat model reviewed | `jr-identity` beta: OIDC workload identity tokens; opt-in streaming redaction in `jr-logd` | [identity](components/identity.md) |

**Why this order:**

1. **Telemetry first.** It's tiny and every later component needs it to prove its benefit.
2. **Cache next.** It gives the biggest wall-clock gain for ephemeral and microVM agents and reuses
   `jr-storage` and `jr-artifacts`.
3. **Audit before provenance and identity.** Both of those must write audit records.
4. **Identity last.** It handles credentials, so it waits for a reviewed threat model.

Every native-feature component meets the same Phase 1 definition of done (§4.3): off by default,
stock behaviour when off, golden-corpus cases, upstream tests listed, security checklist passed.

## 4.7 Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Phase 0 shows planned components wouldn't help much | Medium | High | That's why Phase 0 comes first; re-plan from data |
| Upstream rejects new extension points | Medium | High | Phase 1 needs no core changes; keep JEPs small, with Java default implementations |
| Native-features track pulls effort away from the Phase 1 core | Medium | Medium | N2–N5 start only after their listed milestones; N1 is the only item in parallel with Phase 1 |
| Scope creep toward a full CI/CD rewrite | Medium | High | [ADR-0004](adr/0004-native-feature-scope.md): platform replacements only inside the gated Phase 3 |
| Upstream adds a similar feature | Low–Medium | Medium | Watch JEPs and SIG notes; contribute to theirs instead |
| Adapter bugs break builds | Medium | High | Fallbacks, opt-in, PCT/ATH, canary on test controllers |
| Agent-direct writes give less than planned: agents cannot reach the services, or operators keep durable-task watch mode off | Medium | High | Fallback through the controller with counters that show the share; S4-M0 measures B3 with watch mode and surveys agent reachability before the build-out ([ADR-0007](adr/0007-agent-direct-writes.md)) |
| Operating extra services is a burden for admins | Medium | Medium | Single binaries, Helm chart, good health reporting |
| Contributor time runs out | High | Medium | Small independent components; each one useful on its own |
| Trademark or naming issues | Low | Medium | Follow trademark guidelines; neutral `jr-` names |
