# 1. Vision and constraints

Status: **Draft**

## 1.1 The vision

A large Jenkins controller should start in seconds, use a predictable amount of memory, and keep
the UI responsive during heavy builds, while running every plugin it runs today.

Jenkins Rust gets there by moving the **I/O-heavy and data-heavy subsystems** of the controller
into small Rust services. Plugin execution, the UI, and Pipeline stay in Java.

## 1.2 Why not rewrite all of Jenkins in Rust?

That was the first idea. It does not hold up, for four reasons.

### Reason 1: plugins are compiled against core's Java classes

Plugins don't call core through a narrow API. They **extend core classes and call their
methods directly**. A typical plugin:

- subclasses `hudson.model.Builder`, `hudson.tasks.Publisher`, `hudson.model.Job`,
  `hudson.slaves.Cloud`, and others,
- registers with `@Extension` (core alone has 479 `@Extension` uses and about 136 extension
  point types),
- reads and changes `hudson.model.Run`, `Queue`, `Node`, `Computer`, and `Jenkins.get()`,
- often depends on internal behaviour that was never meant to be public.

To run those plugins, a Rust core would have to provide every one of those Java classes with the
same behaviour, inside a JVM. That is the Java core again.

### Reason 2: the UI is tied to Java objects

Jenkins pages are served by **Stapler**, which turns a URL like `/job/foo/42/console` into a
chain of Java method calls (`getJob("foo").getBuildByNumber(42)`). Pages are rendered by
**Jelly** and **Groovy** view scripts that read fields of those Java objects. Core alone ships
about 764 Jelly views, and every plugin adds its own.

### Reason 3: persistence is Java serialization in XML form

Everything in `JENKINS_HOME` (`config.xml`, `build.xml`, plugin settings) is written by
**XStream**, which maps Java class and field names straight into XML. Reading those files means
knowing the Java classes that wrote them, including classes from plugins.

### Reason 4: agents and Pipeline run Java

- **Remoting** (the agent protocol) sends serialized Java objects, including code to run
  (`Callable`s), from controller to agent. An agent must be a JVM.
- **Pipeline** (`workflow-cps`) runs Jenkinsfile Groovy on the controller and checkpoints it
  with Java serialization (`program.dat`).

### And Java is rarely the bottleneck

The pain points of big controllers come from design, not the language:

| Pain point | Real cause | Would a Rust core fix it? |
|---|---|---|
| Slow startup | Unmarshalling thousands of XML files | Only by changing the storage format, which Java can do too |
| Large heap | Build records and actions kept as objects | Only by changing the data model |
| Slow history pages | Walking build directories on disk | Only with an index |
| Log I/O | Logs streamed through controller disk | Only by moving logs off the controller |
| Slow plugins | Plugin code | No: plugins stay Java |

**Conclusion:** the gains come from **changing storage and data flow**. Rust is a very good tool
for building those new storage and streaming services: low memory, no GC pauses, high
throughput, and memory safety. It is not a reason to replace the plugin host. See
[ADR-0001](adr/0001-incremental-strangler-over-rewrite.md).

## 1.3 What "compatible" means here

A component is **compatible** only if all of the following hold with it enabled:

1. **Plugins:** no plugin needs to be changed or recompiled. Checked with the Plugin
   Compatibility Tester (PCT) against the top plugins by install count.
2. **`JENKINS_HOME`:** an existing home directory works without manual migration, and data can be
   exported back to the stock format.
3. **Behaviour:** URLs, REST API responses (`/api/json`, `/api/xml`), CLI commands, and UI pages
   look and behave the same. Checked with the Acceptance Test Harness (ATH).
4. **Agents:** inbound (TCP or WebSocket) and outbound (SSH) agents connect and run builds unchanged.
5. **Security:** the same permission checks apply. A user who can't see a job can't reach its
   logs, artifacts, or history through a Rust service.
6. **Rollback:** disabling the component returns the controller to stock behaviour with no
   data loss.

## 1.4 Goals

| # | Goal | Measured by |
|---|---|---|
| G1 | Lower controller heap on large installations | Heap after full GC, same workload, before and after |
| G2 | Faster controller startup | Time from process start until `Jenkins is fully up and running` |
| G3 | Lower controller disk I/O during builds | Write bytes per build, I/O wait |
| G4 | Faster history, log and artifact pages | p50 and p99 page latency |
| G5 | Stay responsive during webhook storms | Event-to-queue latency at N events/sec |
| G6 | Zero plugin breakage | PCT and ATH results |

Target numbers for G1–G5 are set **after** Phase 0, from measured baselines. Numbers set before
measuring would be guesses.

## 1.5 Non-goals

- Replacing the controller's Java runtime. That is an optional Phase 3 research track, not a commitment.
- A Rust agent, or a new agent protocol.
- A new UI, or changes to the Pipeline DSL.
- Performance work inside individual plugins.
- Supporting Jenkins versions older than the current LTS line.

## 1.6 Constraints

- **Upstream first:** new extension points in core are written in Java and proposed through the
  Jenkins Enhancement Proposal (JEP) process. This project never ships a modified Jenkins core.
- **Opt-in:** every component is off by default and enabled through Jenkins configuration
  (including Configuration as Code).
- **No new single point of failure:** if a Rust service is down, the controller degrades in a
  documented way. It does not hang or lose data. See [Architecture §3.7](03-architecture.md#37-failure-modes).
- **Operable by ordinary Jenkins admins:** one static binary per service, a container image,
  Prometheus metrics, structured logs.
