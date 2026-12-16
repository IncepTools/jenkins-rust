# 11. MicroVM isolation: agents, testing, and other use cases

Status: **Draft**

## 11.1 Why microVMs

A **microVM** is a very small virtual machine started by a minimal virtual machine monitor (VMM),
such as **Firecracker** or **Cloud Hypervisor**. Both are open source, written in Rust, and built
on KVM. A microVM has its own guest kernel, so it isolates far more strongly than a container,
while starting much faster and using less memory than a normal VM.

For Jenkins this matters in three places:

| Need | Containers today | MicroVM |
|---|---|---|
| Run untrusted code (PRs from forks, shared multi-team controllers) | Shared host kernel; a kernel exploit or bad mount escapes | Separate guest kernel; hardware virtualisation boundary |
| Run Docker inside a build | Needs privileged containers or Docker socket mounts (both risky) | Run a normal Docker daemon inside the VM; nothing privileged on the host |
| Clean, reproducible environment per build or test | Good, but leftovers on shared volumes and the host kernel are possible | Fresh disk and memory every time; destroyed after use |

**No functional change rule:** microVM agents are a new `Cloud` type that jobs **opt into** with
a label. Jobs, Pipelines, plugins and the controller behave exactly as with any other agent.
Nothing switches automatically.

## 11.2 Use cases at a glance

| ID | Use case | For whom | Phase |
|---|---|---|---|
| **A** | Ephemeral microVM build agents | Jenkins users | 1 (via Kata) → 2 (native `jr-vmm`) |
| **B** | Isolated testing of this project (PCT, ATH, `jr-diff`, benchmarks, failure injection) | Project maintainers | 0–1 |
| **C** | Snapshot-restored test controllers | Project maintainers, plugin developers | 1 |
| **D** | Safe Docker-in-build and privileged tooling | Jenkins users | With A |
| **E** | Upgrade rehearsal: test a Jenkins or plugin upgrade on a cloned controller | Jenkins admins | 2 |
| **F** | Per-tenant isolation for `jr-` services in shared hosting | Platform teams | Later |

## 11.3 Technology choice

| Option | What it is | Good for | Limits |
|---|---|---|---|
| **Firecracker** | Minimal VMM (virtio net/block/vsock, serial, balloon); snapshot and restore | Linux build agents; fastest start; smallest attack surface | Linux guests only; minimal device model (no GPU passthrough) |
| **Cloud Hypervisor** | Fuller VMM: more devices, VFIO passthrough, Windows guests | GPU builds, Windows guests, larger VMs | Bigger surface; somewhat slower start |
| **Kata Containers** | Runs Kubernetes pods inside microVMs (Firecracker, Cloud Hypervisor or QEMU) through a `RuntimeClass` | Getting microVM agents **without writing a plugin**, via the existing Kubernetes plugin | Needs Kubernetes; less control over snapshots |

**Decision ([ADR-0003](adr/0003-microvm-agents-kata-first.md)):** prove the value with
**Kata Containers + the existing Kubernetes plugin** first. Build a native Rust orchestrator
(`jr-vmm`, using Firecracker, with Cloud Hypervisor as a second backend) only if benchmarks show
Kata can't hit the start-time or density targets, or for hosts without Kubernetes.

### Host requirements (all options)

- Linux with KVM (`/dev/kvm`). That means bare-metal servers or cloud instances that offer
  nested virtualisation or metal instance types.
- Enough RAM for the VM density target. A useful starting estimate is 2–4 GiB per build VM.
- macOS builds are **out of scope**: Apple's licence requires Apple hardware, and these VMMs are
  Linux/KVM only. Windows guests are possible only with Cloud Hypervisor.

---

## 11.4 Use case A: ephemeral microVM build agents

### A.1 Step one: Kata Containers (no new plugin)

```
Jenkins controller ── Kubernetes plugin ── creates Pod (runtimeClassName: kata-fc)
                                                │
                                   Kubernetes node with Kata
                                                │
                              ┌─────────── microVM ────────────┐
                              │ guest kernel                   │
                              │ inbound agent container (JVM)  │──► connects to controller
                              │ build tools / Docker daemon    │    over WebSocket
                              └────────────────────────────────┘
```

- Pod template sets `runtimeClassName: kata-fc` (or `kata-clh`) through its YAML field.
- Agent image: the standard `jenkins/inbound-agent` plus build tools.
- One pod per build (`idleMinutes: 0`), so each build gets a fresh VM.
- Deliverables: a tested pod template, a Helm values example, a benchmark (start time, density,
  build-time overhead vs runc), and a security write-up.

### A.2 Step two: native `jr-vmm` (only if A.1 isn't enough)

```
┌──────── controller ────────┐        ┌────────────────── host(s) ───────────────────┐
│ jr-microvm-cloud (plugin)  │  gRPC  │ jr-vmm (Rust daemon)                          │
│  • extends hudson.slaves.  │───────►│  • pool of pre-booted, paused snapshots       │
│    Cloud / provisions by   │        │  • restore → configure → start agent          │
│    label                   │        │  • TAP networking + nftables per VM           │
│  • one-shot agents         │        │  • CoW rootfs + scratch workspace disk        │
│  • deletes VM after build  │        │  • read-only cache disks (Maven, npm, ...)    │
└────────────────────────────┘        │  • Firecracker / Cloud Hypervisor processes,  │
                                      │    each inside the Firecracker "jailer"       │
                                      └───────────────────────────────────────────────┘
```

**Lifecycle**

1. **Image build (offline):** OCI image → ext4 rootfs + kernel; boot once with the agent JVM
   started and waiting; take a **snapshot** (memory + device state).
2. **Provision:** a build needs label `microvm`; the cloud plugin asks `jr-vmm` for a VM.
3. **Restore:** `jr-vmm` restores the snapshot (skips kernel boot and JVM start), then injects
   the agent name and secret through vsock or MMDS (Firecracker's metadata service).
4. **Connect:** the agent connects to the controller over WebSocket, like any inbound agent.
5. **Build:** runs normally. The workspace is on a scratch disk.
6. **Destroy:** on build end the plugin terminates the agent; `jr-vmm` kills the VM and deletes
   its disks. Nothing is reused.

**Snapshot safety:** every VM restored from one snapshot starts with the same memory, so it also
starts with the same random number state, machine ID, and clock. After restore, `jr-vmm` must:

- reseed the guest entropy pool and regenerate machine ID and any keys (the Firecracker docs
  cover this; use VM generation ID support where the kernel provides it),
- sync the clock,
- inject the per-VM agent secret only after restore, never into the snapshot.

**Networking**

- One TAP device per VM; nftables rules per VM.
- Default egress policy: controller URL + configured allow-list (package registries, SCM). No
  access to the host, the cloud metadata endpoint (`169.254.169.254`), or other VMs.

**Caches without breaking isolation**

- Dependency caches (Maven `~/.m2`, npm, Docker layers) as **read-only** block devices shared
  across VMs, refreshed by a separate trusted job.
- Write layer per VM, thrown away after the build.

**Targets** (estimates, to be confirmed by benchmark):

| Metric | Target |
|---|---|
| Request → agent online (snapshot restore) | < 2 s |
| Request → agent online (cold boot) | < 10 s |
| Build-time overhead vs container agent | < 5% for CPU-bound builds |
| Host overhead per VM (VMM process) | Small compared with guest RAM |

### A.3 What stays the same for users

- Jobs keep their existing label expressions. MicroVM use is switched on with a **toggle**
  (see A.4), not by rewriting labels.
- Logs, artifacts, credentials, `stash`, and tools behave as on any agent.
- Turning the toggle off returns the job to its old agents.

### A.4 The microVM runner toggle

Users turn isolation on per job, folder, Pipeline stage, or (if the admin allows) per build:
"Run this build in an isolated microVM". Admins choose a global mode (`disabled` by default,
`opt-in`, `default-on`, `required`) and can force it on with policies, for example for pull
requests from forks.

When the toggle resolves to **on**, a `QueueTaskDispatcher` keeps the build off normal agents,
and the `jr-microvm-cloud` plugin provisions a single-use microVM that satisfies the build's
**original** label. The VM is destroyed when the build or `node {}` block ends. When it is **off**,
the plugin has no effect at all. If microVMs are unavailable the build waits or fails clearly;
it never silently falls back to a normal agent.

Full design (levels, precedence, Pipeline syntax, image profiles, security, tests):
[MicroVM runner toggle](components/microvm-runner.md).

---

## 11.5 Use case B: isolated testing for this project

Every heavy test in this project runs in a **fresh microVM** started from a known image or
snapshot.

| Test | Why a microVM helps |
|---|---|
| `jr-diff` A/B runs ([migration §10.5](10-migration-plan.md#105-equivalence-verification)) | Stock and migrated controllers run in separate VMs from the **same** snapshot, so no shared state leaks between them |
| PCT and ATH | Each shard gets a clean OS, JDK, and browser; flaky leftovers can't happen |
| Failure injection | Inside a VM we can safely fill the disk, cut the network (`tc`, nftables), kill processes, or skew the clock without touching the host |
| Benchmarks | Fixed vCPUs and memory, pinned to host cores, give repeatable numbers. Compare only runs on the same host type (see below) |
| Rust service fuzzing | Fuzz targets that crash or hang are contained and killed by timeout |
| Upgrade and rollback scenarios | Snapshot before upgrade; restore in seconds to retry |

**Test runner design (`tools/vmtest`, planned)**

```
vmtest run --image jenkins-lts-sizeM --scenario jr-diff/logd --shards 8
   │
   ├─ restores 8 VMs from snapshot "jenkins-lts-sizeM"
   ├─ copies the build under test in through a read-only disk
   ├─ runs the scenario; streams results over vsock
   └─ collects reports, destroys VMs (keeps them on failure if --keep)
```

**Benchmark caveats**

- Virtualisation adds overhead. Report **relative** results (stock vs migrated, same VM type,
  same host). Never compare a VM run against a bare-metal run.
- Cold-start benchmark B1 ([Benchmarking](06-benchmarking.md)) must boot a fresh VM. Restoring
  from a snapshot would hide the very start-up time we are measuring.
- Disable host turbo and frequency scaling, or record their state, for every run.

## 11.6 Use case C: snapshot-restored test controllers

Loading a large `JENKINS_HOME` (size L) takes minutes. For tests that are **not** about
start-up:

1. Boot a controller with the data set once, wait until `COMPLETED`, warm the caches.
2. Snapshot the VM.
3. Every test restores that snapshot and gets a fully loaded controller in seconds.

This makes PCT, ATH and `jr-diff` on large data sets affordable in nightly CI. Plugin developers
can reuse the same images to test their plugins against large controllers.

## 11.7 Use case D: Docker and privileged tools inside builds

Inside a microVM agent, builds can run `dockerd`, `buildkitd`, KinD (Kubernetes-in-Docker), or
tests that need root. The privilege ends at the guest kernel. The host and other builds are not
exposed. This replaces risky setups like mounting `/var/run/docker.sock` or running privileged
pods.

## 11.8 Use case E: upgrade rehearsal (later)

Admin tool: clone the production `JENKINS_HOME` (secrets excluded or re-encrypted for the test
copy), boot it in a microVM with **no outbound network and no agents**, apply the Jenkins or
plugin upgrade, and run a smoke test (start-up log errors, admin monitors, job config load
errors). Report the result and destroy the VM.

Because this touches production data, it needs a careful design: secrets handling, disabled
triggers, and no outbound notifications. It is not planned before Phase 2.

## 11.9 Use case F: isolating `jr-` services (later)

For hosting providers that run many Jenkins controllers on shared hardware, each tenant's `jr-`
services can run in their own microVM. Not planned until there is a user asking for it.

---

## 11.10 Security model

| Boundary | Control |
|---|---|
| Guest → host | KVM hardware isolation; minimal VMM device model; Firecracker **jailer** (chroot, cgroups, seccomp, unprivileged user) for every VMM process |
| Guest → network | Per-VM nftables, default-deny egress with allow-list; metadata endpoint blocked |
| Guest → other guests | No shared writable disks; separate TAP devices; no inter-VM routes |
| Secrets | Agent secret injected after restore through vsock/MMDS, valid for one connection; never baked into images or snapshots |
| Images | Built in CI from pinned base images; signed (e.g. cosign); `jr-vmm` refuses unsigned images |
| `jr-vmm` API | mTLS; only the cloud plugin's identity may create or destroy VMs; per-controller quotas |

## 11.11 Plan and milestones

| Step | Deliverable | Exit criterion |
|---|---|---|
| V0 (Phase 0) | `tools/vmtest` with Firecracker; images for test controllers; used for baseline runs | Baseline runs reproducible within ±10% across 5 runs |
| V1 (Phase 1) | Kata-based microVM agents + runner toggle steps T1–T3 ([design](components/microvm-runner.md#10-delivery-steps)): pod provisioning, docs, benchmark, security notes | Builds pass identically on microVM vs container agents for the golden corpus |
| V2 (Phase 1) | Snapshot-restored test controllers (use case C) in nightly CI | Nightly PCT/ATH on size M finishes in the time budget |
| V3 (Phase 2, conditional) | `jr-vmm` + `jr-microvm-cloud` plugin, Firecracker backend | Start-time and density targets in §A.2 met; security review done |
| V4 (Phase 2) | Cloud Hypervisor backend (Windows guests, GPU passthrough) | Demand from users |
| V5 (later) | Upgrade rehearsal tool (use case E) | Separate design review |

## 11.12 Risks

| Risk | Mitigation |
|---|---|
| Hosts without KVM (many cloud VMs) | Document instance types; fall back to container agents; Kata step needs only KVM-capable K8s nodes |
| Snapshot identity reuse (same randomness and IDs across VMs) | Mandatory reseed and ID regeneration after restore; test that two restored VMs generate different keys |
| Cache poisoning through shared caches | Read-only cache disks; only a trusted job writes caches |
| Benchmark noise from virtualisation | Relative comparisons only; pinned vCPUs; repeat runs |
| Operating more infrastructure | Kata-first route reuses Kubernetes; `jr-vmm` only when justified |
