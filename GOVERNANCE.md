# Governance

## Roles

| Role | Who | Can |
|---|---|---|
| **Contributor** | Anyone who opens an issue, review, or pull request | Propose changes, review, discuss |
| **Committer** | Contributors with a record of good reviews and merged work | Triage issues, approve pull requests |
| **Maintainer** | Listed below | Merge, release, manage repository settings, decide when consensus fails |

Committers are nominated by a maintainer and accepted by lazy consensus of the maintainers
(no objection within 7 days).

## Maintainers

| Name | GitHub | Areas |
|---|---|---|
| _To be filled in before the first public announcement_ | | |

## How decisions are made

1. **Small changes** (docs, fixes, tests): one approving review from a committer or maintainer.
2. **Design changes**: an issue or design proposal, then an **ADR** in [docs/adr/](docs/adr/).
   Accepted by lazy consensus after at least **7 days** open for comment.
3. **Phase gates** in the [Roadmap](docs/04-roadmap.md) (e.g. Phase 3 go/no-go) need an ADR and
   explicit approval from a majority of maintainers.
4. **Changes proposed to upstream Jenkins** follow the Jenkins project's own process (JEPs,
   SIGs, maintainers of the target repository). This project's approval doesn't replace theirs.

## Relationship to the Jenkins project

Jenkins Rust is an **independent** project. It is not part of, endorsed by, or governed by the
Jenkins project or the Linux Foundation. Java adapter plugins may be moved to the `jenkinsci`
organisation, where they follow Jenkins governance, maintainers, and security processes.

## Changes to this document

Changes to governance follow rule 2 (ADR-style review, 7 days) and need maintainer majority approval.
