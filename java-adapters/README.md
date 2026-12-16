# Java adapters

Status: **In progress** · one adapter built (`jr-logd-adapter`)

Thin Jenkins plugins that connect Jenkins extension points to the Rust services over gRPC
([architecture §3.3](../docs/03-architecture.md#33-java-adapters-planned)). An adapter contains
no business logic beyond permission checks, mapping, and fallback. With an adapter switched off,
Jenkins behaves exactly like stock ([migration plan §10.1](../docs/10-migration-plan.md#101-what-no-functional-change-means)).

| Adapter | Extension point | Service | Status |
|---|---|---|---|
| [`jr-logd-adapter`](jr-logd-adapter/) | `LogStorageFactory` (workflow-api, JEP-210) | `jr-logd` | Stages 1 to 3, spill and replay, automatic rollback ([design](../docs/components/logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback)) |

## Build

Requirements: Java 21 and network access to Maven Central and `repo.jenkins-ci.org`. Use the
**Maven wrapper**; it downloads Apache Maven 3.9.16 once (checksum-verified) into
`~/.m2/wrapper`. CI uses the same wrapper ([`java-adapters.yml`](../.github/workflows/java-adapters.yml)).

```bash
cd java-adapters/jr-logd-adapter
./mvnw -B -ntp verify       # compile, generate gRPC stubs, tests, SpotBugs, packaging
./mvnw -B -ntp hpi:run      # local Jenkins with the plugin (standard hpi goal; not run in CI)
```

- The gRPC stubs are generated from [`../proto`](../proto/) at build time
  (`protobuf-maven-plugin` with `protoc` and `protoc-gen-grpc-java` downloaded by Maven). The
  `.proto` files are never copied.
- **Why a wrapper.** Ubuntu's `maven` package (3.9.12 on Ubuntu 26.04) fails with
  `Unknown packaging: hpi`. The Debian package replaces Maven's bundled Eclipse Sisu 1.0.0 with
  the system `libsisu-inject-java` 0.3.5. `maven-hpi-plugin` registers the `hpi` packaging as a
  JSR-330 `@Named` `Provider<LifecycleMapping>` (`HpiLifecycleMappingProvider`); the old Sisu
  most likely does not bind it (this mechanism is inferred, not traced). Checked by experiment: a copy of the Debian Maven with only the
  Sisu jars (and the ASM jar Sisu 1.0.0 needs) replaced by Apache's builds the plugin. There is
  no `.mvn/extensions.xml`; core extensions are not involved. The wrapper is the "only-script"
  type, so no binary jar is committed.

## Versions

| What | Version | Why |
|---|---|---|
| Plugin parent POM `org.jenkins-ci.plugins:plugin` | `6.2250.va_d01d559a_209` | Latest release |
| Jenkins baseline | `2.580.3` | Newest patch of the current LTS line (2.580.x) |
| Jenkins BOM `bom-2.580.x` | `7583.vcc321db_c34c1` | Latest for that LTS line |
| grpc-java | `1.86.0` | Latest release; transport `grpc-netty-shaded` avoids Netty conflicts with other plugins |
| protobuf-java and `protoc` | `4.37.0` | Latest stable 4.x |

Plugin dependencies: `credentials` (the mutual-TLS client certificate is a certificate
credential) and, optional, `opentelemetry` (trace propagation; versions from the BOM).

`error_prone_annotations` is excluded from the grpc dependencies (Jenkins manages an older
version, which fails the parent POM's upper-bound check); it is annotations only.

## Try it against the real service

```bash
make run-logd     # jr-logd: gRPC on 127.0.0.1:7411, health and metrics on 127.0.0.1:7410
```

Then, in Jenkins: **Manage Jenkins → System → jr-logd**, enable it, set the address to
`localhost:7411`, keep **Mode: Shadow**, and press **Test connection**. Or with JCasC:

```yaml
unclassified:
  jrLogd:
    enabled: true
    address: "localhost:7411"
    mode: SHADOW        # SHADOW (stage 1), VERIFY (stage 2) or PRIMARY (stage 3)
    deadlineSeconds: 5
    autoRollback: true                # drop one stage when a threshold is exceeded
    mismatchThresholdPercent: 0       # any mismatch trips it
    incompleteThresholdPercent: 1
    minBuildsForRates: 20
    tlsEnabled: false                 # plaintext: allowed only to a loopback address
    allowPlaintext: false             # true allows plaintext elsewhere (insecure, warned)
```

With TLS (jr-logd `[tls]` with `cert_file`, `key_file` and, for mutual TLS, `client_ca_file`),
put the client certificate and key in a *certificate* credential (**Manage Jenkins →
Credentials**, kind "Certificate"; in JCasC the type's symbol is `certificate`) and refer to it
by ID:

```yaml
unclassified:
  jrLogd:
    enabled: true
    address: "logd.example.internal:7411"
    tlsEnabled: true
    tlsServerCaCertificate: |
      -----BEGIN CERTIFICATE-----
      ...
      -----END CERTIFICATE-----
    tlsClientCredentialsId: "jr-logd-client"
```

Only the controller needs a client certificate: agents don't connect
to jr-logd. See [logd.md, TLS in the adapter](../docs/components/logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback).

With the Jenkins OpenTelemetry plugin installed, calls for a build carry its W3C `traceparent`,
so jr-logd's spans join the build's trace. Without it nothing changes.

**Test connection** uses the values in the form, checks `grpc.health.v1` (must be `SERVING`) and
`GetInfo` (must list `jr.logd.v1`), and names TLS handshake problems. The counters (matched, mismatched, incomplete, spilled and replayed bytes,
compared reads) are shown on the same page; problems are logged as warnings by
`io.github.jenkinsrust.logd.ShadowSession` and shown in **Manage Jenkins** by the
"jr-logd migration health" administrative monitor.

## Rules for adapters

From [AGENTS.md §4](../AGENTS.md#4-code-rules-for-when-code-exists):

- Only public extension points. No `@Restricted(NoExternalUse.class)` APIs and no reflection.
  `@Restricted(Beta.class)` APIs are allowed when the extension point itself is Beta (JEP-210),
  with `useBeta` set in the POM.
- Never do network I/O while holding a Jenkins lock.
- Every gRPC call has a deadline.
- Never lose data silently: fall back to stock behaviour and log.
- Configuration works in the UI and through JCasC.
