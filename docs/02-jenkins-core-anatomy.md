# 2. Jenkins core anatomy

Status: **Draft** · Checked against Jenkins `2.596-SNAPSHOT` (upstream commit `579a6e1b52`, December 2026)

This is a map of the upstream Jenkins core, limited to what this project needs. All paths are
relative to the `jenkins/` submodule (pinned to that commit; update this note when the pointer moves).

## 2.1 Build and runtime stack

| Layer | Technology | Where |
|---|---|---|
| Language | Java, JDK 21 or 25 | `CONTRIBUTING.md` |
| Build | Maven multi-module (`bom`, `core`, `war`, `cli`, `test`, `websocket/*`, `coverage`) | `pom.xml` |
| Servlet container | Jetty 12 (EE9), packaged as Winstone inside `jenkins.war` | `war/pom.xml`, `websocket/jetty12-ee9` |
| Web framework | Stapler: URL-to-object binding | `bom/pom.xml` (`stapler`, `stapler-groovy`) |
| Views | Jelly (`*.jelly`) and Groovy views, plus a JS/SCSS frontend built with webpack and yarn | `core/src/main/resources`, `src/main/js`, `src/main/scss` |
| Persistence | XStream (`hudson.util.XStream2`) writing XML through `hudson.XmlFile` | `core/src/main/java/hudson/` |
| Agent protocol | Remoting, over inbound TCP (`JnlpSlaveAgentProtocol4`), WebSocket, or SSH launchers | `remoting` dependency, `jenkins/slaves/`, `jenkins/websocket/` |
| Security | Spring Security, wrapped by Jenkins' `ACL` / `Permission` model | `spring-security-bom`, `hudson/security/` |
| Scripting | Groovy (`groovy-all`) for script console and views | `core/pom.xml` |

Size of core (rough counts): about 1,300 Java source files, about 764 Jelly views, 479
`@Extension` registrations, and about 136 extension point types.

## 2.2 The object model

```
Jenkins (jenkins.model.Jenkins, singleton, ~6,000 lines)
├── items: TopLevelItem          ← jobs and folders, each loaded from jobs/<name>/config.xml
│   └── Job
│       └── builds: RunMap       ← jenkins.model.lazy.AbstractLazyLoadRunMap
│           └── Run              ← hudson.model.Run, one per build (builds/<n>/build.xml)
│               ├── actions      ← plugin data attached to the build
│               ├── log          ← builds/<n>/log (+ log-index)
│               └── artifacts    ← through ArtifactManager
├── nodes: Node / Computer       ← controller + agents, each with Executors
├── queue: Queue                 ← hudson.model.Queue, ~3,400 lines
├── views, users, securityRealm, authorizationStrategy
└── extensions                   ← ExtensionList<T> for every extension point
```

Every one of these objects is a Java object that plugins can reach and change. That is why the
object model stays in Java (see [Vision §1.2](01-vision-and-constraints.md#12-why-not-rewrite-all-of-jenkins-in-rust)).

## 2.3 `JENKINS_HOME` on disk

```
$JENKINS_HOME/
├── config.xml                         # global configuration (XStream)
├── *.xml                              # one file per global config / plugin descriptor
├── jobs/<job>/config.xml              # job definition
├── jobs/<job>/builds/<n>/build.xml    # build record (Run + actions)
├── jobs/<job>/builds/<n>/log          # console log
├── jobs/<job>/builds/<n>/archive/     # artifacts (default ArtifactManager)
├── jobs/<job>/builds/<n>/program.dat  # Pipeline CPS checkpoint (workflow-cps)
├── fingerprints/<xx>/<yy>/<md5>.xml   # one file per fingerprint
├── nodes/<agent>/config.xml
├── users/
├── plugins/*.jpi                      # installed plugins
└── secrets/                           # master key and secrets: never read by Rust services
```

On a large installation this means **millions of small files**. Most of the startup and heap
cost comes from reading and holding them.

## 2.4 Startup sequence

`hudson.init.InitMilestone` defines the boot steps:

```
STARTED → PLUGINS_LISTED → PLUGINS_PREPARED → PLUGINS_STARTED → EXTENSIONS_AUGMENTED
        → SYSTEM_CONFIG_LOADED → SYSTEM_CONFIG_ADAPTED → JOB_LOADED → JOB_CONFIG_ADAPTED → COMPLETED
```

`JOB_LOADED` unmarshals every job's `config.xml`. That is usually the longest step on a large
controller and the first one Phase 0 should measure.

## 2.5 Hot paths and the extension points that touch them

These are the places where the controller spends I/O, memory, or lock time, and the
existing extension point (if any) through which a Rust service could take over.

| Hot path | Core code | Existing extension point | Who owns the point |
|---|---|---|---|
| Console logs, freestyle | `Run.getLogFile()`, `getLogInputStream()`, `getLogText()`, `hudson.console.AnnotatedLargeText` | **None**: freestyle logs always go to `builds/<n>/log` | Core: would need a JEP |
| Console logs, Pipeline | `workflow-api` plugin | `org.jenkinsci.plugins.workflow.log.LogStorage` (JEP-210) | `workflow-api` plugin |
| Artifacts | `jenkins.model.ArtifactManager`: `archive()`, `root()`, `delete()`, `onLoad()` | `ArtifactManagerFactory` (JEP-202) | Core |
| Fingerprints | `hudson.model.Fingerprint`, `jenkins.fingerprints.FingerprintStorage`: `save()`, `load()`, `delete()`, `iterateAndCleanupFingerprints()` | `FingerprintStorage` (JEP-226) | Core |
| Build history | `jenkins.model.lazy.AbstractLazyLoadRunMap`, `LazyBuildMixIn`, `BuildReference` | **None**: loading is hard-coded to the filesystem | Core: would need a JEP |
| Queue scheduling | `Queue.maintain()` under a single `ReentrantLock` | `QueueTaskDispatcher`, `QueueSorter`, `QueueListener` (policy only, not storage) | Core |
| Webhooks and SCM events | Plugin endpoints (for example `/github-webhook/`), `jenkins.scm.api.SCMEvent` | `SCMEvent` listeners in `scm-api` | Plugins |
| Job and config load | `hudson.XmlFile`, `XStream2` | **None** | Core |

The two "None" rows marked *would need a JEP* are the Phase 2 work. Everything else can be
done from plugins in Phase 1 (see [Roadmap](04-roadmap.md)).

## 2.6 Upstream development basics

```bash
cd jenkins
mvn -am -pl war,bom -Pquick-build clean install   # build war/target/jenkins.war without tests
mvn -pl war hpi:run                               # dev instance; JENKINS_HOME = war/work
```

- CI for core runs from the `Jenkinsfile` at the repository root on ci.jenkins.io.
- The Acceptance Test Harness can be run locally with `ath.sh`.
- Changes need a changelog label on the pull request (`.github/workflows/require-changelog-label.yml`).

## 2.7 Things to re-check before each phase

Upstream moves quickly. Before a phase starts, re-check:

- the JDK and Jetty versions in `pom.xml` and `war/pom.xml`,
- the current method signatures of the extension points in §2.5,
- whether upstream has added a storage extension point since this was written (search open JEPs
  and the Platform SIG),
- the current LTS line, which is the oldest version adapters will support.
