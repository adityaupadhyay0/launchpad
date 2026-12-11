//! Version-history event log (DISC-01) and baseline work classification (DISC-06).
//!
//! History is read with the `git` command-line tool, so no native git library is
//! needed. Parsing is separate from invocation so it can be tested without git.
//! Author identities are kept only for ownership modelling; nothing here scores
//! people (HUM-05, LED-04).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use thiserror::Error;

/// Record separator placed before each commit by [`LOG_FORMAT`].
pub const RS: char = '\u{1e}';
/// Field separator used by [`LOG_FORMAT`].
pub const US: char = '\u{1f}';
/// The `git log --format` string [`read_history`] uses: RS, then hash, author name,
/// author email, author time (unix seconds) and subject separated by US.
pub const LOG_FORMAT: &str = "%x1e%H%x1f%an%x1f%ae%x1f%at%x1f%s";

/// One file changed by a commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// Path with `/` separators.
    pub path: String,
    /// Lines added; `None` for binary files (`-` in numstat).
    pub added: Option<u64>,
    /// Lines deleted; `None` for binary files.
    pub deleted: Option<u64>,
}

/// One commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    /// Full hash.
    pub hash: String,
    /// Author name.
    pub author_name: String,
    /// Author email.
    pub author_email: String,
    /// Author time, unix seconds.
    pub time: i64,
    /// Subject line.
    pub subject: String,
    /// Files changed, in numstat order.
    pub files: Vec<FileChange>,
}

/// Baseline kind of work a commit represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkKind {
    /// Defect fix.
    Fix,
    /// New capability.
    Feature,
    /// Restructuring without behavior change (includes performance).
    Refactor,
    /// Documentation.
    Docs,
    /// Tests only.
    Test,
    /// Build system and CI.
    Build,
    /// Maintenance and style.
    Chore,
    /// Revert of an earlier change.
    Revert,
    /// Anything else.
    Other,
}

/// Commit count and size for one kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindStat {
    /// The kind.
    pub kind: WorkKind,
    /// Number of commits.
    pub commits: usize,
    /// Sum of added + deleted lines over non-binary changes.
    pub lines_changed: u64,
    /// Median number of files per commit (lower median for even counts).
    pub median_files: usize,
}

/// History errors.
#[derive(Debug, Error)]
pub enum HistoryError {
    /// `git` could not be started.
    #[error("cannot run git: {0}")]
    Spawn(#[from] std::io::Error),
    /// `git` exited unsuccessfully (for example, not a repository).
    #[error("git failed: {0}")]
    Git(String),
    /// A record could not be parsed.
    #[error("malformed git log record {index}: {message}")]
    Malformed {
        /// 0-based record index.
        index: usize,
        /// What was wrong.
        message: String,
    },
}

/// Parse output of `git log --numstat --format=<LOG_FORMAT>`.
///
/// The text is split on [`RS`]; empty chunks are ignored. In each record the first
/// line holds the five US-separated header fields; following non-blank lines are numstat
/// lines `added<TAB>deleted<TAB>path`. Renames shown as `old => new` or `dir/{a => b}/f`
/// are recorded under the new path. Fewer than five header fields or a bad time is
/// `Malformed`. Line endings may be `\n` or `\r\n`.
pub fn parse_log(text: &str) -> Result<Vec<Commit>, HistoryError> {
    let mut commits = Vec::new();
    for (index, record) in text.split(RS).filter(|s| !s.is_empty()).enumerate() {
        let mut lines = record.lines();
        let header = lines.next().ok_or_else(|| HistoryError::Malformed {
            index,
            message: "empty record".to_string(),
        })?;
        let mut fields = header.splitn(5, US);
        let hash = fields.next().ok_or_else(|| HistoryError::Malformed {
            index,
            message: "missing hash".to_string(),
        })?;
        let author_name = fields.next().ok_or_else(|| HistoryError::Malformed {
            index,
            message: "missing author name".to_string(),
        })?;
        let author_email = fields.next().ok_or_else(|| HistoryError::Malformed {
            index,
            message: "missing author email".to_string(),
        })?;
        let time_str = fields.next().ok_or_else(|| HistoryError::Malformed {
            index,
            message: "missing author time".to_string(),
        })?;
        let subject = fields.next().ok_or_else(|| HistoryError::Malformed {
            index,
            message: "missing subject".to_string(),
        })?;

        let time = time_str
            .parse::<i64>()
            .map_err(|e| HistoryError::Malformed {
                index,
                message: format!("invalid author time '{time_str}': {e}"),
            })?;

        let mut files = Vec::new();
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            let mut parts = line.splitn(3, '\t');
            let added_str = parts.next().ok_or_else(|| HistoryError::Malformed {
                index,
                message: format!("malformed numstat line: {line}"),
            })?;
            let deleted_str = parts.next().ok_or_else(|| HistoryError::Malformed {
                index,
                message: format!("malformed numstat line: {line}"),
            })?;
            let raw_path = parts.next().ok_or_else(|| HistoryError::Malformed {
                index,
                message: format!("malformed numstat line: {line}"),
            })?;

            let added = parse_numstat_count(added_str, index)?;
            let deleted = parse_numstat_count(deleted_str, index)?;
            files.push(FileChange {
                path: normalize_rename(raw_path),
                added,
                deleted,
            });
        }

        commits.push(Commit {
            hash: hash.to_string(),
            author_name: author_name.to_string(),
            author_email: author_email.to_string(),
            time,
            subject: subject.to_string(),
            files,
        });
    }
    Ok(commits)
}

fn parse_numstat_count(s: &str, index: usize) -> Result<Option<u64>, HistoryError> {
    if s == "-" {
        Ok(None)
    } else {
        s.parse::<u64>()
            .map(Some)
            .map_err(|e| HistoryError::Malformed {
                index,
                message: format!("invalid numstat count '{s}': {e}"),
            })
    }
}

fn normalize_rename(raw: &str) -> String {
    if let Some(open) = raw.find('{')
        && let Some(close_rel) = raw[open..].find('}')
    {
        let close = open + close_rel;
        let inner = &raw[open + 1..close];
        if let Some((_, new_part)) = inner.split_once(" => ") {
            let mut combined = format!("{}{}{}", &raw[..open], new_part, &raw[close + 1..]);
            while combined.contains("//") {
                combined = combined.replace("//", "/");
            }
            return combined;
        }
    }
    if let Some((_, new_path)) = raw.split_once(" => ") {
        return new_path.to_string();
    }
    raw.to_string()
}

/// Run `git -C <root> log --no-merges --numstat --format=<LOG_FORMAT> [-n <max>]` and parse it.
/// Newest commit first. A root that is not a repository is `HistoryError::Git`.
///
/// Git must not discover a repository *above* `root` (a home folder can itself be a git
/// repository): set the environment variable `GIT_CEILING_DIRECTORIES` to the parent of
/// `std::path::absolute(root)` (not canonicalized, so Windows paths keep no `\\?\` prefix).
pub fn read_history(root: &Path, max: Option<usize>) -> Result<Vec<Commit>, HistoryError> {
    let abs_root = std::path::absolute(root)?;
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).args([
        "log",
        "--no-merges",
        "--numstat",
        &format!("--format={LOG_FORMAT}"),
    ]);
    if let Some(n) = max {
        cmd.arg("-n").arg(n.to_string());
    }
    if let Some(parent) = abs_root.parent() {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let output = cmd.output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(HistoryError::Git(stderr));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_log(&stdout)
}

/// True when the subject follows Conventional Commits: `type(scope)!: description`,
/// where `type` is lowercase ASCII letters, `(scope)` and `!` are optional, and a
/// non-empty description follows `: `.
pub fn is_conventional(subject: &str) -> bool {
    parse_conventional_type(subject).is_some()
}

fn parse_conventional_type(subject: &str) -> Option<&str> {
    let (prefix, desc) = subject.split_once(": ")?;
    if desc.trim().is_empty() {
        return None;
    }
    let prefix = prefix.strip_suffix('!').unwrap_or(prefix);
    let type_part = if prefix.ends_with(')') {
        let open = prefix.find('(')?;
        let scope = &prefix[open + 1..prefix.len() - 1];
        if scope.is_empty() {
            return None;
        }
        &prefix[..open]
    } else {
        prefix
    };
    if !type_part.is_empty() && type_part.bytes().all(|b| b.is_ascii_lowercase()) {
        Some(type_part)
    } else {
        None
    }
}

/// Classify a commit subject.
///
/// 1. Conventional type: fix → Fix; feat → Feature; refactor, perf → Refactor; docs → Docs;
///    test, tests → Test; build, ci → Build; chore, style → Chore; revert → Revert;
///    any other type → Other.
/// 2. Otherwise by the first word, lowercased, with non-alphanumeric characters trimmed
///    from both ends:
///    - Revert: `revert`, `reverts`, `reverted`
///    - Fix: starts with `fix`, or one of `bug`, `bugfix`, `hotfix`, `patch`, `resolve`,
///      `resolves`, `resolved`, `correct`, `corrects`, `corrected`
///    - Feature: starts with `add` or `implement`, or one of `feature`, `support`, `introduce`,
///      `introduces`, `new`, `create`, `creates`, `created`
///    - Refactor: starts with `refactor`, or one of `cleanup`, `clean`, `simplify`, `rename`,
///      `restructure`, `move`, `extract`
///    - Docs: starts with `doc`, or `readme`
///    - Test: starts with `test`
///    - otherwise Other.
pub fn classify(subject: &str) -> WorkKind {
    if let Some(ty) = parse_conventional_type(subject) {
        return match ty {
            "fix" => WorkKind::Fix,
            "feat" => WorkKind::Feature,
            "refactor" | "perf" => WorkKind::Refactor,
            "docs" => WorkKind::Docs,
            "test" | "tests" => WorkKind::Test,
            "build" | "ci" => WorkKind::Build,
            "chore" | "style" => WorkKind::Chore,
            "revert" => WorkKind::Revert,
            _ => WorkKind::Other,
        };
    }

    let first = subject.split_whitespace().next().unwrap_or("");
    let word = first
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();

    if matches!(word.as_str(), "revert" | "reverts" | "reverted") {
        WorkKind::Revert
    } else if word.starts_with("fix")
        || matches!(
            word.as_str(),
            "bug"
                | "bugfix"
                | "hotfix"
                | "patch"
                | "resolve"
                | "resolves"
                | "resolved"
                | "correct"
                | "corrects"
                | "corrected"
        )
    {
        WorkKind::Fix
    } else if word.starts_with("add")
        || word.starts_with("implement")
        || matches!(
            word.as_str(),
            "feature"
                | "support"
                | "introduce"
                | "introduces"
                | "new"
                | "create"
                | "creates"
                | "created"
        )
    {
        WorkKind::Feature
    } else if word.starts_with("refactor")
        || matches!(
            word.as_str(),
            "cleanup" | "clean" | "simplify" | "rename" | "restructure" | "move" | "extract"
        )
    {
        WorkKind::Refactor
    } else if word.starts_with("doc") || word == "readme" {
        WorkKind::Docs
    } else if word.starts_with("test") {
        WorkKind::Test
    } else {
        WorkKind::Other
    }
}

/// Per-kind statistics over `commits`, sorted by commits descending, then kind ascending.
/// Kinds with no commits are omitted.
pub fn summarize(commits: &[Commit]) -> Vec<KindStat> {
    let mut grouped: HashMap<WorkKind, (usize, u64, Vec<usize>)> = HashMap::new();
    for commit in commits {
        let kind = classify(&commit.subject);
        let entry = grouped.entry(kind).or_insert((0, 0, Vec::new()));
        entry.0 += 1;
        let lines: u64 = commit
            .files
            .iter()
            .map(|f| f.added.unwrap_or(0) + f.deleted.unwrap_or(0))
            .sum();
        entry.1 += lines;
        entry.2.push(commit.files.len());
    }

    let mut stats: Vec<KindStat> = grouped
        .into_iter()
        .map(|(kind, (commits, lines_changed, mut file_counts))| {
            file_counts.sort_unstable();
            let median_files = file_counts[(file_counts.len() - 1) / 2];
            KindStat {
                kind,
                commits,
                lines_changed,
                median_files,
            }
        })
        .collect();

    stats.sort_by(|a, b| b.commits.cmp(&a.commits).then_with(|| a.kind.cmp(&b.kind)));
    stats
}

/// Number of distinct author emails (case-insensitive). A count only; no per-person data.
pub fn contributor_count(commits: &[Commit]) -> usize {
    commits
        .iter()
        .map(|c| c.author_email.to_lowercase())
        .collect::<HashSet<_>>()
        .len()
}
