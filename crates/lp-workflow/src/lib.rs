//! Workflow pack format, validation, built-in packs, and repository overrides.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod describe;
pub mod library;
pub mod policy;
pub mod registry;
pub mod vocab;
pub use describe::{Level, check_words, describe, scope_words, sentence, stage_promise};
pub use library::{Library, library_for, share};
pub use vocab::Vocabulary;

const BUILTIN_PACKS: &[&str] = &[
    include_str!("../packs/change.toml"),
    include_str!("../packs/contract-first.toml"),
    include_str!("../packs/incident.toml"),
    include_str!("../packs/safe-refactor.toml"),
    include_str!("../packs/test-first.toml"),
    include_str!("../packs/proof-first.toml"),
    include_str!("../packs/tdd.toml"),
    include_str!("../packs/karpathy-guidelines.toml"),
    include_str!("../packs/spec-first.toml"),
    include_str!("../packs/tidy-first.toml"),
];

/// Verification harness strictness for a workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    /// Light harness: 1 attempt per stage by default (stage `max_attempts` still wins),
    /// always uses the first implement model (no escalation), and disables the warnings ratchet.
    Light,
    /// Standard harness: uses configured `max_attempts`, model escalation, and `warnings_ratchet`.
    Standard,
    /// Strict harness: requires a test command (`NoTestCommand` if absent) and always enables
    /// the warnings ratchet regardless of `config.warnings_ratchet` (still requires a build command).
    Strict,
}

/// File scope allowed during a workflow stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageScope {
    /// Only test files may be modified.
    Tests,
    /// Only non-test code files may be modified.
    Code,
    /// Any files may be modified.
    Any,
}

/// Verification check required at the end of a workflow stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageCheck {
    /// Tests are expected to fail.
    TestsFail,
    /// Tests are expected to pass.
    TestsPass,
    /// No test check is required.
    None,
    /// A custom command must exit 0.
    Command,
    /// Human approval gate; pauses the run until approved.
    Approval,
}

/// A single stage within a workflow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stage {
    /// Unique identifier for the stage within its workflow.
    pub id: String,
    /// Instruction describing what to do in this stage.
    pub instruction: String,
    /// File scope allowed in this stage.
    pub scope: StageScope,
    /// Check required at the end of this stage.
    pub check: StageCheck,
    /// Command line to run when `check` is `command`.
    #[serde(default)]
    pub command: Option<String>,
    /// Per-stage model list, overriding the router when non-empty.
    #[serde(default)]
    pub models: Vec<String>,
    /// Per-stage attempt limit, overriding `AgentConfig::max_attempts`.
    #[serde(default)]
    pub max_attempts: Option<usize>,
    /// Role required to approve an `approval` stage (`approver` or `admin`).
    #[serde(default)]
    pub role: Option<String>,
    /// Maximum number of changed lines (added + deleted + untracked) allowed in this stage.
    #[serde(default)]
    pub max_changed_lines: Option<usize>,
    /// Maximum number of changed files allowed in this stage.
    #[serde(default)]
    pub max_changed_files: Option<usize>,
    /// In a workflow that `extends` another: insert this new stage after the stage with this id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// In a workflow that `extends` another: insert this new stage before the stage with this id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
}

/// A versioned workflow pack definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    /// Schema version (must be 1).
    pub schema: u32,
    /// Unique kebab-case workflow name.
    pub name: String,
    /// Human-readable workflow title.
    pub title: String,
    /// Semantic version string (`major.minor.patch`).
    pub version: String,
    /// Engineering principle this workflow comes from.
    pub principle: String,
    /// Optional attribution or source reference.
    #[serde(default)]
    pub source: Option<String>,
    /// Verification harness level.
    pub harness: Harness,
    /// Another workflow to start from (`name` or `name@x.y.z`); resolved on lookup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    /// Ordered list of stages in the workflow.
    #[serde(default)]
    pub stages: Vec<Stage>,
}

/// Origin of a resolved workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Embedded built-in workflow pack.
    Builtin,
    /// Repository-local workflow pack under `.launchpad/workflows/`.
    Repo,
    /// The team's level of the organisation library.
    Team,
    /// The organisation library.
    Org,
}

/// Errors returned when parsing, validating, or loading workflows.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WorkflowError {
    /// TOML syntax or deserialization error.
    #[error("parse error: {0}")]
    Parse(String),
    /// Workflow validation error.
    #[error("invalid workflow: {0}")]
    Invalid(String),
    /// Requested workflow was not found.
    #[error("workflow not found: {0}")]
    NotFound(String),
    /// Filesystem I/O error.
    #[error("io error: {0}")]
    Io(String),
}

fn is_valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_lowercase()
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_valid_version(version: &str) -> bool {
    let mut parts = version.split('.');
    let Some(a) = parts.next() else {
        return false;
    };
    let Some(b) = parts.next() else {
        return false;
    };
    let Some(c) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    [a, b, c]
        .iter()
        .all(|p| !p.is_empty() && p.bytes().all(|ch| ch.is_ascii_digit()))
}

/// The schema this Launchpad writes (LANG-02).
pub const SCHEMA: u32 = 1;
/// The oldest schema it still runs. A schema keeps running for two major versions after it is
/// superseded; `launchpad workflows migrate` upgrades files before support ends.
pub const OLDEST_SCHEMA: u32 = 1;

/// One schema migration: from `from` to `from + 1`, editing the parsed TOML and saying what
/// it changed.
pub type Migration = (u32, fn(&mut toml::Value) -> Vec<String>);

/// The migrations of the language, oldest first. Empty while the language is on schema 1;
/// every future schema adds one here, so no breaking change ships without a migration.
pub const MIGRATIONS: &[Migration] = &[];

/// Upgrade workflow text to [`SCHEMA`]: `(new text, what changed)`. Text already current comes
/// back unchanged with no notes.
pub fn migrate_text(text: &str) -> Result<(String, Vec<String>), WorkflowError> {
    migrate_with(text, MIGRATIONS, SCHEMA)
}

/// [`migrate_text`] with an explicit migration table and target (for testing the mechanism).
pub fn migrate_with(
    text: &str,
    migrations: &[Migration],
    target: u32,
) -> Result<(String, Vec<String>), WorkflowError> {
    let mut v: toml::Value =
        toml::from_str(text).map_err(|e| WorkflowError::Parse(e.to_string()))?;
    let mut schema =
        v.get("schema")
            .and_then(toml::Value::as_integer)
            .ok_or_else(|| WorkflowError::Invalid("missing schema".into()))? as u32;
    if schema > target {
        return Err(WorkflowError::Invalid(format!(
            "schema {schema} is newer than this Launchpad's {target}"
        )));
    }
    if schema == target {
        return Ok((text.to_string(), Vec::new()));
    }
    let mut notes = Vec::new();
    while schema < target {
        let (_, step) = migrations
            .iter()
            .find(|(from, _)| *from == schema)
            .ok_or_else(|| WorkflowError::Invalid(format!("no migration from schema {schema}")))?;
        notes.extend(step(&mut v));
        schema += 1;
        if let Some(t) = v.as_table_mut() {
            t.insert("schema".into(), toml::Value::Integer(i64::from(schema)));
        }
        notes.push(format!("schema {} -> {schema}", schema - 1));
    }
    let out = toml::to_string_pretty(&v).map_err(|e| WorkflowError::Invalid(e.to_string()))?;
    Ok((out, notes))
}

/// Parses and validates a workflow from TOML text.
pub fn parse_workflow(text: &str) -> Result<Workflow, WorkflowError> {
    let mut workflow: Workflow =
        toml::from_str(text).map_err(|e| WorkflowError::Parse(e.to_string()))?;

    if workflow.schema > SCHEMA {
        return Err(WorkflowError::Invalid(format!(
            "unsupported schema {}",
            workflow.schema
        )));
    }
    if workflow.schema < OLDEST_SCHEMA {
        return Err(WorkflowError::Invalid(format!(
            "unsupported schema {}: run launchpad workflows migrate",
            workflow.schema
        )));
    }
    if !is_valid_name(&workflow.name) {
        return Err(WorkflowError::Invalid(format!(
            "invalid name: {}",
            workflow.name
        )));
    }
    if !is_valid_version(&workflow.version) {
        return Err(WorkflowError::Invalid(format!(
            "invalid version: {}",
            workflow.version
        )));
    }
    if workflow.stages.is_empty() && workflow.extends.is_none() {
        return Err(WorkflowError::Invalid("no stages".to_string()));
    }

    let mut seen_ids = HashSet::with_capacity(workflow.stages.len());
    for stage in &workflow.stages {
        if !seen_ids.insert(stage.id.as_str()) {
            return Err(WorkflowError::Invalid(format!(
                "duplicate stage id: {}",
                stage.id
            )));
        }
    }

    if workflow.stages.last().map(|s| s.check) == Some(StageCheck::TestsFail) {
        return Err(WorkflowError::Invalid(
            "the last stage must check tests_pass".to_string(),
        ));
    }

    for stage in &mut workflow.stages {
        if stage.check == StageCheck::Approval {
            if stage.role.is_none() {
                stage.role = Some("approver".to_string());
            }
            if let Some(role) = stage.role.as_deref()
                && !matches!(role, "approver" | "admin")
            {
                return Err(WorkflowError::Invalid(format!(
                    "stage {}: unknown role {role}",
                    stage.id
                )));
            }
        }
        if stage.check == StageCheck::Command
            && stage
                .command
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            return Err(WorkflowError::Invalid(format!(
                "stage {}: a command check needs a command",
                stage.id
            )));
        }
        if stage.max_attempts == Some(0) {
            return Err(WorkflowError::Invalid(format!(
                "stage {}: max_attempts must be at least 1",
                stage.id
            )));
        }
        if stage.max_changed_lines == Some(0) {
            return Err(WorkflowError::Invalid(format!(
                "stage {}: max_changed_lines must be at least 1",
                stage.id
            )));
        }
        if stage.max_changed_files == Some(0) {
            return Err(WorkflowError::Invalid(format!(
                "stage {}: max_changed_files must be at least 1",
                stage.id
            )));
        }
    }

    Ok(workflow)
}

/// Returns all embedded built-in workflows, sorted by name.
pub fn builtin() -> Vec<Workflow> {
    let mut workflows: Vec<Workflow> = BUILTIN_PACKS
        .iter()
        .filter_map(|text| parse_workflow(text).ok())
        .collect();
    workflows.sort_by(|a, b| a.name.cmp(&b.name));
    workflows
}

fn is_disabled_only(text: &str) -> bool {
    let Ok(toml::Value::Table(table)) = toml::from_str::<toml::Value>(text) else {
        return false;
    };
    table.len() == 1 && table.get("disabled") == Some(&toml::Value::Boolean(true))
}

fn load_repo_workflow(path: &Path, expected_stem: &str) -> Result<Option<Workflow>, WorkflowError> {
    let text = fs::read_to_string(path).map_err(|e| WorkflowError::Io(e.to_string()))?;
    if is_disabled_only(&text) {
        return Ok(None);
    }
    let workflow = parse_workflow(&text)?;
    if workflow.name != expected_stem {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(expected_stem);
        return Err(WorkflowError::Invalid(format!(
            "{file_name} declares name {}",
            workflow.name
        )));
    }
    Ok(Some(workflow))
}

/// Finds a workflow by name, preferring a repository override over built-in packs.
///
/// A `.launchpad/workflows/<name>.toml` file containing only `disabled = true`
/// hides any built-in workflow of that name and returns [`WorkflowError::NotFound`].
pub fn find(repo: &Path, name: &str) -> Result<Workflow, WorkflowError> {
    let w = resolve_extends(repo, find_raw(repo, name)?, &mut vec![name.to_string()])?;
    Ok(governed(repo, w)?.0)
}

/// Apply the organisation's policy (if any) to a workflow, with what it changed.
pub fn governed(repo: &Path, w: Workflow) -> Result<(Workflow, Vec<String>), WorkflowError> {
    match library_for(repo)
        .org
        .as_deref()
        .map(policy::load_policy)
        .transpose()?
        .flatten()
    {
        Some(p) => Ok(policy::apply_policy(w, &p)),
        None => Ok((w, Vec::new())),
    }
}

/// Merge a workflow that `extends` another onto its (resolved) parent: the child's top-level
/// fields win; a child stage with a parent stage's id replaces it in place; a new stage goes
/// `after`/`before` the named stage, or at the end. Pinned parents (`name@x.y.z`) must match.
fn resolve_extends(
    repo: &Path,
    child: Workflow,
    chain: &mut Vec<String>,
) -> Result<Workflow, WorkflowError> {
    let Some(ext) = child.extends.clone() else {
        return Ok(child);
    };
    let (pname, pin) = match ext.split_once('@') {
        Some((n, v)) => (n.to_string(), Some(v.to_string())),
        None => (ext.clone(), None),
    };
    if chain.contains(&pname) || chain.len() > 8 {
        chain.push(pname);
        return Err(WorkflowError::Invalid(format!(
            "extends cycle: {}",
            chain.join(" -> ")
        )));
    }
    chain.push(pname.clone());
    let parent = resolve_extends(repo, find_raw(repo, &pname)?, chain)?;
    if let Some(v) = pin
        && v != parent.version
    {
        return Err(WorkflowError::Invalid(format!(
            "extends {pname}@{v}: found {}",
            parent.version
        )));
    }
    let mut stages = parent.stages.clone();
    for st in &child.stages {
        if let Some(i) = stages.iter().position(|p| p.id == st.id) {
            let mut s = st.clone();
            s.after = None;
            s.before = None;
            stages[i] = s;
            continue;
        }
        let mut s = st.clone();
        let at = match (&st.after, &st.before) {
            (Some(a), _) => Some((a.clone(), 1)),
            (None, Some(b)) => Some((b.clone(), 0)),
            _ => None,
        };
        s.after = None;
        s.before = None;
        match at {
            Some((anchor, off)) => {
                let i = stages.iter().position(|p| p.id == anchor).ok_or_else(|| {
                    WorkflowError::Invalid(format!(
                        "stage {}: after/before unknown stage {anchor}",
                        st.id
                    ))
                })?;
                stages.insert(i + off, s);
            }
            None => stages.push(s),
        }
    }
    let merged = Workflow {
        stages,
        extends: None,
        ..child
    };
    // validate the result like any workflow
    let text = toml::to_string(&merged).map_err(|e| WorkflowError::Invalid(e.to_string()))?;
    parse_workflow(&text)
}

fn find_raw(repo: &Path, name: &str) -> Result<Workflow, WorkflowError> {
    let path = repo
        .join(".launchpad")
        .join("workflows")
        .join(format!("{name}.toml"));
    match fs::read_to_string(&path) {
        Ok(text) => {
            if is_disabled_only(&text) {
                return Err(WorkflowError::NotFound(name.to_string()));
            }
            let workflow = parse_workflow(&text)?;
            if workflow.name != name {
                return Err(WorkflowError::Invalid(format!(
                    "{name}.toml declares name {}",
                    workflow.name
                )));
            }
            Ok(workflow)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some((w, _)) = library::find_in_library(&library_for(repo), name)? {
                return Ok(w);
            }
            builtin()
                .into_iter()
                .find(|w| w.name == name)
                .ok_or_else(|| WorkflowError::NotFound(name.to_string()))
        }
        Err(e) => Err(WorkflowError::Io(e.to_string())),
    }
}

/// Lists all workflows available for a repository, merging repo overrides with built-ins.
///
/// A `.launchpad/workflows/<name>.toml` file containing only `disabled = true`
/// excludes `<name>` from the returned list, hiding any built-in workflow of that name.
pub fn list(repo: &Path) -> Result<Vec<(Workflow, Origin)>, WorkflowError> {
    let dir = repo.join(".launchpad").join("workflows");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut out = library::list_library(&library_for(repo));
            for w in builtin() {
                if !out.iter().any(|(o, _)| o.name == w.name) {
                    out.push((w, Origin::Builtin));
                }
            }
            out.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name));
            return Ok(out
                .into_iter()
                .map(|(w, o)| (governed(repo, w.clone()).map(|g| g.0).unwrap_or(w), o))
                .collect());
        }
        Err(e) => return Err(WorkflowError::Io(e.to_string())),
    };

    let mut result = Vec::new();
    let mut overridden = HashSet::new();

    for entry in entries {
        let entry = entry.map_err(|e| WorkflowError::Io(e.to_string()))?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| WorkflowError::Invalid("invalid workflow filename".to_string()))?;
        if let Some(workflow) = load_repo_workflow(&path, stem)? {
            overridden.insert(workflow.name.clone());
            result.push((workflow, Origin::Repo));
        } else {
            overridden.insert(stem.to_string());
        }
    }

    for (workflow, origin) in library::list_library(&library_for(repo)) {
        if overridden.insert(workflow.name.clone()) {
            result.push((workflow, origin));
        }
    }
    for workflow in builtin() {
        if !overridden.contains(&workflow.name) {
            result.push((workflow, Origin::Builtin));
        }
    }

    let result: Vec<(Workflow, Origin)> = result
        .into_iter()
        .map(|(w, o)| {
            let name = w.name.clone();
            (
                resolve_extends(repo, w.clone(), &mut vec![name]).unwrap_or(w),
                o,
            )
        })
        .collect();
    let mut result = result;
    result.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name));
    Ok(result)
}

/// Target harness format for exporting a workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// Claude Code skill (`SKILL.md` with YAML frontmatter).
    ClaudeSkill,
    /// `AGENTS.md` section (`## Workflow: {title}`).
    AgentsMd,
    /// Cursor rules file (`.mdc` with YAML frontmatter).
    CursorRules,
    /// MCP prompt JSON object.
    McpPrompt,
}

impl std::str::FromStr for ExportFormat {
    type Err = WorkflowError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "claude-skill" => Ok(Self::ClaudeSkill),
            "agents-md" => Ok(Self::AgentsMd),
            "cursor-rules" => Ok(Self::CursorRules),
            "mcp-prompt" => Ok(Self::McpPrompt),
            _ => Err(WorkflowError::Invalid(format!(
                "unknown export format '{s}' (expected claude-skill, agents-md, cursor-rules, or mcp-prompt)"
            ))),
        }
    }
}

fn first_sentence(text: &str) -> &str {
    let trimmed = text.trim();
    match trimmed.find('.') {
        Some(idx) => &trimmed[..=idx],
        None => trimmed,
    }
}

fn format_stage_line(index: usize, stage: &Stage) -> String {
    let intro = format!(
        "{}. **{}**: {}",
        index + 1,
        stage.id,
        stage.instruction.trim()
    );
    let mut parts = vec![intro];

    match stage.scope {
        StageScope::Tests => parts.push("In this step, change only test files.".to_string()),
        StageScope::Code => parts.push("In this step, do not change test files.".to_string()),
        StageScope::Any => {}
    }

    match stage.check {
        StageCheck::TestsFail => {
            parts.push("Check: the new tests must fail before the change.".to_string());
        }
        StageCheck::TestsPass => {
            parts.push("Check: all tests pass.".to_string());
        }
        StageCheck::Command => {
            if let Some(cmd) = &stage.command {
                parts.push(format!("Check: `{cmd}` succeeds."));
            }
        }
        StageCheck::Approval => {
            let role = stage.role.as_deref().unwrap_or("approver");
            parts.push(format!("Stop here and get approval from a {role}."));
        }
        StageCheck::None => {}
    }

    match (stage.max_changed_lines, stage.max_changed_files) {
        (Some(lines), Some(files)) => {
            parts.push(format!(
                "keep the change under {lines} lines and {files} files."
            ));
        }
        (Some(lines), None) => {
            parts.push(format!("keep the change under {lines} lines."));
        }
        (None, Some(files)) => {
            parts.push(format!("keep the change under {files} files."));
        }
        (None, None) => {}
    }

    parts.join(" ")
}

fn render_body(workflow: &Workflow, heading: &str) -> String {
    let mut out = String::new();
    out.push_str(heading);
    out.push_str("\n\n");
    out.push_str(workflow.principle.trim());
    out.push('\n');

    if let Some(source) = &workflow.source {
        let trimmed = source.trim();
        if !trimmed.is_empty() {
            out.push_str("\nSource: ");
            out.push_str(trimmed);
            out.push('\n');
        }
    }

    out.push_str("\nSteps:\n");
    for (idx, stage) in workflow.stages.iter().enumerate() {
        out.push_str(&format_stage_line(idx, stage));
        out.push('\n');
    }

    out.push_str("\n## Verification\n\n");
    out.push_str(
        "When the Launchpad MCP server is available, finish by calling its change_verify tool on your branch and report the result. Outside Launchpad these steps are advice; inside Launchpad they are enforced.\n",
    );
    out
}

/// Exports a workflow to another harness format.
pub fn export(workflow: &Workflow, format: ExportFormat) -> String {
    // LANG-04
    match format {
        ExportFormat::ClaudeSkill => {
            let body = render_body(workflow, &format!("# {}", workflow.title));
            let desc = format!(
                "{}: {}",
                workflow.title,
                first_sentence(&workflow.principle)
            );
            format!(
                "---\nname: {}\ndescription: {desc}\n---\n\n{body}",
                workflow.name
            )
        }
        ExportFormat::AgentsMd => {
            render_body(workflow, &format!("## Workflow: {}", workflow.title))
        }
        ExportFormat::CursorRules => {
            let body = render_body(workflow, &format!("# {}", workflow.title));
            let desc = format!(
                "{}: {}",
                workflow.title,
                first_sentence(&workflow.principle)
            );
            format!("---\ndescription: {desc}\nalwaysApply: false\n---\n\n{body}")
        }
        ExportFormat::McpPrompt => {
            let body = render_body(workflow, &format!("# {}", workflow.title));
            let value = serde_json::json!({
                "name": workflow.name,
                "description": workflow.title,
                "messages": [
                    {
                        "role": "user",
                        "content": {
                            "type": "text",
                            "text": body,
                        }
                    }
                ]
            });
            serde_json::to_string_pretty(&value).unwrap_or_default()
        }
    }
}

/// Returns authoring warnings for a parsed workflow, in stage order.
pub fn lint(workflow: &Workflow) -> Vec<String> {
    // WF-05
    let mut warnings = Vec::new();
    if workflow.harness != Harness::Light
        && !workflow
            .stages
            .iter()
            .any(|s| s.check == StageCheck::TestsPass)
    {
        warnings.push("no stage checks that tests pass".to_string());
    }

    for (idx, stage) in workflow.stages.iter().enumerate() {
        if stage.check == StageCheck::TestsFail
            && !workflow.stages[idx + 1..]
                .iter()
                .any(|s| s.check == StageCheck::TestsPass)
        {
            warnings.push(format!(
                "stage {}: tests_fail is not followed by a tests_pass stage",
                stage.id
            ));
        }
        if stage.scope == StageScope::Any
            && stage.check == StageCheck::None
            && stage.max_changed_lines.is_none()
            && stage.max_changed_files.is_none()
        {
            warnings.push(format!(
                "stage {}: scope any has no size budget and no check",
                stage.id
            ));
        }
        if stage.instruction.trim().chars().count() < 12 {
            warnings.push(format!(
                "stage {}: instruction is too short to guide a model",
                stage.id
            ));
        }
    }

    warnings
}

fn title_from_name(name: &str) -> String {
    let spaced = name.replace('-', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Generates commented TOML for a new workflow copied from built-in `from`.
pub fn new_workflow(name: &str, from: &str) -> Result<String, WorkflowError> {
    // WF-05
    if !is_valid_name(name) {
        return Err(WorkflowError::Invalid(format!("invalid name: {name}")));
    }
    let mut workflow = builtin()
        .into_iter()
        .find(|w| w.name == from)
        .ok_or_else(|| WorkflowError::NotFound(from.to_string()))?;
    workflow.name = name.to_string();
    workflow.title = title_from_name(name);
    workflow.version = "0.1.0".to_string();
    workflow.source = None;

    let body =
        toml::to_string_pretty(&workflow).map_err(|e| WorkflowError::Invalid(e.to_string()))?;
    let header = format!(
        "# Workflow definition. Edit freely, then run `launchpad workflows lint {name}`.\n\
# Stage fields:\n\
#   scope: tests | code | any\n\
#   check: tests_fail | tests_pass | none | command | approval\n\
#   budgets: max_changed_lines, max_changed_files\n\n"
    );
    Ok(format!("{header}{body}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_format_from_str_parses_all_variants() {
        assert_eq!("claude-skill".parse(), Ok(ExportFormat::ClaudeSkill));
        assert_eq!("agents-md".parse(), Ok(ExportFormat::AgentsMd));
        assert_eq!("cursor-rules".parse(), Ok(ExportFormat::CursorRules));
        assert_eq!("mcp-prompt".parse(), Ok(ExportFormat::McpPrompt));
        assert!(matches!(
            "unknown".parse::<ExportFormat>(),
            Err(WorkflowError::Invalid(_))
        ));
    }

    #[test]
    fn export_renders_command_approval_single_budgets_and_no_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let toml = r#"schema = 1
name = "custom"
title = "Custom flow"
version = "1.0.0"
principle = "First sentence. Second sentence."
harness = "standard"

[[stages]]
id = "lint"
instruction = "Run lint."
scope = "code"
check = "command"
command = "cargo clippy"
max_changed_lines = 50

[[stages]]
id = "gate"
instruction = "Wait for review."
scope = "any"
check = "approval"
role = "admin"

[[stages]]
id = "finish"
instruction = "Pass tests."
scope = "any"
check = "tests_pass"
max_changed_files = 3
"#;
        let wf = parse_workflow(toml)?;
        let out = export(&wf, ExportFormat::AgentsMd);
        assert_eq!(out, export(&wf, ExportFormat::AgentsMd));
        assert!(!out.contains("Source:"));
        assert!(out.contains("In this step, do not change test files."));
        assert!(out.contains("Check: `cargo clippy` succeeds."));
        assert!(out.contains("keep the change under 50 lines."));
        assert!(out.contains("Stop here and get approval from a admin."));
        assert!(out.contains("Check: all tests pass."));
        assert!(out.contains("keep the change under 3 files."));

        let skill = export(&wf, ExportFormat::ClaudeSkill);
        assert!(skill.starts_with(
            "---\nname: custom\ndescription: Custom flow: First sentence.\n---\n\n# Custom flow\n"
        ));

        let cursor = export(&wf, ExportFormat::CursorRules);
        assert!(cursor.starts_with(
            "---\ndescription: Custom flow: First sentence.\nalwaysApply: false\n---\n\n# Custom flow\n"
        ));
        Ok(())
    }

    #[test]
    fn lint_skips_tests_pass_warning_for_light_harness_and_respects_budgets()
    -> Result<(), Box<dyn std::error::Error>> {
        let light = r#"schema = 1
name = "quick"
title = "Quick"
version = "0.1.0"
principle = "Fast check."
harness = "light"

[[stages]]
id = "edit"
instruction = "Make a small bounded edit."
scope = "any"
check = "none"
max_changed_lines = 20
"#;
        let wf = parse_workflow(light)?;
        assert!(lint(&wf).is_empty());
        Ok(())
    }

    #[test]
    fn new_workflow_derives_title_and_clears_source() -> Result<(), Box<dyn std::error::Error>> {
        let text = new_workflow("my-flow", "test-first")?;
        let wf = parse_workflow(&text)?;
        assert_eq!(wf.title, "My flow");
        assert_eq!(wf.source, None);
        assert_eq!(wf.version, "0.1.0");
        assert!(text.contains("scope: tests | code | any"));
        assert!(text.contains("check: tests_fail | tests_pass | none | command | approval"));
        assert!(lint(&wf).is_empty());
        Ok(())
    }

    #[test]
    fn lint_checks_stage_order_file_budgets_and_trimmed_length()
    -> Result<(), Box<dyn std::error::Error>> {
        let toml = r#"schema = 1
name = "ordered"
title = "Ordered"
version = "0.1.0"
principle = "Check stage order."
harness = "standard"

[[stages]]
id = "pass-first"
instruction = "Ensure baseline tests pass."
scope = "code"
check = "tests_pass"

[[stages]]
id = "late-red"
instruction = "  12345678901  "
scope = "tests"
check = "tests_fail"

[[stages]]
id = "bounded"
instruction = "123456789012"
scope = "any"
check = "none"
max_changed_files = 2
"#;
        let wf = parse_workflow(toml)?;
        assert_eq!(
            lint(&wf),
            vec![
                "stage late-red: tests_fail is not followed by a tests_pass stage".to_string(),
                "stage late-red: instruction is too short to guide a model".to_string(),
            ]
        );
        Ok(())
    }
}
