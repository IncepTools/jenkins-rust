# ADR-0005: Write tokens for jr-logd: service-issued HMAC now, adapter-signed Ed25519 before agents write directly

- **Status:** Proposed. The owner decided on 2026-12-23 to move to B (adapter-signed Ed25519)
  before stage 4; the token format and key management are specified in
  [ADR-0007](0007-agent-direct-writes.md#token-format-v2), which still needs two maintainers' review.
- **Date:** 2026-12-16
- **Deciders:** to be confirmed by two maintainers ([security §8.5](../08-security.md#85-security-review-checklist-per-component))

## Context

`jr-logd` accepts log bytes in a client-streaming `Append` call. The first message carries a
**write token** that scopes the stream to one build. Two designs exist on paper, and the code
implements only the first:

**Current design (implemented).** Described in
[jr-logd: write tokens](../components/logd.md#write-tokens).

- `jr-logd` holds a symmetric key (`token_key_file`, at least 32 bytes; a random key per process
  if the file is missing).
- The adapter calls `Open(build)` and gets back `v1.<hex(job)>.<number>.<expiry>.<hex(mac)>`,
  an HMAC-SHA256 over a domain string, the job, the build number and the expiry. Default
  lifetime 15 minutes.
- `Open`, `Read`, `Tail`, `Stat`, `Close` and `Delete` are control-plane calls. With
  `client_ca_file` set they need a verified client certificate (mutual TLS); with
  `append_without_client_cert = true`, only `Append` may come without one
  ([TLS and mutual TLS](../components/logd.md#tls-and-mutual-tls)).
- The token has no `op` claim (only `Append` checks tokens, so it is append-only in effect), no
  `kid`, no `iat` and no controller id. Rotation means replacing the key file and restarting;
  every outstanding token then fails with `UNAUTHENTICATED` and writers call `Open` again.

**Target design ([security §8.3](../08-security.md#83-token-format)).** The adapter holds an
Ed25519 private key and signs a compact token (PASETO `v4.public` or JWT with EdDSA) with the
claims `sub` (job and build), `op`, `exp`, `iat`, `kid` and `controller_id`. Services hold only
public keys.

Facts that shape the choice:

1. Today the adapter itself sends every byte (agents don't write directly yet; see
   [adapter "Not done yet"](../components/logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback)).
   The token never leaves the controller JVM.
2. In both designs the adapter is the authority: with the current design, any holder of a
   control-plane client certificate can mint a token for any build by calling `Open`. The
   certificate is the real credential, so protecting it matters as much as protecting a signing
   key.
3. `jr-artifacts` and other planned services also need data-plane tokens
   ([architecture §3.5](../03-architecture.md#35-authentication-between-controller-and-services)).
4. One writer per build is enforced inside one `jr-logd` process. Several replicas need build
   affinity whichever token design is used.

## Options considered

| | **A. Keep service-issued HMAC (v1)** | **B. Adapter-signed Ed25519 (§8.3)** |
|---|---|---|
| Trust boundary | Authority = control-plane mTLS certificate. `jr-logd` holds a secret that can forge tokens for itself | Authority = adapter's private key. Services hold only public keys and cannot forge tokens |
| Several services | Each service needs its own key and its own `Open`-style issuing call, or they share a secret, and then any one of them can forge tokens for all | One adapter key; every service verifies with the same public key, and `op` keeps an append token from being used to download artifacts |
| Key distribution | A secret file on every `jr-logd` host (mode `0600`; the service warns if group or others can read it). Must be identical on every replica | Public keys are not secret: a config file or Kubernetes ConfigMap. The private key stays in the controller |
| Rotation | Replace the key and restart: all tokens die at once, writers re-`Open`. No overlap window without a `kid` | Add the new public key (`kid`) to services, switch the adapter to the new key, remove the old key after the longest TTL. No outage |
| Several `jr-logd` replicas | Works only if all share the key file; the random-key default silently breaks tokens across replicas (clients see `UNAUTHENTICATED` and re-`Open`) | Works without coordination |
| Revocation | None per token. Rotating the key revokes all. `Close` makes further appends to that build fail (`Closed`) | None per token. Removing a `kid` revokes all tokens of that key. `Close` works the same |
| Round trips | Adapter must call `Open` to get a token (it calls `Open` anyway, to learn the current length) | Adapter can sign without a call, but still calls `Open` for the length |
| CPU cost | HMAC verify: well under a microsecond (estimate) | Ed25519 verify: tens of microseconds (estimate, not benchmarked). Paid once per `Append` stream, not per message, so negligible either way |
| Dependencies | `hmac` 0.12 and `sha2` 0.10 (already used) | Verification with `ring`'s Ed25519, already in the tree through rustls: no new crate. A PASETO or JWT crate would add dependencies; a versioned `v2.` compact format in the same style as `v1.` avoids that |
| Adapter work | None | Generate and store the key pair; sign tokens; publish the public key and `kid`; a rotation procedure and UI/JCasC settings. Java has Ed25519 in the JDK since Java 15 (JEP 339); check against the adapter's Java baseline |

A third option, **C: put `op` and `kid` into the HMAC token**, fixes rotation and scoping but
keeps the shared-secret problem for several services and replicas, so it only delays B.

## Decision

Proposed: **keep A (HMAC v1) for the current shape**, where only the adapter, inside the
controller, writes and `Open` requires mutual TLS. **Move to B before either** of these ships:
agents writing directly to `jr-logd` (the token leaves the controller), or a second service that
accepts data-plane tokens. Several `jr-logd` replicas also need B, or at least a shared,
rotated key file.

B is implemented as token format `v2` next to `v1` (versioned formats, rule R9 in
[§12.1](../12-rust-guidelines.md#121-the-top-rules-always-follow-these)): the service accepts `v1` from `Open` and `v2`
signed by a configured public key, so the adapter can switch without a flag day. `v1` is removed
one release after the adapter stops asking for it.

## Consequences

- Nothing changes in code now. The [security review](../components/logd.md#security-review) row
  for write tokens stays open until this ADR is accepted, and points here.
- Until B: production must run `jr-logd` with mutual TLS on the control plane, a key file (not
  the random default) and one replica per set of builds; rotation is a restart.
- With B: `jr-logd` gets a `[tokens]` config with public keys by `kid`; the adapter gets key
  generation, signing, rotation and a place to keep the private key. The key lives with the
  adapter inside Jenkins; no Rust service ever reads it or `$JENKINS_HOME/secrets/`. `Open` may
  then stop returning tokens.
- The fuzz target `token_verify` (in `fuzz/`) must be extended to the `v2` parser.

## Revisit when

- Work starts on agents writing directly to `jr-logd`, or on `jr-artifacts` tokens.
- Someone needs more than one `jr-logd` replica.
- A security review finds the control-plane certificate harder to protect than a signing key.
