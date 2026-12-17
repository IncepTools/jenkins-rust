# `jr-identity`: short-lived workload identity and secret redaction

Status: **Draft** · Phase 2 · Native-features order 5 · Decision: [ADR-0004](../adr/0004-native-feature-scope.md)

> **Security-critical.** No code before the threat model in this document has been added to
> [Security](../08-security.md) and reviewed by two maintainers.

## Problem

1. **Static cloud keys.** Builds that deploy to AWS, GCP or Azure usually use long-lived keys
   stored in Jenkins Credentials. A leaked key works until someone rotates it.
2. **Masking gaps.** `credentials-binding` masks secret values in the console, but derived values
   (for example a token fetched during the build, or a base64-encoded secret) are not masked.

## Part A: workload identity (OIDC issuer)

Clouds and Vault can accept a short-lived, signed JWT from a trusted CI issuer in place of a
stored key (for example AWS `AssumeRoleWithWebIdentity` or GCP Workload Identity Federation).

- `jr-identity` serves `/.well-known/openid-configuration` and a JWKS endpoint. Signing keys
  live in a KMS or HSM and rotate automatically.
- A build asks for a token through a new credential type provided by the adapter plugin. The
  Credentials API is in the `credentials` plugin, not core (**unverified**; check the plugin
  source). Jenkins checks the permission and the job's configured audience; `jr-identity` only
  signs what the adapter asks for ([AGENTS.md rule 3](https://github.com/IncepTools/jenkins-rust/blob/main/AGENTS.md#2-non-negotiable-rules)).
- Claims: issuer, audience, subject (`job:<full name>:branch:<name>`), build number, SCM revision,
  expiry of at most 15 minutes. Cloud trust policies match on these claims.
- Related prior work to study first: the existing Jenkins `oidc-provider` plugin (**unverified**
  name and status). If it already does this well, this part becomes "Not here" in the
  [gap analysis](../14-feature-gap-analysis.md).

## Part B: streaming secret redaction (defence in depth)

- An adapter `hudson.console.ConsoleLogFilter` (core, verified) wraps build output. In
  [`jr-logd`](logd.md), the same matching runs service-side with an Aho-Corasick automaton over
  every secret known to the build, plus common encodings (base64, URL encoding).
- **This changes log bytes**, so it is an opt-in, documented difference, off by default
  ([migration plan §10.1](../10-migration-plan.md#101-what-no-functional-change-means)).
  Redacted spans are replaced by `****`, the same marker `credentials-binding` uses.
- Matching must handle a secret split across two chunks (keep a tail buffer as long as the longest
  secret).

## Threat model (to complete before code)

- Who can request a token for which audience, and how a pull-request build from a fork is stopped
  from getting a production identity.
- Key compromise and rotation; JWKS caching by relying parties.
- Replay of a stolen token within its lifetime.
- Redaction bypass: secrets printed one character at a time, or in other encodings.

## Compatibility

- Off: no issuer, no filter; no change.
- Issuer down: requesting a token fails the step with a clear error. Never fall back to a static
  key silently ([AGENTS.md rule 5](https://github.com/IncepTools/jenkins-rust/blob/main/AGENTS.md#2-non-negotiable-rules)).
