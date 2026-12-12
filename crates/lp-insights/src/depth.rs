//! How much intelligence a repository should switch on, and what each level costs.
//!
//! Intelligence is adopted in levels. The first three read git on this machine and cost
//! nothing. The next ones spend money or need a connection, so each states its estimate,
//! computed from this repository's own size, and waits for a person to say yes. What is
//! recommended follows the depth of the team (people), of the repository (history and areas)
//! and of the goal. The deeper all three are, the cheaper each finding becomes, because the
//! same cost is spread over more history and more people.

use crate::Insights;
use serde::{Deserialize, Serialize};

/// What the person is trying to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Goal {
    /// Ship my own work better.
    Solo,
    /// Lead a team.
    Team,
    /// Spread what works across teams.
    Organisation,
}

impl Goal {
    /// Parse `solo`, `team` or `organisation` (also `org`).
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "solo" | "me" => Some(Self::Solo),
            "team" => Some(Self::Team),
            "organisation" | "organization" | "org" => Some(Self::Organisation),
            _ => None,
        }
    }

    /// The goal that fits what history shows, when the person has not said.
    pub fn from_mode(mode: &str) -> Self {
        match mode {
            "solo" => Self::Solo,
            "team" => Self::Team,
            _ => Self::Organisation,
        }
    }
}

/// Prices used for estimates, in US dollars per million tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prices {
    /// A hosted decision model's input price (Jev lists $0.042).
    pub decision_input: f64,
    /// A language model's input price.
    pub llm_input: f64,
    /// A language model's output price.
    pub llm_output: f64,
}

impl Default for Prices {
    fn default() -> Self {
        Self {
            decision_input: 0.042,
            llm_input: 3.0,
            llm_output: 15.0,
        }
    }
}

/// One level of intelligence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Level {
    pub id: u8,
    pub name: String,
    /// What it adds, in one sentence.
    pub adds: String,
    /// The estimate in words ("free, on this machine", "about $0.13 once").
    pub cost: String,
    /// Estimated dollars (0 when free).
    pub usd: f64,
    /// Estimated tokens (0 when none are used).
    pub tokens: u64,
    /// True when nothing leaves this machine.
    pub local: bool,
    /// `on`, `available`, `not needed`, `needs a connector`, or `not built yet`.
    pub status: String,
    pub recommended: bool,
    /// Why it is or is not recommended here.
    pub why: String,
}

fn money(usd: f64) -> String {
    if usd < 0.01 {
        "under $0.01".into()
    } else if usd < 1.0 {
        format!("about ${usd:.2}")
    } else {
        format!("about ${usd:.0}")
    }
}

/// The levels for this repository and goal, with estimates from its own size.
pub fn intelligence_plan(ins: &Insights, goal: Goal, prices: &Prices) -> Vec<Level> {
    let commits = ins.summary.commits as u64;
    let areas = ins.summary.areas.max(1) as u64;
    let people = ins.org.active_people;
    let teams = ins.org.teams.len();
    let solo = ins.org.mode == "solo";
    let deep = commits >= 2_000 || people >= 25;

    let classify_tokens = commits * 150;
    let classify_usd = classify_tokens as f64 * prices.decision_input / 1e6;
    let summary_in = areas * 3_000;
    let summary_out = areas * 250;
    let summary_usd =
        (summary_in as f64 * prices.llm_input + summary_out as f64 * prices.llm_output) / 1e6;

    vec![
        Level {
            id: 1,
            name: "X-ray and findings".into(),
            adds: "Where time goes, habits worth spreading, hotspots, and the workflows that act on them.".into(),
            cost: "free, on this machine".into(),
            usd: 0.0,
            tokens: 0,
            local: true,
            status: "on".into(),
            recommended: true,
            why: "Every repository starts here.".into(),
        },
        Level {
            id: 2,
            name: "Team model".into(),
            adds: "Who works on what, who owns what, who to ask, and areas only one person knows; you correct it in people.toml.".into(),
            cost: "free, on this machine".into(),
            usd: 0.0,
            tokens: 0,
            local: true,
            status: if solo { "not needed" } else { "on" }.into(),
            recommended: !solo && goal != Goal::Solo,
            why: if solo {
                "One person works here, so there is no responsibility structure to model.".into()
            } else {
                format!("{people} active people; responsibility needs a model.")
            },
        },
        Level {
            id: 3,
            name: "Coordination".into(),
            adds: "Where the code couples teams, whether their people meet in it (barriers and bridges), and predictions tested on recent history.".into(),
            cost: "free, on this machine".into(),
            usd: 0.0,
            tokens: 0,
            local: true,
            status: if teams >= 2 { "on" } else { "not needed" }.into(),
            recommended: teams >= 2 && goal != Goal::Solo,
            why: if teams >= 2 {
                format!("{teams} teams; coordination between them is where productivity leaks.")
            } else {
                "Fewer than two teams, so there is no boundary to coordinate across.".into()
            },
        },
        Level {
            id: 4,
            name: "Sharper change classification".into(),
            adds: "A decision model reads each change instead of its title, so fixes and features are told apart in any commit style.".into(),
            cost: format!(
                "free with Laya on this machine (a one-time download of about 1 GB); {} once with Jev for {commits} commits, which sends commit titles off this machine",
                money(classify_usd)
            ),
            usd: classify_usd,
            tokens: classify_tokens,
            local: false,
            status: "not built yet".into(),
            recommended: deep && goal != Goal::Solo,
            why: if deep {
                format!("{commits} commits: better classification sharpens every finding, at {} per 1,000 commits.", money(classify_usd * 1000.0 / commits.max(1) as f64))
            } else {
                "History this size is classified well enough by its titles.".into()
            },
        },
        Level {
            id: 5,
            name: "Area summaries".into(),
            adds: "A language model writes one paragraph per area (what it does, how it changes), so new people and agents learn the map faster.".into(),
            cost: format!(
                "{} once for {areas} areas (about {} tokens in, {} out, at ${}/{} per million), sent to the model you choose",
                money(summary_usd),
                summary_in,
                summary_out,
                prices.llm_input,
                prices.llm_output
            ),
            usd: summary_usd,
            tokens: summary_in + summary_out,
            local: false,
            status: "not built yet".into(),
            recommended: goal == Goal::Organisation && areas >= 8,
            why: format!("{areas} areas; summaries pay off when people join or move between them."),
        },
        Level {
            id: 6,
            name: "Review and ticket signals".into(),
            adds: "Who reviews whom and which tickets move together, through GitHub, GitLab or Jira over MCP: the communication git cannot see.".into(),
            cost: "no model cost; API calls to your forge with your token".into(),
            usd: 0.0,
            tokens: 0,
            local: false,
            status: "needs a connector".into(),
            recommended: goal == Goal::Organisation && people >= 10,
            why: "Git shows who changed what, not who talked to whom; reviews close that gap.".into(),
        },
    ]
}
