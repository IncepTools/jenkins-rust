<div align="center">

<img src="https://raw.githubusercontent.com/IncepTools/brand/main/logo/mark-1024.png#gh-light-mode-only" alt="" width="76">
<img src="https://raw.githubusercontent.com/IncepTools/brand/main/logo/mark-dark-1024.png#gh-dark-mode-only" alt="" width="76">

</div>

# Jenkins Rust

**Make Jenkins faster and lighter by moving its hottest paths into Rust, without breaking a single existing plugin.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Status: design phase](https://img.shields.io/badge/status-design%20phase-orange.svg)](docs/04-roadmap.md)
[![Docs checks](https://github.com/IncepTools/jenkins-rust/actions/workflows/docs.yml/badge.svg)](https://github.com/IncepTools/jenkins-rust/actions/workflows/docs.yml)
[![Upstream: jenkinsci/jenkins](https://img.shields.io/badge/upstream-jenkinsci%2Fjenkins-d24939.svg)](https://github.com/jenkinsci/jenkins)

> **Status: foundation built.** The Rust workspace has its foundation crates (`jr-common`,
> `jr-storage`) and the core of the first service, `jr-logd` (byte-exact, segmented, compressed
> log storage). The gRPC API, Java adapters, and the Phase 0 benchmark harness come next
> (see [Roadmap](docs/04-roadmap.md) and [build order](docs/12-rust-guidelines.md#123-build-order-main-things-first)).
>
> This is an independent community project. It is not an official Jenkins project and is not
> endorsed by the Jenkins project or the Linux Foundation. "Jenkins" is a trademark of LF
> Charities; see [Naming](#naming).

---

## Table of contents

- [Why this project exists](#why-this-project-exists)
- [The approach in one picture](#the-approach-in-one-picture)
- [What we will and will not do](#what-we-will-and-will-not-do)
- [Components](#components)
- [Roadmap at a glance](#roadmap-at-a-glance)
- [Repository layout](#repository-layout)
- [Getting started](#getting-started)
- [Documentation map](#documentation-map)
- [Contributing](#contributing)
- [Related projects](#related-projects)
- [FAQ](#faq)
- [Naming](#naming)
- [License](#license)

---

## Why this project exists

Large Jenkins controllers have well-known pain points:

| Symptom | Usual root cause |
|---|---|
| Startup takes minutes | Every job's `config.xml` is unmarshalled with XStream at boot |
| Controller needs a huge heap | Build records (`Run` objects) and their actions held in memory |
| History pages are slow | `AbstractLazyLoadRunMap` walks build directories on disk |
| Disk I/O spikes during builds | Console logs and artifacts are streamed through the controller |
| Millions of tiny files in `JENKINS_HOME` | Fingerprints and build records stored as individual XML files |
| Webhook storms stall the UI | Event handling and SCM polling share controller threads and locks |

Rewriting the whole of Jenkins in Rust would not fix these problems cheaply. About 2,000
plugins extend core's Java classes directly, so every plugin still needs a JVM and core's full
Java API. And most of the slowness comes from **storage and data-flow design**, not from Java
itself. See [Vision and constraints](docs/01-vision-and-constraints.md) for the full reasoning.

So this project does something narrower and more useful: it **replaces one subsystem at a
time** with a Rust service, plugged in through extension points Jenkins already has. Every
existing plugin keeps working, and each step can be measured and rolled back.

## The approach in one picture

```
                ┌────────────── Jenkins controller (Java, unchanged) ───────────────┐
  Browser/API ─▶│  Stapler UI  │  Queue  │  Pipeline  │  all existing plugins        │
                │                                                                    │
                │  thin Java adapter plugins (one per Rust service)                  │
                └───────┬──────────────┬──────────────┬──────────────┬──────────────┘
                        │ gRPC         │ gRPC         │ gRPC         │ gRPC/HTTP
                 ┌──────▼─────┐ ┌──────▼──────┐ ┌─────▼──────┐ ┌─────▼───────┐
                 │  jr-logd   │ │ jr-artifacts│ │ jr-history │ │  jr-events  │
                 │ console    │ │ object      │ │ build      │ │ webhook     │
                 │ logs       │ │ storage     │ │ index      │ │ gateway     │
                 └────────────┘ └─────────────┘ └────────────┘ └─────────────┘
                        │              │              │
                   local disk /   S3 / GCS /     SQLite /
                   object store   Azure / FS     PostgreSQL
```

Each Rust service:

- is optional and enabled per controller,
- has a stock-Jenkins fallback, so disabling it restores normal behaviour,
- is paired with a small Java plugin that implements an existing Jenkins extension point,
- must beat a measured Phase 0 baseline before it ships.

## What we will and will not do

**Goals**

- Cut controller heap, startup time, and disk I/O on large installations by measurable amounts.
- Keep 100% compatibility with existing plugins, `JENKINS_HOME`, Jenkinsfiles, and agents.
- Deliver pieces that the Jenkins community can adopt, as plugins and Jenkins Enhancement
  Proposals (JEPs).

**Non-goals (for now)**

- A full Rust replacement of the Jenkins controller. That is the optional Phase 3, only if
  Phases 1 and 2 prove the approach.
- A Rust agent. Remoting sends serialized Java code to agents, so agents stay on the JVM.
- Changing the Jenkins UI or the Pipeline DSL.

## Components

| Component | What it replaces | Jenkins extension point | Doc |
|---|---|---|---|
| `jr-logd` | Console log files on controller disk | Pipeline `LogStorage` (JEP-210), `AnnotatedLargeText` for freestyle | [logd](docs/components/logd.md) |
| `jr-artifacts` (service and adapter built) | Artifact copy through the controller | `jenkins.model.ArtifactManager` (JEP-202) | [artifacts](docs/components/artifacts.md) |
| `jr-fingerprints` (service and adapter built) | One XML file per fingerprint | `jenkins.fingerprints.FingerprintStorage` (JEP-226) | [fingerprints](docs/components/fingerprints.md) |
| `jr-history` | Disk walking for build history | `jenkins.model.lazy.AbstractLazyLoadRunMap` (needs a new JEP) | [history](docs/components/history.md) |
| `jr-events` (service and adapter built) | Webhook handling on controller threads | Webhook endpoints, `jenkins.scm.api.SCMEvent` | [events](docs/components/events.md) |
| `jr-jenkinsfile` (offline checker built) | Slow, controller-side Jenkinsfile validation | Standalone CLI and language server | [jenkinsfile](docs/components/jenkinsfile.md) |
| `jr-microvm-cloud` + `jr-vmm` | Normal build agents, **only when the microVM toggle is on** | `hudson.slaves.Cloud`, `QueueTaskDispatcher`, `JobProperty` (Kata backend first) | [runner toggle](docs/components/microvm-runner.md), [microVM plan](docs/11-microvm-isolation.md) |

**Native features** add opt-in capabilities that Jenkins core leaves to plugins or scripts. They
are additive: off means stock Jenkins ([ADR-0004](docs/adr/0004-native-feature-scope.md)).

| Component | Adds | Jenkins extension point | Doc |
|---|---|---|---|
| `jr-cache` | Content-addressed dependency cache for ephemeral agents | New Pipeline step; `SimpleBuildWrapper` | [cache](docs/components/cache.md) |
| `jr-audit` | Tamper-evident, hash-chained audit trail | `SecurityListener`, `SaveableListener`, `RunListener`, `ItemListener` | [audit](docs/components/audit.md) |
| `jr-provenance` | Signed SLSA provenance per build | `RunListener`, artifact digests | [provenance](docs/components/provenance.md) |
| `jr-identity` | Short-lived OIDC workload identity; opt-in secret redaction | Credentials API; `ConsoleLogFilter` | [identity](docs/components/identity.md) |

Why these and not a YAML pipeline engine, built-in RBAC or a new plugin model: see the
[feature gap analysis](docs/14-feature-gap-analysis.md).

## Roadmap at a glance

| Phase | Duration (est.) | Output | Exit criterion |
|---|---|---|---|
| **0. Measure** | 2–4 weeks | Benchmark harness, baseline report | Top 5 bottlenecks ranked with numbers |
| **1. Sidecars on existing extension points** | 3–6 months | `jr-logd`, `jr-artifacts`, `jr-fingerprints`, `jr-events` | Each beats baseline; passes PCT/ATH |
| **2. Deeper changes via JEPs** | 6–12 months | `jr-history`, build-record storage, `jr-jenkinsfile`, launcher | JEP accepted; adoption by real users |
| **3. Optional Rust controller** | Open-ended | `jenkins-rs` controller + JVM plugin host | Top 50 plugins pass compatibility tests |

Full details: [Roadmap](docs/04-roadmap.md). How each component moves to Rust with zero
functional change, through shadow → dual-write → primary stages with automatic rollback, is in the
[Migration plan](docs/10-migration-plan.md).

### MicroVM track

In parallel, the project uses **microVMs** (Firecracker, Cloud Hypervisor, Kata Containers) for:

- **Isolated build agents:** a fresh microVM per build, safe Docker-in-build, strong isolation for untrusted PRs. Users switch it on with a **toggle** per job, folder, stage or build; admins can make it required (e.g. fork PRs). Off means stock behaviour.
- **Isolated testing:** every PCT, ATH, A/B equivalence and benchmark run in a clean VM restored from a snapshot.
- **Snapshot-restored test controllers:** a fully loaded large controller in seconds.

See the [microVM plan](docs/11-microvm-isolation.md).

### Native features track

Also in parallel, in this order: OpenTelemetry export → `jr-cache` → `jr-audit` →
`jr-provenance` → `jr-identity`. See [Roadmap §4.6b](docs/04-roadmap.md#46b-native-features-track).

## Repository layout

```
jenkins-rust/
├── README.md                  # this file
├── docs/                      # all design documentation (start at docs/README.md)
│   ├── components/            # one design doc per Rust service
│   └── adr/                   # architecture decision records
├── jenkins/                   # git submodule → jenkinsci/jenkins, pinned, read-only
├── tests/                     # upstream test manifest, golden corpus, equivalence + microVM tests
├── .github/                   # issue/PR templates, docs CI, dependabot, Copilot instructions
├── AGENTS.md, CLAUDE.md       # rules for AI coding assistants
├── CONTRIBUTING.md, CODE_OF_CONDUCT.md, SECURITY.md, GOVERNANCE.md, SUPPORT.md, CHANGELOG.md
├── LICENSE                    # MIT
│
├── crates/                    # Rust workspace: jr-common, jr-storage, jr-logd (see crates/README.md)
├── tools/diff/                # jr-diff equivalence checker (see tests/equivalence/README.md)
├── config/                    # example and container service configs
├── scripts/                   # setup.sh, doctor.sh, git hooks
├── docker/, compose.yaml      # service container image and local stack (all four services)
├── .devcontainer/, .vscode/   # ready-made dev environment and editor settings
├── Cargo.toml, Makefile       # workspace + tiered checks (make check / quick / test / ci / nightly)
│
│   ── planned, not yet created ──
├── proto/                     # gRPC contracts shared by Rust services and Java adapters
├── java-adapters/             # one Jenkins plugin (Maven) per Rust service
└── bench/                     # load generators, profiles, baseline reports
```

## Getting started

**Full step-by-step guide (Linux, macOS, WSL2, dev container, Docker):
[docs/13-development-setup.md](docs/13-development-setup.md).**

### Quick start

```bash
git clone https://github.com/IncepTools/jenkins-rust.git && cd jenkins-rust
scripts/setup.sh            # dry run: shows what it will install (user-level, no sudo)
scripts/setup.sh --yes      # installs rustup + toolchain + cargo-deny, enables git hooks
make doctor                 # checks your machine
make test                   # builds and tests everything
make run-logd               # starts jr-logd → curl http://127.0.0.1:7410/healthz
```

No Rust on your machine? Use the dev container (VS Code → "Reopen in Container") or
`docker compose up --build`.

### Prerequisites

| Tool | Version | Used for |
|---|---|---|
| git, C compiler, make | recent | Everything (zstd needs a C compiler) |
| Rust | stable ≥ 1.85, via `rustup` | Rust crates |
| Python | 3.11+ | Upstream test runner |
| JDK + Maven | 21 or 25, Maven 3.9+ | Jenkins and Java adapters (optional at first) |
| Docker | recent | Container image and local stack (optional) |
| KVM | Linux | MicroVM work (optional) |

### 1. Clone, and fetch the upstream Jenkins source

```bash
git clone https://github.com/IncepTools/jenkins-rust.git
cd jenkins-rust
git submodule update --init --depth 1 jenkins   # pinned jenkinsci/jenkins (optional, ~large)
```

`jenkins/` is a **git submodule** pointing to [jenkinsci/jenkins](https://github.com/jenkinsci/jenkins)
at a pinned commit. Every fact in the docs is checked against that commit, and the upstream
tests in [tests/upstream/manifest.toml](tests/upstream/manifest.toml) run from it. It is read-only:
never commit changes inside it.

### 2. Build and run Jenkins from source

```bash
cd jenkins
mvn -am -pl war,bom -Pquick-build clean install   # builds war/target/jenkins.war
mvn -pl war hpi:run                               # dev instance on http://localhost:8080/jenkins
```

These commands come from upstream's `CONTRIBUTING.md`. Read it for debug flags and frontend
options.

### 3. Build and test the Rust workspace

```bash
make check                 # tier 0: compile only (seconds)
make quick CRATE=jr-logd   # tier 1: fmt + clippy + tests of one crate (before each commit)
make test                  # tier 2: everything (before a pull request)
make run-logd              # start jr-logd with config/jr-logd.example.toml; GET /healthz
```

Rules and testing tiers: [docs/12-rust-guidelines.md](docs/12-rust-guidelines.md).

### 4. Check the upstream tests we depend on

```bash
python3 tests/upstream/run_upstream_tests.py --check                  # listed tests exist upstream
python3 tests/upstream/run_upstream_tests.py --component jr-logd      # Maven command to run them
```

See [tests/README.md](tests/README.md).

### 5. Run the Phase 0 benchmark

Not available yet. The method is described in [Benchmarking](docs/06-benchmarking.md).

## Documentation map

Start at [docs/README.md](docs/README.md). The main documents:

1. [Vision and constraints](docs/01-vision-and-constraints.md): why not a full rewrite, and what "compatible" means
2. [Jenkins core anatomy](docs/02-jenkins-core-anatomy.md): the parts of upstream core this project touches
3. [Architecture](docs/03-architecture.md): services, adapters, protocols, deployment, failure modes
4. [Roadmap](docs/04-roadmap.md): phases, deliverables, exit criteria
5. [Component designs](docs/components/): one per Rust service
6. [Benchmarking](docs/06-benchmarking.md): how every performance claim gets proven
7. [Compatibility and testing](docs/07-compatibility-and-testing.md): PCT, ATH, and our own test suites
8. [Security](docs/08-security.md): authentication, permissions, threat model
9. [Contributing](docs/09-contributing.md): dev setup, coding standards, upstream process
10. [Migration plan](docs/10-migration-plan.md): what moves to Rust, the 5-stage migration ladder, equivalence testing, optimisation playbook
11. [MicroVM isolation](docs/11-microvm-isolation.md): microVM build agents, isolated testing, snapshots
12. [Rust guidelines](docs/12-rust-guidelines.md): top rules, workspace structure, build order, testing tiers
13. [Development setup](docs/13-development-setup.md): install, build, run, daily workflow, troubleshooting
14. [Feature gap analysis](docs/14-feature-gap-analysis.md): what Jenkins core lacks, and which track each capability goes in
15. [Project status](docs/15-project-status.md): every module, % done, tests and code coverage
16. [Releases](docs/16-releases.md): versions, what a release publishes, the release checklist
17. [Architecture decisions](docs/adr/)
18. [Glossary](docs/glossary.md)

## Contributing

Contributions are welcome, especially Phase 0 benchmark data from real-world-sized Jenkins
installations (anonymised). Start with [CONTRIBUTING.md](CONTRIBUTING.md); the full guide is
[docs/09-contributing.md](docs/09-contributing.md).

| Topic | File |
|---|---|
| How to contribute | [CONTRIBUTING.md](CONTRIBUTING.md) |
| Code of conduct | [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) |
| Security reports (private) | [SECURITY.md](SECURITY.md) |
| Who decides, and how | [GOVERNANCE.md](GOVERNANCE.md) |
| Getting help | [SUPPORT.md](SUPPORT.md) |
| Changes | [CHANGELOG.md](CHANGELOG.md) |
| Rules for AI coding assistants | [AGENTS.md](AGENTS.md) |

In short:

- Open an issue before a large change.
- Every performance claim needs a benchmark compared against the baseline.
- Any change to an adapter plugin must pass the Plugin Compatibility Tester (PCT).

## Related projects

This project builds on, and links back to, the original Jenkins project and its ecosystem:

| Project | Why it matters here |
|---|---|
| [jenkinsci/jenkins](https://github.com/jenkinsci/jenkins) | Jenkins core: the upstream this project extends (pinned as the `jenkins/` submodule) |
| [jenkinsci/jep](https://github.com/jenkinsci/jep) | Jenkins Enhancement Proposals: how new extension points get into core |
| [jenkinsci/remoting](https://github.com/jenkinsci/remoting) | Agent protocol; stays Java |
| [jenkinsci/workflow-api-plugin](https://github.com/jenkinsci/workflow-api-plugin) | Pipeline `LogStorage` extension point used by `jr-logd` |
| [jenkinsci/artifact-manager-s3-plugin](https://github.com/jenkinsci/artifact-manager-s3-plugin) | Reference `ArtifactManager` implementation |
| [jenkinsci/plugin-compat-tester](https://github.com/jenkinsci/plugin-compat-tester) | Plugin Compatibility Tester (PCT) |
| [jenkinsci/acceptance-test-harness](https://github.com/jenkinsci/acceptance-test-harness) | End-to-end Acceptance Test Harness (ATH) |
| [jenkinsci/kubernetes-plugin](https://github.com/jenkinsci/kubernetes-plugin) | Pod agents; first route to microVM agents via Kata |
| [firecracker-microvm/firecracker](https://github.com/firecracker-microvm/firecracker) | MicroVM monitor (Rust) |
| [cloud-hypervisor/cloud-hypervisor](https://github.com/cloud-hypervisor/cloud-hypervisor) | MicroVM monitor (Rust) |
| [kata-containers/kata-containers](https://github.com/kata-containers/kata-containers) | Kubernetes pods in microVMs |

## FAQ

**Will my plugins break?**
No. Plugins keep running in the normal Java controller. Each Rust service only takes over
storage or I/O behind an extension point that plugins already go through.

**Why not just rewrite Jenkins in Rust?**
Plugins depend on core's Java classes, Stapler URL binding, Jelly views, XStream persistence,
and Java serialization. A Rust core would still need all of that inside a JVM, so you would end
up rebuilding Jenkins in Java. See [ADR-0001](docs/adr/0001-incremental-strangler-over-rewrite.md).

**Why gRPC between Java and Rust instead of JNI?**
A crash or memory bug in a separate process cannot take down the controller, and the two
sides can be upgraded independently. See [ADR-0002](docs/adr/0002-out-of-process-grpc-over-jni.md).

**Will microVM agents change how my jobs run?**
No, unless you turn them on. With the toggle off (the default) the plugin does nothing. With it on,
the build runs on a fresh microVM that matches the job's existing label, and nothing else about the job changes.

**Can I go back to stock Jenkins?**
Yes. Every component has an export path and a disabled mode that restores the default
storage. Rollback is a release requirement.

**Will this be merged into jenkinsci/jenkins?**
The Rust services won't be. The Java adapters are ordinary plugins and can be hosted under
`jenkinsci`. Any new extension points they need go through the JEP process and are
contributed to core in Java.

## Naming

"Jenkins" is a registered trademark. This repository uses the name only to describe what the
software works with. If the project grows, it will follow the
[Jenkins trademark guidelines](https://www.jenkins.io/project/trademark/) and pick its own
name for any distributed product. Rust crates use the `jr-` prefix and do not use "jenkins" in
their names.

## License

[MIT](LICENSE), the same licence as Jenkins core and most Jenkins plugins, which makes upstream
adoption easy. The `jenkins/` submodule is upstream Jenkins under its own MIT licence.

---

<div align="center">

<a href="https://github.com/DataDack">
<img src="https://raw.githubusercontent.com/IncepTools/brand/main/sponsor/sponsored-by-datadack-900.png#gh-light-mode-only" alt="Sponsored by DataDack" height="56">
<img src="https://raw.githubusercontent.com/IncepTools/brand/main/sponsor/sponsored-by-datadack-dark-900.png#gh-dark-mode-only" alt="Sponsored by DataDack" height="56">
</a>

<sub>

An <a href="https://github.com/IncepTools">IncepTools</a> project &middot; <a href="https://www.datadack.com">datadack.com</a> &middot; <a href="https://github.com/DataDack">github.com/DataDack</a>

</sub>
</div>
