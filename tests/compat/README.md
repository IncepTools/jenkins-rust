# Plugin compatibility: PCT and ATH

Status: **First run done** (2026-12-23, adapters at `66e4ee4`); results in
[2026-12-23-pct-ath.md](2026-12-23-pct-ath.md).

This folder runs two upstream Jenkins test suites against controllers with and without the
jenkins-rust adapters. It is the PCT and ATH part of the Phase 1 sign-off
([roadmap](../../docs/04-roadmap.md), [compatibility and testing §7.2–7.3](../../docs/07-compatibility-and-testing.md#72-plugin-compatibility-tester-pct)):

| Suite | What it is | What it shows here |
|---|---|---|
| **PCT** | [Plugin Compatibility Tester](https://github.com/jenkinsci/plugin-compat-tester): runs a plugin's **own** unit tests against a chosen core and plugin set | Installing and turning on the adapters does not break other plugins' tests |
| **ATH** | [Acceptance Test Harness](https://github.com/jenkinsci/acceptance-test-harness): starts a real Jenkins and drives it with a browser | Pages and jobs behave the same end to end |

Only a test that fails **with** the adapters and passes **without** them can be ours. A failure
on both sides is listed, not counted.

## PCT method

PCT reads a "megawar" (core plus `WEB-INF/plugins/*.hpi`) to choose the plugin versions, clones
each plugin at its release tag, and runs its tests with `hpi:resolve-test-dependencies`
(`overrideWar`, `useUpperBounds`) and `surefire:test`. Our adapters are not a dependency of
any plugin, so PCT alone would never load them. Two core and test-harness facts get them in
without changing any plugin's POM:

| Mechanism | Source | Used for |
|---|---|---|
| `jth.jenkins-war.path` system property: the war a `JenkinsRule` boots | `WarExploder.findJenkinsWar` in [jenkins-test-harness](https://github.com/jenkinsci/jenkins-test-harness/blob/master/src/main/java/org/jvnet/hudson/test/WarExploder.java) | A **test war** whose `WEB-INF/plugins` holds the adapters and their dependencies |
| Plugins in that war's `WEB-INF/plugins` are installed into every test home | `UnitTestSupportingPluginManager.loadBundledPlugins` (same repository) | The adapters start in every `JenkinsRule` of the plugin's suite |
| `jenkins.util.groovy.GroovyHookScript.ROOT_PATH`: where core looks for `init.groovy` | `GroovyHookScript` in `jenkins/core` | [`pct/init.groovy`](pct/init.groovy) configures the stage and probes the services |

Maven passes `-D` user properties to the forked test JVM, so PCT's `-D` option carries all three.
Test dependencies are copied after the war's plugins, so a plugin's own dependency versions
win where both exist. Tests that start Jenkins in a separate JVM (`RealJenkinsRule`) do not
pass the hook's system properties on, so there the adapters are at most installed and off; the
per-plugin counts in the report show how many Jenkins starts were configured.

Five arms, identical except for the test war and the hook's stage:

| Arm | Test war bundles | Adapters | Services |
|---|---|---|---|
| `base` | The adapters' required dependencies (11 plugins), minus the plugin under test | — | — |
| `off` | Same plus the five adapter plugins | Installed, defaults (off) | — |
| `stage1` | Same | logs, artifacts, fingerprints `SHADOW`; events `OBSERVE` | Own set of four |
| `stage2` | Same | `VERIFY`; events `DELIVER` | Own set of four |
| `primary` | Same | `PRIMARY` and `JrFingerprintStorage` selected; events `DELIVER` | Own set of four |

`base` bundles the same dependencies as the other arms so that the only difference is our five
plugins. Events are configured with `githubPath = github-webhook/`, so the stock-webhook filter
runs in the GitHub plugin's own webhook tests. Every service runs in a container with its ports
bound to `127.0.0.1`, and is replaced with an empty one before each plugin.

`compare.py` checks the adapters were really there: for every Jenkins start, the hook logs
whether the adapters loaded, whether it configured them, and the health of each service.

### Run it

On a Linux host with JDK 21, Docker and internet access, from a `git archive` of the commit
under test:

```bash
(cd java-adapters && ./mvnw -B -ntp -DskipTests -Dspotbugs.skip=true package)
for s in jr-logd jr-artifacts jr-fingerprints jr-events; do
  docker build -f docker/jr-service.Dockerfile --build-arg SERVICE=$s -t $s:pct-<commit> .
done
WORK=~/pct-work tests/compat/pct/setup.sh
export WORK=~/pct-work IMAGE_TAG=pct-<commit> MVN=<path to Maven 3.9.16 bin/mvn>
for arm in base off stage1 stage2 primary; do
  tests/compat/pct/run-arm.sh $arm mailer credentials ... workflow-cps > $WORK/logs/arm-$arm.log 2>&1 &
done; wait
python3 tests/compat/pct/compare.py $WORK/results
```

Use the Maven the wrapper downloads (`~/.m2/wrapper/dists/apache-maven-3.9.16/*/bin/mvn`): the
Ubuntu 26.04 `maven` package (3.9.12) fails on the adapters' POMs with `Unknown packaging: hpi`.
`run-arm.sh` skips plugins that already have results, so a stopped run can be resumed.

## ATH method

[`ath/run-ath.sh`](ath/run-ath.sh) runs a chosen list of ATH test classes in containers on one
private Docker network, with no published ports: the ATH image (built from the ATH checkout's
`src/main/resources/ath-container`), a Selenium Firefox (the image the ATH's own
`docker-compose.yml` pins), and for the adapter arms the four services. Jenkins under test
runs inside the ATH container (`TYPE=winstone`, the default), a fresh home for every test, with
the PCT plugin set copied in through `PLUGINS_DIR` and the same init hook passed in
`JENKINS_JAVA_OPTS`. Plugins a test needs that are not in that set come from the update center,
the same on both sides.

```bash
git clone https://github.com/jenkinsci/acceptance-test-harness ath && git -C ath checkout <commit>
docker build --build-arg uid=$(id -u) --build-arg gid=$(id -g) -t jr-ath:<commit> ath/src/main/resources/ath-container
cp -r ath ath-stock; cp -r ath ath-primary   # one checkout per arm: each writes target/
WORK=~/pct-work ATH_DIR=$PWD/ath-stock ATH_IMAGE=jr-ath:<commit> IMAGE_TAG=pct-<commit> \
  tests/compat/ath/run-ath.sh stock "core.ArtifactsTest,plugins.PipelineTest,..."
```
