# Java adapters

Status: **In progress** · four adapters built (`jr-logd-adapter`, `jr-artifacts-adapter`,
`jr-fingerprints-adapter`, `jr-events-adapter`) on the shared library plugin `jr-common-adapter`.
Operators: see the [user guide](../docs/user-guide/README.md)

Thin Jenkins plugins that connect Jenkins extension points to the Rust services over gRPC
([architecture §3.3](../docs/03-architecture.md#33-java-adapters-planned)). An adapter contains
no business logic beyond permission checks, mapping, and fallback. With an adapter switched off,
Jenkins behaves exactly like stock ([migration plan §10.1](../docs/10-migration-plan.md#101-what-no-functional-change-means)).

| Plugin | Extension point | Service | Status |
|---|---|---|---|
| [`jr-common-adapter`](jr-common-adapter/) | none (library) | any | Shared code for every adapter; does nothing by itself |
| [`jr-logd-adapter`](jr-logd-adapter/) | `LogStorageFactory` (workflow-api, JEP-210) | `jr-logd` | Stages 1 to 3, spill and replay, automatic rollback ([design](../docs/components/logd.md#java-adapter-implemented-stages-1-to-3-automatic-rollback)) |
| [`jr-artifacts-adapter`](jr-artifacts-adapter/) | `ArtifactManagerFactory` (core, JEP-202) | `jr-artifacts` | Stages 1 to 3, automatic rollback ([design](../docs/components/artifacts.md#java-adapter-implemented-stages-1-to-3-automatic-rollback)) |
| [`jr-fingerprints-adapter`](jr-fingerprints-adapter/) | `FingerprintStorage` (core, JEP-226) | `jr-fingerprints` | Stages 1 to 3, sync and backfill, automatic rollback ([design](../docs/components/fingerprints.md#adapter)) |
| [`jr-events-adapter`](jr-events-adapter/) | `PluginServletFilter` (core, observation only); forwards over the SCM plugins' own HTTP endpoints; fires `SCMEvent`s through scm-api's `fireNow` (Native, optional) | `jr-events` | Observe, Deliver and Native stages, automatic rollback ([design](../docs/components/events.md#adapter)) |

## `jr-fingerprints-adapter`

JEP-226 `FingerprintStorage` on `jr-fingerprints` (package `io.github.jenkinsrust.fingerprints`),
off by default. Stages 1 and 2 keep core's stock file storage configured and copy every stock save
in the background (`StockSaveListener`, `ShadowCopier`); a daily sync (`FingerprintSync`, also
**Sync now**) backfills, removes copies of deleted fingerprints and, from `VERIFY` up, compares.
Stage 3 starts only when an administrator selects `JrFingerprintStorage` in core's
**Fingerprints** section (JCasC `fingerprints: storage: jrFingerprintStorage`); core then moves
fingerprints out of the stock files as they load. There is no way back from stage 3 until an
export exists. Settings: `unclassified: jrFingerprints:`. Design and limits:
[docs/components/fingerprints.md](../docs/components/fingerprints.md#adapter).

```bash
./mvnw -B -ntp -pl jr-fingerprints-adapter -am verify
```

## `jr-artifacts-adapter`

JEP-202 `ArtifactManagerFactory`, `ArtifactManager` and `VirtualFile` on `jr-artifacts` (package
`io.github.jenkinsrust.artifacts`), off by default. It takes part only when it is enabled
(`unclassified: jrArtifacts:`) **and** listed under **Artifact Management for Builds**
(`unclassified: artifactManager: artifactManagerFactories: [jrArtifacts]`). In every stage the
stock `StandardArtifactManager` archives first and its archive is kept; the files are then copied
from the controller to jr-artifacts in the background (`ShadowCopier`, `Uploader`) and compared
when the build is finalized. `VERIFY` also reads verified copies back and compares them; `PRIMARY`
serves verified builds from jr-artifacts (`RustVirtualFile`) with stock fallback. Uploads run on
the controller for stages 1 to 3; presigned URLs are an open decision. Design and limits:
[docs/components/artifacts.md](../docs/components/artifacts.md#java-adapter-implemented-stages-1-to-3-automatic-rollback).

```bash
./mvnw -B -ntp -pl jr-artifacts-adapter -am verify
```

## `jr-events-adapter`

Consumes the `jr-events` webhook gateway (package `io.github.jenkinsrust.events`), off by default;
while off it makes no gRPC call, starts no thread and installs no filter. One daemon thread
(`EventsSubscriber`) keeps a `Subscribe` stream open, with reconnect and backoff, and handles events
in queue order. `OBSERVE` (jr-events' default `observe` mode) compares each `observe_only` event
with the deliveries the stock endpoints received (`StockWebhookFilter`, `ObservationLedger`) and
acknowledges it; it never forwards. `DELIVER` re-posts each event that is not `observe_only`, byte
for byte with its signature headers, to the endpoint path configured for its provider
(`EventForwarder`), and acknowledges it only after a 2xx answer. Nothing plugin-specific: the paths
are settings. `NATIVE` (`mode: NATIVE`, never the default) first offers each event to the
`NativeEventFactory` extensions and fires the SCM event one of them builds through scm-api (an
optional dependency); the adapter ships no factory, so events no factory takes are forwarded as in
`DELIVER`. Settings: `unclassified: jrEvents:`. Design, supported providers and limits:
[docs/components/events.md](../docs/components/events.md#adapter).

```bash
./mvnw -B -ntp -pl jr-events-adapter -am verify
```

## Layout

```text
java-adapters/
├── pom.xml                 # build aggregator only (modules, build order); not a parent POM
├── mvnw, mvnw.cmd, .mvn/   # Maven wrapper for the whole reactor
├── jr-grpc/                # plain jar: generated contracts + relocated grpc-java and protobuf
├── jr-common-adapter/      # library plugin: io.github.jenkinsrust.common
├── jr-logd-adapter/        # jr-logd adapter: io.github.jenkinsrust.logd
├── jr-artifacts-adapter/   # jr-artifacts adapter: io.github.jenkinsrust.artifacts
├── jr-fingerprints-adapter/ # jr-fingerprints adapter: io.github.jenkinsrust.fingerprints
└── jr-events-adapter/      # jr-events adapter: io.github.jenkinsrust.events
```

What lives where (the table shows `jr-logd-adapter`; the other three follow the same split, see
their sections above):

| `jr-common-adapter` (`io.github.jenkinsrust.common`) | `jr-logd-adapter` (`io.github.jenkinsrust.logd`) |
|---|---|
| `GrpcChannels`, `ChannelSettings`, `ChannelTarget`: channel building, TLS, mutual TLS with a Credentials-plugin certificate credential, the loopback-only plaintext rule, readable TLS errors | `LogdLogStorageFactory`, `ShadowSession`, `TeeLogStorage`, `TeeOutputStream`, `VerifyingReadStorage`, `PrimaryReadStorage`, `VerifiedMarker`, `ShadowStats`, `LogdRunListener`, `InertLogStorageFactory`: everything about Pipeline logs, spill and replay |
| `ServiceConnection`, `ServiceHealth`, `ServiceHealthProbe`: shared channel, deadlines on every stub, `grpc.health.v1` probe, `GetInfo` minimum-version check, cached health, call recording for the service rollback triggers (judged after every probe) | `LogdConnection`, `LogdHealthProbe`: the jr-logd names (`jr.logd.v1`, `jr.logd.v1.LogService`), the 8 MiB message limit, `LogService` stubs |
| `AbstractServiceConfiguration`: the connection settings (`enabled`, `address`, `deadlineSeconds`, `tlsEnabled`, `tlsServerCaCertificate`, `tlsClientCredentialsId`, `allowPlaintext`) and the service rollback trigger settings (`errorRateThresholdPercent`, `errorRateWindowMinutes`, `latencyBudgetMillis`, `bulkLatencyBudgetMillis`, `latencyBudgetMultiplier`, `latencyWindowMinutes`, `minCallsForServiceRates`, with shared help files), their form checks and **Test connection** | `JrLogdConfiguration` (`@Symbol("jrLogd")`): mode, rollback thresholds and state, `config.jelly`, help files |
| `Traceparent`, `TraceparentSource` (extension point), `OpenTelemetryTraceparentSource` (optional) | `OpenTelemetryIntegration`: only the OpenTelemetry log-storage coexistence rule |
| `MigrationLadder`, `RollbackGuard`, `ServiceCallMonitor`, `SlidingWindowCounter`: stages as an enum, effective stage, the §10.3 triggers (mismatch and incomplete rates, service error rate, p99 latency, version mismatch; [as built](../docs/10-migration-plan.md#automatic-rollback-triggers)) in fixed-size windows, and one-stage rollback | `Mode` (`SHADOW`, `VERIFY`, `PRIMARY`), `MigrationGuard`: event names and the link to `JrLogdConfiguration` |
| `AbstractMigrationMonitor`: administrative monitor with **Reset after review** | `LogdMigrationMonitor` and its `message.jelly` |

The stubs generated from [`../proto`](../proto/) (every package, `io.github.jenkinsrust.proto.*`)
live in `jr-grpc`, not in either plugin. See [Relocated gRPC and protobuf](#relocated-grpc-and-protobuf).

## Build

Requirements: Java 21 and network access to Maven Central and `repo.jenkins-ci.org`. Use the
**Maven wrapper** from this directory; it downloads Apache Maven 3.9.16 once (checksum-verified)
into `~/.m2/wrapper`. CI runs the same command ([`java-adapters.yml`](../.github/workflows/java-adapters.yml)).

```bash
cd java-adapters
./mvnw -B -ntp verify                           # both plugins: stubs, tests, SpotBugs, packaging
./mvnw -B -ntp -pl jr-logd-adapter -am verify   # one adapter and what it needs
# Local Jenkins with the adapter (standard hpi goal; not run in CI): install the library first.
./mvnw -B -ntp -pl jr-common-adapter install -DskipTests
(cd jr-logd-adapter && ../mvnw -B -ntp hpi:run)
```

- The reactor builds `jr-grpc`, then `jr-common-adapter`, then the adapters. The relocation
  happens when `jr-grpc` is packaged, and an adapter's tests run Jenkins with the packaged
  `jr-common-adapter.hpi`, so build through a phase that packages (`package` or `verify`).
  `./mvnw compile` or `./mvnw test` alone can't resolve the relocated classes unless they are
  installed in `~/.m2`.
- If you built `jr-common-adapter` before ADR-0006, run `./mvnw -B -ntp clean verify` once: the
  plugin packaging reuses the exploded `target/jr-common-adapter/WEB-INF/lib`, which still holds
  the unrelocated grpc and protobuf jars of the old build.
- If you built `jr-logd-adapter` before the split, delete `jr-logd-adapter/target` once: the
  plugin packaging reuses the exploded `target/jr-logd-adapter/WEB-INF/lib`, which still holds the
  grpc jars of the old build.
- The gRPC stubs are generated from [`../proto`](../proto/) at build time, all of them in
  `jr-grpc` (`protobuf-maven-plugin` with `protoc` and `protoc-gen-grpc-java` downloaded by
  Maven). The `.proto` files are never copied. Each class exists once, in `jr-grpc`, which only
  `jr-common-adapter` bundles: two plugins with the same class would load it twice, in different
  class loaders.
- **Why a wrapper.** Ubuntu's `maven` package (3.9.12 on Ubuntu 26.04) fails with
  `Unknown packaging: hpi`. The Debian package replaces Maven's bundled Eclipse Sisu 1.0.0 with
  the system `libsisu-inject-java` 0.3.5. `maven-hpi-plugin` registers the `hpi` packaging as a
  JSR-330 `@Named` `Provider<LifecycleMapping>` (`HpiLifecycleMappingProvider`); the old Sisu
  most likely does not bind it (this mechanism is inferred, not traced). Checked by experiment: a copy of the Debian Maven with only the
  Sisu jars (and the ASM jar Sisu 1.0.0 needs) replaced by Apache's builds the plugin. There is
  no `.mvn/extensions.xml`; core extensions are not involved. The wrapper is the "only-script"
  type, so no binary jar is committed.

## Packaging decision: a library plugin

`jr-common-adapter` is a Jenkins plugin (`<packaging>hpi</packaging>`) that bundles `jr-grpc`
(grpc-java, Netty (shaded), protobuf and the generated stubs, relocated) and the shared code. Each adapter is a plugin that depends on it.
Jenkins then loads grpc-java once, in the library's class loader, and every adapter sees it
through its plugin dependency. The alternatives were worse: a plain jar bundled into each adapter
would put a 20 MB copy of grpc-java and Netty in every adapter, loaded once per adapter. The
relocated `jr-grpc` jar is bundled once, here, for the reason in the next section.

This is the pattern of the Jenkins "API plugins". What was checked, in the local Maven repository
and in this build (not in the update center):

| Check | Result |
|---|---|
| `io.jenkins.plugins:okhttp-api:5.5.0-242.v1482d48d3ea_3` | `<packaging>hpi</packaging>`; its `.hpi` bundles `okhttp`, `okio` and the Kotlin standard library in `WEB-INF/lib` |
| `io.jenkins.plugins:opentelemetry:3.1605.v37c3e29857e5`, which depends on `okhttp-api` (compile scope) | its `.hpi` bundles no okhttp or okio jar: it uses the API plugin's copy |
| `io.jenkins.plugins:opentelemetry-api:1.54.1.104.vec5757c3b_6b_8` | also `<packaging>hpi</packaging>`, wrapping the OpenTelemetry Java API the same way |
| This build | `jr-common-adapter.hpi` bundles two jars, `jr-common-adapter.jar` and `jr-grpc.jar` (about 13 MB; `hpi.strictBundledArtifacts` fails the build on any other); each adapter's `.hpi` bundles only its own jar (under 100 KB) and its manifest has `Plugin-Dependencies: jr-common-adapter:…` |
| `maven-hpi-plugin` 3.1841 (bytecode of `AbstractHpiMojo`) | a library is left out of `WEB-INF/lib` when the first step of its dependency trail is a plugin dependency, that is a dependency whose POM has `hpi` or `jpi` packaging |

Not checked: whether a Jenkins plugin that wraps grpc-java exists in the update center. If one
appears and is maintained, the library could depend on it instead of bundling grpc-java.

Rules that follow from it:

- An adapter depends on `jr-common-adapter` and declares **no** grpc-java or protobuf
  dependency, generator or version of its own, not even for tests: the in-process transport and
  the Netty server its tests use are in `jr-grpc` too.
- Code imports `io.github.jenkinsrust.shaded.io.grpc.*` and
  `io.github.jenkinsrust.shaded.com.google.protobuf.*`, never `io.grpc` or `com.google.protobuf`.
- The library's public classes are an API between this project's plugins, not a stable API for
  other plugins. `TraceparentSource` is the one extension point meant for other plugins.

## Relocated gRPC and protobuf

[ADR-0006](../docs/adr/0006-relocate-protobuf-and-grpc-in-adapters.md). Jenkins core resolves a
class a plugin does not bundle by looking in its plugin dependencies first. The OpenTelemetry
plugin's `opentelemetry-api` bundles an older `protobuf-java` (4.31.1), so with it installed the
adapters' generated classes got that runtime and failed with `ProtobufRuntimeVersionException`.

`jr-grpc` is a plain jar (no plugin parent) that generates every package under `proto/` and then
runs `maven-shade-plugin`. It copies grpc-java, Netty (already shaded by grpc), perfmark,
protobuf, `protobuf-java-util`, gson and the Google common protos into itself and renames
`io.grpc`, `io.perfmark` and `com.google.*` to `io.github.jenkinsrust.shaded.…`. Not relocated
and not bundled: Guava (`com.google.common`, provided by core) and annotation-only jars. No other
plugin can contain these names, so no other plugin's copy can be picked.

- Generated classes keep their own package, `io.github.jenkinsrust.proto.*`.
- `jr-grpc` declares its dependencies `optional`, so the unrelocated jars never reach the
  plugins' classpaths, even in tests.
- Netty's native epoll library is left out: Netty finds it by a name derived from its own package,
  which relocation changes. gRPC uses the NIO transport instead.
- `OpenTelemetryCoexistenceTest` in `jr-common-adapter` and `jr-logd-adapter` starts a real
  Jenkins (`RealJenkinsExtension`) with the OpenTelemetry plugin and loads a generated message
  through the plugin class loader. The flat test classpath of the other tests cannot show this.

## Build layout decision: one aggregator, standard parents

`java-adapters/pom.xml` is a build aggregator only: it lists the modules and Maven orders them by
their dependencies. It is **not** their parent. Each plugin keeps
`org.jenkins-ci.plugins:plugin` as its parent, as AGENTS.md §4 asks, so each module is a normal
plugin build that could be released or moved on its own. The cost is a few repeated lines in each
module's POM (Jenkins baseline, BOM, repositories). The grpc and protobuf versions are only in `jr-grpc`.

Separate builds were worse: `jr-logd-adapter` would need `jr-common-adapter` installed in
`~/.m2` first, CI would need two ordered jobs, and a change to the library could not be tested
with its adapters in one command. A shared parent POM between the plugins and
`org.jenkins-ci.plugins:plugin` would remove the repeated lines, but every module would then
inherit from a project POM instead of the standard one.

## Adding the next adapter

For example `jr-artifacts-adapter` (`ArtifactManagerFactory`, service `jr-artifacts`):

1. Add the module to `java-adapters/pom.xml`. Copy `jr-logd-adapter/pom.xml` and depend on
   `jr-common-adapter` `${project.version}`. `jr-grpc` already generates every package under
   `proto/`, so a new `.proto` package needs no build change.
2. `XxxConnection extends ServiceConnection`, an `@Extension`: return the service name
   (`jr-artifacts`), the required API (`jr.artifacts.v1`), the health name
   (`jr.artifacts.v1.ArtifactService`), your configuration, and a channel built with
   `GrpcChannels.newChannel(target, maxInboundMessageBytes)` through a static factory that tests
   can replace. Make stubs with `withCallDefaults(XxxGrpc.newBlockingStub(channel()), traceparent)`,
   so each call has the deadline and the build's traceparent. Add a `@Terminator` that calls
   `close()`.
3. `XxxConfiguration extends AbstractServiceConfiguration`, with `@Extension`, your own
   `@Symbol`, `load()` in the constructor, `config.jelly` (copy the connection entries and the
   **Test connection** button from `JrLogdConfiguration/config.jelly`) and the help files. Its
   class name becomes the saved file name and JCasC must keep working: never rename it later.
4. `XxxHealthProbe extends ServiceHealthProbe`, with `checkRollbackTriggers()` calling your
   guard's `RollbackGuard.checkServiceTriggers()`. Decide from `connection.isUp()` only, never
   from a network call, so a build-time decision does no I/O under a Jenkins lock. Make every stub
   with `withCallDefaults` (or `withCallRecording` for a stream without a deadline) so its calls
   count for the service triggers; override `callKind` to return `CallKind.BULK` for data reads
   (one page or chunk per message, timed to the first message) and `CallKind.UNTIMED` for unary
   calls whose time grows with the data they send. Unary calls default to `CONTROL`, streams to
   `UNTIMED` (a stream may wait for new data).
5. If the adapter has migration stages: an enum ordered lowest first, a `RollbackGuard` with a
   `Policy` over your configuration (including `serviceProblem()` and `restartServiceWindows()`,
   which delegate to your connection), the service trigger entries in `config.jelly`, and a monitor extending `AbstractMigrationMonitor` with its
   own `message.jelly`.
6. Tests: a fake service in-process, as `jr-logd-adapter`'s `FakeLogService`, which also serves
   `grpc.health.v1` and `jr.common.v1.InfoService`; a JCasC round trip; the failure modes of
   [architecture §3.7](../docs/03-architecture.md#37-failure-modes).

## Versions

Both plugins use the same versions.

| What | Version | Why |
|---|---|---|
| Plugin parent POM `org.jenkins-ci.plugins:plugin` | `6.2250.va_d01d559a_209` | Latest release |
| Jenkins baseline | `2.580.3` | Newest patch of the current LTS line (2.580.x) |
| Jenkins BOM `bom-2.580.x` | `7583.vcc321db_c34c1` | Latest for that LTS line |
| grpc-java (set in `jr-grpc` only) | `1.86.0` | Latest release; transport `grpc-netty-shaded` avoids Netty conflicts with other plugins |
| protobuf-java and `protoc` (set in `jr-grpc` only) | `4.37.0` | Latest stable 4.x |

Plugin dependencies, versions from the BOM:

- `jr-common-adapter`: `credentials` (the mutual-TLS client certificate is a certificate
  credential) and, optional, `opentelemetry` (trace propagation).
- `jr-logd-adapter`: `jr-common-adapter`, `workflow-api` and, optional, `opentelemetry`
  (coexistence with its log storage).

`error_prone_annotations` is not bundled (Jenkins manages an older version, which fails the
parent POM's upper-bound check); it is annotations only, and each plugin has it as `provided`.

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
    errorRateThresholdPercent: 1      # service errors above 1 %...
    errorRateWindowMinutes: 5         # ...over 5 minutes
    latencyBudgetMillis: 10           # control-plane calls (docs/10-migration-plan.md §10.3); raise for another host
    bulkLatencyBudgetMillis: 25       # bulk reads, time to the first page or chunk
    latencyBudgetMultiplier: 2        # p99 above 2 x the budget...
    latencyWindowMinutes: 15          # ...over 15 minutes
    minCallsForServiceRates: 100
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
- Never rename what Jenkins saves: the global configuration's class name (file name and XML
  root element), its field names (XML elements and JCasC keys), its `@Symbol`, the names of
  enum constants saved in it, and an administrative monitor's class name (its ID). Moving a
  field to `AbstractServiceConfiguration` is safe: XStream saves inherited fields under the same
  element names. `jr-logd-adapter`'s `ConfigurationCompatibilityTest` loads the original
  `casc.yaml` and a saved XML file written before the split, and checks both give the same settings.
