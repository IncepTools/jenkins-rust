# Tests

How this project proves it changes nothing except speed. The method is in
[Compatibility and testing](../docs/07-compatibility-and-testing.md) and
[Migration plan §10.5](../docs/10-migration-plan.md#105-equivalence-verification).

| Folder | What | Status |
|---|---|---|
| [`upstream/`](upstream/) | **Upstream Jenkins tests we re-run** for each component: a manifest pointing into the pinned `jenkins/` submodule, plus a runner | Ready: `--check` runs in CI |
| [`golden/`](golden/) | **Golden corpus:** edge-case jobs whose output must be identical with and without each component | Jobs for 9 of 15 cases in [`golden/jobs/`](golden/jobs/); the rest are listed as not covered in [`equivalence/`](equivalence/README.md#coverage-of-the-golden-corpus) |
| [`equivalence/`](equivalence/) | **`jr-diff` scenarios:** same workload against stock and migrated controllers, results diffed | 12 scenarios; `make equivalence` runs them on two local controllers. All 12 equal; results in [`equivalence/`](equivalence/README.md#results-2026-12-20) |
| [`jenkinsfile/`](jenkinsfile/) | **`jr-jenkinsfile` versus the controller's Declarative validator:** `compare.py` runs both over a corpus and records the controller's verdicts | `make jenkinsfile-validate`; 35 of 35 corpus files agree ([results](../docs/components/jenkinsfile.md#comparison-with-the-controllers-validator)) |
| [`microvm/`](microvm/) | **MicroVM runner toggle tests** and isolation checks, run in fresh VMs | Planned (Phase 1) |

Unit and integration tests for Rust crates and Java adapters will live next to their code
(`crates/*/tests`, `java-adapters/*/src/test`).

## Re-running upstream Jenkins tests

We don't copy upstream tests. Copies would drift out of date and duplicate MIT-licensed code
with no benefit. Instead we **re-run** them from the pinned submodule:

```bash
git submodule update --init --depth 1 jenkins
python3 tests/upstream/run_upstream_tests.py --check                    # all listed tests exist?
python3 tests/upstream/run_upstream_tests.py --list
python3 tests/upstream/run_upstream_tests.py --component jr-logd        # print Maven command
python3 tests/upstream/run_upstream_tests.py --component jr-logd --run  # run on stock Jenkins
```

Each component goes through three steps:

1. **Baseline:** the listed tests pass on stock Jenkins at the pinned commit.
2. **With adapter installed but off:** they still pass, which proves that installing the plugin changes nothing.
3. **With adapter on:** they still pass. Any test that fails here but passed in step 1 is a compatibility bug.

Plugin-level tests (Plugin Compatibility Tester) and end-to-end tests (Acceptance Test Harness)
are added the same way, from `jenkinsci/plugin-compat-tester` and
`jenkinsci/acceptance-test-harness`.

## Rules for tests in this repository

- A bug fix comes with a test that fails before the fix.
- Tests never contact real external services. Use containers (MinIO, PostgreSQL) or fakes.
- Tests never need real credentials. Use generated, throwaway keys.
- Volatile values (timestamps, durations, crumbs) are normalised only through a reviewed list, never ad hoc.
- Flaky tests are fixed or quarantined with an issue link within one week.
