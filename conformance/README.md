# Launchpad workflow language: reference test suite

This folder lets any harness check that it reads Launchpad workflows the way Launchpad does (LANG-08). The language itself is specified in [docs/language.md](../docs/language.md).

- `cases/` holds workflow files: valid ones, and ones that must be refused.
- `cases.json` says, for each case, either the stages it resolves to (after `extends`) and the promise each stage makes, or the words its error must contain.

To run it against your implementation: copy `cases/` into a repository's `.launchpad/workflows/`, load each case by name, and compare with `cases.json`. Launchpad runs the same suite in `crates/lp-workflow/tests/conformance.rs`.

A promise is the stage's scope, its check and its budget in plain words, joined by ` · `. Implementations that show workflows to people should use these words, so a workflow reads the same everywhere.
