//! The house style a team has confirmed: `.launchpad/conventions.toml`.
//!
//! Launchpad proposes; people confirm, reject or choose. Only confirmed conventions are
//! checked. Areas that do it differently become exceptions, so one team's rule is not forced
//! on another part of the code.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Convention, HouseStyle, Strength};

/// Where the team's confirmed conventions live.
pub const CONFIRMED_FILE: &str = ".launchpad/conventions.toml";
/// Where Launchpad writes what it proposes.
pub const PROPOSED_FILE: &str = ".launchpad/proposed/conventions.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Launchpad saw it; nobody has decided.
    Proposed,
    /// The team agrees: changes are checked against it.
    Confirmed,
    /// The team does not want it checked.
    Rejected,
}

/// One convention as the team holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    /// The way the code should do it.
    pub way: String,
    pub statement: String,
    pub status: Status,
    /// Share of the code that followed it when it was learned.
    #[serde(default)]
    pub share: f64,
    /// Areas where it does not apply.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub except_areas: Vec<String>,
    /// One place that shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Conventions {
    #[serde(default, rename = "convention")]
    pub rules: Vec<Rule>,
    /// Rules the team wrote or turned from repeated review comments: text a change must not
    /// add.
    #[serde(default, rename = "custom", skip_serializing_if = "Vec::is_empty")]
    pub custom: Vec<CustomRule>,
}

/// A rule in the team's own words: added lines must not contain `forbid`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomRule {
    pub id: String,
    /// Text a change must not add.
    pub forbid: String,
    /// What to write instead, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefer: Option<String>,
    /// What the check says.
    pub message: String,
    pub status: Status,
    /// Path prefixes it applies to; empty means everywhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Where it came from, e.g. "4 review comments by 2 reviewers".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl CustomRule {
    pub fn applies_to(&self, file: &str) -> bool {
        self.paths.is_empty() || self.paths.iter().any(|p| file.starts_with(p.as_str()))
    }
}

/// A rule id from the text it forbids: `review.no-println`.
pub fn custom_id(forbid: &str) -> String {
    let slug: String = forbid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    format!(
        "review.no-{}",
        if slug.is_empty() {
            "text".to_string()
        } else {
            slug
        }
    )
}

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("cannot read {0}: {1}")]
    Read(String, String),
    #[error("cannot parse {0}: {1}")]
    Parse(String, String),
    #[error("cannot write {0}: {1}")]
    Write(String, String),
    #[error("no convention {0}")]
    Unknown(String),
    #[error("{0} has no way {1}; ways seen: {2}")]
    UnknownWay(String, String, String),
}

impl Conventions {
    pub fn load(root: &Path) -> Result<Option<Self>, FileError> {
        Self::load_from(&root.join(CONFIRMED_FILE))
    }

    pub fn load_from(path: &Path) -> Result<Option<Self>, FileError> {
        if !path.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| FileError::Read(path.display().to_string(), e.to_string()))?;
        toml::from_str(&text)
            .map(Some)
            .map_err(|e| FileError::Parse(path.display().to_string(), e.to_string()))
    }

    pub fn save(&self, path: &Path) -> Result<(), FileError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| FileError::Write(dir.display().to_string(), e.to_string()))?;
        }
        let body = toml::to_string_pretty(self)
            .map_err(|e| FileError::Write(path.display().to_string(), e.to_string()))?;
        let text = format!(
            "# The house style this team checks. Launchpad proposed it from the code; people decide.\n\
             # status: confirmed (checked), proposed (not yet decided), rejected (never checked).\n\
             # except_areas: parts of the code where the rule does not apply.\n\n{body}"
        );
        std::fs::write(path, text)
            .map_err(|e| FileError::Write(path.display().to_string(), e.to_string()))
    }

    /// The rules that are checked.
    pub fn confirmed(&self) -> impl Iterator<Item = &Rule> {
        self.rules.iter().filter(|r| r.status == Status::Confirmed)
    }

    /// Confirmed custom rules.
    pub fn confirmed_custom(&self) -> impl Iterator<Item = &CustomRule> {
        self.custom.iter().filter(|r| r.status == Status::Confirmed)
    }

    /// Add (or re-confirm) a custom rule.
    pub fn add_custom(&mut self, rule: CustomRule) {
        if let Some(r) = self.custom.iter_mut().find(|r| r.id == rule.id) {
            *r = rule;
        } else {
            self.custom.push(rule);
        }
    }

    /// Mark one rule confirmed, optionally choosing which way (for a question).
    pub fn confirm(
        &mut self,
        id: &str,
        way: Option<&str>,
        style: &HouseStyle,
    ) -> Result<(), FileError> {
        let rule = self
            .rules
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| FileError::Unknown(id.to_string()))?;
        if let Some(w) = way {
            let conv = style.conventions.iter().find(|c| c.id == id);
            let known = conv.map(|c| c.ways.iter().map(|x| x.id.clone()).collect::<Vec<_>>());
            match (conv, known) {
                (Some(c), Some(ways)) if ways.iter().any(|x| x == w) => {
                    rule.way = w.to_string();
                    rule.statement = c
                        .ways
                        .iter()
                        .find(|x| x.id == w)
                        .map(|x| x.statement.clone())
                        .unwrap_or_default();
                    rule.except_areas.clear();
                }
                (_, ways) => {
                    return Err(FileError::UnknownWay(
                        id.to_string(),
                        w.to_string(),
                        ways.unwrap_or_default().join(", "),
                    ));
                }
            }
        }
        rule.status = Status::Confirmed;
        Ok(())
    }

    pub fn reject(&mut self, id: &str) -> Result<(), FileError> {
        if let Some(rule) = self.rules.iter_mut().find(|r| r.id == id) {
            rule.status = Status::Rejected;
            return Ok(());
        }
        let rule = self
            .custom
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| FileError::Unknown(id.to_string()))?;
        rule.status = Status::Rejected;
        Ok(())
    }
}

/// What Launchpad proposes from what it learned. Decisions already in `existing` are kept:
/// a rule a person confirmed or rejected is never reopened by a new proposal.
pub fn propose(style: &HouseStyle, existing: Option<&Conventions>) -> Conventions {
    let mut rules: Vec<Rule> = style
        .conventions
        .iter()
        .map(|c| {
            existing
                .and_then(|e| e.rules.iter().find(|r| r.id == c.id))
                .filter(|r| r.status != Status::Proposed)
                .cloned()
                .unwrap_or_else(|| rule_from(c))
        })
        .collect();
    if let Some(e) = existing {
        for r in &e.rules {
            if r.status != Status::Proposed && !rules.iter().any(|x| x.id == r.id) {
                rules.push(r.clone());
            }
        }
    }
    Conventions {
        rules,
        custom: existing.map(|e| e.custom.clone()).unwrap_or_default(),
    }
}

fn rule_from(c: &Convention) -> Rule {
    Rule {
        id: c.id.clone(),
        way: c.way.clone(),
        statement: c.statement.clone(),
        status: Status::Proposed,
        share: c.share,
        except_areas: c.areas.iter().map(|a| a.area.clone()).collect(),
        example: c.examples.first().map(|s| format!("{}:{}", s.file, s.line)),
    }
}

/// Confirm every settled convention at once: the shortcut for a team that agrees with what
/// its own code already does. Questions stay proposed.
pub fn confirm_settled(conv: &mut Conventions, style: &HouseStyle) -> usize {
    let mut n = 0;
    for r in &mut conv.rules {
        let settled = style
            .conventions
            .iter()
            .any(|c| c.id == r.id && c.strength == Strength::Strong && c.way == r.way);
        if r.status == Status::Proposed && settled {
            r.status = Status::Confirmed;
            n += 1;
        }
    }
    n
}

/// A confirmed rule the code has drifted away from: fewer than 70% of places still follow it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Drift {
    pub id: String,
    pub way: String,
    pub share_then: f64,
    pub share_now: f64,
}

pub fn drift(conv: &Conventions, style: &HouseStyle) -> Vec<Drift> {
    conv.confirmed()
        .filter_map(|r| {
            let c = style.conventions.iter().find(|c| c.id == r.id)?;
            let now = c
                .ways
                .iter()
                .find(|w| w.id == r.way)
                .map_or(0.0, |w| w.count as f64 / c.total as f64);
            (now < 0.7).then(|| Drift {
                id: r.id.clone(),
                way: r.way.clone(),
                share_then: r.share,
                share_now: (now * 100.0).round() / 100.0,
            })
        })
        .collect()
}

pub fn proposed_path(root: &Path) -> PathBuf {
    root.join(PROPOSED_FILE)
}

pub fn confirmed_path(root: &Path) -> PathBuf {
    root.join(CONFIRMED_FILE)
}
