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

## 8.3 Token format

- Ed25519-signed, compact token (PASETO v4.public or JWT with EdDSA).
- Claims: `sub` (job full name + build number), `op`, `exp`, `iat`, `kid`, `controller_id`.
- The adapter holds the private key. Services hold the public key.

## 8.4 Reporting vulnerabilities

- Vulnerabilities in this project: a private security contact (to be set up before the first
  release) and GitHub private vulnerability reporting.
- Adapter plugins hosted under `jenkinsci` follow the **Jenkins security process**
  (https://www.jenkins.io/security/). Report through the Jenkins Security Team, not public issues.

## 8.5 Security review checklist (per component)

- [ ] Every read path checks Jenkins permissions in the adapter
- [ ] Every write path uses a scoped, expiring token
- [ ] No secret or credential appears in service logs or metrics labels
- [ ] Input size limits on every endpoint
- [ ] Path and key validation for anything that becomes a storage key
- [ ] TLS configuration reviewed; insecure modes require an explicit flag
- [ ] `cargo deny` and `cargo audit` clean; Maven dependency check clean
- [ ] Fuzz target for every parser (`cargo fuzz`)
