# `jr-jenkinsfile`: Jenkinsfile parser, linter and language server

Status: **Milestones 1 and 2 built**: the offline checker CLI ([milestone 1](#as-built-milestone-1)),
and the step catalogue, SARIF output and the comparison with the controller's validator
([milestone 2](#as-built-milestone-2)). The rest of this design is **Draft** · Phase 2 (good
first project for new contributors)

## Problem

Today, validating a Jenkinsfile means one of:

- pushing it and waiting for a build to fail,
- the controller's `declarative-linter` (CLI or `/pipeline-model-converter/validate`), which
  needs a running controller, credentials, and controller CPU.

Editors get little help: no reliable go-to-definition, completion, or quick errors offline.

## Scope

A Rust tool that works **without a controller**:

| Feature | Notes |
|---|---|
| Parser | Groovy subset used by Jenkinsfiles: Declarative (`pipeline { ... }`) fully, Scripted at the syntax level |
| Declarative validation | Required sections, allowed directives, `agent`/`stages`/`steps` structure, `when`, `post`, `options`, `parallel`, `matrix` |
| Step catalogue | Steps and parameters from a **catalogue file** exported from a real controller (a small Java adapter plugin dumps `StepDescriptor`s and Declarative extensions as JSON) |
| Linter rules | Common mistakes: `sh` without quotes around variables, secrets in `echo`, `node` inside Declarative `steps`, unused `environment` vars |
| Formatter | Opinionated, stable formatting |
| LSP | Diagnostics, completion (steps and parameters from the catalogue), hover docs, go-to-definition for shared library vars |
| CLI | `jr-jenkinsfile check Jenkinsfile --catalog catalog.json` with SARIF output for CI |

## Non-goals

- Running Pipelines. Execution stays in `workflow-cps`.
- Full Groovy semantic analysis of Scripted Pipelines.

## Design

```
crates/jr-jenkinsfile/
├── lexer/        # Groovy tokens (strings incl. GStrings, slashy strings, closures)
├── parser/       # error-tolerant CST (rowan) → AST
├── declarative/  # Declarative model + validation rules
├── catalog/      # step/parameter schema loaded from JSON
├── lint/         # rule engine, each rule with id, severity, docs, autofix
├── fmt/
└── lsp/          # tower-lsp server
```

An error-tolerant parser (for example built on `rowan`) matters because editors send
half-typed files.

## Correctness check

Run both `jr-jenkinsfile` and the controller's Declarative validator over a corpus of real
Jenkinsfiles (from public `jenkinsci` repositories). They must agree on valid vs invalid. Every
disagreement becomes a test case.

Done in milestone 2, with one change: most public `jenkinsci` Jenkinsfiles are one Scripted
`buildPlugin()` line, which the Declarative validator rejects outright. The comparison uses this
repository's corpus and the 427 test Jenkinsfiles of the `pipeline-model-definition` plugin
itself instead. Results: [Comparison with the controller's validator](#comparison-with-the-controllers-validator).

## As built (milestone 1)

The design above has no milestones. Milestone 1 is the part that needs nothing from a
controller: **parse any Jenkinsfile and report syntax and Declarative structure errors with
line and column**, offline. The crate is [`crates/jr-jenkinsfile`](https://github.com/IncepTools/jenkins-rust/tree/main/crates/jr-jenkinsfile).

```bash
cargo run -p jr-jenkinsfile -- check Jenkinsfile            # path:line:col: error[code]: message
cargo run -p jr-jenkinsfile -- check --format json a b      # one JSON document, "version": 1
cat Jenkinsfile | cargo run -p jr-jenkinsfile -- check -    # standard input
```

Exit status: 0 when no file has an error, 1 when any has, 2 when a file could not be read. Lines
and columns are 1-based; columns count Unicode characters (a tab is one column).

| Part of the design | Milestone 1 |
|---|---|
| Lexer | **Built.** Every Groovy string form (single, double with `${}`, triple single, triple double, slashy, dollar-slashy), comments, shebang, line continuation, numbers, operators |
| Parser | **Built, differently from the sketch:** a hand-written, error-tolerant *token tree* (blocks of statements with nested `()`, `[]`, `{}`), not a full Groovy grammar on `rowan`. It finds statement boundaries and bracket structure, which is all the Declarative rules need, and never rejects an expression it doesn't model, so valid Scripted Pipelines get no false errors. No new dependency. A lossless `rowan` CST is still the plan for the formatter and the LSP |
| Declarative validation | **Built:** the rules in the table below |
| Scripted Pipelines | **Syntax only:** unterminated strings and comments, unbalanced or stray brackets, stray characters |
| Step catalogue, SARIF | Milestone 2, [below](#as-built-milestone-2) |
| Linter rules, formatter, LSP | Not started |

**Limits** (R4): files over 1 MiB (`--max-bytes`) are refused unread; nesting of brackets and
`${}` deeper than 128 levels stops parsing with `jr.limits.depth` (so no stack overflow); at most
500 diagnostics per file, the rest counted. Input that is not UTF-8 is reported
(`jr.input.not-utf8`); a UTF-8 byte order mark is ignored. Nothing touches the network.

### Diagnostics and how each was checked

Milestone 2 ran the controller's validator over the corpus; rows it settled say **verified on
the controller (milestone 2)**, and the table describes the rules as they are now.

The `pipeline-model-definition` plugin source is not available offline. Its released jars are,
in the local Maven cache (version `2.2293.v6e7193cec599`): `Messages.properties` (every message
text), `ast-schema.json` (the JSON model), the `@Symbol` and `@Extension(ordinal)` annotations,
and the string constants of the compiled `ModelParser` and `ModelValidatorImpl` classes (read
with `javap`). The `jenkins/` submodule is Jenkins core, which has no Declarative code.

Codes starting with `ModelParser.`, `ModelValidatorImpl.` or `Parser.` are the plugin's message
keys, and the message is that key's text. **Verified** below means the message text and the
section or field names the rule uses were read from the jar. *When* the plugin raises a message
was inferred from which method's constants contain it; where the jar didn't settle a detail, the
table says **unverified**.

| Code | Fires when | Checked against |
|---|---|---|
| `ModelValidatorImpl.RequiredSection` | `pipeline` lacks `stages` or `agent`; `matrix` lacks `axes` or `stages` | Verified: `ModelValidatorImpl` constants; `ast-schema.json` `required` |
| `Parser.UndefinedSection` | Unknown name in `pipeline` or `matrix` | Verified: allowed names from the `parsePipelineStep` and `parseMatrix` closures |
| `ModelParser.Renamed*`, `jr.declarative.removed-wrappers` | `properties`, `jobProperties`, `notifications`, `postBuild`, `wrappers` in `pipeline` | Verified. `wrappers` has no message key (its text is a literal in `ModelParser`), so the code is ours |
| `Parser.MultipleOfSection` | A section repeated in `pipeline`, `stage`, `matrix` or `input` | Verified text; `{0}` is the section name: **verified on the controller (milestone 2)** |
| `ModelParser.InvalidSectionDefinition` | A section that needs a block has none | Verified text; `{0}` is the statement's source: **verified on the controller (milestone 2)**. Inside a stage the controller uses a different key ("Not a valid stage section definition"); jr-jenkinsfile reports `InvalidSectionDefinition` or `NoArgForAgent` there (same verdict) |
| `ModelParser.PipelineStepWithoutBlock`, `PipelineBlockNotAtTop` | `pipeline` without a block; `pipeline { }` inside another block | Verified text; `{0}` = `pipeline` is **unverified** |
| `ModelParser.InvalidAgent`, `OneAgentMax`, `NoArgForAgent`, `ExpectedAgent` | `agent` not `any`, `none` or a block; more than one type in the block; no argument; empty block | Verified text. An empty `agent { }` is `ExpectedAgent` on the controller (**verified on the controller, milestone 2**; milestone 1 reported `ModelValidatorImpl.NoAgentType`). The controller adds a `NoAgentType` message to an empty or doubled block; jr-jenkinsfile reports one error per problem |
| `ModelParser.ExpectedStage`, `StageWithoutBlock`, `ExpectedStageName` | Non-`stage` entry in `stages` or `parallel`; stage without a block or a name | Verified text |
| `ModelValidatorImpl.NoStages`, `DuplicateStageName` | Empty `stages` or `parallel`; the same name twice in **one** list | Verified; the duplicate check is in `validateElement(ModelASTStages)`. The controller reports the duplicate at the `stages` keyword, jr-jenkinsfile at the repeated `stage` |
| `ModelParser.UnknownStageSection` | Unknown name in `stage` (for example a step outside `steps`) | Verified: allowed names from the `parseStage` closure |
| `ModelValidatorImpl.NothingForStage`, `TwoOfStepsStagesParallel` | A stage with none, or more than one, of `steps`, `stages`, `parallel`, `matrix` | Verified text |
| `ModelValidatorImpl.AgentInNestedStages`, `ToolsInNestedStages`, `NoNestedWithinNestedStages` | `agent` or `tools` beside `parallel` or `matrix`; `parallel` or `matrix` anywhere under a `parallel` or a `matrix`, also through sequential `stages` | Verified text; the deeper nesting is **verified on the controller (milestone 2)** and checked since then |
| `ModelValidatorImpl.NoSteps` | Empty `steps` or `post` condition block | Verified text |
| `ModelParser.ExpectedStep`, `ObjectMethodCall` | In `steps` and block steps such as `dir`: a keyword statement (`def`, `if`, `for`, ...), an assignment, a bare name; `obj.method()` | Verified text. A bare name, also inside a block step (`waitUntil { true }`), is **verified on the controller (milestone 2)**; other statements are inferred from `parseStep`. A call named by a plain string (`'echo' 'x'`) is a step (verified, milestone 2). `script { }` content is never checked |
| `ModelParser.InvalidBuildCondition`, `ModelValidatorImpl.InvalidBuildCondition`, `DuplicateBuildCondition` | `post` entry without a block; unknown condition; repeated condition | Verified: the 11 names from `@Symbol` in `model.conditions`, ordered by `@Extension` ordinal; the list format `[always, changed, ...]` is **verified on the controller (milestone 2)** |
| `ModelValidatorImpl.NoEnvVars`, `InvalidIdentifierInEnv`, `ModelParser.DuplicateEnvVar`, `InvalidEnvironmentIdentifier` | Empty `environment`; a name outside `[A-Za-z_][A-Za-z0-9_]*`; a repeated name; an entry that is not `NAME = value` | Verified text; value rules (quoting, `+` joins) are not checked yet |
| `ModelValidatorImpl.EmptyWhen`, `NoTools`, `EmptySection` | Empty `when`, `tools`, or `options`, `triggers`, `parameters`, `libraries`, `post` | Verified text; `{0}` is the section name (`post can not be empty`): **verified on the controller (milestone 2)** |
| `ModelParser.InvalidInputField`, `ModelValidatorImpl.MissingInputMessage` | Unknown field in `input`; no `message` | Verified: fields from the `parseInput` closure |
| `ModelValidatorImpl.NoAxes`, `NoExcludes` | Empty `axes`, `exclude` or `excludes` | Verified text; an empty `exclude` is `NoAxes` (**verified on the controller, milestone 2**) |
| `jr.syntax.*`, `jr.limits.*`, `jr.input.*`, `jr.declarative.expected-section` | Groovy syntax, input limits, encoding; a statement that is not a section in `pipeline` or `matrix` | Ours. Groovy's grammar is not available offline: a `{` on the next line (Allman style), `else`, `catch` or `finally`, and a leading `.`, `?.`, `&&` or `\|\|` continue a statement (**unverified** against Groovy's parser; chosen to avoid false errors) |

Not checked in milestone 1, because each needs the step catalogue or more Groovy semantics:
step names and parameters, agent types and options from plugins, `when` conditions, `options`
names, environment value rules, axis `name` and `values`, and Groovy compilation errors inside
`script` blocks. Milestone 2 checks all of these except environment value rules and `script`
blocks.

### Tests

| Layer | Where (in `crates/jr-jenkinsfile/`) |
|---|---|
| Unit | `src/*.rs`: every string form, division versus slashy string, statement continuation, bracket errors, depth limit, positions |
| Property | `tests/properties.rs`: any text or bytes never panic and give sorted, in-range positions; generated valid pipelines (random stage trees, `parallel`, `post`, `environment`, Allman or K&R braces) have no diagnostics; removing any brace, or cutting the file, is always an error |
| Corpus | `tests/corpus/{valid,invalid}/*.Jenkinsfile` with `.expected` reports (11 valid, 18 invalid); `JR_BLESS=1` regenerates them |
| CLI | `tests/cli.rs`: formats, exit status, standard input, size limit |
| Fuzz | `fuzz/fuzz_targets/jenkinsfile_check.rs`, nightly in CI |

Jenkins core's own `jenkins/Jenkinsfile` (Scripted) checks clean.

### Next milestone

Milestone 1 listed three things next; [milestone 2](#as-built-milestone-2) did them: the
correctness check against the controller's validator, the step catalogue (exported by a Script
Console script rather than an adapter plugin, see below) and SARIF output.

## As built (milestone 2)

Milestone 2 adds what needs knowledge of a controller: a **step catalogue**, checks against it,
**SARIF** output for CI, and the **comparison with the controller's own validator**, recorded so
that it runs offline as a test.

```bash
jr-jenkinsfile check Jenkinsfile                                   # built-in catalogue
jr-jenkinsfile check --catalog catalog.json Jenkinsfile            # your controller's export
jr-jenkinsfile check --catalog builtin --catalog vars.json Jenkinsfile   # merged
jr-jenkinsfile check --format sarif Jenkinsfile > jr-jenkinsfile.sarif
```

### Step catalogue

A catalogue is one JSON file (format `"version": 1`). Every list is optional; a missing or
empty one means "not known" and its check is skipped. Unknown fields are ignored.

| Field | Content | Checked |
|---|---|---|
| `complete` | `true` when the file lists everything installed on its controller | Decides the severity, below |
| `steps` | `{name, block, parameters: [{name, required}]}`; `parameters` is `null` when the controller could not describe the step | Step names, named parameters, required parameters, positional arguments |
| `agentTypes` | `{name, parameters}` | `agent { type ... }` and the options in its block |
| `whenConditions` | names | `when` conditions, also inside `not`, `allOf`, `anyOf` |
| `options`, `stageOptions` | names | `options { }` of `pipeline`, and of a stage or matrix (a shorter list) |
| `triggers`, `parameterTypes` | names | `triggers { }`, `parameters { }` and `input { parameters { } }` |
| `tools` | `{name, installations}` | `tools { type 'installation' }` |
| `source` | Jenkins and plugin versions | Not read; it records where the file came from |

**Producing one.** [`catalog/export-catalog.groovy`](https://github.com/IncepTools/jenkins-rust/blob/main/crates/jr-jenkinsfile/catalog/export-catalog.groovy)
writes the catalogue of the controller it runs on. Run it in *Manage Jenkins → Script Console*,
or with an administrator's API token:

```bash
curl -fsS -u "$JENKINS_USER:$JENKINS_TOKEN" \
  --data-urlencode "script@crates/jr-jenkinsfile/catalog/export-catalog.groovy" \
  "$JENKINS_URL/scriptText" > catalog.json
```

The script only reads: `StepDescriptor.all()` and the `DescribableModel` of each step, the
symbols reachable through the `step` and `wrap` meta-steps (such as `junit`), and the agent
types, `when` conditions, options, triggers, parameter types and tool types that the
`pipeline-model-definition` plugin lists (`DeclarativeAgentDescriptor`,
`DeclarativeStageConditionalDescriptor`, `Options`, `Triggers`, `Parameters`, `Tools`), plus the
names of the configured tool installations. Running Groovy in the Script Console needs the
*Administer* permission; read the script before you run it. The design above planned a small
adapter plugin for this; a script needs nothing installed. Some of the plugin methods it calls
may be marked `@Restricted` (**unverified**); that is fine in the Script Console, but an adapter
plugin built later must check it.

**Built-in catalogue.** [`catalog/builtin.json`](https://github.com/IncepTools/jenkins-rust/blob/main/crates/jr-jenkinsfile/catalog/builtin.json)
is that script's output on the reference validator controller (below): Jenkins 2.580.3,
`pipeline-model-definition` 2.2296.vdf475b_647b_d8, and the plugins in
[`docker/jenkins/jenkinsfile/plugins.txt`](https://github.com/IncepTools/jenkins-rust/blob/main/docker/jenkins/jenkinsfile/plugins.txt)
with their dependencies (85 plugins): 101 steps, 6 agent types, 14 `when` conditions, 30
options (18 in a stage), 3 triggers, 8 parameter types and 12 tool type names. It is embedded
in the binary and used when no `--catalog` is given. It is **not complete** (the controller that
runs your Pipeline has other plugins), and its tool installation names are dropped (they are
configuration, not plugins).

**Severity.** With a complete catalogue (`"complete": true`, as the export writes), a problem
found through it is an **error**, as it would be on that controller. Otherwise it is a
**warning**: exit status 0, because plugins and their versions differ. The code is the same
either way. One exception: an **unknown step is always a warning**
(`jr.catalog.unknown-step`), because the controller's validator accepts any step name; it may be
a shared library's global variable, and the build fails only when the step runs (verified on the
controller: `nosuchstep "x"` validates).

**Merging.** `--catalog` can be repeated; `builtin` names the embedded one. A later file's step
replaces an earlier one's; list entries are added. The result is complete when any input is. A
shared library's `vars/` steps can go in a small file such as
`{"version": 1, "steps": [{"name": "buildPlugin"}]}`, merged after the controller's export.

### Rules added

Every rule below was checked against the controller's answers in the comparison; the message
texts come from the plugin's `Messages.properties`.

| Code | Fires when | Needs a catalogue |
|---|---|---|
| `ModelValidatorImpl.InvalidStepParameter` | A named argument the step does not have; "did you mean" is the nearest name by edit distance, first on a tie (Jenkins core's `EditDistance.findNearest`) | Yes |
| `ModelValidatorImpl.MissingRequiredStepParameter` | A required parameter is missing, one message each; only when every given name is valid, as the controller does | Yes |
| `ModelValidatorImpl.TooManyUnnamedParameters` | More than one positional argument, or a positional one beside named ones | Yes |
| `ModelValidatorImpl.NotSingleRequiredParameter` | One positional argument to a step that does not have exactly one required parameter. The controller reports a type error instead when the step has no required parameter (`timestamps 'x'`); same verdict | Yes |
| `jr.catalog.unknown-step` | A step the catalogue does not list (always a warning) | Yes |
| `ModelValidatorImpl.InvalidAgentType`, `InvalidAgentParameter` | Unknown agent type; unknown option in its block (`docker { bogus 1 }`). The controller's list leaves out `node`, the catalogue's has it | Yes |
| `ModelValidatorImpl.UnknownWhenConditional` | Unknown `when` condition (`beforeAgent`, `beforeInput`, `beforeOptions` are not conditions) | Yes |
| `ModelValidatorImpl.InvalidSectionType` | Unknown option (pipeline or stage list), trigger, parameter type or tool type | Yes |
| `ModelValidatorImpl.NoToolVersion` | `tools { maven 'm3' }` where the controller has no installation `m3` (complete catalogue only) | Yes |
| `ModelValidatorImpl.BlockedStep` | `stage` or `properties` in `steps`; `parallel` anywhere but as the only step of a stage's `steps`; `node`, `stage`, `properties` or `parallel` inside a directive's method arguments | No |
| `ModelParser.ExpectedClosureOrFailFast`, `ExpectedBoolean` | A `parallel` step argument that is neither a closure nor `failFast: true\|false` | No |
| `ModelValidatorImpl.NestedWhenNoArgs`, `NestedWhenWithoutChildren`, `NestedWhenWrongChildrenCount`, `NoNestedWhenAllowed` | `allOf`/`anyOf`/`not` with arguments or without children, `not` with more than one; a block on a simple condition such as `branch` | No |
| `ModelParser.CannotHaveBlocks`, `MapNotAllowed`, `MethodCallWithClosure`, `ModelValidatorImpl.MixedNamedAndUnnamedParameters` | An `options`, `triggers` or `parameters` entry with a block, written as a map, with a closure in its arguments, or mixing named and positional arguments | No |
| `ModelValidatorImpl.DuplicateOptionName`, `DuplicateTriggerName` | The same option or trigger twice | No |
| `ModelParser.ExpectedLibrary`, `ExpectedTool` | A `libraries` entry that is not `lib(...)`; a bare tool name | No |
| `ModelValidatorImpl.RequiredSection`, `DuplicateAxisName`, `DuplicateAxisValue`, `InvalidIdentifierInEnv`, `ModelParser.ExpectedStringLiteral`, `MatrixExcludeAxisValuesOrNotValues` | A matrix `axis` without `name` or `values`, a repeated name or value, a name that is not an identifier, a name or value that is not a literal; an `exclude` axis with both or neither of `values` and `notValues` | No |
| `jr.syntax.duplicate-named-argument` | The same named argument twice in a step call: a Groovy compilation error | No |

A `pipeline { }` inside a method definition (`def call() { ... }`, a shared library's
`vars/*.groovy`) is now checked as a Declarative Pipeline; milestone 1 reported it as
`PipelineBlockNotAtTop`, and the controller accepts it.

### SARIF output

`--format sarif` writes one [SARIF 2.1.0](https://docs.oasis-open.org/sarif/sarif/v2.1.0/sarif-v2.1.0.html)
log with one run. Every distinct code is a rule in `tool.driver.rules` (with
`defaultConfiguration.level` and a `helpUri` to this page); every diagnostic is a result with
`ruleId`, `ruleIndex`, `level` (`error` or `warning`), `message.text` and one physical location:
the path as a relative, percent-encoded URI and a region with 1-based `startLine`,
`startColumn`, `endLine` and `endColumn` (end exclusive). Columns count Unicode code points, so
the run sets `"columnKind": "unicodeCodePoints"`. Diagnostics dropped by the 500-per-file limit
are a tool execution notification. The exit status is the same as for the other formats, so a
CI job that uploads the log must not stop at exit status 1:

```yaml
- run: jr-jenkinsfile check --format sarif Jenkinsfile > jr-jenkinsfile.sarif || true
- uses: github/codeql-action/upload-sarif@v3
  with:
    sarif_file: jr-jenkinsfile.sarif
```

The structure is tested in `tests/cli.rs` (`assert_sarif_structure`): version and schema, the
driver, unique rule ids, every `ruleIndex` pointing at its `ruleId`, levels, and well-formed
regions. It is not validated against the JSON schema itself (that would need a new dependency).

### Comparison with the controller's validator

**Setup.** The stock controller of the equivalence stack (`jenkins-stock`, `make
up-equivalence`) does **not** have `pipeline-model-definition`: its plugin list
([`docker/jenkins/plugins.txt`](https://github.com/IncepTools/jenkins-rust/blob/main/docker/jenkins/plugins.txt))
has only `workflow-*` plugins. So the comparison has its own controller: the `validator` stage of
[`docker/jenkins.Dockerfile`](https://github.com/IncepTools/jenkins-rust/blob/main/docker/jenkins.Dockerfile)
(the stock image plus the plugins above), compose profile `jenkinsfile`, on `127.0.0.1:18082`,
configured by [`docker/jenkins/jenkinsfile/validator.yaml`](https://github.com/IncepTools/jenkins-rust/blob/main/docker/jenkins/jenkinsfile/validator.yaml).
It shares the git-ignored admin password file with the other profiles and never runs a build.

```bash
make jenkinsfile-validate                      # start it, compare the corpus, re-record the verdicts
make jenkinsfile-validate JF_EXTRA=path/to/dir # also compare more files (not recorded)
docker compose --profile jenkinsfile down      # stop it
```

[`tests/jenkinsfile/compare.py`](https://github.com/IncepTools/jenkins-rust/blob/main/tests/jenkinsfile/compare.py)
exports the controller's catalogue with the script above, then for each file asks
`/pipeline-model-converter/validateJenkinsfile` (the JSON form of `/validate`, the same
validator) and runs `jr-jenkinsfile check --catalog <export>`. A file is valid for the
controller when it answers `success`, and for jr-jenkinsfile when it has no error. Files without
a `pipeline` block are counted apart: the Declarative validator rejects them all ("did not
contain the 'pipeline' step"), which says nothing about their syntax.

What the controller does that matters here (all observed on 2.2296.vdf475b_647b_d8):

- It reports **at most 10 errors** per file, so only valid versus invalid is compared; positions
  are compared for information.
- It **accepts unknown step names** (see Severity above).
- It **fails with HTTP 500** on a `pipeline { }` nested in a `node { }` block
  (`invalid/nested-pipeline.Jenkinsfile`; a `NoStaplerConstructorException` in the log), so that
  file has no controller verdict. jr-jenkinsfile keeps reporting `PipelineBlockNotAtTop` there.

**Results** (2026-12-20, Jenkins 2.580.3, `pipeline-model-definition` 2.2296.vdf475b_647b_d8,
catalogue exported from the same controller):

| Corpus | Files | Declarative, with a verdict | Agree | jr stricter | jr looser |
|---|---|---|---|---|---|
| This repository's `tests/corpus/{valid,invalid,catalog}` | 39 | 35 (3 without a `pipeline` block, 1 HTTP 500) | **35 (100%)**: 10 both valid, 25 both invalid | 0 | 0 |
| The plugin's own test Jenkinsfiles, `pipeline-model-definition/src/test/resources` at commit `df475b6` (the 2.2296 release), MIT licence, not copied here | 427 | 416 (11 without a `pipeline` block) | **401 (96.4%)**: 269 both valid, 132 both invalid | 0 | 15 |

On the plugin's files, the first run with only the catalogue checks agreed on 368 of 416 (3
stricter, 45 looser). The rules in the table above, the method-definition rule, numbers and
booleans as matrix axis values, and the deeper `parallel` nesting fixed 33 of those 48: all 3
stricter cases and 30 looser ones. Of the 132 files both call invalid, in 113 every line the
controller reports also has a jr-jenkinsfile error; the others differ in where an error is
reported (see below).

**The 15 remaining disagreements**, all where jr-jenkinsfile is looser (it misses an error).
None is fixed in milestone 2; each needs more than the catalogue has:

| Files (in `errors/` unless named) | Controller says | Why jr-jenkinsfile misses it |
|---|---|---|
| `invalidStepParameterType`, `invalidParameterTypeMethodCall`, `whenInvalidParameterType` | `Expecting "int" for parameter "time" but got "someTime"` and similar | Parameter **types** are not in the catalogue |
| `specificDescribableMatch`, `wrongParameterNameMethodCall`, `whenUnknownParameter`, `whenMissingRequiredParameter`, `tooFewMethodCallArgs` | Unknown, missing or too few arguments of a trigger, a build parameter or a `when` condition | The catalogue has parameters for steps and agent types only, not for options, triggers, parameter types or conditions |
| `properties/stashWithExcessPropertyValue`, `properties/stashWithNegativePropertyValue` | `The number of builds to preserve must be between 1 and 50.` | A value rule of one option, coded in its plugin |
| `when/conditions/changelog/badRegularExpression` | Not a valid regular expression | Would need Java's regular expression syntax |
| `invalidMultiExpressionEnvironment` | Environment values joined with something other than `+`, or unquoted | Environment value rules are not checked yet |
| `bigIntegerFailure` | `BigIntegers cannot be used as constants in Declarative` | Number ranges are not checked |
| `emptyParallel` | `parallel()` with no branches as the only step: `NothingForStage` | Not modelled |
| `localASTTransformInCompilation` (top level) | Rejected, no message: an `@ASTTest` annotation that would run code at compile time | Security checks of Groovy compilation are the controller's |

**Same verdict, different message or position.** Where both call a file invalid, the controller
sometimes reports at the enclosing keyword (`stages` for a duplicate stage name, `post` for a
duplicate condition, `options` or `triggers` for a duplicate entry, `tools` for a bare tool), adds
a consequential error (`Missing required section "agent"` at line 1 when `agent` is malformed,
`No tools specified` after a bad entry), or stops at the first Groovy syntax error. These are
not counted as disagreements.

**Offline replay.** `make jenkinsfile-validate` writes each corpus file's controller verdict to
`tests/corpus/controller-verdicts.json`. `tests/controller.rs` replays it without a controller:
every Declarative file must get the same verdict from jr-jenkinsfile with `catalog/builtin.json`
taken as complete, except a listed, explained disagreement (there are none), and every corpus
file must have a recorded verdict. Re-export `catalog/builtin.json` and re-record the verdicts
together; a test checks that both name the same Jenkins and plugin versions. The plugin's test
files are not copied into this repository; rerun them with
`make jenkinsfile-validate JF_EXTRA=<checkout>/pipeline-model-definition/src/test/resources`.

### Tests (milestone 2)

| Layer | Where (in `crates/jr-jenkinsfile/`) |
|---|---|
| Unit | `src/catalog.rs`: the built-in catalogue parses, versions, merging, edit distance as Jenkins computes it; `src/lib.rs`: SARIF URIs |
| Corpus | `tests/corpus/{valid,invalid,catalog}` (14 valid, 24 invalid, 1 catalogue-only), checked with the built-in catalogue plus `tests/corpus/catalog-extra.json` (a plugin agent type, which also tests merging); `catalog/` files must give warnings and no error |
| Controller replay | `tests/controller.rs`, as above |
| CLI | `tests/cli.rs`: SARIF structure and content, catalogue severity, `--catalog` merging and errors |
| Fuzz | `fuzz/fuzz_targets/jenkinsfile_check.rs` also checks with the complete catalogue (every finding kept, never less severe) and reads the input as a catalogue |

### Next

1. Parameters of options, triggers, parameter types and `when` conditions, and parameter types,
   in the catalogue: 8 of the 15 remaining disagreements.
2. Environment value rules and number ranges.
3. Then the lint rules, the formatter (lossless CST) and the LSP.

## Open questions

- Ship the catalogue for popular plugins in the release, or always generate it from the user's controller?
- VS Code extension in this repository or separately?
