# AGENTS.md: rules for AI coding assistants

This file is for AI assistants (Claude Code, GitHub Copilot, Cursor, Codex, and others) working in
this repository. Humans should read [CONTRIBUTING.md](CONTRIBUTING.md); the rules here are the
same rules, written for an agent. **This file is the single source of truth.** `CLAUDE.md` and
`.github/copilot-instructions.md` only point here.

## 1. What this project is

Jenkins Rust makes Jenkins faster by moving I/O- and data-heavy **subsystems** of the controller
into Rust services, connected through Jenkins **extension points** by thin Java adapter plugins.
It is **not** a rewrite of Jenkins in Rust. Read, in order:

1. [README.md](README.md)
2. [docs/01-vision-and-constraints.md](docs/01-vision-and-constraints.md): why not a rewrite
3. [docs/03-architecture.md](docs/03-architecture.md)
4. [docs/10-migration-plan.md](docs/10-migration-plan.md): the zero-functional-change rules

Current status: **foundation built**. In `crates/`: `jr-common`, `jr-storage`, `jr-proto` and the
`jr-logd`, `jr-artifacts`, `jr-fingerprints` and `jr-events` services, and the `jr-jenkinsfile`
checker (Phase 2, milestones 1 and 2), and the `jr-history` index service (Phase 2, milestone 1). In `java-adapters/`: the
`jr-common-adapter` library and the `jr-logd`, `jr-artifacts`, `jr-fingerprints` and `jr-events` adapters. The Phase 0 tools
are in `bench/`. Other planned crates don't exist yet: don't create
them unless the task asks for that component, and follow the build order in [docs/12-rust-guidelines.md §12.3](docs/12-rust-guidelines.md#123-build-order-main-things-first).

## 2. Non-negotiable rules

1. **No functional change to Jenkins when a feature is off.** With any component disabled,
   Jenkins must behave exactly like stock. With it on, only the differences documented for that
   component are allowed. See [migration plan §10.1](docs/10-migration-plan.md#101-what-no-functional-change-means).
2. **Never break plugins.** Only use public Jenkins extension points. Never rely on Jenkins
   internals (`@Restricted(NoExternalUse.class)`, private fields, reflection) in adapters.
3. **Jenkins decides permissions.** Rust services never make access decisions. Adapters check
   Jenkins permissions and issue scoped, short-lived tokens. See [docs/08-security.md](docs/08-security.md).
4. **Never touch the `jenkins/` submodule's contents.** It is a read-only, pinned pointer to
   `jenkinsci/jenkins`. Read it to check facts. Fixes to Jenkins go upstream, not here.
5. **No silent fallbacks where isolation or data safety is at stake.** For example, a build
   that asked for a microVM must never quietly run on a normal agent.
6. **Don't invent facts.** Every claim about upstream Jenkins (class, method, file, behaviour)
   must be checked in `jenkins/` or a linked upstream source. If you can't check it, write that
   it is unverified. Every performance number must come from a benchmark report; otherwise label it an estimate.
7. **No secrets.** Never add credentials, tokens, private URLs, or real hostnames to code, tests,
   docs, or fixtures. Never read or print `.env`, `*.pem`, or `*.key` files.
8. **Never read `$JENKINS_HOME/secrets/`** in any service or tool.

## 3. Working style

- **Small, focused changes.** One logical change per pull request. Don't reformat or "tidy"
  unrelated files.
- **Docs move with code.** If behaviour or design changes, update the relevant doc in the same
  change. Architecture decisions get a new ADR in [docs/adr/](docs/adr/) from the
  [template](docs/adr/0000-template.md). Never edit an accepted ADR's decision; supersede it.
- **Match existing structure.** Docs use numbered files (`docs/NN-name.md`), a `Status:` line at
  the top, tables for comparisons, and relative links. Component designs go in `docs/components/`.
- **Plain, precise English.** Short sentences. Define Jenkins terms on first use or link the
  [glossary](docs/glossary.md). Many readers are not native English speakers.
- **Ask, don't guess,** when a task conflicts with the rules above or with an accepted ADR.

## 4. Code rules (for when code exists)

### Rust (`crates/`)

**Read [docs/12-rust-guidelines.md](docs/12-rust-guidelines.md) first.** Its top rules R1–R15
always apply. The most important: byte-exact behaviour, never panic on runtime data, no `unsafe`,
everything bounded, timeouts everywhere, never block the async runtime, validate input at the boundary.

- Stable Rust; `cargo fmt`; `cargo clippy --all-targets -- -D warnings` must be clean.
- `#![forbid(unsafe_code)]` unless the crate truly needs `unsafe`. Every `unsafe` block gets a
  `// SAFETY:` comment and a test.
- No `unwrap()`/`expect()` on runtime data. Use `thiserror` in libraries and `anyhow` in binaries,
  with context on errors.
- Async on `tokio`; never block the runtime (use `spawn_blocking`).
- Every network call has a timeout. Every buffer and queue is bounded.
- Public items have doc comments. New dependencies must pass `cargo deny`; prefer well-maintained,
  widely used crates, and explain any new dependency in the PR.

### Java adapters (`java-adapters/`)

- Standard Jenkins plugin parent POM; support the current Jenkins LTS line.
- Never hold a Jenkins lock (for example the Queue lock) while doing network I/O.
- Every gRPC call has a deadline; failures follow [architecture §3.7](docs/03-architecture.md#37-failure-modes).
- Configuration must work in the UI **and** through Configuration as Code (JCasC).
- No business logic beyond permission checks, mapping, and fallback.

### Protocols (`proto/`)

- Backwards compatible within a major version: add fields, never renumber or remove them.
  `buf lint` and `buf breaking` must pass.

## 5. Tests

- Read [tests/README.md](tests/README.md).
- A bug fix includes a test that fails without the fix.
- If a change touches a Jenkins extension point, update
  [tests/upstream/manifest.toml](tests/upstream/manifest.toml) with the upstream tests that cover it,
  and run `python3 tests/upstream/run_upstream_tests.py --check`.
- Behaviour that users can observe needs a case in [tests/golden/corpus.toml](tests/golden/corpus.toml).
- Tests never call real external services and never need real credentials.
- Use the smallest test tier that fits the change ([§12.5](docs/12-rust-guidelines.md#125-how-much-to-test-and-when)); run the full suite before a pull request, not after every edit.
- Tests accumulate: never delete or weaken a test to make it pass; commit `proptest-regressions/` files ([§12.6](docs/12-rust-guidelines.md#126-test-cases-that-build-up-over-time)).
- **Never claim tests passed unless you ran them.** Report what you ran and its result.

## 6. Commands

| Task | Command |
|---|---|
| Check the environment | `make doctor` |
| Fetch upstream Jenkins (pinned) | `git submodule update --init --depth 1 jenkins` |
| Check upstream test manifest | `python3 tests/upstream/run_upstream_tests.py --check` |
| Show the Maven command for a component's upstream tests | `python3 tests/upstream/run_upstream_tests.py --component <name>` |
| Lint Markdown | `npx --yes markdownlint-cli2 "**/*.md" "#jenkins"` |
| Check links offline | `lychee --offline --include-fragments --exclude-path jenkins "**/*.md"` |
| Build upstream Jenkins | `cd jenkins && mvn -am -pl war,bom -Pquick-build clean install` |
| While coding (tier 0) | `make check CRATE=<crate>` |
| Before a commit (tier 1) | `make quick CRATE=<crate>` |
| Before a pull request (tier 2) | `make test` |
| Run jr-logd locally | `make run-logd` |
| Run jr-artifacts, jr-fingerprints or jr-events locally | `make run-artifacts`, `make run-fingerprints`, `make run-events` |

## 7. Git and pull requests

- Branch from `main`; never push directly to `main`.
- Commit summary: imperative mood, ≤ 72 characters (for example "Add segment index to jr-logd
  design"). Blank line, then a body explaining *what* and *why*.
- Sign off commits (`git commit -s`) for the Developer Certificate of Origin.
- **Don't commit or push unless the human asks.** Show the proposed commit first.
- Fill in the [pull request template](.github/PULL_REQUEST_TEMPLATE.md) honestly; leave a box
  unchecked rather than claiming something that wasn't done.
- Don't update the `jenkins/` submodule pointer unless the task is to move to a newer upstream
  commit. If you do, also update `[meta]` in the upstream test manifest and the version noted in
  [docs/02-jenkins-core-anatomy.md](docs/02-jenkins-core-anatomy.md).

## 8. Responsibility for AI-assisted work

The human who opens a pull request is responsible for every line in it, however it was written.
AI-generated code and text must be reviewed, understood, tested, and licence-compatible (MIT) before
it is submitted. Never paste code from sources with incompatible licences.

## 9. Things not to do

- Don't propose rewriting the Jenkins controller, Queue, UI, Pipeline engine or Remoting in Rust.
  These stay in Java by design ([ADR-0001](docs/adr/0001-incremental-strangler-over-rewrite.md)).
- Don't add a second pipeline language, permission system, state database or plugin model
  inside Jenkins. New capabilities go in as opt-in components on public extension points;
  platform replacements belong to the gated Phase 3 only
  ([ADR-0004](docs/adr/0004-native-feature-scope.md), [gap analysis](docs/14-feature-gap-analysis.md)).
- Don't load Rust into the JVM through JNI or FFM; services run out of process
  ([ADR-0002](docs/adr/0002-out-of-process-grpc-over-jni.md)).
- Don't add a hard dependency on one cloud provider; storage goes through the `object_store` abstraction.
- Don't use the name "Jenkins" in crate, binary, or image names (use the `jr-` prefix), and don't
  suggest the project is official Jenkins.
