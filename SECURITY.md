# Security policy

## Supported versions

The project has no released code yet. Once releases start, the latest minor release of each
component receives security fixes.

| Version | Supported |
|---|---|
| `main` (unreleased design and code) | Reports welcome |

## Reporting a vulnerability

**Please do not open a public issue.**

| What is affected | Where to report |
|---|---|
| This repository: Rust services, tools, docs, microVM tooling | [GitHub private vulnerability reporting](https://github.com/IncepTools/jenkins-rust/security/advisories/new) |
| A Java adapter plugin **hosted under `jenkinsci`** | The Jenkins Security Team, following <https://www.jenkins.io/security/> |
| Jenkins core or any other Jenkins plugin | The Jenkins Security Team, following <https://www.jenkins.io/security/> |

Include: affected component and version (or commit), steps to reproduce, impact, and any
suggested fix.

## What to expect

- Acknowledgement within **5 working days**.
- An initial assessment within **10 working days**.
- Coordinated disclosure: we agree a fix and publication date with you, and credit you unless
  you prefer otherwise.

## Scope notes

- The design's threat model is in [docs/08-security.md](docs/08-security.md) and
  [docs/11-microvm-isolation.md](docs/11-microvm-isolation.md#1110-security-model). Weaknesses in
  the *design* are welcome as private reports too.
- `jenkins/` is a pointer to upstream Jenkins source. Report issues in it to the Jenkins Security Team.
