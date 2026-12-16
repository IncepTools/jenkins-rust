# Contributing to Jenkins Rust

Thanks for your interest! The project is in its **design phase**, so the most valuable
contributions right now are reviews of the design, benchmark data, and research into upstream
Jenkins. Code contributions start with Phase 0 (the benchmark harness).

The full guide, including local setup, coding standards, and how work moves upstream to Jenkins,
is in **[docs/09-contributing.md](docs/09-contributing.md)**. This page is the short version.

## Ways to help

| You are… | Good first contribution |
|---|---|
| A Jenkins admin | Run the Phase 0 baseline on a large controller and share an anonymised [benchmark report](https://github.com/IncepTools/jenkins-rust/issues/new?template=benchmark_report.yml) |
| A Java / Jenkins plugin developer | Check facts in [Core anatomy](docs/02-jenkins-core-anatomy.md); find plugins that bypass extension points |
| A Rust developer | Pick up `jr-jenkinsfile` lint rules or the `bench/gen` data generator once they open |
| A security person | Review [Security](docs/08-security.md) and the [microVM security model](docs/11-microvm-isolation.md#1110-security-model) |
| Anyone | Fix unclear docs, broken links, or typos |

Look for issues labelled **`good first issue`** and **`help wanted`**.

## Setting up

Follow [docs/13-development-setup.md](docs/13-development-setup.md). In short: `scripts/setup.sh --yes`,
then `make doctor` and `make test`.

## Getting the code

```bash
git clone https://github.com/IncepTools/jenkins-rust.git
cd jenkins-rust

# Optional: fetch the upstream Jenkins source as a pinned, shallow submodule.
# Only needed when you work on code that touches Jenkins internals.
git submodule update --init --depth 1 jenkins
```

`jenkins/` is a **read-only** pointer to [jenkinsci/jenkins](https://github.com/jenkinsci/jenkins).
Never commit changes inside it. Fixes to Jenkins itself go upstream as normal pull requests.

## Workflow

1. **Discuss first.** For anything bigger than a small fix, open an issue (or a
   [design proposal](https://github.com/IncepTools/jenkins-rust/issues/new?template=design_proposal.yml)).
2. **Fork and branch** from `main`. Keep one logical change per pull request.
3. **Write clear commits**: a short imperative summary line (≤ 72 characters), a blank line,
   then *what* and *why*.
4. **Update docs** in the same pull request when behaviour or design changes.
5. **Architecture changes** need an ADR: copy [docs/adr/0000-template.md](docs/adr/0000-template.md).
6. **Performance claims** need a benchmark report (see [Benchmarking](docs/06-benchmarking.md)).
7. **Sign off** your commits (`git commit -s`) to certify the
   [Developer Certificate of Origin](https://developercertificate.org/).
8. Open the pull request and fill in the template. CI must be green.

## Documentation checks

Docs CI runs `markdownlint` and an offline link check. Run them locally before you push:

```bash
npx --yes markdownlint-cli2 "**/*.md" "#jenkins" "#**/node_modules"
lychee --offline --include-fragments "**/*.md"     # https://github.com/lycheeverse/lychee
```

## Code of conduct and security

- Be kind: see [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
- **Never** report security problems in public issues: see [SECURITY.md](SECURITY.md).

## License

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).
