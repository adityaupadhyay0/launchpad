# Launchpad

**Your way of working, as software.** Launchpad turns how you (or your best people) work with AI into workflows anyone can read, edit and run, then proves every change before it reaches you.

- **For power users:** throw in any skill, yours or anyone's, and get a workflow you can read in one sentence and edit visually. Run it on your repo, from your terminal or from Claude Code, Antigravity, OpenCode or Cursor. Every claim comes with proof.
- **For teams and firms:** AI made each developer faster; Launchpad makes the *organisation* faster. Point it at your git history to see your real team structure, where time goes, what agents can take on, and what your most reliable people do differently. Turn each finding into a shared workflow every repository runs.

Open source (Apache 2.0), written in Rust, model-agnostic. A terminal CLI and studio, an HTTP API, and MCP in both directions.

> **v0.1.0 is a preview.** The workflow language is stable (schema 1, with a migration rule); the command line may still change before 1.0. Releases come from the `stable` branch; `main` is development.

```sh
# macOS / Linux
curl -fsSL https://raw.githubusercontent.com/adityaupadhyay0/launchpad/stable/scripts/install/install.sh | sh
# Windows (PowerShell)
irm https://raw.githubusercontent.com/adityaupadhyay0/launchpad/stable/scripts/install/install.ps1 | iex
```

## Five minutes, for yourself

```sh
launchpad init                          # detects build, test and lint; writes .launchpad/config.toml
launchpad workflows                     # the built-in ways of working, one sentence each
launchpad do "add rate limiting to the API" --workflow tdd
launchpad view                          # every run, what it claimed, and the proof
```

Bring your own skills:

```sh
launchpad workflows import ~/skills/code-review.md              # a file
launchpad workflows import https://github.com/owner/skills      # someone else's skills
launchpad studio                                               # read and change them in the terminal
```

Read any workflow at the level of detail you need:

```sh
launchpad workflows --show tdd --level sentence   # one line
launchpad workflows --show tdd --level steps      # each step's one promise
launchpad workflows --show tdd --level details    # every field
launchpad workflows diff tdd my-tdd               # what an edit changes, in plain words
```

### Walk away: `--detach` and `notify`

```sh
launchpad do "add rate limiting to the API" --detach
# started WI-0000 in the background (log: .launchpad/runs/WI-0000.log)
# next: launchpad show WI-0000, or launchpad view
```

`--detach` (also on `launchpad incident`) re-launches the same command in the background and returns at once; output goes to `.launchpad/runs/<id>.log`.

To be told when a run finishes (detached or not), set `notify` in `.launchpad/config.toml` to a command line. It runs after the result is recorded, without a shell, with a 30 second limit. `{id}`, `{outcome}` (`verified`, `failed`, `awaiting_approval` or `questions`), `{title}` and `{branch}` are substituted in each argument, and the same values are set as `LP_RUN_ID`, `LP_OUTCOME`, `LP_TITLE` and `LP_BRANCH`. If it fails, `notify: failed: ...` goes to stderr and the run's outcome and exit code are unchanged. The program must be a bare name found on `PATH`.

```toml
# macOS: a script on PATH named lp-notify that runs
#   osascript -e "display notification \"$LP_OUTCOME\" with title \"Launchpad $LP_RUN_ID\""
notify = "lp-notify"
# Linux
notify = "notify-send Launchpad {id}:{outcome}"
# Windows
notify = "msg * Launchpad:{id}:{outcome}"
```

The command line is split on whitespace (no quoting), so anything that needs quotes belongs in a script that reads the `LP_*` variables.

### The launch pack

| Workflow | What it holds you to |
|---|---|
| `proof-first` | Proof before code: failing tests a person approves, then the smallest code that passes them |
| `tdd` | Red, green, refactor, with every test green after the refactor |
| `karpathy-guidelines` | Think first, minimal and surgical changes, verifiable goals, a tight size budget (after Andrej Karpathy's public observations; not endorsed by him) |
| `spec-first` | A short spec, a person approves it, tests, then the build |
| `tidy-first` | A behaviour-free tidy that makes the change easy, then the change (after Kent Beck) |
| `test-first`, `contract-first`, `safe-refactor`, `incident`, `change` | The everyday ones |

Export any of them back to the tools you use: `launchpad workflows export tdd --to claude-skill | agents-md | cursor-rules | mcp-prompt`.

## For your organisation

```sh
launchpad insights --repo api --repo web --open     # the X-ray, from git alone; contributors anonymous by default
launchpad insights --propose                        # every finding becomes an editable workflow
launchpad studio                                    # review in the terminal
launchpad workflows accept --all
launchpad share team-practice                       # into the organisation library, versioned
launchpad adopt                                     # propose the same for any other repository
```

What insights shows:

- teams as they really are;
- where time goes (files fixed again and again, many hands, single owners, lead time);
- which areas are ready for agents and which need tests first;
- what can move to agents, in hours a month;
- the practice of your most reliable contributors, as a workflow everyone can run.

Every verified change comes with a **review packet**: what was asked, what changed, the proof, the risk flags, and what was not checked. Approval stays human. Later, `launchpad impact`, `launchpad metrics` (DORA plus rework) and `launchpad adoption` show whether the gain reached the organisation.

## MCP, both ways

- **Launchpad as a server.** Your agent drives Launchpad workflows with its own subscription, and no API key is needed:

  ```sh
  launchpad connect claude-code     # or antigravity, opencode, cursor, codex, vscode
  ```

  Then ask your agent to use the launchpad tools: `work.begin`, edit, `work.check` after each stage. Launchpad checks every stage and keeps the proof.
- **Launchpad as a client.** Work comes in from GitHub, GitLab, Jira or Slack MCP servers: `launchpad do --from github:get_issue --args '{"number": 42}'`.

## Use Launchpad from your agent

Your agent (Claude Code, Antigravity, OpenCode, Cursor, Codex, VS Code) does the editing with its own subscription; Launchpad holds it to the workflow exactly as it holds a model.

1. `launchpad connect claude-code` prints the MCP entry and where it goes. `launchpad connect claude-code --write` merges it into the repository's own config (`.mcp.json`, `.cursor/mcp.json`, `.vscode/mcp.json`, `opencode.json`). Configs in your home directory (Antigravity, Codex) are printed, never written.
2. Tell the agent: *Use the launchpad MCP tools: call work.begin, edit files in the returned workdir, call work.check after each stage until done.*
3. `work.begin` gives the agent a worktree on `lp/<id>`, the stages and the rules. `work.check` checks the current stage (scope, budgets, tests failing first where the workflow says so, then full verification) and says what to fix or what comes next. `work.status` shows the run; `work.abandon` drops it and records it as failed.
4. A stage that needs a person stops the agent: only `launchpad approve --id <id> --stage <stage> --as <you>` passes it, and no MCP tool can. The finished run is in the ledger with the agent's name, like any other.

## How a run works

1. **Plan.** Launchpad plans the work, or reads the contract you wrote.
2. **Do and prove.** It runs each workflow stage on an isolated branch, then proves it independently: scope, test integrity, build, tests, lint and size budgets.
3. **Escalate on failure.** A failed attempt goes back to the model with the exact reason and escalates through your model ladder. A provider's quota limit simply moves the run to the next model.
4. **Hand over.** The result card tells you the next command (`launchpad review`, `launchpad merge`).
5. **Learn.** Lessons from failures reach every later prompt, and the workflow for each kind of work is chosen from evidence.

## Build

```
cargo test --workspace
cargo run -p lp-cli -- ops list
```

## Quick start (`launchpad init`)

Initialize a repository before running `launchpad do`:

```sh
launchpad init [--repo <dir>] [--force]
```

This detects the current branch (`base`), build command (`build`), test command (`test`), and lint command (`lint`), and writes `.launchpad/config.toml`:

```toml
# Written by launchpad init. Edit freely.
build = "cargo build --workspace"
test = "cargo test --workspace"
lint = "cargo clippy --workspace -- -D warnings"
base = "main"
verify_cache = "1024"
```

Any key that cannot be detected is omitted. `launchpad do` (and `incident` / `replay`) uses `.launchpad/config.toml` whenever explicit flags are not passed.

Set `verify_cache` to control post-run cleanup of `target/verify`: `"keep"` (never clean), `"clean"` (always remove after a run), or a whole number of megabytes (remove when larger than `N` MB; default `"1024"`).

Pass `--worker <agy|claude>` on `do`, `incident`, or `replay` (or set `worker = "claude"` in `.launchpad/config.toml`) to select the worker CLI (default: `agy`).

Set `lessons = "off"` in `.launchpad/config.toml` to disable injecting lessons from `.launchpad/lessons.md` and run history into prompts (default: `"on"`).

Set `workflow = "<name>"` in `.launchpad/config.toml` to pin a default workflow for `launchpad do` instead of choosing automatically from evidence (default: `"auto"`).

## Importing skills (`launchpad workflows import` & `launchpad do --skill`)

Import a skill or rules file (`SKILL.md`, `CLAUDE.md`, `AGENTS.md`, or a rules file) into a Launchpad workflow:

```sh
launchpad workflows import <file> [--repo <dir>] [--force] [--worker <agy|claude>] [--plan-model <model>]
```

This reads the skill, turns enforceable principles into workflow stages, scopes, checks, and diff budgets, keeps non-checkable principles as instructions, and saves the result to `<repo>/.launchpad/workflows/<name>.toml` (use `--force` to overwrite).

To import and run a skill in memory for a single work item without saving a workflow file:

```sh
launchpad do "..." --skill <file>
```

## Authoring workflows (`launchpad workflows new`, `lint`, `try`)

Create a new workflow in `.launchpad/workflows/<name>.toml` from a built-in template (default `change`), check it for common issues, and preview a plan without changing any files:

```sh
launchpad workflows new <name> [--from <workflow>] [--repo <dir>]
launchpad workflows lint <name-or-file> [--repo <dir>]
launchpad workflows try <name> "<title>" [--repo <dir>]
```

## LP-Bench

Mine replayable tasks from git history, run them across arms (`bare`, `skill`, `launchpad`, `launchpad-skill`) in isolated temporary clones, grade with held-back tests, and print a Markdown summary:

```sh
launchpad bench mine --repo . --count 30 --scan 2000
launchpad bench run --repo . --arm bare --grade "cargo test"
launchpad bench run --repo . --arm launchpad --grade "cargo test" --max-attempts 1
launchpad bench report --repo .
```

## Contributing and security

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md). Changes are listed in [CHANGELOG.md](CHANGELOG.md). Shared workflows live in [launchpad-workflows](https://github.com/adityaupadhyay0/launchpad-workflows).

## License

Apache 2.0. See [LICENSE](LICENSE).
