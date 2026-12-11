//! Launchpad domain types shared by every crate.
//!
//! The deployment profile (SRS 2.3) is the single, versioned record of every
//! configurable behavior. Only authenticated humans may change it (GOV-04).

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Who performed an action: a person or a Launchpad run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Actor {
    /// An authenticated human, identified by principal (e.g. an email or OIDC subject).
    Human { principal: String },
    /// A Launchpad run, identified by its run id.
    Launchpad { run_id: String },
}

/// How much authority Launchpad holds for a decision class (GOV-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyLevel {
    /// Level 1: decide and log.
    DecideAndLog,
    /// Level 2: decide, with a veto window for humans.
    DecideWithVeto,
    /// Level 3: propose and wait for approval.
    ProposeAndWait,
    /// Level 4: never allowed.
    Prohibited,
}

/// How hard a decision is to undo (GOV-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reversibility {
    /// Undone cheaply and completely.
    Reversible,
    /// Can be undone, at real cost.
    CostlyToReverse,
    /// Cannot be undone.
    Irreversible,
}

/// How far the effects of a decision reach (GOV-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlastRadius {
    /// One file or function.
    Local,
    /// One module or package.
    Module,
    /// One repository.
    Repository,
    /// Several repositories or teams.
    Organization,
    /// Customers, users or third parties.
    External,
}

/// What kind of knowledge a decision depends on (GOV-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeType {
    /// Written rules, tests or specifications.
    Codified,
    /// Judgment held by people.
    Tacit,
}

/// How well the result of a decision can be checked (GOV-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verifiability {
    /// Fully checked by machine.
    MachineVerifiable,
    /// Partly checked by machine.
    PartiallyVerifiable,
    /// Needs human judgment.
    HumanJudgment,
}

/// A category of decision with its assigned autonomy (GOV-01, GOV-02).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionClass {
    /// Stable identifier, lowercase with dots or dashes (e.g. `merge.bugfix`).
    pub id: String,
    /// One-line description.
    pub description: String,
    /// How hard the decision is to undo.
    pub reversibility: Reversibility,
    /// How far its effects reach.
    pub blast_radius: BlastRadius,
    /// What knowledge it depends on.
    pub knowledge_type: KnowledgeType,
    /// How well its result can be checked.
    pub verifiability: Verifiability,
    /// The authority Launchpad holds for it.
    pub autonomy: AutonomyLevel,
}

/// Direction in which an objective's metric should move (OBJ-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Higher is better.
    Increase,
    /// Lower is better.
    Decrease,
    /// Hold steady.
    Maintain,
}

/// A declared objective (OBJ-01). Launchpad never invents one (OBJ-02).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Objective {
    /// Metric name, e.g. `cycle_time` or `cost_per_accepted_change`.
    pub metric: String,
    /// Which way the metric should move.
    pub direction: Direction,
    /// Current value, if known.
    #[serde(default)]
    pub baseline: Option<f64>,
    /// Target value, if set.
    #[serde(default)]
    pub target: Option<f64>,
    /// Unit, e.g. `days` or `usd`.
    #[serde(default)]
    pub unit: Option<String>,
    /// Where it applies: deployment, team, codebase or work class.
    pub scope: String,
    /// Constraints that must hold while pursuing it.
    #[serde(default)]
    pub constraints: Vec<String>,
}

/// How far Launchpad may act on external systems (EXE-07). Ordered from least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionReach {
    /// Read only (observation mode, DISC-13).
    ObserveOnly,
    /// Produce proposals; change nothing outside its sandbox.
    Propose,
    /// Open pull requests.
    OpenPullRequests,
    /// Merge changes.
    Merge,
    /// Deploy changes.
    Deploy,
}

/// How fresh a source must be (DISC-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    /// Periodic batch sync.
    Batch,
    /// Within minutes.
    NearRealTime,
    /// As events happen.
    RealTime,
}

/// A source Launchpad may read, with the purposes it may be used for (DISC-15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePolicy {
    /// Unique name, e.g. `github-main`.
    pub name: String,
    /// Kind, e.g. `git`, `issues`, `ci`, `chat`, `mcp`.
    pub kind: String,
    /// Purposes this source may serve; must not be empty.
    pub purposes: Vec<String>,
    /// Required freshness.
    pub freshness: Freshness,
}

/// The recommended invariant presets (GOV-05). Each can be disabled by a human.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invariants {
    /// Launchpad may never raise its own authority.
    pub no_self_escalation: bool,
    /// Every action is recorded.
    pub audit_trail_always_on: bool,
    /// No change without an evidence bundle.
    pub evidence_before_change: bool,
    /// A human can pause everything.
    pub human_kill_switch: bool,
}

impl Default for Invariants {
    fn default() -> Self {
        Self {
            no_self_escalation: true,
            audit_trail_always_on: true,
            evidence_before_change: true,
            human_kill_switch: true,
        }
    }
}

/// Role a human holds in a deployment (GOV-06).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// May change the deployment profile.
    Admin,
    /// May approve proposals and escalations.
    Approver,
    /// May read.
    Viewer,
}

/// Binds a human principal to a role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleBinding {
    /// The human principal.
    pub principal: String,
    /// The role held.
    pub role: Role,
}

/// The full configuration of one deployment (SRS 2.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeploymentProfile {
    /// Monotonic version; every accepted change increments it by exactly one.
    pub version: u64,
    /// Deployment name.
    pub name: String,
    /// Declared objectives (OBJ-01). Empty means observation mode (OBJ-02).
    #[serde(default)]
    pub objectives: Vec<Objective>,
    /// How far Launchpad may act.
    pub reach: ActionReach,
    /// Sources Launchpad may read.
    #[serde(default)]
    pub sources: Vec<SourcePolicy>,
    /// Decision classes and their autonomy.
    #[serde(default)]
    pub decision_classes: Vec<DecisionClass>,
    /// Invariant presets.
    #[serde(default)]
    pub invariants: Invariants,
    /// Human roles.
    #[serde(default)]
    pub roles: Vec<RoleBinding>,
}

/// One problem found while validating a profile.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProfileError {
    /// `name` is empty or whitespace.
    #[error("profile name is empty")]
    EmptyName,
    /// No human holds the Admin role, so nobody could ever change the profile.
    #[error("no human holds the admin role")]
    NoAdmin,
    /// Two decision classes share an id.
    #[error("duplicate decision class id `{0}`")]
    DuplicateDecisionClass(String),
    /// A decision class id is not lowercase `[a-z0-9.-]+`.
    #[error("invalid decision class id `{0}`")]
    InvalidDecisionClassId(String),
    /// Two sources share a name.
    #[error("duplicate source name `{0}`")]
    DuplicateSource(String),
    /// A source declares no purposes (DISC-15).
    #[error("source `{0}` declares no purposes")]
    SourceWithoutPurpose(String),
    /// An objective has an empty metric or scope.
    #[error("objective {0} has an empty metric or scope")]
    IncompleteObjective(usize),
    /// An objective's target contradicts its direction relative to the baseline.
    #[error("objective `{0}` target contradicts its direction")]
    ContradictoryTarget(String),
}

/// Errors loading a profile from text.
#[derive(Debug, Error)]
pub enum LoadError {
    /// The TOML could not be parsed.
    #[error("cannot parse profile: {0}")]
    Parse(String),
}

impl DeploymentProfile {
    /// Conservative defaults for a new deployment (SRS open question 1):
    /// version 1, reach `Propose`, no objectives (so observation mode),
    /// no sources, no decision classes, all invariants on, and `admin` as the only Admin.
    pub fn conservative_default(name: &str, admin: &str) -> Self {
        Self {
            version: 1,
            name: name.to_string(),
            objectives: Vec::new(),
            reach: ActionReach::Propose,
            sources: Vec::new(),
            decision_classes: Vec::new(),
            invariants: Invariants::default(),
            roles: vec![RoleBinding {
                principal: admin.to_string(),
                role: Role::Admin,
            }],
        }
    }

    /// True when Launchpad must only observe: reach is `ObserveOnly` or no objective is declared (OBJ-02).
    pub fn is_observation_mode(&self) -> bool {
        self.reach == ActionReach::ObserveOnly || self.objectives.is_empty()
    }

    /// True when `principal` holds `role`.
    pub fn has_role(&self, principal: &str, role: Role) -> bool {
        self.roles
            .iter()
            .any(|rb| rb.principal == principal && rb.role == role)
    }

    /// Find a decision class by id.
    pub fn decision_class(&self, id: &str) -> Option<&DecisionClass> {
        self.decision_classes.iter().find(|dc| dc.id == id)
    }

    /// Validate the profile and return every problem found, in the order the
    /// variants of [`ProfileError`] are declared, then by position.
    /// `ContradictoryTarget` applies only when baseline and target are both set:
    /// Increase needs target > baseline, Decrease needs target < baseline,
    /// Maintain needs target == baseline.
    pub fn validate(&self) -> Result<(), Vec<ProfileError>> {
        let mut errors = Vec::new();

        if self.name.trim().is_empty() {
            errors.push(ProfileError::EmptyName);
        }

        // GOV-06
        if !self.roles.iter().any(|rb| rb.role == Role::Admin) {
            errors.push(ProfileError::NoAdmin);
        }

        let mut seen_classes = std::collections::HashSet::new();
        for dc in &self.decision_classes {
            if !seen_classes.insert(dc.id.as_str()) {
                errors.push(ProfileError::DuplicateDecisionClass(dc.id.clone()));
            }
        }

        for dc in &self.decision_classes {
            let valid = !dc.id.is_empty()
                && dc.id.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'
                });
            if !valid {
                errors.push(ProfileError::InvalidDecisionClassId(dc.id.clone()));
            }
        }

        let mut seen_sources = std::collections::HashSet::new();
        for src in &self.sources {
            if !seen_sources.insert(src.name.as_str()) {
                errors.push(ProfileError::DuplicateSource(src.name.clone()));
            }
        }

        // DISC-15
        for src in &self.sources {
            if src.purposes.is_empty() {
                errors.push(ProfileError::SourceWithoutPurpose(src.name.clone()));
            }
        }

        // OBJ-01
        for (idx, obj) in self.objectives.iter().enumerate() {
            if obj.metric.trim().is_empty() || obj.scope.trim().is_empty() {
                errors.push(ProfileError::IncompleteObjective(idx));
            }
        }

        for obj in &self.objectives {
            if let (Some(baseline), Some(target)) = (obj.baseline, obj.target) {
                let contradictory = match obj.direction {
                    Direction::Increase => target <= baseline,
                    Direction::Decrease => target >= baseline,
                    Direction::Maintain => target.total_cmp(&baseline) != std::cmp::Ordering::Equal,
                };
                if contradictory {
                    errors.push(ProfileError::ContradictoryTarget(obj.metric.clone()));
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// Parse a profile from TOML.
    pub fn from_toml(text: &str) -> Result<Self, LoadError> {
        toml::from_str(text).map_err(|e| LoadError::Parse(e.to_string()))
    }

    /// Serialize the profile to TOML.
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
}
