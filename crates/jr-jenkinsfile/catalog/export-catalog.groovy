// Exports a jr-jenkinsfile step catalogue (format version 1) from a running controller.
//
// Run it in Manage Jenkins > Script Console, or with an administrator's API token:
//
//   curl -fsS -u "$USER:$TOKEN" --data-urlencode "script@export-catalog.groovy" \
//     "$JENKINS_URL/scriptText" > catalog.json
//
// It reads only public extension lists and descriptor models: the Pipeline steps
// (StepDescriptor), the symbols reachable through the `step` and `wrap` meta-steps, and the
// Declarative agent types, `when` conditions, options, triggers, parameter types and tool
// types of the pipeline-model-definition plugin, and the names of the configured tool
// installations. It changes nothing on the controller. Format:
// docs/components/jenkinsfile.md, "Step catalogue".
import groovy.json.JsonOutput
import hudson.model.Descriptor
import jenkins.model.Jenkins
import org.jenkinsci.plugins.structs.SymbolLookup
import org.jenkinsci.plugins.structs.describable.DescribableModel
import org.jenkinsci.plugins.workflow.steps.StepDescriptor

def parameters = { Class c ->
  try {
    DescribableModel.of(c).parameters.collect { p -> [name: p.name, required: p.required] }
  } catch (Throwable t) {
    null // the model could not be built: parameters are not checked for this step
  }
}
def modelParameters = { DescribableModel m ->
  m == null ? null : m.parameters.collect { p -> [name: p.name, required: p.required] }
}

def steps = [:]
def addStep = { String name, boolean block, def params ->
  if (name != null && !steps.containsKey(name)) {
    steps[name] = [name: name, block: block, parameters: params]
  }
}
def descriptors = Jenkins.get().getExtensionList(Descriptor)
StepDescriptor.all().each { d ->
  addStep(d.functionName, d.takesImplicitBlockArgument(), parameters(d.clazz))
}
// Symbols such as `junit` or `archiveArtifacts` are called through the `step` and `wrap`
// meta-steps: each describable of the meta-step's argument type with a @Symbol is a step.
StepDescriptor.all().findAll { it.metaStep }.each { meta ->
  def type = meta.metaStepArgumentType
  descriptors.findAll { type.isAssignableFrom(it.clazz) }.each { d ->
    SymbolLookup.getSymbolValue(d).each { sym ->
      addStep(sym, meta.takesImplicitBlockArgument(), parameters(d.clazz))
    }
  }
}

def agents = []
try {
  def cls = Class.forName('org.jenkinsci.plugins.pipeline.modeldefinition.agent.DeclarativeAgentDescriptor', true, Jenkins.get().pluginManager.uberClassLoader)
  cls.getDescribableModels().each { name, model -> agents << [name: name, parameters: modelParameters(model)] }
  agents.sort { it.name }
} catch (ClassNotFoundException e) { }
def declarative = { String cls, String method ->
  try {
    def c = Class.forName(cls, true, Jenkins.get().pluginManager.uberClassLoader)
    def r = c."$method"()
    (r instanceof Map ? r.keySet() : r).collect { it.toString() }
  } catch (ClassNotFoundException e) {
    []
  }
}
def pmd = 'org.jenkinsci.plugins.pipeline.modeldefinition.'
// Options allowed in a stage: the wrapper steps, and the Declarative options that say so.
def stageOptions = declarative(pmd + 'model.Options', 'getEligibleWrapperStepClasses')
try {
  def c = Class.forName(pmd + 'options.DeclarativeOptionDescriptor', true, Jenkins.get().pluginManager.uberClassLoader)
  stageOptions += c.all().findAll { it.canUseInStage() }.collect { it.name }
} catch (ClassNotFoundException e) { }
// Tool types allowed in `tools { }`, with the names of the installations configured here.
def tools = []
try {
  def c = Class.forName(pmd + 'model.Tools', true, Jenkins.get().pluginManager.uberClassLoader)
  def toolDescriptors = Jenkins.get().getDescriptorList(hudson.tools.ToolInstallation)
  c.getAllowedToolTypes().each { key, className ->
    def d = toolDescriptors.find { it.clazz.name == className }
    tools << [name: key, installations: d == null ? null : d.installations.collect { it.name }]
  }
} catch (ClassNotFoundException e) { }

def plugins = [:]
Jenkins.get().pluginManager.plugins.findAll { it.active }.sort { it.shortName }.each {
  plugins[it.shortName] = it.version
}

print JsonOutput.prettyPrint(JsonOutput.toJson([
  version: 1,
  complete: true,
  source: [jenkins: Jenkins.VERSION, plugins: plugins],
  steps: steps.values().sort { it.name },
  agentTypes: agents,
  whenConditions: declarative(pmd + 'when.DeclarativeStageConditionalDescriptor', 'allNames').sort(),
  options: declarative(pmd + 'model.Options', 'getAllowedOptionTypes').sort(),
  stageOptions: stageOptions.unique().sort(),
  triggers: declarative(pmd + 'model.Triggers', 'getAllowedTriggerTypes'),
  parameterTypes: declarative(pmd + 'model.Parameters', 'getAllowedParameterTypes'),
  tools: tools,
]))
println()
