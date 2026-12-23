# ADR-0007: Agent-direct writes for logs and artifacts

- **Status:** Proposed
- **Date:** 2026-12-23
- **Deciders:** to be confirmed by two maintainers ([security §8.5](../08-security.md#85-security-review-checklist-per-component)).
  The owner has already decided one input: adapter-signed Ed25519 tokens ship before stage 4
  ([ADR-0005](0005-logd-write-tokens.md)).

## Context

### The problem the benchmarks found

The Phase 0 baseline ([`baseline-2.595.md`](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md#top-five-bottlenecks))
measured the two largest controller costs of stock Jenkins 2.595:

| # | Bottleneck | Scenario | Measured |
|---|---|---|---|
| 1 | Artifact transfer over Remoting | B4: 20 builds × 500 MiB | 5.69 controller CPUs (median) for about 135 MiB/s; 61 % of the CPU profile in Remoting; build-trigger p99 1,341 ms during the run instead of about 11 ms |
| 2 | Pipeline log streaming over Remoting | B3: 50 builds × 10 MiB/min | 1.33 controller CPUs (median) for about 8.3 MiB/s; 51 % Remoting, 30 % `DurableTaskStep$Execution$NewlineSafeTaskListener$1.write`, 15 % `FileLogStorage$IndexOutputStream.write` |

The stage-3 adapters do not remove either cost. Both still let stock Jenkins bring every byte to
the controller first and then send it on to the Rust service
([baseline: what this means](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/baseline-2.595.md#what-this-means-for-the-phase-1-components);
[stock vs migrated](https://github.com/IncepTools/jenkins-rust/blob/main/bench/reports/2026-12-20-stock-vs-migrated-s.md)).
The main performance goal of `jr-logd` and `jr-artifacts` can only be met if **agents send bytes
to the services themselves**. That is stage 4 of the
[migration ladder](../10-migration-plan.md#103-the-migration-ladder).

### Upstream mechanisms (checked)

Every row below was read in source at the reference given. "Bytecode" means the class was read
with `javap` from the released plugin jar, because the source was not opened.

| Mechanism | What it allows | Where checked |
|---|---|---|
| JEP-210 `LogStorage.overallListener()` / `nodeListener(FlowNode)` return a **remotable** listener | A storage may return a listener that, when serialised to an agent, writes from the agent. The javadoc says "a (remotable) build listener" | `workflow-api` `1429.v7a_1b_efb_a_f7c5`, [`LogStorage.java` L62–L76](https://github.com/jenkinsci/workflow-api-plugin/blob/1429.v7a_1b_efb_a_f7c5/src/main/java/org/jenkinsci/plugins/workflow/log/LogStorage.java#L62-L76) |
| Stock remoting of a listener | `FileLogStorage` returns `LogStorage.wrapWithRemoteAutoFlushingListener(...)`, a `BufferedBuildListener` whose `writeReplace` sends a `RemoteOutputStream` back to the controller: stock agent output is bytes over the channel | [`FileLogStorage.java` L128–L135](https://github.com/jenkinsci/workflow-api-plugin/blob/1429.v7a_1b_efb_a_f7c5/src/main/java/org/jenkinsci/plugins/workflow/log/FileLogStorage.java#L128-L135), [`BufferedBuildListener.java` L84–L119](https://github.com/jenkinsci/workflow-api-plugin/blob/1429.v7a_1b_efb_a_f7c5/src/main/java/org/jenkinsci/plugins/workflow/log/BufferedBuildListener.java#L84-L119) |
| `TaskListenerDecorator` (log filters, including masking) | Decorators must be `Serializable` and must not assume they run in the controller JVM (`JenkinsJVM.isJenkinsJVM`). `DecoratedTaskListener` keeps the storage listener and the decorator list and builds the stream lazily **in whichever JVM it is used** | [`TaskListenerDecorator.java` L66–L71, L239–L273](https://github.com/jenkinsci/workflow-api-plugin/blob/1429.v7a_1b_efb_a_f7c5/src/main/java/org/jenkinsci/plugins/workflow/log/TaskListenerDecorator.java#L66-L71) |
| Where the step listener is built | `DefaultStepContext` merges the context's `ConsoleLogFilter` (as a decorator) with any `TaskListenerDecorator` and hands it to `LogStorageAction.listenerFor(node, ...)`: decorators wrap the storage's node listener | `workflow-support` `6a23be2`, [`DefaultStepContext.java` L141](https://github.com/jenkinsci/workflow-support-plugin/blob/6a23be298a5d3ff80eb0bd41524b14ec8899f736/src/main/java/org/jenkinsci/plugins/workflow/support/DefaultStepContext.java#L141) |
| Credential masking for Pipeline | `withCredentials` (`BindingStep`) installs `Filter`, a `Serializable` `ConsoleLogFilter` whose stream is `SecretPatterns.MaskingOutputStream`; the pattern travels as a `Secret` | `credentials-binding` `728.v902a_273b_8947`, [`BindingStep.java` L147, L229–L252](https://github.com/jenkinsci/credentials-binding-plugin/blob/728.v902a_273b_8947/src/main/java/org/jenkinsci/plugins/credentialsbinding/impl/BindingStep.java#L229-L252) |
| `sh`/`bat` output, **default (pull) mode** | `DurableTaskStep.USE_WATCHING` is `Boolean.getBoolean(...)`, so **off unless the system property is set**. In pull mode the controller calls `Controller.writeLog(workspace, listener.getLogger())`: a `WriteLog` callable reads the agent's log file and writes it to a `RemoteOutputStream` back to the controller, where the listener (masking included) runs | `workflow-durable-task-step` `1479.v56e587f413a_7`, [`DurableTaskStep.java` L208–L211, L612–L623](https://github.com/jenkinsci/workflow-durable-task-step-plugin/blob/1479.v56e587f413a_7/src/main/java/org/jenkinsci/plugins/workflow/steps/durable_task/DurableTaskStep.java#L208-L211); `durable-task` `d017c60`, [`FileMonitoringTask.java` L320–L375](https://github.com/jenkinsci/durable-task-plugin/blob/d017c60f22ac8df4a8a6a88d6d6f64896d53b1ca/src/main/java/org/jenkinsci/plugins/durabletask/FileMonitoringTask.java#L320-L375) |
| `sh`/`bat` output, **watch (push) mode** | With `-Dorg.jenkinsci.plugins.workflow.steps.durable_task.DurableTaskStep.USE_WATCHING=true`, the controller sends a `HandlerImpl` holding the step listener to the agent (`Controller.watch`); `Handler.output` runs on the agent and copies process output into that listener, so decorators and the storage's listener run **on the agent** | [`DurableTaskStep.java` L337–L345, L720–L763](https://github.com/jenkinsci/workflow-durable-task-step-plugin/blob/1479.v56e587f413a_7/src/main/java/org/jenkinsci/plugins/workflow/steps/durable_task/DurableTaskStep.java#L720-L763); [`Handler.java` L36–L54](https://github.com/jenkinsci/durable-task-plugin/blob/d017c60f22ac8df4a8a6a88d6d6f64896d53b1ca/src/main/java/org/jenkinsci/plugins/durabletask/Handler.java#L36-L54) |
| Prior art: agent-direct logs | `pipeline-cloudwatch-logs`: the controller-side sender's `writeReplace` becomes an `AgentSender` carrying an HMAC token; the agent calls back with a `SlaveToMasterCallable` (`Authenticate`), the controller checks the MAC and returns AWS session credentials restricted by policy to **one log stream per agent**. Its README: masking "happens in the agent JVM before transmission"; credentials stop a rogue build writing another job's log, "though not another build of the same job" | `38bf6f4`, [`CloudWatchSender.java` L79–L128](https://github.com/jenkinsci/pipeline-cloudwatch-logs-plugin/blob/38bf6f4addf7e049564dcf69debf5d6a9be3cd98/src/main/java/io/jenkins/plugins/pipeline_cloudwatch_logs/CloudWatchSender.java#L79-L128), [`LogStreamState.java` L80–L98, L245–L296, L337–L370](https://github.com/jenkinsci/pipeline-cloudwatch-logs-plugin/blob/38bf6f4addf7e049564dcf69debf5d6a9be3cd98/src/main/java/io/jenkins/plugins/pipeline_cloudwatch_logs/LogStreamState.java#L245-L296), [`README.md`](https://github.com/jenkinsci/pipeline-cloudwatch-logs-plugin/blob/38bf6f4addf7e049564dcf69debf5d6a9be3cd98/README.md) |
| Prior art: OpenTelemetry log storage | `OtelLogSenderBuildListenerOnController.writeReplace` replaces itself with `OtelLogSenderBuildListenerOnAgent` (same pattern). How the agent gets its OTLP endpoint and credentials was **not checked** | Bytecode, `opentelemetry` `3.1605.v37c3e29857e5` |
| JEP-202 `ArtifactManager.archive(FilePath workspace, ...)` | Runs on the controller with a handle to the agent's workspace; `ArtifactArchiver` calls `build.pickArtifactManager().archive(...)`. "If called multiple times ... keep them all, unless overwritten"; throws `IOException` "if transfer or copying failed in any way" | `jenkins/` at `579a6e1`, [`ArtifactManager.java` L52–L68](https://github.com/jenkinsci/jenkins/blob/579a6e1b52029e3cbd65b58e292cccb247db590a/core/src/main/java/jenkins/model/ArtifactManager.java#L52-L68), [`ArtifactArchiver.java` L259](https://github.com/jenkinsci/jenkins/blob/579a6e1b52029e3cbd65b58e292cccb247db590a/core/src/main/java/hudson/tasks/ArtifactArchiver.java#L259) |
| Prior art: agent-direct artifacts | `artifact-manager-s3`: `archive()` runs `ContentTypeGuesser` on the agent, asks the blob store for **presigned PUT URLs** on the controller, then runs `UploadToBlobStorage`, a `MasterToSlaveFileCallable`, on the agent, which uploads each file with `RobustHTTPClient`. `stash`/`unstash` do the same with one PUT/GET URL. There is no fallback through the controller | `fd669e1`, [`JCloudsArtifactManager.java` L121–L191, L211–L291](https://github.com/jenkinsci/artifact-manager-s3-plugin/blob/fd669e19b3468b71356c1d7dc6415a46e3fb0c53/src/main/java/io/jenkins/plugins/artifact_manager_jclouds/JCloudsArtifactManager.java#L121-L191) |
| Download redirects | `VirtualFile.toExternalURL()`: http(s) only; authentication "encoded somehow into the URL itself", limited to download and to the file; may be valid briefly. `DirectoryBrowserSupport` redirects to it when non-null | [`VirtualFile.java` L516–L535](https://github.com/jenkinsci/jenkins/blob/579a6e1b52029e3cbd65b58e292cccb247db590a/core/src/main/java/jenkins/util/VirtualFile.java#L516-L535), [`DirectoryBrowserSupport.java` L360–L365](https://github.com/jenkinsci/jenkins/blob/579a6e1b52029e3cbd65b58e292cccb247db590a/core/src/main/java/hudson/model/DirectoryBrowserSupport.java#L360-L365) |
| Code on agents | `MasterToSlaveFileCallable` (`FilePath.act`) runs on the agent. Agent-to-controller calls are rejected unless the callable expects the controller role, which `SlaveToMasterCallable` declares; the controller also builds every channel with `withRemoteClassLoadingAllowed(false)` | [`MasterToSlaveFileCallable.java`](https://github.com/jenkinsci/jenkins/blob/579a6e1b52029e3cbd65b58e292cccb247db590a/core/src/main/java/jenkins/MasterToSlaveFileCallable.java), [`SlaveToMasterCallable.java` L15–L19](https://github.com/jenkinsci/jenkins/blob/579a6e1b52029e3cbd65b58e292cccb247db590a/core/src/main/java/jenkins/security/SlaveToMasterCallable.java#L15-L19), [`CallableDirectionChecker.java` L42–L71](https://github.com/jenkinsci/jenkins/blob/579a6e1b52029e3cbd65b58e292cccb247db590a/core/src/main/java/jenkins/security/s2m/CallableDirectionChecker.java#L42-L71) |
| Secrets kept by a plugin | `ConfidentialKey` is public with `protected load()`/`store(byte[])`; the default store encrypts each key with the master key under `$JENKINS_HOME/secrets/` | [`ConfidentialKey.java` L35–L51](https://github.com/jenkinsci/jenkins/blob/579a6e1b52029e3cbd65b58e292cccb247db590a/core/src/main/java/jenkins/security/ConfidentialKey.java#L35-L51), [`DefaultConfidentialStore.java` L29–L68](https://github.com/jenkinsci/jenkins/blob/579a6e1b52029e3cbd65b58e292cccb247db590a/core/src/main/java/jenkins/security/DefaultConfidentialStore.java#L29-L68) |

**Not checked (Remoting is not in `jenkins/`):** that agents load plugin classes from the
controller on demand through Remoting's remote class loader, and the exact meaning of
`withRemoteClassLoadingAllowed(false)` (taken to mean "the controller does not load classes
from the agent"); whether the WebSocket and inbound TCP transports encrypt the channel; the
minimum Java version of agents for Jenkins 2.595 (taken as 17 or later, which `java.net.http`
needs only 11 of). The design does not depend on any of these being exactly as assumed: the
agent-side code checks what it needs at run time and falls back when it is missing.

### What the checks change in the plan

1. **Masking is not something agent-direct writes must reimplement.** In both durable-task
   modes the decorators, masking included, run *before* the storage's listener and on the same
   JVM as it. A storage listener only ever sees masked bytes, wherever it runs. The adapter
   replaces only the innermost stream. [Security §8.2](../08-security.md#82-threat-model-summary)
   says masking happens "on the agent"; that is true only in watch mode, and in pull mode it
   happens on the controller. Either way it happens before `jr-logd` gets the bytes.
2. **In stock's default pull mode, `sh` output never runs through a listener on an agent.** The
   B3 profile is consistent with pull mode (`NewlineSafeTaskListener$1.write` on the controller
   and `ProxyOutputStream.write`, the base of the `CountingOutputStream` in
   `FileMonitoringController.writeLog`). Agent-direct log writes for process output therefore
   need watch mode on. Watch mode is a **stock Jenkins option** set by a controller system
   property; the adapter must not set it (the field is `@Restricted(NoExternalUse.class)`,
   [AGENTS.md rule 2](https://github.com/IncepTools/jenkins-rust/blob/main/AGENTS.md#2-non-negotiable-rules)).
   Without it, stage 4 still removes the stock file and its index, but not the Remoting cost.
3. **There are several writers per build.** The controller (for `echo` and step messages) and
   every agent running a branch write to the same build's log at once. Stock serialises them in
   arrival order in `FileLogStorage` (`IndexOutputStream.write` under the storage's lock) and
   records step transitions in `log-index`. `jr-logd` v1 has one writer per build and resumes
   "from the returned length", which is only correct with one writer.
4. **Artifact transfer already has a public shape that works:** controller-side planning,
   an agent-side `MasterToSlaveFileCallable` that uploads, controller-side commit.

## Options considered

What crosses from the agent to the service, and how it is authenticated.

| | **A. gRPC client on the agent** | **B. Plain HTTP(S) from the agent with the JDK client** | **C. A sidecar on every agent host** |
|---|---|---|---|
| Summary | The adapter's agent-side class calls the existing `Append` and `Upload` RPCs with grpc-java | The agent-side class uses `java.net.http.HttpClient` against a small token-authenticated data endpoint on each service. Presigned object-store URLs are a later variant for artifacts | A `jr-` binary runs next to each agent; the agent JVM writes to it locally |
| Classes on the agent | grpc-java, Netty and protobuf, relocated inside the adapters ([ADR-0006](0006-relocate-protobuf-and-grpc-in-adapters.md)), several MiB, loaded through Remoting into each agent JVM (load path not checked; see above). Netty's native transports would not load that way (estimate, not tested) | JDK classes only, plus a few adapter classes of our own | None in the JVM; a native binary per agent OS and CPU |
| Agent requirement | Route to the service, TLS trust | Route to the service, TLS trust | Install and run a binary on every agent, including Windows and short-lived cloud agents |
| Protocol fit | Matches the controller's contract exactly | gRPC is not possible here: `java.net.http` does not expose HTTP/2 trailers, so the data endpoint is plain HTTP with headers and a raw body. [ADR-0002](0002-out-of-process-grpc-over-jni.md) already allows "plain HTTP for bulk data" | A second agent protocol |
| Failure handling | As B | Per request; easy retry with idempotency keys | Sidecar must buffer and survive restarts |
| Fit with existing plugins | No plugin found that ships gRPC to agents (not searched exhaustively) | Same shape as `artifact-manager-s3` (HTTP from a callable) and `pipeline-cloudwatch-logs` (direct client on the agent) | None |
| Verdict | Rejected: large class transfer to every agent, version clashes on agents we cannot see, no gain over B | **Chosen** | Rejected: an install step on every agent breaks "no new requirement" more than any other option and does not remove the need for B's tokens |

**Variant B2: presigned object-store URLs for artifacts** (bytes skip `jr-artifacts` too, as in
`artifact-manager-s3`). Not chosen for the first version: `jr-artifacts` stores 4 MiB chunks
with a SHA-256 each and writes chunks, then `meta.json`, then the manifest
([storage layout](../components/artifacts.md#storage-layout)). A whole-file PUT to the bucket
skips that, so the service would have to read each file back to check it, and S3, GCS and Azure
differ in size limits and in how they verify a checksum. Bottleneck 1 is controller CPU, which
B removes; B2 only also removes service bandwidth. It stays open with a revisit trigger.

## Decision

Proposed:

1. **Agents write directly to `jr-logd` and `jr-artifacts` over HTTPS, with only the JDK HTTP
   client** (option B). The gRPC contract stays for the controller.
2. **The controller stays the authority.** It decides, per build, whether an agent may write
   directly; it signs a token for one build, one operation and one service; it commits
   artifacts and closes logs. Services verify tokens and make no access decision.
3. **Tokens are adapter-signed Ed25519 (`v2`)**, as the owner decided for
   [ADR-0005](0005-logd-write-tokens.md), with the key management below. `v2` ships before any
   token leaves the controller.
4. **Every failure falls back to the controller path**, never to nothing. The agent sends the
   same bytes through Remoting to the controller, which writes them to the service exactly as in
   stage 3. Each fallback is counted and shown; none is silent.
5. **`jr-logd` becomes the sequencer for several writers**: each writer has an id and an
   offset, the service deduplicates by them, and records step transitions itself.
6. **Stage 4 is split in two** for both components: `DIRECT` (agents write directly, the
   controller still produces the stock copy in the background by export) and `ONLY` (no stock
   copy). Details are in [jr-logd stage 4](../components/logd.md#stage-4-agent-direct-writes-planned)
   and [jr-artifacts stage 4](../components/artifacts.md#stage-4-agent-direct-writes-planned).

### Token format `v2`

```text
v2.<base64url(claims JSON)>.<base64url(Ed25519 signature)>
```

- The signature covers the ASCII bytes `jr-token/v2\n` followed by the base64url claims text
  exactly as sent (domain separation; no JSON canonicalisation needed).
- Claims (all required unless marked):

| Claim | Meaning |
|---|---|
| `kid` | Key id: the first 16 hex digits of SHA-256 of the raw 32-byte public key |
| `cid` | Controller id (an admin-set name, or a random id the adapter keeps). Must match the controller the `kid` is configured for |
| `aud` | `jr-logd` or `jr-artifacts`. A token is valid at one service only |
| `op` | `log.append` or `artifacts.upload`. Agents never get a read or delete operation |
| `job`, `num` | Job full name and build number |
| `bid` | A random 128-bit build id the adapter stores with the build and gives the service at `Open`/`BeginArchive`. The service refuses a token whose `bid` differs from the one it recorded, so a token for a deleted job's build `#5` cannot write to a new job's `#5` with the same name |
| `iat`, `nbf`, `exp` | Seconds since the epoch. Default lifetime 15 minutes; the service refuses any token whose `exp − iat` is above 60 minutes, whatever the signature says |
| `jti` | Random token id, used for byte budgets and in service logs (never the token itself) |
| `lim` (artifacts only) | `{bytes, files}`: the most this token may upload. See the artifacts design |

- Limits: 4 KiB per token (the existing limit), claims JSON at most 2 KiB, unknown claims
  refused (rule R9 in [§12.1](../12-rust-guidelines.md#121-the-top-rules-always-follow-these)),
  clock leeway 60 s on `nbf` and `exp`.
- Verification in Rust uses `ring`'s Ed25519, already in the tree; no new crate. Signing in the
  adapter uses the JDK (`Signature.getInstance("Ed25519")`, Java 15 and later; the adapters build
  for Java 17). Shared test vectors (a test-only key pair, never used elsewhere) are checked by
  both sides.
- `v1` (HMAC from `Open`/`BeginArchive`) stays accepted on the controller's own calls for one
  release, as ADR-0005 planned. Agents never get `v1` tokens.

### Key management

| Question | Answer |
|---|---|
| Who generates the key | The adapter, when an admin first selects stage 4 or presses **Generate signing key**: JDK `KeyPairGenerator.getInstance("Ed25519")`. One key pair per controller, shared by the `jr-logd` and `jr-artifacts` adapters through `jr-common-adapter` |
| Where the private key lives | Default: a `ConfidentialKey` subclass of `jr-common-adapter`, so the PKCS#8 bytes are stored the way Jenkins stores its own secrets (encrypted with the controller's master key under `$JENKINS_HOME/secrets/`). Alternative: the ID of a secret-file credential holding a PKCS#8 Ed25519 key, so the key can come from an external credentials provider. Rust services never read either ([AGENTS.md rule 8](https://github.com/IncepTools/jenkins-rust/blob/main/AGENTS.md#2-non-negotiable-rules)) |
| How services learn the public key | An operator-provided file, `[tokens] trusted_keys_file`: entries `{kid, controller_id, public_key (base64 raw 32 bytes), not_after (optional)}`. Public keys are not secret (a ConfigMap is fine). The adapter shows each public key, its `kid` and a ready-to-paste entry on its configuration page. There is deliberately **no RPC to add a key**: whoever can add a key can forge tokens, and a control-plane certificate should not be able to |
| How the adapter knows a service trusts the key | `jr.common.v1.InfoService/GetInfo` gets a new field listing the trusted `kid`s (additive). The adapter will not issue `v2` tokens for a service that does not list the active `kid`; that build uses stage 3 behaviour and the monitor says why |
| Reload | Services reload `trusted_keys_file` on `SIGHUP` and when the file changes; a bad file is refused whole and the old set kept (logged) |
| Rotation (no outage) | 1. **Generate next key**: the adapter keeps it as `next` and shows its entry. 2. The operator adds it to every service's file. 3. When `GetInfo` from every configured service lists the new `kid`, **Activate** (manual, or automatic with `autoActivateNextKey`) makes it the signing key; the old one becomes `previous`. 4. After 60 minutes (the maximum token lifetime) the adapter shows "previous key can be removed"; the operator removes it from the files. Default rotation reminder: every 90 days (estimate of a sensible period, not a requirement) |
| Emergency revocation | Remove the `kid` from the services' files and reload. Every token of that key fails at once; agents fall back to the controller path (no data loss), and the adapter, seeing `UNAUTHENTICATED` on its own probe, stops issuing until a trusted key is active |
| Several controllers on one service | Each controller has its own key; `trusted_keys_file` binds each `kid` to one `controller_id`, and `cid` must match. Storage keys do not include the controller id today, so sharing one service between controllers still needs a storage namespace first (open question) |
| What is never done | No private key in a Rust service, in a container image, in JCasC YAML, on an agent, or in a log line. The adapter logs `kid` and `jti` only |

### How a token reaches an agent, and how it is renewed

- The token is a field of the serialised agent-side listener (logs) or of the
  `MasterToSlaveFileCallable` (artifacts), exactly as `pipeline-cloudwatch-logs` sends its token
  and `artifact-manager-s3` sends presigned URLs. It travels over the agent's Remoting channel.
- Renewal: at half its lifetime the agent asks the controller with a `SlaveToMasterCallable`
  (`RenewWriteToken`) that carries the current token. The controller checks its own signature
  (accepting an expired token up to 60 minutes late), that the build is still running, and for
  logs that the log is not closed, then signs a fresh token with the same claims and new times.
  A stolen token can therefore only be renewed for the same build, and only while it runs.

## Consequences

### Security

- **Scope.** A token lets its holder do exactly what the build could already do through its
  own output: append to that build's log, or upload uncommitted files for that build, within a
  byte budget, for at most 60 minutes. Commit, close, delete and every read stay controller-only
  calls on the mutual-TLS control plane.
- **Assume the build can read its token.** A build runs code on the agent as the agent's user,
  which can inspect the agent JVM (estimate of the threat, not tested). The scope above is
  chosen so that this gives nothing beyond what printing to the log or writing to the workspace
  gives. This is stricter than `pipeline-cloudwatch-logs`, whose README accepts that a build may
  write another build's log of the same job.
- **No reads from agents.** The data endpoints have no read operation, return only the writer's
  own committed length or the upload id, size and SHA-256, and never return storage paths or
  internal error text (closes the agent-facing part of
  [jr-artifacts finding 7](../components/artifacts.md#security-review)).
- **Authenticate before holding anything.** The token is checked before the service reads the
  body or takes a permit ([security §8.5](../08-security.md#85-security-review-checklist-per-component)).
- **Jenkins still decides.** The controller decides which builds and agents may write directly;
  read permissions are unchanged because reads still pass through the adapter after core's check.

### Network

- Agents need a route and TLS trust to the services' **data ports only** (new `data_listen`
  ports, separate from gRPC and from health/metrics). The control-plane ports stay reachable
  from the controller only.
- TLS trust: the adapter passes the service CA certificate (public) to the agent with the token;
  the agent trusts only that CA for that connection. No client certificate is needed on agents.
- Agents that cannot reach the services (for example inbound agents behind NAT that reach only
  the controller) keep working through the fallback; an admin can also exclude agents by label.

### Failure modes and fallback

| Failure | Behaviour | Data at risk |
|---|---|---|
| Service unreachable from one agent | That agent's writer switches to the controller path; the agent is marked "no direct route" for 5 minutes (per agent, not per build) | None |
| Token refused (`401`), key not trusted | Controller path; adapter stops issuing `v2` until `GetInfo` lists the key; monitor | None |
| Service slow, agent buffer full | The writer switches to the controller path instead of blocking the build | None |
| Upload or append ack lost | Resent with the same writer offset or upload; the service deduplicates | None |
| Agent JVM dies mid-step | Bytes the agent had buffered but the service had not acknowledged are lost; the writer is reported "unterminated". Whether stock watch mode loses the same bytes is not known yet: a failure-injection test compares them before `DIRECT` ships | Possibly more than stock (to be measured) |
| Controller path also fails | Logs: the controller spills to a local file and replays (existing mechanism; in `ONLY` bounded by a free-disk floor, as stock's own log file is). Artifacts: `archive()` throws `IOException`, as stock does when a transfer fails | Same as stock |
| `jr-logd` down when the build starts | Stock `FileLogStorage` for the whole build (existing rule) | None |

### Equivalence

- **Per writer, byte-exact by construction.** The agent-side stream is the innermost stream of
  the same decorated listener stock uses; it receives exactly the bytes stock would send over
  Remoting. A writer's bytes are stored in order, without loss or duplication (offsets), and the
  last request carries the writer's length and SHA-256, which the service checks.
- **Between writers, the order is arrival order at one sequencer**, as in stock, where it is
  arrival order at the controller. Stock's order between parallel writers is not deterministic,
  so tests compare each step's log byte for byte and check that the overall log is an
  interleaving of whole writer chunks.
- **Pull vs watch mode is a stock setting.** Equivalence is always measured stock-with-watch
  against migrated-with-watch, and stock-pull against migrated-pull.
- **Not equal on purpose:** none. A difference found is a defect.

### Work this creates

- Rust: `v2` verifier and `[tokens]` config in `jr-common`; `jr-logd` writer ids, offsets,
  per-step index, HTTP append endpoint, export command; `jr-artifacts` HTTP upload endpoint,
  per-token budgets, export command. Fuzz targets for `v2` and both endpoints' header parsing.
- Java: signing and key handling in `jr-common-adapter`; agent-side sender and uploader using
  only JDK, Remoting and core classes (a test fails if those classes reference gRPC or protobuf);
  renewal callable; `DIRECT` and `ONLY` stages; counters and monitor entries.
- Docs: component designs (linked above), [migration plan](../10-migration-plan.md#103-the-migration-ladder),
  operator guide, and [security §8.2 and §8.3](../08-security.md#82-threat-model-summary)
  (masking location; `v2` claims), to update when this is accepted.

## Open questions for the owner

1. **Watch mode.** The log gain needs `DurableTaskStep.USE_WATCHING=true`, a controller system
   property on a `@Restricted(NoExternalUse.class)` field that upstream leaves off by default
   (the comment cites JENKINS-52165; the reasons were not checked). Is it acceptable to document
   it as an operator prerequisite of stage 4 for logs, or should stage 4 for logs stop at
   controller-direct writes (no stock file, Remoting kept)?
2. **Where the private key lives by default.** [Security §8.2](../08-security.md#82-threat-model-summary)
   says the signing key is "stored outside `JENKINS_HOME`". The default proposed here
   (`ConfidentialKey`) keeps it encrypted under `$JENKINS_HOME/secrets/`, like Jenkins' own
   secrets. Require the credential option (external provider) for production instead?
3. **A failed `archive()` call** commits none of its files in stage 4; stock may leave some.
   Allowed documented difference, or reproduce stock's partial result?
4. **`ONLY` at all?** `DIRECT` keeps a stock copy and costs a background disk write per build.
   Offer `ONLY` to everyone, or only after export has been run on real data at each site?
5. **One service for several controllers.** Tokens carry `cid`, but storage keys do not.
   In scope for stage 4, or a later change?
6. **Lifetimes.** Token 15 minutes, hard maximum 60 minutes, renewal of tokens expired up to 60
   minutes: acceptable values?

## Revisit when

- A benchmark shows `jr-artifacts` ingest bandwidth, not controller CPU, limits archiving
  (then B2, presigned object-store URLs).
- The HTTP append endpoint is measured slower than gRPC `Append` for the same load by more than
  the stage's latency budget.
- Upstream changes the default of `DurableTaskStep.USE_WATCHING`, or removes pull mode.
- Agents in the field often cannot reach the services (the fallback counters will show it).
