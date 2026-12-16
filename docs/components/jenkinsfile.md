# `jr-jenkinsfile`: Jenkinsfile parser, linter and language server

Status: **Draft** · Phase 2 (can start any time; good first project for new contributors)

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

## Open questions

- Ship the catalogue for popular plugins in the release, or always generate it from the user's controller?
- VS Code extension in this repository or separately?
