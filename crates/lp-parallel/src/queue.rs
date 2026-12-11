//! The merge queue: integrate parallel work in order, each change tested together with everything
//! accepted ahead of it (predictive testing), so two individually green branches cannot break main.

use crate::ParallelError;
use serde::Serialize;
use std::path::Path;
use std::process::Command;

/// What happened to one entry.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    /// Merged and green together with everything ahead.
    Accepted,
    /// A textual conflict with what was accepted ahead.
    Conflict { files: Vec<String> },
    /// The tests failed with this change on top of what was accepted ahead.
    Red { output_tail: String },
    /// The branch does not exist.
    Missing,
}

/// One entry's result.
#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub branch: String,
    pub outcome: Outcome,
}

/// The queue's result.
#[derive(Debug, Clone, Serialize)]
pub struct QueueReport {
    pub base: String,
    pub entries: Vec<Entry>,
    /// The commit main can fast-forward to (None when nothing was accepted).
    pub head: Option<String>,
    /// Whether main was fast-forwarded.
    pub landed: bool,
}

fn git(dir: &Path, args: &[&str]) -> Result<String, ParallelError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=false"])
        .args(args);
    if let Some(parent) = std::path::absolute(dir)
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let out = cmd
        .output()
        .map_err(|e| ParallelError::Git(e.to_string()))?;
    if !out.status.success() {
        return Err(ParallelError::Git(format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn run_test(dir: &Path, test: &str) -> (bool, String) {
    let mut parts = test.split_whitespace();
    let Some(prog) = parts.next() else {
        return (true, String::new());
    };
    match Command::new(prog).args(parts).current_dir(dir).output() {
        Ok(o) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            let tail: Vec<&str> = text.lines().rev().take(20).collect();
            (
                o.status.success(),
                tail.into_iter().rev().collect::<Vec<_>>().join("\n"),
            )
        }
        Err(e) => (false, e.to_string()),
    }
}

/// Integrate `branches` in order onto `base` in a scratch worktree, testing each with `test`
/// on top of everything accepted ahead of it. With `land`, fast-forward the checked-out `base`
/// when it is clean and has not moved; never push.
pub fn run_queue(
    repo: &Path,
    base: &str,
    branches: &[String],
    test: &str,
    land: bool,
) -> Result<QueueReport, ParallelError> {
    let base_sha = git(repo, &["rev-parse", &format!("{base}^{{commit}}")])?
        .trim()
        .to_string();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let wt = std::env::temp_dir().join(format!("launchpad-queue-{}-{nanos}", std::process::id()));
    let wt_s = wt.to_string_lossy().into_owned();
    git(repo, &["worktree", "add", "--detach", &wt_s, &base_sha])?;
    let mut entries = Vec::new();
    let mut accepted = 0usize;
    let result = (|| -> Result<(), ParallelError> {
        for b in branches {
            if git(
                repo,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{b}^{{commit}}"),
                ],
            )
            .is_err()
            {
                entries.push(Entry {
                    branch: b.clone(),
                    outcome: Outcome::Missing,
                });
                continue;
            }
            let before = git(&wt, &["rev-parse", "HEAD"])?.trim().to_string();
            let merged = git(
                &wt,
                &[
                    "-c",
                    "user.name=Launchpad queue",
                    "-c",
                    "user.email=queue@launchpad.local",
                    "merge",
                    "--no-ff",
                    "-m",
                    &format!("Merge {b}"),
                    b,
                ],
            );
            if merged.is_err() {
                let files =
                    git(&wt, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
                let _ = git(&wt, &["merge", "--abort"]);
                let _ = git(&wt, &["reset", "--hard", &before]);
                entries.push(Entry {
                    branch: b.clone(),
                    outcome: Outcome::Conflict {
                        files: files.lines().map(String::from).collect(),
                    },
                });
                continue;
            }
            let (green, tail) = run_test(&wt, test);
            if green {
                accepted += 1;
                entries.push(Entry {
                    branch: b.clone(),
                    outcome: Outcome::Accepted,
                });
            } else {
                git(&wt, &["reset", "--hard", &before])?;
                entries.push(Entry {
                    branch: b.clone(),
                    outcome: Outcome::Red { output_tail: tail },
                });
            }
        }
        Ok(())
    })();
    let head = if accepted > 0 {
        Some(git(&wt, &["rev-parse", "HEAD"])?.trim().to_string())
    } else {
        None
    };
    let _ = git(repo, &["worktree", "remove", "--force", &wt_s]);
    result?;
    let mut landed = false;
    if land && let Some(h) = &head {
        let current = git(repo, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
        let clean = git(repo, &["status", "--porcelain", "--untracked-files=no"])
            .map(|s| s.trim().is_empty())
            .unwrap_or(false);
        let unmoved = git(repo, &["rev-parse", base])
            .map(|s| s.trim() == base_sha)
            .unwrap_or(false);
        if current.trim() == base && clean && unmoved {
            git(repo, &["merge", "--ff-only", h])?;
            landed = true;
        }
    }
    Ok(QueueReport {
        base: base.to_string(),
        entries,
        head,
        landed,
    })
}
