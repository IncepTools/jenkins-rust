# CLAUDE.md

All project rules for AI assistants live in AGENTS.md, which is imported here so there is one
source of truth:

@AGENTS.md

## Claude Code specifics

- Before editing a doc, read the docs it links to; keep cross-links working (relative paths and
  `#anchors`).
- For broad questions about upstream Jenkins ("where is X implemented?"), search the `jenkins/`
  submodule with a subagent and bring back only the conclusion, with file paths.
- Run `python3 tests/upstream/run_upstream_tests.py --check` after touching
  `tests/upstream/manifest.toml`.
- Don't commit or push unless asked; show the proposed commit message first.
