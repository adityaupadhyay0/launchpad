//! One deployment over many repositories and teams (ORG-16): ledgers stay in each repository
//! and are summed upward.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::OrgError;

/// One repository in the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// Path, relative to the workspace file or absolute.
    pub path: String,
    /// Owning team.
    #[serde(default)]
    pub team: Option<String>,
}

/// `launchpad-workspace.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    /// Workspace name.
    #[serde(default)]
    pub name: String,
    /// Repositories.
    #[serde(default, rename = "repo")]
    pub repos: Vec<Member>,
}

/// The default file name.
pub const FILE: &str = "launchpad-workspace.toml";

impl Workspace {
    /// Load from a file.
    pub fn load(file: &Path) -> Result<Self, OrgError> {
        let text = std::fs::read_to_string(file)
            .map_err(|e| OrgError::Invalid(format!("{}: {e}", file.display())))?;
        toml::from_str(&text).map_err(|e| OrgError::Invalid(format!("{}: {e}", file.display())))
    }

    /// Member paths resolved against the workspace file's folder.
    pub fn resolved(&self, file: &Path) -> Vec<(PathBuf, Option<String>)> {
        let base = file.parent().unwrap_or(Path::new("."));
        self.repos
            .iter()
            .map(|m| {
                let p = Path::new(&m.path);
                (
                    if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        base.join(p)
                    },
                    m.team.clone(),
                )
            })
            .collect()
    }
}

/// Totals for one repository, team, or the whole workspace.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Totals {
    /// Recorded runs.
    pub runs: usize,
    /// Accepted.
    pub accepted: usize,
    /// Failed or rejected.
    pub failed: usize,
    /// Escalated (questions, approvals).
    pub escalated: usize,
    /// Tokens.
    pub tokens: u64,
    /// Ledger intact (hash chain and evidence).
    pub ledger_ok: bool,
}

impl Totals {
    fn add(&mut self, o: &Totals) {
        self.runs += o.runs;
        self.accepted += o.accepted;
        self.failed += o.failed;
        self.escalated += o.escalated;
        self.tokens += o.tokens;
        self.ledger_ok &= o.ledger_ok;
    }
}

/// One repository's totals from its own ledger.
pub fn repo_totals(repo: &Path) -> Totals {
    let ledger = lp_ledger::FileLedger::open(repo.join(".launchpad").join("ledger.jsonl"));
    let mut t = Totals {
        ledger_ok: ledger.verify_with_evidence().is_ok(),
        ..Default::default()
    };
    for e in ledger.entries().unwrap_or_default() {
        t.runs += 1;
        match e.entry.outcome {
            lp_ledger::Outcome::Accepted => t.accepted += 1,
            lp_ledger::Outcome::Escalated => t.escalated += 1,
            _ => t.failed += 1,
        }
        t.tokens += e
            .entry
            .models
            .iter()
            .map(|m| m.input_tokens + m.output_tokens)
            .sum::<u64>();
    }
    t
}

/// The workspace summary: per repository, per team, and overall.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    /// Workspace name.
    pub name: String,
    /// Per repository.
    pub repos: Vec<(String, Option<String>, Totals)>,
    /// Per team.
    pub teams: BTreeMap<String, Totals>,
    /// Overall.
    pub total: Totals,
}

/// Sum every member's ledger.
pub fn summary(file: &Path) -> Result<Summary, OrgError> {
    let ws = Workspace::load(file)?;
    let mut repos = Vec::new();
    let mut teams: BTreeMap<String, Totals> = BTreeMap::new();
    let mut total = Totals {
        ledger_ok: true,
        ..Default::default()
    };
    for (path, team) in ws.resolved(file) {
        let t = repo_totals(&path);
        total.add(&t);
        teams
            .entry(team.clone().unwrap_or_else(|| "-".into()))
            .or_insert(Totals {
                ledger_ok: true,
                ..Default::default()
            })
            .add(&t);
        repos.push((path.display().to_string(), team, t));
    }
    Ok(Summary {
        name: ws.name,
        repos,
        teams,
        total,
    })
}

/// The summary in Markdown.
pub fn summary_markdown(s: &Summary) -> String {
    let row = |name: &str, t: &Totals| {
        format!(
            "| {name} | {} | {} | {} | {} | {} | {} |\n",
            t.runs,
            t.accepted,
            t.failed,
            t.escalated,
            t.tokens,
            if t.ledger_ok { "intact" } else { "BROKEN" }
        )
    };
    let head = "| | Runs | Accepted | Failed | Escalated | Tokens | Ledger |\n|---|---|---|---|---|---|---|\n";
    let mut out = format!("# Workspace {}\n\n## By repository\n\n{head}", s.name);
    for (p, _, t) in &s.repos {
        out.push_str(&row(p, t));
    }
    out.push_str(&format!("\n## By team\n\n{head}"));
    for (team, t) in &s.teams {
        out.push_str(&row(team, t));
    }
    out.push_str(&format!("\n## Overall\n\n{head}"));
    out.push_str(&row("all", &s.total));
    out
}
