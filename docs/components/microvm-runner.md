# MicroVM runner toggle: run a build in an isolated microVM when the user turns it on

Status: **Draft** · Plugin `jr-microvm-cloud` · Phase 1 (Kata backend) → Phase 2 (`jr-vmm` backend)

## Summary

Users get a **toggle**: "Run this build in an isolated microVM". When it is **on**, every
part of the build that needs an executor (the whole freestyle build, or each Pipeline `node {}` block)
runs on a fresh, single-use microVM agent that is destroyed afterwards. When it is **off**, the
plugin does nothing and Jenkins behaves exactly as stock.

Admins control where the toggle is available, can switch it on by default, and can make it
**required**, for example for pull requests from forks.

Background on microVMs and backends: [MicroVM isolation](../11-microvm-isolation.md).

---

## 1. Where the toggle lives

| Level | UI | Pipeline / JCasC | Who sets it |
|---|---|---|---|
| **Global** | Manage Jenkins → MicroVM runner | `unclassified.jrMicrovm.mode` (JCasC) | Admin |
| **Folder** | Folder → Configure → "MicroVM runner" | `properties { microvmRunner(mode: 'on') }` (folder JCasC / Job DSL) | Folder admin |
| **Job** | Job → Configure → checkbox "Run builds in an isolated microVM" | Declarative: `options { microvm() }` · Scripted: `properties([microvm()])` | Job owner |
| **Stage / block** | – | Declarative: `agent { microvm { ... } }` · Scripted: `microvmNode(...) { }` | Pipeline author |
| **Per build** | "Build with Parameters" → boolean `JR_MICROVM` (only if allowed) | `build job: 'x', parameters: [booleanParam(name: 'JR_MICROVM', value: true)]` | Whoever starts the build |

### Global modes

| Mode | Meaning |
|---|---|
| `disabled` (default) | Plugin inactive. All toggles hidden. **Stock behaviour.** |
| `opt-in` | Toggle available; off unless a folder, job, Pipeline or build turns it on |
| `default-on` | On unless a folder, job or Pipeline turns it off |
| `required` | Always on; lower levels can't turn it off |

### Policy rules (admin, optional)

Rules that force the toggle on without job changes:

| Rule | Example |
|---|---|
| Untrusted change requests | Multibranch builds of pull requests from forks (`scm-api`: change request head whose origin is a fork) |
| Folder list | Everything under `/sandbox/**` |
| Label list | Any build asking for label `untrusted` |
| User list / group | Builds started manually by users in group `contractors` |

Every forced decision is shown on the build page with the rule that caused it.

## 2. How the toggle is resolved

For each queue item, the plugin computes **effective mode** once, when the item enters the queue:

```
if global == disabled:                 → OFF  (plugin does nothing at all)
if global == required or a policy rule matches:
                                       → REQUIRED
else, the most specific explicit value wins:
   per-build param  >  stage/block directive  >  job option  >  folder  >  global default
   (per-build param only counts if the admin allows build-time override)
```

| Result | Effect |
|---|---|
| `OFF` | Nothing added. Stock scheduling. |
| `ON` | Item may only run on a microVM agent; one is provisioned on demand |
| `REQUIRED` | Same as `ON`, and **cannot** be overridden; if microVMs are unavailable the item waits, it never falls back to a normal agent |

The resolution, and where each value came from, is stored on the build as an action
(`MicrovmDecisionAction`) and shown on the build page: "Ran in microVM (required by policy: fork PR)".

## 3. How it hooks into Jenkins

Only existing core extension points are used (checked against the `jenkins/` checkout):

| Need | Extension point | What the plugin does |
|---|---|---|
| Know the build behind a queue item, including Pipeline `node {}` blocks | `SubTask.getOwnerExecutable()` / `getOwnerTask()` | Reads the toggle from the owning build or job |
| Keep toggled builds off normal agents | `hudson.model.queue.QueueTaskDispatcher.canTake(Node, BuildableItem)` | For `ON`/`REQUIRED` items: block every node that is not a microVM agent (`CauseOfBlockage`: "waiting for microVM") |
| Keep normal builds off microVM agents | Same dispatcher | microVM agents accept only toggled items (one item, then destroyed) |
| Provision a microVM for the requested label | `hudson.slaves.Cloud`: `canProvision(CloudState)`, `provision(CloudState, int)` | Provision only when waiting toggled items need this label; the new agent advertises the requested label atoms + `jr-microvm` |
| Job checkbox | `hudson.model.JobProperty` | Stores the job-level value |
| Folder setting | `AbstractFolderProperty` (cloudbees-folder plugin) | Stores the folder-level value |
| Declarative `agent { microvm {} }` | `DeclarativeAgent` extension (pipeline-model-definition plugin) | Maps to a microVM `node` with an image profile |
| Scripted `microvmNode {}` | Pipeline step (workflow-step-api) | Wraps `node` and marks the block as `ON` |

**Why a dispatcher and not label rewriting:** existing label expressions like
`node('linux && maven')` stay exactly as written. The dispatcher only narrows *which* nodes may take
the item, and the cloud provisions a VM that satisfies the original label. When the toggle is off,
the dispatcher returns `null` (no opinion) for every item, which is indistinguishable from stock.

### Sequence (toggle on, Pipeline)

```
user starts build ──► Queue: item for node('maven')
                        │
                        ├─ jr dispatcher: effective mode = ON → block all non-microVM nodes
                        │
                        ├─ NodeProvisioner asks clouds → jr-microvm-cloud.canProvision('maven') = true
                        │       └─ backend (Kata or jr-vmm): start VM from image profile for 'maven'
                        │
                        ├─ VM agent connects (WebSocket), labels: maven, jr-microvm, jr-vm-<id>
                        ├─ dispatcher allows item on this agent only
                        ├─ node {} block runs inside the VM
                        └─ block ends → agent terminated → VM and disks destroyed
```

## 4. Image profiles: what runs inside the VM

The admin maps **labels to image profiles**:

```yaml
# JCasC
unclassified:
  jrMicrovm:
    mode: opt-in
    allowBuildOverride: true
    backend:
      kata:                         # Phase 1
        namespace: jenkins-microvm
        runtimeClassName: kata-fc
    profiles:
      - name: default
        image: registry.example.com/ci/base:2026.12   # contains JDK for the agent
        cpus: 2
        memory: 4Gi
        disk: 20Gi
        egress: [ "controller", "registry.example.com", "github.com" ]
      - name: maven
        labels: [ "maven", "java" ]
        image: registry.example.com/ci/maven:3.9-jdk21
        cpus: 4
        memory: 8Gi
        caches: [ "maven-readonly" ]
      - name: docker
        labels: [ "docker" ]
        image: registry.example.com/ci/docker-in-vm:27
        cpus: 4
        memory: 8Gi
    policies:
      forceForForkPullRequests: true
      forceForFolders: [ "sandbox/**" ]
    unavailable: wait            # wait | fail   (REQUIRED always waits)
    maxConcurrentVMs: 50
```

Declarative override within the limits the admin allows:

```groovy
pipeline {
  agent none
  options { microvm() }                       // whole Pipeline: toggle on
  stages {
    stage('Build') {
      agent { label 'maven' }                 // → 'maven' profile, in a microVM
      steps { sh 'mvn -B verify' }
    }
    stage('Image') {
      agent { microvm { profile 'docker'; cpus 8 } }   // explicit profile + size
      steps { sh 'docker build -t app .' }
    }
  }
}
```

Users can't raise CPU, memory or egress beyond the profile's admin-set maximums.

## 5. Behaviour when microVMs are unavailable

| Situation | `ON` (user choice) | `REQUIRED` (admin/policy) |
|---|---|---|
| Backend down or at capacity | `unavailable: wait` → item waits with reason shown; `fail` → build fails with a clear message | Always waits. Never falls back to a normal agent |
| No profile matches the label | Use `default` profile if it has the needed tools; otherwise fail with "no microVM profile for label X" | Same |
| Host has no KVM | Backend reports unhealthy; admin monitor shown | Same; items wait |

Falling back to a normal agent silently is never allowed. That would defeat the reason the user
turned isolation on.

## 6. No functional change when off

- `mode: disabled` (the default): the plugin registers its extensions, but every one returns
  "no opinion". No UI fields, no actions on builds, no provisioning.
- Toggle off for a job: same as above for that job's items.
- Test: run the golden corpus with the plugin installed and disabled vs not installed; `jr-diff`
  must show zero differences ([Migration plan §10.5](../10-migration-plan.md#105-equivalence-verification)).

When on, the only intended differences are: where the build runs, the build-page badge, a clean
workspace every time (no leftover workspace from previous builds), and egress restricted to the
profile's allow-list. These are documented for users, because jobs that relied on a reused
workspace or on unrestricted network access will notice them.

## 7. Security

- Toggled items can **only** run on microVM agents, and microVM agents can **only** run toggled
  items, enforced by the dispatcher on both sides.
- Each VM agent is used once. Its agent secret is valid for one connection and injected after
  start, never baked into an image.
- `Overall/Administer` sets global mode, profiles and policies. A new permission
  `MicroVM/Configure` (granted to job configurers by default) is needed to turn the toggle on or
  off at job or folder level.
- The per-build override is off by default, because it would let anyone with `Job/Build` choose
  where code runs.
- Audit: every decision (`MicrovmDecisionAction`) is persisted with the build.
- Full model: [MicroVM isolation §11.10](../11-microvm-isolation.md#1110-security-model).

## 8. Observability

- Build page: badge "Ran in microVM", profile name, VM start time, decision source.
- Queue tooltip: "Waiting for microVM (profile maven, 12 ahead)".
- Prometheus: VMs running, provisioning latency histogram, failures by reason, wait time in queue.
- Admin monitor: backend health, KVM availability, capacity usage.

## 9. Testing plan

| Test | Checks |
|---|---|
| Resolution unit tests | Every combination of global × folder × job × Pipeline × param × policy gives the documented result |
| Dispatcher tests (`JenkinsRule`) | Toggled items never land on normal agents; normal items never land on VM agents |
| Pipeline tests | Multiple `node {}` blocks, `parallel`, nested stages, `agent none` + per-stage agents, restart of the controller mid-build |
| Fork PR policy | Multibranch fixture with fork and origin PRs; only fork PR builds forced |
| Unavailable backend | `wait`, `fail`, and `REQUIRED` behaviour; no silent fallback |
| Off = stock | Golden corpus with plugin disabled vs absent: zero diff |
| Isolation checks (in VM) | Build can't reach host, metadata endpoint, or other VMs; workspace is empty at start |
| Load | 50 concurrent toggled builds: provisioning latency, no leaked VMs after builds end |

## 10. Delivery steps

| Step | Scope | Exit criterion |
|---|---|---|
| T1 | Global mode, job checkbox, Declarative `options { microvm() }`, dispatcher, Kata backend, `default` profile | Toggle on/off works for freestyle and Pipeline; off = zero diff |
| T2 | Folder setting, label → profile mapping, `agent { microvm {} }`, `microvmNode {}` | Multi-profile Pipelines pass the test plan |
| T3 | Policy rules (fork PRs, folders, labels, groups), `REQUIRED` mode, audit badge | Fork-PR fixture passes; security review done |
| T4 | Per-build override (admin-allowed), capacity limits, metrics, admin monitor | Load test passes |
| T5 | `jr-vmm` backend with snapshot restore (if [ADR-0003](../adr/0003-microvm-agents-kata-first.md) go) | Start-time target met |

## Open questions

- Should `default-on` be offered at all, or is `opt-in` + policies enough?
- Should one microVM be reused across `node {}` blocks of the same build (faster) or one VM per block (stronger isolation)? Proposed default: one per block, with an admin option to reuse within a build.
- Workspace persistence between stages: rely on `stash`/`unstash` (current Jenkins behaviour across different agents) or offer a per-build scratch disk?
