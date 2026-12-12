//! Team measures: whether the team is faster, not just busier. All five are measured on
//! changes, never on people, and against the team's own past.
//!
//! 1. Trusted changes per week: changes that did not need a follow-up fix within 14 days.
//! 2. Follow-up fixes per change.
//! 3. Share of changes checked against the confirmed house style before they were made.
//! 4. Newcomer time to a first safe change: days from someone's first change to their first
//!    change that needed no follow-up fix.
//! 5. Review time per change, from merged pull requests (needs GitHub; otherwise said so).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

pub const CHECKS_FILE: &str = ".launchpad/checks.jsonl";
const FIX_WINDOW_SECS: i64 = 14 * 86_400;

/// One house-style check run, recorded so measure 3 can be computed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckRun {
    pub at_unix_ms: u64,
    /// The commit the change was compared with.
    pub head: String,
    pub passed: bool,
    pub rules: usize,
}

pub fn record_check(root: &Path, head: &str, passed: bool, rules: usize) {
    let run = CheckRun {
        at_unix_ms: crate::record::now_ms(),
        head: head.to_string(),
        passed,
        rules,
    };
    let p = root.join(CHECKS_FILE);
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let (Ok(line), Ok(mut f)) = (
        serde_json::to_string(&run),
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p),
    ) {
        let _ = writeln!(f, "{line}");
    }
}

fn checks(root: &Path) -> Vec<CheckRun> {
    std::fs::read_to_string(root.join(CHECKS_FILE))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Week {
    /// Monday of the week, YYYY-MM-DD (UTC).
    pub week: String,
    pub changes: usize,
    pub trusted: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measures {
    pub days: u32,
    pub changes: usize,
    pub trusted_per_week: f64,
    pub follow_up_fix_rate: f64,
    /// None when no check has ever been recorded.
    pub checked_share: Option<f64>,
    pub newcomers: usize,
    pub newcomer_median_days: Option<f64>,
    /// None without GitHub data.
    pub review_median_hours: Option<f64>,
    pub reviewed_pull_requests: usize,
    pub weeks: Vec<Week>,
    pub notes: Vec<String>,
}

struct Change {
    parent: Option<String>,
    author: String,
    at: i64,
    fix: bool,
    files: Vec<String>,
}

fn is_source(f: &str) -> bool {
    let lower = f.to_lowercase();
    !(lower.ends_with(".md")
        || lower.ends_with(".txt")
        || lower.starts_with("docs/")
        || lower.contains("/tests/")
        || lower.starts_with("tests/")
        || lower.contains("test_")
        || lower.contains("_test."))
}

fn history(root: &Path, since_days: Option<u32>) -> Vec<Change> {
    let mut args = vec![
        "log".to_string(),
        "--no-merges".into(),
        "--name-only".into(),
        "--format=@@%H %P%x09%at%x09%aE%x09%s".into(),
    ];
    if let Some(d) = since_days {
        args.push(format!("--since={d}.days"));
    }
    let out = Command::new("git").arg("-C").arg(root).args(&args).output();
    let text = out
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let mut changes = Vec::new();
    for block in text.split("@@").filter(|b| !b.trim().is_empty()) {
        let mut lines = block.lines();
        let Some(head) = lines.next() else { continue };
        let mut parts = head.split('\t');
        let ids = parts.next().unwrap_or("");
        let at: i64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let author = parts.next().unwrap_or("").to_lowercase();
        let subject = parts.next().unwrap_or("");
        let mut idp = ids.split(' ');
        let _sha = idp.next();
        let parent = idp.next().map(str::to_string).filter(|s| !s.is_empty());
        changes.push(Change {
            parent,
            author,
            at,
            fix: lp_learn::classify_title(subject) == lp_learn::WorkClass::Fix,
            files: lines
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect(),
        });
    }
    changes.sort_by_key(|c| c.at);
    changes
}

/// For each change (oldest first), whether a later fix touched one of its source files
/// within 14 days.
fn followed_by_fix(changes: &[Change]) -> Vec<bool> {
    changes
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let src: BTreeSet<&String> = c.files.iter().filter(|f| is_source(f)).collect();
            if src.is_empty() {
                return false;
            }
            changes[i + 1..]
                .iter()
                .take_while(|l| l.at - c.at <= FIX_WINDOW_SECS)
                .any(|l| l.fix && l.files.iter().any(|f| src.contains(f)))
        })
        .collect()
}

fn monday(at: i64) -> String {
    // Days since 1970-01-01 (a Thursday); Monday is 3 days earlier in the cycle.
    let days = at.div_euclid(86_400);
    let monday = days - (days + 3).rem_euclid(7);
    civil(monday)
}

/// YYYY-MM-DD for days since the epoch (Howard Hinnant's algorithm).
fn civil(z: i64) -> String {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    Some(if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    })
}

fn round(x: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    (x * f).round() / f
}

/// Review times from merged pull requests: hours from opening to merge.
pub fn review_hours_from_json(text: &str) -> Vec<f64> {
    let Ok(serde_json::Value::Array(prs)) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    prs.iter()
        .filter_map(|p| {
            let created = parse_time(p.get("created_at")?.as_str()?)?;
            let merged = parse_time(p.get("merged_at")?.as_str()?)?;
            (merged >= created).then(|| (merged - created) as f64 / 3600.0)
        })
        .collect()
}

/// Seconds since the epoch from `YYYY-MM-DDTHH:MM:SSZ`.
fn parse_time(s: &str) -> Option<i64> {
    let (date, time) = s.trim_end_matches('Z').split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time
        .split(':')
        .map(|x| x.split('.').next().and_then(|v| v.parse::<i64>().ok()));
    let (hh, mm, ss) = (t.next()??, t.next()??, t.next().flatten().unwrap_or(0));
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// Fetch merged pull requests through `gh`, or None when GitHub is not reachable.
pub fn review_hours_from_github(root: &Path) -> Option<Vec<f64>> {
    let url = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()?;
    let url = String::from_utf8_lossy(&url.stdout).trim().to_string();
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("git@github.com:"))?;
    let slug = rest.trim_end_matches('/').trim_end_matches(".git");
    let out = Command::new("gh")
        .args([
            "api",
            &format!("repos/{slug}/pulls?state=closed&per_page=100"),
        ])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| review_hours_from_json(&String::from_utf8_lossy(&out.stdout)))
}

/// The five measures over the last `days`, with review times if given.
pub fn measure(root: &Path, days: u32, review_hours: Option<Vec<f64>>) -> Measures {
    let all = history(root, None);
    let fixed_all = followed_by_fix(&all);
    let now = all.last().map_or(0, |c| c.at);
    let since = now - i64::from(days) * 86_400;
    let mut notes = Vec::new();

    let window: Vec<(usize, &Change)> = all
        .iter()
        .enumerate()
        .filter(|(_, c)| c.at >= since)
        .collect();
    let n = window.len();
    let trusted = window.iter().filter(|(i, _)| !fixed_all[*i]).count();
    let weeks_span = (f64::from(days) / 7.0).max(1.0);
    let mut by_week: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for (i, c) in &window {
        let e = by_week.entry(monday(c.at)).or_default();
        e.0 += 1;
        if !fixed_all[*i] {
            e.1 += 1;
        }
    }
    let recent_cut = now - FIX_WINDOW_SECS;
    if window.iter().any(|(_, c)| c.at > recent_cut) {
        notes.push("Changes from the last 14 days may still get a follow-up fix.".into());
    }

    // 3: checked share.
    let runs = checks(root);
    let checked_share = if runs.is_empty() {
        notes.push(
            "No house-style checks recorded yet: run `launchpad conventions --check`.".into(),
        );
        None
    } else {
        let passed: BTreeSet<&str> = runs
            .iter()
            .filter(|r| r.passed)
            .map(|r| r.head.as_str())
            .collect();
        let checked = window
            .iter()
            .filter(|(_, c)| c.parent.as_deref().is_some_and(|p| passed.contains(p)))
            .count();
        Some(if n == 0 {
            0.0
        } else {
            round(checked as f64 / n as f64, 2)
        })
    };

    // 4: newcomers.
    let mut first: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, c) in all.iter().enumerate() {
        first.entry(c.author.as_str()).or_insert(i);
    }
    let mut newcomer_days = Vec::new();
    for (author, &fi) in &first {
        if all[fi].at < since {
            continue;
        }
        if let Some((_, safe)) = all
            .iter()
            .enumerate()
            .skip(fi)
            .find(|(i, c)| c.author.as_str() == *author && !fixed_all[*i])
        {
            newcomer_days.push((safe.at - all[fi].at) as f64 / 86_400.0);
        }
    }
    if newcomer_days.len() < 3 {
        notes.push(format!(
            "Only {} newcomer{} in the window: too few to read much into.",
            newcomer_days.len(),
            if newcomer_days.len() == 1 { "" } else { "s" }
        ));
    }

    // 5: review time.
    let (review_median_hours, reviewed) = match review_hours {
        Some(h) => (median(h.clone()).map(|m| round(m, 1)), h.len()),
        None => {
            notes.push("Review time needs GitHub: run with --github.".into());
            (None, 0)
        }
    };

    Measures {
        days,
        changes: n,
        trusted_per_week: round(trusted as f64 / weeks_span, 1),
        follow_up_fix_rate: if n == 0 {
            0.0
        } else {
            round((n - trusted) as f64 / n as f64, 3)
        },
        checked_share,
        newcomers: newcomer_days.len(),
        newcomer_median_days: median(newcomer_days).map(|d| round(d, 1)),
        review_median_hours,
        reviewed_pull_requests: reviewed,
        weeks: by_week
            .into_iter()
            .map(|(week, (changes, trusted))| Week {
                week,
                changes,
                trusted,
            })
            .collect(),
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_times_round_trip() {
        assert_eq!(civil(0), "1970-01-01");
        assert_eq!(monday(0), "1969-12-29");
        assert_eq!(parse_time("1970-01-02T00:00:00Z"), Some(86_400));
        assert_eq!(
            parse_time("2026-12-12T10:30:00Z").map(|t| civil(t / 86_400)),
            Some("2026-12-12".into())
        );
    }

    #[test]
    fn review_hours_come_from_merged_pull_requests() {
        let json = r#"[{"created_at":"2026-01-01T00:00:00Z","merged_at":"2026-01-01T06:00:00Z"},
                       {"created_at":"2026-01-01T00:00:00Z","merged_at":null}]"#;
        assert_eq!(review_hours_from_json(json), vec![6.0]);
    }
}
