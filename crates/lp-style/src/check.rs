//! Checking changes against the confirmed house style. Only lines a change adds or edits are
//! checked, so old code is never nagged; whole new files are checked in full. Checks are
//! counted from the code by the same detectors that learned the style: no model, no tokens.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::confirmed::Conventions;
use crate::scan::area_of;

/// One place a change does it differently from the confirmed house style.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Violation {
    pub rule: String,
    /// What the house style says.
    pub expected: String,
    pub file: String,
    pub line: usize,
    pub text: String,
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckReport {
    /// What was compared: `changes since <base>` or `all files`.
    pub scope: String,
    pub files_checked: usize,
    pub rules_checked: usize,
    pub violations: Vec<Violation>,
    /// Generated sections in agent context files that no longer match the confirmed rules.
    pub stale_context: Vec<String>,
    /// Sections the team edited by hand: kept, and not a failure.
    pub edited_context: Vec<String>,
}

impl CheckReport {
    pub fn passed(&self) -> bool {
        self.violations.is_empty() && self.stale_context.is_empty()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error("git failed: {0}")]
    Git(String),
}

/// Lines added or edited since `base` (default: the last commit), per file. New untracked
/// files count in full (`None`).
fn changed_lines(
    root: &Path,
    base: &str,
) -> Result<BTreeMap<String, Option<BTreeSet<usize>>>, CheckError> {
    let diff = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "diff",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            base,
            "--",
        ])
        .output()
        .map_err(|e| CheckError::Git(e.to_string()))?;
    if !diff.status.success() {
        return Err(CheckError::Git(
            String::from_utf8_lossy(&diff.stderr).trim().to_string(),
        ));
    }
    let mut out: BTreeMap<String, Option<BTreeSet<usize>>> =
        parse_added(&String::from_utf8_lossy(&diff.stdout))
            .into_iter()
            .map(|(k, v)| (k, Some(v)))
            .collect();
    let untracked = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--others", "--exclude-standard", "-z"])
        .output()
        .map_err(|e| CheckError::Git(e.to_string()))?;
    for f in String::from_utf8_lossy(&untracked.stdout).split('\0') {
        if !f.is_empty() {
            out.insert(f.to_string(), None);
        }
    }
    Ok(out)
}

/// Added line numbers per file from `git diff --unified=0` output.
pub(crate) fn parse_added(diff: &str) -> BTreeMap<String, BTreeSet<usize>> {
    let mut out: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ ") {
            current = path.strip_prefix("b/").map(str::to_string);
            if let Some(p) = &current {
                out.entry(p.clone()).or_default();
            }
        } else if let Some(hunk) = line.strip_prefix("@@ ")
            && let Some(p) = &current
        {
            // @@ -a,b +c,d @@
            let plus = hunk
                .split_whitespace()
                .find(|t| t.starts_with('+'))
                .unwrap_or("+0,0");
            let mut parts = plus[1..].split(',');
            let start: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let count: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
            if let Some(set) = out.get_mut(p) {
                set.extend(start..start + count);
            }
        }
    }
    out
}

/// Check changes since `base` (or every file when `base` is None) against the confirmed
/// rules.
pub fn check(
    root: &Path,
    conv: &Conventions,
    base: Option<&str>,
) -> Result<CheckReport, CheckError> {
    let all = crate::scan::source_files(root);
    let (targets, lines, scope): (
        Vec<String>,
        BTreeMap<String, Option<BTreeSet<usize>>>,
        String,
    ) = match base {
        Some(b) => {
            let changed = changed_lines(root, b)?;
            let targets = changed
                .keys()
                .filter(|f| f.ends_with(".rs") && root.join(f).exists())
                .cloned()
                .collect();
            (targets, changed, format!("changes since {b}"))
        }
        None => (all.clone(), BTreeMap::new(), "all files".to_string()),
    };
    let rules: Vec<_> = conv.confirmed().collect();
    let custom: Vec<_> = conv.confirmed_custom().collect();
    let scan = crate::observe_files(root, &targets, &all, usize::MAX);
    let mut violations = Vec::new();
    for o in &scan.observations {
        let Some(rule) = rules
            .iter()
            .find(|r| r.id == format!("rust.{}", o.dimension))
        else {
            continue;
        };
        if o.variant == rule.way || rule.except_areas.contains(&area_of(&o.file)) {
            continue;
        }
        if base.is_some() {
            match lines.get(&o.file) {
                Some(Some(set)) if !set.contains(&o.line) => continue,
                None => continue,
                _ => {}
            }
        }
        violations.push(Violation {
            rule: rule.id.clone(),
            expected: rule.statement.clone(),
            file: o.file.clone(),
            line: o.line,
            text: o.text.clone(),
        });
    }
    // Custom rules: text a change must not add, in any text file.
    if !custom.is_empty() {
        let files: Vec<String> = match base {
            Some(_) => lines.keys().cloned().collect(),
            None => all.clone(),
        };
        for f in files {
            if !custom.iter().any(|r| r.applies_to(&f)) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(root.join(&f)) else {
                continue;
            };
            for (i, line) in text.lines().enumerate() {
                let n = i + 1;
                if base.is_some() {
                    match lines.get(&f) {
                        Some(Some(set)) if !set.contains(&n) => continue,
                        None => continue,
                        _ => {}
                    }
                }
                for r in &custom {
                    if r.applies_to(&f) && line.contains(r.forbid.as_str()) {
                        violations.push(Violation {
                            rule: r.id.clone(),
                            expected: r.message.clone(),
                            file: f.clone(),
                            line: n,
                            text: line.trim().chars().take(110).collect(),
                        });
                    }
                }
            }
        }
    }
    violations.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
    violations.dedup();
    Ok(CheckReport {
        scope,
        files_checked: scan.scanned,
        rules_checked: rules.len() + custom.len(),
        violations,
        stale_context: crate::context::stale(root, conv),
        edited_context: crate::context::states(root, conv)
            .into_iter()
            .filter(|(_, s)| *s == crate::context::State::EditedByHand)
            .map(|(f, _)| f)
            .collect(),
    })
}
