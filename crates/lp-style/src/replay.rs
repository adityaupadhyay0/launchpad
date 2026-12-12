//! Replay: what a set of rules would have done to recent history, before it goes live.
//! Each recent commit's added lines are checked as they were written, so a team sees which
//! changes a rule would have caught, how many it would have stopped, and that it costs no
//! tokens, before anyone is held to it.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::check::parse_added;
use crate::confirmed::Conventions;
use crate::scan::area_of;

/// One recent commit and the rules it would have broken.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayedCommit {
    pub sha: String,
    pub subject: String,
    pub caught: Vec<String>,
}

/// What one rule would have done.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleReplay {
    pub rule: String,
    pub commits_caught: usize,
    pub places: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Replay {
    pub commits_examined: usize,
    /// Commits at least one rule would have stopped.
    pub commits_stopped: usize,
    pub rules: Vec<RuleReplay>,
    pub commits: Vec<ReplayedCommit>,
    /// Deterministic checks cost no model tokens.
    pub tokens: u64,
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

/// Replay the confirmed rules (and any proposed ones in `conv` marked confirmed by the
/// caller) over the last `n` commits that are not merges.
pub fn replay(root: &Path, conv: &Conventions, n: usize) -> Replay {
    let log = git(
        root,
        &[
            "log",
            &format!("-{}", n.max(1)),
            "--no-merges",
            "--format=%H%x09%s",
        ],
    )
    .unwrap_or_default();
    let rules: Vec<_> = conv.confirmed().collect();
    let custom: Vec<_> = conv.confirmed_custom().collect();
    let mut per_rule: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut commits = Vec::new();
    for line in log.lines() {
        let Some((sha, subject)) = line.split_once('\t') else {
            continue;
        };
        let diff = git(
            root,
            &[
                "show",
                "--format=",
                "--unified=0",
                "--no-color",
                "--no-ext-diff",
                sha,
            ],
        )
        .unwrap_or_default();
        let added = parse_added(&diff);
        let mut caught: BTreeMap<String, usize> = BTreeMap::new();
        for (file, lines) in &added {
            if lines.is_empty() {
                continue;
            }
            let Some(text) = git(root, &["show", &format!("{sha}:{file}")]) else {
                continue;
            };
            if file.ends_with(".rs") && !rules.is_empty() {
                let mut obs = Vec::new();
                crate::rust::observe(file, &text, &mut obs);
                for o in obs {
                    if !lines.contains(&o.line) {
                        continue;
                    }
                    if let Some(r) = rules
                        .iter()
                        .find(|r| r.id == format!("rust.{}", o.dimension))
                        && o.variant != r.way
                        && !r.except_areas.contains(&area_of(file))
                    {
                        *caught.entry(r.id.clone()).or_default() += 1;
                    }
                }
            }
            for r in &custom {
                if !r.applies_to(file) {
                    continue;
                }
                for (i, l) in text.lines().enumerate() {
                    if lines.contains(&(i + 1)) && l.contains(r.forbid.as_str()) {
                        *caught.entry(r.id.clone()).or_default() += 1;
                    }
                }
            }
        }
        for (rule, places) in &caught {
            let e = per_rule.entry(rule.clone()).or_default();
            e.0 += 1;
            e.1 += places;
        }
        commits.push(ReplayedCommit {
            sha: sha.chars().take(12).collect(),
            subject: subject.to_string(),
            caught: caught.into_keys().collect(),
        });
    }
    let mut rules_out: Vec<RuleReplay> = per_rule
        .into_iter()
        .map(|(rule, (c, p))| RuleReplay {
            rule,
            commits_caught: c,
            places: p,
        })
        .collect();
    rules_out.sort_by(|a, b| {
        b.commits_caught
            .cmp(&a.commits_caught)
            .then(a.rule.cmp(&b.rule))
    });
    Replay {
        commits_examined: commits.len(),
        commits_stopped: commits.iter().filter(|c| !c.caught.is_empty()).count(),
        rules: rules_out,
        commits,
        tokens: 0,
    }
}
