//! Orchestrations: how a team's whole way of working fits together.
//!
//! A workflow says how one change flows. An orchestration says, for each part of the code,
//! which workflow runs, how strict the checks are, who reviews, whether a model reviews, and
//! how many agent changes may be open at once. It is layered like the organisation:
//! defaults, then a team, then an area; the most specific layer wins, and every value says
//! which layer set it.
//!
//! Launchpad ships one default, the Launchpad Method. A team changes it to fit, and every
//! change is recorded.

pub mod guide;
pub mod intent;
pub mod measures;
pub mod record;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const ORCHESTRATION_FILE: &str = ".launchpad/orchestration.toml";

/// How strict the checks are for a part of the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rigour {
    /// House style and tests: free, deterministic checks only.
    Light,
    /// Light, plus tests with every change and a model review when the change is large.
    Standard,
    /// Standard, plus a model review on every change and a second reviewer across team
    /// boundaries.
    Strict,
    /// Strict, plus a proof or model-checking stage for the area's stated invariants.
    Proof,
}

impl Rigour {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "light" => Self::Light,
            "standard" => Self::Standard,
            "strict" => Self::Strict,
            "proof" => Self::Proof,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Standard => "standard",
            Self::Strict => "strict",
            Self::Proof => "proof",
        }
    }

    /// The checks this level runs, cheapest first.
    pub fn checks(self) -> Vec<&'static str> {
        let mut c = vec!["house style", "build and tests"];
        if self >= Self::Standard {
            c.push("tests change with the code");
        }
        if self >= Self::Strict {
            c.push("model review");
            c.push("both teams review changes across a boundary");
        }
        if self >= Self::Proof {
            c.push("proof or model check of the area's invariants");
        }
        c
    }
}

/// One layer: every field optional, so a layer only says what it changes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rigour: Option<Rigour>,
    /// Who reviews: "owner" (the area's owner), "team", or names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewers: Option<Vec<String>>,
    /// Most agent changes open at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wip_limit: Option<u32>,
    /// Use AI at all here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<bool>,
    /// Check confirmed house style.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conventions: Option<bool>,
    /// Require a confirmed intent for changes here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intents: Option<bool>,
    /// A model review above this many added lines (Standard).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_review_over_lines: Option<u32>,
    /// Approve paid steps automatically under this many US dollars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_approve_usd: Option<f64>,
}

/// `.launchpad/orchestration.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Orchestration {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub defaults: Layer,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub team: BTreeMap<String, Layer>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub area: BTreeMap<String, Layer>,
}

#[derive(Debug, thiserror::Error)]
pub enum OrchError {
    #[error("cannot read {0}: {1}")]
    Read(String, String),
    #[error("cannot parse {0}: {1}")]
    Parse(String, String),
    #[error("cannot write {0}: {1}")]
    Write(String, String),
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Record(#[from] record::RecordError),
}

/// The Launchpad Method: the default orchestration. Intent before work, free checks
/// everywhere, rigour where risk lives, owners review meaning, and a pace limit so agents
/// never outrun review.
pub fn method() -> Orchestration {
    Orchestration {
        name: "Launchpad Method".into(),
        description: "Intent, build, check by risk, review meaning, ship, learn. Free checks \
                      everywhere; model review and proofs only where risk lives; owners review; \
                      agents never open more changes than the team can review."
            .into(),
        defaults: Layer {
            workflow: Some("tdd".into()),
            rigour: Some(Rigour::Standard),
            reviewers: Some(vec!["owner".into()]),
            wip_limit: Some(6),
            agents: Some(true),
            conventions: Some(true),
            intents: Some(false),
            model_review_over_lines: Some(200),
            auto_approve_usd: Some(0.0),
        },
        team: BTreeMap::new(),
        area: BTreeMap::new(),
    }
}

/// The settings in force for one part of the code, and which layer set each.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Resolved {
    pub path: String,
    pub team: Option<String>,
    pub area: Option<String>,
    pub workflow: String,
    pub rigour: Rigour,
    pub reviewers: Vec<String>,
    pub wip_limit: u32,
    pub agents: bool,
    pub conventions: bool,
    pub intents: bool,
    pub model_review_over_lines: u32,
    pub auto_approve_usd: f64,
    pub checks: Vec<String>,
    /// Field name to the layer that set it: "defaults", "team payments", "area src/pay".
    pub set_by: BTreeMap<String, String>,
}

impl Orchestration {
    pub fn path(root: &Path) -> PathBuf {
        root.join(ORCHESTRATION_FILE)
    }

    /// The team's orchestration, or the Launchpad Method when it has none.
    pub fn load_or_default(root: &Path) -> Result<(Self, bool), OrchError> {
        let p = Self::path(root);
        if !p.exists() {
            return Ok((method(), false));
        }
        let text = std::fs::read_to_string(&p)
            .map_err(|e| OrchError::Read(p.display().to_string(), e.to_string()))?;
        let o: Self = toml::from_str(&text)
            .map_err(|e| OrchError::Parse(p.display().to_string(), e.to_string()))?;
        Ok((o, true))
    }

    pub fn save(&self, root: &Path) -> Result<(), OrchError> {
        let p = Self::path(root);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| OrchError::Write(dir.display().to_string(), e.to_string()))?;
        }
        let body = toml::to_string_pretty(self)
            .map_err(|e| OrchError::Write(p.display().to_string(), e.to_string()))?;
        let text = format!(
            "# How this team works, as Launchpad runs it. Layers: [defaults], then [team.<name>],\n\
             # then [area.\"<path>\"]; the most specific wins. rigour: light, standard, strict, proof.\n\
             # Every change to this file made through Launchpad is recorded in .launchpad/decisions.jsonl.\n\n{body}"
        );
        std::fs::write(&p, text)
            .map_err(|e| OrchError::Write(p.display().to_string(), e.to_string()))
    }

    /// The settings for `path`, given which team owns it (`teams`: name and owned prefixes).
    pub fn resolve(&self, path: &str, teams: &[(String, Vec<String>)]) -> Resolved {
        let team = owner_of(path, teams);
        let area = self
            .area
            .keys()
            .filter(|a| {
                path == a.as_str()
                    || path.starts_with(&format!("{}/", a.trim_end_matches('/')))
                    || a.as_str() == "."
            })
            .max_by_key(|a| a.len())
            .cloned();
        let mut layers: Vec<(String, &Layer)> = vec![("defaults".into(), &self.defaults)];
        if let Some(t) = &team
            && let Some(l) = self.team.get(t)
        {
            layers.push((format!("team {t}"), l));
        }
        if let Some(a) = &area
            && let Some(l) = self.area.get(a)
        {
            layers.push((format!("area {a}"), l));
        }
        let base = method().defaults;
        let mut set_by = BTreeMap::new();
        macro_rules! pick {
            ($field:ident, $default:expr) => {{
                let mut v = $default;
                let mut from = "Launchpad Method".to_string();
                for (name, l) in &layers {
                    if let Some(x) = l.$field.clone() {
                        v = x;
                        from.clone_from(name);
                    }
                }
                set_by.insert(stringify!($field).to_string(), from);
                v
            }};
        }
        let workflow = pick!(workflow, base.workflow.clone().unwrap_or_default());
        let rigour = pick!(rigour, Rigour::Standard);
        let reviewers = pick!(reviewers, vec!["owner".to_string()]);
        let wip_limit = pick!(wip_limit, 6);
        let agents = pick!(agents, true);
        let conventions = pick!(conventions, true);
        let intents = pick!(intents, false);
        let model_review_over_lines = pick!(model_review_over_lines, 200);
        let auto_approve_usd = pick!(auto_approve_usd, 0.0);
        Resolved {
            path: path.to_string(),
            team,
            area,
            workflow,
            rigour,
            reviewers,
            wip_limit,
            agents,
            conventions,
            intents,
            model_review_over_lines,
            auto_approve_usd,
            checks: rigour.checks().into_iter().map(str::to_string).collect(),
            set_by,
        }
    }

    /// Set one value on one layer (`defaults`, `team:<name>`, `area:<path>`), validated.
    pub fn set(&mut self, layer: &str, key: &str, value: &str) -> Result<(), OrchError> {
        let l = match layer.split_once(':') {
            None if layer == "defaults" => &mut self.defaults,
            Some(("team", name)) if !name.is_empty() => {
                self.team.entry(name.to_string()).or_default()
            }
            Some(("area", path)) if !path.is_empty() => self
                .area
                .entry(path.trim_end_matches('/').to_string())
                .or_default(),
            _ => {
                return Err(OrchError::Invalid(format!(
                    "layer must be defaults, team:<name> or area:<path>, not {layer}"
                )));
            }
        };
        let bad = |what: &str| OrchError::Invalid(format!("{key} must be {what}, not {value}"));
        match key {
            "workflow" => l.workflow = Some(value.to_string()),
            "rigour" => {
                l.rigour = Some(
                    Rigour::parse(value).ok_or_else(|| bad("light, standard, strict or proof"))?,
                )
            }
            "reviewers" => {
                l.reviewers = Some(
                    value
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                );
            }
            "wip_limit" => l.wip_limit = Some(value.parse().map_err(|_| bad("a whole number"))?),
            "agents" => l.agents = Some(value.parse().map_err(|_| bad("true or false"))?),
            "conventions" => l.conventions = Some(value.parse().map_err(|_| bad("true or false"))?),
            "intents" => l.intents = Some(value.parse().map_err(|_| bad("true or false"))?),
            "model_review_over_lines" => {
                l.model_review_over_lines = Some(value.parse().map_err(|_| bad("a whole number"))?);
            }
            "auto_approve_usd" => {
                let v: f64 = value.parse().map_err(|_| bad("an amount in US dollars"))?;
                if v < 0.0 {
                    return Err(bad("zero or more"));
                }
                l.auto_approve_usd = Some(v);
            }
            _ => {
                return Err(OrchError::Invalid(format!(
                    "unknown setting {key}: workflow, rigour, reviewers, wip_limit, agents, conventions, intents, model_review_over_lines, auto_approve_usd"
                )));
            }
        }
        Ok(())
    }
}

/// The team that owns `path`: the longest matching owned prefix.
pub fn owner_of(path: &str, teams: &[(String, Vec<String>)]) -> Option<String> {
    teams
        .iter()
        .flat_map(|(t, owns)| owns.iter().map(move |o| (t, o)))
        .filter(|(_, o)| {
            let o = o.trim_end_matches('/');
            path == o || path.starts_with(&format!("{o}/"))
        })
        .max_by_key(|(_, o)| o.len())
        .map(|(t, _)| t.clone())
}

/// Declared teams from people.toml.
pub fn declared_teams(root: &Path) -> Vec<(String, Vec<String>)> {
    lp_org::people::People::load(root)
        .map(|p| {
            p.teams
                .into_iter()
                .filter(|t| !t.owns.is_empty())
                .map(|t| (t.name, t.owns))
                .collect()
        })
        .unwrap_or_default()
}

/// Prices used for estimates, US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Prices {
    pub input: f64,
    pub output: f64,
}

impl Default for Prices {
    fn default() -> Self {
        Self {
            input: 3.0,
            output: 15.0,
        }
    }
}

/// What checking one change will cost, before anything runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Estimate {
    pub path: String,
    pub rigour: Rigour,
    pub added_lines: u32,
    pub model_review: bool,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub usd: f64,
    /// Under the area's auto-approve amount.
    pub auto_approved: bool,
    pub free_checks: Vec<String>,
}

/// Estimate the cost of checking `added_lines` of change in `r`'s area. Free checks cost
/// nothing; a model review reads the change plus about 3,000 tokens of context at about
/// 12 tokens a line and writes about 600.
pub fn estimate(r: &Resolved, added_lines: u32, prices: Prices) -> Estimate {
    let model_review = r.agents
        && (r.rigour >= Rigour::Strict
            || (r.rigour == Rigour::Standard && added_lines > r.model_review_over_lines));
    let (input, output) = if model_review {
        (3_000 + 12 * u64::from(added_lines), 600)
    } else {
        (0, 0)
    };
    let usd = (input as f64 * prices.input + output as f64 * prices.output) / 1_000_000.0;
    let usd = (usd * 10_000.0).round() / 10_000.0;
    Estimate {
        path: r.path.clone(),
        rigour: r.rigour,
        added_lines,
        model_review,
        input_tokens: input,
        output_tokens: output,
        usd,
        auto_approved: usd <= r.auto_approve_usd,
        free_checks: r
            .checks
            .iter()
            .filter(|c| c.as_str() != "model review")
            .cloned()
            .collect(),
    }
}

/// Agent changes open now: `lp/*` branches not yet merged into HEAD.
pub fn open_agent_changes(root: &Path) -> Vec<String> {
    std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "branch",
            "--list",
            "lp/*",
            "--no-merged",
            "HEAD",
            "--format=%(refname:short)",
        ])
        .output()
        .ok()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Whether another agent change may start under the defaults' WIP limit.
pub fn wip_allows(root: &Path, o: &Orchestration) -> (bool, usize, u32) {
    let limit = o.resolve(".", &[]).wip_limit;
    let open = open_agent_changes(root).len();
    (open < limit as usize, open, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_resolve_most_specific_first_and_say_who_set_what() {
        let mut o = method();
        o.set("team:payments", "rigour", "strict").unwrap();
        o.set("area:src/pay/ledger", "rigour", "proof").unwrap();
        o.set("area:docs", "rigour", "light").unwrap();
        let teams = vec![("payments".to_string(), vec!["src/pay".to_string()])];
        let a = o.resolve("src/pay/api.rs", &teams);
        assert_eq!(a.rigour, Rigour::Strict);
        assert_eq!(a.set_by["rigour"], "team payments");
        assert_eq!(a.set_by["workflow"], "defaults");
        let b = o.resolve("src/pay/ledger/chain.rs", &teams);
        assert_eq!(b.rigour, Rigour::Proof);
        assert_eq!(b.set_by["rigour"], "area src/pay/ledger");
        assert!(b.checks.iter().any(|c| c.contains("proof")));
        let c = o.resolve("docs/intro.md", &teams);
        assert_eq!(c.rigour, Rigour::Light);
        assert!(!c.checks.iter().any(|x| x == "model review"));
        // A path that only shares a prefix string is not inside the area.
        assert_eq!(o.resolve("docsite/x", &teams).rigour, Rigour::Standard);
    }

    #[test]
    fn bad_settings_are_refused() {
        let mut o = method();
        assert!(o.set("area:x", "rigour", "extreme").is_err());
        assert!(o.set("nowhere", "rigour", "light").is_err());
        assert!(o.set("defaults", "colour", "red").is_err());
        assert!(o.set("defaults", "auto_approve_usd", "-1").is_err());
    }

    #[test]
    fn cost_is_zero_where_only_free_checks_run() {
        let mut o = method();
        o.set("area:docs", "rigour", "light").unwrap();
        o.set("area:core", "rigour", "strict").unwrap();
        let light = estimate(&o.resolve("docs/a.md", &[]), 500, Prices::default());
        assert!(!light.model_review);
        assert_eq!(light.usd, 0.0);
        assert!(light.auto_approved);
        let small = estimate(&o.resolve("src/a.rs", &[]), 50, Prices::default());
        assert!(!small.model_review);
        let big = estimate(&o.resolve("src/a.rs", &[]), 400, Prices::default());
        assert!(big.model_review);
        let strict = estimate(&o.resolve("core/a.rs", &[]), 10, Prices::default());
        assert!(strict.model_review);
        assert_eq!(strict.input_tokens, 3_120);
        assert!(strict.usd > 0.0 && !strict.auto_approved);
        o.set("defaults", "agents", "false").unwrap();
        assert!(!estimate(&o.resolve("core/a.rs", &[]), 10, Prices::default()).model_review);
    }
}

/// One commit for replay: short sha, subject, and lines added per file.
type Commit = (String, String, Vec<(String, u32)>);

/// What an orchestration would have done to recent commits, as they were written.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub commits: usize,
    /// Commits that would have had a model review.
    pub model_reviews: usize,
    pub usd: f64,
    /// Commits held for a person: agents not allowed, or a required intent missing.
    pub held: usize,
    /// Commits that touched a proof-rigour area.
    pub proof: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrchReplay {
    pub current: Outcome,
    pub proposed: Outcome,
    /// Commits whose treatment changes, with what changes: (short sha, subject, what).
    pub changed: Vec<(String, String, String)>,
}

fn outcome_of(
    o: &Orchestration,
    commits: &[Commit],
    teams: &[(String, Vec<String>)],
    intents: &[intent::Intent],
) -> (Outcome, Vec<(bool, bool, bool)>) {
    let mut out = Outcome {
        commits: commits.len(),
        ..Outcome::default()
    };
    let mut each = Vec::new();
    for (_, _, files) in commits {
        let mut by_area: BTreeMap<String, (Resolved, u32)> = BTreeMap::new();
        let mut held = false;
        for (f, n) in files {
            let r = o.resolve(f, teams);
            if !r.agents || (r.intents && intent::covering(intents, f).is_empty()) {
                held = true;
            }
            let key = r
                .area
                .clone()
                .or_else(|| r.team.clone())
                .unwrap_or_default();
            by_area.entry(key).or_insert((r, 0)).1 += n;
        }
        let mut review = false;
        let mut proof = false;
        for (r, n) in by_area.values() {
            let e = estimate(r, *n, Prices::default());
            if e.model_review {
                review = true;
                out.usd += e.usd;
            }
            proof |= r.rigour == Rigour::Proof;
        }
        out.model_reviews += usize::from(review);
        out.held += usize::from(held);
        out.proof += usize::from(proof);
        each.push((review, held, proof));
    }
    (out, each)
}

/// Replay `proposed` against `current` over the last `n` non-merge commits.
pub fn replay(
    root: &Path,
    current: &Orchestration,
    proposed: &Orchestration,
    n: usize,
) -> OrchReplay {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "log",
            "--no-merges",
            &format!("-{n}"),
            "--numstat",
            "--format=@@%h%x09%s",
        ])
        .output();
    let text = out
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let mut commits: Vec<Commit> = Vec::new();
    for block in text.split("@@").filter(|b| !b.trim().is_empty()) {
        let mut lines = block.lines();
        let Some((sha, subject)) = lines.next().and_then(|h| h.split_once('\t')) else {
            continue;
        };
        let files = lines
            .filter_map(|l| {
                let mut p = l.split('\t');
                let a = p.next()?.parse().ok()?;
                let _ = p.next();
                Some((p.next()?.to_string(), a))
            })
            .collect();
        commits.push((sha.to_string(), subject.to_string(), files));
    }
    let teams = declared_teams(root);
    let intents = intent::list(root).unwrap_or_default();
    let (cur, a) = outcome_of(current, &commits, &teams, &intents);
    let (pro, b) = outcome_of(proposed, &commits, &teams, &intents);
    let mut changed = Vec::new();
    for ((c, x), y) in commits.iter().zip(&a).zip(&b) {
        let mut what = Vec::new();
        if x.0 != y.0 {
            what.push(if y.0 {
                "now gets model review"
            } else {
                "no longer gets model review"
            });
        }
        if x.1 != y.1 {
            what.push(if y.1 {
                "now held for a person"
            } else {
                "no longer held"
            });
        }
        if x.2 != y.2 {
            what.push(if y.2 {
                "now needs a proof"
            } else {
                "no longer needs a proof"
            });
        }
        if !what.is_empty() {
            changed.push((c.0.clone(), c.1.clone(), what.join(", ")));
        }
    }
    OrchReplay {
        current: cur,
        proposed: pro,
        changed,
    }
}
