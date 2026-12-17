# 9. Contributing

Status: **Draft**

Thank you for helping. This page covers local setup, coding standards, the pull request process,
and how work moves upstream to the Jenkins project.

## 9.1 Good first contributions

| Area | Example task | Skills |
|---|---|---|
| Phase 0 data | Run the baseline on your hardware and send the report | Jenkins admin |
| `bench/gen` | Add realistic build actions to the data generator | Java or Rust |
| `jr-jenkinsfile` | Add a lint rule with tests and docs | Rust |
| Docs | Check a fact in [Core anatomy](02-jenkins-core-anatomy.md) against current upstream | Reading Java |
| Compatibility | Find plugins that bypass an extension point and add them to the known-gap register | Reading Java |

## 9.2 Local setup

The complete guide is [Development setup](13-development-setup.md). Summary:

```bash
# Tools
rustup toolchain install stable --component clippy rustfmt
cargo install cargo-deny cargo-nextest
# JDK 21 (Temurin) and Maven 3.9+ for Jenkins and adapters
# Docker for MinIO / PostgreSQL / test controllers

# Upstream reference: pinned git submodule (read-only)
git submodule update --init --depth 1 jenkins
cd jenkins && mvn -am -pl war,bom -Pquick-build clean install
```

Once code exists, the usual loop will be:

```bash
cargo fmt --all && cargo clippy --all-targets -- -D warnings && cargo nextest run
mvn -f java-adapters/pom.xml verify
docker compose -f bench/compose.yml up        # Jenkins + services for manual testing
```

## 9.3 Coding standards

**Rust**

- `rustfmt` defaults; `clippy -D warnings` in CI.
- No `unsafe` without a comment explaining why and a test; `#![forbid(unsafe_code)]` in crates that don't need it.
- No `unwrap()`/`expect()` on runtime data in services; errors use `thiserror` and carry context.
- Every public item documented; every service has a `README.md` with config reference.
- Async code never blocks the runtime; blocking work goes to `spawn_blocking`.

**Java (adapters)**

- Follow the Jenkins plugin conventions: `plugin` parent POM, SpotBugs, Spotless, JCasC support.
- Never hold a Jenkins lock while doing network I/O.
- Every gRPC call has a deadline.

**Protos**

- `buf lint` and `buf breaking` must pass. Field numbers are never reused.

## 9.4 Pull requests

1. Open an issue first for anything larger than a small fix.
2. Branch from `main`. One logical change per PR.
3. Include tests. Include a benchmark report for performance changes ([Benchmarking](06-benchmarking.md)).
4. Update the docs in the same PR when behaviour or design changes.
5. Architecture changes need an ADR in `docs/adr/` (copy the [template](adr/0000-template.md)).
6. Use clear commit messages: imperative summary ≤ 72 characters ("Add segment index to jr-logd"), a blank line, then what and why. Sign off with `git commit -s`.

## 9.5 Working with upstream Jenkins

| What | Where it goes | Process |
|---|---|---|
| Rust services | This repository | Our PR process |
| Java adapter plugins | `jenkinsci/<name>-plugin` once stable | [Plugin hosting request](https://www.jenkins.io/doc/developer/publishing/requesting-hosting/) |
| New core extension points | `jenkinsci/jenkins` | JEP in `jenkinsci/jep` first, then a core PR in Java |
| Fixes found along the way | The relevant `jenkinsci` repository | Normal upstream PR; credit upstream |

Before proposing anything upstream:

- Read upstream `CONTRIBUTING.md` and the [developer docs](https://www.jenkins.io/doc/developer/).
- Discuss on [community.jenkins.io](https://community.jenkins.io/) and in the Platform SIG.
- Bring benchmark numbers. Data makes a proposal much easier to accept.
- Keep the core change small, generic, and useful without any Rust service.

## 9.6 Code of conduct

This project follows the [Jenkins Code of Conduct](https://www.jenkins.io/project/conduct/); see
[CODE_OF_CONDUCT.md](https://github.com/IncepTools/jenkins-rust/blob/main/CODE_OF_CONDUCT.md).

## 9.7 AI-assisted contributions

AI tools are welcome. Their rules are in [AGENTS.md](https://github.com/IncepTools/jenkins-rust/blob/main/AGENTS.md). The person opening the pull request
is responsible for every line: reviewed, understood, tested, and licence-compatible.
