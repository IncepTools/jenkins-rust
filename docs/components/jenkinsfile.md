# `jr-jenkinsfile`: Jenkinsfile parser, linter and language server

Status: **Milestone 1 built** (offline checker CLI, see [As built](#as-built-milestone-1)); the
rest of this design is **Draft** · Phase 2 (can start any time; good first project for new
contributors)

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
| Step catalogue, linter rules, formatter, LSP, SARIF | Not started |

**Limits** (R4): files over 1 MiB (`--max-bytes`) are refused unread; nesting of brackets and
`${}` deeper than 128 levels stops parsing with `jr.limits.depth` (so no stack overflow); at most
500 diagnostics per file, the rest counted. Input that is not UTF-8 is reported
(`jr.input.not-utf8`); a UTF-8 byte order mark is ignored. Nothing touches the network.

### Diagnostics and how each was checked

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
| `Parser.MultipleOfSection` | A section repeated in `pipeline`, `stage` or `matrix` | Verified text; the `{0}` argument (the section name here) is **unverified** |
| `ModelParser.InvalidSectionDefinition` | A section that needs a block has none | Verified text; the `{0}` argument (the statement's source here) is **unverified** |
| `ModelParser.PipelineStepWithoutBlock`, `PipelineBlockNotAtTop` | `pipeline` without a block; `pipeline { }` inside another block | Verified text; `{0}` = `pipeline` is **unverified** |
| `ModelParser.InvalidAgent`, `OneAgentMax`, `NoArgForAgent`, `ModelValidatorImpl.NoAgentType` | `agent` not `any`, `none` or a block; more than one type in the block; no argument; empty block | Verified text. Core types `any`, `none`, `label`, `node` from `@Symbol`; on a controller the `NoAgentType` list also has plugin types (**unverified** order) |
| `ModelParser.ExpectedStage`, `StageWithoutBlock`, `ExpectedStageName` | Non-`stage` entry in `stages` or `parallel`; stage without a block or a name | Verified text |
| `ModelValidatorImpl.NoStages`, `DuplicateStageName` | Empty `stages` or `parallel`; the same name twice in **one** list | Verified; the duplicate check is in `validateElement(ModelASTStages)` |
| `ModelParser.UnknownStageSection` | Unknown name in `stage` (for example a step outside `steps`) | Verified: allowed names from the `parseStage` closure |
| `ModelValidatorImpl.NothingForStage`, `TwoOfStepsStagesParallel` | A stage with none, or more than one, of `steps`, `stages`, `parallel`, `matrix` | Verified text |
| `ModelValidatorImpl.AgentInNestedStages`, `ToolsInNestedStages`, `NoNestedWithinNestedStages` | `agent` or `tools` beside `parallel` or `matrix`; `parallel` or `matrix` in a stage directly under `parallel` or a matrix's `stages` | Verified text; deeper nesting (through sequential `stages`) is **unverified** and not checked |
| `ModelValidatorImpl.NoSteps` | Empty `steps` or `post` condition block | Verified text |
| `ModelParser.ExpectedStep`, `ObjectMethodCall` | In `steps` and block steps such as `dir`: a keyword statement (`def`, `if`, `for`, ...), an assignment, a bare name; `obj.method()` | Verified text. That Groovy statements other than method calls get `ExpectedStep` is **unverified** (inferred from `parseStep`). `script { }` content is never checked |
| `ModelParser.InvalidBuildCondition`, `ModelValidatorImpl.InvalidBuildCondition`, `DuplicateBuildCondition` | `post` entry without a block; unknown condition; repeated condition | Verified: the 11 names from `@Symbol` in `model.conditions`, ordered by `@Extension` ordinal. How the list is formatted in the message is **unverified** |
| `ModelValidatorImpl.NoEnvVars`, `InvalidIdentifierInEnv`, `ModelParser.DuplicateEnvVar`, `InvalidEnvironmentIdentifier` | Empty `environment`; a name outside `[A-Za-z_][A-Za-z0-9_]*`; a repeated name; an entry that is not `NAME = value` | Verified text; value rules (quoting, `+` joins) are not checked yet |
| `ModelValidatorImpl.EmptyWhen`, `NoTools`, `EmptySection` | Empty `when`, `tools`, or `options`, `triggers`, `parameters`, `libraries` | Verified text; the `EmptySection` `{0}` argument (the section name here) is **unverified** |
| `ModelParser.InvalidInputField`, `ModelValidatorImpl.MissingInputMessage` | Unknown field in `input`; no `message` | Verified: fields from the `parseInput` closure |
| `ModelValidatorImpl.NoAxes`, `NoExcludes` | Empty `axes` or `excludes` | Verified text |
| `jr.syntax.*`, `jr.limits.*`, `jr.input.*`, `jr.declarative.expected-section` | Groovy syntax, input limits, encoding; a statement that is not a section in `pipeline` or `matrix` | Ours. Groovy's grammar is not available offline: a `{` on the next line (Allman style), `else`, `catch` or `finally`, and a leading `.`, `?.`, `&&` or `\|\|` continue a statement (**unverified** against Groovy's parser; chosen to avoid false errors) |

Not checked in milestone 1, because each needs the step catalogue or more Groovy semantics:
step names and parameters, agent types and options from plugins, `when` conditions, `options`
names, environment value rules, axis `name` and `values`, and Groovy compilation errors inside
`script` blocks.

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

1. The **correctness check** above: run the controller's validator and `jr-jenkinsfile` over
   public `jenkinsci` Jenkinsfiles, turn every disagreement into a corpus case, and resolve the
   **unverified** rows.
2. **Step catalogue**: the adapter plugin that exports `StepDescriptor`s and Declarative
   extensions as JSON, and `--catalog` validation of steps, parameters, agent types, `when`
   conditions and options.
3. **SARIF** output for CI.
4. Then the lint rules, the formatter (lossless CST) and the LSP.

## Open questions

- Ship the catalogue for popular plugins in the release, or always generate it from the user's controller?
- VS Code extension in this repository or separately?
