//! `launchpad` — the command-line surface of the operation registry (INT-01, INT-10).
//!
//! Output contract: human-readable text by default; `--json` prints exactly one
//! JSON value on stdout. Errors go to stderr. Exit codes: 0 success,
//! 1 a check failed (invalid profile, broken ledger, denied change),
//! 2 usage or I/O error.

use clap::{Parser, Subcommand, ValueEnum};
use lp_core::{Actor, DeploymentProfile};
use lp_gov::authorize_profile_change;
use lp_ledger::{FileLedger, LedgerError};
use lp_ops::{Effect, Registry};
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

mod adapters_cli;
mod connect;
mod gate;
mod house;
mod orch;
mod org;
mod orgmodel;
mod registry_cli;
mod tui;
mod ui;

#[derive(Parser, Debug)]
#[command(
    name = "launchpad",
    version,
    about = "Launchpad: the system for working on software"
)]
struct Cli {
    /// Print machine-readable JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum QueueCommand {
    /// Add a work item to the backlog.
    Add {
        title: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long)]
        description_file: Option<PathBuf>,
        #[arg(long)]
        workflow: Option<String>,
    },
    /// Add every *.md in a directory (or one file): first heading is the title, the rest the description.
    Import { path: PathBuf },
    /// Work through queued items, at most N at a time, until the backlog is empty.
    Run {
        #[arg(long, default_value_t = 2)]
        parallel: usize,
    },
}

#[derive(Subcommand, Debug)]
enum ParallelCommand {
    /// Integrate verified branches in order: each is merged onto a scratch copy of the base
    /// together with everything accepted ahead of it and tested there; conflicts and red results
    /// are reported, never merged. `--land` fast-forwards the base when it is checked out and
    /// clean. Never pushes.
    Merge {
        /// Work item ids (lp/<id>) or branch names, in merge order.
        items: Vec<String>,
        /// Test command (default: the repository's).
        #[arg(long)]
        test: Option<String>,
        /// Fast-forward the base to the result.
        #[arg(long)]
        land: bool,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Plan waves for work items given as files (tasks/<id>.md) or the queue.
    Plan {
        /// Work item files.
        items: Vec<PathBuf>,
        /// At most this many items at once.
        #[arg(long, default_value_t = 3)]
        max_parallel: usize,
        /// Skip reading the worker's quota.
        #[arg(long)]
        no_quota: bool,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Initialize `.launchpad/config.toml` by detecting build, test, lint, and base branch.
    Init {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Overwrite an existing `.launchpad/config.toml`.
        #[arg(long)]
        force: bool,
    },
    /// Inspect the operation registry.
    Ops {
        #[command(subcommand)]
        command: OpsCommand,
    },
    /// Work with deployment profiles.
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Work with the cost ledger.
    Ledger {
        #[command(subcommand)]
        command: LedgerCommand,
    },
    /// Observation mode (DISC-13): read-only assessment of a repository.
    /// Text: the Markdown report. JSON: the Assessment. Not a directory: exit 2.
    Observe {
        /// Repository root.
        path: PathBuf,
        /// Most recent commits to analyze.
        #[arg(long, default_value_t = 1000)]
        max_commits: usize,
        /// Also write the report (Markdown, or JSON with --json) to this file.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Verify a change between two revisions (VER): scope, test integrity, build, test, lint.
    /// Text: one line per layer `<layer>  <status>  <detail>` then `PASSED` or `FAILED`.
    /// JSON: the VerificationReport. Exit 0 passed, 1 failed, 2 error.
    Verify {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Base revision.
        #[arg(long, default_value = "main")]
        base: String,
        /// Head revision.
        #[arg(long, default_value = "HEAD")]
        head: String,
        /// Allowed path pattern (repeatable); none means everything is allowed.
        #[arg(long = "allow")]
        allow: Vec<String>,
        /// Protected path pattern (repeatable).
        #[arg(long = "protect")]
        protect: Vec<String>,
        /// Build command line; default: the first build command `lp_repo::scan` detects.
        #[arg(long)]
        build: Option<String>,
        /// Test command line; default: the first detected test command.
        #[arg(long)]
        test: Option<String>,
        /// Lint command line; default: none.
        #[arg(long)]
        lint: Option<String>,
        /// Who produced the change (a human principal).
        #[arg(long, default_value = "unknown")]
        producer: String,
    },
    /// Do a work item using a workflow (default: `auto`): plan, implement on branch `lp/<id>`,
    /// verify independently, retry with feedback. Never merges.
    /// Lessons from `.launchpad/lessons.md` and run history are included unless `lessons = "off"`
    /// in `.launchpad/config.toml`.
    /// Title may be given as the first positional argument or with `--title` (positional wins);
    /// missing title exits 2. Live progress is printed to stderr as events occur.
    /// Text: goal, criteria, `workflow: {name}@{version}`, `warnings baseline: {n}` (when ratchet is active),
    /// each attempt (`attempt {n} [{stage}] {model}: passed|failed|no changes`, or without `[{stage}]` for single-stage),
    /// a result card (`outcome`, `branch`, `files`, `tests added`, `tokens`, `next`) for non-plan-only runs,
    /// then `VERIFIED lp/<id>`, `FAILED lp/<id>`, `AWAITING APPROVAL <stage> (<role>) lp/<id>`,
    /// or `QUESTIONS` followed by `- {question}` lines.
    /// JSON: the AgentReport. Exit 0 verified (or plan printed with --plan-only),
    /// 1 failed, 3 needs clarification, 4 awaiting approval, 2 error.
    Do {
        /// One-line title (positional, or `--title`).
        title: Option<String>,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Workflow name (default: `workflow` in `.launchpad/config.toml`, else `auto`).
        #[arg(long)]
        workflow: Option<String>,
        /// Work item id.
        #[arg(long, default_value = "WI-0000")]
        id: String,
        /// One-line title (overridden by positional `TITLE` when both are given).
        #[arg(long = "title")]
        title_flag: Option<String>,
        /// Details.
        #[arg(long, default_value = "")]
        description: String,
        /// Base revision.
        #[arg(long)]
        base: Option<String>,
        /// Worker CLI to use (`agy` or `claude`).
        #[arg(long)]
        worker: Option<String>,
        /// Implementation attempts at most.
        #[arg(long, default_value_t = 3)]
        max_attempts: usize,
        /// Planning model.
        #[arg(long)]
        plan_model: Option<String>,
        /// Implementation models, cheapest first (repeatable).
        #[arg(long = "impl-model")]
        impl_models: Vec<String>,
        /// Build command line; default: detected.
        #[arg(long)]
        build: Option<String>,
        /// Test command line; default: detected.
        #[arg(long)]
        test: Option<String>,
        /// Only plan; print the plan and change nothing.
        #[arg(long)]
        plan_only: bool,
        /// Skip the planning model call and derive the plan from the description.
        #[arg(long)]
        no_plan: bool,
        /// Allow new compiler warnings (disables the warnings ratchet).
        #[arg(long)]
        allow_new_warnings: bool,
        /// Deployment profile TOML path.
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Resume a paused run awaiting approval.
        #[arg(long)]
        resume: bool,
        /// Import a skill file in memory and run that workflow.
        #[arg(long)]
        skill: Option<PathBuf>,
        /// Take the work from an MCP tool: `<server>:<tool>` (servers in .launchpad/config.toml);
        /// its text becomes the description and its first line the title.
        #[arg(long)]
        from: Option<String>,
        /// Arguments for `--from`, as JSON.
        #[arg(long = "args", default_value = "{}")]
        from_args: String,
        /// Run in the background: print the run id and return at once (log in
        /// `.launchpad/runs/<id>.log`).
        #[arg(long)]
        detach: bool,
    },
    /// Respond to an incident using the `incident` workflow (reproduce as a failing test, then fix)
    /// and write a blameless postmortem to `.launchpad/postmortems/<run_id>.md`.
    /// Title may be given as the first positional argument or with `--title` (positional wins);
    /// missing title exits 2. Live progress is printed to stderr, and a result card is printed
    /// to stdout before the final outcome line (unless `--plan-only` or `--json`).
    Incident {
        /// One-line title (positional, or `--title`).
        title: Option<String>,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Work item id.
        #[arg(long, default_value = "WI-0000")]
        id: String,
        /// One-line title (overridden by positional `TITLE` when both are given).
        #[arg(long = "title")]
        title_flag: Option<String>,
        /// Details.
        #[arg(long, default_value = "")]
        description: String,
        /// Base revision.
        #[arg(long)]
        base: Option<String>,
        /// Worker CLI to use (`agy` or `claude`).
        #[arg(long)]
        worker: Option<String>,
        /// Implementation attempts at most.
        #[arg(long, default_value_t = 3)]
        max_attempts: usize,
        /// Planning model.
        #[arg(long)]
        plan_model: Option<String>,
        /// Implementation models, cheapest first (repeatable).
        #[arg(long = "impl-model")]
        impl_models: Vec<String>,
        /// Build command line; default: detected.
        #[arg(long)]
        build: Option<String>,
        /// Test command line; default: detected.
        #[arg(long)]
        test: Option<String>,
        /// Only plan; print the plan and change nothing.
        #[arg(long)]
        plan_only: bool,
        /// Skip the planning model call and derive the plan from the description.
        #[arg(long)]
        no_plan: bool,
        /// Allow new compiler warnings (disables the warnings ratchet).
        #[arg(long)]
        allow_new_warnings: bool,
        /// Deployment profile TOML path.
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Resume a paused run awaiting approval.
        #[arg(long)]
        resume: bool,
        /// Run in the background: print the run id and return at once (log in
        /// `.launchpad/runs/<id>.log`).
        #[arg(long)]
        detach: bool,
    },
    /// Approve a paused approval stage for a work item.
    Approve {
        /// Work item id.
        #[arg(long)]
        id: String,
        /// Stage id awaiting approval.
        #[arg(long)]
        stage: String,
        /// Human principal granting approval.
        #[arg(long = "as")]
        principal: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Deployment profile TOML path.
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// List, inspect, author, lint, try, import, or export workflow packs.
    Workflows {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Show details for a single workflow.
        #[arg(long)]
        show: Option<String>,
        /// With --show: how much to show, `sentence`, `steps`, `details` or `source`.
        #[arg(long)]
        level: Option<String>,
        #[command(subcommand)]
        command: Option<WorkflowsCommand>,
    },
    /// Run Launchpad as an MCP server over stdio (INT-04, INT-14).
    Mcp {
        /// Repository root.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Allow side-effecting operations.
        #[arg(long)]
        allow_side_effects: bool,
        /// Deployment profile TOML path.
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// Run Launchpad as an HTTP API server (INT-08, INT-11).
    Serve {
        /// Repository root.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Address to bind (`host:port`).
        #[arg(long, default_value = "127.0.0.1:7878")]
        addr: String,
        /// Allow side-effecting operations.
        #[arg(long)]
        allow_side_effects: bool,
        /// Deployment profile TOML path.
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// Show a summary of all recorded and in-progress runs, newest first (UX-12, UX-13).
    /// Text: `No runs yet.` when empty, otherwise aligned columns (work item, state, title,
    /// workflow, attempts, tokens, relative time). JSON: the `runs.list` result.
    Status {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Show the full story for a single run (UX-12, UX-13).
    /// Text: header, title, goal and acceptance criteria, attempts, proof checks, tokens, and
    /// next action. JSON: the `runs.show` result. Unknown id exits 2.
    Show {
        /// Work item id.
        id: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Review a run's details and diff stat against its base branch (UX-09).
    Review {
        /// Work item id.
        id: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Merge a verified run's branch into the base branch without pushing (UX-09).
    Merge {
        /// Work item id.
        id: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// A repository's runs and their proof, in the studio (UX-11, UX-13).
    View {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Summarise recorded runs per workflow and model.
    Scorecard {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Read how this repository already works and propose a configuration and workflows to edit
    /// (written under `.launchpad/proposed/`); `--accept` puts them in place.
    Adopt {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// At most this many commits of history.
        #[arg(long, default_value_t = 2000)]
        max_commits: usize,
        /// Move the proposed files into place.
        #[arg(long)]
        accept: bool,
        /// With --accept: overwrite existing files.
        #[arg(long)]
        force: bool,
    },
    /// Take an issue from GitHub, GitLab or Jira and do it (github:owner/repo#N, gitlab:group/project#N, jira:KEY-N).
    Issue {
        /// The issue.
        source: String,
        /// Workflow (default: chosen from the title).
        #[arg(long, default_value = "auto")]
        workflow: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Open a pull or merge request for a verified run, with its review packet, and update its issue.
    Pr {
        /// Work item id.
        id: String,
        /// github:owner/repo or gitlab:group/project.
        #[arg(long)]
        to: String,
        #[arg(long, default_value = "main")]
        base: String,
        /// Push lp/<id> to origin first (nothing is pushed without this).
        #[arg(long)]
        push: bool,
        /// Jira status to move the issue to (e.g. "In Review").
        #[arg(long)]
        transition: Option<String>,
        /// Who opens it.
        #[arg(long = "as")]
        principal: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// People, their roles and teams, and how many actions each took (ORG-17).
    People {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Every approval, policy change and promotion, with who did it; exits 1 if any is unattributed.
    Audit {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Review time from verified to merged, per decision class and team (ORG-07).
    ReviewTime {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Each decision class's record and autonomy; proposals to raise or lower it (ORG-08, ORG-09).
    Autonomy {
        /// Decide the proposal (or approval hold) for this class.
        #[arg(long)]
        decide: Option<String>,
        #[arg(long)]
        accept: bool,
        #[arg(long)]
        reject: bool,
        /// The admin deciding.
        #[arg(long = "as")]
        principal: Option<String>,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Trace a fix back to the change that introduced the defect (ORG-12).
    Defect {
        /// The fixing commit.
        fix: String,
        /// Who reports it.
        #[arg(long = "as")]
        principal: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Lessons across repositories, and which are promoted (ORG-11).
    LessonsAcross {
        /// Repositories (repeat).
        #[arg(long = "repo", required = true)]
        repos: Vec<PathBuf>,
    },
    /// Promote a lesson to the team or organisation library (admins only).
    Promote {
        lesson: String,
        /// `team` or `org`.
        #[arg(long, default_value = "org")]
        to: String,
        #[arg(long = "as")]
        principal: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Propose workflow improvements from how runs failed and from lessons (ADOPT-03).
    Improve {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Sum the ledgers of every repository in a workspace, per team (ORG-16).
    Workspace {
        #[arg(long, default_value = "launchpad-workspace.toml")]
        file: PathBuf,
    },
    /// The studio, in the terminal: overview, orchestration, house style, intents, workflows,
    /// organisation, runs and the record, with every change recorded.
    Studio {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Open on this view: overview, orchestration, house-style, intents, workflows,
        /// organisation, runs or record.
        #[arg(long, default_value = "overview")]
        view: String,
        /// Print one frame as ANSI text instead of opening the studio, at this size
        /// (e.g. 140x40), after pressing these keys.
        #[arg(long, value_name = "WxH")]
        snapshot: Option<String>,
        /// Keys to press before the snapshot (e.g. "jjc").
        #[arg(long, default_value = "")]
        keys: String,
    },
    /// Connect an agent (Claude Code, Antigravity, OpenCode, Cursor, Codex, VS Code) to Launchpad over MCP.
    Connect {
        /// The agent to connect.
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(connect::TOOLS))]
        tool: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Merge the entry into the repository's own config file (never the home directory).
        #[arg(long)]
        write: bool,
    },
    /// Check in seconds that everything `launchpad do` needs is ready, with a fix for each gap.
    Doctor {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// A backlog Launchpad works through unattended.
    Queue {
        #[command(subcommand)]
        command: Option<QueueCommand>,
        /// Repository root.
        #[arg(long, default_value = ".", global = true)]
        repo: PathBuf,
    },
    /// Share a repository workflow into the organisation (or team) library, so every repository
    /// runs it; its version is bumped past the library's.
    Share {
        /// Workflow name (from .launchpad/workflows/).
        name: String,
        /// Share to this team's level instead of the whole organisation.
        #[arg(long)]
        team: Option<String>,
        /// patch, minor or major.
        #[arg(long, default_value = "patch")]
        bump: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// The organisation library: list its workflows, or `sync` to pull the latest.
    Library {
        /// `list` (default) or `sync`.
        action: Option<String>,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Launchpad as an MCP client: list the configured servers (`[[mcp_servers]]` in
    /// .launchpad/config.toml), their tools, or call one.
    McpClient {
        /// `servers`, `tools <server>`, or `call <server> <tool>`.
        action: String,
        server: Option<String>,
        tool: Option<String>,
        /// Tool arguments as JSON.
        #[arg(long, default_value = "{}")]
        args: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Did the gain reach the organisation? Before versus after adoption, and Launchpad's work
    /// versus the rest, from git, with sample sizes.
    Impact {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Weeks of history before adoption to compare against.
        #[arg(long, default_value_t = 12)]
        weeks: u32,
        /// Also write .launchpad/impact.md.
        #[arg(long)]
        write: bool,
    },
    /// Where the shared way of working is used, overridden, and drifting, across repositories.
    Adoption {
        /// Repositories (repeatable; default: the current one).
        #[arg(long = "repo")]
        repos: Vec<PathBuf>,
    },
    /// Plan parallel work: predicted footprints, hotspots, risky pairs, and waves that fit the
    /// parallelism cap and the model quota that is left.
    Parallel {
        #[command(subcommand)]
        command: ParallelCommand,
    },
    /// X-ray a team or organisation from git history: teams, where time goes, agent
    /// readiness, what can move to agents, practices worth spreading, and a plan.
    /// Writes `.launchpad/insights/` (insights.md, insights.json).
    Insights {
        /// Repositories to read (repeatable; default: the current one).
        #[arg(long = "repo")]
        repos: Vec<PathBuf>,
        /// Days of history.
        #[arg(long, default_value_t = 180)]
        days: u32,
        /// Show contributors' names instead of anonymous labels.
        #[arg(long)]
        names: bool,
        /// Open the findings in the studio afterwards.
        #[arg(long)]
        open: bool,
        /// Where to write the report (default: `<first repo>/.launchpad/insights`).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Also turn the findings into editable workflows under `.launchpad/proposed/workflows/`.
        #[arg(long)]
        propose: bool,
    },
    /// The organisation as Launchpad models it: teams, who owns what, where coordination
    /// breaks (barriers and bridges), areas one person knows, and predictions tested on recent
    /// history. `--plan` shows the levels of intelligence and what each costs; `--propose`
    /// writes the inferred team structure to `.launchpad/proposed/people.toml` to correct, and
    /// `--accept` declares it.
    Org {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Days of history (default: widen 180, 365, 730 days until there is enough).
        #[arg(long)]
        days: Option<u32>,
        /// With --propose: include people's names (otherwise only teams are proposed).
        #[arg(long)]
        names: bool,
        /// What you are trying to do: solo, team, or organisation.
        #[arg(long)]
        goal: Option<String>,
        /// Show the levels of intelligence, what each adds and costs, and which are recommended.
        #[arg(long)]
        plan: bool,
        /// Write the inferred team structure to .launchpad/proposed/people.toml.
        #[arg(long)]
        propose: bool,
        /// Move .launchpad/proposed/people.toml to .launchpad/people.toml.
        #[arg(long)]
        accept: bool,
        /// With --accept: replace an existing .launchpad/people.toml.
        #[arg(long)]
        force: bool,
    },
    /// The house style, learned from the code: how this team already writes code, how settled
    /// each convention is, where to see it, where the code does otherwise, and questions where
    /// the code disagrees with itself. Rust today.
    ///
    /// Decide with --confirm, --reject or --confirm-settled (written to
    /// .launchpad/conventions.toml); --check checks the lines a change adds against what is
    /// confirmed; --write-context puts the confirmed style in AGENTS.md (and CLAUDE.md).
    Conventions {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Show every example, not just the first.
        #[arg(long)]
        all: bool,
        /// Write what Launchpad proposes to .launchpad/proposed/conventions.toml to read first.
        #[arg(long)]
        propose: bool,
        /// Confirm a convention by id; for a question, choose the way: rust.format-args=inline.
        #[arg(long, value_name = "ID[=WAY]")]
        confirm: Vec<String>,
        /// Reject a convention by id: it is never checked.
        #[arg(long, value_name = "ID")]
        reject: Vec<String>,
        /// Confirm every settled convention at once; questions stay open.
        #[arg(long)]
        confirm_settled: bool,
        /// Check against the confirmed conventions; exits 1 when something does it differently.
        #[arg(long)]
        check: bool,
        /// With --check: the commit to compare with (default: the last commit).
        #[arg(long, default_value = "HEAD")]
        base: String,
        /// With --check: check every file, not only the lines a change adds.
        #[arg(long)]
        all_files: bool,
        /// Write the confirmed house style into AGENTS.md (and CLAUDE.md if present). Only
        /// Launchpad's marked section is written; a section edited by hand is kept.
        #[arg(long)]
        write_context: bool,
        /// With --write-context: replace a section someone edited by hand.
        #[arg(long)]
        force: bool,
        /// Replay the confirmed rules over this many recent commits: what they would have
        /// caught, before anyone is held to them.
        #[arg(long, value_name = "COMMITS")]
        replay: Option<usize>,
        /// Turn lines someone wrote by hand in a house-style section, when they name code to
        /// avoid, into rules checked on every change.
        #[arg(long)]
        adopt_hand_edits: bool,
    },
    /// Run the orchestration's gate on an agent change again: house style, intents, and model
    /// review where the rigour calls for it. `--approve-spend` allows a model review above the
    /// auto-approve limit.
    Gate {
        /// Work item id (the change is on lp/<id>).
        id: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Allow a model review that costs more than the auto-approve limit.
        #[arg(long)]
        approve_spend: bool,
        /// Base revision (default: the repository's configured base).
        #[arg(long)]
        base: Option<String>,
    },
    /// How the team works, as Launchpad runs it: the layers (defaults, teams, areas), which
    /// workflow and how much checking each part of the code gets, who reviews, how many agent
    /// changes may be open, and the record of every decision.
    Orchestration {
        /// Repository root.
        #[arg(long, default_value = ".", global = true)]
        repo: PathBuf,
        #[command(subcommand)]
        cmd: Option<orch::OrchCmd>,
    },
    /// What changes are for: intents by area, read back in plain words, confirmed by a person,
    /// and held by tests that cannot change unnoticed.
    Intent {
        /// Repository root.
        #[arg(long, default_value = ".", global = true)]
        repo: PathBuf,
        #[command(subcommand)]
        cmd: orch::IntentCmd,
    },
    /// Whether the team is faster, not just busier: trusted changes per week, follow-up fixes,
    /// share checked against the house style, newcomer time to a first safe change, and review
    /// time. Measured on changes, never on people.
    Measures {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Days of history.
        #[arg(long, default_value_t = 90)]
        days: u32,
        /// Also read review times from merged pull requests (needs `gh`).
        #[arg(long)]
        github: bool,
    },
    /// What reviewers keep asking for, from past review comments (GitHub through `gh`, or an
    /// exported JSON file). `--rule <text>` turns a repeated correction into a checked rule.
    Reviews {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Read comments from this JSON file instead of GitHub.
        #[arg(long)]
        from: Option<PathBuf>,
        /// Show corrections made at least this many times.
        #[arg(long, default_value_t = 2)]
        min: usize,
        /// Pages of 100 comments to read from GitHub.
        #[arg(long, default_value_t = 5)]
        pages: usize,
        /// Turn the correction about this text into a rule checked on every change.
        #[arg(long)]
        rule: Option<String>,
    },
    /// Delivery metrics (lead time, deploy frequency, change failure, time to restore, rework),
    /// Launchpad work versus other work.
    Metrics {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Days of history.
        #[arg(long, default_value_t = 90)]
        days: u32,
        /// Tag pattern counted as a deployment.
        #[arg(long, default_value = "v*")]
        tags: String,
    },
    /// Build a blameless postmortem for a recorded run.
    Postmortem {
        /// Run id.
        run_id: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Derive recurring-failure lessons from recorded runs.
    Lessons {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Write lessons to `<repo>/.launchpad/lessons.md`.
        #[arg(long)]
        write: bool,
    },
    /// Show repository work classes, commit counts, and recommended workflows.
    Classes {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// LP-Bench: benchmark suite commands.
    Bench {
        #[command(subcommand)]
        command: BenchCommand,
    },
    /// Plan or apply a release from conventional commits since the last tag.
    Release {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Write CHANGELOG.md, commit, and create an annotated tag locally.
        #[arg(long)]
        apply: bool,
    },
    /// Plan or execute a governed deployment to an environment from `.launchpad/deploy.toml`.
    Deploy {
        /// Target environment name.
        #[arg(long)]
        env: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Execute the deployment (default is dry run).
        #[arg(long)]
        execute: bool,
        /// Deployment profile TOML path (required with --execute).
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// Replay a recorded work item under another workflow or model and compare the two runs.
    Replay {
        /// Recorded work item id.
        #[arg(long)]
        id: String,
        /// New work item id for the replay run.
        #[arg(long = "as")]
        new_id: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Workflow name override.
        #[arg(long)]
        workflow: Option<String>,
        /// Worker CLI to use (`agy` or `claude`).
        #[arg(long)]
        worker: Option<String>,
        /// Implementation models, cheapest first (repeatable).
        #[arg(long = "impl-model")]
        impl_models: Vec<String>,
        /// Planning model override.
        #[arg(long)]
        plan_model: Option<String>,
        /// Implementation attempts at most.
        #[arg(long)]
        max_attempts: Option<usize>,
    },
}

#[derive(Subcommand, Debug)]
enum OpsCommand {
    /// List operations: text lines `<name>  <effect>  <summary>`; JSON: array of OperationSpec.
    List,
    /// Print a generated surface schema as JSON (always JSON).
    Schema {
        /// Which surface.
        #[arg(long, value_enum)]
        format: SchemaFormat,
    },
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum SchemaFormat {
    /// MCP tools/list entries.
    Mcp,
    /// OpenAPI 3.1 document.
    Openapi,
}

#[derive(Subcommand, Debug)]
enum ProfileCommand {
    /// Write a conservative default profile to PATH (refuses to overwrite; exit 2).
    Init {
        /// Where to write the TOML file.
        path: PathBuf,
        /// Deployment name.
        #[arg(long)]
        name: String,
        /// Principal who becomes the only admin.
        #[arg(long)]
        admin: String,
    },
    /// Validate a profile. Text: `valid` or one error per line. JSON: {"valid": bool, "errors": [string]}.
    Validate {
        /// Profile TOML path.
        path: PathBuf,
    },
    /// Check whether a human may replace CURRENT with PROPOSED (GOV-04).
    /// Text: `authorized` or the error. JSON: {"authorized": bool, "error": string|null}.
    CheckChange {
        /// Current profile.
        current: PathBuf,
        /// Proposed profile.
        proposed: PathBuf,
        /// Human principal requesting the change.
        #[arg(long)]
        principal: String,
    },
}

#[derive(Subcommand, Debug)]
enum LedgerCommand {
    /// Verify the hash chain. Text: `ok: N entries`. JSON: {"ok": bool, "entries": N|null, "error": string|null}.
    Verify {
        /// Ledger JSONL path.
        path: PathBuf,
    },
    /// Export the ledger for auditors: CSV (default) or the JSON Lines as stored.
    Export {
        /// Ledger JSONL path.
        path: PathBuf,
        /// `csv` or `jsonl`.
        #[arg(long, default_value = "csv")]
        format: String,
        /// Write here instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum BenchArm {
    Bare,
    Skill,
    Launchpad,
    LaunchpadSkill,
}

impl BenchArm {
    fn as_str(self) -> &'static str {
        match self {
            Self::Bare => "bare",
            Self::Skill => "skill",
            Self::Launchpad => "launchpad",
            Self::LaunchpadSkill => "launchpad-skill",
        }
    }
}

#[derive(Subcommand, Debug)]
enum BenchCommand {
    /// Mine replayable tasks from repository history.
    Mine {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Maximum number of tasks to mine.
        #[arg(long, default_value_t = 30)]
        count: usize,
        /// Maximum number of non-merge commits to scan.
        #[arg(long, default_value_t = 2000)]
        scan: usize,
    },
    /// Run saved tasks in an arm and grade them with held-back tests.
    Run {
        /// Arm to run.
        #[arg(long, value_enum)]
        arm: BenchArm,
        /// Grading command to run after overlaying held-back tests.
        #[arg(long)]
        grade: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Skill file (for `skill` and `launchpad-skill` arms).
        #[arg(long)]
        skill: Option<PathBuf>,
        /// Maximum number of tasks to run.
        #[arg(long)]
        limit: Option<usize>,
        /// Worker name.
        #[arg(long)]
        worker: Option<String>,
        /// Maximum attempts per task (for `launchpad` and `launchpad-skill`).
        #[arg(long)]
        max_attempts: Option<usize>,
        /// Command run in each workspace before the arm and before grading ({tests}, {test_dirs}, {test_pkgs}).
        #[arg(long)]
        setup: Option<String>,
        /// The one model every arm uses, so arms differ only by harness.
        #[arg(long)]
        model: Option<String>,
    },
    /// Keep only tasks whose held-back tests fail before the change and pass after it.
    Validate {
        /// Grading command ({tests}, {test_dirs}, {test_pkgs} are expanded).
        #[arg(long)]
        grade: String,
        /// Command run in each workspace before grading.
        #[arg(long)]
        setup: Option<String>,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Print a Markdown report of saved benchmark results.
    Report {
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Command::Init { repo, force } => run_init(&repo, force),
        Command::Ops { command } => run_ops(command, cli.json),
        Command::Profile { command } => run_profile(command, cli.json),
        Command::Ledger { command } => run_ledger(command, cli.json),
        Command::Observe {
            path,
            max_commits,
            out,
        } => run_observe(&path, max_commits, out.as_deref(), cli.json),
        Command::Do {
            repo,
            workflow,
            id,
            title,
            title_flag,
            description,
            base,
            worker,
            max_attempts,
            plan_model,
            impl_models,
            build,
            test,
            plan_only,
            no_plan,
            allow_new_warnings,
            profile,
            resume,
            skill,
            from,
            from_args,
            detach,
        } => {
            let (title, title_flag, description) = match from {
                Some(spec) => {
                    let (server, tool) = spec.split_once(':').ok_or(
                        "--from takes <server>:<tool>\nnext: launchpad mcp-client servers",
                    )?;
                    let cfg = lp_mcp_client::configured_servers(&repo)
                        .into_iter()
                        .find(|s| s.name == server)
                        .ok_or_else(|| {
                            format!(
                                "no MCP server named {server}\nnext: launchpad mcp-client servers"
                            )
                        })?;
                    let arguments: serde_json::Value = serde_json::from_str(&from_args)
                        .map_err(|e| format!("--args is not JSON: {e}"))?;
                    let mut client =
                        lp_mcp_client::McpClient::spawn(&cfg, &repo).map_err(|e| e.to_string())?;
                    let res = client
                        .call_tool(tool, arguments)
                        .map_err(|e| e.to_string())?;
                    let text = lp_mcp_client::result_text(&res);
                    let first = text
                        .lines()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or(tool)
                        .trim()
                        .trim_start_matches('#')
                        .trim()
                        .to_string();
                    let title = title
                        .or(title_flag)
                        .or(Some(first.chars().take(120).collect()));
                    (
                        title,
                        None,
                        format!("{text}\n\nsource: mcp:{server}:{tool}\n{description}"),
                    )
                }
                None => (title, title_flag, description),
            };
            let title = resolve_title(title, title_flag)?;
            if detach {
                return run_detached(&repo, &id);
            }
            let workflow = resolve_workflow(&repo, workflow)?;
            run_do(
                DoArgs {
                    repo,
                    workflow,
                    id,
                    title,
                    description,
                    base,
                    worker,
                    max_attempts,
                    plan_model,
                    impl_models,
                    build,
                    test,
                    plan_only,
                    no_plan,
                    allow_new_warnings,
                    profile,
                    resume,
                    skill,
                },
                cli.json,
            )
        }
        Command::Incident {
            repo,
            id,
            title,
            title_flag,
            description,
            base,
            worker,
            max_attempts,
            plan_model,
            impl_models,
            build,
            test,
            plan_only,
            no_plan,
            allow_new_warnings,
            profile,
            resume,
            detach,
        } => {
            let title = resolve_title(title, title_flag)?;
            if detach {
                return run_detached(&repo, &id);
            }
            run_do_inner(
                DoArgs {
                    repo,
                    workflow: "incident".to_string(),
                    id,
                    title,
                    description,
                    base,
                    worker,
                    max_attempts,
                    plan_model,
                    impl_models,
                    build,
                    test,
                    plan_only,
                    no_plan,
                    allow_new_warnings,
                    profile,
                    resume,
                    skill: None,
                },
                cli.json,
                true,
            )
        }
        Command::Approve {
            id,
            stage,
            principal,
            repo,
            profile,
        } => run_approve(&repo, &id, &stage, &principal, profile.as_deref()),
        Command::Verify {
            repo,
            base,
            head,
            allow,
            protect,
            build,
            test,
            lint,
            producer,
        } => run_verify(
            VerifyArgs {
                repo,
                base,
                head,
                allow,
                protect,
                build,
                test,
                lint,
                producer,
            },
            cli.json,
        ),
        Command::Workflows {
            repo,
            show,
            level,
            command,
        } => match command {
            Some(WorkflowsCommand::Import {
                file,
                dry_run,
                repo,
                force,
                worker,
                plan_model,
            }) => run_workflows_import(
                &file,
                &repo,
                force,
                dry_run,
                worker.as_deref(),
                plan_model.as_deref(),
            ),
            Some(WorkflowsCommand::Export {
                name,
                to,
                out,
                repo,
            }) => run_workflows_export(&name, &to, out.as_deref(), &repo),
            Some(WorkflowsCommand::New { name, from, repo }) => {
                run_workflows_new(&name, &from, &repo)
            }
            Some(WorkflowsCommand::Lint { target, repo }) => run_workflows_lint(&target, &repo),
            Some(WorkflowsCommand::Try { name, title, repo }) => {
                run_workflows_try(&name, &title, &repo)
            }
            Some(WorkflowsCommand::Accept {
                names,
                all,
                force,
                repo,
            }) => run_workflows_accept(&names, all, force, &repo),
            Some(WorkflowsCommand::Diff { a, b, repo }) => run_workflows_diff(&a, &b, &repo),
            Some(WorkflowsCommand::Migrate { check, repo }) => run_workflows_migrate(&repo, check),
            Some(WorkflowsCommand::Publish {
                name,
                index,
                key,
                signer,
                score,
                repo,
            }) => registry_cli::publish(
                &repo,
                &name,
                &index,
                key.as_deref(),
                signer.as_deref(),
                score,
            ),
            Some(WorkflowsCommand::Install {
                pack,
                index,
                approve_commands,
                force,
                repo,
            }) => registry_cli::install(&repo, &pack, &index, approve_commands, force),
            Some(WorkflowsCommand::Search { term, index }) => {
                registry_cli::search(term.as_deref(), &index, cli.json)
            }
            Some(WorkflowsCommand::Score {
                pack,
                index,
                from,
                repo,
            }) => registry_cli::score(&repo, &pack, &index, &from),
            None => match (show.as_deref(), level.as_deref()) {
                (Some(name), Some(lv)) if !cli.json => {
                    let level = lp_workflow::Level::parse(lv).ok_or_else(|| {
                        format!("unknown level {lv}\nnext: use sentence, steps, details or source")
                    })?;
                    let wf = lp_workflow::find(&repo, name).map_err(|e| e.to_string())?;
                    println!("{}", lp_workflow::describe(&wf, level).trim_end());
                    Ok(ExitCode::SUCCESS)
                }
                _ => run_workflows(&repo, show.as_deref(), cli.json),
            },
        },
        Command::Scorecard { repo } => run_scorecard(&repo, cli.json),
        Command::Adoption { repos } => {
            let repos = if repos.is_empty() {
                vec![PathBuf::from(".")]
            } else {
                repos
            };
            let all: Vec<_> = repos
                .iter()
                .map(|r| lp_insights::adoption::repo_adoption(r))
                .collect();
            if cli.json {
                print_json(&serde_json::to_value(&all).map_err(|e| e.to_string())?)?;
            } else {
                println!("{}", lp_insights::adoption::adoption_markdown(&all));
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Impact { repo, weeks, write } => {
            let i = lp_insights::impact::impact(&repo, weeks, None).map_err(|e| e.to_string())?;
            if cli.json {
                print_json(&serde_json::to_value(&i).map_err(|e| e.to_string())?)?;
            } else {
                let md = lp_insights::impact::impact_markdown(&i);
                println!("{md}");
                if write {
                    std::fs::write(repo.join(".launchpad").join("impact.md"), &md)
                        .map_err(|e| e.to_string())?;
                    println!("wrote .launchpad/impact.md");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::McpClient {
            action,
            server,
            tool,
            args,
            repo,
        } => run_mcp_client(
            &repo,
            &action,
            server.as_deref(),
            tool.as_deref(),
            &args,
            cli.json,
        ),
        Command::Share {
            name,
            team,
            bump,
            repo,
        } => {
            let lib = lp_workflow::library_for(&repo);
            let (path, version) = lp_workflow::share(&repo, &lib, &name, team.as_deref(), &bump)
                .map_err(|e| format!("{e}\nnext: set org = \"<library path>\" in .launchpad/config.toml, then launchpad share {name}"))?;
            println!("shared {name} {version} -> {}", path.display());
            println!(
                "next: commit and push the library repository; teams pick it up with launchpad library sync"
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Library { action, repo } => {
            let lib = lp_workflow::library_for(&repo);
            let Some(org) = lib.org.clone() else {
                return Err("no organisation library configured\nnext: set org = \"<path to the library checkout>\" in .launchpad/config.toml".into());
            };
            if action.as_deref() == Some("sync") {
                let before = lp_workflow::library::list_library(&lib);
                let out = std::process::Command::new("git")
                    .arg("-C")
                    .arg(&org)
                    .args(["pull", "--ff-only"])
                    .output()
                    .map_err(|e| e.to_string())?;
                if !out.status.success() {
                    return Err(format!(
                        "git pull failed in {}: {}\nnext: resolve it in the library checkout",
                        org.display(),
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
                let after = lp_workflow::library::list_library(&lib);
                let mut changed = 0;
                for (w, _) in &after {
                    match before.iter().find(|(b, _)| b.name == w.name) {
                        None => {
                            changed += 1;
                            println!(
                                "new  {} {}: {}",
                                w.name,
                                w.version,
                                lp_workflow::sentence(w)
                            );
                        }
                        Some((b, _)) if b != w => {
                            changed += 1;
                            println!("updated {} {} -> {}", w.name, b.version, w.version);
                            for c in lp_workflow::describe::diff(b, w) {
                                println!("  - {c}");
                            }
                        }
                        _ => {}
                    }
                }
                if changed == 0 {
                    println!("the library is up to date");
                }
                return Ok(ExitCode::SUCCESS);
            }
            let items = lp_workflow::library::list_library(&lib);
            if items.is_empty() {
                println!("The library at {} has no workflows yet.", org.display());
                println!("Share one with: launchpad share <workflow>");
            }
            for (w, o) in items {
                let level = match o {
                    lp_workflow::Origin::Team => "team",
                    _ => "org",
                };
                println!(
                    "{:<22} {:<8} {:<5} {}",
                    w.name,
                    w.version,
                    level,
                    lp_workflow::sentence(&w)
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Queue { command, repo } => run_queue_cmd(&repo, command, cli.json),
        Command::Doctor { repo } => run_doctor(&repo, cli.json),
        Command::Studio {
            repo,
            view,
            snapshot,
            keys,
        } => tui::View::parse(&view)
            .ok_or_else(|| format!("unknown view {view}"))
            .and_then(|v| match snapshot {
                Some(size) => {
                    let (w, h) = size
                        .split_once('x')
                        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                        .ok_or_else(|| format!("size as WxH, e.g. 140x40, not {size}"))?;
                    tui::snapshot(&repo, v, w, h, &keys)
                }
                None => tui::run(&repo, v),
            }),
        Command::Issue {
            source,
            workflow,
            repo,
        } => {
            let (id, title, description) = adapters_cli::take_issue(&repo, &source)?;
            run_do(
                DoArgs {
                    repo,
                    workflow,
                    id,
                    title,
                    description,
                    base: None,
                    worker: None,
                    max_attempts: 3,
                    plan_model: None,
                    impl_models: Vec::new(),
                    build: None,
                    test: None,
                    plan_only: false,
                    no_plan: false,
                    allow_new_warnings: false,
                    profile: None,
                    resume: false,
                    skill: None,
                },
                cli.json,
            )
        }
        Command::Pr {
            id,
            to,
            base,
            push,
            transition,
            principal,
            repo,
        } => adapters_cli::open_pr(
            &repo,
            &id,
            &to,
            &base,
            push,
            transition.as_deref(),
            &principal,
        ),
        Command::People { repo } => org::run_people(&repo, cli.json),
        Command::Audit { repo } => org::run_audit(&repo, cli.json),
        Command::ReviewTime { repo } => org::run_review_time(&repo, cli.json),
        Command::Autonomy {
            decide,
            accept,
            reject,
            principal,
            repo,
        } => org::run_autonomy(
            &repo,
            decide.as_deref(),
            accept,
            reject,
            principal.as_deref(),
            cli.json,
        ),
        Command::Defect {
            fix,
            principal,
            repo,
        } => org::run_defect(&repo, &fix, &principal),
        Command::LessonsAcross { repos } => org::run_lessons_across(&repos, cli.json),
        Command::Promote {
            lesson,
            to,
            principal,
            repo,
        } => org::run_promote(&repo, &lesson, &to, &principal),
        Command::Improve { repo } => org::run_improve(&repo, cli.json),
        Command::Workspace { file } => org::run_workspace(&file, cli.json),
        Command::Connect { tool, repo, write } => connect::run(&tool, &repo, write),
        Command::Adopt {
            repo,
            max_commits,
            accept,
            force,
        } => {
            if accept {
                run_adopt_accept(&repo, force)
            } else {
                run_adopt(&repo, max_commits, cli.json)
            }
        }
        Command::Parallel {
            command:
                ParallelCommand::Merge {
                    items,
                    test,
                    land,
                    repo,
                },
        } => run_parallel_merge(&repo, &items, test, land, cli.json),
        Command::Parallel {
            command:
                ParallelCommand::Plan {
                    items,
                    max_parallel,
                    no_quota,
                    repo,
                },
        } => run_parallel_plan(&repo, &items, max_parallel, no_quota, cli.json),
        Command::Insights {
            repos,
            days,
            names,
            open,
            out,
            propose,
        } => run_insights(repos, days, names, open, out, propose, cli.json),
        Command::Org {
            repo,
            days,
            names,
            goal,
            plan,
            propose,
            accept,
            force,
        } => orgmodel::run_org(
            &repo,
            days,
            names,
            goal.as_deref(),
            plan,
            propose,
            accept,
            force,
            cli.json,
        ),
        Command::Gate {
            id,
            repo,
            approve_spend,
            base,
        } => (|| {
            let base_rev = resolve_base(&repo, base.as_deref());
            let branch = format!("lp/{id}");
            let r = repo.clone();
            let g = gate::run(&repo, &id, &base_rev, &branch, approve_spend, move || {
                gate::Reviewer::for_repo(&r, None, None)
            })?
            .ok_or_else(|| {
                "no orchestration yet: `launchpad orchestration init` first".to_string()
            })?;
            if cli.json {
                print_json(&serde_json::to_value(&g).map_err(|e| e.to_string())?)?;
            } else {
                gate::print(&g);
            }
            Ok(if g.passed() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(4)
            })
        })(),
        Command::Orchestration { repo, cmd } => orch::run_orchestration(
            &repo,
            &cmd.unwrap_or(orch::OrchCmd::Show { path: None }),
            cli.json,
        ),
        Command::Intent { repo, cmd } => orch::run_intent(&repo, &cmd, cli.json),
        Command::Measures { repo, days, github } => {
            orch::run_measures(&repo, days, github, cli.json)
        }
        Command::Reviews {
            repo,
            from,
            min,
            pages,
            rule,
        } => orch::run_reviews(
            &repo,
            from.as_deref(),
            min,
            pages,
            rule.as_deref(),
            cli.json,
        ),
        Command::Conventions {
            repo,
            all,
            propose,
            confirm,
            reject,
            confirm_settled,
            check,
            base,
            all_files,
            write_context,
            force,
            replay,
            adopt_hand_edits,
        } => house::run_conventions(
            &repo,
            &house::Request {
                all,
                propose,
                confirm,
                reject,
                confirm_settled,
                check,
                base: (!all_files).then_some(base),
                write_context,
                force,
                replay,
                adopt_hand_edits,
            },
            cli.json,
        ),
        Command::Metrics { repo, days, tags } => {
            let d = lp_learn::delivery(&repo, days, &tags).map_err(|e| e.to_string())?;
            if cli.json {
                print_json(&serde_json::to_value(&d).map_err(|e| e.to_string())?)?;
            } else {
                print!("{}", lp_learn::delivery_markdown(&d));
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::View { repo } => tui::run(&repo, tui::View::Runs),
        Command::Postmortem { run_id, repo } => run_postmortem(&repo, &run_id, cli.json),
        Command::Lessons { repo, write } => run_lessons(&repo, write, cli.json),
        Command::Classes { repo } => run_classes(&repo, cli.json),
        Command::Bench { command } => match command {
            BenchCommand::Mine { repo, count, scan } => {
                run_bench_mine(&repo, count, scan, cli.json)
            }
            BenchCommand::Run {
                arm,
                grade,
                repo,
                skill,
                limit,
                worker,
                max_attempts,
                setup,
                model,
            } => run_bench_run(
                arm,
                &grade,
                &repo,
                skill.as_deref(),
                limit,
                worker.as_deref(),
                max_attempts,
                setup.as_deref(),
                model.as_deref(),
            ),
            BenchCommand::Report { repo } => run_bench_report(&repo),
            BenchCommand::Validate { grade, setup, repo } => {
                run_bench_validate(&repo, &grade, setup.as_deref())
            }
        },
        Command::Replay {
            id,
            new_id,
            repo,
            workflow,
            worker,
            impl_models,
            plan_model,
            max_attempts,
        } => run_replay(
            ReplayArgs {
                id,
                new_id,
                repo,
                workflow,
                worker,
                impl_models,
                plan_model,
                max_attempts,
            },
            cli.json,
        ),
        Command::Mcp {
            root,
            allow_side_effects,
            profile,
        } => {
            let mut surface = lp_surface::Surface::new(root, allow_side_effects);
            if let Some(path) = profile {
                surface = surface.with_profile(load_profile(&path)?);
            }
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            lp_surface::serve_mcp(&surface, stdin.lock(), stdout.lock())
                .map_err(|e| format!("mcp server error: {e}"))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Serve {
            root,
            addr,
            allow_side_effects,
            profile,
        } => run_serve(root, &addr, allow_side_effects, profile),
        Command::Status { repo } => run_status(&repo, cli.json),
        Command::Show { id, repo } => run_show(&repo, &id, cli.json),
        Command::Review { id, repo } => run_review(&repo, &id, cli.json),
        Command::Merge { id, repo } => run_merge(&repo, &id),
        Command::Release { repo, apply } => run_release(repo, apply, cli.json),
        Command::Deploy {
            env,
            repo,
            execute,
            profile,
        } => run_deploy(&repo, &env, execute, profile.as_deref()),
    }
}

fn format_relative_time(updated_unix_ms: u64, now_unix_ms: u64) -> String {
    let secs = now_unix_ms.saturating_sub(updated_unix_ms) / 1000;
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86400)
    }
}

fn run_status(repo: &std::path::Path, json: bool) -> Result<ExitCode, String> {
    let surface = lp_surface::Surface::new(repo, false);
    let val = surface
        .call("runs.list", &serde_json::json!({}))
        .map_err(|e| e.to_string())?;
    if json {
        let out = serde_json::to_string_pretty(&val).map_err(|e| e.to_string())?;
        println!("{out}");
        return Ok(ExitCode::SUCCESS);
    }
    let runs = val
        .get("runs")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if runs.is_empty() {
        println!("No runs yet.");
        println!("Start one with: launchpad do \"<task>\"");
        return Ok(ExitCode::SUCCESS);
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    let rows: Vec<(String, String, String, String, String, String, String)> = runs
        .iter()
        .map(|r| {
            let wi = r["work_item"].as_str().unwrap_or("").to_string();
            let st = r["state"].as_str().unwrap_or("").to_string();
            let title = r["title"].as_str().unwrap_or("").to_string();
            let wf = r["workflow"].as_str().unwrap_or("").to_string();
            let att = r["attempts"].as_u64().unwrap_or(0).to_string();
            let tok = r["tokens"].as_u64().unwrap_or(0).to_string();
            let rel = format_relative_time(r["updated_unix_ms"].as_u64().unwrap_or(0), now_ms);
            (wi, st, title, wf, att, tok, rel)
        })
        .collect();
    let w0 = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
    let w1 = rows.iter().map(|r| r.1.len()).max().unwrap_or(0);
    let w2 = rows.iter().map(|r| r.2.len()).max().unwrap_or(0);
    let w3 = rows.iter().map(|r| r.3.len()).max().unwrap_or(0);
    let w4 = rows.iter().map(|r| r.4.len()).max().unwrap_or(0);
    let w5 = rows.iter().map(|r| r.5.len()).max().unwrap_or(0);
    if ui::enabled(ui::Stream::Out) {
        use ui::{Color, Stream};
        let h = |t: &str| ui::paint(Stream::Out, Color::Lavender, t);
        let header = format!(
            "{}  {}  {}  {}  {}  {}  {}",
            h(&format!("{:<w0$}", "RUN")),
            h(&format!("{:<w1$}", "STATE")),
            h(&format!("{:<w2$}", "TITLE")),
            h(&format!("{:<w3$}", "WORKFLOW")),
            h(&format!("{:>w4$}", "ATT")),
            h(&format!("{:>w5$}", "TOKENS")),
            h("UPDATED")
        );
        println!("{header}");
        let rule_w = (w0 + w1 + w2 + w3 + w4 + w5 + 22).min(ui::term_width());
        println!(
            "{}",
            ui::paint(Stream::Out, Color::Slate, &"─".repeat(rule_w))
        );
        for (wi, st, title, wf, att, tok, rel) in rows {
            let c = match st.as_str() {
                "verified" | "merged" | "deployed" => Color::Mint,
                "failed" => Color::Coral,
                _ => Color::Gold,
            };
            println!(
                "{wi:<w0$}  {}  {title:<w2$}  {wf:<w3$}  {att:>w4$}  {tok:>w5$}  {}",
                ui::pad(&ui::paint(Stream::Out, c, &st), w1),
                ui::paint(Stream::Out, Color::Slate, &rel)
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    for (wi, st, title, wf, att, tok, rel) in rows {
        println!("{wi:<w0$}  {st:<w1$}  {title:<w2$}  {wf:<w3$}  {att:>w4$}  {tok:>w5$}  {rel}");
    }
    Ok(ExitCode::SUCCESS)
}

fn format_show_sections(val: &serde_json::Value, id: &str) -> Vec<String> {
    let state = val["state"].as_str().unwrap_or("");
    let branch = val["branch"].as_str().unwrap_or("");
    let title = val["title"].as_str().unwrap_or(id);

    let mut sections: Vec<String> = Vec::new();
    sections.push(format!("{id}  {state}  {branch}"));
    sections.push(title.to_string());

    if let Some(plan) = val.get("plan").filter(|p| !p.is_null()) {
        let goal = plan
            .get("intent")
            .and_then(|i| i.get("goal"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let mut goal_lines = vec![format!("Goal: {goal}")];
        if let Some(acs) = plan.get("acceptance").and_then(serde_json::Value::as_array) {
            for ac in acs {
                let ac_id = ac["id"].as_str().unwrap_or("");
                let ac_text = ac["text"].as_str().unwrap_or("");
                goal_lines.push(format!("- {ac_id}: {ac_text}"));
            }
        }
        sections.push(goal_lines.join("\n"));
    }

    if let Some(attempts) = val.get("attempts").and_then(serde_json::Value::as_array)
        && !attempts.is_empty()
    {
        let mut lines = vec!["Attempts".to_string()];
        for (i, a) in attempts.iter().enumerate() {
            let stage = a["stage"].as_str().unwrap_or("implement");
            let model = a["model"].as_str().unwrap_or("unknown");
            let status = if a["passed"].as_bool().unwrap_or(false) {
                "passed"
            } else if a["changed_files"].as_bool().unwrap_or(false) {
                "failed"
            } else {
                "no changes"
            };
            lines.push(format!("{stage} #{} {model}: {status}", i + 1));
        }
        sections.push(lines.join("\n"));
    }

    if let Some(proof) = val.get("proof").and_then(serde_json::Value::as_array)
        && !proof.is_empty()
    {
        let mut lines = vec!["Proof".to_string()];
        for p in proof {
            let status = p["status"].as_str().unwrap_or("");
            let name = p["name"].as_str().unwrap_or("");
            let detail = p["detail"].as_str().unwrap_or("");
            lines.push(format!("  {status:<12} {name}  {detail}"));
        }
        sections.push(lines.join("\n"));
    }

    let tokens = val["tokens"].as_u64().unwrap_or(0);
    sections.push(format!("tokens: {tokens}"));
    sections
}

fn run_show(repo: &std::path::Path, id: &str, json: bool) -> Result<ExitCode, String> {
    let surface = lp_surface::Surface::new(repo, false);
    let val = surface
        .call("runs.show", &serde_json::json!({ "id": id }))
        .map_err(|e| format!("{e}\nnext: launchpad status lists the runs"))?;
    if json {
        let out = serde_json::to_string_pretty(&val).map_err(|e| e.to_string())?;
        println!("{out}");
        return Ok(ExitCode::SUCCESS);
    }

    let state = val["state"].as_str().unwrap_or("");
    let mut sections = format_show_sections(&val, id);

    let next = if state == "verified" {
        Some(format!("launchpad review {id}, then launchpad merge {id}"))
    } else {
        val.get("next")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    if let Some(next_cmd) = next {
        sections.push(format!("next: {next_cmd}"));
    }

    if ui::enabled(ui::Stream::Out) {
        sections = sections.iter().map(|s| style_show_section(s)).collect();
        if let Some(first) = sections.first_mut() {
            *first = ui::paint(ui::Stream::Out, ui::Color::Lavender, first);
        }
    }
    println!("{}", sections.join("\n\n"));
    Ok(ExitCode::SUCCESS)
}

/// Lavender headings and ✓/✗/○ marks on proof rows (styled output only).
fn style_show_section(section: &str) -> String {
    use ui::{Color, Stream};
    let mut in_proof = false;
    let lines: Vec<String> = section
        .lines()
        .enumerate()
        .map(|(i, l)| {
            if i == 0 && (l == "Attempts" || l == "Proof") {
                in_proof = l == "Proof";
                return ui::paint(Stream::Out, Color::Lavender, l);
            }
            if i == 0 && l.starts_with("Goal:") {
                return format!(
                    "{}{}",
                    ui::paint(Stream::Out, Color::Lavender, "Goal:"),
                    &l["Goal:".len()..]
                );
            }
            if i == 0 && l.starts_with("tokens:") {
                return ui::paint(Stream::Out, Color::Slate, l);
            }
            if i == 0 && l.starts_with("next:") {
                return ui::paint(Stream::Out, Color::Gold, l);
            }
            if in_proof {
                let status = l.split_whitespace().next().unwrap_or("");
                let (mark, c) = match status {
                    "passed" | "verified" | "ok" | "met" | "proven" => (ui::check(), Color::Mint),
                    "failed" | "missing" | "unmet" => (ui::cross(), Color::Coral),
                    _ => (ui::ring(), Color::Slate),
                };
                return format!("  {} {}", ui::paint(Stream::Out, c, mark), l.trim_start());
            }
            l.to_string()
        })
        .collect();
    lines.join("\n")
}

fn run_review(repo: &std::path::Path, id: &str, json: bool) -> Result<ExitCode, String> {
    let surface = lp_surface::Surface::new(repo, false);
    let val = surface
        .call("runs.show", &serde_json::json!({ "id": id }))
        .map_err(|e| format!("{e}\nnext: launchpad status lists the runs"))?;
    if json {
        let out = serde_json::to_string_pretty(&val).map_err(|e| e.to_string())?;
        println!("{out}");
        return Ok(ExitCode::SUCCESS);
    }

    let state = val["state"].as_str().unwrap_or("");
    let base = resolve_base(repo, None);
    let mut sections = format_show_sections(&val, id);
    if let Ok(packet) = lp_surface::review::review_packet(repo, id) {
        let mut look = format!("Risk: {}", packet.risk);
        for f in &packet.flags {
            look.push_str(&format!("\n  look closely: {f}"));
        }
        look.push_str(&format!("\n  packet: .launchpad/reviews/{id}.md"));
        sections.insert(1.min(sections.len()), look);
    }
    if let Some(next_cmd) = if state == "verified" {
        Some(format!("launchpad review {id}, then launchpad merge {id}"))
    } else {
        val.get("next")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    } {
        sections.push(format!("next: {next_cmd}"));
    }

    let diff_out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["diff", "--stat", &format!("{base}...lp/{id}")])
        .output()
        .map_err(|e| format!("failed to run git diff: {e}"))?;
    let diff_stat = String::from_utf8_lossy(&diff_out.stdout)
        .trim_end()
        .to_string();
    if diff_stat.is_empty() {
        sections.push("Changes".to_string());
    } else {
        sections.push(format!("Changes\n{diff_stat}"));
    }

    let review_next = if state == "verified" {
        Some(format!("launchpad merge {id}"))
    } else {
        val.get("next")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    if let Some(next_cmd) = review_next {
        sections.push(format!("next: {next_cmd}"));
    }

    println!("{}", sections.join("\n\n"));
    Ok(ExitCode::SUCCESS)
}

fn run_merge(repo: &std::path::Path, id: &str) -> Result<ExitCode, String> {
    let surface = lp_surface::Surface::new(repo, false);
    let val = surface
        .call("runs.show", &serde_json::json!({ "id": id }))
        .map_err(|e| format!("{e}\nnext: launchpad status lists the runs"))?;

    let state = val["state"].as_str().unwrap_or("");
    if state == "merged" {
        return Err(format!(
            "{id} is already merged\nnext: launchpad status lists the runs"
        ));
    }
    if state != "verified" {
        return Err(format!(
            "{id} is {state}; only verified runs can be merged\nnext: launchpad show {id}"
        ));
    }

    let status_out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["status", "--porcelain", "--untracked-files=no"])
        .output()
        .map_err(|e| format!("failed to run git status: {e}"))?;
    if !status_out.stdout.is_empty() {
        return Err(format!(
            "uncommitted changes in the working tree\nnext: commit or stash your changes, then run launchpad merge {id}"
        ));
    }

    let base = resolve_base(repo, None);
    let head_out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .map_err(|e| format!("failed to check current branch: {e}"))?;
    let current_branch = String::from_utf8_lossy(&head_out.stdout).trim().to_string();
    if current_branch != base {
        return Err(format!(
            "current branch is {current_branch}, not {base}\nnext: git switch {base}"
        ));
    }

    let title = val["title"].as_str().unwrap_or(id);
    let merge_msg = format!("Merge lp/{id}: {title}");
    // The merge is the person's: it uses their git identity. Only a repository with none
    // configured (a fresh CI machine) falls back to Launchpad's.
    let has_identity = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["config", "user.email"])
        .output()
        .map(|o| o.status.success() && !o.stdout.trim_ascii().is_empty())
        .unwrap_or(false);
    let mut merge_cmd = std::process::Command::new("git");
    merge_cmd.arg("-C").arg(repo);
    if !has_identity {
        merge_cmd.args([
            "-c",
            "user.name=Launchpad",
            "-c",
            "user.email=launchpad@localhost",
        ]);
    }
    let merge_out = merge_cmd
        .args(["merge", "--no-ff", &format!("lp/{id}"), "-m", &merge_msg])
        .output()
        .map_err(|e| format!("failed to run git merge: {e}"))?;
    if !merge_out.status.success() {
        let _ = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["merge", "--abort"])
            .output();
        eprintln!("lp/{id} conflicts with {base}");
        eprintln!(
            "next: launchpad do \"{title}\" --id {id} again on the new base, or merge by hand"
        );
        return Ok(ExitCode::from(1));
    }

    println!("merged lp/{id} into {base}");
    println!("next: run your tests, then push when ready");
    Ok(ExitCode::SUCCESS)
}

fn run_deploy(
    repo: &std::path::Path,
    env: &str,
    execute: bool,
    profile_path: Option<&std::path::Path>,
) -> Result<ExitCode, String> {
    let plan = lp_deliver::plan_deploy(repo, env).map_err(|e| e.to_string())?;
    if !execute {
        println!("would run: {} (dry run; add --execute)", plan.command);
        return Ok(ExitCode::SUCCESS);
    }

    let Some(profile_path) = profile_path else {
        return Err("deploying needs a deployment profile (--profile)".to_string());
    };
    let profile = load_profile(profile_path)?;

    // EXE-07
    if !lp_gov::reach_allows(&profile, lp_core::ActionReach::Deploy) {
        let granted = if profile.is_observation_mode() {
            "observe_only"
        } else {
            match profile.reach {
                lp_core::ActionReach::ObserveOnly => "observe_only",
                lp_core::ActionReach::Propose => "propose",
                lp_core::ActionReach::OpenPullRequests => "open_pull_requests",
                lp_core::ActionReach::Merge => "merge",
                lp_core::ActionReach::Deploy => "deploy",
            }
        };
        return Err(format!(
            "deploying needs reach deploy; the profile grants {granted}"
        ));
    }

    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    let run_id = format!("deploy-{env}-{unix_ms}");
    let actor = Actor::Launchpad {
        run_id: run_id.clone(),
    };

    // GOV-02
    match lp_gov::decide(&profile, "deploy", &actor) {
        lp_gov::Verdict::Allow | lp_gov::Verdict::AllowWithVetoWindow => {}
        lp_gov::Verdict::Deny => {
            return Err("deploy is denied under decision class deploy".to_string());
        }
        lp_gov::Verdict::RequireApproval => {
            eprintln!("deploy needs approval under decision class deploy");
            return Ok(ExitCode::from(4));
        }
    }

    let outcome = lp_deliver::execute_deploy(repo, &plan).map_err(|e| e.to_string())?;
    let ledger = FileLedger::open(repo.join(".launchpad").join("ledger.jsonl"));
    let entry = lp_ledger::NewEntry {
        run_id,
        work_item: format!("deploy-{env}"),
        work_class: Some("deploy".to_string()),
        actor,
        at_unix_ms: unix_ms,
        models: Vec::new(),
        costs: lp_ledger::CostTerms::default(),
        outcome: if outcome.success {
            lp_ledger::Outcome::Accepted
        } else {
            lp_ledger::Outcome::Failed
        },
    };
    ledger.append(entry).map_err(|e| e.to_string())?;

    if !outcome.output_tail.is_empty() {
        println!("{}", outcome.output_tail);
    }
    if outcome.success {
        println!("deployed {env}");
        Ok(ExitCode::SUCCESS)
    } else {
        let code = outcome
            .exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "none".to_string());
        println!("deploy to {env} failed (exit {code})");
        Ok(ExitCode::from(1))
    }
}

fn run_release(repo: PathBuf, apply: bool, json: bool) -> Result<ExitCode, String> {
    let plan = lp_deliver::plan_release(&repo).map_err(|e| e.to_string())?;
    if apply {
        lp_deliver::apply_release(&repo, &plan).map_err(|e| e.to_string())?;
    }
    if json {
        let out = serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?;
        println!("{out}");
    } else {
        let current = plan.current.as_deref().unwrap_or("none");
        let bump = match plan.bump {
            lp_deliver::Bump::Major => "major",
            lp_deliver::Bump::Minor => "minor",
            lp_deliver::Bump::Patch => "patch",
        };
        println!("v{current} -> v{} ({bump})", plan.next);
        print!("{}", plan.notes);
        if apply {
            println!("tagged v{} (not pushed)", plan.next);
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn run_serve(
    root: PathBuf,
    addr: &str,
    allow_side_effects: bool,
    profile: Option<PathBuf>,
) -> Result<ExitCode, String> {
    use std::net::{TcpListener, ToSocketAddrs as _};
    use std::sync::Arc;

    let token = std::env::var("LAUNCHPAD_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());

    let resolved: Vec<std::net::SocketAddr> = addr
        .to_socket_addrs()
        .map_err(|e| format!("invalid address {addr}: {e}"))?
        .collect();
    let is_loopback = !resolved.is_empty() && resolved.iter().all(|a| a.ip().is_loopback());
    if !is_loopback && token.is_none() {
        return Err(format!(
            "refusing to bind non-loopback address {addr} without LAUNCHPAD_TOKEN"
        ));
    }

    let mut surface = lp_surface::Surface::new(root, allow_side_effects);
    if let Some(path) = profile {
        surface = surface.with_profile(load_profile(&path)?);
    }

    let listener = TcpListener::bind(addr).map_err(|e| format!("failed to bind {addr}: {e}"))?;
    let bound_addr = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| addr.to_string());
    eprintln!("listening on http://{bound_addr}");

    let surface = Arc::new(surface);
    lp_surface::serve_http(surface, listener, token, None)
        .map_err(|e| format!("http server error: {e}"))?;
    Ok(ExitCode::SUCCESS)
}

fn run_ops(command: OpsCommand, json: bool) -> Result<ExitCode, String> {
    let registry = Registry::builtin();
    match command {
        OpsCommand::List => {
            if json {
                print_json(&serde_json::json!(registry.list()))?;
            } else {
                for op in registry.list() {
                    let effect = match op.effect {
                        Effect::ReadOnly => "read_only",
                        Effect::PlanOnly => "plan_only",
                        Effect::SideEffect => "side_effect",
                    };
                    println!("{}  {}  {}", op.name, effect, op.summary);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        OpsCommand::Schema { format } => {
            let value = match format {
                SchemaFormat::Mcp => serde_json::Value::Array(registry.to_mcp_tools()),
                SchemaFormat::Openapi => registry.to_openapi(),
            };
            print_json(&value)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn run_profile(command: ProfileCommand, json: bool) -> Result<ExitCode, String> {
    match command {
        ProfileCommand::Init { path, name, admin } => {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
            let profile = DeploymentProfile::conservative_default(&name, &admin);
            file.write_all(profile.to_toml().as_bytes())
                .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
            if json {
                print_json(&serde_json::json!({
                    "path": path,
                    "name": name,
                    "admin": admin,
                }))?;
            } else {
                println!("initialized {}", path.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        ProfileCommand::Validate { path } => {
            let profile = load_profile(&path)?;
            match profile.validate() {
                Ok(()) => {
                    if json {
                        print_json(&serde_json::json!({"valid": true, "errors": []}))?;
                    } else {
                        println!("valid");
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Err(errors) => {
                    let msgs: Vec<String> = errors.into_iter().map(|e| e.to_string()).collect();
                    if json {
                        print_json(&serde_json::json!({"valid": false, "errors": msgs}))?;
                    } else {
                        for msg in &msgs {
                            println!("{msg}");
                        }
                    }
                    Ok(ExitCode::from(1))
                }
            }
        }
        ProfileCommand::CheckChange {
            current,
            proposed,
            principal,
        } => {
            let current_profile = load_profile(&current)?;
            let proposed_profile = load_profile(&proposed)?;
            let actor = Actor::Human { principal };
            // GOV-04
            match authorize_profile_change(&current_profile, &proposed_profile, &actor) {
                Ok(()) => {
                    if json {
                        print_json(&serde_json::json!({"authorized": true, "error": null}))?;
                    } else {
                        println!("authorized");
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Err(err) => {
                    let msg = err.to_string();
                    if json {
                        print_json(&serde_json::json!({"authorized": false, "error": msg}))?;
                    } else {
                        println!("{msg}");
                    }
                    Ok(ExitCode::from(1))
                }
            }
        }
    }
}

fn run_ledger(command: LedgerCommand, json: bool) -> Result<ExitCode, String> {
    match command {
        LedgerCommand::Export { path, format, out } => {
            let ledger = FileLedger::open(&path);
            ledger.verify().map_err(|e| {
                format!(
                    "{}: {e} (export refused: the chain does not verify)",
                    path.display()
                )
            })?;
            let text = match format.as_str() {
                "csv" => ledger.export_csv().map_err(|e| e.to_string())?,
                "jsonl" => std::fs::read_to_string(&path).map_err(|e| e.to_string())?,
                other => {
                    return Err(format!(
                        "unknown format {other}\nnext: --format csv or jsonl"
                    ));
                }
            };
            match out {
                Some(o) => {
                    std::fs::write(&o, text).map_err(|e| e.to_string())?;
                    println!("exported {} -> {}", path.display(), o.display());
                }
                None => print!("{text}"),
            }
            Ok(ExitCode::SUCCESS)
        }
        LedgerCommand::Verify { path } => {
            let ledger = FileLedger::open(&path);
            // EVD-06, NFR-06: the chain and every evidence file it references.
            match ledger.verify_with_evidence() {
                Ok(entries) => {
                    if json {
                        print_json(
                            &serde_json::json!({"ok": true, "entries": entries, "error": null}),
                        )?;
                    } else {
                        println!("ok: {entries} entries");
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Err(LedgerError::Io(e)) => Err(format!("cannot read {}: {e}", path.display())),
                Err(err) => {
                    let msg = err.to_string();
                    if json {
                        print_json(
                            &serde_json::json!({"ok": false, "entries": null, "error": msg}),
                        )?;
                    } else {
                        println!("{msg}");
                    }
                    Ok(ExitCode::from(1))
                }
            }
        }
    }
}

/// T-011: assess with `lp_observe::assess`, print Markdown (or pretty JSON with `--json`)
/// to stdout, and write the same text to `out` when given. Errors are `Err(String)` (exit 2).
fn run_observe(
    path: &std::path::Path,
    max_commits: usize,
    out: Option<&std::path::Path>,
    json: bool,
) -> Result<ExitCode, String> {
    let assessment =
        lp_observe::assess(path, lp_observe::Options { max_commits }).map_err(|e| e.to_string())?;
    let text = if json {
        serde_json::to_string_pretty(&assessment).map_err(|e| e.to_string())?
    } else {
        lp_observe::to_markdown(&assessment)
    };
    println!("{text}");
    if let Some(out_path) = out {
        std::fs::write(out_path, format!("{text}\n"))
            .map_err(|e| format!("cannot write {}: {e}", out_path.display()))?;
    }
    Ok(ExitCode::SUCCESS)
}

/// Arguments of `launchpad verify`.
#[derive(Debug)]
struct VerifyArgs {
    repo: PathBuf,
    base: String,
    head: String,
    allow: Vec<String>,
    protect: Vec<String>,
    build: Option<String>,
    test: Option<String>,
    lint: Option<String>,
    producer: String,
}

/// T-016. Build a `lp_verify::VerifyPlan` and run `lp_verify::verify`:
/// - command lines split on whitespace (first word = program); defaults from `lp_repo::scan(repo)`;
/// - policy `ExecPolicy::dev_default()`;
/// - when `repo/Cargo.toml` exists, every command gets env `CARGO_TARGET_DIR=<absolute repo>/target/verify`
///   so the worktree reuses the existing build cache instead of filling the disk;
/// - producer `Actor::Human { principal: producer }`, verifier
///   `Actor::Launchpad { run_id: "launchpad-verify" }`.
///
/// Errors (bad revision, not a repository) are `Err(String)` → exit 2.
fn run_verify(args: VerifyArgs, json: bool) -> Result<ExitCode, String> {
    // VER-01, VER-02, INT-01
    let cargo_target_dir = lp_surface::cargo_target_dir(&args.repo)?;

    let scan = lp_repo::scan(&args.repo).map_err(|e| e.to_string())?;
    let target_ref = cargo_target_dir.as_deref();
    let build = args
        .build
        .as_deref()
        .or_else(|| scan.commands.build.first().map(String::as_str))
        .and_then(|s| lp_surface::parse_command(s, target_ref));
    let test = args
        .test
        .as_deref()
        .or_else(|| scan.commands.test.first().map(String::as_str))
        .and_then(|s| lp_surface::parse_command(s, target_ref));
    let lint = args
        .lint
        .as_deref()
        .and_then(|s| lp_surface::parse_command(s, target_ref));

    let plan = lp_verify::VerifyPlan {
        base: args.base,
        head: args.head,
        scope: lp_verify::ScopePolicy {
            allowed: args.allow,
            protected: args.protect,
        },
        build,
        test,
        lint,
        warnings_baseline: None,
        policy: lp_exec::ExecPolicy::dev_default(),
        producer: Actor::Human {
            principal: args.producer,
        },
        verifier: Actor::Launchpad {
            run_id: "launchpad-verify".into(),
        },
    };

    let report = lp_verify::verify(&args.repo, &plan).map_err(|e| e.to_string())?;
    if json {
        print_json(&serde_json::to_value(&report).map_err(|e| e.to_string())?)?;
    } else {
        for layer in &report.layers {
            let layer_val = serde_json::to_value(layer.layer).map_err(|e| e.to_string())?;
            let status_val = serde_json::to_value(layer.status).map_err(|e| e.to_string())?;
            let layer_str = layer_val.as_str().unwrap_or("");
            let status_str = status_val.as_str().unwrap_or("");
            println!("{layer_str}  {status_str}  {}", layer.detail);
        }
        println!("{}", if report.passed { "PASSED" } else { "FAILED" });
    }

    if report.passed {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

/// Arguments of `launchpad do`.
#[derive(Debug)]
struct DoArgs {
    repo: PathBuf,
    workflow: String,
    id: String,
    title: String,
    description: String,
    base: Option<String>,
    worker: Option<String>,
    max_attempts: usize,
    plan_model: Option<String>,
    impl_models: Vec<String>,
    build: Option<String>,
    test: Option<String>,
    plan_only: bool,
    no_plan: bool,
    allow_new_warnings: bool,
    profile: Option<PathBuf>,
    resume: bool,
    skill: Option<PathBuf>,
}

/// T-021. The model gateway is `lp_model::AgyGateway { program: "agy" }`, unless the
/// environment variable `LAUNCHPAD_SCRIPTED_REPLIES` names a JSON file holding an array of
/// `{"text": string, "writes": [[path, content], ...]}` objects: then a `ScriptedGateway`
/// with those replies is used (for tests and offline demos).
/// - Router: plan = `plan_model`; implement = `impl_models`, or when empty
///   `["gemini-4-hydrogen-low", "gemini-4-neon-medium", "gemini-4-neon-high"]`; review = `plan_model`.
/// - Repo summary: `"{n} files; languages: {top 3 language names joined by ", "}; build: {first build or none}; test: {first test or none}"` from `lp_repo::scan`.
/// - Commands: like `verify` (split on whitespace, defaults detected, `CARGO_TARGET_DIR=<repo>/target/verify` for Cargo repos).
/// - Protected paths: `.git/`, `.github/`, `.launchpad/`. Run prefix: `run-{id}`.
/// - Warnings ratchet is on by default (`warnings_ratchet: !args.allow_new_warnings`).
/// - `--plan-only`: call `lp_plan::make_plan` only and print the plan (JSON with `--json`), exit 0
///   (3 if it has questions). Otherwise `lp_agent::run`.
fn resolve_title(positional: Option<String>, flag: Option<String>) -> Result<String, String> {
    positional
        .or(flag)
        .ok_or_else(|| "what should Launchpad do? try: launchpad do \"<task>\"".to_string())
}

fn resolve_base(repo: &std::path::Path, base: Option<&str>) -> String {
    base.map(str::to_string)
        .or_else(|| lp_surface::RepoConfig::load(repo).ok().and_then(|c| c.base))
        .unwrap_or_else(|| "main".to_string())
}

fn resolve_workflow(repo: &std::path::Path, flag: Option<String>) -> Result<String, String> {
    // WF-07
    match flag {
        Some(w) => Ok(w),
        None => Ok(lp_surface::RepoConfig::load(repo)?
            .workflow
            .unwrap_or_else(|| "auto".to_string())),
    }
}

static ATTEMPT_START: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Styled variant of a plain progress line (only used when stderr is styled).
fn style_progress(plain: &str, val: &serde_json::Value) -> String {
    use ui::{Color, Stream};
    let p = |c, t: &str| ui::paint(Stream::Err, c, t);
    match val.get("kind").and_then(|v| v.as_str()).unwrap_or("") {
        "estimate" => p(Color::Gold, plain),
        "attempt_started" => {
            if let Ok(mut s) = ATTEMPT_START.lock() {
                *s = Some(std::time::Instant::now());
            }
            let stage = val
                .get("stage")
                .and_then(|v| v.as_str())
                .unwrap_or("implement");
            let n = val.get("attempt").and_then(|v| v.as_u64()).unwrap_or(0);
            let model = val.get("model").and_then(|v| v.as_str()).unwrap_or("");
            format!(
                "{} {} {}",
                p(Color::Lavender, &format!("{} {stage}", ui::chevron())),
                p(Color::Slate, &format!("attempt {}", n + 1)),
                p(Color::Slate, model)
            )
        }
        "attempt_finished" => {
            let secs = ATTEMPT_START
                .lock()
                .ok()
                .and_then(|mut s| s.take())
                .map(|t| t.elapsed().as_secs());
            let took = secs.map_or(String::new(), |s| format!(" ({s}s)"));
            let body = plain.trim_start();
            if body == "passed" {
                p(Color::Mint, &format!("  {} passed{took}", ui::check()))
            } else {
                p(Color::Coral, &format!("  {} {body}{took}", ui::cross()))
            }
        }
        _ => p(Color::Slate, plain),
    }
}

fn format_progress_event(line: &str, work_item: &str) -> Option<String> {
    let plain = format_progress_event_plain(line, work_item)?;
    if ui::enabled(ui::Stream::Err) {
        let val = serde_json::from_str::<serde_json::Value>(line).ok()?;
        return Some(style_progress(&plain, &val));
    }
    Some(plain)
}

fn format_progress_event_plain(line: &str, work_item: &str) -> Option<String> {
    let val = serde_json::from_str::<serde_json::Value>(line).ok()?;
    if val.get("work_item").and_then(|v| v.as_str()) != Some(work_item) {
        return None;
    }
    let kind = val.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "estimate" => {
            let class = val
                .get("class")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let workflow = val
                .get("workflow")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            match (
                val.get("tokens").and_then(|v| v.as_u64()),
                val.get("runs").and_then(|v| v.as_u64()),
            ) {
                (Some(tokens), Some(runs)) => Some(format!(
                    "estimate: ~{tokens} tokens from {runs} runs of {class} work with {workflow}"
                )),
                _ => Some(format!(
                    "estimate: no history yet for {class} work with {workflow}"
                )),
            }
        }
        "planned" => {
            let source = val.get("source").and_then(|v| v.as_str()).unwrap_or("");
            let questions = val.get("questions").and_then(|v| v.as_u64()).unwrap_or(0);
            if source == "description" {
                Some("-> planned (from the description, no model call)".to_string())
            } else if questions > 0 {
                Some(format!("-> planned ({questions} questions)"))
            } else {
                Some("-> planned".to_string())
            }
        }
        "attempt_started" => {
            let stage = val
                .get("stage")
                .and_then(|v| v.as_str())
                .unwrap_or("implement");
            let n = val.get("attempt").and_then(|v| v.as_u64()).unwrap_or(0);
            let model = val.get("model").and_then(|v| v.as_str()).unwrap_or("");
            Some(format!("-> {stage}: attempt {} with {model}", n + 1))
        }
        "attempt_finished" => {
            let passed = val.get("passed").and_then(|v| v.as_bool()).unwrap_or(false);
            let changed = val
                .get("changed_files")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if passed {
                Some("   passed".to_string())
            } else if !changed {
                Some("   no changes".to_string())
            } else if let Some(reason) = val.get("reason").and_then(|v| v.as_str()) {
                Some(format!("   failed: {reason}"))
            } else {
                Some("   failed".to_string())
            }
        }
        "awaiting_approval" => {
            let stage = val.get("stage").and_then(|v| v.as_str()).unwrap_or("");
            let role = val.get("role").and_then(|v| v.as_str()).unwrap_or("");
            Some(format!("-> waiting for approval of {stage} ({role})"))
        }
        _ => None,
    }
}

fn drain_progress_events(path: &std::path::Path, offset: &mut u64, work_item: &str) {
    use std::io::{BufRead, BufReader, Seek, SeekFrom};

    let Ok(mut file) = std::fs::File::open(path) else {
        return;
    };
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return;
    }
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 || !line.ends_with('\n') {
            break;
        }
        *offset += n as u64;
        if let Some(msg) = format_progress_event(line.trim_end(), work_item) {
            eprintln!("{msg}");
        }
    }
}

#[derive(Subcommand, Debug)]
enum WorkflowsCommand {
    /// Say in plain words what changes from workflow A to workflow B (names or .toml paths).
    Diff {
        a: String,
        b: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Accept proposed workflows (from `launchpad insights --propose` or `launchpad adopt`):
    /// move `.launchpad/proposed/workflows/<name>.toml` into `.launchpad/workflows/`.
    Accept {
        /// Names to accept (without `.toml`).
        names: Vec<String>,
        /// Accept every proposed workflow.
        #[arg(long)]
        all: bool,
        /// Overwrite an existing workflow of the same name.
        #[arg(long)]
        force: bool,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Publish a workflow to a registry index (a git checkout), optionally signed. Never pushes.
    Publish {
        /// Workflow name.
        name: String,
        /// The index checkout.
        #[arg(long)]
        index: PathBuf,
        /// SSH private key to sign with (ssh-keygen -Y sign).
        #[arg(long)]
        key: Option<PathBuf>,
        /// Signer identity recorded in the index (as in allowed_signers).
        #[arg(long)]
        signer: Option<String>,
        /// Also publish this repository's scorecard for it (opt-in).
        #[arg(long)]
        score: bool,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Install name@version from a registry index (folder or git URL).
    Install {
        /// `name@version`.
        pack: String,
        #[arg(long)]
        index: String,
        /// Approve the commands the pack's stages run.
        #[arg(long)]
        approve_commands: bool,
        /// Replace an existing workflow of that name.
        #[arg(long)]
        force: bool,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// List the packs in an index with their measured results.
    Search {
        /// Filter by name or sentence.
        term: Option<String>,
        #[arg(long)]
        index: String,
    },
    /// Add this repository's scorecard for name@version to an index checkout (opt-in).
    Score {
        /// `name@version`.
        pack: String,
        #[arg(long)]
        index: PathBuf,
        /// How the scorecard is labelled (a team name; nothing else is shared).
        #[arg(long)]
        from: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Upgrade the repository's workflow files to the current schema (LANG-02).
    Migrate {
        /// Only report; change nothing (exit 1 if a file needs migrating).
        #[arg(long)]
        check: bool,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Import a skill file (SKILL.md, CLAUDE.md, AGENTS.md, or rules file) into `.launchpad/workflows/`.
    Import {
        /// A skill file, a folder of skills, or https://github.com/<owner>/<repo>[/tree/<branch>/<path>].
        file: String,
        /// Print the workflows without saving them.
        #[arg(long)]
        dry_run: bool,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Overwrite an existing workflow file.
        #[arg(long)]
        force: bool,
        /// Worker CLI to use (`agy` or `claude`).
        #[arg(long)]
        worker: Option<String>,
        /// Planning model to use for importing.
        #[arg(long)]
        plan_model: Option<String>,
    },
    /// Export a workflow to another harness format (`claude-skill`, `agents-md`, `cursor-rules`, `mcp-prompt`).
    Export {
        /// Workflow name.
        name: String,
        /// Target format (`claude-skill`, `agents-md`, `cursor-rules`, `mcp-prompt`).
        #[arg(long)]
        to: String,
        /// Output file or directory; prints to stdout when omitted.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Create a new workflow file in `.launchpad/workflows/<name>.toml` from a built-in template.
    New {
        /// Kebab-case workflow name.
        name: String,
        /// Built-in template workflow to copy from.
        #[arg(long, default_value = "change")]
        from: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Parse and lint a workflow by name or `.toml` file path.
    Lint {
        /// Workflow name or path to a `.toml` file.
        target: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Plan a work item against a workflow without modifying any files.
    Try {
        /// Workflow name.
        name: String,
        /// One-line work item title.
        title: String,
        /// Repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
}

fn run_workflows_import(
    source: &str,
    repo: &std::path::Path,
    force: bool,
    dry_run: bool,
    worker: Option<&str>,
    plan_model: Option<&str>,
) -> Result<ExitCode, String> {
    // A GitHub URL is cloned shallowly into a temporary folder, then read like a directory.
    let mut cleanup: Option<PathBuf> = None;
    let path: PathBuf = if let Some(rest) = source.strip_prefix("https://github.com/") {
        let parts: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        if parts.len() < 2 {
            return Err(format!(
                "not a repository URL: {source}\nnext: https://github.com/<owner>/<repo>[/tree/<branch>/<path>]"
            ));
        }
        let url = format!(
            "https://github.com/{}/{}",
            parts[0],
            parts[1].trim_end_matches(".git")
        );
        let (branch, sub) = if parts.len() >= 4 && parts[2] == "tree" {
            (Some(parts[3]), parts[4..].join("/"))
        } else {
            (None, String::new())
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("launchpad-import-{}-{nanos}", std::process::id()));
        let mut cmd = std::process::Command::new("git");
        cmd.args(["clone", "--depth", "1", "-q"]);
        if let Some(b) = branch {
            cmd.args(["--branch", b]);
        }
        let out = cmd
            .arg(&url)
            .arg(&dir)
            .output()
            .map_err(|e| format!("cannot run git: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "cannot clone {url}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        cleanup = Some(dir.clone());
        if sub.is_empty() { dir } else { dir.join(sub) }
    } else {
        PathBuf::from(source)
    };
    let result = import_from_path(&path, source, repo, force, dry_run, worker, plan_model);
    if let Some(dir) = cleanup {
        let _ = std::fs::remove_dir_all(dir);
    }
    result
}

/// Skill files in a folder: every SKILL.md, and every Markdown file under a `skills/` folder
/// (not READMEs), in path order, at most 20.
fn skill_files(dir: &std::path::Path) -> Vec<PathBuf> {
    fn walk(base: &std::path::Path, dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if name != ".git" && name != "node_modules" && name != "target" {
                    walk(base, &p, out);
                }
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if !lower.ends_with(".md") {
                continue;
            }
            let in_skills = p
                .strip_prefix(base)
                .ok()
                .and_then(|r| r.parent())
                .is_some_and(|r| r.components().any(|c| c.as_os_str() == "skills"));
            if lower == "skill.md" || (in_skills && lower != "readme.md") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out.truncate(20);
    out
}

fn import_from_path(
    path: &std::path::Path,
    source: &str,
    repo: &std::path::Path,
    force: bool,
    dry_run: bool,
    worker: Option<&str>,
    plan_model: Option<&str>,
) -> Result<ExitCode, String> {
    let files = if path.is_dir() {
        let found = skill_files(path);
        if found.is_empty() {
            return Err(format!(
                "no skills in {source} (looked for SKILL.md files and Markdown under skills/)"
            ));
        }
        found
    } else {
        vec![path.to_path_buf()]
    };
    let many = files.len() > 1;
    for file in &files {
        let skill_text = std::fs::read_to_string(file)
            .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        let label = if path.is_dir() {
            let rel = file
                .strip_prefix(path)
                .unwrap_or(file)
                .display()
                .to_string();
            format!("{source} ({})", rel.replace('\\', "/"))
        } else {
            source.to_string()
        };
        let (imported, _) =
            lp_surface::import_skill_for_repo(&skill_text, &label, repo, worker, plan_model)?;
        let sentence = lp_workflow::sentence(&imported.workflow);
        if dry_run {
            if many {
                println!("# from {label}");
            }
            println!("{}", imported.toml.trim_end());
            println!("# {sentence}");
            for w in lp_workflow::lint(&imported.workflow) {
                println!("# warning: {w}");
            }
            println!();
            continue;
        }
        let rel_path = format!(".launchpad/workflows/{}.toml", imported.workflow.name);
        let out_path = repo
            .join(".launchpad")
            .join("workflows")
            .join(format!("{}.toml", imported.workflow.name));
        if out_path.exists() && !force {
            return Err(format!("{rel_path} already exists (use --force)"));
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        std::fs::write(&out_path, &imported.toml)
            .map_err(|e| format!("cannot write {}: {e}", out_path.display()))?;
        println!("imported {} -> {rel_path}", imported.workflow.name);
        println!("  {sentence}");
        for p in &imported.enforced {
            println!("enforced: {p}");
        }
        for p in &imported.advisory {
            println!("advice only: {p}");
        }
    }
    if dry_run {
        println!("(dry run: nothing saved)");
    }
    Ok(ExitCode::SUCCESS)
}

fn run_workflows_migrate(repo: &std::path::Path, check: bool) -> Result<ExitCode, String> {
    let dir = repo.join(".launchpad").join("workflows");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("toml"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut pending = 0;
    for f in &files {
        let text = std::fs::read_to_string(f).map_err(|e| e.to_string())?;
        let (new, notes) =
            lp_workflow::migrate_text(&text).map_err(|e| format!("{}: {e}", f.display()))?;
        if notes.is_empty() {
            continue;
        }
        pending += 1;
        println!("{}: {}", f.display(), notes.join("; "));
        if !check {
            lp_workflow::parse_workflow(&new).map_err(|e| format!("{}: {e}", f.display()))?;
            std::fs::write(f, new).map_err(|e| e.to_string())?;
        }
    }
    println!(
        "{} workflow file(s); {pending} {} schema {}",
        files.len(),
        if check {
            "need migrating to"
        } else {
            "migrated to"
        },
        lp_workflow::SCHEMA
    );
    Ok(if check && pending > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

/// `--detach`: re-launch this executable with the same arguments minus `--detach`, in the
/// background, with stdout and stderr in `.launchpad/runs/<id>.log`.
fn run_detached(repo: &std::path::Path, id: &str) -> Result<ExitCode, String> {
    let safe: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = repo.join(".launchpad").join("runs");
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let log_path = dir.join(format!("{safe}.log"));
    let log = std::fs::File::create(&log_path)
        .map_err(|e| format!("cannot create {}: {e}", log_path.display()))?;
    let log_err = log
        .try_clone()
        .map_err(|e| format!("cannot open {}: {e}", log_path.display()))?;
    let exe = std::env::current_exe().map_err(|e| format!("cannot find launchpad: {e}"))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(std::env::args_os().skip(1).filter(|a| a != "--detach"))
        .stdin(std::process::Stdio::null())
        .stdout(log)
        .stderr(log_err);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn()
        .map_err(|e| format!("cannot start the background run: {e}"))?;
    println!("started {id} in the background (log: .launchpad/runs/{safe}.log)");
    println!("next: launchpad show {id}, or launchpad view");
    Ok(ExitCode::SUCCESS)
}

/// Run the configured `notify` command (if any) for a finished run. Never changes the run's
/// outcome: a failure is reported on stderr only.
fn notify_finished(repo: &std::path::Path, id: &str, outcome: &str, title: &str, branch: &str) {
    let Some(line) = lp_surface::RepoConfig::load(repo)
        .ok()
        .and_then(|c| c.notify)
    else {
        return;
    };
    let sub = |s: &str| {
        s.replace("{id}", id)
            .replace("{outcome}", outcome)
            .replace("{title}", title)
            .replace("{branch}", branch)
    };
    let mut parts = line.split_whitespace().map(sub);
    let Some(program) = parts.next() else {
        return;
    };
    let args: Vec<String> = parts.collect();
    let stem = std::path::Path::new(&program)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let mut policy = lp_exec::ExecPolicy::dev_default();
    policy.allowed_programs = vec![stem];
    for extra in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "USER",
        "LOGNAME",
    ] {
        policy.env_passthrough.push(extra.to_string());
    }
    policy.limits.timeout_ms = 30_000;
    let result = (|| -> Result<(), String> {
        let abs = std::path::absolute(repo).map_err(|e| e.to_string())?;
        let sandbox = lp_exec::Sandbox::new(abs, policy).map_err(|e| e.to_string())?;
        let spec = lp_exec::CommandSpec {
            program,
            args,
            cwd: ".".to_string(),
            env: vec![
                ("LP_RUN_ID".to_string(), id.to_string()),
                ("LP_OUTCOME".to_string(), outcome.to_string()),
                ("LP_TITLE".to_string(), title.to_string()),
                ("LP_BRANCH".to_string(), branch.to_string()),
            ],
        };
        let out = sandbox.run(&spec).map_err(|e| e.to_string())?;
        if out.timed_out {
            Err("timed out after 30 s".to_string())
        } else if out.exit_code != Some(0) {
            let code = out
                .exit_code
                .map_or("no exit code".to_string(), |c| format!("exit code {c}"));
            Err(format!("{code}: {}", out.stderr.trim()))
        } else {
            Ok(())
        }
    })();
    if let Err(e) = result {
        eprintln!("notify: failed: {e}");
    }
}

fn run_do(args: DoArgs, json: bool) -> Result<ExitCode, String> {
    run_do_inner(args, json, false)
}

fn run_do_inner(args: DoArgs, json: bool, write_postmortem: bool) -> Result<ExitCode, String> {
    // OR-3: agents never open more changes than the team can review. Only once the team has
    // written an orchestration; the limit is theirs to change.
    if lp_orch::Orchestration::path(&args.repo).exists() {
        let (o, _) =
            lp_orch::Orchestration::load_or_default(&args.repo).map_err(|e| e.to_string())?;
        let (ok, open, limit) = lp_orch::wip_allows(&args.repo, &o);
        if !ok {
            return Err(format!(
                "{open} agent changes are open and the team's limit is {limit}: review or merge one first \
                 (`git branch --list 'lp/*' --no-merged`), or raise it with \
                 `launchpad orchestration set defaults wip_limit=<n>`"
            ));
        }
    }
    if let Some(path) = &args.profile {
        let profile = load_profile(path)?;
        // GOV-01..03, INT-11
        if !lp_gov::reach_allows(&profile, lp_core::ActionReach::Propose) {
            let granted = if profile.is_observation_mode() {
                "observe_only".to_string()
            } else {
                serde_json::to_value(profile.reach)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_else(|| format!("{:?}", profile.reach).to_lowercase())
            };
            return Err(format!(
                "work.do needs reach propose; the profile grants {granted}"
            ));
        }
        let actor = Actor::Launchpad {
            run_id: "surface".to_string(),
        };
        match lp_gov::decide(&profile, "code.change", &actor) {
            lp_gov::Verdict::Allow | lp_gov::Verdict::AllowWithVetoWindow => {}
            lp_gov::Verdict::RequireApproval => {
                return Err("work.do needs approval under decision class code.change".to_string());
            }
            lp_gov::Verdict::Deny => {
                return Err("work.do is denied under decision class code.change".to_string());
            }
        }
    }
    let (workflow_override, scripted_replies) = if let Some(skill_path) = &args.skill {
        let skill_text = std::fs::read_to_string(skill_path)
            .map_err(|e| format!("cannot read {}: {e}", skill_path.display()))?;
        let source = skill_path.display().to_string();
        let (imported, remaining) = lp_surface::import_skill_for_repo(
            &skill_text,
            &source,
            &args.repo,
            args.worker.as_deref(),
            args.plan_model.as_deref(),
        )?;
        for p in &imported.enforced {
            eprintln!("enforced: {p}");
        }
        for p in &imported.advisory {
            eprintln!("advice only: {p}");
        }
        (Some(imported.workflow), remaining)
    } else {
        (None, None)
    };
    let req = lp_surface::DoRequest {
        repo: args.repo,
        workflow: args.workflow,
        id: args.id,
        title: args.title,
        description: args.description,
        base: args.base,
        worker: args.worker,
        max_attempts: args.max_attempts,
        plan_model: args.plan_model,
        impl_models: args.impl_models,
        build: args.build,
        test: args.test,
        plan_only: args.plan_only,
        no_plan: args.no_plan,
        allow_new_warnings: args.allow_new_warnings,
        resume: args.resume,
        scripted_replies,
        workflow_override,
    };

    if req.allow_new_warnings
        && let Some(wf) = req
            .workflow_override
            .as_ref()
            .cloned()
            .or_else(|| lp_workflow::find(&req.repo, &req.workflow).ok())
        && wf.harness == lp_workflow::Harness::Strict
    {
        eprintln!("note: strict workflows always run the warnings ratchet");
    }

    if ui::enabled(ui::Stream::Err) {
        use ui::{Color, Stream};
        eprintln!(
            "{} {} {}",
            ui::paint(
                Stream::Err,
                Color::Lavender,
                &format!("{} launchpad", ui::diamond())
            ),
            ui::paint(Stream::Err, Color::Slate, &format!("· {} ·", req.id)),
            ui::paint(Stream::Err, Color::Lavender, &req.workflow)
        );
    }
    let events_path = req.repo.join(".launchpad").join("events.jsonl");
    let initial_offset = std::fs::metadata(&events_path)
        .map(|m| m.len())
        .unwrap_or(0);
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_bg = std::sync::Arc::clone(&done);
    let events_path_bg = events_path.clone();
    let work_item_bg = req.id.clone();
    let follower = std::thread::spawn(move || {
        let mut offset = initial_offset;
        while !done_bg.load(std::sync::atomic::Ordering::Relaxed) {
            drain_progress_events(&events_path_bg, &mut offset, &work_item_bg);
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        offset
    });

    let outcome = lp_surface::do_work(&req);
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut final_offset = follower.join().unwrap_or(initial_offset);
    drain_progress_events(&events_path, &mut final_offset, &req.id);

    match outcome? {
        lp_surface::DoOutcome::Planned {
            plan,
            workflow,
            auto,
        } => {
            if json {
                print_json(&serde_json::to_value(&plan).map_err(|e| e.to_string())?)?;
            } else {
                print_plan(&plan);
                if let Some(reason) = auto {
                    println!("workflow: auto -> {workflow} ({reason})");
                }
                if !plan.questions.is_empty() {
                    println!("QUESTIONS");
                    for q in &plan.questions {
                        println!("- {q}");
                    }
                }
            }
            if !req.plan_only && !plan.questions.is_empty() {
                notify_finished(&req.repo, &req.id, "questions", &req.title, "");
            }
            Ok(if plan.questions.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(3)
            })
        }
        lp_surface::DoOutcome::Ran {
            report,
            multi_stage,
            run_id,
            auto,
            cache_cleanup,
        } => {
            report_cache_cleanup(cache_cleanup.as_ref());
            let postmortem_path = if write_postmortem {
                let md = lp_learn::postmortem(&req.repo, &run_id).map_err(|e| e.to_string())?;
                let dir = req.repo.join(".launchpad").join("postmortems");
                std::fs::create_dir_all(&dir)
                    .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
                let path = dir.join(format!("{run_id}.md"));
                std::fs::write(&path, md)
                    .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                Some(format!(".launchpad/postmortems/{run_id}.md"))
            } else {
                None
            };
            let base_rev = resolve_base(&req.repo, req.base.as_deref());
            let result = print_do_ran(
                &req.repo,
                &base_rev,
                &req.id,
                &report,
                multi_stage,
                &run_id,
                auto.as_deref(),
                postmortem_path.as_deref(),
                json,
            );
            let (label, branch) = match &report.outcome {
                lp_agent::AgentOutcome::Verified { branch } => ("verified", branch.as_str()),
                lp_agent::AgentOutcome::Failed { branch } => ("failed", branch.as_str()),
                lp_agent::AgentOutcome::AwaitingApproval { branch, .. } => {
                    ("awaiting_approval", branch.as_str())
                }
                lp_agent::AgentOutcome::NeedsClarification { .. } => ("questions", ""),
            };
            notify_finished(&req.repo, &req.id, label, &req.title, branch);
            // The orchestration's gate: what the team decided must happen before a person
            // spends time on this change.
            if label == "verified" {
                let worker = req.worker.clone();
                let model = req.plan_model.clone();
                let repo = req.repo.clone();
                match gate::run(&req.repo, &req.id, &base_rev, branch, false, move || {
                    gate::Reviewer::for_repo(&repo, worker.as_deref(), model.as_deref())
                }) {
                    Ok(Some(g)) => {
                        if !json {
                            gate::print(&g);
                        }
                        if !g.passed() && matches!(result, Ok(c) if c == ExitCode::SUCCESS) {
                            return Ok(ExitCode::from(4));
                        }
                    }
                    Ok(None) => {}
                    Err(e) => eprintln!("orchestration gate could not run: {e}"),
                }
            }
            result
        }
    }
}

fn changed_files_and_added_tests(
    repo: &std::path::Path,
    base: &str,
    branch: &str,
) -> (Vec<String>, Vec<String>) {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(repo).args([
        "-c",
        "core.quotepath=false",
        "diff",
        "--name-status",
        &format!("{base}...{branch}"),
    ]);
    if let Ok(abs) = std::path::absolute(repo)
        && let Some(parent) = abs.parent()
    {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let Ok(out) = cmd.output() else {
        return (Vec::new(), Vec::new());
    };
    if !out.status.success() {
        return (Vec::new(), Vec::new());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut files = Vec::new();
    let mut tests_added = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let Some(status) = parts.next() else {
            continue;
        };
        let Some(path) = parts.next_back() else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        files.push(path.to_string());
        if status.starts_with('A') && lp_repo::is_test_path(path) {
            tests_added.push(path.to_string());
        }
    }
    (files, tests_added)
}

fn result_card_lines(
    base: &str,
    work_item_id: &str,
    run_id: &str,
    report: &lp_agent::AgentReport,
    files: &[String],
    tests_added: &[String],
) -> Option<Vec<String>> {
    // UX-11, UX-13: share run state vocabulary and next action with `runs.show`.
    let state = lp_surface::RunState::from_outcome(&report.outcome);
    let (branch, awaiting_stage) = match &report.outcome {
        lp_agent::AgentOutcome::Verified { branch } | lp_agent::AgentOutcome::Failed { branch } => {
            (branch.as_str(), None)
        }
        lp_agent::AgentOutcome::AwaitingApproval { branch, stage, .. } => {
            (branch.as_str(), Some(stage.as_str()))
        }
        lp_agent::AgentOutcome::NeedsClarification { .. } => return None,
    };
    let next = lp_surface::next_action(state, base, work_item_id, Some(run_id), awaiting_stage)?;
    let total_tokens: u64 = report
        .plan_usage
        .iter()
        .chain(report.attempts.iter().map(|a| &a.usage))
        .map(|u| u.input_tokens + u.output_tokens)
        .sum();
    let files_str = if files.is_empty() {
        "none".to_string()
    } else {
        files.join(", ")
    };
    let tests_str = if tests_added.is_empty() {
        "none".to_string()
    } else {
        tests_added.join(", ")
    };
    let p = report.plan_ms as f64 / 1000.0;
    let i = report.implement_ms as f64 / 1000.0;
    let v = report.verify_ms as f64 / 1000.0;
    let t = report.total_ms as f64 / 1000.0;
    Some(vec![
        format!("outcome: {}", state.as_str()),
        format!("branch: {branch}"),
        format!("files: {files_str}"),
        format!("tests added: {tests_str}"),
        format!("tokens: {total_tokens}"),
        format!("time: plan {p:.1}s, implement {i:.1}s, verify {v:.1}s, total {t:.1}s"),
        format!("next: {next}"),
    ])
}

#[allow(clippy::too_many_arguments)]
fn print_do_ran(
    repo: &std::path::Path,
    base: &str,
    work_item_id: &str,
    report: &lp_agent::AgentReport,
    multi_stage: bool,
    run_id: &str,
    auto: Option<&str>,
    postmortem_path: Option<&str>,
    json: bool,
) -> Result<ExitCode, String> {
    if json {
        print_json(&serde_json::to_value(report).map_err(|e| e.to_string())?)?;
    } else {
        print_plan(&report.plan);
        if let Some(wf) = &report.workflow {
            if let Some(reason) = auto {
                println!("workflow: auto -> {wf} ({reason})");
            } else {
                println!("workflow: {wf}");
            }
        }
        if let Some(n) = report.warnings_baseline {
            println!("warnings baseline: {n}");
        }
        for attempt in &report.attempts {
            let status = if attempt.passed {
                "passed"
            } else if !attempt.changed_files {
                "no changes"
            } else {
                "failed"
            };
            if multi_stage {
                println!(
                    "attempt {} [{}] {}: {}",
                    attempt.number + 1,
                    attempt.stage,
                    attempt.model,
                    status
                );
            } else {
                println!(
                    "attempt {} {}: {}",
                    attempt.number + 1,
                    attempt.model,
                    status
                );
            }
            if !attempt.changed_files {
                for line in no_changes_detail_lines(attempt) {
                    println!("{line}");
                }
            }
        }
        println!("recorded {run_id}");
        if let Some(pm) = postmortem_path {
            println!("postmortem: {pm}");
        }
        let card_branch = match &report.outcome {
            lp_agent::AgentOutcome::Verified { branch }
            | lp_agent::AgentOutcome::Failed { branch }
            | lp_agent::AgentOutcome::AwaitingApproval { branch, .. } => Some(branch.as_str()),
            lp_agent::AgentOutcome::NeedsClarification { .. } => None,
        };
        if let Some(branch) = card_branch {
            let (files, tests_added) = changed_files_and_added_tests(repo, base, branch);
            if let Some(lines) =
                result_card_lines(base, work_item_id, run_id, report, &files, &tests_added)
            {
                if ui::enabled(ui::Stream::Out) {
                    use ui::{Color, Stream};
                    let rows: Vec<(String, String)> = lines
                        .iter()
                        .filter_map(|l| l.split_once(": "))
                        .map(|(k, v)| {
                            let v = match k {
                                "outcome" => {
                                    let c = match v {
                                        "verified" => Color::Mint,
                                        "failed" => Color::Coral,
                                        _ => Color::Gold,
                                    };
                                    ui::paint(Stream::Out, c, v)
                                }
                                "next" => ui::paint(Stream::Out, Color::Gold, v),
                                _ => v.to_string(),
                            };
                            (k.to_string(), v)
                        })
                        .collect();
                    let title = ui::paint(Stream::Out, Color::Lavender, "result");
                    for line in ui::card(Stream::Out, &title, &rows) {
                        println!("{line}");
                    }
                } else {
                    for line in lines {
                        println!("{line}");
                    }
                }
            }
        }
        match &report.outcome {
            lp_agent::AgentOutcome::Verified { branch } => println!("VERIFIED {branch}"),
            lp_agent::AgentOutcome::Failed { branch } => println!("FAILED {branch}"),
            lp_agent::AgentOutcome::NeedsClarification { questions } => {
                println!("QUESTIONS");
                for q in questions {
                    println!("- {q}");
                }
            }
            lp_agent::AgentOutcome::AwaitingApproval {
                branch,
                stage,
                role,
            } => {
                println!("AWAITING APPROVAL {stage} ({role}) {branch}");
            }
        }
    }

    Ok(match report.outcome {
        lp_agent::AgentOutcome::Verified { .. } => ExitCode::SUCCESS,
        lp_agent::AgentOutcome::Failed { .. } => ExitCode::from(1),
        lp_agent::AgentOutcome::NeedsClarification { .. } => ExitCode::from(3),
        lp_agent::AgentOutcome::AwaitingApproval { .. } => ExitCode::from(4),
    })
}

/// Arguments of `launchpad replay`.
#[derive(Debug)]
struct ReplayArgs {
    id: String,
    new_id: String,
    repo: PathBuf,
    workflow: Option<String>,
    worker: Option<String>,
    impl_models: Vec<String>,
    plan_model: Option<String>,
    max_attempts: Option<usize>,
}

fn run_replay(args: ReplayArgs, json: bool) -> Result<ExitCode, String> {
    // LRN
    let request_path = args
        .repo
        .join(".launchpad")
        .join("requests")
        .join(format!("{}.json", args.id));
    if !request_path.exists() {
        return Err(format!("no recorded request for {}", args.id));
    }
    let text = std::fs::read_to_string(&request_path)
        .map_err(|e| format!("cannot read {}: {e}", request_path.display()))?;
    let saved: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("invalid recorded request {}: {e}", request_path.display()))?;

    let str_field = |key: &str| -> Result<String, String> {
        saved
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("recorded request {} missing {key}", args.id))
    };
    let opt_str_field = |key: &str| -> Option<String> {
        saved
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };

    let workflow = match args.workflow {
        Some(w) => w,
        None => str_field("workflow")?,
    };

    let req = lp_surface::DoRequest {
        repo: args.repo.clone(),
        workflow,
        id: args.new_id.clone(),
        title: str_field("title")?,
        description: str_field("description")?,
        base: opt_str_field("base"),
        worker: args.worker,
        max_attempts: args.max_attempts.unwrap_or(3),
        plan_model: args.plan_model,
        impl_models: args.impl_models,
        build: opt_str_field("build"),
        test: opt_str_field("test"),
        plan_only: false,
        no_plan: false,
        allow_new_warnings: false,
        resume: false,
        scripted_replies: None,
        workflow_override: None,
    };

    let base_rev = resolve_base(&req.repo, req.base.as_deref());
    let code = match lp_surface::do_work(&req)? {
        lp_surface::DoOutcome::Planned { .. } => ExitCode::SUCCESS,
        lp_surface::DoOutcome::Ran {
            report,
            multi_stage,
            run_id,
            auto,
            cache_cleanup,
        } => {
            report_cache_cleanup(cache_cleanup.as_ref());
            print_do_ran(
                &req.repo,
                &base_rev,
                &req.id,
                &report,
                multi_stage,
                &run_id,
                auto.as_deref(),
                None,
                json,
            )?
        }
    };

    let ledger = FileLedger::open(args.repo.join(".launchpad").join("ledger.jsonl"));
    let entries = ledger.entries().map_err(|e| e.to_string())?;
    let a = entries.iter().rfind(|e| e.entry.work_item == args.id);
    let b = entries.iter().rfind(|e| e.entry.work_item == args.new_id);

    let summarize = |entry: Option<&lp_ledger::LedgerEntry>| -> (String, String, String, String) {
        let Some(e) = entry else {
            return (
                "-".to_string(),
                "-".to_string(),
                "-".to_string(),
                "-".to_string(),
            );
        };
        let wf = e.entry.work_class.as_deref().unwrap_or("-").to_string();
        let outcome = serde_json::to_value(e.entry.outcome)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| format!("{:?}", e.entry.outcome).to_lowercase());
        let evidence_path = args
            .repo
            .join(".launchpad")
            .join("evidence")
            .join(format!("{}.json", e.entry.run_id));
        let attempts = std::fs::read_to_string(&evidence_path)
            .ok()
            .and_then(|s| serde_json::from_str::<lp_ledger::EvidenceBundle>(&s).ok())
            .map(|bundle| {
                bundle
                    .actions
                    .iter()
                    .filter(|a| a.starts_with("attempt "))
                    .count()
            })
            .unwrap_or(0)
            .to_string();
        let tokens: u64 = e
            .entry
            .models
            .iter()
            .map(|m| m.input_tokens + m.output_tokens)
            .sum();
        (wf, outcome, attempts, tokens.to_string())
    };

    let (wf_a, out_a, att_a, tok_a) = summarize(a);
    let (wf_b, out_b, att_b, tok_b) = summarize(b);

    println!("| | {} | {} |", args.id, args.new_id);
    println!("|---|---|---|");
    println!("| Workflow | {wf_a} | {wf_b} |");
    println!("| Outcome | {out_a} | {out_b} |");
    println!("| Attempts | {att_a} | {att_b} |");
    println!("| Tokens | {tok_a} | {tok_b} |");

    Ok(code)
}

fn run_approve(
    repo: &std::path::Path,
    id: &str,
    stage: &str,
    principal: &str,
    profile: Option<&std::path::Path>,
) -> Result<ExitCode, String> {
    let run_path = repo
        .join(".launchpad")
        .join("runs")
        .join(format!("{id}.json"));
    let run_text = std::fs::read_to_string(&run_path)
        .map_err(|_| format!("{id} is not awaiting approval of {stage}"))?;
    let report: lp_agent::AgentReport = serde_json::from_str(&run_text)
        .map_err(|e| format!("invalid run report {}: {e}", run_path.display()))?;

    let role = match &report.outcome {
        lp_agent::AgentOutcome::AwaitingApproval {
            stage: awaiting_stage,
            role,
            ..
        } if awaiting_stage == stage => role.clone(),
        _ => return Err(format!("{id} is not awaiting approval of {stage}")),
    };

    // ORG-17: when people are defined, only an approver (or admin) approves.
    let people = lp_org::people::People::load(repo).map_err(|e| e.to_string())?;
    people
        .require(principal, "approver", None)
        .map_err(|e| e.to_string())?;

    if let Some(path) = profile {
        let prof = load_profile(path)?;
        let parsed_role = match role.as_str() {
            "admin" => Some(lp_core::Role::Admin),
            "approver" => Some(lp_core::Role::Approver),
            "viewer" => Some(lp_core::Role::Viewer),
            _ => None,
        };
        let authorized = prof.has_role(principal, lp_core::Role::Admin)
            || parsed_role.is_some_and(|r| prof.has_role(principal, r));
        if !authorized {
            return Err(format!("{principal} does not hold role {role}"));
        }
    }

    let at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("system clock error: {e}"))?
        .as_millis() as u64;

    let lp_dir = repo.join(".launchpad");
    std::fs::create_dir_all(&lp_dir)
        .map_err(|e| format!("cannot create {}: {e}", lp_dir.display()))?;
    let approvals_path = lp_dir.join("approvals.jsonl");
    let record = serde_json::json!({
        "work_item": id,
        "stage": stage,
        "role": role,
        "principal": principal,
        "at_unix_ms": at_unix_ms,
    });
    let line =
        serde_json::to_string(&record).map_err(|e| format!("cannot serialize approval: {e}"))?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&approvals_path)
        .map_err(|e| format!("cannot open {}: {e}", approvals_path.display()))?;
    writeln!(file, "{line}")
        .map_err(|e| format!("cannot write {}: {e}", approvals_path.display()))?;

    println!("approved {stage} for {id} by {principal}");
    Ok(ExitCode::SUCCESS)
}

fn run_workflows(
    repo: &std::path::Path,
    show: Option<&str>,
    json: bool,
) -> Result<ExitCode, String> {
    if let Some(name) = show {
        let workflow = lp_workflow::find(repo, name).map_err(|e| e.to_string())?;
        if json {
            print_json(&serde_json::to_value(&workflow).map_err(|e| e.to_string())?)?;
        } else {
            println!(
                "{} ({}@{}, {})",
                workflow.title,
                workflow.name,
                workflow.version,
                harness_str(workflow.harness)
            );
            println!("{}", workflow.principle);
            if let Some(source) = &workflow.source {
                println!("Source: {source}");
            }
            let styled = ui::enabled(ui::Stream::Out);
            for stage in &workflow.stages {
                if styled {
                    println!(
                        "{}{}  {}",
                        ui::paint(
                            ui::Stream::Out,
                            ui::Color::Lavender,
                            &format!("{}─", ui::dot())
                        ),
                        ui::paint(
                            ui::Stream::Out,
                            ui::Color::Lavender,
                            &format!(" {}", stage.id)
                        ),
                        ui::paint(
                            ui::Stream::Out,
                            ui::Color::Slate,
                            &format!("{} · {}", scope_str(stage.scope), check_str(stage.check))
                        )
                    );
                    println!("│  {}", stage.instruction);
                    continue;
                }
                let check_label = if stage.check == lp_workflow::StageCheck::Command {
                    if let Some(cmd) = &stage.command {
                        format!("command: {cmd}")
                    } else {
                        check_str(stage.check).to_string()
                    }
                } else {
                    check_str(stage.check).to_string()
                };
                println!(
                    "{} ({}, {}): {}",
                    stage.id,
                    scope_str(stage.scope),
                    check_label,
                    stage.instruction
                );
                if !stage.models.is_empty() {
                    println!("  models: {}", stage.models.join(", "));
                }
                if let Some(attempts) = stage.max_attempts {
                    println!("  attempts: {attempts}");
                }
                if stage.max_changed_lines.is_some() || stage.max_changed_files.is_some() {
                    let lines = stage
                        .max_changed_lines
                        .map_or_else(|| "-".to_string(), |n| n.to_string());
                    let files = stage
                        .max_changed_files
                        .map_or_else(|| "-".to_string(), |m| m.to_string());
                    println!("  budget: {lines} lines, {files} files");
                }
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let mut entries = lp_workflow::list(repo).map_err(|e| e.to_string())?;
    entries.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    if json {
        let items: Vec<serde_json::Value> = entries
            .iter()
            .map(|(w, origin)| {
                serde_json::json!({
                    "name": w.name,
                    "version": w.version,
                    "harness": harness_str(w.harness),
                    "origin": origin_str(*origin),
                    "title": w.title,
                    "principle": w.principle,
                    "source": w.source,
                    "stages": w.stages,
                })
            })
            .collect();
        print_json(&serde_json::Value::Array(items))?;
    } else {
        for (w, origin) in &entries {
            println!(
                "{} {} {} {} {}",
                w.name,
                w.version,
                harness_str(w.harness),
                origin_str(*origin),
                w.title
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Exports a workflow to another harness format, printing to stdout or writing to `--out`.
fn run_workflows_export(
    name: &str,
    to: &str,
    out: Option<&std::path::Path>,
    repo: &std::path::Path,
) -> Result<ExitCode, String> {
    // LANG-04
    let format: lp_workflow::ExportFormat = to
        .parse()
        .map_err(|e: lp_workflow::WorkflowError| e.to_string())?;
    let workflow = lp_workflow::find(repo, name).map_err(|e| e.to_string())?;
    let rendered = lp_workflow::export(&workflow, format);

    let Some(out_path) = out else {
        print!("{rendered}");
        return Ok(ExitCode::SUCCESS);
    };

    let target_path = match format {
        lp_workflow::ExportFormat::ClaudeSkill => out_path.join(name).join("SKILL.md"),
        lp_workflow::ExportFormat::CursorRules => out_path.join(format!("{name}.mdc")),
        lp_workflow::ExportFormat::AgentsMd | lp_workflow::ExportFormat::McpPrompt => {
            out_path.to_path_buf()
        }
    };

    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(&target_path, &rendered)
        .map_err(|e| format!("cannot write {}: {e}", target_path.display()))?;
    println!("wrote {}", target_path.display());
    Ok(ExitCode::SUCCESS)
}

/// Creates `.launchpad/workflows/<name>.toml` from a built-in template.
fn run_workflows_new(name: &str, from: &str, repo: &std::path::Path) -> Result<ExitCode, String> {
    // WF-05
    let rel_path = format!(".launchpad/workflows/{name}.toml");
    let out_path = repo
        .join(".launchpad")
        .join("workflows")
        .join(format!("{name}.toml"));
    if out_path.exists() {
        return Err(format!(
            "{rel_path} already exists\nnext: edit {rel_path}, then launchpad workflows lint {name}"
        ));
    }
    let toml = lp_workflow::new_workflow(name, from).map_err(|e| e.to_string())?;
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(&out_path, toml)
        .map_err(|e| format!("cannot write {}: {e}", out_path.display()))?;
    println!("{rel_path}");
    println!("next: edit {rel_path}, then launchpad workflows lint {name}");
    Ok(ExitCode::SUCCESS)
}

/// Parses and lints a workflow by name or `.toml` file path.
fn run_workflows_lint(target: &str, repo: &std::path::Path) -> Result<ExitCode, String> {
    // WF-05
    let workflow = if target.ends_with(".toml") {
        let path = std::path::Path::new(target);
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            let under_repo = repo.join(path);
            if under_repo.exists() {
                under_repo
            } else {
                path.to_path_buf()
            }
        };
        let text = std::fs::read_to_string(&resolved)
            .map_err(|e| format!("cannot read {}: {e}", resolved.display()))?;
        lp_workflow::parse_workflow(&text).map_err(|e| e.to_string())?
    } else {
        lp_workflow::find(repo, target).map_err(|e| e.to_string())?
    };
    println!(
        "ok: {} {} ({} stages)",
        workflow.name,
        workflow.version,
        workflow.stages.len()
    );
    for warning in lp_workflow::lint(&workflow) {
        println!("warning: {warning}");
    }
    if let Ok((_, notes)) = lp_workflow::governed(repo, workflow.clone()) {
        for n in notes {
            println!("policy: {n}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn format_stage_budget(stage: &lp_workflow::Stage) -> String {
    match (stage.max_changed_lines, stage.max_changed_files) {
        (Some(l), Some(f)) => format!(", budget {l} lines / {f} files"),
        (Some(l), None) => format!(", budget {l} lines"),
        (None, Some(f)) => format!(", budget {f} files"),
        (None, None) => String::new(),
    }
}

/// Runs a plan-only preview for a workflow and prints the stages it would execute.
fn run_workflows_try(name: &str, title: &str, repo: &std::path::Path) -> Result<ExitCode, String> {
    // WF-05
    let workflow = lp_workflow::find(repo, name).map_err(|e| e.to_string())?;
    let req = lp_surface::DoRequest {
        repo: repo.to_path_buf(),
        workflow: name.to_string(),
        id: "WI-0000".to_string(),
        title: title.to_string(),
        description: String::new(),
        base: None,
        worker: None,
        max_attempts: 3,
        plan_model: None,
        impl_models: Vec::new(),
        build: None,
        test: None,
        plan_only: true,
        allow_new_warnings: false,
        resume: false,
        scripted_replies: None,
        workflow_override: None,
        no_plan: false,
    };
    let outcome = lp_surface::do_work(&req)?;
    match outcome {
        lp_surface::DoOutcome::Planned { plan, .. } => {
            println!("Goal: {}", plan.intent.goal);
            for c in &plan.acceptance {
                println!("- {}: {}", c.id, c.text);
            }
            if !plan.questions.is_empty() {
                println!("QUESTIONS");
                for q in &plan.questions {
                    println!("- {q}");
                }
            }
            for (idx, stage) in workflow.stages.iter().enumerate() {
                let budget = format_stage_budget(stage);
                println!(
                    "stage {} {}: scope {}, check {}{}",
                    idx + 1,
                    stage.id,
                    scope_str(stage.scope),
                    check_str(stage.check),
                    budget
                );
            }
            println!("plan only: nothing was changed");
            Ok(if plan.questions.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(3)
            })
        }
        lp_surface::DoOutcome::Ran { .. } => {
            Err("unexpected execution in plan-only mode".to_string())
        }
    }
}

fn run_scorecard(repo: &std::path::Path, json: bool) -> Result<ExitCode, String> {
    let rows = lp_learn::scorecard(repo).map_err(|e| e.to_string())?;
    if json {
        print_json(&serde_json::to_value(&rows).map_err(|e| e.to_string())?)?;
    } else {
        print!("{}", lp_learn::scorecard_markdown(&rows));
    }
    Ok(ExitCode::SUCCESS)
}

fn run_bench_mine(
    repo: &std::path::Path,
    count: usize,
    scan: usize,
    json: bool,
) -> Result<ExitCode, String> {
    let tasks = lp_bench::mine(repo, count, scan).map_err(|e| e.to_string())?;
    lp_bench::save_tasks(repo, &tasks).map_err(|e| e.to_string())?;
    if json {
        print_json(&serde_json::to_value(&tasks).map_err(|e| e.to_string())?)?;
    } else {
        for t in &tasks {
            println!(
                "{}  {}  ({} source, {} test files)",
                t.id,
                t.title,
                t.source_files.len(),
                t.test_files.len()
            );
        }
        println!(
            "saved {} tasks to .launchpad/bench/tasks.jsonl",
            tasks.len()
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn harness_str(harness: lp_workflow::Harness) -> &'static str {
    match harness {
        lp_workflow::Harness::Light => "light",
        lp_workflow::Harness::Standard => "standard",
        lp_workflow::Harness::Strict => "strict",
    }
}

fn origin_str(origin: lp_workflow::Origin) -> &'static str {
    match origin {
        lp_workflow::Origin::Builtin => "builtin",
        lp_workflow::Origin::Repo => "repo",
        lp_workflow::Origin::Team => "team",
        lp_workflow::Origin::Org => "org",
    }
}

fn scope_str(scope: lp_workflow::StageScope) -> &'static str {
    match scope {
        lp_workflow::StageScope::Tests => "tests",
        lp_workflow::StageScope::Code => "code",
        lp_workflow::StageScope::Any => "any",
    }
}

fn check_str(check: lp_workflow::StageCheck) -> &'static str {
    match check {
        lp_workflow::StageCheck::TestsFail => "tests_fail",
        lp_workflow::StageCheck::TestsPass => "tests_pass",
        lp_workflow::StageCheck::None => "none",
        lp_workflow::StageCheck::Command => "command",
        lp_workflow::StageCheck::Approval => "approval",
    }
}

fn no_changes_detail_lines(attempt: &lp_agent::Attempt) -> Vec<String> {
    let first_line = attempt.reply.lines().next().unwrap_or("");
    let mut lines = vec![format!("  reply: {first_line}")];
    if !attempt.denied_actions.is_empty() {
        lines.push(format!("  denied: {}", attempt.denied_actions.join(", ")));
    }
    lines
}

fn print_plan(plan: &lp_plan::Plan) {
    println!("{}", plan.intent.goal);
    for c in &plan.acceptance {
        println!("- {}: {}", c.id, c.text);
    }
}

fn load_profile(path: &std::path::Path) -> Result<DeploymentProfile, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    DeploymentProfile::from_toml(&text).map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) fn print_json(value: &serde_json::Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    println!("{text}");
    Ok(())
}

fn report_cache_cleanup(cleanup: Option<&Result<u64, String>>) {
    match cleanup {
        Some(Ok(mb)) => eprintln!("cache: cleaned target/verify ({mb} MB)"),
        Some(Err(err)) => eprintln!("cache: failed to clean target/verify: {err}"),
        None => {}
    }
}

fn run_init(repo: &std::path::Path, force: bool) -> Result<ExitCode, String> {
    let lp_dir = repo.join(".launchpad");
    let config_path = lp_dir.join("config.toml");
    if config_path.exists() && !force {
        return Err(".launchpad/config.toml already exists (use --force)".to_string());
    }

    let scan = lp_repo::scan(repo).map_err(|e| e.to_string())?;
    let build = scan.commands.build.first().cloned();
    let test = scan.commands.test.first().cloned();
    let lint = detect_lint_command(repo);
    let base = detect_current_branch(repo);

    std::fs::create_dir_all(&lp_dir)
        .map_err(|e| format!("cannot create {}: {e}", lp_dir.display()))?;

    let mut content = String::from("# Written by launchpad init. Edit freely.\n");
    let mut entries: Vec<(&str, String)> = Vec::new();
    if let Some(v) = build {
        entries.push(("build", v));
    }
    if let Some(v) = test {
        entries.push(("test", v));
    }
    if let Some(v) = lint {
        entries.push(("lint", v));
    }
    entries.push(("base", base));
    entries.push(("verify_cache", "1024".to_string()));

    for (k, v) in &entries {
        content.push_str(&format!("{k} = \"{v}\"\n"));
    }

    std::fs::write(&config_path, &content)
        .map_err(|e| format!("cannot write {}: {e}", config_path.display()))?;

    println!("wrote .launchpad/config.toml");
    for (k, v) in &entries {
        println!("  {k}: {v}");
    }
    println!("next: launchpad do \"<what you want done>\"");
    Ok(ExitCode::SUCCESS)
}

fn detect_current_branch(repo: &std::path::Path) -> String {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(["symbolic-ref", "--short", "HEAD"]);
    if let Ok(abs) = std::path::absolute(repo)
        && let Some(parent) = abs.parent()
    {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if branch.is_empty() {
                "main".to_string()
            } else {
                branch
            }
        }
        _ => "main".to_string(),
    }
}

fn detect_lint_command(repo: &std::path::Path) -> Option<String> {
    if repo.join("Cargo.toml").is_file() {
        return Some("cargo clippy --workspace -- -D warnings".to_string());
    }
    if repo.join("package.json").is_file()
        && let Ok(text) = std::fs::read_to_string(repo.join("package.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
        && val
            .get("scripts")
            .and_then(|v| v.as_object())
            .is_some_and(|s| s.contains_key("lint"))
    {
        return Some("npm run lint".to_string());
    }
    if repo.join("go.mod").is_file() {
        return Some("go vet ./...".to_string());
    }
    None
}

/// UX-08: map an error message to its single actionable `next: ` hint line.
fn next_step_for_error(message: &str) -> Option<String> {
    let lower = message.to_ascii_lowercase();

    if lower.contains("not a git repository") {
        return Some(
            "next: run Launchpad inside a git repository (git init), or pass --repo <path>"
                .to_string(),
        );
    }

    if lower.contains("unknown revision")
        || lower.contains("invalid reference")
        || lower.contains("not a valid object name")
        || lower.contains("bad revision")
    {
        return Some(
            "next: pass --base <branch>, or set base in .launchpad/config.toml (launchpad init)"
                .to_string(),
        );
    }

    if lower.contains("workflow") && (lower.contains("not found") || lower.contains("unknown")) {
        return Some("next: launchpad workflows (lists the workflows you can use)".to_string());
    }

    if lower.contains("unknown worker") {
        return Some("next: choose --worker agy or --worker claude".to_string());
    }

    if lower.contains("spawn") || lower.contains("cannot start") {
        if lower.contains("agy") {
            return Some(
                "next: install the agy command line tool, or choose another with --worker"
                    .to_string(),
            );
        }
        if lower.contains("claude") {
            return Some(
                "next: install the claude command line tool, or choose another with --worker"
                    .to_string(),
            );
        }
    }

    if lower.contains("no test command") {
        return Some("next: pass --test \"<command>\", or run launchpad init".to_string());
    }

    if lower.contains("config.toml")
        || (lower.contains("config") && (lower.contains("invalid") || lower.contains("parse")))
    {
        return Some(
            "next: fix .launchpad/config.toml, or recreate it with launchpad init --force"
                .to_string(),
        );
    }

    let has_launchpad_cmd = lower.match_indices("launchpad ").any(|(idx, _)| {
        lower[idx + "launchpad ".len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
    });
    if has_launchpad_cmd && (lower.contains("next:") || lower.contains("try: launchpad ")) {
        return None;
    }

    Some("next: run the command again with --json for details, or see launchpad --help".to_string())
}

fn main() -> ExitCode {
    // The command tree and the work it does need more stack than Windows gives the main
    // thread (1 MiB) in debug builds; run on a thread with room to spare.
    std::thread::Builder::new()
        .name("launchpad".into())
        .stack_size(64 * 1024 * 1024)
        .spawn(real_main)
        .map(|h| h.join().unwrap_or(ExitCode::from(101)))
        .unwrap_or_else(|_| real_main())
}

fn real_main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(message) => {
            use ui::{Color, Stream};
            if ui::enabled(Stream::Err) {
                eprintln!(
                    "{} {message}",
                    ui::paint(
                        Stream::Err,
                        Color::Coral,
                        &format!("{} error:", ui::cross())
                    )
                );
                if let Some(next) = next_step_for_error(&message) {
                    eprintln!("{}", ui::paint(Stream::Err, Color::Gold, &next));
                }
            } else {
                eprintln!("error: {message}");
                if let Some(next) = next_step_for_error(&message) {
                    eprintln!("{next}");
                }
            }
            ExitCode::from(2)
        }
    }
}

fn run_postmortem(repo: &std::path::Path, run_id: &str, json: bool) -> Result<ExitCode, String> {
    let markdown = lp_learn::postmortem(repo, run_id).map_err(|e| e.to_string())?;
    if json {
        print_json(&serde_json::json!({ "markdown": markdown }))?;
    } else {
        print!("{markdown}");
    }
    Ok(ExitCode::SUCCESS)
}

fn run_lessons(repo: &std::path::Path, write: bool, json: bool) -> Result<ExitCode, String> {
    let lessons = lp_learn::lessons(repo).map_err(|e| e.to_string())?;
    let ledger_path = repo.join(".launchpad").join("ledger.jsonl");
    let runs = if ledger_path.exists() {
        FileLedger::open(&ledger_path)
            .entries()
            .map(|e| e.len())
            .unwrap_or(0)
    } else {
        0
    };
    let markdown = lp_learn::lessons_markdown(&lessons, runs);
    if write {
        let lp_dir = repo.join(".launchpad");
        std::fs::create_dir_all(&lp_dir)
            .map_err(|e| format!("cannot create {}: {e}", lp_dir.display()))?;
        let lessons_path = lp_dir.join("lessons.md");
        std::fs::write(&lessons_path, &markdown)
            .map_err(|e| format!("cannot write {}: {e}", lessons_path.display()))?;
    }
    if json {
        print_json(&serde_json::json!({ "lessons": lessons, "markdown": markdown }))?;
    } else {
        print!("{markdown}");
    }
    Ok(ExitCode::SUCCESS)
}

fn run_classes(repo: &std::path::Path, json: bool) -> Result<ExitCode, String> {
    let surface = lp_surface::Surface::new(repo, false);
    let value = surface
        .call("learn.classes", &serde_json::json!({}))
        .map_err(|e| e.to_string())?;
    if json {
        print_json(&value)?;
        return Ok(ExitCode::SUCCESS);
    }

    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    if let Some(history) = value.get("history").and_then(serde_json::Value::as_array) {
        for item in history {
            if let (Some(class), Some(count)) = (
                item.get("class").and_then(serde_json::Value::as_str),
                item.get("count").and_then(serde_json::Value::as_u64),
            ) {
                counts.insert(class.to_string(), count as usize);
            }
        }
    }

    println!("| Class | Commits | Recommended workflow | Why |");
    println!("| --- | --- | --- | --- |");
    if let Some(recs) = value
        .get("recommendations")
        .and_then(serde_json::Value::as_array)
    {
        for rec in recs {
            let class = rec
                .get("class")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            let workflow = rec
                .get("workflow")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("change");
            let reason = rec
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let commits = counts.get(class).copied().unwrap_or(0);
            println!("| {class} | {commits} | {workflow} | {reason} |");
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn parse_scripted_replies(text: &str) -> Result<Vec<lp_model::ScriptedReply>, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("invalid scripted replies: {e}"))?;
    let entries = value
        .as_array()
        .ok_or_else(|| "invalid scripted replies: expected JSON array".to_string())?;
    let mut replies = Vec::with_capacity(entries.len());
    for entry in entries {
        let reply_text = entry
            .get("text")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "invalid scripted replies: missing string field `text`".to_string())?
            .to_string();
        let mut writes = Vec::new();
        if let Some(raw_writes) = entry.get("writes") {
            let pairs = raw_writes
                .as_array()
                .ok_or_else(|| "invalid scripted replies: `writes` must be an array".to_string())?;
            for pair in pairs {
                let pair_arr = pair.as_array().ok_or_else(|| {
                    "invalid scripted replies: write entry must be [path, content]".to_string()
                })?;
                let [path, content] = pair_arr.as_slice() else {
                    return Err(
                        "invalid scripted replies: write entry must be [path, content]".to_string(),
                    );
                };
                let path = path
                    .as_str()
                    .ok_or_else(|| {
                        "invalid scripted replies: write path must be string".to_string()
                    })?
                    .to_string();
                let content = content
                    .as_str()
                    .ok_or_else(|| {
                        "invalid scripted replies: write content must be string".to_string()
                    })?
                    .to_string();
                writes.push((path, content));
            }
        }
        replies.push(lp_model::ScriptedReply {
            text: reply_text,
            writes,
        });
    }
    Ok(replies)
}

fn usage_tokens(usage: &lp_model::Usage) -> u64 {
    usage.input_tokens + usage.output_tokens + usage.thinking_tokens
}

fn run_bench_validate(
    repo: &std::path::Path,
    grade: &str,
    setup: Option<&str>,
) -> Result<ExitCode, String> {
    let tasks = lp_bench::load_tasks(repo).map_err(|e| e.to_string())?;
    let checked = lp_bench::validate(repo, &tasks, grade, setup).map_err(|e| e.to_string())?;
    let dir = repo.join(".launchpad").join("bench");
    let _ = std::fs::copy(dir.join("tasks.jsonl"), dir.join("tasks.all.jsonl"));
    let mut kept = Vec::new();
    for v in &checked {
        match &v.verdict {
            lp_bench::Verdict::Valid => {
                println!("valid   {}  {}", v.task.id, v.task.title);
                kept.push(v.task.clone());
            }
            other => {
                let reason = match other {
                    lp_bench::Verdict::PassesBefore => {
                        "tests already pass before the change".to_string()
                    }
                    lp_bench::Verdict::FailsAfter => {
                        "tests fail even with the real change".to_string()
                    }
                    lp_bench::Verdict::Error(e) => format!("error: {e}"),
                    lp_bench::Verdict::Valid => unreachable!(),
                };
                println!("invalid {}  {}: {reason}", v.task.id, v.task.title);
            }
        }
    }
    lp_bench::save_tasks(repo, &kept).map_err(|e| e.to_string())?;
    println!("kept {} of {} tasks", kept.len(), checked.len());
    Ok(ExitCode::SUCCESS)
}

fn run_bench_edit_call(
    ws: &std::path::Path,
    prompt: &str,
    worker: Option<&str>,
    model: Option<&str>,
) -> Result<u64, String> {
    let repo_cfg = lp_surface::RepoConfig::load(ws)?;
    let worker = worker.or(repo_cfg.worker.as_deref()).unwrap_or("agy");
    let model = model.unwrap_or(match worker {
        "claude" => "haiku",
        _ => "gemini-4-hydrogen-low",
    });
    let gateway: Box<dyn lp_model::ModelGateway> = if let Ok(path) =
        std::env::var("LAUNCHPAD_SCRIPTED_REPLIES")
        && !path.is_empty()
    {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
        let replies = parse_scripted_replies(&text)?;
        Box::new(lp_model::ScriptedGateway::new(replies))
    } else {
        lp_model::gateway_for(worker).map_err(|e| e.to_string())?
    };
    let req = lp_model::ModelRequest {
        stage: lp_model::Stage::Implement,
        model: model.to_string(),
        prompt: prompt.to_string(),
        mode: lp_model::Mode::Edit,
        workdir: Some(ws.to_path_buf()),
        timeout_s: 300,
    };
    let resp = gateway.complete(&req).map_err(|e| e.to_string())?;
    Ok(usage_tokens(&resp.usage))
}

#[allow(clippy::too_many_arguments)]
fn run_bench_run(
    arm: BenchArm,
    grade: &str,
    repo: &std::path::Path,
    skill: Option<&std::path::Path>,
    limit: Option<usize>,
    worker: Option<&str>,
    max_attempts: Option<usize>,
    setup: Option<&str>,
    model: Option<&str>,
) -> Result<ExitCode, String> {
    let mut tasks = lp_bench::load_tasks(repo).map_err(|e| e.to_string())?;
    if let Some(n) = limit {
        tasks.truncate(n);
    }

    let mut valid_count = 0usize;
    let mut resolved_count = 0usize;

    for task in tasks {
        let grade_cmd = lp_bench::expand_placeholders(grade, &task);
        let setup_cmd = setup.map(|s| lp_bench::expand_placeholders(s, &task));
        let run_setup = |ws: &std::path::Path| -> Result<(), String> {
            if let Some(s) = &setup_cmd
                && !lp_bench::run_command(ws, s).map_err(|e| e.to_string())?
            {
                return Err(format!("setup failed in {}: {s}", ws.display()));
            }
            Ok(())
        };
        let check_ws = lp_bench::prepare(repo, &task).map_err(|e| e.to_string())?;
        let checked = (|| -> Result<bool, String> {
            run_setup(&check_ws)?;
            lp_bench::overlay_tests(&check_ws, &task).map_err(|e| e.to_string())?;
            lp_bench::run_command(&check_ws, &grade_cmd).map_err(|e| e.to_string())
        })();
        let _ = lp_bench::cleanup(repo, &check_ws);
        let passed_at_parent = checked?;

        if passed_at_parent {
            let result = lp_bench::BenchResult {
                task: task.id.clone(),
                arm: arm.as_str().to_string(),
                valid: false,
                resolved: false,
                tokens: 0,
                seconds: 0.0,
                files_touched: Vec::new(),
                human_files: task.source_files.clone(),
                overlap: 0.0,
            };
            lp_bench::append_result(repo, &result).map_err(|e| e.to_string())?;
            println!("{} {}: not discriminating", task.id, arm.as_str());
            continue;
        }

        let ws = lp_bench::prepare(repo, &task).map_err(|e| e.to_string())?;
        run_setup(&ws)?;
        let start = std::time::Instant::now();

        let tokens = match arm {
            BenchArm::Bare | BenchArm::Skill => {
                let mut prompt = format!(
                    "{}\n\n{}\n\nMake this change in the repository.",
                    task.title, task.description
                );
                if arm == BenchArm::Skill {
                    let skill_path =
                        skill.ok_or_else(|| "--skill is required for skill arm".to_string())?;
                    let skill_text = std::fs::read_to_string(skill_path)
                        .map_err(|e| format!("cannot read {}: {e}", skill_path.display()))?;
                    prompt.push_str("\n\nFollow these guidelines:\n");
                    prompt.push_str(&skill_text);
                }
                run_bench_edit_call(&ws, &prompt, worker, model)?
            }
            BenchArm::Launchpad | BenchArm::LaunchpadSkill => {
                let (workflow_override, scripted_replies) = if arm == BenchArm::LaunchpadSkill {
                    let skill_path = skill
                        .ok_or_else(|| "--skill is required for launchpad-skill arm".to_string())?;
                    let skill_text = std::fs::read_to_string(skill_path)
                        .map_err(|e| format!("cannot read {}: {e}", skill_path.display()))?;
                    let source = skill_path.display().to_string();
                    let (imported, remaining) =
                        lp_surface::import_skill_for_repo(&skill_text, &source, &ws, worker, None)?;
                    (Some(imported.workflow), remaining)
                } else {
                    (None, None)
                };
                let req = lp_surface::DoRequest {
                    repo: ws.clone(),
                    workflow: "change".to_string(),
                    id: task.id.clone(),
                    title: task.title.clone(),
                    description: task.description.clone(),
                    base: Some(task.parent.clone()),
                    worker: worker.map(str::to_string),
                    max_attempts: max_attempts.unwrap_or(3),
                    plan_model: model.map(str::to_string),
                    impl_models: model.map(|m| vec![m.to_string()]).unwrap_or_default(),
                    build: None,
                    test: None,
                    plan_only: false,
                    no_plan: false,
                    allow_new_warnings: false,
                    resume: false,
                    scripted_replies,
                    workflow_override,
                };
                let outcome = lp_surface::do_work(&req)?;
                let branch = format!("lp/{}", task.id);
                let _ = std::process::Command::new("git")
                    .arg("-C")
                    .arg(&ws)
                    .args(["merge", "-q", "--ff-only", &branch])
                    .status();
                match outcome {
                    lp_surface::DoOutcome::Ran { report, .. } => {
                        let plan_tokens: u64 = report.plan_usage.iter().map(usage_tokens).sum();
                        let attempt_tokens: u64 =
                            report.attempts.iter().map(|a| usage_tokens(&a.usage)).sum();
                        plan_tokens + attempt_tokens
                    }
                    lp_surface::DoOutcome::Planned { .. } => 0,
                }
            }
        };

        let seconds = start.elapsed().as_secs_f64();
        lp_bench::overlay_tests(&ws, &task).map_err(|e| e.to_string())?;
        run_setup(&ws)?;
        let resolved = lp_bench::run_command(&ws, &grade_cmd).map_err(|e| e.to_string())?;

        let test_set: std::collections::HashSet<&str> =
            task.test_files.iter().map(String::as_str).collect();
        let files_touched: Vec<String> = lp_bench::changed_files(&ws, &task.parent)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|f| {
                !test_set.contains(f.as_str()) && !f.starts_with(".launchpad/") && f != ".launchpad"
            })
            .collect();
        let overlap = lp_bench::overlap(&files_touched, &task.source_files);

        let result = lp_bench::BenchResult {
            task: task.id.clone(),
            arm: arm.as_str().to_string(),
            valid: true,
            resolved,
            tokens,
            seconds,
            files_touched,
            human_files: task.source_files.clone(),
            overlap,
        };
        lp_bench::append_result(repo, &result).map_err(|e| e.to_string())?;
        let _ = lp_bench::cleanup(repo, &ws);

        valid_count += 1;
        if resolved {
            resolved_count += 1;
        }
        println!(
            "{} {}: {}",
            task.id,
            arm.as_str(),
            if resolved { "resolved" } else { "not resolved" }
        );
    }

    println!(
        "{}: {}/{} resolved",
        arm.as_str(),
        resolved_count,
        valid_count
    );
    Ok(ExitCode::SUCCESS)
}

fn run_bench_report(repo: &std::path::Path) -> Result<ExitCode, String> {
    let results = lp_bench::load_results(repo).map_err(|e| e.to_string())?;
    print!("{}", lp_bench::report_markdown(&results));
    Ok(ExitCode::SUCCESS)
}

fn run_insights(
    repos: Vec<PathBuf>,
    days: u32,
    names: bool,
    open: bool,
    out: Option<PathBuf>,
    propose: bool,
    json: bool,
) -> Result<ExitCode, String> {
    let repos = if repos.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        repos
    };
    let opts = lp_insights::Options {
        days,
        names,
        declared_teams: if repos.len() == 1 {
            orgmodel::declared_teams(&repos[0])
        } else {
            Vec::new()
        },
        ..lp_insights::Options::default()
    };
    eprintln!(
        "reading {} repositor{} ({} days of history)…",
        repos.len(),
        if repos.len() == 1 { "y" } else { "ies" },
        days
    );
    let ins = if repos.len() == 1 {
        lp_insights::analyze_cached(&repos[0], &opts)
    } else {
        lp_insights::analyze(&repos, &opts)
    }
    .map_err(|e| e.to_string())?;
    let dir = out.unwrap_or_else(|| repos[0].join(".launchpad").join("insights"));
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let vocab = lp_workflow::Vocabulary::load(&repos[0]).unwrap_or_default();
    std::fs::write(
        dir.join("insights.md"),
        vocab.render(&lp_insights::insights_markdown(&ins)),
    )
    .map_err(|e| e.to_string())?;
    let value = serde_json::to_value(&ins).map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join("insights.json"),
        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut proposed_files = Vec::new();
    if propose {
        let pdir = repos[0]
            .join(".launchpad")
            .join("proposed")
            .join("workflows");
        std::fs::create_dir_all(&pdir)
            .map_err(|e| format!("cannot create {}: {e}", pdir.display()))?;
        for (file, text) in lp_insights::propose_workflows(&ins) {
            std::fs::write(pdir.join(&file), text).map_err(|e| e.to_string())?;
            proposed_files.push(file);
        }
    }
    if json {
        print_json(&value)?;
        return Ok(ExitCode::SUCCESS);
    }
    let stems: Vec<String> = lp_insights::propose_workflows(&ins)
        .into_iter()
        .map(|(f, _)| f)
        .collect();
    print_insights_summary(
        &ins,
        &lp_insights::findings(&ins, &stems),
        &dir.join("insights.md"),
    );
    if !proposed_files.is_empty() {
        println!();
        println!("  proposed workflows (edit them, then accept):");
        for f in &proposed_files {
            println!("    .launchpad/proposed/workflows/{f}");
        }
        println!("  next: launchpad studio  (read them), then launchpad workflows accept --all");
    }
    if open {
        return tui::run(&repos[0], tui::View::Overview);
    }
    Ok(ExitCode::SUCCESS)
}

fn print_insights_summary(
    ins: &lp_insights::Insights,
    findings: &[lp_insights::Finding],
    report: &std::path::Path,
) {
    use std::io::IsTerminal as _;
    let color = std::io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("LAUNCHPAD_COLOR")
            .map(|v| v != "never")
            .unwrap_or(true)
        || std::env::var("LAUNCHPAD_COLOR").is_ok_and(|v| v == "always");
    let paint = |code: &str, t: &str| {
        if color {
            format!("\x1b[{code}m{t}\x1b[0m")
        } else {
            t.to_string()
        }
    };
    let lav = |t: &str| paint("38;2;185;166;255", t);
    let gold = |t: &str| paint("38;2;232;196;104;1", t);
    let mint = |t: &str| paint("38;2;126;226;184", t);
    let coral = |t: &str| paint("38;2;255;122;122", t);
    let dim = |t: &str| paint("38;2;138;143;163", t);
    let bold = |t: &str| paint("1", t);
    let s = &ins.summary;
    println!();
    println!(
        "  {}  {}",
        lav("◆ launchpad insights"),
        dim(&s.repos.join(" + "))
    );
    println!(
        "  {}",
        dim(&format!(
            "{} commits · {} people · {} areas · {} days",
            s.human_commits, s.contributors, s.areas, s.days
        ))
    );
    println!();
    println!(
        "  {}  of work agents could take on (≈ {:.1} engineers)",
        gold(&format!("{:.0} h/month", ins.capacity_hours_per_month)),
        ins.capacity_engineers
    );
    println!(
        "  {} with tests   {} reworked in 2 weeks   {} teams",
        bold(&format!("{:.0}%", s.with_tests_share * 100.0)),
        bold(&format!("{:.0}%", s.rework_share * 100.0)),
        bold(&ins.teams.len().to_string())
    );
    if !findings.is_empty() {
        println!();
        println!("  {}", lav("WHAT IS TRUE HERE"));
        for f in findings {
            let mark = match f.confidence.as_str() {
                "strong" => mint("●"),
                "moderate" => paint("38;2;217;164;65", "●"),
                _ => dim("○"),
            };
            println!("  {mark} {}  {}", bold(&f.number), f.claim);
            let ev = if f.evidence.is_empty() {
                String::new()
            } else {
                format!(" · {} commits: {}", f.evidence.len(), f.evidence.join(" "))
            };
            println!(
                "    {}",
                dim(&format!(
                    "{} · act on it: workflow {}{ev}",
                    f.confidence, f.workflow
                ))
            );
        }
    }
    println!();
    println!("  {}", lav("THE PLAN"));
    for (n, st) in ins.plan.iter().enumerate() {
        let hrs = st
            .hours_per_month
            .map(|h| gold(&format!("  ≈ {h:.0} h/mo")))
            .unwrap_or_default();
        println!(
            "  {} {}{}",
            lav(&format!("{}.", n + 1)),
            bold(&st.title),
            hrs
        );
        if let Some(c) = &st.command {
            println!("     {}", dim(c));
        }
    }
    println!();
    println!("  {}", lav("AGENT READINESS"));
    for a in ins.areas.iter().take(8) {
        let mark = match a.verdict.as_str() {
            "ready" => mint("● ready            "),
            "needs tests first" => paint("38;2;242;166;90", "● needs tests first"),
            _ => coral("● handle with care "),
        };
        println!(
            "  {mark}  {:<28} {}",
            a.name,
            dim(&format!("{} changes", a.commits))
        );
    }
    println!();
    println!("  {} {}", dim("report:"), report.display());
    println!("  {} launchpad insights --open", dim("next:"));
}

fn run_workflows_accept(
    names: &[String],
    all: bool,
    force: bool,
    repo: &std::path::Path,
) -> Result<ExitCode, String> {
    let pdir = repo.join(".launchpad").join("proposed").join("workflows");
    let mut chosen: Vec<String> = names.to_vec();
    if all {
        let rd = std::fs::read_dir(&pdir).map_err(|e| {
            format!(
                "no proposed workflows in {}: {e}\nnext: launchpad insights --propose",
                pdir.display()
            )
        })?;
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if let Some(stem) = n.strip_suffix(".toml") {
                chosen.push(stem.to_string());
            }
        }
        chosen.sort();
        chosen.dedup();
    }
    if chosen.is_empty() {
        return Err(
            "name the workflows to accept, or use --all\nnext: launchpad workflows accept --all"
                .into(),
        );
    }
    let dest = repo.join(".launchpad").join("workflows");
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    for name in &chosen {
        let src = pdir.join(format!("{name}.toml"));
        let text = std::fs::read_to_string(&src)
            .map_err(|e| format!("cannot read {}: {e}", src.display()))?;
        let wf = lp_workflow::parse_workflow(&text).map_err(|e| {
            format!(
                "{}: {e}\nnext: fix it in launchpad studio or by hand",
                src.display()
            )
        })?;
        let target = dest.join(format!("{}.toml", wf.name));
        if target.exists() && !force {
            return Err(format!(
                "{} already exists\nnext: launchpad workflows accept {name} --force",
                target.display()
            ));
        }
        std::fs::write(&target, &text).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&src);
        println!(
            "accepted {} -> .launchpad/workflows/{}.toml",
            wf.name, wf.name
        );
    }
    println!("next: launchpad do \"<task>\" --workflow {}", chosen[0]);
    Ok(ExitCode::SUCCESS)
}

fn load_workflow_ref(r: &str, repo: &std::path::Path) -> Result<lp_workflow::Workflow, String> {
    if r.ends_with(".toml") {
        let text = std::fs::read_to_string(r).map_err(|e| format!("cannot read {r}: {e}"))?;
        lp_workflow::parse_workflow(&text).map_err(|e| format!("{r}: {e}"))
    } else {
        lp_workflow::find(repo, r).map_err(|e| e.to_string())
    }
}

fn run_workflows_diff(a: &str, b: &str, repo: &std::path::Path) -> Result<ExitCode, String> {
    let wa = load_workflow_ref(a, repo)?;
    let wb = load_workflow_ref(b, repo)?;
    println!("{}", lp_workflow::sentence(&wa));
    println!("{}", lp_workflow::sentence(&wb));
    let changes = lp_workflow::describe::diff(&wa, &wb);
    if changes.is_empty() {
        println!("no difference in what is enforced");
    } else {
        println!();
        for c in changes {
            println!("- {c}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn run_parallel_plan(
    repo: &std::path::Path,
    items: &[PathBuf],
    max_parallel: usize,
    no_quota: bool,
    json: bool,
) -> Result<ExitCode, String> {
    if items.is_empty() {
        return Err(
            "name the work items to plan\nnext: launchpad parallel plan tasks/WI-*.md".into(),
        );
    }
    let work = lp_parallel::items_from_files(items).map_err(|e| e.to_string())?;
    let pools = if no_quota {
        Vec::new()
    } else {
        lp_parallel::pools()
    };
    let plan = lp_parallel::plan(repo, &work, max_parallel, pools).map_err(|e| e.to_string())?;
    if json {
        print_json(&serde_json::to_value(&plan).map_err(|e| e.to_string())?)?;
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "{} items · at most {} at once",
        work.len(),
        plan.max_parallel
    );
    for p in &plan.pools {
        if let Some(r) = p.remaining_percent {
            println!("quota: {} ({}) {}% left", p.name, p.window, r);
        }
    }
    println!();
    for (i, w) in plan.waves.iter().enumerate() {
        println!("wave {}: {}", i + 1, w.join("  "));
    }
    if !plan.pairs.is_empty() {
        println!();
        println!("kept apart:");
        for p in &plan.pairs {
            let risk = match p.risk {
                lp_parallel::Risk::High => "high",
                lp_parallel::Risk::Medium => "medium",
                lp_parallel::Risk::Low => "low",
            };
            println!("  {} × {}  {}  {}", p.a, p.b, risk, p.shared.join(", "));
        }
    }
    if !plan.advice.is_empty() {
        println!();
        for a in &plan.advice {
            println!("- {a}");
        }
    }
    println!();
    println!("next: run wave 1, merge it, then the next wave");
    Ok(ExitCode::SUCCESS)
}

fn run_adopt(repo: &std::path::Path, max_commits: usize, json: bool) -> Result<ExitCode, String> {
    let practice =
        lp_learn::adopt::observe_practice(repo, max_commits).map_err(|e| e.to_string())?;
    let prop = lp_learn::adopt::propose(&practice);
    let pdir = repo.join(".launchpad").join("proposed");
    let wdir = pdir.join("workflows");
    std::fs::create_dir_all(&wdir).map_err(|e| format!("cannot create {}: {e}", wdir.display()))?;
    std::fs::write(pdir.join("config.toml"), &prop.config_toml).map_err(|e| e.to_string())?;
    for (f, text) in &prop.workflows {
        std::fs::write(wdir.join(f), text).map_err(|e| e.to_string())?;
    }
    // The same history engine as `launchpad insights`: its evidence-backed workflows join the
    // proposal, so the X-ray and the setup always agree.
    let mut from_history: Vec<String> = Vec::new();
    let mut history_note: Option<String> = None;
    let opts = lp_insights::Options {
        days: 365,
        max_commits,
        declared_teams: orgmodel::declared_teams(repo),
        ..lp_insights::Options::default()
    };
    match lp_insights::analyze(&[repo.to_path_buf()], &opts) {
        Ok(ins) => {
            for (f, text) in lp_insights::propose_workflows(&ins) {
                let path = wdir.join(&f);
                if prop.workflows.iter().any(|(g, _)| g == &f) || path.exists() {
                    continue;
                }
                std::fs::write(&path, text).map_err(|e| e.to_string())?;
                from_history.push(f);
            }
            if let Some(h) = ins
                .habits
                .iter()
                .find(|h| h.helps && h.confidence != "thin")
            {
                history_note = Some(h.statement.clone());
            }
        }
        Err(e) => history_note = Some(format!("history not read: {e}")),
    }
    let mut md = lp_learn::adopt::adoption_markdown(&practice, &prop);
    if !from_history.is_empty() || history_note.is_some() {
        md.push_str("\n## From the history engine\n\n");
        for f in &from_history {
            md.push_str(&format!(
                "- proposed `{f}` (its principle cites the evidence)\n"
            ));
        }
        if let Some(n) = &history_note {
            md.push_str(&format!("- {n}\n"));
        }
    }
    std::fs::write(repo.join(".launchpad").join("adoption.md"), &md).map_err(|e| e.to_string())?;
    if json {
        print_json(&serde_json::json!({
            "practice": practice,
            "proposal": prop,
            "from_history": from_history,
            "history_note": history_note,
        }))?;
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "read {} commits · {:.0}% conventional titles · CI: {}",
        practice.commits_read,
        practice.conventional_share * 100.0,
        if practice.ci_files.is_empty() {
            "none found".to_string()
        } else {
            practice.ci_files.join(", ")
        }
    );
    for (k, c) in &practice.classes {
        println!(
            "  {k:<9} {:>4} commits · {:>3.0}% with tests · median {} lines",
            c.commits,
            c.test_share * 100.0,
            c.p50_lines
        );
    }
    println!();
    println!("proposed (harness {}):", prop.harness);
    println!("  .launchpad/proposed/config.toml");
    for (f, _) in &prop.workflows {
        println!("  .launchpad/proposed/workflows/{f}");
    }
    for f in &from_history {
        println!("  .launchpad/proposed/workflows/{f}  (from history)");
    }
    for r in &prop.reasons {
        println!("  - {r}");
    }
    if let Some(n) = &history_note {
        println!("  - {n}");
    }
    println!("report: .launchpad/adoption.md");
    println!("next: edit .launchpad/proposed/, then launchpad adopt --accept");
    Ok(ExitCode::SUCCESS)
}

fn run_adopt_accept(repo: &std::path::Path, force: bool) -> Result<ExitCode, String> {
    let pdir = repo.join(".launchpad").join("proposed");
    let lp_dir = repo.join(".launchpad");
    let mut moves: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
    let cfg = pdir.join("config.toml");
    if cfg.is_file() {
        moves.push((cfg, lp_dir.join("config.toml")));
    }
    if let Ok(rd) = std::fs::read_dir(pdir.join("workflows")) {
        for e in rd.flatten() {
            let n = e.file_name();
            moves.push((e.path(), lp_dir.join("workflows").join(n)));
        }
    }
    if moves.is_empty() {
        return Err("nothing proposed yet\nnext: launchpad adopt".into());
    }
    if !force {
        if let Some((_, dst)) = moves.iter().find(|(_, d)| d.exists()) {
            return Err(format!(
                "{} already exists; nothing was moved\nnext: compare it with the proposal, then launchpad adopt --accept --force",
                dst.display()
            ));
        }
    }
    std::fs::create_dir_all(lp_dir.join("workflows")).map_err(|e| e.to_string())?;
    for (src, dst) in &moves {
        std::fs::copy(src, dst).map_err(|e| format!("cannot write {}: {e}", dst.display()))?;
        let _ = std::fs::remove_file(src);
        println!(
            "accepted {}",
            dst.strip_prefix(repo).unwrap_or(dst).display()
        );
    }
    println!("next: launchpad do \"<task>\"");
    Ok(ExitCode::SUCCESS)
}

fn on_path(program: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    let exts: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd", ".bat", ".ps1"]
    } else {
        &[""]
    };
    std::env::split_paths(&paths).any(|d| {
        exts.iter()
            .any(|e| d.join(format!("{program}{e}")).is_file())
    })
}

fn run_doctor(repo: &std::path::Path, json: bool) -> Result<ExitCode, String> {
    let mut checks: Vec<(bool, bool, String, String)> = Vec::new(); // (ok, required, what, fix)
    let git_ok = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    checks.push((
        git_ok,
        true,
        "git repository".into(),
        "run launchpad inside a git repository (git init)".into(),
    ));
    let cfg_path = repo.join(".launchpad").join("config.toml");
    let cfg = lp_surface::RepoConfig::load(repo);
    checks.push((
        cfg_path.is_file(),
        false,
        ".launchpad/config.toml".into(),
        "launchpad init (or launchpad adopt)".into(),
    ));
    if let Err(e) = &cfg {
        checks.push((
            false,
            true,
            format!("config is valid ({e})"),
            "fix .launchpad/config.toml".into(),
        ));
    }
    let cfg = cfg.unwrap_or_default();
    for (name, cmd) in [("build", cfg.build.clone()), ("test", cfg.test.clone())] {
        match cmd {
            Some(c) => {
                let prog = c.split_whitespace().next().unwrap_or("").to_string();
                checks.push((
                    on_path(&prog),
                    name == "test",
                    format!("{name} command `{c}` ({prog} on PATH)"),
                    format!("install {prog} or change `{name}` in .launchpad/config.toml"),
                ));
            }
            None => checks.push((
                false,
                false,
                format!("{name} command"),
                format!("set `{name}` in .launchpad/config.toml (launchpad init detects it)"),
            )),
        }
    }
    let agy = on_path("agy");
    let claude = on_path("claude");
    checks.push((
        agy || claude,
        true,
        format!(
            "a worker (agy: {}, claude: {})",
            if agy { "yes" } else { "no" },
            if claude { "yes" } else { "no" }
        ),
        "install the Antigravity CLI (agy) or Claude Code (claude)".into(),
    ));
    let models = cfg.models.clone().unwrap_or_default();
    checks.push((
        true,
        false,
        format!(
            "models: {}",
            if models.is_empty() {
                "worker defaults".to_string()
            } else {
                models.join(" → ")
            }
        ),
        String::new(),
    ));
    let mcp: Vec<&str> = [
        ".mcp.json",
        ".cursor/mcp.json",
        ".vscode/mcp.json",
        "opencode.json",
    ]
    .into_iter()
    .filter(|f| repo.join(f).is_file())
    .collect();
    checks.push((
        !mcp.is_empty(),
        false,
        format!(
            "connected to an agent over MCP ({})",
            if mcp.is_empty() {
                "none".to_string()
            } else {
                mcp.join(", ")
            }
        ),
        "launchpad connect claude-code (or antigravity, opencode, cursor)".into(),
    ));
    let ready = checks.iter().all(|(ok, req, _, _)| *ok || !*req);
    if json {
        let v: Vec<serde_json::Value> = checks
            .iter()
            .map(|(ok, req, what, fix)| serde_json::json!({"ok": ok, "required": req, "check": what, "fix": fix}))
            .collect();
        print_json(&serde_json::json!({"ready": ready, "checks": v}))?;
    } else {
        for (ok, req, what, fix) in &checks {
            let mark = if *ok {
                "✓"
            } else if *req {
                "✗"
            } else {
                "○"
            };
            if *ok || fix.is_empty() {
                println!("{mark} {what}");
            } else {
                println!("{mark} {what}  → {fix}");
            }
        }
        println!();
        println!(
            "{}",
            if ready {
                "ready: launchpad do \"<task>\""
            } else {
                "not ready yet: fix the ✗ lines above"
            }
        );
    }
    Ok(if ready {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn run_parallel_merge(
    repo: &std::path::Path,
    items: &[String],
    test: Option<String>,
    land: bool,
    json: bool,
) -> Result<ExitCode, String> {
    if items.is_empty() {
        return Err("name the work items to merge, in order\nnext: launchpad parallel merge WI-0001 WI-0002 --land".into());
    }
    let cfg = lp_surface::RepoConfig::load(repo).unwrap_or_default();
    let base = cfg.base.clone().unwrap_or_else(|| "main".into());
    let test = test
        .or(cfg.test)
        .ok_or("no test command\nnext: pass --test, or set test in .launchpad/config.toml")?;
    let branches: Vec<String> = items
        .iter()
        .map(|i| {
            if i.contains('/') {
                i.clone()
            } else {
                format!("lp/{i}")
            }
        })
        .collect();
    let report =
        lp_parallel::run_queue(repo, &base, &branches, &test, land).map_err(|e| e.to_string())?;
    if json {
        print_json(&serde_json::to_value(&report).map_err(|e| e.to_string())?)?;
    } else {
        for e in &report.entries {
            match &e.outcome {
                lp_parallel::Outcome::Accepted => {
                    println!("✓ {}  merged and green with everything ahead", e.branch)
                }
                lp_parallel::Outcome::Conflict { files } => println!(
                    "✗ {}  conflicts with what is ahead in {}",
                    e.branch,
                    files.join(", ")
                ),
                lp_parallel::Outcome::Red { output_tail } => {
                    println!("✗ {}  tests fail on top of what is ahead", e.branch);
                    for l in output_tail
                        .lines()
                        .rev()
                        .take(5)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                    {
                        println!("    {l}");
                    }
                }
                lp_parallel::Outcome::Missing => println!("? {}  no such branch", e.branch),
            }
        }
        match (&report.head, report.landed) {
            (Some(_), true) => println!("landed on {} (fast-forward; nothing pushed)", report.base),
            (Some(h), false) => println!("next: git merge --ff-only {h}   (or rerun with --land)"),
            (None, _) => {
                println!("nothing accepted; send the failed items back with the reasons above")
            }
        }
    }
    let all_ok = report
        .entries
        .iter()
        .all(|e| e.outcome == lp_parallel::Outcome::Accepted);
    Ok(if all_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
struct QueueItem {
    id: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    workflow: Option<String>,
    state: String,
    #[serde(default)]
    added_at: u64,
    #[serde(default)]
    seconds: Option<u64>,
}

fn queue_path(repo: &std::path::Path) -> std::path::PathBuf {
    repo.join(".launchpad").join("queue.jsonl")
}

fn load_queue(repo: &std::path::Path) -> Vec<QueueItem> {
    std::fs::read_to_string(queue_path(repo))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn save_queue(repo: &std::path::Path, items: &[QueueItem]) -> Result<(), String> {
    let p = queue_path(repo);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let text: String = items
        .iter()
        .filter_map(|i| serde_json::to_string(i).ok())
        .map(|l| l + "\n")
        .collect();
    std::fs::write(&p, text).map_err(|e| format!("cannot write {}: {e}", p.display()))
}

fn next_queue_id(items: &[QueueItem]) -> String {
    let n = items
        .iter()
        .filter_map(|i| i.id.strip_prefix("WI-").and_then(|n| n.parse::<u32>().ok()))
        .max()
        .unwrap_or(0);
    format!("WI-{:04}", n.max(1000) + 1)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn run_queue_cmd(
    repo: &std::path::Path,
    command: Option<QueueCommand>,
    json: bool,
) -> Result<ExitCode, String> {
    let mut items = load_queue(repo);
    match command {
        Some(QueueCommand::Add {
            title,
            description,
            description_file,
            workflow,
        }) => {
            let description = match description_file {
                Some(f) => std::fs::read_to_string(&f)
                    .map_err(|e| format!("cannot read {}: {e}", f.display()))?,
                None => description,
            };
            let id = next_queue_id(&items);
            items.push(QueueItem {
                id: id.clone(),
                title,
                description,
                workflow,
                state: "queued".into(),
                added_at: now_secs(),
                seconds: None,
            });
            save_queue(repo, &items)?;
            println!("queued {id}");
            println!("next: launchpad queue run");
            Ok(ExitCode::SUCCESS)
        }
        Some(QueueCommand::Import { path }) => {
            let mut files: Vec<std::path::PathBuf> = if path.is_dir() {
                std::fs::read_dir(&path)
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "md"))
                    .collect()
            } else {
                vec![path.clone()]
            };
            files.sort();
            for f in files {
                let text = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
                let mut lines = text.lines();
                let title = lines
                    .by_ref()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim_start_matches('#')
                    .trim()
                    .to_string();
                let description: String = lines.collect::<Vec<_>>().join("\n").trim().to_string();
                let id = next_queue_id(&items);
                println!("queued {id}  {title}");
                items.push(QueueItem {
                    id,
                    title,
                    description,
                    workflow: None,
                    state: "queued".into(),
                    added_at: now_secs(),
                    seconds: None,
                });
            }
            save_queue(repo, &items)?;
            println!("next: launchpad queue run");
            Ok(ExitCode::SUCCESS)
        }
        Some(QueueCommand::Run { parallel }) => run_queue_items(repo, &mut items, parallel.max(1)),
        None => {
            if json {
                print_json(&serde_json::to_value(&items).map_err(|e| e.to_string())?)?;
                return Ok(ExitCode::SUCCESS);
            }
            if items.is_empty() {
                println!("The queue is empty.");
                println!("Add work with: launchpad queue add \"<task>\"");
            }
            for i in &items {
                let next = match i.state.as_str() {
                    "queued" => "launchpad queue run".to_string(),
                    "verified" => format!("launchpad review {}", i.id),
                    "failed" => format!("launchpad show {}", i.id),
                    "needs you" => format!("launchpad show {}", i.id),
                    _ => String::new(),
                };
                println!("{:<9} {:<10} {}  · {}", i.id, i.state, i.title, next);
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn run_queue_items(
    repo: &std::path::Path,
    items: &mut [QueueItem],
    parallel: usize,
) -> Result<ExitCode, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let logs = repo.join(".launchpad").join("runs");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let mut running: Vec<(usize, std::process::Child, std::time::Instant)> = Vec::new();
    let mut next = 0usize;
    loop {
        while running.len() < parallel {
            let Some(idx) = (next..items.len()).find(|&k| items[k].state == "queued") else {
                break;
            };
            next = idx + 1;
            let it = &items[idx];
            let log = std::fs::File::create(logs.join(format!("{}.log", it.id)))
                .map_err(|e| e.to_string())?;
            let log2 = log.try_clone().map_err(|e| e.to_string())?;
            let mut cmd = std::process::Command::new(&exe);
            cmd.arg("do")
                .arg(&it.title)
                .args(["--repo", &repo.to_string_lossy(), "--id", &it.id])
                .args(["--description", &it.description]);
            if let Some(w) = &it.workflow {
                cmd.args(["--workflow", w]);
            }
            let child = cmd
                .stdin(std::process::Stdio::null())
                .stdout(log)
                .stderr(log2)
                .spawn()
                .map_err(|e| format!("cannot start {}: {e}", it.id))?;
            items[idx].state = "running".into();
            println!("{} started · {}", items[idx].id, items[idx].title);
            running.push((idx, child, std::time::Instant::now()));
            save_queue(repo, items)?;
        }
        if running.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        let mut k = 0;
        while k < running.len() {
            if let Ok(Some(status)) = running[k].1.try_wait() {
                let (idx, _, started) = running.remove(k);
                let state = match status.code() {
                    Some(0) => "verified",
                    Some(3) | Some(4) => "needs you",
                    _ => "failed",
                };
                items[idx].state = state.into();
                let secs = started.elapsed().as_secs();
                items[idx].seconds = Some(secs);
                println!(
                    "{} {} · {}m {:02}s",
                    items[idx].id,
                    state,
                    secs / 60,
                    secs % 60
                );
                save_queue(repo, items)?;
            } else {
                k += 1;
            }
        }
    }
    let count = |s: &str| items.iter().filter(|i| i.state == s).count();
    println!(
        "{} verified, {} failed, {} needs you",
        count("verified"),
        count("failed"),
        count("needs you")
    );
    Ok(if count("failed") == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn run_mcp_client(
    repo: &std::path::Path,
    action: &str,
    server: Option<&str>,
    tool: Option<&str>,
    args: &str,
    json: bool,
) -> Result<ExitCode, String> {
    let servers = lp_mcp_client::configured_servers(repo);
    if action == "servers" {
        if servers.is_empty() {
            println!("No MCP servers configured.");
            println!(
                "Add one to .launchpad/config.toml:\n[[mcp_servers]]\nname = \"github\"\ncommand = \"npx\"\nargs = [\"-y\", \"@modelcontextprotocol/server-github\"]\nenv = {{ GITHUB_TOKEN = \"${{GITHUB_TOKEN}}\" }}"
            );
        }
        for s in &servers {
            println!("{:<12} {} {}", s.name, s.command, s.args.join(" "));
        }
        return Ok(ExitCode::SUCCESS);
    }
    let name = server.ok_or("name the server\nnext: launchpad mcp-client servers")?;
    let cfg = servers
        .iter()
        .find(|s| s.name == name)
        .ok_or_else(|| format!("no MCP server named {name}\nnext: launchpad mcp-client servers"))?;
    let mut client = lp_mcp_client::McpClient::spawn(cfg, repo).map_err(|e| e.to_string())?;
    match action {
        "tools" => {
            let tools = client.list_tools().map_err(|e| e.to_string())?;
            if json {
                print_json(&serde_json::to_value(&tools).map_err(|e| e.to_string())?)?;
            } else {
                for t in tools {
                    println!(
                        "{:<28} {}",
                        t.name,
                        t.description.lines().next().unwrap_or("")
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        "call" => {
            let tool = tool.ok_or("name the tool\nnext: launchpad mcp-client tools <server>")?;
            let arguments: serde_json::Value =
                serde_json::from_str(args).map_err(|e| format!("--args is not JSON: {e}"))?;
            let res = client
                .call_tool(tool, arguments)
                .map_err(|e| e.to_string())?;
            if json {
                print_json(&res)?;
            } else {
                println!("{}", lp_mcp_client::result_text(&res));
            }
            Ok(
                if res.get("isError").and_then(serde_json::Value::as_bool) == Some(true) {
                    ExitCode::from(1)
                } else {
                    ExitCode::SUCCESS
                },
            )
        }
        other => Err(format!(
            "unknown action {other}\nnext: use servers, tools or call"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_attempt(reply: &str, denied_actions: Vec<String>) -> lp_agent::Attempt {
        lp_agent::Attempt {
            number: 0,
            stage: "implement".to_string(),
            model: "cheap".to_string(),
            usage: lp_model::Usage::default(),
            changed_files: false,
            reply: reply.to_string(),
            denied_actions,
            passed: false,
            verification: None,
        }
    }

    #[test]
    fn no_changes_detail_lines_uses_first_line_and_omits_empty_denied() {
        let attempt = sample_attempt("first line\nsecond line", vec![]);
        assert_eq!(
            no_changes_detail_lines(&attempt),
            vec!["  reply: first line"]
        );
    }

    #[test]
    fn no_changes_detail_lines_includes_denied_actions_joined() {
        let attempt = sample_attempt(
            "could not edit",
            vec!["run_command".to_string(), "write_file".to_string()],
        );
        assert_eq!(
            no_changes_detail_lines(&attempt),
            vec![
                "  reply: could not edit",
                "  denied: run_command, write_file",
            ]
        );
    }

    #[test]
    fn resolve_title_prefers_positional_and_falls_back_to_flag() {
        assert_eq!(
            resolve_title(Some("pos".to_string()), Some("flag".to_string())).ok(),
            Some("pos".to_string())
        );
        assert_eq!(
            resolve_title(None, Some("flag".to_string())).ok(),
            Some("flag".to_string())
        );
        assert!(resolve_title(None, None).is_err());
    }

    #[test]
    fn format_progress_event_handles_all_kinds_and_filters_work_item() {
        assert_eq!(
            format_progress_event(
                r#"{"kind":"estimate","work_item":"WI-1","class":"feature","workflow":"change","tokens":1200,"runs":3}"#,
                "WI-1"
            ),
            Some("estimate: ~1200 tokens from 3 runs of feature work with change".to_string())
        );
        assert_eq!(
            format_progress_event(
                r#"{"kind":"estimate","work_item":"WI-1","class":"fix","workflow":"test-first","tokens":null,"runs":null}"#,
                "WI-1"
            ),
            Some("estimate: no history yet for fix work with test-first".to_string())
        );
        assert_eq!(
            format_progress_event(
                r#"{"kind":"planned","work_item":"WI-1","questions":0}"#,
                "WI-1"
            ),
            Some("-> planned".to_string())
        );
        assert_eq!(
            format_progress_event(
                r#"{"kind":"planned","work_item":"WI-1","questions":0,"source":"description"}"#,
                "WI-1"
            ),
            Some("-> planned (from the description, no model call)".to_string())
        );
        assert_eq!(
            format_progress_event(
                r#"{"kind":"planned","work_item":"WI-1","questions":2}"#,
                "WI-1"
            ),
            Some("-> planned (2 questions)".to_string())
        );
        assert_eq!(
            format_progress_event(
                r#"{"kind":"planned","work_item":"WI-2","questions":0}"#,
                "WI-1"
            ),
            None
        );
        assert_eq!(
            format_progress_event(
                r#"{"kind":"attempt_started","work_item":"WI-1","stage":"implement","attempt":0,"model":"m1"}"#,
                "WI-1"
            ),
            Some("-> implement: attempt 1 with m1".to_string())
        );
        assert_eq!(
            format_progress_event(
                r#"{"kind":"attempt_finished","work_item":"WI-1","passed":true,"changed_files":true}"#,
                "WI-1"
            ),
            Some("   passed".to_string())
        );
        assert_eq!(
            format_progress_event(
                r#"{"kind":"attempt_finished","work_item":"WI-1","passed":false,"changed_files":true}"#,
                "WI-1"
            ),
            Some("   failed".to_string())
        );
        assert_eq!(
            format_progress_event(
                r#"{"kind":"attempt_finished","work_item":"WI-1","passed":false,"changed_files":false}"#,
                "WI-1"
            ),
            Some("   no changes".to_string())
        );
        assert_eq!(
            format_progress_event(
                r#"{"kind":"awaiting_approval","work_item":"WI-1","stage":"review","role":"approver"}"#,
                "WI-1"
            ),
            Some("-> waiting for approval of review (approver)".to_string())
        );
    }

    #[test]
    fn result_card_lines_formats_outcomes_and_counts_tokens() {
        let plan = lp_plan::Plan {
            intent: lp_plan::Intent {
                goal: "g".to_string(),
                evidence: Vec::new(),
                uncertainty: None,
            },
            acceptance: Vec::new(),
            steps: Vec::new(),
            scope: Vec::new(),
            risk: lp_plan::Risk::Low,
            questions: Vec::new(),
        };
        let mut attempt = sample_attempt("ok", Vec::new());
        attempt.usage = lp_model::Usage {
            input_tokens: 100,
            output_tokens: 25,
            thinking_tokens: 0,
            cache_read_tokens: 0,
        };
        let report = lp_agent::AgentReport {
            work_item: "WI-1".to_string(),
            plan,
            plan_usage: vec![lp_model::Usage {
                input_tokens: 50,
                output_tokens: 10,
                thinking_tokens: 0,
                cache_read_tokens: 0,
            }],
            attempts: vec![attempt],
            warnings_baseline: None,
            workflow: None,
            plan_ms: 0,
            implement_ms: 1500,
            verify_ms: 500,
            total_ms: 2000,
            outcome: lp_agent::AgentOutcome::Verified {
                branch: "lp/WI-1".to_string(),
            },
        };
        assert_eq!(
            result_card_lines(
                "main",
                "WI-1",
                "run-WI-1-1",
                &report,
                &["src/lib.rs".to_string(), "tests/a.rs".to_string()],
                &["tests/a.rs".to_string()],
            ),
            Some(vec![
                "outcome: verified".to_string(),
                "branch: lp/WI-1".to_string(),
                "files: src/lib.rs, tests/a.rs".to_string(),
                "tests added: tests/a.rs".to_string(),
                "tokens: 185".to_string(),
                "time: plan 0.0s, implement 1.5s, verify 0.5s, total 2.0s".to_string(),
                "next: launchpad review WI-1, then launchpad merge WI-1".to_string(),
            ])
        );

        let mut failed = report.clone();
        failed.outcome = lp_agent::AgentOutcome::Failed {
            branch: "lp/WI-1".to_string(),
        };
        assert_eq!(
            result_card_lines("main", "WI-1", "run-WI-1-1", &failed, &[], &[]),
            Some(vec![
                "outcome: failed".to_string(),
                "branch: lp/WI-1".to_string(),
                "files: none".to_string(),
                "tests added: none".to_string(),
                "tokens: 185".to_string(),
                "time: plan 0.0s, implement 1.5s, verify 0.5s, total 2.0s".to_string(),
                "next: launchpad postmortem run-WI-1-1".to_string(),
            ])
        );

        let mut awaiting = report.clone();
        awaiting.outcome = lp_agent::AgentOutcome::AwaitingApproval {
            branch: "lp/WI-1".to_string(),
            stage: "review".to_string(),
            role: "approver".to_string(),
        };
        assert_eq!(
            result_card_lines("main", "WI-1", "run-WI-1-1", &awaiting, &[], &[]),
            Some(vec![
                "outcome: awaiting_approval".to_string(),
                "branch: lp/WI-1".to_string(),
                "files: none".to_string(),
                "tests added: none".to_string(),
                "tokens: 185".to_string(),
                "time: plan 0.0s, implement 1.5s, verify 0.5s, total 2.0s".to_string(),
                "next: launchpad approve --id WI-1 --stage review --as <you>".to_string(),
            ])
        );

        let mut clarify = report;
        clarify.outcome = lp_agent::AgentOutcome::NeedsClarification {
            questions: vec!["why?".to_string()],
        };
        assert_eq!(
            result_card_lines("main", "WI-1", "run-WI-1-1", &clarify, &[], &[]),
            None
        );
    }

    #[test]
    fn next_step_for_error_covers_all_rules() {
        assert_eq!(
            next_step_for_error("fatal: not a git repository (or any of the parent directories)"),
            Some(
                "next: run Launchpad inside a git repository (git init), or pass --repo <path>"
                    .to_string()
            )
        );
        assert_eq!(
            next_step_for_error("fatal: bad revision 'nope'"),
            Some(
                "next: pass --base <branch>, or set base in .launchpad/config.toml (launchpad init)"
                    .to_string()
            )
        );
        assert_eq!(
            next_step_for_error("workflow 'foo' not found"),
            Some("next: launchpad workflows (lists the workflows you can use)".to_string())
        );
        assert_eq!(
            next_step_for_error("unknown worker 'codex'"),
            Some("next: choose --worker agy or --worker claude".to_string())
        );
        assert_eq!(
            next_step_for_error("failed to spawn agy: No such file or directory"),
            Some(
                "next: install the agy command line tool, or choose another with --worker"
                    .to_string()
            )
        );
        assert_eq!(
            next_step_for_error("failed to spawn claude: No such file or directory"),
            Some(
                "next: install the claude command line tool, or choose another with --worker"
                    .to_string()
            )
        );
        assert_eq!(
            next_step_for_error("no test command configured"),
            Some("next: pass --test \"<command>\", or run launchpad init".to_string())
        );
        assert_eq!(
            next_step_for_error("invalid .launchpad/config.toml: expected `=`"),
            Some(
                "next: fix .launchpad/config.toml, or recreate it with launchpad init --force"
                    .to_string()
            )
        );
        assert_eq!(
            next_step_for_error("what should Launchpad do? try: launchpad do \"<task>\""),
            None
        );
        assert_eq!(
            next_step_for_error("something unexpected happened"),
            Some(
                "next: run the command again with --json for details, or see launchpad --help"
                    .to_string()
            )
        );
    }

    #[test]
    fn workflows_export_writes_format_paths_and_rejects_unknowns()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path();

        let cursor_dir = repo.join("rules");
        let _ = run_workflows_export("test-first", "cursor-rules", Some(&cursor_dir), repo)?;
        let cursor_text = std::fs::read_to_string(cursor_dir.join("test-first.mdc"))?;
        assert!(cursor_text.starts_with("---\ndescription: "));
        assert!(cursor_text.contains("alwaysApply: false"));

        let agents_file = repo.join("docs/AGENTS.md");
        let _ = run_workflows_export("test-first", "agents-md", Some(&agents_file), repo)?;
        let agents_text = std::fs::read_to_string(&agents_file)?;
        assert!(agents_text.starts_with("## Workflow: Test-first change"));

        let mcp_file = repo.join("prompts/test-first.json");
        let _ = run_workflows_export("test-first", "mcp-prompt", Some(&mcp_file), repo)?;
        let mcp_val: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&mcp_file)?)?;
        assert_eq!(mcp_val["name"], "test-first");

        assert!(run_workflows_export("test-first", "bogus", None, repo).is_err());
        assert!(run_workflows_export("nope", "agents-md", None, repo).is_err());
        Ok(())
    }

    #[test]
    fn resolve_workflow_precedence() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path();
        let cfg = repo.join(".launchpad/config.toml");

        assert_eq!(resolve_workflow(repo, None)?, "auto");
        assert_eq!(
            resolve_workflow(repo, Some("test-first".to_string()))?,
            "test-first"
        );

        std::fs::create_dir_all(repo.join(".launchpad"))?;
        std::fs::write(&cfg, "workflow = \"safe-refactor\"\n")?;
        assert_eq!(resolve_workflow(repo, None)?, "safe-refactor");
        assert_eq!(
            resolve_workflow(repo, Some("change".to_string()))?,
            "change"
        );

        std::fs::write(&cfg, "lessons = \"invalid\"\n")?;
        assert!(resolve_workflow(repo, None).is_err());
        Ok(())
    }

    #[test]
    fn workflows_new_and_lint_handle_creation_conflicts_and_relative_toml()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path();

        assert_eq!(
            run_workflows_new("custom-flow", "change", repo)?,
            ExitCode::SUCCESS
        );
        let conflict = run_workflows_new("custom-flow", "change", repo);
        assert!(conflict.is_err());
        if let Err(msg) = conflict {
            assert!(msg.contains("already exists"));
            assert!(msg.contains("next:"));
        }

        assert_eq!(run_workflows_lint("custom-flow", repo)?, ExitCode::SUCCESS);
        std::fs::write(repo.join("bad.toml"), "schema = 1\nname = \"x\"\n")?;
        assert!(run_workflows_lint("bad.toml", repo).is_err());
        Ok(())
    }

    #[test]
    fn format_stage_budget_renders_all_combinations() {
        let mut stage = lp_workflow::Stage {
            id: "s".to_string(),
            instruction: "Do the work carefully.".to_string(),
            scope: lp_workflow::StageScope::Any,
            check: lp_workflow::StageCheck::TestsPass,
            command: None,
            models: Vec::new(),
            max_attempts: None,
            role: None,
            max_changed_lines: None,
            max_changed_files: None,
            after: None,
            before: None,
        };
        assert_eq!(format_stage_budget(&stage), "");
        stage.max_changed_lines = Some(40);
        assert_eq!(format_stage_budget(&stage), ", budget 40 lines");
        stage.max_changed_files = Some(3);
        assert_eq!(format_stage_budget(&stage), ", budget 40 lines / 3 files");
        stage.max_changed_lines = None;
        assert_eq!(format_stage_budget(&stage), ", budget 3 files");
    }
}
