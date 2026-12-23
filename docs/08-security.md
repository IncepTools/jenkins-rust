# 8. Security

Status: **Draft**

## 8.1 Principles

1. **Jenkins decides access.** Only the Java adapter checks permissions, using Jenkins'
   `ACL`/`Permission` model (`Item.READ`, `Run.ARTIFACTS`, and so on). Rust services trust only
   tokens that adapters sign after those checks.
2. **Least privilege for tokens.** Each token is scoped to one job, one build, and one operation
   (read log, append log, upload artifact, download artifact), and expires quickly.
3. **No secrets in Rust services.** Services never read `$JENKINS_HOME/secrets/`, credentials,
   or the master key. They hold only their own TLS keys, token signing key, and backend credentials.
4. **Secure by default.** TLS on, no anonymous access, health and metrics on separate ports
   without data.

## 8.2 Threat model (summary)

| Asset | Threat | Mitigation |
|---|---|---|
| Console logs (may contain leaked secrets) | Read by a user without `Item.READ` | Reads only via adapter after permission check, or with a short-lived read token |
| Console logs | Credential masking bypassed | Masking (`credentials-binding` / `MaskingConsoleLogFilter`) happens on the agent **before** bytes reach `jr-logd`; byte-equality tests confirm masked output |
| Artifacts | Download by guessing URLs | Signed URLs with expiry; object keys not guessable; no public buckets |
| Artifacts | Path traversal on upload | Paths normalised and validated; `..` and absolute paths rejected |
| Service-to-service traffic | Sniffing or spoofing | mTLS or Unix sockets; token signature check on every call |
| Webhooks | Forged events | Provider signature verification before anything else; reject unsigned by default |
| Webhooks | Flood / DoS | Rate limits per source and repository; bounded queue; payload size limit |
| Token signing key | Theft | Stored outside `JENKINS_HOME`; rotatable; old keys accepted only for the token lifetime |
| Fingerprint XML | Unsafe deserialisation | Rust treats it as opaque bytes; only Jenkins' XStream (with its allow-lists) deserialises it |
| Supply chain | Malicious crate | `cargo deny` (advisories, licences, sources), `cargo vet` for new dependencies, pinned `Cargo.lock`, reproducible builds |
| Supply chain | Tampered release download or image | Release assets carry SHA-256 checksums and SBOMs; images, checksums and assets are signed keylessly (cosign) and have build provenance attestations (always on a public repository; see [§16.3](16-releases.md#163-the-workflow)), built by a release workflow with actions pinned by commit SHA and per-job permissions ([Releases](16-releases.md)) |

**Webhooks in `jr-events` Native mode.** In the adapter's `NATIVE` stage, `jr-events` is the
**only** signature check. The SCM plugin's endpoint never sees a natively delivered webhook, so
it cannot check the signature again; the adapter fires the event as `SYSTEM` because it arrived
over its gRPC channel. Three things follow:

- The provider secrets in `jr-events` are the whole defence against forged events: keep the
  secret files readable by the service only (it warns otherwise).
- The gRPC channel is part of the trust boundary. Anyone who can inject events into it, for
  example on a plaintext connection to a non-loopback address (`allowPlaintext`), can fire SCM
  events with no signature at all. In `DELIVER` the plugin would still reject them. Use mutual
  TLS for `NATIVE`. Refusing `NATIVE` over plaintext is an open decision
  ([jr-events security review](components/events.md#security-review)).
- What a native event factory reads is bounded and signed, except the headers: the event type
  and delivery id come from headers the provider does not sign, exactly as for the plugin's own
  endpoint. Factories should use repository URLs only to compare them with configured sources.

## 8.3 Token format

> **Open:** this is the target format. `jr-logd` implements a different, service-issued HMAC
> token today. [ADR-0005](adr/0005-logd-write-tokens.md) (Proposed) compares the two and proposes
> moving to this format before agents write directly or a second service accepts tokens.
> `jr-artifacts` now also accepts HMAC write tokens (same format, its own domain string
> `jr-artifacts/write-token/v1`, so a `jr-logd` token is never valid there), which brings that
> trigger forward.

- Ed25519-signed, compact token (PASETO v4.public or JWT with EdDSA).
- Claims: `sub` (job full name + build number), `op`, `exp`, `iat`, `kid`, `controller_id`.
- The adapter holds the private key. Services hold the public key.

## 8.4 Reporting vulnerabilities

- Vulnerabilities in this project: a private security contact (to be set up before the first
  release) and GitHub private vulnerability reporting.
- Adapter plugins hosted under `jenkinsci` follow the **Jenkins security process**
  (<https://www.jenkins.io/security/>). Report through the Jenkins Security Team, not public issues.

## 8.5 Security review checklist (per component)

> **Pending:** [`jr-identity`](components/identity.md) handles credentials and signing keys. Its
> threat model must be added here and reviewed by two maintainers before any code is written
> ([ADR-0004](adr/0004-native-feature-scope.md)).

- [ ] Every read path checks Jenkins permissions in the adapter
- [ ] Every write path uses a scoped, expiring token
- [ ] No secret or credential appears in service logs or metrics labels
- [ ] Input size limits on every endpoint
- [ ] A caller is authenticated before it can hold a bounded resource (a concurrency permit, a
      buffer, a queue slot), so a caller without credentials cannot lock out real ones
- [ ] Data stored under a name that can change (a job's full name) is used for a build only
      while the name still matches; a rename must never make one build's data another's
- [ ] Path and key validation for anything that becomes a storage key
- [ ] TLS configuration reviewed; insecure modes require an explicit flag
- [ ] `cargo deny` and `cargo audit` clean; Maven dependency check clean
- [ ] Fuzz target for every parser (`cargo fuzz`)
