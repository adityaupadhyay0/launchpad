//! Observation mode (DISC-13): a read-only assessment of how software work actually
//! happens in a repository. It needs no write access anywhere and contains no data
//! about individual people (HUM-05): contributors appear only as a count.

use lp_declared::{Finding, Rule, Status};
use lp_history::{KindStat, WorkKind};
use lp_repo::{Commands, LanguageStat, Module};
use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

/// Options for [`assess`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// Most recent commits to analyze.
    pub max_commits: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self { max_commits: 1000 }
    }
}

/// History summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistorySummary {
    /// Commits analyzed.
    pub commits_analyzed: usize,
    /// Oldest analyzed commit time (unix seconds).
    pub first_time: Option<i64>,
    /// Newest analyzed commit time (unix seconds).
    pub last_time: Option<i64>,
    /// Distinct contributors (count only).
    pub contributors: usize,
    /// Per-kind statistics from `lp_history::summarize`.
    pub kinds: Vec<KindStat>,
    /// commits / max(1, (last - first) / 604800); 0 when no commits.
    pub commits_per_week: f64,
}

/// A place where intelligence could help, ranked by share of work (PLN-11).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Leverage {
    /// Work kind.
    pub kind: WorkKind,
    /// Share of analyzed commits, 0..=1.
    pub share: f64,
    /// Commits of this kind.
    pub commits: usize,
    /// A test command exists and the kind is Fix, Feature, Refactor or Test.
    pub verifiable: bool,
    /// `"{pct}% of analyzed commits; machine-verifiable with `{first test command}`"` when
    /// verifiable, else `"{pct}% of analyzed commits; no test command detected"` when there
    /// is no test command, else `"{pct}% of analyzed commits"`. `pct` = share × 100 rounded.
    pub note: String,
}

/// The assessment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assessment {
    /// Directory name of the repository (last component of the canonical root).
    pub repository: String,
    /// Number of files scanned.
    pub file_count: usize,
    /// Number of test files.
    pub test_file_count: usize,
    /// Top languages, at most 8, in `lp_repo` order.
    pub languages: Vec<LanguageStat>,
    /// Modules.
    pub modules: Vec<Module>,
    /// Build and test commands.
    pub commands: Commands,
    /// Whether a CODEOWNERS file exists.
    pub has_codeowners: bool,
    /// History summary.
    pub history: HistorySummary,
    /// Declared-versus-observed findings, from `lp_declared::compare`.
    pub process: Vec<Finding>,
    /// Kinds with share ≥ 0.10, by share descending, then kind ascending.
    pub leverage: Vec<Leverage>,
    /// Notes, in the order documented on [`assess`].
    pub notes: Vec<String>,
}

/// Errors.
#[derive(Debug, Error)]
pub enum ObserveError {
    /// Scanning failed (e.g. the root is not a directory).
    #[error(transparent)]
    Repo(#[from] lp_repo::RepoError),
    /// Reading declarations failed.
    #[error(transparent)]
    Declared(#[from] lp_declared::DeclaredError),
}

/// Produce the assessment. Never writes anything.
///
/// If history cannot be read (not a git repository, git missing), history is empty and
/// the first note is `"History unavailable: {error}"`.
///
/// Notes, in this order:
/// 1. the history note above, if any;
/// 2. `"No test command detected; changes cannot be machine-verified yet."` if no test command;
/// 3. `"No test files found."` if there are none;
/// 4. for each finding with status Diverges: `"Declared {rule} but observed adherence is {pct}%; the declared process may be out of date."`;
/// 5. for each finding with status UndeclaredPractice: `"{rule} is practised ({pct}%) but not declared anywhere."`
///
/// where `{rule}` is the rule's snake_case name (e.g. `conventional_commits`) and `{pct}` is
/// adherence × 100 rounded.
pub fn assess(root: &Path, options: Options) -> Result<Assessment, ObserveError> {
    let repo = lp_repo::scan(root)?;
    let repository = std::fs::canonicalize(root)
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "repository".to_string());

    let file_count = repo.files.len();
    let test_file_count = repo.files.iter().filter(|f| f.is_test).count();
    let languages = repo.languages.into_iter().take(8).collect();
    let has_codeowners = repo.owners_file.is_some();

    let mut notes = Vec::new();
    let commits = match lp_history::read_history(root, Some(options.max_commits)) {
        Ok(c) => c,
        Err(e) => {
            notes.push(format!("History unavailable: {e}"));
            Vec::new()
        }
    };

    let commits_analyzed = commits.len();
    let first_time = commits.iter().map(|c| c.time).min();
    let last_time = commits.iter().map(|c| c.time).max();
    let contributors = commits
        .iter()
        .map(|c| c.author_email.to_ascii_lowercase())
        .collect::<std::collections::HashSet<_>>()
        .len();
    let kinds = lp_history::summarize(&commits);
    let commits_per_week = match (first_time, last_time) {
        (Some(first), Some(last)) if commits_analyzed > 0 => {
            let weeks = ((last - first) as f64 / 604_800.0).max(1.0);
            commits_analyzed as f64 / weeks
        }
        _ => 0.0,
    };

    let history = HistorySummary {
        commits_analyzed,
        first_time,
        last_time,
        contributors,
        kinds,
        commits_per_week,
    };

    let declarations = lp_declared::find_declarations(root)?;
    let process = lp_declared::compare(&declarations, &commits);

    let mut leverage = Vec::new();
    if commits_analyzed > 0 {
        for stat in &history.kinds {
            let share = stat.commits as f64 / commits_analyzed as f64;
            if share >= 0.10 {
                let verifiable = !repo.commands.test.is_empty()
                    && matches!(
                        stat.kind,
                        WorkKind::Fix | WorkKind::Feature | WorkKind::Refactor | WorkKind::Test
                    );
                let p = pct(share);
                let note = if verifiable {
                    format!(
                        "{p}% of analyzed commits; machine-verifiable with `{}`",
                        repo.commands.test[0]
                    )
                } else if repo.commands.test.is_empty() {
                    format!("{p}% of analyzed commits; no test command detected")
                } else {
                    format!("{p}% of analyzed commits")
                };
                leverage.push(Leverage {
                    kind: stat.kind,
                    share,
                    commits: stat.commits,
                    verifiable,
                    note,
                });
            }
        }
        leverage.sort_by(|a, b| {
            b.share
                .total_cmp(&a.share)
                .then_with(|| a.kind.cmp(&b.kind))
        });
    }

    if repo.commands.test.is_empty() {
        notes.push("No test command detected; changes cannot be machine-verified yet.".to_string());
    }
    if test_file_count == 0 {
        notes.push("No test files found.".to_string());
    }
    for f in &process {
        if f.status == Status::Diverges {
            let p = pct(f.adherence.unwrap_or(0.0));
            notes.push(format!(
                "Declared {} but observed adherence is {p}%; the declared process may be out of date.",
                rule_name(f.rule)
            ));
        }
    }
    for f in &process {
        if f.status == Status::UndeclaredPractice {
            let p = pct(f.adherence.unwrap_or(0.0));
            notes.push(format!(
                "{} is practised ({p}%) but not declared anywhere.",
                rule_name(f.rule)
            ));
        }
    }

    Ok(Assessment {
        repository,
        file_count,
        test_file_count,
        languages,
        modules: repo.modules,
        commands: repo.commands,
        has_codeowners,
        history,
        process,
        leverage,
        notes,
    })
}

/// `YYYY-MM-DD` (UTC) for unix seconds, without external crates.
pub fn date(unix_seconds: i64) -> String {
    let days = unix_seconds.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

/// snake_case name of a rule, as serialized.
pub fn rule_name(rule: Rule) -> String {
    enum_name(rule)
}

/// snake_case name of a status, as serialized.
pub fn status_name(status: Status) -> String {
    enum_name(status)
}

/// Render the assessment as Markdown with these sections, in order:
///
/// ```text
/// # Observation report: {repository}
///
/// _Read-only assessment by Launchpad observation mode. Nothing was changed._
///
/// ## Codebase
/// {file_count} files, {test_file_count} test files.
/// | Language | Files | Bytes |            (one row per language)
///
/// ## Modules
/// | Module | Path | Kind |                (or the line `None detected.`)
///
/// ## Build and test
/// - Build: `cmd`, `cmd`                   (or `- Build: none detected`)
/// - Test: `cmd`                           (or `- Test: none detected`)
///
/// ## History
/// {n} commits analyzed from {first date} to {last date}; {contributors} contributors; {rate:.1} commits per week.
/// | Kind | Commits | Share | Lines changed | Median files |
///                                          (or `No history available.` when n = 0)
///
/// ## Declared vs observed process
/// | Rule | Declared in | Adherence | Status |   (Declared in: source or `-`; Adherence: `{pct}%` or `-`)
///
/// ## Leverage candidates
/// | Work kind | Share | Verifiable | Note |     (or `None.`; Verifiable: `yes`/`no`)
///
/// ## Notes
/// - {note}                                 (or `None.`)
/// ```
///
/// Kinds and statuses print in snake_case; shares and adherence as whole percentages.
/// Tables have a header row and a `|---|` separator row.
pub fn to_markdown(assessment: &Assessment) -> String {
    use std::fmt::Write;

    let mut out = String::new();
    let _ = writeln!(out, "# Observation report: {}\n", assessment.repository);
    let _ = writeln!(
        out,
        "_Read-only assessment by Launchpad observation mode. Nothing was changed._\n"
    );

    let _ = writeln!(out, "## Codebase");
    let _ = writeln!(
        out,
        "{} files, {} test files.",
        assessment.file_count, assessment.test_file_count
    );
    if !assessment.languages.is_empty() {
        let _ = writeln!(out, "| Language | Files | Bytes |");
        let _ = writeln!(out, "|---|---|---|");
        for lang in &assessment.languages {
            let _ = writeln!(
                out,
                "| {} | {} | {} |",
                lang.language, lang.files, lang.bytes
            );
        }
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "## Modules");
    if assessment.modules.is_empty() {
        let _ = writeln!(out, "None detected.");
    } else {
        let _ = writeln!(out, "| Module | Path | Kind |");
        let _ = writeln!(out, "|---|---|---|");
        for m in &assessment.modules {
            let _ = writeln!(out, "| {} | {} | {} |", m.name, m.path, enum_name(m.kind));
        }
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "## Build and test");
    let _ = writeln!(out, "- Build: {}", format_cmds(&assessment.commands.build));
    let _ = writeln!(out, "- Test: {}", format_cmds(&assessment.commands.test));
    let _ = writeln!(out);

    let _ = writeln!(out, "## History");
    if assessment.history.commits_analyzed == 0 {
        let _ = writeln!(out, "No history available.");
    } else {
        let first = assessment.history.first_time.map_or_else(String::new, date);
        let last = assessment.history.last_time.map_or_else(String::new, date);
        let _ = writeln!(
            out,
            "{} commits analyzed from {first} to {last}; {} contributors; {:.1} commits per week.",
            assessment.history.commits_analyzed,
            assessment.history.contributors,
            assessment.history.commits_per_week
        );
        let _ = writeln!(
            out,
            "| Kind | Commits | Share | Lines changed | Median files |"
        );
        let _ = writeln!(out, "|---|---|---|---|---|");
        let n = assessment.history.commits_analyzed as f64;
        for k in &assessment.history.kinds {
            let share = pct(k.commits as f64 / n);
            let _ = writeln!(
                out,
                "| {} | {} | {share}% | {} | {} |",
                enum_name(k.kind),
                k.commits,
                k.lines_changed,
                k.median_files
            );
        }
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "## Declared vs observed process");
    let _ = writeln!(out, "| Rule | Declared in | Adherence | Status |");
    let _ = writeln!(out, "|---|---|---|---|");
    for f in &assessment.process {
        let declared_in = f.declared.as_ref().map_or("-", |d| d.source.as_str());
        let adherence = f
            .adherence
            .map_or_else(|| "-".to_string(), |a| format!("{}%", pct(a)));
        let _ = writeln!(
            out,
            "| {} | {declared_in} | {adherence} | {} |",
            rule_name(f.rule),
            status_name(f.status)
        );
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "## Leverage candidates");
    if assessment.leverage.is_empty() {
        let _ = writeln!(out, "None.");
    } else {
        let _ = writeln!(out, "| Work kind | Share | Verifiable | Note |");
        let _ = writeln!(out, "|---|---|---|---|");
        for l in &assessment.leverage {
            let verifiable = if l.verifiable { "yes" } else { "no" };
            let _ = writeln!(
                out,
                "| {} | {}% | {verifiable} | {} |",
                enum_name(l.kind),
                pct(l.share),
                l.note
            );
        }
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "## Notes");
    if assessment.notes.is_empty() {
        let _ = writeln!(out, "None.");
    } else {
        for note in &assessment.notes {
            let _ = writeln!(out, "- {note}");
        }
    }

    out
}

fn enum_name<T: Serialize>(v: T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|val| val.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn pct(x: f64) -> i64 {
    (x * 100.0).round() as i64
}

fn format_cmds(cmds: &[String]) -> String {
    if cmds.is_empty() {
        "none detected".to_string()
    } else {
        cmds.iter()
            .map(|c| format!("`{c}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}
