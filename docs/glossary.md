# Glossary

| Term | Meaning |
|---|---|
| **Adapter** | A small Java Jenkins plugin that implements an extension point and calls a `jr-` Rust service |
| **Agent** | A machine or container that runs builds for the controller (formerly "slave") |
| **ATH** | Acceptance Test Harness: Jenkins' end-to-end UI test suite (`jenkinsci/acceptance-test-harness`) |
| **Content-addressed storage** | Storing data under the hash of its content, so identical data is stored once (used by `jr-cache` and `jr-artifacts`) |
| **Controller** | The main Jenkins process (formerly "master"): UI, configuration, queue, scheduling |
| **CPS** | Continuation-Passing Style: how `workflow-cps` runs Pipeline Groovy so it can pause and resume |
| **Extension point** | A Java interface or abstract class in Jenkins that plugins implement; registered with `@Extension` |
| **Fingerprint** | A record of which builds produced or used a file, keyed by its MD5 |
| **JCasC** | Jenkins Configuration as Code: configure Jenkins from YAML |
| **JEP** | Jenkins Enhancement Proposal: the design process for significant changes (`jenkinsci/jep`) |
| **`JENKINS_HOME`** | The directory holding all Jenkins configuration, jobs, builds, and plugins |
| **Jelly** | XML-based view language used for most Jenkins pages |
| **Kata Containers** | Runs Kubernetes pods inside microVMs, selected with a `RuntimeClass` |
| **LTS** | Long-Term Support release line of Jenkins |
| **MicroVM** | A minimal, fast-starting virtual machine run by a small VMM such as Firecracker or Cloud Hypervisor |
| **Shadow / dual-write** | Migration stages where Rust receives copies of writes (shadow) or is written and read in parallel and compared (dual-write) |
| **OIDC workload identity** | A build proves who it is to a cloud with a short-lived signed token (JWT) from a trusted issuer, instead of a stored key |
| **PCT** | Plugin Compatibility Tester: runs plugins' own tests against a chosen Jenkins core and plugin set |
| **Remoting** | The library and protocol connecting controller and agents; sends serialized Java objects |
| **Run** | One build of a job (`hudson.model.Run`), stored as `builds/<n>/build.xml` |
| **SLSA** | Supply-chain Levels for Software Artifacts: a framework, with a standard provenance format, describing how an artifact was built |
| **SIG** | Special Interest Group in the Jenkins project (e.g. Platform SIG) |
| **Stapler** | Jenkins' web framework, which maps URLs onto Java object methods |
| **Strangler (fig) pattern** | Replacing a system piece by piece behind stable interfaces instead of all at once |
| **XStream** | The Java library Jenkins uses to save objects as XML |
| **`jr-` prefix** | Name prefix for this project's Rust services and crates |
