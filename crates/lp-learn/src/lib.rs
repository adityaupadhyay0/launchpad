//! Learning from the evidence ledger (SRS LRN).

use std::collections::BTreeMap;
use std::path::Path;

mod delivery;
pub use delivery::{Delivery, Side, delivery, delivery_markdown};

use lp_ledger::{EvidenceBundle, FileLedger, Outcome};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod adopt;

/// One row of the ledger scorecard, grouped by workflow and model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreRow {
    /// Workflow name (`work_class`), or `"unknown"`.
    pub workflow: String,
    /// Model name from the first `attempt {n} with {model}` action, or `"unknown"`.
    pub model: String,
    /// Total number of recorded runs.
    pub runs: usize,
    /// Number of runs with outcome `Accepted`.
    pub accepted: usize,
    /// Number of runs with outcome `Failed` or `Rejected`.
    pub failed: usize,
    /// Number of runs with outcome `Escalated`.
    pub escalated: usize,
    /// Number of `Accepted` runs where no `attempt {n} with ...` action has `n >= 1`.
    pub first_try: usize,
    /// Mean number of attempts per run.
    pub mean_attempts: f64,
    /// Total input and output tokens across all runs in this group.
    pub tokens: u64,
}

/// Errors produced by `lp-learn`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LearnError {
    /// Ledger read or parse error.
    #[error("ledger error: {0}")]
    Ledger(String),
    /// I/O or evidence bundle parse error.
    #[error("i/o error: {0}")]
    Io(String),
    /// Run id not found in the ledger.
    #[error("run not found: {0}")]
    NotFound(String),
}

#[derive(Default)]
struct Accum {
    runs: usize,
    accepted: usize,
    failed: usize,
    escalated: usize,
    first_try: usize,
    total_attempts: usize,
    tokens: u64,
}

fn parse_attempt_action(action: &str) -> Option<(usize, &str)> {
    let rest = action.strip_prefix("attempt ")?;
    let (n_str, model) = rest.split_once(" with ")?;
    let n = n_str.parse::<usize>().ok()?;
    Some((n, model))
}

/// Summarise every recorded run in `<repo>/.launchpad/ledger.jsonl` per workflow and model.
pub fn scorecard(repo: &Path) -> Result<Vec<ScoreRow>, LearnError> {
    let lp_dir = repo.join(".launchpad");
    let ledger_path = lp_dir.join("ledger.jsonl");
    if !ledger_path.exists() {
        return Ok(Vec::new());
    }

    let entries = FileLedger::open(&ledger_path)
        .entries()
        .map_err(|e| LearnError::Ledger(e.to_string()))?;

    let mut groups: BTreeMap<(String, String), Accum> = BTreeMap::new();

    for ledger_entry in entries {
        let entry = ledger_entry.entry;
        let workflow = entry.work_class.unwrap_or_else(|| "unknown".to_string());
        let evidence_path = lp_dir
            .join("evidence")
            .join(format!("{}.json", entry.run_id));

        let (model, attempts, had_retry) = if evidence_path.exists() {
            let raw = std::fs::read_to_string(&evidence_path)
                .map_err(|e| LearnError::Io(e.to_string()))?;
            let bundle: EvidenceBundle =
                serde_json::from_str(&raw).map_err(|e| LearnError::Io(e.to_string()))?;

            let mut attempts = 0usize;
            let mut first_model: Option<String> = None;
            let mut had_retry = false;

            for action in &bundle.actions {
                if action.starts_with("attempt ") {
                    attempts += 1;
                }
                if let Some((n, m)) = parse_attempt_action(action) {
                    if first_model.is_none() {
                        first_model = Some(m.to_string());
                    }
                    if n >= 1 {
                        had_retry = true;
                    }
                }
            }

            (
                first_model.unwrap_or_else(|| "unknown".to_string()),
                attempts,
                had_retry,
            )
        } else {
            ("unknown".to_string(), 0, false)
        };

        let tokens: u64 = entry
            .models
            .iter()
            .map(|m| m.input_tokens.saturating_add(m.output_tokens))
            .sum();

        let acc = groups.entry((workflow, model)).or_default();
        acc.runs += 1;
        acc.total_attempts += attempts;
        acc.tokens = acc.tokens.saturating_add(tokens);
        match entry.outcome {
            Outcome::Accepted => {
                acc.accepted += 1;
                if !had_retry {
                    acc.first_try += 1;
                }
            }
            Outcome::Failed | Outcome::Rejected => acc.failed += 1,
            Outcome::Escalated => acc.escalated += 1,
        }
    }

    let rows = groups
        .into_iter()
        .map(|((workflow, model), acc)| ScoreRow {
            workflow,
            model,
            runs: acc.runs,
            accepted: acc.accepted,
            failed: acc.failed,
            escalated: acc.escalated,
            first_try: acc.first_try,
            mean_attempts: acc.total_attempts as f64 / acc.runs as f64,
            tokens: acc.tokens,
        })
        .collect();

    Ok(rows)
}

/// Format scorecard rows as a Markdown table.
pub fn scorecard_markdown(rows: &[ScoreRow]) -> String {
    let mut out = String::from(
        "| Workflow | Model | Runs | Accepted | First try | Mean attempts | Tokens |\n\
         |---|---|---|---|---|---|---|\n",
    );
    for row in rows {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {:.1} | {} |\n",
            row.workflow,
            row.model,
            row.runs,
            row.accepted,
            row.first_try,
            row.mean_attempts,
            row.tokens
        ));
    }
    out
}

/// Classification of a verification failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    /// Change touched files outside the plan's scope.
    Scope,
    /// Tests were removed, weakened, or moved out of test paths.
    TestIntegrity,
    /// The code did not build.
    Build,
    /// The tests failed.
    Test,
    /// The linter failed.
    Lint,
    /// The change added compiler warnings.
    Warnings,
}

impl FailureClass {
    fn as_str(self) -> &'static str {
        match self {
            Self::Scope => "scope",
            Self::TestIntegrity => "test_integrity",
            Self::Build => "build",
            Self::Test => "test",
            Self::Lint => "lint",
            Self::Warnings => "warnings",
        }
    }

    fn factor(self) -> &'static str {
        match self {
            Self::Scope => "the change touched files outside the plan's scope",
            Self::TestIntegrity => "tests were removed, weakened or moved out of test paths",
            Self::Build => "the code did not build",
            Self::Test => "the tests failed",
            Self::Lint => "the linter failed",
            Self::Warnings => "the change added compiler warnings",
        }
    }

    fn guidance(self) -> &'static str {
        match self {
            Self::Scope => {
                "Change only files inside the plan's scope; if the work needs more, say so instead of editing outside it."
            }
            Self::TestIntegrity => {
                "Never delete, weaken or move existing tests; add new tests instead."
            }
            Self::Build => {
                "Make sure the code compiles before you finish; read compiler errors in the feedback first."
            }
            Self::Test => {
                "Check each acceptance criterion against the tests before you finish; the tests are the contract."
            }
            Self::Lint => "Keep the linter clean.",
            Self::Warnings => "Do not introduce new compiler warnings.",
        }
    }
}

/// Extract distinct failure classes from an evidence bundle in check order.
pub fn failure_classes(bundle: &EvidenceBundle) -> Vec<FailureClass> {
    let mut classes = Vec::new();
    for check in &bundle.checks {
        if check.passed {
            continue;
        }
        let class = match check.name.as_str() {
            "scope" => Some(FailureClass::Scope),
            "test_integrity" => Some(FailureClass::TestIntegrity),
            "build" if check.detail.contains("new warning") => Some(FailureClass::Warnings),
            "build" => Some(FailureClass::Build),
            "test" => Some(FailureClass::Test),
            "lint" => Some(FailureClass::Lint),
            _ => None,
        };
        if let Some(c) = class
            && !classes.contains(&c)
        {
            classes.push(c);
        }
    }
    classes
}

fn outcome_str(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Accepted => "accepted",
        Outcome::Failed => "failed",
        Outcome::Rejected => "rejected",
        Outcome::Escalated => "escalated",
    }
}

/// Build a blameless Markdown postmortem from the ledger entry and evidence bundle for `run_id`.
pub fn postmortem(repo: &Path, run_id: &str) -> Result<String, LearnError> {
    let lp_dir = repo.join(".launchpad");
    let ledger_path = lp_dir.join("ledger.jsonl");
    if !ledger_path.exists() {
        return Err(LearnError::NotFound(run_id.to_string()));
    }

    let entries = FileLedger::open(&ledger_path)
        .entries()
        .map_err(|e| LearnError::Ledger(e.to_string()))?;

    let entry = entries
        .into_iter()
        .map(|le| le.entry)
        .find(|e| e.run_id == run_id)
        .ok_or_else(|| LearnError::NotFound(run_id.to_string()))?;

    let evidence_path = lp_dir.join("evidence").join(format!("{run_id}.json"));
    let raw = std::fs::read_to_string(&evidence_path).map_err(|e| LearnError::Io(e.to_string()))?;
    let bundle: EvidenceBundle =
        serde_json::from_str(&raw).map_err(|e| LearnError::Io(e.to_string()))?;

    let workflow = entry.work_class.as_deref().unwrap_or("unknown");
    let tokens: u64 = entry
        .models
        .iter()
        .map(|m| m.input_tokens.saturating_add(m.output_tokens))
        .sum();

    let mut out = format!(
        "# Postmortem: {} ({})\n\nOutcome: {} · Workflow: {} · Tokens: {}\n\n## What was asked\n{}\n\n## What happened\n",
        entry.work_item,
        run_id,
        outcome_str(entry.outcome),
        workflow,
        tokens,
        bundle.intent,
    );

    for action in &bundle.actions {
        out.push_str(&format!("- {action}\n"));
    }

    out.push_str("\n## What verification found\n");
    if bundle.checks.is_empty() {
        out.push_str("- none recorded\n");
    } else {
        for check in &bundle.checks {
            let status = if check.passed { "passed" } else { "failed" };
            out.push_str(&format!(
                "- {}: {} — {}\n",
                check.name, status, check.detail
            ));
        }
    }

    out.push_str("\n## What was not checked\n");
    let not_checked = bundle.not_checked.as_deref().unwrap_or(&[]);
    if not_checked.is_empty() {
        out.push_str("- nothing recorded\n");
    } else {
        for item in not_checked {
            out.push_str(&format!("- {item}\n"));
        }
    }

    out.push_str("\n## Contributing factors\n");
    let classes = failure_classes(&bundle);
    if classes.is_empty() {
        out.push_str("- none identified\n");
    } else {
        for class in classes {
            out.push_str(&format!("- {}: {}\n", class.as_str(), class.factor()));
        }
    }

    out.push_str(
        "\nThis postmortem is blameless: it describes what the system did, not who is at fault.\n",
    );
    Ok(out)
}

/// A recurring failure class turned into actionable prompt guidance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lesson {
    /// The recurring failure class.
    pub class: FailureClass,
    /// Number of recorded runs in which this failure class occurred.
    pub count: usize,
    /// Guidance added to implementation prompts.
    pub guidance: String,
}

/// Derive lessons from failure classes that occurred in at least two recorded runs.
pub fn lessons(repo: &Path) -> Result<Vec<Lesson>, LearnError> {
    let lp_dir = repo.join(".launchpad");
    let ledger_path = lp_dir.join("ledger.jsonl");
    if !ledger_path.exists() {
        return Ok(Vec::new());
    }

    let entries = FileLedger::open(&ledger_path)
        .entries()
        .map_err(|e| LearnError::Ledger(e.to_string()))?;

    let mut counts: BTreeMap<FailureClass, usize> = BTreeMap::new();
    for ledger_entry in entries {
        let evidence_path = lp_dir
            .join("evidence")
            .join(format!("{}.json", ledger_entry.entry.run_id));
        if !evidence_path.exists() {
            continue;
        }
        let raw =
            std::fs::read_to_string(&evidence_path).map_err(|e| LearnError::Io(e.to_string()))?;
        let bundle: EvidenceBundle =
            serde_json::from_str(&raw).map_err(|e| LearnError::Io(e.to_string()))?;
        for class in failure_classes(&bundle) {
            *counts.entry(class).or_insert(0) += 1;
        }
    }

    let mut out: Vec<Lesson> = counts
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .map(|(class, count)| Lesson {
            class,
            count,
            guidance: class.guidance().to_string(),
        })
        .collect();

    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.class.cmp(&b.class)));
    Ok(out)
}

/// Format recurring lessons as a Markdown document.
pub fn lessons_markdown(lessons: &[Lesson], runs: usize) -> String {
    let mut out = format!(
        "# Lessons\n\nLearned from {runs} recorded runs. Launchpad adds these to every implementation prompt.\n"
    );
    if !lessons.is_empty() {
        out.push('\n');
        for lesson in lessons {
            out.push_str(&format!(
                "- {} (seen {} times: {})\n",
                lesson.guidance,
                lesson.count,
                lesson.class.as_str()
            ));
        }
    }
    out
}

/// High-level class of work a repository task belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkClass {
    /// New feature or capability.
    Feature,
    /// Bug fix or defect repair.
    Fix,
    /// Code restructuring without behavior change.
    Refactor,
    /// Tests and test infrastructure.
    Test,
    /// Documentation and READMEs.
    Docs,
    /// Maintenance, dependencies, CI, or build chores.
    Chore,
}

impl WorkClass {
    /// All work classes in canonical order.
    pub const ALL: [WorkClass; 6] = [
        WorkClass::Feature,
        WorkClass::Fix,
        WorkClass::Refactor,
        WorkClass::Test,
        WorkClass::Docs,
        WorkClass::Chore,
    ];

    /// Lowercase string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            WorkClass::Feature => "feature",
            WorkClass::Fix => "fix",
            WorkClass::Refactor => "refactor",
            WorkClass::Test => "test",
            WorkClass::Docs => "docs",
            WorkClass::Chore => "chore",
        }
    }
}

impl std::fmt::Display for WorkClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Classify a work item or commit title into a [`WorkClass`].
///
/// Understands conventional commits (`fix(io): …`), component-scoped titles used by many large
/// projects (`io: fix a panic`, `net/http: correct …`), and plain titles (`Fix a panic`).
pub fn classify_title(title: &str) -> WorkClass {
    let mut body = title;
    if let Some((prefix, rest)) = title.split_once(':') {
        let prefix = prefix.trim().trim_end_matches('!');
        let kind = prefix
            .split_once('(')
            .map(|(k, _)| k)
            .unwrap_or(prefix)
            .trim()
            .to_ascii_lowercase();
        match kind.as_str() {
            "feat" | "feature" => return WorkClass::Feature,
            "fix" | "bugfix" | "hotfix" => return WorkClass::Fix,
            "refactor" | "perf" => return WorkClass::Refactor,
            "test" | "tests" => return WorkClass::Test,
            "docs" | "doc" => return WorkClass::Docs,
            "chore" | "build" | "ci" | "style" | "deps" => return WorkClass::Chore,
            _ => {}
        }
        // A component scope (`io:`, `net/http:`, `rt, macros:`): classify what follows it.
        let scope_like = !prefix.is_empty()
            && prefix.len() <= 40
            && prefix.split_whitespace().count() <= 3
            && prefix
                .chars()
                .all(|c| c.is_alphanumeric() || "-_/.,* ".contains(c));
        if scope_like {
            body = rest.trim();
        }
    }

    if let Some(first) = body.split_whitespace().next() {
        let first_lower = first
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_ascii_lowercase();
        match first_lower.as_str() {
            "fix" | "fixes" | "fixed" | "fixing" | "bug" | "bugfix" | "repair" | "correct"
            | "resolve" | "revert" | "prevent" | "avoid" | "handle" => return WorkClass::Fix,
            "refactor" | "move" | "rename" | "extract" | "clean" | "cleanup" | "simplify"
            | "restructure" | "tidy" | "reorganize" | "reorganise" => {
                return WorkClass::Refactor;
            }
            "doc" | "docs" | "document" | "readme" => return WorkClass::Docs,
            "bump" | "upgrade" | "update" | "chore" => return WorkClass::Chore,
            _ => {}
        }
    }

    if body
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case("test") || w.eq_ignore_ascii_case("tests"))
    {
        return WorkClass::Test;
    }

    WorkClass::Feature
}

/// Classify the subjects of the last `max_commits` git commits in `repo`.
pub fn classes_from_history(
    repo: &Path,
    max_commits: usize,
) -> Result<Vec<(WorkClass, usize)>, LearnError> {
    if max_commits == 0 {
        return Ok(Vec::new());
    }

    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(["log", "--format=%s", "-n", &max_commits.to_string()]);
    if let Some(parent) = repo.parent() {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }

    let output = cmd.output().map_err(|e| LearnError::Io(e.to_string()))?;
    if !output.status.success() {
        return Err(LearnError::Io(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut counts: BTreeMap<WorkClass, usize> = BTreeMap::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        *counts.entry(classify_title(trimmed)).or_insert(0) += 1;
    }

    let mut out: Vec<(WorkClass, usize)> = counts.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.as_str().cmp(b.0.as_str())));
    Ok(out)
}

/// Aggregated ledger statistics for one `(WorkClass, workflow)` pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassStats {
    /// Work class of the work item.
    pub class: WorkClass,
    /// Workflow name (`work_class` in the ledger).
    pub workflow: String,
    /// Total number of recorded runs.
    pub runs: usize,
    /// Number of runs with outcome `Accepted`.
    pub accepted: usize,
    /// Number of `Accepted` runs with no retry (`attempt {n}` with `n >= 1`).
    pub first_try: usize,
    /// Mean total tokens per run.
    pub mean_tokens: f64,
}

#[derive(Default)]
struct ClassAccum {
    runs: usize,
    accepted: usize,
    first_try: usize,
    tokens: u64,
}

/// Mine workflow performance per [`WorkClass`] from the repository's ledger and request records.
pub fn mine(repo: &Path) -> Result<Vec<ClassStats>, LearnError> {
    let lp_dir = repo.join(".launchpad");
    let ledger_path = lp_dir.join("ledger.jsonl");
    if !ledger_path.exists() {
        return Ok(Vec::new());
    }

    let entries = FileLedger::open(&ledger_path)
        .entries()
        .map_err(|e| LearnError::Ledger(e.to_string()))?;

    let mut groups: BTreeMap<(WorkClass, String), ClassAccum> = BTreeMap::new();

    for ledger_entry in entries {
        let entry = ledger_entry.entry;
        let req_path = lp_dir
            .join("requests")
            .join(format!("{}.json", entry.work_item));
        if !req_path.exists() {
            continue;
        }

        let req_raw =
            std::fs::read_to_string(&req_path).map_err(|e| LearnError::Io(e.to_string()))?;
        let req_val: serde_json::Value =
            serde_json::from_str(&req_raw).map_err(|e| LearnError::Io(e.to_string()))?;
        let Some(title) = req_val.get("title").and_then(serde_json::Value::as_str) else {
            continue;
        };

        let class = classify_title(title);
        let workflow = entry.work_class.unwrap_or_else(|| "unknown".to_string());

        let evidence_path = lp_dir
            .join("evidence")
            .join(format!("{}.json", entry.run_id));
        let had_retry = if evidence_path.exists() {
            let raw = std::fs::read_to_string(&evidence_path)
                .map_err(|e| LearnError::Io(e.to_string()))?;
            let bundle: EvidenceBundle =
                serde_json::from_str(&raw).map_err(|e| LearnError::Io(e.to_string()))?;
            bundle
                .actions
                .iter()
                .filter_map(|a| parse_attempt_action(a))
                .any(|(n, _)| n >= 1)
        } else {
            false
        };

        let tokens: u64 = entry
            .models
            .iter()
            .map(|m| m.input_tokens.saturating_add(m.output_tokens))
            .sum();

        let acc = groups.entry((class, workflow)).or_default();
        acc.runs += 1;
        acc.tokens = acc.tokens.saturating_add(tokens);
        if entry.outcome == Outcome::Accepted {
            acc.accepted += 1;
            if !had_retry {
                acc.first_try += 1;
            }
        }
    }

    let mut rows: Vec<ClassStats> = groups
        .into_iter()
        .map(|((class, workflow), acc)| ClassStats {
            class,
            workflow,
            runs: acc.runs,
            accepted: acc.accepted,
            first_try: acc.first_try,
            mean_tokens: if acc.runs == 0 {
                0.0
            } else {
                acc.tokens as f64 / acc.runs as f64
            },
        })
        .collect();

    rows.sort_by(|a, b| {
        a.class
            .cmp(&b.class)
            .then_with(|| a.workflow.cmp(&b.workflow))
    });
    Ok(rows)
}

/// Workflow recommendation for a [`WorkClass`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recommendation {
    /// Recommended workflow name.
    pub workflow: String,
    /// Human-readable explanation for the recommendation.
    pub reason: String,
    /// Number of recorded runs supporting the recommendation (0 for defaults).
    pub runs: usize,
}

/// Recommend the best workflow for `class` in `repo`, falling back to built-in defaults.
pub fn recommend(repo: &Path, class: WorkClass) -> Result<Recommendation, LearnError> {
    let stats = mine(repo)?;
    let best = stats
        .into_iter()
        .filter(|s| s.class == class && s.runs >= 2)
        .min_by(|a, b| {
            let a_ft = a.first_try as f64 / a.runs as f64;
            let b_ft = b.first_try as f64 / b.runs as f64;
            let a_acc = a.accepted as f64 / a.runs as f64;
            let b_acc = b.accepted as f64 / b.runs as f64;
            b_ft.total_cmp(&a_ft)
                .then_with(|| b_acc.total_cmp(&a_acc))
                .then_with(|| a.mean_tokens.total_cmp(&b.mean_tokens))
                .then_with(|| a.workflow.cmp(&b.workflow))
        });

    if let Some(row) = best {
        return Ok(Recommendation {
            reason: format!(
                "{}: first try {}/{} on {} work",
                row.workflow, row.first_try, row.runs, class
            ),
            workflow: row.workflow,
            runs: row.runs,
        });
    }

    let default_wf = match class {
        WorkClass::Fix => "test-first",
        WorkClass::Refactor => "safe-refactor",
        _ => "change",
    };

    Ok(Recommendation {
        workflow: default_wf.to_string(),
        reason: format!("default for {class} work: no recorded evidence yet"),
        runs: 0,
    })
}

/// Pre-run token cost estimate for a `(WorkClass, workflow)` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Estimate {
    /// Rounded mean total tokens per run.
    pub tokens: u64,
    /// Number of recorded runs used for the estimate.
    pub runs: usize,
}

/// Estimate the token cost of running `workflow` on `class` work in `repo`.
pub fn estimate(
    repo: &Path,
    class: WorkClass,
    workflow: &str,
) -> Result<Option<Estimate>, LearnError> {
    let stats = mine(repo)?;
    let Some(row) = stats
        .into_iter()
        .find(|s| s.class == class && s.workflow == workflow && s.runs > 0)
    else {
        return Ok(None);
    };

    Ok(Some(Estimate {
        tokens: row.mean_tokens.round() as u64,
        runs: row.runs,
    }))
}
