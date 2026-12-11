# Changelog

All notable changes are listed here. Versions follow [Semantic Versioning](https://semver.org/); until 1.0 a minor version may change the command line.

## 0.1.1

- `launchpad merge` uses your git identity, and works on machines with none configured.
- Release builds for Intel Macs run on current GitHub runners.

## 0.1.0 (preview)

First public release.

- **Workflows as a language:** stages with scopes, checks and budgets; `extends`, organisation policy packs, a migration rule (`launchpad workflows migrate`) and a reference test suite (`conformance/`).
- **Ten built-in workflows:** change, contract-first, incident, safe-refactor, test-first, proof-first, tdd, karpathy-guidelines, spec-first, tidy-first.
- **Import and export:** turn a SKILL.md, a folder of skills or a GitHub repository into workflows; export to Claude skills, AGENTS.md, Cursor rules and MCP prompts.
- **The studio:** read a workflow at four levels of detail and see what every edit changes before you save (`launchpad studio`).
- **Runs with proof:** planning, model ladders across providers, verification in worktrees, review packets, a hash-chained ledger with evidence referenced by hash.
- **MCP both ways:** drive Launchpad from Claude Code, Antigravity, OpenCode, Cursor, Codex or VS Code (`launchpad connect`); call other MCP servers.
- **For organisations:** `launchpad insights`, `adopt`, impact and adoption reports, people and attribution, review routing and review time, graduated autonomy, escaped-defect tracing, shared lessons, improvement proposals, workspaces, vocabulary.
- **Registry:** publish signed, immutable workflow packs to a git index; install with hash, signature and command checks; measured listings.
- **Integrations:** GitHub, GitLab and Jira issues in, pull and merge requests out with the review packet.
- **Parallel work:** `launchpad parallel plan` and a merge queue that never pushes.
