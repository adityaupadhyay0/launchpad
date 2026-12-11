#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_core::*;
use lp_gov::*;

fn profile() -> DeploymentProfile {
    let mut p = DeploymentProfile::conservative_default("acme", "adi");
    p.objectives.push(Objective {
        metric: "cost_per_accepted_change".into(),
        direction: Direction::Decrease,
        baseline: None,
        target: None,
        unit: Some("usd".into()),
        scope: "deployment".into(),
        constraints: vec![],
    });
    p.roles.push(RoleBinding {
        principal: "ravi".into(),
        role: Role::Approver,
    });
    for (id, level) in [
        ("format.code", AutonomyLevel::DecideAndLog),
        ("merge.bugfix", AutonomyLevel::DecideWithVeto),
        ("change.tests", AutonomyLevel::ProposeAndWait),
        ("deploy.prod", AutonomyLevel::Prohibited),
    ] {
        p.decision_classes.push(DecisionClass {
            id: id.into(),
            description: id.into(),
            reversibility: Reversibility::Reversible,
            blast_radius: BlastRadius::Module,
            knowledge_type: KnowledgeType::Codified,
            verifiability: Verifiability::MachineVerifiable,
            autonomy: level,
        });
    }
    p
}

fn run() -> Actor {
    Actor::Launchpad {
        run_id: "run-1".into(),
    }
}
fn human(p: &str) -> Actor {
    Actor::Human {
        principal: p.into(),
    }
}

#[test]
fn autonomy_levels_map_to_verdicts() {
    let p = profile();
    assert_eq!(decide(&p, "format.code", &run()), Verdict::Allow);
    assert_eq!(
        decide(&p, "merge.bugfix", &run()),
        Verdict::AllowWithVetoWindow
    );
    assert_eq!(decide(&p, "change.tests", &run()), Verdict::RequireApproval);
    assert_eq!(decide(&p, "deploy.prod", &run()), Verdict::Deny);
}

#[test]
fn unknown_class_fails_safe() {
    assert_eq!(
        decide(&profile(), "something.new", &run()),
        Verdict::RequireApproval
    );
}

#[test]
fn humans_are_not_limited_by_autonomy() {
    assert_eq!(
        decide(&profile(), "deploy.prod", &human("adi")),
        Verdict::Allow
    );
}

#[test]
fn observation_mode_denies_launchpad_everything() {
    let mut p = profile();
    p.reach = ActionReach::ObserveOnly;
    assert_eq!(decide(&p, "format.code", &run()), Verdict::Deny);
    let mut p = profile();
    p.objectives.clear();
    assert_eq!(decide(&p, "format.code", &run()), Verdict::Deny);
}

#[test]
fn reach_is_ordered_and_observation_caps_it() {
    let mut p = profile();
    p.reach = ActionReach::OpenPullRequests;
    assert!(reach_allows(&p, ActionReach::Propose));
    assert!(reach_allows(&p, ActionReach::OpenPullRequests));
    assert!(!reach_allows(&p, ActionReach::Merge));
    p.objectives.clear();
    assert!(reach_allows(&p, ActionReach::ObserveOnly));
    assert!(!reach_allows(&p, ActionReach::Propose));
}

fn next(p: &DeploymentProfile) -> DeploymentProfile {
    let mut n = p.clone();
    n.version += 1;
    n.reach = ActionReach::OpenPullRequests;
    n
}

#[test]
fn gov04_launchpad_can_never_apply_profile_changes() {
    let mut p = profile();
    p.invariants.no_self_escalation = false; // even with the preset disabled
    p.roles.push(RoleBinding {
        principal: "run-1".into(),
        role: Role::Admin,
    });
    assert_eq!(
        authorize_profile_change(&p, &next(&p), &run()),
        Err(GovError::SelfModification)
    );
}

#[test]
fn only_admins_change_profiles() {
    let p = profile();
    assert_eq!(
        authorize_profile_change(&p, &next(&p), &human("ravi")),
        Err(GovError::NotAuthorized("ravi".into()))
    );
    assert_eq!(
        authorize_profile_change(&p, &next(&p), &human("adi")),
        Ok(())
    );
}

#[test]
fn versions_must_advance_by_one() {
    let p = profile();
    let mut n = next(&p);
    n.version = p.version + 2;
    assert_eq!(
        authorize_profile_change(&p, &n, &human("adi")),
        Err(GovError::VersionConflict {
            expected: p.version + 1,
            got: p.version + 2
        })
    );
}

#[test]
fn invalid_and_lockout_proposals_are_rejected() {
    let p = profile();
    let mut n = next(&p);
    n.roles.retain(|r| r.role != Role::Admin);
    assert_eq!(
        authorize_profile_change(&p, &n, &human("adi")),
        Err(GovError::WouldLockOut)
    );
    let mut n = next(&p);
    n.name = "".into();
    assert_eq!(
        authorize_profile_change(&p, &n, &human("adi")),
        Err(GovError::InvalidProfile(vec![ProfileError::EmptyName]))
    );
}
