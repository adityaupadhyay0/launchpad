//! Graduated autonomy (ORG-08) and escaped defects (ORG-09, ORG-12).
//!
//! Launchpad only proposes: raising a class's autonomy when its record earns it, lowering it
//! when a defect is traced back to it. An admin decides. Until then a class with a traced
//! defect requires a person's approval before its changes are verified.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::people::{People, record};
use crate::review::lp_merges;
use crate::{OrgError, git, ledger_entries, now_ms};

/// The autonomy ladder, lowest first (mirrors `lp_core::AutonomyLevel`).
pub const LEVELS: [&str; 3] = ["propose_and_wait", "decide_with_veto", "decide_and_log"];

/// When a class has earned more autonomy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thresholds {
    /// At least this many recorded runs.
    pub min_runs: usize,
    /// At least this share of accepted runs passed on the first attempt.
    pub min_first_try: f64,
    /// No traced defect in this many days.
    pub window_days: u64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            min_runs: 20,
            min_first_try: 0.8,
            window_days: 30,
        }
    }
}

/// One class's standing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClassState {
    /// Current level (one of [`LEVELS`]).
    #[serde(default = "default_level")]
    pub level: String,
    /// True after a traced defect, until an admin decides.
    #[serde(default)]
    pub require_approval: bool,
    /// Why, in words.
    #[serde(default)]
    pub reason: String,
    /// Who decided last.
    #[serde(default)]
    pub decided_by: Option<String>,
}

fn default_level() -> String {
    LEVELS[0].to_string()
}

/// `.launchpad/autonomy.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Autonomy {
    /// Thresholds for raising autonomy.
    #[serde(default)]
    pub thresholds: Thresholds,
    /// Per-class state.
    #[serde(default)]
    pub classes: BTreeMap<String, ClassState>,
}

fn autonomy_path(repo: &Path) -> PathBuf {
    repo.join(".launchpad").join("autonomy.toml")
}

impl Autonomy {
    /// Load, or defaults.
    pub fn load(repo: &Path) -> Result<Self, OrgError> {
        match std::fs::read_to_string(autonomy_path(repo)) {
            Ok(t) => {
                toml::from_str(&t).map_err(|e| OrgError::Invalid(format!("autonomy.toml: {e}")))
            }
            Err(_) => Ok(Self::default()),
        }
    }

    /// Save.
    pub fn save(&self, repo: &Path) -> Result<(), OrgError> {
        let text = toml::to_string_pretty(self).map_err(|e| OrgError::Invalid(e.to_string()))?;
        std::fs::create_dir_all(repo.join(".launchpad"))?;
        std::fs::write(autonomy_path(repo), text)?;
        Ok(())
    }

    /// A class's state (default: the lowest level).
    pub fn state(&self, class: &str) -> ClassState {
        self.classes.get(class).cloned().unwrap_or(ClassState {
            level: default_level(),
            ..Default::default()
        })
    }
}

/// Whether work in `class` must stop for a person's approval (ORG-09).
pub fn requires_approval(repo: &Path, class: &str) -> bool {
    Autonomy::load(repo)
        .map(|a| a.state(class).require_approval)
        .unwrap_or(false)
}

/// A proposed change of autonomy, for an admin to decide.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    /// Decision class.
    pub class: String,
    /// `raise` or `lower`.
    pub change: String,
    /// Current level.
    pub from: String,
    /// Proposed level.
    pub to: String,
    /// The evidence, in words.
    pub reason: String,
}

/// One class's record.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Record {
    /// Recorded runs.
    pub runs: usize,
    /// Accepted runs.
    pub accepted: usize,
    /// Accepted on the first attempt.
    pub first_try: usize,
    /// Defects traced to the class within the window.
    pub recent_defects: usize,
}

/// Each class's record from the scorecard and the defect log.
pub fn records(repo: &Path, window_days: u64) -> BTreeMap<String, Record> {
    let mut out: BTreeMap<String, Record> = BTreeMap::new();
    for row in lp_learn::scorecard(repo).unwrap_or_default() {
        let r = out.entry(row.workflow.clone()).or_default();
        r.runs += row.runs;
        r.accepted += row.accepted;
        r.first_try += row.first_try;
    }
    let since = now_ms().saturating_sub(window_days * 86_400_000);
    for d in defects(repo) {
        if d.at_unix_ms >= since {
            out.entry(d.class.clone()).or_default().recent_defects += 1;
        }
    }
    out
}

/// Proposals from the evidence: raise classes that earned it, lower classes with defects.
pub fn proposals(repo: &Path) -> Result<Vec<Proposal>, OrgError> {
    let a = Autonomy::load(repo)?;
    let t = &a.thresholds;
    let mut out = Vec::new();
    for (class, r) in records(repo, t.window_days) {
        let st = a.state(&class);
        let idx = LEVELS.iter().position(|l| *l == st.level).unwrap_or(0);
        let rate = if r.accepted == 0 {
            0.0
        } else {
            r.first_try as f64 / r.accepted as f64
        };
        if r.recent_defects > 0 && (idx > 0 || st.require_approval) {
            out.push(Proposal {
                class: class.clone(),
                change: "lower".into(),
                from: st.level.clone(),
                to: LEVELS[idx.saturating_sub(1)].into(),
                reason: format!(
                    "{} escaped defect(s) traced to {class} in the last {} days",
                    r.recent_defects, t.window_days
                ),
            });
        } else if r.recent_defects == 0
            && !st.require_approval
            && idx + 1 < LEVELS.len()
            && r.runs >= t.min_runs
            && rate >= t.min_first_try
        {
            out.push(Proposal {
                class: class.clone(),
                change: "raise".into(),
                from: st.level.clone(),
                to: LEVELS[idx + 1].into(),
                reason: format!(
                    "{} runs, {:.0}% accepted on the first try, no traced defect in {} days",
                    r.runs,
                    rate * 100.0,
                    t.window_days
                ),
            });
        }
    }
    Ok(out)
}

/// An admin accepts or rejects the current proposal for `class` (GOV-04): attributed, and the
/// only way a class's level changes.
pub fn decide(
    repo: &Path,
    class: &str,
    accept: bool,
    principal: &str,
) -> Result<ClassState, OrgError> {
    People::load(repo)?.require(principal, "admin", None)?;
    let p = proposals(repo)?.into_iter().find(|p| p.class == class);
    let mut a = Autonomy::load(repo)?;
    let mut st = a.state(class);
    match (&p, accept) {
        (Some(p), true) => {
            st.level = p.to.clone();
            st.reason = format!("{}: {}", p.change, p.reason);
        }
        (None, true) if !st.require_approval => {
            return Err(OrgError::Invalid(format!("no proposal for {class}")));
        }
        _ => {}
    }
    // Any decision by an admin settles the approval hold after a defect.
    st.require_approval = false;
    st.decided_by = Some(principal.to_string());
    a.classes.insert(class.to_string(), st.clone());
    a.save(repo)?;
    record(
        repo,
        principal,
        "autonomy.decide",
        class,
        &format!(
            "{} {}",
            if accept { "accepted" } else { "rejected" },
            p.map(|p| format!("{} to {}", p.change, p.to))
                .unwrap_or_else(|| "the approval hold".into())
        ),
    )?;
    Ok(st)
}

/// A defect traced to the change that introduced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Defect {
    /// When it was linked.
    pub at_unix_ms: u64,
    /// The commit that fixed it.
    pub fix: String,
    /// The commit whose lines the fix changed.
    pub introduced_by: String,
    /// The Launchpad work item that delivered that commit, if any.
    pub work_item: Option<String>,
    /// Its decision class (workflow), or `other`.
    pub class: String,
}

fn defects_path(repo: &Path) -> PathBuf {
    repo.join(".launchpad").join("defects.jsonl")
}

/// Recorded defects.
pub fn defects(repo: &Path) -> Vec<Defect> {
    std::fs::read_to_string(defects_path(repo))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// The commits whose lines `fix` changed or removed (git blame on the fix's parent).
pub fn introducing_commits(repo: &Path, fix: &str) -> Result<Vec<String>, OrgError> {
    let parent = format!("{fix}^");
    let diff = git(repo, &["diff", "-U0", "--no-color", &parent, fix])?;
    let mut file: Option<String> = None;
    let mut out: Vec<String> = Vec::new();
    for line in diff.lines() {
        if let Some(p) = line.strip_prefix("--- a/") {
            file = Some(p.to_string());
        } else if line.starts_with("--- /dev/null") {
            file = None;
        } else if let (Some(h), Some(f)) = (line.strip_prefix("@@ -"), file.as_deref()) {
            let old = h.split_whitespace().next().unwrap_or("");
            let (start, count) = match old.split_once(',') {
                Some((s, c)) => (
                    s.parse::<usize>().unwrap_or(0),
                    c.parse::<usize>().unwrap_or(0),
                ),
                None => (old.parse::<usize>().unwrap_or(0), 1),
            };
            if count == 0 || start == 0 {
                continue;
            }
            let range = format!("{start},{}", start + count - 1);
            let blame = git(
                repo,
                &["blame", "--porcelain", "-L", &range, &parent, "--", f],
            )
            .unwrap_or_default();
            for l in blame.lines() {
                let first = l.split_whitespace().next().unwrap_or("");
                if first.len() == 40 && first.chars().all(|c| c.is_ascii_hexdigit()) {
                    let c = first.to_string();
                    if !out.contains(&c) {
                        out.push(c);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// The Launchpad work item that delivered `commit`: the first `lp/<id>` merge after it.
fn work_item_of(repo: &Path, commit: &str) -> Option<String> {
    let merges = lp_merges(repo);
    merges
        .iter()
        .filter(|(_, (m, _))| {
            git(repo, &["merge-base", "--is-ancestor", commit, m]).is_ok()
                && git(
                    repo,
                    &["merge-base", "--is-ancestor", commit, &format!("{m}^1")],
                )
                .is_err()
        })
        .min_by_key(|(_, (_, t))| *t)
        .map(|(id, _)| id.clone())
}

/// Link a fix to the changes it repaired; a defect in a Launchpad class puts that class on
/// hold (approval required) and proposes lowering it, for an admin to decide.
pub fn link_defect(repo: &Path, fix: &str, principal: &str) -> Result<Vec<Defect>, OrgError> {
    use std::io::Write as _;
    if principal.trim().is_empty() {
        return Err(OrgError::Unattributed);
    }
    let fix = git(
        repo,
        &["rev-parse", "--verify", &format!("{fix}^{{commit}}")],
    )?
    .trim()
    .to_string();
    let class_of: BTreeMap<String, String> = ledger_entries(repo)
        .into_iter()
        .map(|e| {
            (
                e.entry.work_item.clone(),
                e.entry
                    .work_class
                    .clone()
                    .unwrap_or_else(|| "unknown".into()),
            )
        })
        .collect();
    let mut found = Vec::new();
    for c in introducing_commits(repo, &fix)? {
        let work_item = work_item_of(repo, &c);
        let class = work_item
            .as_ref()
            .and_then(|w| class_of.get(w).cloned())
            .unwrap_or_else(|| "other".into());
        found.push(Defect {
            at_unix_ms: now_ms(),
            fix: fix.clone(),
            introduced_by: c,
            work_item,
            class,
        });
    }
    std::fs::create_dir_all(repo.join(".launchpad"))?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(defects_path(repo))?;
    let mut a = Autonomy::load(repo)?;
    for d in &found {
        writeln!(f, "{}", serde_json::to_string(d).unwrap_or_default())?;
        if d.work_item.is_some() {
            let mut st = a.state(&d.class);
            st.require_approval = true;
            st.reason = format!(
                "escaped defect: {} fixed lines from {} ({})",
                &d.fix[..10.min(d.fix.len())],
                d.work_item.as_deref().unwrap_or("-"),
                &d.introduced_by[..10.min(d.introduced_by.len())]
            );
            a.classes.insert(d.class.clone(), st);
        }
    }
    a.save(repo)?;
    record(
        repo,
        principal,
        "defect.link",
        &fix,
        &format!("{} introducing commit(s)", found.len()),
    )?;
    Ok(found)
}

/// Change failure rate of Launchpad-delivered work: (defects traced to a run, accepted runs).
pub fn change_failure(repo: &Path) -> (usize, usize) {
    let traced: std::collections::BTreeSet<String> = defects(repo)
        .into_iter()
        .filter_map(|d| d.work_item)
        .collect();
    let accepted = ledger_entries(repo)
        .iter()
        .filter(|e| e.entry.outcome == lp_ledger::Outcome::Accepted)
        .count();
    (traced.len(), accepted)
}
