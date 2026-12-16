# Copilot instructions

Follow the repository rules in [AGENTS.md](../AGENTS.md). They are the single source of truth for
AI assistants in this project. The most important ones:

- No functional change to Jenkins when a feature is off; never break existing plugins.
- Use only public Jenkins extension points; Jenkins (the Java adapter) decides permissions.
- Never modify the `jenkins/` submodule; it is a read-only pointer to jenkinsci/jenkins.
- Verify every claim about upstream Jenkins in `jenkins/`; label unmeasured performance numbers as estimates.
- Never add secrets, credentials, or real hostnames.
- Rust: no `unwrap()` on runtime data, bounded buffers, timeouts on all network calls, clippy clean.
- Update docs and tests in the same change; architecture changes need an ADR.
