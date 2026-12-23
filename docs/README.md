---
hide:
  - navigation
---

# Jenkins Rust

**Make Jenkins faster and lighter by moving its hottest paths into Rust, without
breaking a single existing plugin.**

Around 2,000 plugins extend Jenkins core's Java classes directly, so a full
rewrite is not on the table. Most of the slowness is not Java anyway — it is
storage and data-flow design. So this project replaces **one subsystem at a
time** with a Rust service, plugged in through extension points Jenkins already
has. Every plugin keeps working, and every step can be measured and rolled back.

[Vision and constraints :material-arrow-right:](01-vision-and-constraints.md){ .md-button .md-button--primary }
[Project status](15-project-status.md){ .md-button }

!!! info "Design first, code second"
    Nothing described here is built yet unless a document says otherwise.
    [Project status](15-project-status.md) is the authority on what exists.

    This is an independent community project. It is not an official Jenkins
    project and is not endorsed by the Jenkins project or the Linux Foundation.
    "Jenkins" is a trademark of LF Charities.

---

<!-- markdownlint-disable MD030 -- Material grid cards require three spaces after the list marker to align card bodies. -->
<div class="grid cards" markdown>

-   :material-help-circle: **Why this exists**

    ---

    Why not a rewrite, what "compatible" means, and where the time actually goes.

    [:material-arrow-right: Vision and constraints](01-vision-and-constraints.md)

-   :material-sitemap: **Architecture**

    ---

    How Rust services and Java adapters fit together across the process boundary.

    [:material-arrow-right: Architecture](03-architecture.md)

-   :material-cube-outline: **Components**

    ---

    The design of each `jr-*` service, from `jr-logd` outwards.

    [:material-arrow-right: All components](components/README.md)

-   :material-book-open-variant: **User guide**

    ---

    Install, configure, operate and troubleshoot the four Phase 1 components.

    [:material-arrow-right: Operator guide](user-guide/README.md)

-   :material-map-marker-path: **Roadmap**

    ---

    What gets built, in which order, and how a phase is known to be done.

    [:material-arrow-right: Roadmap](04-roadmap.md) · [Status](15-project-status.md)

-   :material-file-document-edit: **Decisions**

    ---

    The significant choices, the reasoning, and what was traded away.

    [:material-arrow-right: Architecture decisions](adr/README.md)

-   :material-hammer-wrench: **Contributing**

    ---

    Dev setup, Rust guidelines, and the upstream JEP process.

    [:material-arrow-right: Development setup](13-development-setup.md)

</div>
<!-- markdownlint-enable MD030 -->

---

## Reading order

| # | Document | Read it when you want to know… |
|---|---|---|
| 1 | [Vision and constraints](01-vision-and-constraints.md) | why this project does not rewrite all of Jenkins, and what "compatible" means |
| 2 | [Jenkins core anatomy](02-jenkins-core-anatomy.md) | how upstream core is built and which parts we touch |
| 3 | [Architecture](03-architecture.md) | how Rust services and Java adapters fit together |
| 4 | [Roadmap](04-roadmap.md) | what gets built, in which order, and how we know a phase is done |
| 5 | [Components](components/README.md) | the design of each Rust service |
| – | [Operator guide](user-guide/README.md) | how to install, configure, run and troubleshoot `jr-logd`, `jr-artifacts`, `jr-fingerprints` and `jr-events` |
| 6 | [Benchmarking](06-benchmarking.md) | how performance is measured and compared |
| 7 | [Compatibility and testing](07-compatibility-and-testing.md) | how we prove nothing breaks |
| 8 | [Security](08-security.md) | authentication, permissions, threat model |
| 9 | [Contributing](09-contributing.md) | dev setup, standards, and the upstream (JEP) process |
| 10 | [Migration plan](10-migration-plan.md) | exactly how each subsystem moves to Rust with zero functional change |
| 11 | [MicroVM isolation](11-microvm-isolation.md) | microVM build agents, isolated testing, snapshot use cases |
| 12 | [Rust guidelines](12-rust-guidelines.md) | the top rules for Rust code, workspace structure, build order, testing tiers |
| 13 | [Development setup](13-development-setup.md) | how to install, build, run and work on the project |
| 14 | [Feature gap analysis](14-feature-gap-analysis.md) | what Jenkins core lacks, what we add as opt-in components, and what waits for Phase 3 |
| 15 | [Project status](15-project-status.md) | how far the migration has got: every module, % done, tests and coverage |
| 16 | [Releases](16-releases.md) | versions, the release workflow, what a release publishes and the release checklist |
| – | [Architecture decisions](adr/README.md) | why key choices were made |
| – | [Glossary](glossary.md) | Jenkins and project terms |

## Component designs

| Service | Phase | Doc |
|---|---|---|
| `jr-logd`: console log storage and streaming | 1 | [logd.md](components/logd.md) |
| `jr-artifacts`: artifact storage | 1 | [artifacts.md](components/artifacts.md) |
| `jr-fingerprints`: fingerprint storage | 1 | [fingerprints.md](components/fingerprints.md) |
| `jr-events`: webhook gateway | 1 | [events.md](components/events.md) |
| `jr-history`: build history index | 2 | [history.md](components/history.md) |
| `jr-jenkinsfile`: Jenkinsfile parser, linter and language server | 2 | [jenkinsfile.md](components/jenkinsfile.md) |
| `jr-microvm-cloud`: microVM runner toggle | 1–2 | [microvm-runner.md](components/microvm-runner.md) |
| `jr-cache`: content-addressed dependency cache | 1.5 | [cache.md](components/cache.md) |
| `jr-audit`: tamper-evident audit trail | 1.5 | [audit.md](components/audit.md) |
| `jr-provenance`: SLSA provenance and signing | 2 | [provenance.md](components/provenance.md) |
| `jr-identity`: workload identity and secret redaction | 2 | [identity.md](components/identity.md) |

## Conventions for these docs

- **Facts about upstream Jenkins** name the class or file they come from, so they can be
  checked against the `jenkins/` reference checkout. Upstream changes over time, so re-check
  before relying on one. The numbers here were taken from Jenkins `2.596-SNAPSHOT` (December 2026).
- **Estimates** (durations, expected gains) are labelled as estimates. They become facts only
  after a benchmark in [Benchmarking](06-benchmarking.md) confirms them.
- **Status tags** at the top of each document: `Draft`, `Proposed`, `Accepted`, `Implemented`,
  or `Superseded`.
- A decision that changes the architecture gets a new ADR in [adr/](adr/README.md). Existing ADRs are
  never rewritten; a new ADR supersedes the old one.
