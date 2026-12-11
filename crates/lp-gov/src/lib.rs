//! Governance core: who may decide what (GOV-01..GOV-05).

use lp_core::{ActionReach, Actor, AutonomyLevel, DeploymentProfile, ProfileError, Role};
use thiserror::Error;

/// The outcome of asking whether an actor may take a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Go ahead and log it.
    Allow,
    /// Go ahead, but humans can veto within the window.
    AllowWithVetoWindow,
    /// Stop and ask a human.
    RequireApproval,
    /// Never.
    Deny,
}

/// Governance errors.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GovError {
    /// A Launchpad run tried to change the deployment profile (GOV-04).
    #[error("Launchpad may propose profile changes but never apply them")]
    SelfModification,
    /// The human does not hold the Admin role.
    #[error("`{0}` is not an admin of this deployment")]
    NotAuthorized(String),
    /// The proposed version is not current version + 1.
    #[error("expected version {expected}, got {got}")]
    VersionConflict {
        /// The version the change must carry.
        expected: u64,
        /// The version it carried.
        got: u64,
    },
    /// The proposed profile is invalid.
    #[error("proposed profile is invalid: {0:?}")]
    InvalidProfile(Vec<ProfileError>),
    /// The proposal would leave no admin able to change the profile again.
    #[error("change would remove the last admin")]
    WouldLockOut,
}

/// Decide whether `actor` may take a decision of class `class_id` (GOV-02).
///
/// - Humans: `Allow` (human authority comes from roles, checked elsewhere).
/// - Launchpad, unknown class: `RequireApproval` (fail safe).
/// - Launchpad, known class: map its autonomy level:
///   decide_and_log → Allow, decide_with_veto → AllowWithVetoWindow,
///   propose_and_wait → RequireApproval, prohibited → Deny.
/// - Launchpad in observation mode: `Deny` for every class (DISC-13).
pub fn decide(profile: &DeploymentProfile, class_id: &str, actor: &Actor) -> Verdict {
    match actor {
        Actor::Human { .. } => Verdict::Allow,
        Actor::Launchpad { .. } => {
            if profile.is_observation_mode() {
                return Verdict::Deny;
            }
            match profile.decision_class(class_id) {
                None => Verdict::RequireApproval,
                Some(dc) => match dc.autonomy {
                    AutonomyLevel::DecideAndLog => Verdict::Allow,
                    AutonomyLevel::DecideWithVeto => Verdict::AllowWithVetoWindow,
                    AutonomyLevel::ProposeAndWait => Verdict::RequireApproval,
                    AutonomyLevel::Prohibited => Verdict::Deny,
                },
            }
        }
    }
}

/// True when the profile grants at least `required` reach (EXE-07).
/// In observation mode only `ObserveOnly` is granted.
pub fn reach_allows(profile: &DeploymentProfile, required: ActionReach) -> bool {
    let granted = if profile.is_observation_mode() {
        ActionReach::ObserveOnly
    } else {
        profile.reach
    };
    granted >= required
}

/// Authorize replacing `current` with `proposed` (GOV-04, GOV-11). Checks, in order:
/// 1. A Launchpad actor → `SelfModification`, always, whatever the invariants say.
/// 2. A human without Admin in `current` → `NotAuthorized(principal)`.
/// 3. `proposed.version != current.version + 1` → `VersionConflict`.
/// 4. `proposed.validate()` fails → `InvalidProfile(errors)`; except that when the
///    only error is `NoAdmin`, return `WouldLockOut` instead.
pub fn authorize_profile_change(
    current: &DeploymentProfile,
    proposed: &DeploymentProfile,
    actor: &Actor,
) -> Result<(), GovError> {
    // GOV-04
    let principal = match actor {
        Actor::Launchpad { .. } => return Err(GovError::SelfModification),
        Actor::Human { principal } => principal,
    };

    if !current.has_role(principal, Role::Admin) {
        return Err(GovError::NotAuthorized(principal.clone()));
    }

    if proposed.version != current.version + 1 {
        return Err(GovError::VersionConflict {
            expected: current.version + 1,
            got: proposed.version,
        });
    }

    if let Err(errors) = proposed.validate() {
        if errors == [ProfileError::NoAdmin] {
            return Err(GovError::WouldLockOut);
        }
        return Err(GovError::InvalidProfile(errors));
    }

    Ok(())
}
