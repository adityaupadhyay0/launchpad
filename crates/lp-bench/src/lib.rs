//! LP-Bench: Launchpad's own benchmark (history suite and skills arena).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use thiserror::Error;

/// Maximum number of changed lines (added + deleted) allowed for a mined task.
const MAX_LINES_CHANGED: usize = 400;

/// Errors returned by LP-Bench operations.
#[derive(Debug, Error)]
pub enum BenchError {
    /// A git command failed.
    #[error("git error: {0}")]
    Git(String),
    /// An I/O or serialization error occurred.
    #[error("io error: {0}")]
    Io(String),
}

impl From<std::io::Error> for BenchError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

/// A replayable benchmark task mined from repository history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchTask {
    /// Stable task identifier (`task-` followed by the first 10 commit hash characters).
    pub id: String,
    /// Full commit hash of the target change.
    pub commit: String,
    /// Full commit hash of the parent commit to replay from.
    pub parent: String,
    /// Commit subject line.
    pub title: String,
    /// Trimmed commit body.
    pub description: String,
    /// Sorted list of test file paths changed in the commit.
    pub test_files: Vec<String>,
    /// Sorted list of source file paths changed in the commit.
    pub source_files: Vec<String>,
    /// Total lines added and deleted across all files in the commit.
    pub lines_changed: usize,
}

/// Run a git command in `repo` with `GIT_CEILING_DIRECTORIES` set to `repo`'s parent.
fn git(repo: &Path, args: &[&str]) -> Result<String, BenchError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    let ceiling = repo
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| {
            std::fs::canonicalize(repo)
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
        });
    if let Some(parent) = ceiling {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(BenchError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Return `true` if `path` is documentation or internal Launchpad metadata.
fn is_excluded_source(path: &str) -> bool {
    if path.starts_with(".launchpad/") || path == ".launchpad" {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md")
        || lower.ends_with(".txt")
        || lower.ends_with(".rst")
        || lower.ends_with(".adoc")
}

/// Mine replayable tasks from the newest `max_commits` non-merge commits in `repo`.
pub fn mine(
    repo: &Path,
    max_tasks: usize,
    max_commits: usize,
) -> Result<Vec<BenchTask>, BenchError> {
    if max_tasks == 0 || max_commits == 0 {
        return Ok(Vec::new());
    }

    let max_commits_arg = max_commits.to_string();
    let log = git(
        repo,
        &[
            "log",
            "--no-merges",
            "-n",
            &max_commits_arg,
            "--format=%H%x1f%P%x1f%s%x1f%b%x1e",
        ],
    )?;

    let mut tasks = Vec::new();
    for record in log.split('\x1e') {
        let record = record.trim();
        if record.is_empty() {
            continue;
        }
        let mut fields = record.splitn(4, '\x1f');
        let Some(commit) = fields.next().map(str::trim) else {
            continue;
        };
        let Some(parents_str) = fields.next() else {
            continue;
        };
        let Some(subject) = fields.next() else {
            continue;
        };
        let body = fields.next().unwrap_or("");

        if is_chore(subject) {
            continue;
        }
        let parents: Vec<&str> = parents_str.split_whitespace().collect();
        if parents.len() != 1 {
            continue;
        }
        let parent = parents[0];

        let name_status = git(repo, &["diff", "--name-status", "-M", parent, commit])?;
        let mut test_files = Vec::new();
        let mut source_files = Vec::new();

        for line in name_status.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            let status = parts[0];
            if status.starts_with('D') {
                continue;
            }
            let path = if status.starts_with('R') || status.starts_with('C') {
                parts.get(2).copied()
            } else {
                parts.get(1).copied()
            };
            let Some(path) = path else {
                continue;
            };

            if lp_repo::is_test_path(path) {
                test_files.push(path.to_string());
            } else if !is_excluded_source(path) {
                source_files.push(path.to_string());
            }
        }

        if test_files.is_empty() || source_files.is_empty() {
            continue;
        }

        let numstat = git(repo, &["diff", "--numstat", parent, commit])?;
        let mut lines_changed = 0usize;
        for line in numstat.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let mut cols = line.split('\t');
            let added = cols
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            let deleted = cols
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            lines_changed = lines_changed.saturating_add(added).saturating_add(deleted);
        }

        if lines_changed > MAX_LINES_CHANGED {
            continue;
        }

        test_files.sort();
        source_files.sort();

        let short_hash = &commit[..commit.len().min(10)];
        tasks.push(BenchTask {
            id: format!("task-{short_hash}"),
            commit: commit.to_string(),
            parent: parent.to_string(),
            title: subject.trim().to_string(),
            description: body.trim().to_string(),
            test_files,
            source_files,
            lines_changed,
        });

        if tasks.len() >= max_tasks {
            break;
        }
    }

    Ok(tasks)
}

/// Save mined tasks to `<repo>/.launchpad/bench/tasks.jsonl`, overwriting any existing file.
pub fn save_tasks(repo: &Path, tasks: &[BenchTask]) -> Result<(), BenchError> {
    let path = repo.join(".launchpad").join("bench").join("tasks.jsonl");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = String::new();
    for task in tasks {
        let line = serde_json::to_string(task).map_err(|e| BenchError::Io(e.to_string()))?;
        out.push_str(&line);
        out.push('\n');
    }
    std::fs::write(path, out)?;
    Ok(())
}

/// Load mined tasks from `<repo>/.launchpad/bench/tasks.jsonl`, returning an empty list if missing.
pub fn load_tasks(repo: &Path) -> Result<Vec<BenchTask>, BenchError> {
    let path = repo.join(".launchpad").join("bench").join("tasks.jsonl");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let content = std::fs::read_to_string(path)?;
    let mut tasks = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let task: BenchTask =
            serde_json::from_str(line).map_err(|e| BenchError::Io(e.to_string()))?;
        tasks.push(task);
    }
    Ok(tasks)
}

/// Result of running a single benchmark task in one arm.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchResult {
    /// Task identifier.
    pub task: String,
    /// Arm name (`bare`, `skill`, `launchpad`, `launchpad-skill`).
    pub arm: String,
    /// Whether the held-back tests failed at the parent commit.
    pub valid: bool,
    /// Whether the held-back tests passed after the arm ran.
    pub resolved: bool,
    /// Total model tokens consumed by the arm.
    pub tokens: u64,
    /// Wall-clock seconds spent running the arm.
    pub seconds: f64,
    /// Sorted list of files touched by the arm (excluding held-back tests and `.launchpad/`).
    pub files_touched: Vec<String>,
    /// Sorted list of source files touched by the human commit.
    pub human_files: Vec<String>,
    /// Jaccard overlap between `files_touched` and `human_files`.
    pub overlap: f64,
}

/// Prepare an isolated workspace for `task`: a detached git worktree of `repo` at `task.parent`
/// on a fresh `bench/<id>-<nanos>` branch. Works on blobless clones; never touches the
/// repository's checked-out files.
pub fn prepare(repo: &Path, task: &BenchTask) -> Result<PathBuf, BenchError> {
    worktree_at(repo, &task.parent, Some(&task.id))
}

fn worktree_at(repo: &Path, rev: &str, branch_for: Option<&str>) -> Result<PathBuf, BenchError> {
    let dir = tempfile::TempDir::new()?.keep();
    let dir_str = dir.to_string_lossy().into_owned();
    if let Err(e) = git(repo, &["worktree", "add", "-q", "--detach", &dir_str, rev]) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    if let Some(id) = branch_for {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let branch = format!("bench/{id}-{nanos}");
        if let Err(e) = git(&dir, &["switch", "-q", "-c", &branch]) {
            let _ = cleanup(repo, &dir);
            return Err(e);
        }
    }
    Ok(dir)
}

/// Remove a workspace made by [`prepare`] and the `bench/...` branch it created.
pub fn cleanup(repo: &Path, dir: &Path) -> Result<(), BenchError> {
    let branch = git(dir, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .map(|b| b.trim().to_string())
        .filter(|b| b.starts_with("bench/"));
    let dir_str = dir.to_string_lossy().into_owned();
    if git(repo, &["worktree", "remove", "--force", &dir_str]).is_err() {
        let _ = std::fs::remove_dir_all(dir);
        git(repo, &["worktree", "prune"])?;
    }
    if let Some(b) = branch {
        let _ = git(repo, &["branch", "-D", &b]);
    }
    Ok(())
}

/// Expand `{tests}`, `{test_dirs}` and `{test_pkgs}` in a grade or setup command.
pub fn expand_placeholders(cmd: &str, task: &BenchTask) -> String {
    let mut dirs: Vec<String> = task
        .test_files
        .iter()
        .map(|f| match f.rsplit_once('/') {
            Some((d, _)) => d.to_string(),
            None => ".".to_string(),
        })
        .collect();
    dirs.sort();
    dirs.dedup();
    let pkgs: Vec<String> = dirs
        .iter()
        .map(|d| {
            if d == "." {
                "./".to_string()
            } else {
                format!("./{d}")
            }
        })
        .collect();
    cmd.replace("{tests}", &task.test_files.join(" "))
        .replace("{test_dirs}", &dirs.join(" "))
        .replace("{test_pkgs}", &pkgs.join(" "))
}

/// Whether a task discriminates: its held-back tests fail before the change and pass after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    /// Fails before, passes after: a fair task.
    Valid,
    /// The grade already passes before the change.
    PassesBefore,
    /// The grade fails even with the real change.
    FailsAfter,
    /// Something went wrong.
    Error(String),
}

/// A task and its verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Validation {
    /// The task.
    pub task: BenchTask,
    /// The verdict.
    pub verdict: Verdict,
}

fn grade_at(
    repo: &Path,
    task: &BenchTask,
    rev: &str,
    branch: bool,
    grade: &str,
    setup: Option<&str>,
) -> Result<Result<bool, String>, BenchError> {
    let ws = if branch {
        prepare(repo, task)?
    } else {
        worktree_at(repo, rev, None)?
    };
    let outcome = (|| -> Result<Result<bool, String>, BenchError> {
        if let Some(s) = setup
            && !run_command(&ws, &expand_placeholders(s, task))?
        {
            return Ok(Err(format!("setup failed: {s}")));
        }
        overlay_tests(&ws, task)?;
        Ok(Ok(run_command(&ws, &expand_placeholders(grade, task))?))
    })();
    let _ = cleanup(repo, &ws);
    outcome
}

/// Keep only tasks whose held-back tests fail at the parent and pass at the real change.
pub fn validate(
    repo: &Path,
    tasks: &[BenchTask],
    grade: &str,
    setup: Option<&str>,
) -> Result<Vec<Validation>, BenchError> {
    let mut out = Vec::new();
    for task in tasks {
        let verdict = match grade_at(repo, task, &task.parent, true, grade, setup) {
            Err(e) => Verdict::Error(e.to_string()),
            Ok(Err(msg)) => Verdict::Error(msg),
            Ok(Ok(true)) => Verdict::PassesBefore,
            Ok(Ok(false)) => match grade_at(repo, task, &task.commit, false, grade, setup) {
                Err(e) => Verdict::Error(e.to_string()),
                Ok(Err(msg)) => Verdict::Error(msg),
                Ok(Ok(true)) => Verdict::Valid,
                Ok(Ok(false)) => Verdict::FailsAfter,
            },
        };
        out.push(Validation {
            task: task.clone(),
            verdict,
        });
    }
    Ok(out)
}

/// Conventional-commit chores are never tasks: their prefix (before `:`, ignoring the scope
/// and `!`) is chore, ci, build, style, docs, test or revert.
fn is_chore(subject: &str) -> bool {
    let Some((prefix, _)) = subject.split_once(':') else {
        return false;
    };
    let kind = prefix
        .split('(')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('!')
        .to_ascii_lowercase();
    matches!(
        kind.as_str(),
        "chore" | "ci" | "build" | "style" | "docs" | "test" | "revert"
    )
}

/// Write each of `task.test_files` from `task.commit` into `dir`.
pub fn overlay_tests(dir: &Path, task: &BenchTask) -> Result<(), BenchError> {
    for rel_path in &task.test_files {
        let spec = format!("{}:{rel_path}", task.commit);
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(dir).args(["show", &spec]);
        if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
            cmd.env("GIT_CEILING_DIRECTORIES", parent);
        }
        let out = cmd.output()?;
        if !out.status.success() {
            return Err(BenchError::Git(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        let dest = dir.join(rel_path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(dest, &out.stdout)?;
    }
    Ok(())
}

/// Run a whitespace-split command in `dir`, returning `true` on exit 0.
pub fn run_command(dir: &Path, command: &str) -> Result<bool, BenchError> {
    let mut parts = command.split_whitespace();
    let Some(program) = parts.next() else {
        return Err(BenchError::Io("empty command".into()));
    };
    let out = Command::new(program)
        .args(parts)
        .current_dir(dir)
        .output()?;
    Ok(out.status.success())
}

/// Return sorted files that differ between `base` and the working tree, including untracked files.
pub fn changed_files(dir: &Path, base: &str) -> Result<Vec<String>, BenchError> {
    let mut files = BTreeSet::new();
    let diff_out = git(
        dir,
        &["-c", "core.quotepath=false", "diff", "--name-only", base],
    )?;
    for line in diff_out.lines() {
        let line = line.trim();
        if !line.is_empty() {
            files.insert(line.to_string());
        }
    }
    let untracked_out = git(
        dir,
        &[
            "-c",
            "core.quotepath=false",
            "ls-files",
            "--others",
            "--exclude-standard",
        ],
    )?;
    for line in untracked_out.lines() {
        let line = line.trim();
        if !line.is_empty() {
            files.insert(line.to_string());
        }
    }
    Ok(files.into_iter().collect())
}

/// Compute the Jaccard index between two file lists (`1.0` when both are empty).
pub fn overlap(a: &[String], b: &[String]) -> f64 {
    let set_a: HashSet<&str> = a.iter().map(String::as_str).collect();
    let set_b: HashSet<&str> = b.iter().map(String::as_str).collect();
    if set_a.is_empty() && set_b.is_empty() {
        return 1.0;
    }
    let inter = set_a.intersection(&set_b).count() as f64;
    let union = set_a.union(&set_b).count() as f64;
    inter / union
}

/// Append a benchmark result to `<repo>/.launchpad/bench/results.jsonl`.
pub fn append_result(repo: &Path, result: &BenchResult) -> Result<(), BenchError> {
    let path = repo.join(".launchpad").join("bench").join("results.jsonl");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let line = serde_json::to_string(result).map_err(|e| BenchError::Io(e.to_string()))?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{line}")?;
    Ok(())
}

/// Load benchmark results from `<repo>/.launchpad/bench/results.jsonl`, returning an empty list if missing.
pub fn load_results(repo: &Path) -> Result<Vec<BenchResult>, BenchError> {
    let path = repo.join(".launchpad").join("bench").join("results.jsonl");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let content = std::fs::read_to_string(path)?;
    let mut results = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let result: BenchResult =
            serde_json::from_str(line).map_err(|e| BenchError::Io(e.to_string()))?;
        results.push(result);
    }
    Ok(results)
}

/// Format benchmark results as a Markdown table, one row per arm in first-seen order (valid results only).
pub fn report_markdown(results: &[BenchResult]) -> String {
    let mut arms: Vec<String> = Vec::new();
    for r in results {
        if !arms.contains(&r.arm) {
            arms.push(r.arm.clone());
        }
    }

    let mut out = String::from(
        "| Arm | Tasks | Resolved | Mean tokens | Mean seconds | File overlap |\n| --- | --- | --- | --- | --- | --- |\n",
    );

    for arm in arms {
        let valid: Vec<&BenchResult> = results.iter().filter(|r| r.arm == arm && r.valid).collect();
        let n = valid.len();
        let k = valid.iter().filter(|r| r.resolved).count();
        let (pct, mean_tokens, mean_seconds, mean_overlap) = if n == 0 {
            (0usize, 0u64, 0.0f64, 0.0f64)
        } else {
            let pct = ((k as f64 / n as f64) * 100.0).round() as usize;
            let sum_tokens: u64 = valid.iter().map(|r| r.tokens).sum();
            let mean_tokens = (sum_tokens as f64 / n as f64).round() as u64;
            let sum_seconds: f64 = valid.iter().map(|r| r.seconds).sum();
            let mean_seconds = sum_seconds / n as f64;
            let sum_overlap: f64 = valid.iter().map(|r| r.overlap).sum();
            let mean_overlap = sum_overlap / n as f64;
            (pct, mean_tokens, mean_seconds, mean_overlap)
        };
        let _ = writeln!(
            out,
            "| {arm} | {n} | {k} ({pct}%) | {mean_tokens} | {mean_seconds:.1} | {mean_overlap:.2} |"
        );
    }

    // Paired comparison: only tasks both arms ran, so neither arm is judged on easier tasks.
    let arm_names: Vec<String> = {
        let mut v: Vec<String> = results.iter().map(|r| r.arm.clone()).collect();
        v.sort();
        v.dedup();
        v
    };
    let mut pairs = String::new();
    for (i, a) in arm_names.iter().enumerate() {
        for b in &arm_names[i + 1..] {
            let get = |arm: &str, task: &str| {
                results
                    .iter()
                    .rev()
                    .find(|r| r.arm == arm && r.task == task && r.valid)
            };
            let mut tasks: Vec<&str> = results
                .iter()
                .filter(|r| r.arm == *a && r.valid)
                .map(|r| r.task.as_str())
                .collect();
            tasks.sort();
            tasks.dedup();
            let both: Vec<(&BenchResult, &BenchResult)> = tasks
                .iter()
                .filter_map(|t| Some((get(a, t)?, get(b, t)?)))
                .collect();
            if both.is_empty() {
                continue;
            }
            let n = both.len() as f64;
            let ra = both.iter().filter(|(x, _)| x.resolved).count();
            let rb = both.iter().filter(|(_, y)| y.resolved).count();
            let wins = both
                .iter()
                .filter(|(x, y)| x.resolved && !y.resolved)
                .count();
            let losses = both
                .iter()
                .filter(|(x, y)| !x.resolved && y.resolved)
                .count();
            let ties = both.len() - wins - losses;
            let ta = both.iter().map(|(x, _)| x.tokens as f64).sum::<f64>() / n;
            let tb = both.iter().map(|(_, y)| y.tokens as f64).sum::<f64>() / n;
            let sa = both.iter().map(|(x, _)| x.seconds).sum::<f64>() / n;
            let sb = both.iter().map(|(_, y)| y.seconds).sum::<f64>() / n;
            let _ = writeln!(
                pairs,
                "| {a} vs {b} | {} | {ra} / {rb} | {wins} / {losses} / {ties} | {ta:.0} / {tb:.0} | {sa:.1} / {sb:.1} |",
                both.len()
            );
        }
    }
    if !pairs.is_empty() {
        out.push_str("\n## Paired comparison\n\n| Arms | Tasks both ran | Resolved | Wins / losses / ties | Mean tokens | Mean seconds |\n|---|---|---|---|---|---|\n");
        out.push_str(&pairs);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_jaccard_and_empty() {
        assert!((overlap(&[], &[]) - 1.0).abs() < f64::EPSILON);
        let a = vec!["a.rs".to_string(), "b.rs".to_string()];
        let b = vec!["b.rs".to_string(), "c.rs".to_string()];
        let score = overlap(&a, &b);
        assert!((score - (1.0 / 3.0)).abs() < 1e-9);
    }

    #[test]
    fn report_markdown_formats_valid_only_in_first_seen_order() {
        let results = vec![
            BenchResult {
                task: "t1".into(),
                arm: "bare".into(),
                valid: true,
                resolved: true,
                tokens: 100,
                seconds: 1.5,
                files_touched: vec!["a.rs".into()],
                human_files: vec!["a.rs".into()],
                overlap: 1.0,
            },
            BenchResult {
                task: "t2".into(),
                arm: "bare".into(),
                valid: false,
                resolved: false,
                tokens: 999,
                seconds: 9.9,
                files_touched: vec![],
                human_files: vec![],
                overlap: 0.0,
            },
            BenchResult {
                task: "t1".into(),
                arm: "skill".into(),
                valid: true,
                resolved: false,
                tokens: 200,
                seconds: 2.0,
                files_touched: vec![],
                human_files: vec!["a.rs".into()],
                overlap: 0.0,
            },
        ];
        let md = report_markdown(&results);
        assert!(
            md.contains("| Arm | Tasks | Resolved | Mean tokens | Mean seconds | File overlap |")
        );
        assert!(md.contains("| bare | 1 | 1 (100%) | 100 | 1.5 | 1.00 |"));
        assert!(md.contains("| skill | 1 | 0 (0%) | 200 | 2.0 | 0.00 |"));
    }
}
