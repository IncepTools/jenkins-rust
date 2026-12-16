# `jr-provenance`: SLSA provenance and artifact signing

Status: **Draft** · Phase 2 · Native-features order 4 · Decision: [ADR-0004](../adr/0004-native-feature-scope.md)

## Problem

Jenkins records what it built (fingerprints) but doesn't produce a standard, signed statement of
**how** an artifact was built. Supply-chain frameworks (SLSA) and many registries expect an
in-toto provenance attestation. Today teams write custom `cosign` scripts in each Jenkinsfile.

## Extension point

- `hudson.model.listeners.RunListener.onCompleted` (core): when a build that opted in finishes,
  the adapter collects the build facts.
- Artifact digests come from [`jr-artifacts`](artifacts.md), which already hashes content, and
  from [`jr-fingerprints`](fingerprints.md). Without those components the adapter computes
  SHA-256 itself through the standard `ArtifactManager`.
- Opt in per job with a job property, or for a folder.

## Design

1. The adapter sends `jr-provenance` the build facts: job, build number, trigger cause, SCM
   revision(s), parameters (names, and values only if not secret), agent labels, start and end
   time, and artifact names with digests.
2. The service builds an **in-toto Statement** with a **SLSA provenance** predicate and signs it:
   - with a key held in a KMS or HSM (the service only gets a signing handle), or
   - keyless, with a short-lived certificate from a Sigstore-compatible CA, using a token from
     [`jr-identity`](identity.md).
3. The attestation is stored next to the artifacts and linked from the build page. Optionally it is
   pushed to an OCI registry as a referrer and recorded in a transparency log.
4. `jr-provenance verify <artifact>` checks the signature and the expected builder identity.

The service never sees secrets: parameters marked as passwords or credentials are recorded by
name only.

## Compatibility

- Off, or job not opted in: no change.
- Signing failure: the build result is **not** changed by default, but the build gets a
  "provenance missing" badge and an audit record. Admins can choose to fail builds instead; that
  is an explicit, documented setting, not the default.

## Open questions

- Which SLSA build level can a Jenkins controller honestly claim? It depends on how isolated
  agents are; microVM agents help. Document the claim per configuration and don't overstate it.
- SBOM generation: call existing tools (for example `syft`) as a step, or leave it to users?
