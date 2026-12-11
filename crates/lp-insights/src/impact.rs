//! The impact report: did the individual's gain reach the organisation? Before Launchpad versus
//! after, and Launchpad's work versus everyone else's, from git alone, with sample sizes.

use crate::InsightsError;
use lp_learn::{WorkClass, classify_title};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Command;

/// Numbers for one group of commits.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PeriodStats {
    pub commits: usize,
    pub commits_per_week: f64,
    pub median_lines: f64,
    pub p90_lines: f64,
    pub with_tests_share: f64,
    pub revert_share: f64,
    pub rework_share: f64,
}

/// The comparison.
#[derive(Debug, Clone, Serialize)]
pub struct Impact {
    pub adoption_at: Option<i64>,
    pub weeks: u32,
    pub before: PeriodStats,
    pub after: PeriodStats,
    pub launchpad: PeriodStats,
    pub other: PeriodStats,
}

struct C {
    hash: String,
    time: i64,
    subject: String,
    files: Vec<(String, u64)>,
}

fn git(repo: &Path, args: &[&str]) -> Result<String, InsightsError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    if let Some(parent) = std::path::absolute(repo)
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let out = cmd
        .output()
        .map_err(|e| InsightsError::Git(e.to_string()))?;
    if !out.status.success() {
        return Err(InsightsError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn commits(repo: &Path) -> Result<Vec<C>, InsightsError> {
    let out = git(
        repo,
        &[
            "-c",
            "core.quotepath=false",
            "log",
            "--no-merges",
            "--max-count=20000",
            "--numstat",
            "--format=%x1e%H%x1f%ct%x1f%s",
        ],
    )?;
    let mut v = Vec::new();
    for rec in out.split('\u{1e}') {
        let mut lines = rec.lines();
        let Some(h) = lines.next() else { continue };
        let p: Vec<&str> = h.split('\u{1f}').collect();
        if p.len() < 3 {
            continue;
        }
        let files = lines
            .filter_map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                (c.len() >= 3).then(|| {
                    (
                        c[2].to_string(),
                        c[0].parse::<u64>().unwrap_or(0) + c[1].parse::<u64>().unwrap_or(0),
                    )
                })
            })
            .collect();
        v.push(C {
            hash: p[0].into(),
            time: p[1].parse().unwrap_or(0),
            subject: p[2].into(),
            files,
        });
    }
    v.sort_by_key(|c| c.time);
    Ok(v)
}

/// Commits brought in by merges whose subject starts with `Merge lp/`.
fn launchpad_commits(repo: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    let Ok(merges) = git(repo, &["log", "--merges", "--format=%H%x1f%s"]) else {
        return out;
    };
    for l in merges.lines() {
        let Some((h, s)) = l.split_once('\u{1f}') else {
            continue;
        };
        if !s.starts_with("Merge lp/") {
            continue;
        }
        if let Ok(list) = git(repo, &["log", "--format=%H", &format!("{h}^1..{h}^2")]) {
            out.extend(list.lines().map(str::to_string));
        }
    }
    out
}

fn adoption_time(repo: &Path) -> Option<i64> {
    let text = std::fs::read_to_string(repo.join(".launchpad").join("ledger.jsonl")).ok()?;
    text.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| {
            v.pointer("/entry/at_unix_ms")
                .or_else(|| v.get("at_unix_ms"))
                .and_then(serde_json::Value::as_i64)
                .map(|ms| ms / 1000)
                .or_else(|| v.pointer("/entry/at").and_then(serde_json::Value::as_i64))
        })
        .min()
}

fn stats(all: &[C], pick: &[usize], weeks: f64, rework: &[bool]) -> PeriodStats {
    let n = pick.len();
    if n == 0 {
        return PeriodStats::default();
    }
    let mut sizes: Vec<f64> = pick
        .iter()
        .map(|&i| all[i].files.iter().map(|f| f.1).sum::<u64>() as f64)
        .collect();
    sizes.sort_by(|a, b| a.total_cmp(b));
    let med = if n % 2 == 1 {
        sizes[n / 2]
    } else {
        (sizes[n / 2 - 1] + sizes[n / 2]) / 2.0
    };
    let p90 = sizes[(((n as f64) - 1.0) * 0.9).round() as usize];
    let tests = pick
        .iter()
        .filter(|&&i| all[i].files.iter().any(|f| lp_repo::is_test_path(&f.0)))
        .count();
    let reverts = pick
        .iter()
        .filter(|&&i| {
            all[i].subject.starts_with("Revert \"")
                || all[i].subject.contains("This reverts commit")
        })
        .count();
    let rw = pick.iter().filter(|&&i| rework[i]).count();
    PeriodStats {
        commits: n,
        commits_per_week: n as f64 / weeks.max(1.0 / 7.0),
        median_lines: med,
        p90_lines: p90,
        with_tests_share: tests as f64 / n as f64,
        revert_share: reverts as f64 / n as f64,
        rework_share: rw as f64 / n as f64,
    }
}

/// Before/after adoption (the first Launchpad ledger entry, or `until`) over `weeks`, and
/// Launchpad's merged work versus the rest since adoption.
pub fn impact(repo: &Path, weeks: u32, until: Option<i64>) -> Result<Impact, InsightsError> {
    let all = commits(repo)?;
    if all.is_empty() {
        return Err(InsightsError::Empty("no commits".into()));
    }
    // rework: a fix touching a file another commit changed in the previous 14 days
    let mut last: HashMap<&str, i64> = HashMap::new();
    let mut rework = vec![false; all.len()];
    for (i, c) in all.iter().enumerate() {
        if classify_title(&c.subject) == WorkClass::Fix {
            rework[i] = c.files.iter().any(|f| {
                last.get(f.0.as_str())
                    .is_some_and(|&t| c.time - t <= 14 * 86_400)
            });
        }
        for f in &c.files {
            last.insert(f.0.as_str(), c.time);
        }
    }
    let adoption = until.or_else(|| adoption_time(repo));
    let now = all.last().map_or(0, |c| c.time);
    let split = adoption.unwrap_or(now);
    let from = split - i64::from(weeks) * 7 * 86_400;
    let lp = launchpad_commits(repo);
    let before: Vec<usize> = (0..all.len())
        .filter(|&i| all[i].time >= from && all[i].time < split)
        .collect();
    let after: Vec<usize> = (0..all.len())
        .filter(|&i| all[i].time >= split && adoption.is_some())
        .collect();
    let after_weeks = ((now - split).max(86_400) as f64) / (7.0 * 86_400.0);
    let lp_idx: Vec<usize> = after
        .iter()
        .copied()
        .filter(|&i| lp.contains(&all[i].hash))
        .collect();
    let other: Vec<usize> = after
        .iter()
        .copied()
        .filter(|&i| !lp.contains(&all[i].hash))
        .collect();
    Ok(Impact {
        adoption_at: adoption,
        weeks,
        before: stats(&all, &before, f64::from(weeks), &rework),
        after: stats(&all, &after, after_weeks, &rework),
        launchpad: stats(&all, &lp_idx, after_weeks, &rework),
        other: stats(&all, &other, after_weeks, &rework),
    })
}

/// The impact as Markdown, with sample sizes and plain readings.
pub fn impact_markdown(i: &Impact) -> String {
    let col = |s: &PeriodStats| s.commits;
    let mut o = String::from("# Impact\n\n");
    if i.adoption_at.is_none() {
        o.push_str(
            "No Launchpad runs recorded yet: this is the baseline to compare against later.\n\n",
        );
    }
    o.push_str("| | Before | After | Launchpad work | Other work |\n|---|---|---|---|---|\n");
    let rows: [(&str, fn(&PeriodStats) -> String); 6] = [
        ("Commits per week", |s| format!("{:.1}", s.commits_per_week)),
        ("Median change (lines)", |s| {
            format!("{:.0}", s.median_lines)
        }),
        ("90th percentile change", |s| format!("{:.0}", s.p90_lines)),
        ("Changes with tests", |s| {
            format!("{:.0}%", s.with_tests_share * 100.0)
        }),
        ("Reverted", |s| format!("{:.1}%", s.revert_share * 100.0)),
        ("Reworked within 2 weeks", |s| {
            format!("{:.0}%", s.rework_share * 100.0)
        }),
    ];
    for (label, f) in rows {
        let cell = |s: &PeriodStats| {
            if s.commits < 10 {
                "too few".to_string()
            } else {
                f(s)
            }
        };
        o.push_str(&format!(
            "| {label} | {} | {} | {} | {} |\n",
            cell(&i.before),
            cell(&i.after),
            cell(&i.launchpad),
            cell(&i.other)
        ));
    }
    o.push_str(&format!(
        "| Sample (commits) | {} | {} | {} | {} |\n\n",
        col(&i.before),
        col(&i.after),
        col(&i.launchpad),
        col(&i.other)
    ));
    if i.after.commits >= 10 && i.before.commits >= 10 {
        let d = |a: f64, b: f64| if b == 0.0 { 0.0 } else { (a - b) / b * 100.0 };
        o.push_str(&format!(
            "Since adoption, throughput changed {:+.0}%, the share of changes with tests {:+.0} points, and rework {:+.0} points.\n",
            d(i.after.commits_per_week, i.before.commits_per_week),
            (i.after.with_tests_share - i.before.with_tests_share) * 100.0,
            (i.after.rework_share - i.before.rework_share) * 100.0
        ));
    }
    o.push_str("\nNumbers come from git history alone; columns with fewer than 10 commits are not compared.\n");
    o
}
