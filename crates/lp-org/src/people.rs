//! People as principals (ORG-17): who holds which role in which team, and an attributed record
//! of every approval, policy change and promotion.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{OrgError, now_ms};

/// One person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    /// The name used with `--as`.
    pub name: String,
    /// Roles: `admin`, `approver`, `viewer`.
    #[serde(default)]
    pub roles: Vec<String>,
    /// Teams the person belongs to.
    #[serde(default)]
    pub teams: Vec<String>,
}

/// A team and the parts of the repository it owns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    /// Team name.
    pub name: String,
    /// Path prefixes the team owns (`src/payments`, `web/`).
    #[serde(default)]
    pub owns: Vec<String>,
}

/// `people.toml`: the repository's, or else the organisation library's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct People {
    /// People.
    #[serde(default, rename = "person")]
    pub people: Vec<Person>,
    /// Teams.
    #[serde(default, rename = "team")]
    pub teams: Vec<Team>,
    /// Where it was read from (not serialized).
    #[serde(skip)]
    pub source: Option<PathBuf>,
}

impl People {
    /// Load `.launchpad/people.toml`, else `<org library>/people.toml`, else nobody.
    pub fn load(repo: &Path) -> Result<Self, OrgError> {
        let mut candidates = vec![repo.join(".launchpad").join("people.toml")];
        if let Some(org) = lp_workflow::library_for(repo).org {
            candidates.push(org.join("people.toml"));
        }
        for path in candidates {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let mut p: People = toml::from_str(&text)
                    .map_err(|e| OrgError::Invalid(format!("{}: {e}", path.display())))?;
                p.source = Some(path);
                return Ok(p);
            }
        }
        Ok(Self::default())
    }

    /// True when nobody is defined: attribution is then by name only.
    pub fn is_empty(&self) -> bool {
        self.people.is_empty()
    }

    /// Whether `name` holds `role` (in `team`, when given). Admins hold every role.
    pub fn has_role(&self, name: &str, role: &str, team: Option<&str>) -> bool {
        self.people.iter().any(|p| {
            p.name == name
                && (p.roles.iter().any(|r| r == role || r == "admin"))
                && team.is_none_or(|t| p.teams.is_empty() || p.teams.iter().any(|x| x == t))
        })
    }

    /// Require `name` to hold `role`. With no people defined, any non-empty name is accepted
    /// (the action is still attributed).
    pub fn require(&self, name: &str, role: &str, team: Option<&str>) -> Result<(), OrgError> {
        if name.trim().is_empty() {
            return Err(OrgError::Unattributed);
        }
        if self.is_empty() || self.has_role(name, role, team) {
            Ok(())
        } else {
            Err(OrgError::NotAllowed(format!(
                "{name} does not hold role {role}{}",
                team.map(|t| format!(" in team {t}")).unwrap_or_default()
            )))
        }
    }

    /// The team owning a path: the longest matching `owns` prefix.
    pub fn team_of(&self, path: &str) -> Option<&str> {
        self.teams
            .iter()
            .flat_map(|t| t.owns.iter().map(move |o| (t.name.as_str(), o)))
            .filter(|(_, o)| path.starts_with(o.trim_end_matches('/')))
            .max_by_key(|(_, o)| o.len())
            .map(|(t, _)| t)
    }

    /// The team owning most of `files`.
    pub fn team_of_files(&self, files: &[String]) -> Option<String> {
        let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
        for f in files {
            if let Some(t) = self.team_of(f) {
                *counts.entry(t).or_default() += 1;
            }
        }
        counts
            .into_iter()
            .max_by_key(|(_, n)| *n)
            .map(|(t, _)| t.to_string())
    }

    /// Approvers in `team` (or every approver when the team has none).
    pub fn approvers(&self, team: Option<&str>) -> Vec<String> {
        let is_approver = |p: &&Person| p.roles.iter().any(|r| r == "approver" || r == "admin");
        let in_team: Vec<String> = self
            .people
            .iter()
            .filter(is_approver)
            .filter(|p| team.is_some_and(|t| p.teams.iter().any(|x| x == t)))
            .map(|p| p.name.clone())
            .collect();
        if !in_team.is_empty() {
            return in_team;
        }
        self.people
            .iter()
            .filter(is_approver)
            .map(|p| p.name.clone())
            .collect()
    }
}

/// One attributed action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    /// When.
    pub at_unix_ms: u64,
    /// Who (empty means unattributed, which Launchpad never writes).
    pub principal: String,
    /// What: `approve`, `autonomy.decide`, `lesson.promote`, `workflow.accept`, …
    pub action: String,
    /// On what.
    pub target: String,
    /// Detail.
    #[serde(default)]
    pub detail: String,
}

fn actions_path(repo: &Path) -> PathBuf {
    repo.join(".launchpad").join("actions.jsonl")
}

/// Record an action; refused without a principal.
pub fn record(
    repo: &Path,
    principal: &str,
    action: &str,
    target: &str,
    detail: &str,
) -> Result<Action, OrgError> {
    use std::io::Write as _;
    if principal.trim().is_empty() {
        return Err(OrgError::Unattributed);
    }
    let a = Action {
        at_unix_ms: now_ms(),
        principal: principal.to_string(),
        action: action.to_string(),
        target: target.to_string(),
        detail: detail.to_string(),
    };
    let path = actions_path(repo);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{}", serde_json::to_string(&a).unwrap_or_default())?;
    Ok(a)
}

/// Every attributed action: the action log plus stage approvals.
pub fn actions(repo: &Path) -> Vec<Action> {
    let read = |p: PathBuf| -> Vec<Value> {
        std::fs::read_to_string(p)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    };
    let mut out: Vec<Action> = read(actions_path(repo))
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect();
    for v in read(repo.join(".launchpad").join("approvals.jsonl")) {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        out.push(Action {
            at_unix_ms: v.get("at_unix_ms").and_then(Value::as_u64).unwrap_or(0),
            principal: s("principal"),
            action: "approve".into(),
            target: format!("{} {}", s("work_item"), s("stage")),
            detail: s("role"),
        });
    }
    out.sort_by_key(|a| a.at_unix_ms);
    out
}

/// Actions with no principal (ORG-17 asks for zero).
pub fn unattributed(repo: &Path) -> usize {
    actions(repo)
        .iter()
        .filter(|a| a.principal.trim().is_empty())
        .count()
}
