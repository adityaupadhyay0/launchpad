# The Launchpad workflow language, version 1

A workflow is your way of working, written down so that people and agents can both follow it, and so that Launchpad can prove it was followed. A workflow is one TOML file. It names the stages work goes through. Each stage states what may change and what must be true when the stage ends.

This document is the language's specification. The reference implementation is `crates/lp-workflow`. `launchpad workflows lint` checks a file against it.

## A complete example

```toml
schema = 1
name = "tdd"
title = "Test-driven development (red, green, refactor)"
version = "1.0.0"
principle = "Red: a failing test states the next behaviour. Green: the simplest code makes it pass. Refactor: improve the design while every test stays green."
source = "After Kent Beck, Test-Driven Development: By Example (2002)"
harness = "strict"

[[stages]]
id = "red"
instruction = "Write the next failing test for the behaviour asked for."
scope = "tests"
check = "tests_fail"

[[stages]]
id = "green"
instruction = "Make the failing test pass with the simplest change."
scope = "code"
check = "tests_pass"
max_changed_lines = 200

[[stages]]
id = "refactor"
instruction = "Improve the code you just wrote without changing behaviour."
scope = "code"
check = "tests_pass"
max_changed_lines = 150
```

Read at the sentence level (`launchpad workflows --show tdd --level sentence`):

> Test-driven development (red, green, refactor): red (tests that fail first), then green (until tests pass), then refactor (until tests pass); strictly verified, changes kept under 150 lines.

## Workflow fields

| Field | Required | Meaning |
|---|---|---|
| `schema` | yes | The language version. Always `1` for this document. |
| `name` | yes | Kebab-case identifier (`a-z`, `0-9`, `-`, starting with a letter). The file must be named `<name>.toml`. |
| `title` | yes | Human title, shown everywhere. |
| `version` | yes | `major.minor.patch`. References may pin it: `tdd@1.0.0`. |
| `principle` | yes | The idea behind the workflow, in one or two sentences. It is shown to people and given to agents. |
| `source` | no | Attribution: where the practice comes from. |
| `harness` | yes | How strictly runs are verified (below). |
| `extends` | no | Another workflow to start from, optionally pinned (`test-first@1.0.0`). See Inheritance. |
| `stages` | yes* | Ordered stages. A workflow that `extends` another may have none. |

### Harness

- `light`: one attempt per stage, no model escalation, no warnings ratchet. For trivial work.
- `standard`: the configured attempts, escalation through the model ladder, and the warnings ratchet if enabled.
- `strict`: requires a test command, and always ratchets warnings, so no new compiler warnings are allowed.

## Stage fields

| Field | Required | Meaning |
|---|---|---|
| `id` | yes | Unique within the workflow. |
| `instruction` | yes | What to do in this stage, written for a capable colleague. |
| `scope` | yes | `tests` (only test files may change), `code` (only non-test files), or `any`. |
| `check` | yes | What must be true at the end: `tests_fail`, `tests_pass`, `command`, `approval`, or `none`. |
| `command` | with `check = "command"` | The command that must exit 0. |
| `role` | with `check = "approval"` | `approver` or `admin`: who may approve. Approval is always given by a person through the CLI. |
| `max_changed_lines` | no | Size budget: added plus deleted lines in this stage. |
| `max_changed_files` | no | Size budget: files changed in this stage. |
| `models` | no | Model ladder for this stage, cheapest first, overriding the repository's. Entries may name a worker: `claude-code:opus`, `agy:gemini-4-carbon-high`. |
| `max_attempts` | no | Attempts for this stage, overriding the run's. |
| `after` / `before` | no | Only in a workflow that `extends`: where a new stage goes. |

### What every run guarantees, whatever the workflow

Independent of the stages, every change Launchpad verifies is checked for the following:

- **Scope:** nothing outside the plan's scope or the repository's protected paths changes.
- **Test integrity:** no test is deleted, weakened, or moved out of test paths.
- **Dependencies:** a new dependency needs a person's approval.
- **The repository's own build, tests and lint**, run in a clean worktree by a verifier that did not write the change.

The run record names every check, with its status: proven, failed, not run, or not checked.

## Inheritance

```toml
schema = 1
name = "our-tdd"
title = "TDD, our way"
version = "0.1.0"
principle = "TDD with a smaller green step and a human look before refactoring."
harness = "strict"
extends = "tdd@1.0.0"

[[stages]]
id = "green"                       # same id: replaces the parent's stage in place
instruction = "Make the failing test pass with the simplest change."
scope = "code"
check = "tests_pass"
max_changed_lines = 80

[[stages]]
id = "look"                        # new id: inserted where it says
after = "green"
instruction = "A person looks at the green code before the refactor."
scope = "any"
check = "approval"
role = "approver"
```

Top-level fields of the child replace the parent's. Cycles are rejected. `launchpad workflows diff tdd our-tdd` says in plain words what the child changes.

## Where workflows live, and which one wins

1. **The repository:** `.launchpad/workflows/<name>.toml`.
2. **The team:** `<org library>/teams/<team>/workflows/`.
3. **The organisation:** `<org library>/workflows/`.
4. **Built in:** change, contract-first, incident, safe-refactor, test-first, proof-first, tdd, karpathy-guidelines, spec-first, tidy-first.

A higher level hides a lower one of the same name. A file containing only `disabled = true` hides a built-in. An organisation's `policy.toml` can raise the harness, require stages and cap budgets for every workflow. No repository can remove those requirements.

## Levels of reading

Every workflow can be read at four levels, in the terminal (`--level`) and in the studio:

1. **Sentence:** the whole workflow in one line.
2. **Steps:** one line per stage, giving its promise (`only tests may change · the new tests must fail`).
3. **Details:** every field.
4. **Source:** this TOML.

## Portability

`launchpad workflows export <name> --to claude-skill | agents-md | cursor-rules | mcp-prompt` writes the same workflow for other tools. There it is advice rather than a guarantee, because only Launchpad proves the stages.

`launchpad workflows import <file|dir|github url>` turns a skill written for those tools into this language.
