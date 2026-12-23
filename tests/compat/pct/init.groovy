// Init hook for the PCT runs (tests/compat/README.md). Every JenkinsRule started by a plugin's own
// tests runs it, because the run sets the core system property
// jenkins.util.groovy.GroovyHookScript.ROOT_PATH to the directory holding this file.
//
// It configures the jenkins-rust adapters for one migration stage, read from the system property
// jr.pct.stage, and probes the services once so the first build of the test already sees their
// health (the adapters' own startup probe runs before init hooks, while they are still off).
//
//   jr.pct.stage = off      adapters installed (if the war has them), left at their defaults: off
//   jr.pct.stage = stage1   logs, artifacts, fingerprints SHADOW; events OBSERVE
//   jr.pct.stage = stage2   logs, artifacts, fingerprints VERIFY; events DELIVER
//   jr.pct.stage = primary  logs, artifacts, fingerprints PRIMARY with JrFingerprintStorage
//                           selected; events DELIVER (NATIVE needs a factory nobody ships)
//
// Service addresses come from jr.pct.addr.{logd,artifacts,fingerprints,events}. Every line it logs
// starts with "JR-PCT", so a build log shows which tests ran with which stage.
import java.util.logging.Level
import java.util.logging.Logger
import jenkins.model.GlobalConfiguration
import jenkins.model.Jenkins

def log = Logger.getLogger('jr.pct')
def stage = System.getProperty('jr.pct.stage', 'off')
def j = Jenkins.get()
def jr = j.pluginManager.plugins.findAll { it.shortName.startsWith('jr-') }
    .collect { it.shortName + (it.active ? '' : '(inactive)') }.sort()
log.info("JR-PCT stage=${stage} jr-plugins=${jr}")
if (stage == 'off' || jr.isEmpty()) {
    return
}

def modes = [
    stage1 : [logd: 'SHADOW', artifacts: 'SHADOW', fingerprints: 'SHADOW', events: 'OBSERVE'],
    stage2 : [logd: 'VERIFY', artifacts: 'VERIFY', fingerprints: 'VERIFY', events: 'DELIVER'],
    primary: [logd: 'PRIMARY', artifacts: 'PRIMARY', fingerprints: 'PRIMARY', events: 'DELIVER'],
][stage]
if (modes == null) {
    log.severe("JR-PCT unknown stage ${stage}")
    return
}

def cl = j.pluginManager.uberClassLoader
def classes = [
    logd        : 'io.github.jenkinsrust.logd.JrLogdConfiguration',
    artifacts   : 'io.github.jenkinsrust.artifacts.JrArtifactsConfiguration',
    fingerprints: 'io.github.jenkinsrust.fingerprints.JrFingerprintsConfiguration',
    events      : 'io.github.jenkinsrust.events.JrEventsConfiguration',
]
classes.each { name, cls ->
    try {
        def cfg = GlobalConfiguration.all().get(cl.loadClass(cls))
        def mode = Enum.valueOf(cl.loadClass(cls.replaceAll(/\.[A-Za-z]+$/, '.Mode')), modes[name])
        cfg.allowPlaintext = true
        cfg.address = System.getProperty("jr.pct.addr.${name}")
        cfg.mode = mode
        if (name == 'events') {
            cfg.githubPath = 'github-webhook/'
        }
        cfg.enabled = true
    } catch (Throwable t) {
        log.log(Level.SEVERE, "JR-PCT could not configure ${name}", t)
    }
}
try {
    def am = jenkins.model.ArtifactManagerConfiguration.get().artifactManagerFactories
    am.add(cl.loadClass('io.github.jenkinsrust.artifacts.JrArtifactManagerFactory').getConstructor().newInstance())
    if (stage == 'primary') {
        jenkins.fingerprints.GlobalFingerprintConfiguration.get().storage =
            cl.loadClass('io.github.jenkinsrust.fingerprints.JrFingerprintStorage').getConstructor().newInstance()
    }
} catch (Throwable t) {
    log.log(Level.SEVERE, 'JR-PCT could not select the artifact manager or fingerprint storage', t)
}
def health = []
j.getExtensionList(cl.loadClass('io.github.jenkinsrust.common.ServiceConnection')).each { c ->
    c.probe()
    health << c.describeHealth()
}
log.info("JR-PCT configured ${modes} health=${health}")
