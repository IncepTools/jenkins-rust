# ADR-0006: Relocate protobuf and gRPC inside the adapter plugins

- **Status:** Accepted (implemented 2026-12-20)
- **Date:** 2026-12-20
- **Deciders:** maintainers

## Context

The Java adapters reach the Rust services over gRPC ([ADR-0002](0002-out-of-process-grpc-over-jni.md)).
`jr-common-adapter` bundles `protobuf-java` 4.37.0 and gRPC 1.86.0. Each adapter generates its own
protobuf classes (gencode 4.37.0) and takes the libraries from `jr-common-adapter`.

The compose test controller (`make up-jenkins`) showed that **every adapter fails when the
OpenTelemetry plugin is installed**:

- `jr-common-adapter` and `jr-logd-adapter` have an optional dependency on `opentelemetry`, which
  depends on `opentelemetry-api`. `opentelemetry-api` 1.54.1 bundles `protobuf-java` 4.31.1.
- The generated classes check the runtime and refuse an older one:
  `ProtobufRuntimeVersionException: gencode 4.37.0, runtime 4.31.1`. Health probe threads die
  and `jr-events` cannot start.
- The Maven tests put every jar on one flat classpath, where 4.37.0 wins, so CI cannot see this.

How core resolves a class that a plugin does not bundle (checked in the pinned `jenkins/`,
`core/src/main/java/hudson/ClassicPluginStrategy.java`, `DependencyClassLoader.findClass`): with
`PluginManager.FAST_LOOKUP` (the default) it walks the plugin's **transitive** dependencies in
dependency-first order and looks in each one's own jars directly. For `jr-logd-adapter` that
order puts `opentelemetry-api` before `jr-common-adapter`, so `com.google.protobuf` resolves to
4.31.1. A `PluginFirstClassLoader` setting only changes how a plugin loads its *own* classes, so
it would not change this lookup for the adapters that depend on `jr-common-adapter`.

The Jenkins update center has no protobuf or gRPC library plugin to depend on (checked
2026-12-20). The OpenTelemetry plugin is widely installed, and AGENTS.md rule 2 says the adapters
must never break with other plugins.

## Options considered

1. **Plugin-first class loading in `jr-common-adapter`.** Small change. Does not fix the
   dependent adapters, for the reason above. Making every adapter plugin-first with its own copy
   would give gRPC types two identities across plugins (`LinkageError`). Rejected.
2. **Match our protobuf version to whatever `opentelemetry-api` bundles.** Generate with a protoc
   no newer than the oldest runtime we might meet. Fragile: it depends on another plugin's release
   schedule, any other plugin that bundles protobuf can break us the same way, and gRPC 1.86 is
   built against a newer protobuf. Rejected.
3. **Relocate protobuf and gRPC under our own package** (for example
   `io.github.jenkinsrust.shaded.protobuf` and `...shaded.grpc`). Bundle them once, in
   `jr-common-adapter`. Every adapter's generated code and its own imports use the relocated
   names, so no other plugin's copy can ever be picked. This is the usual answer to library
   conflicts between Jenkins plugins.

## Decision

Option 3: relocate protobuf, gRPC and their direct dependencies (Guava's `com.google.common` is
already provided by core and stays as it is) inside the adapter plugins, bundled once in
`jr-common-adapter`.

## Consequences

- The adapters work whatever other plugins bundle protobuf or gRPC.
- Build: a shading step (`maven-shade-plugin` relocation) in each module, so the reactor must
  build to `package` before a dependent module compiles against `jr-common-adapter`. `mvn compile`
  alone across modules is no longer enough; `./mvnw verify` is unchanged.
- About 21 source files change their `io.grpc` and `com.google.protobuf` imports to the relocated
  names (mechanical).
- Tests: add a `RealJenkinsRule` test that installs the OpenTelemetry plugin and probes a service.
  It fails today and must pass after the change. The compose controller adds `opentelemetry` back
  to `docker/jenkins/plugins.txt`.
- The bundled jars grow by the relocated copies (protobuf and gRPC are already bundled, so the
  change in size is small).

## Implementation

What was built, and where it differs from the consequences above:

- **One shading module, not a step in each.** A new plain-jar module, `java-adapters/jr-grpc`,
  generates every package under `proto/` and runs `maven-shade-plugin` once. It relocates
  `io.grpc`, `io.perfmark` and `com.google` (protobuf, `protobuf-java-util`, gson, the Google
  common protos) to `io.github.jenkinsrust.shaded.`, except `com.google.common`,
  `com.google.thirdparty`, `com.google.errorprone` and `com.google.j2objc`. Guava and
  annotation-only jars are not bundled. Generated classes keep `io.github.jenkinsrust.proto.*`.
- `jr-common-adapter` depends on `jr-grpc` and bundles it; `hpi.strictBundledArtifacts` fails the
  build if any other jar lands in its `WEB-INF/lib`. The adapters lost their grpc and protobuf
  dependencies and their code generators. 31 source files (main and test) now import the
  relocated names.
- `jr-grpc` declares its dependencies `optional`, so the unrelocated jars never reach a plugin's
  classpath, in tests either. The in-process transport and Netty server used by the tests are
  relocated with the rest.
- Netty's native epoll libraries are left out of the jar: Netty derives their file names from
  its own package, which relocation changes, so they could never load. gRPC uses NIO.
- `OpenTelemetryCoexistenceTest` (`RealJenkinsExtension`) in `jr-common-adapter` and
  `jr-logd-adapter` failed before the change with
  `ProtobufRuntimeVersionException: … gencode 4.37.0, runtime 4.31.1` and passes after it.
  `docker/jenkins/plugins.txt` installs `opentelemetry` again.

## Revisit when

- Jenkins gains a maintained protobuf or gRPC library plugin that other plugins share.
- The adapters stop using protobuf or gRPC (for example a different transport).
