//! The orchestration's gate on a verified agent change: what the team decided must happen
//! before a person spends time on it, per area the change touches.
//!
//! - Areas where agents may not work, or where a confirmed intent is required and none covers
//!   the change: held for a person.
//! - The confirmed house style, on the lines the change adds (free, deterministic).
//! - Model review where the rigour calls for it, only when its estimated cost is within the
//!   areas' auto-approve limit or the person approved the spend; otherwise held with the price.
//!
//! The result is saved to `.launchpad/gates/<id>.json`, where the review packet reads it.
//! Only runs once the team has written an orchestration.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AreaGate {
    pub area: String,
    pub rigour: String,
    pub added_lines: u32,
    pub checks: Vec<String>,
    pub model_review: bool,
    pub usd: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelReview {
    pub model: String,
    pub approve: bool,
    pub concerns: Vec<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gate {
    pub id: String,
    pub branch: String,
    pub areas: Vec<AreaGate>,
    /// House-style differences on added lines, as "path:line rule".
    pub style: Vec<String>,
    pub review: Option<ModelReview>,
    /// Why a person is needed before this change goes further; empty when it may.
    pub held: Vec<String>,
}

impl Gate {
    pub fn passed(&self) -> bool {
        self.held.is_empty()
            && self.style.is_empty()
            && self.review.as_ref().is_none_or(|r| r.approve)
    }
}

pub const GATES_DIR: &str = ".launchpad/gates";

pub fn gate_path(repo: &Path, id: &str) -> PathBuf {
    repo.join(GATES_DIR).join(format!("{id}.json"))
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let o = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).to_string())
}

/// How the gate reaches a model: the repository's worker, or scripted replies in tests.
pub struct Reviewer {
    pub gateway: Box<dyn lp_model::ModelGateway>,
    pub model: String,
}

impl Reviewer {
    pub fn for_repo(
        repo: &Path,
        worker: Option<&str>,
        model: Option<&str>,
    ) -> Result<Self, String> {
        let cfg = lp_surface::RepoConfig::load(repo)?;
        let worker = worker
            .or(cfg.worker.as_deref())
            .unwrap_or("agy")
            .to_string();
        let model = model
            .or(cfg.plan_model.as_deref())
            .unwrap_or(if worker == "claude" {
                "haiku"
            } else {
                "gemini-4-hydrogen-medium"
            })
            .to_string();
        let gateway: Box<dyn lp_model::ModelGateway> =
            match std::env::var("LAUNCHPAD_SCRIPTED_REVIEW")
                .ok()
                .filter(|p| !p.is_empty())
                .or_else(|| std::env::var("LAUNCHPAD_SCRIPTED_REPLIES").ok())
            {
                Some(path) if !path.is_empty() => {
                    let text = std::fs::read_to_string(&path)
                        .map_err(|e| format!("cannot read {path}: {e}"))?;
                    Box::new(lp_model::ScriptedGateway::new(
                        crate::parse_scripted_replies(&text)?,
                    ))
                }
                _ => lp_model::gateway_for(&worker).map_err(|e| e.to_string())?,
            };
        Ok(Self { gateway, model })
    }
}

const REVIEW_PROMPT: &str = "You review a change another agent made. It already builds and passes its tests. \
Do not run commands or read files; answer only from the diff below. Look for what tests miss: \
wrong intent, broken contracts across modules, unsafe handling of money, auth or data, \
behaviour the change did not mean to alter. Ignore style. \
Answer with JSON only: {\"verdict\": \"approve\" | \"concerns\", \"concerns\": [\"<file:line> <one sentence>\"]}.";

fn parse_review(text: &str) -> (bool, Vec<String>) {
    let start = text.find('{');
    let end = text.rfind('}');
    if let (Some(s), Some(e)) = (start, end)
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text[s..=e])
    {
        let concerns: Vec<String> = v
            .get("concerns")
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let approve =
            v.get("verdict").and_then(|x| x.as_str()) == Some("approve") && concerns.is_empty();
        return (approve, concerns);
    }
    (
        false,
        vec!["the review model's answer could not be read; review by hand".into()],
    )
}

/// Gate a verified branch. Returns None when the team has no orchestration.
pub fn run(
    repo: &Path,
    id: &str,
    base: &str,
    branch: &str,
    approve_spend: bool,
    reviewer: impl FnOnce() -> Result<Reviewer, String>,
) -> Result<Option<Gate>, String> {
    if !lp_orch::Orchestration::path(repo).exists() {
        return Ok(None);
    }
    let (o, _) = lp_orch::Orchestration::load_or_default(repo).map_err(|e| e.to_string())?;
    let teams = lp_orch::declared_teams(repo);
    let range = format!("{base}...{branch}");

    let mut per_area: BTreeMap<String, (lp_orch::Resolved, u32, Vec<String>)> = BTreeMap::new();
    for line in git(repo, &["diff", "--numstat", &range, "--"])?.lines() {
        let mut p = line.split('\t');
        let added: u32 = p.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let _ = p.next();
        let Some(path) = p.next() else { continue };
        if path.starts_with(".launchpad/") {
            continue;
        }
        let r = o.resolve(path, &teams);
        let key = r
            .area
            .clone()
            .map(|a| format!("area {a}"))
            .or_else(|| r.team.clone().map(|t| format!("team {t}")))
            .unwrap_or_else(|| "defaults".into());
        let e = per_area.entry(key).or_insert((r, 0, Vec::new()));
        e.1 += added;
        e.2.push(path.to_string());
    }

    let mut held = Vec::new();
    let intents = lp_orch::intent::list(repo).map_err(|e| e.to_string())?;
    let mut areas = Vec::new();
    let mut review_usd = 0.0;
    let mut auto_limit = f64::INFINITY;
    let mut wants_review = false;
    let mut wants_style = false;
    for (key, (r, added, paths)) in &per_area {
        if !r.agents {
            held.push(format!(
                "{key}: the team does not let agents change this area"
            ));
        }
        if r.intents {
            for p in paths {
                if lp_orch::intent::covering(&intents, p).is_empty() {
                    held.push(format!(
                        "{p}: no confirmed intent covers it, and {key} requires one"
                    ));
                }
            }
        }
        wants_style |= r.conventions;
        let e = lp_orch::estimate(r, *added, lp_orch::Prices::default());
        if e.model_review {
            wants_review = true;
            review_usd += e.usd;
            auto_limit = auto_limit.min(r.auto_approve_usd);
        }
        areas.push(AreaGate {
            area: key.clone(),
            rigour: r.rigour.as_str().to_string(),
            added_lines: *added,
            checks: r.checks.clone(),
            model_review: e.model_review,
            usd: e.usd,
        });
    }

    // House style on the branch's added lines, in a throwaway worktree.
    let mut style = Vec::new();
    if wants_style
        && let Ok(Some(conv)) = lp_style::confirmed::Conventions::load(repo)
        && (conv.confirmed().next().is_some() || conv.confirmed_custom().next().is_some())
    {
        let tmp = tempfile::Builder::new()
            .prefix("lp-gate-")
            .tempdir()
            .map_err(|e| e.to_string())?;
        let wt = tmp.path().join("wt");
        let wts = wt.to_string_lossy().to_string();
        git(
            repo,
            &["worktree", "add", "--detach", "--quiet", &wts, branch],
        )?;
        let merge_base = git(repo, &["merge-base", base, branch])?.trim().to_string();
        let report = lp_style::check::check(&wt, &conv, Some(&merge_base));
        let _ = git(repo, &["worktree", "remove", "--force", &wts]);
        let report = report.map_err(|e| e.to_string())?;
        style = report
            .violations
            .iter()
            .map(|v| format!("{}:{} {}", v.file, v.line, v.rule))
            .collect();
    }

    let mut review = None;
    if wants_review {
        if approve_spend || review_usd <= auto_limit {
            let r = reviewer()?;
            let diff = git(repo, &["diff", &range, "--"])?;
            let diff: String = diff.chars().take(200_000).collect();
            let mut held_by = String::new();
            let touched: Vec<String> = per_area.values().flat_map(|(_, _, p)| p.clone()).collect();
            let mut seen = std::collections::BTreeSet::new();
            for p in &touched {
                for i in lp_orch::intent::covering(&intents, p) {
                    if seen.insert(i.id.clone()) {
                        held_by.push_str(&format!("{} {}\n", i.id, lp_orch::intent::readback(i)));
                    }
                }
            }
            if !held_by.is_empty() {
                held_by = format!(
                    "\n\nThe team's confirmed intents for these areas. Name any the change contradicts, as \"<intent id> <why>\":\n{held_by}"
                );
            }
            let req = lp_model::ModelRequest {
                stage: lp_model::Stage::Review,
                model: r.model.clone(),
                prompt: format!("{REVIEW_PROMPT}{held_by}\n\nDIFF\n{diff}"),
                mode: lp_model::Mode::ReadOnly,
                workdir: None,
                timeout_s: 300,
            };
            let resp = r.gateway.complete(&req).map_err(|e| e.to_string())?;
            let (approve, concerns) = parse_review(&resp.text);
            review = Some(ModelReview {
                model: r.model,
                approve,
                concerns,
                input_tokens: resp.usage.input_tokens,
                output_tokens: resp.usage.output_tokens,
            });
        } else {
            held.push(format!(
                "model review would cost about ${review_usd:.4}, above the auto-approve limit of ${auto_limit:.2}: \
                 run `launchpad gate {id} --approve-spend`, or raise it with \
                 `launchpad orchestration set defaults auto_approve_usd=<usd>`"
            ));
        }
    }

    let gate = Gate {
        id: id.to_string(),
        branch: branch.to_string(),
        areas,
        style,
        review,
        held,
    };
    let p = gate_path(repo, id);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(
        &p,
        serde_json::to_string_pretty(&gate).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("cannot write {}: {e}", p.display()))?;
    Ok(Some(gate))
}

pub fn print(gate: &Gate) {
    let paint = crate::orgmodel::Paint::new();
    println!("{}", paint.head("ORCHESTRATION GATE"));
    for a in &gate.areas {
        println!(
            "  {:<28} {:>5} lines  {:<8} {}",
            a.area,
            a.added_lines,
            a.rigour,
            paint.dim(&a.checks.join(", "))
        );
    }
    for s in &gate.style {
        println!("  {} house style: {s}", paint.warn("!"));
    }
    if let Some(r) = &gate.review {
        if r.approve {
            println!(
                "  {} model review ({}) found nothing tests miss  {}",
                paint.good("✓"),
                r.model,
                paint.dim(&format!("{} + {} tokens", r.input_tokens, r.output_tokens))
            );
        } else {
            for c in &r.concerns {
                println!("  {} model review: {c}", paint.warn("!"));
            }
        }
    }
    for h in &gate.held {
        println!("  {} {h}", paint.bad("■"));
    }
    if gate.passed() {
        println!(
            "  {}",
            paint.good("ready for the reviewers the orchestration names")
        );
    } else {
        println!("  {}", paint.warn("needs a person before review"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_answers_are_read_strictly() {
        assert_eq!(
            parse_review("{\"verdict\":\"approve\",\"concerns\":[]}"),
            (true, vec![])
        );
        let (ok, c) = parse_review(
            "sure: {\"verdict\":\"concerns\",\"concerns\":[\"a.rs:3 refunds twice\"]}",
        );
        assert!(!ok);
        assert_eq!(c, vec!["a.rs:3 refunds twice".to_string()]);
        // "approve" with concerns listed is not an approval.
        assert!(!parse_review("{\"verdict\":\"approve\",\"concerns\":[\"x\"]}").0);
        assert!(!parse_review("no json").0);
    }
}
