## What and why

<!-- What does this change, and why? Link the issue: "Closes #123". -->

## Type

- [ ] Docs / design
- [ ] ADR (new or superseding)
- [ ] Tests / tooling
- [ ] Rust service
- [ ] Java adapter
- [ ] CI / repo setup

## Checklist

- [ ] One logical change; commits have clear messages and are signed off (`git commit -s`)
- [ ] Docs updated in this PR where behaviour or design changed
- [ ] No functional change to Jenkins when the feature is off (or explained below)
- [ ] Tests added or updated; upstream test manifest (`tests/upstream/manifest.toml`) updated if new extension points are touched
- [ ] Performance claims backed by a report in `bench/reports/` (or N/A)
- [ ] Security impact considered (permissions, tokens, secrets, isolation), or N/A
- [ ] No changes inside the `jenkins/` submodule other than a deliberate pointer update

## Compatibility and rollback

<!-- Effect on plugins, JENKINS_HOME, APIs. How to roll back. Write "N/A" for docs-only changes. -->
