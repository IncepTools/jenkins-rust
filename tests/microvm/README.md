# MicroVM tests

Planned for Phase 1. Two groups:

1. **Runner toggle tests:** resolution matrix, dispatcher routing, Pipeline shapes, fork-PR
   policy, unavailable backend. Listed in [microVM runner §9](../../docs/components/microvm-runner.md#9-testing-plan).
2. **Isolation checks**, run *inside* a microVM agent: the build can't reach the host, the cloud
   metadata endpoint, or other VMs; the workspace is empty at start; two VMs restored from one
   snapshot generate different random keys.

All of them run through `tools/vmtest` ([microVM plan §11.5](../../docs/11-microvm-isolation.md#115-use-case-b-isolated-testing-for-this-project)).
