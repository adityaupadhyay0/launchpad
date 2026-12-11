//! Delivery metrics (the four DORA keys plus rework) from git and Launchpad's own records.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use lp_ledger::FileLedger;
use serde::{Deserialize, Serialize};

use crate::{LearnError, WorkClass, classify_title};

/// Fewer data points than this never produce a number.
const MIN_POINTS: usize = 3;
const REWORK_WINDOW_SECS: i64 = 14 * 86_400;
const FAILURE_WINDOW_SECS: i64 = 7 * 86_400;

/// Metrics for one side of the split (Launchpad work or other work).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Side {
    /// Merge commits on the base branch in the window.
    pub merges: usize,
    /// Number of lead-time data points (merges, plus direct pushes for other work).
    pub lead_samples: usize,
    /// Median lead time for changes in hours; `None` when too few points.
    pub lead_time_median_hours: Option<f64>,
    /// 90th percentile lead time in hours; `None` when too few points.
    pub lead_time_p90_hours: Option<f64>,
    /// Number of incident restores measured.
    pub restores: usize,
    /// Median time to restore in hours; `None` when too few points.
    pub restore_median_hours: Option<f64>,
    /// Commits considered for rework.
    pub commits: usize,
    /// Commits that were rework (a fix to something changed in the previous two weeks).
    pub reworked: usize,
    /// Share of commits that were rework; `None` when too few commits.
    pub rework_rate: Option<f64>,
}

/// Delivery metrics over a window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Delivery {
    /// Window in days.
    pub days: u32,
    /// Tag pattern used for deployments.
    pub tag_pattern: String,
    /// Matching tags in the window.
    pub deployments: usize,
    /// Deployments per week.
    pub deploys_per_week: Option<f64>,
    /// Launchpad deploy ledger entries in the window.
    pub ledger_deploys: usize,
    /// Deployments followed within 7 days by a revert or a fix.
    pub failed_deployments: usize,
    /// Share of deployments that failed; `None` when too few deployments.
    pub change_failure_rate: Option<f64>,
    /// Launchpad work.
    pub launchpad: Side,
    /// Everything else.
    pub other: Side,
}

struct Commit {
    parents: Vec<String>,
    ct: i64,
    subject: String,
    files: Vec<String>,
}

fn run_git(repo: &Path, args: &[&str]) -> Result<String, LearnError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    if let Some(parent) = repo.parent() {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let out = cmd.output().map_err(|e| LearnError::Io(e.to_string()))?;
    if !out.status.success() {
        return Err(LearnError::Io(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) => (0..=text.len()).any(|i| glob(rest, &text[i..])),
        Some((b'?', rest)) => !text.is_empty() && glob(rest, &text[1..]),
        Some((c, rest)) => text.first() == Some(c) && glob(rest, &text[1..]),
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn median(sorted: &[f64]) -> f64 {
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

fn sorted(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(f64::total_cmp);
    v
}

fn parse_log(raw: &str) -> Vec<Commit> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for block in raw.split('\u{1e}').skip(1) {
        let mut lines = block.lines();
        let Some(head) = lines.next() else { continue };
        let mut f = head.split('\u{1f}');
        let hash = f.next().unwrap_or("").to_string();
        let parents = f
            .next()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let ct = f.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let subject = f.next().unwrap_or("").to_string();
        if !seen.insert(hash) {
            continue;
        }
        let files = lines
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        out.push(Commit {
            parents,
            ct,
            subject,
            files,
        });
    }
    out
}

#[derive(Default)]
struct Acc {
    side: Side,
    lead: Vec<f64>,
    restore: Vec<f64>,
}

impl Acc {
    fn finish(mut self) -> Side {
        let lead = sorted(self.lead);
        self.side.lead_samples = lead.len();
        if lead.len() >= MIN_POINTS {
            self.side.lead_time_median_hours = Some(median(&lead));
            self.side.lead_time_p90_hours = Some(percentile(&lead, 0.9));
        }
        let restore = sorted(self.restore);
        self.side.restores = restore.len();
        if restore.len() >= MIN_POINTS {
            self.side.restore_median_hours = Some(median(&restore));
        }
        if self.side.commits >= MIN_POINTS {
            self.side.rework_rate = Some(self.side.reworked as f64 / self.side.commits as f64);
        }
        self.side
    }
}

/// Compute delivery metrics over the last `days` days of the current branch's first-parent history.
pub fn delivery(repo: &Path, days: u32, tag_pattern: &str) -> Result<Delivery, LearnError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let cutoff = now - i64::from(days) * 86_400;

    let raw = run_git(
        repo,
        &[
            "log",
            "--first-parent",
            "-m",
            "--name-only",
            "--format=%x1e%H%x1f%P%x1f%ct%x1f%s",
        ],
    )?;
    let mut commits = parse_log(&raw);
    commits.reverse(); // oldest first

    let mut lp = Acc::default();
    let mut other = Acc::default();
    // Per commit: does it count as a fix (for rework and failure detection)?
    let mut fixes = vec![false; commits.len()];
    let mut last_touch: HashMap<String, i64> = HashMap::new();

    for (i, c) in commits.iter().enumerate() {
        let in_window = c.ct >= cutoff;
        let is_merge = c.parents.len() > 1;
        let is_lp = is_merge && c.subject.contains("lp/");
        let mut fix = !is_merge && classify_title(&c.subject) == WorkClass::Fix;
        let mut lead = None;
        if is_merge && in_window {
            let mut args = vec![
                "log".to_string(),
                "--format=%at%x1f%s".to_string(),
                format!("^{}", c.parents[0]),
            ];
            args.extend(c.parents[1..].iter().cloned());
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let text = run_git(repo, &args)?;
            let mut earliest: Option<i64> = None;
            for line in text.lines() {
                if let Some((at, subject)) = line.split_once('\u{1f}') {
                    if let Ok(at) = at.parse::<i64>() {
                        earliest = Some(earliest.map_or(at, |e| e.min(at)));
                    }
                    if classify_title(subject) == WorkClass::Fix {
                        fix = true;
                    }
                }
            }
            lead = Some(earliest.map_or(0.0, |e| ((c.ct - e).max(0)) as f64 / 3600.0));
        } else if !is_merge && !c.parents.is_empty() && in_window {
            lead = Some(0.0);
        }
        fixes[i] = fix;

        if in_window {
            let acc = if is_lp { &mut lp } else { &mut other };
            if is_merge {
                acc.side.merges += 1;
            }
            if let Some(l) = lead {
                acc.lead.push(l);
            }
            acc.side.commits += 1;
            if fix
                && c.files.iter().any(|f| {
                    last_touch
                        .get(f)
                        .is_some_and(|t| c.ct - t <= REWORK_WINDOW_SECS)
                })
            {
                acc.side.reworked += 1;
            }
        }
        for f in &c.files {
            last_touch.insert(f.clone(), c.ct);
        }
    }

    // Ledger: incident runs and deploys.
    let mut ledger_deploys = 0;
    let ledger_path = repo.join(".launchpad").join("ledger.jsonl");
    if ledger_path.exists() {
        let entries = FileLedger::open(&ledger_path)
            .entries()
            .map_err(|e| LearnError::Ledger(e.to_string()))?;
        for le in entries {
            let e = le.entry;
            let start = (e.at_unix_ms / 1000) as i64;
            match e.work_class.as_deref() {
                Some("deploy") if start >= cutoff => ledger_deploys += 1,
                Some("incident") => {
                    let needle = format!("'lp/{}'", e.work_item);
                    if let Some(m) = commits.iter().find(|c| {
                        c.parents.len() > 1 && c.ct >= cutoff && c.subject.contains(&needle)
                    }) {
                        lp.restore.push((m.ct - start).max(0) as f64 / 3600.0);
                    }
                }
                _ => {}
            }
        }
    }

    // Deployments: tags matching the pattern.
    let tag_list = run_git(
        repo,
        &["for-each-ref", "--format=%(refname:short)", "refs/tags"],
    )?;
    let mut tags: Vec<(i64, String, String)> = Vec::new();
    for name in tag_list.lines().map(str::trim).filter(|n| !n.is_empty()) {
        if !glob(tag_pattern.as_bytes(), name.as_bytes()) {
            continue;
        }
        let info = run_git(repo, &["log", "-1", "--format=%ct%x1f%H", name])?;
        if let Some((ct, hash)) = info.trim().split_once('\u{1f}')
            && let Ok(ct) = ct.parse::<i64>()
        {
            tags.push((ct, name.to_string(), hash.to_string()));
        }
    }
    tags.sort();

    let mut failed = 0;
    let mut deployments = 0;
    for (i, (t, _, hash)) in tags.iter().enumerate() {
        if *t < cutoff {
            continue;
        }
        deployments += 1;
        let files_raw = if i > 0 {
            run_git(repo, &["diff", "--name-only", &tags[i - 1].2, hash])
        } else {
            run_git(repo, &["diff", "--name-only", &format!("{hash}^"), hash])
        }
        .unwrap_or_default();
        let files: Vec<&str> = files_raw.lines().collect();
        let bad = commits.iter().enumerate().any(|(j, c)| {
            c.ct > *t
                && c.ct <= t + FAILURE_WINDOW_SECS
                && (c.subject.starts_with("Revert")
                    || (fixes[j] && c.files.iter().any(|f| files.contains(&f.as_str()))))
        });
        if bad {
            failed += 1;
        }
    }

    let earliest = commits.first().map_or(now, |c| c.ct);
    let weeks = ((now - cutoff.max(earliest)) as f64 / 604_800.0).max(1.0);

    Ok(Delivery {
        days,
        tag_pattern: tag_pattern.to_string(),
        deployments,
        deploys_per_week: (deployments > 0).then(|| deployments as f64 / weeks),
        ledger_deploys,
        failed_deployments: failed,
        change_failure_rate: (deployments >= MIN_POINTS)
            .then(|| f64::from(failed as u32) / deployments as f64),
        launchpad: lp.finish(),
        other: other.finish(),
    })
}

fn hours(v: Option<f64>, n: usize) -> String {
    match v {
        Some(h) => format!("{h:.1} h (n={n})"),
        None if n == 0 => "n/a (n=0)".to_string(),
        None => format!("too few (n={n})"),
    }
}

fn percent(v: Option<f64>, n: usize) -> String {
    match v {
        Some(r) => format!("{:.0}% (n={n})", r * 100.0),
        None => format!("too few (n={n})"),
    }
}

/// Format delivery metrics as Markdown.
pub fn delivery_markdown(d: &Delivery) -> String {
    let mut out = format!(
        "# Delivery metrics\n\nLast {} days. A number needs at least {MIN_POINTS} data points; otherwise it says `too few`.\n\n",
        d.days
    );
    out.push_str("| Metric | Launchpad | Other |\n|---|---|---|\n");
    let row = |name: &str, a: String, b: String| format!("| {name} | {a} | {b} |\n");
    out.push_str(&row(
        "Lead time, median",
        hours(d.launchpad.lead_time_median_hours, d.launchpad.lead_samples),
        hours(d.other.lead_time_median_hours, d.other.lead_samples),
    ));
    out.push_str(&row(
        "Lead time, p90",
        hours(d.launchpad.lead_time_p90_hours, d.launchpad.lead_samples),
        hours(d.other.lead_time_p90_hours, d.other.lead_samples),
    ));
    out.push_str(&row(
        "Time to restore, median",
        hours(d.launchpad.restore_median_hours, d.launchpad.restores),
        hours(d.other.restore_median_hours, d.other.restores),
    ));
    out.push_str(&row(
        "Rework rate",
        percent(d.launchpad.rework_rate, d.launchpad.commits),
        percent(d.other.rework_rate, d.other.commits),
    ));
    out.push_str(&row(
        "Merges",
        d.launchpad.merges.to_string(),
        d.other.merges.to_string(),
    ));
    out.push_str(&format!(
        "\nDeployments (tags `{}`): {} (n={}){}\n",
        d.tag_pattern,
        d.deployments,
        d.deployments,
        match d.deploys_per_week {
            Some(w) => format!(", {w:.2} per week"),
            None => String::new(),
        }
    ));
    if d.ledger_deploys > 0 {
        out.push_str(&format!(
            "Launchpad deploy ledger entries: {}\n",
            d.ledger_deploys
        ));
    }
    out.push_str(&format!(
        "Change failure rate: {}\n",
        percent(d.change_failure_rate, d.deployments)
    ));
    out
}
