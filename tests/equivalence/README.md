# Equivalence scenarios (`jr-diff`)

Planned for Phase 0–1. `jr-diff` runs one scripted workload against two controllers started from the
same `JENKINS_HOME` snapshot (stock vs. component enabled, each in its own microVM) and diffs
HTTP responses, API JSON, console bytes, artifact hashes and CLI output.

Each scenario will be a file here: `<component>-<name>.toml` with the workload steps, the
surfaces to compare, and the reviewed list of normalised volatile fields.

Design: [Migration plan §10.5](../../docs/10-migration-plan.md#105-equivalence-verification).
