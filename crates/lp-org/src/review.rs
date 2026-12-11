//! Review routing by risk (ORG-06) and review time per decision class and team (ORG-07).

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use crate::{git, ledger_entries, people::People};

/// Where a verified change goes for review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Route {
    /// Machine-verifiable and small: a reviewer checks the evidence, not every line.
    Evidence,
    /// Line-by-line review by these people.
    Approvers {
        /// Named approvers (may be empty when no people are defined).
        names: Vec<String>,
        /// The owning team, when known.
        team: Option<String>,
    },
}

/// Route a change by its packet's risk and flags and the files it touches.
pub fn route(people: &People, risk: &str, flags: &[String], files: &[String]) -> (Route, String) {
    if risk == "low" && flags.is_empty() {
        return (
            Route::Evidence,
            "low risk, every check machine-verified: an evidence review is enough".to_string(),
        );
    }
    let team = people.team_of_files(files);
    let names = people.approvers(team.as_deref());
    let why = if flags.is_empty() {
        format!("{risk} risk")
    } else {
        format!("{risk} risk: {}", flags.join("; "))
    };
    (Route::Approvers { names, team }, why)
}

/// One line of the review-time table.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReviewTime {
    /// Decision class (the workflow that delivered the change).
    pub class: String,
    /// Owning team, or `-`.
    pub team: String,
    /// Changes measured.
    pub n: usize,
    /// Median hours from verified to merged.
    pub median_hours: f64,
    /// 90th percentile hours.
    pub p90_hours: f64,
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// Merges of Launchpad branches: work item → (merge commit, unix seconds).
pub fn lp_merges(repo: &Path) -> BTreeMap<String, (String, u64)> {
    let mut out = BTreeMap::new();
    let log = git(
        repo,
        &["log", "--merges", "--format=%H%x1f%ct%x1f%s", "-n", "5000"],
    )
    .unwrap_or_default();
    for line in log.lines() {
        let mut f = line.split('\x1f');
        let (Some(h), Some(t), Some(s)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        if let Some(i) = s.find("lp/") {
            let id: String = s[i + 3..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !id.is_empty() {
                out.entry(id)
                    .or_insert((h.to_string(), t.parse().unwrap_or(0)));
            }
        }
    }
    out
}

/// Review time (verified → merged) per decision class and team, from the ledger and git.
pub fn review_times(repo: &Path) -> Vec<ReviewTime> {
    let people = People::load(repo).unwrap_or_default();
    let merges = lp_merges(repo);
    let mut groups: BTreeMap<(String, String), Vec<f64>> = BTreeMap::new();
    for e in ledger_entries(repo) {
        if e.entry.outcome != lp_ledger::Outcome::Accepted {
            continue;
        }
        let Some((commit, merged_s)) = merges.get(&e.entry.work_item) else {
            continue;
        };
        let verified_s = e.entry.at_unix_ms / 1000;
        if *merged_s < verified_s {
            continue;
        }
        let files: Vec<String> = git(
            repo,
            &["diff", "--name-only", &format!("{commit}^1"), commit],
        )
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
        let team = people.team_of_files(&files).unwrap_or_else(|| "-".into());
        let class = e
            .entry
            .work_class
            .clone()
            .unwrap_or_else(|| "unknown".into());
        groups
            .entry((class, team))
            .or_default()
            .push((merged_s - verified_s) as f64 / 3600.0);
    }
    groups
        .into_iter()
        .map(|((class, team), mut v)| {
            v.sort_by(f64::total_cmp);
            ReviewTime {
                class,
                team,
                n: v.len(),
                median_hours: percentile(&v, 0.5),
                p90_hours: percentile(&v, 0.9),
            }
        })
        .collect()
}

/// The review-time table in Markdown, with a plain warning when there is too little data.
pub fn review_times_markdown(rows: &[ReviewTime]) -> String {
    let mut out = String::from("# Review time (verified → merged)\n\n");
    if rows.is_empty() {
        out.push_str("No merged Launchpad changes yet: nothing to measure.\n");
        return out;
    }
    out.push_str("| Class | Team | Changes | Median h | p90 h |\n|---|---|---|---|---|\n");
    for r in rows {
        out.push_str(&format!(
            "| {} | {} | {} | {:.1} | {:.1} |\n",
            r.class, r.team, r.n, r.median_hours, r.p90_hours
        ));
    }
    let total: usize = rows.iter().map(|r| r.n).sum();
    if total < 10 {
        out.push_str(&format!(
            "\nOnly {total} merged changes: too few to conclude anything about trends.\n"
        ));
    }
    out
}
