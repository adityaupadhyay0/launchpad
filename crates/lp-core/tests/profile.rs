#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_core::*;

fn objective(direction: Direction, baseline: Option<f64>, target: Option<f64>) -> Objective {
    Objective {
        metric: "cycle_time".into(),
        direction,
        baseline,
        target,
        unit: Some("days".into()),
        scope: "deployment".into(),
        constraints: vec![],
    }
}

fn class(id: &str) -> DecisionClass {
    DecisionClass {
        id: id.into(),
        description: "test".into(),
        reversibility: Reversibility::Reversible,
        blast_radius: BlastRadius::Local,
        knowledge_type: KnowledgeType::Codified,
        verifiability: Verifiability::MachineVerifiable,
        autonomy: AutonomyLevel::ProposeAndWait,
    }
}

#[test]
fn conservative_default_is_safe() {
    let p = DeploymentProfile::conservative_default("acme", "adi@example.com");
    assert_eq!(p.version, 1);
    assert_eq!(p.name, "acme");
    assert_eq!(p.reach, ActionReach::Propose);
    assert!(p.objectives.is_empty());
    assert_eq!(p.invariants, Invariants::default());
    assert!(p.has_role("adi@example.com", Role::Admin));
    assert!(!p.has_role("adi@example.com", Role::Viewer));
    assert!(
        p.is_observation_mode(),
        "no objective declared means observation mode"
    );
    assert_eq!(p.validate(), Ok(()));
}

#[test]
fn observation_mode_rules() {
    let mut p = DeploymentProfile::conservative_default("acme", "adi");
    p.objectives
        .push(objective(Direction::Decrease, Some(9.3), Some(1.0)));
    assert!(!p.is_observation_mode());
    p.reach = ActionReach::ObserveOnly;
    assert!(p.is_observation_mode());
}

#[test]
fn decision_class_lookup() {
    let mut p = DeploymentProfile::conservative_default("acme", "adi");
    p.decision_classes.push(class("merge.bugfix"));
    assert_eq!(
        p.decision_class("merge.bugfix").map(|c| c.autonomy),
        Some(AutonomyLevel::ProposeAndWait)
    );
    assert!(p.decision_class("deploy.prod").is_none());
}

#[test]
fn validate_reports_every_problem_in_declared_order() {
    let mut p = DeploymentProfile::conservative_default("  ", "adi");
    p.roles.clear();
    p.decision_classes = vec![class("a.b"), class("a.b"), class("Bad Id")];
    p.sources = vec![
        SourcePolicy {
            name: "gh".into(),
            kind: "git".into(),
            purposes: vec!["discovery".into()],
            freshness: Freshness::Batch,
        },
        SourcePolicy {
            name: "gh".into(),
            kind: "git".into(),
            purposes: vec![],
            freshness: Freshness::Batch,
        },
    ];
    let mut incomplete = objective(Direction::Increase, None, None);
    incomplete.metric = "".into();
    p.objectives = vec![
        incomplete,
        objective(Direction::Increase, Some(10.0), Some(5.0)),
        objective(Direction::Maintain, Some(1.0), Some(1.0)),
    ];
    let errs = p.validate().unwrap_err();
    assert_eq!(
        errs,
        vec![
            ProfileError::EmptyName,
            ProfileError::NoAdmin,
            ProfileError::DuplicateDecisionClass("a.b".into()),
            ProfileError::InvalidDecisionClassId("Bad Id".into()),
            ProfileError::DuplicateSource("gh".into()),
            ProfileError::SourceWithoutPurpose("gh".into()),
            ProfileError::IncompleteObjective(0),
            ProfileError::ContradictoryTarget("cycle_time".into()),
        ]
    );
}

#[test]
fn admin_must_be_admin_role() {
    let mut p = DeploymentProfile::conservative_default("acme", "adi");
    p.roles = vec![RoleBinding {
        principal: "adi".into(),
        role: Role::Approver,
    }];
    assert_eq!(p.validate(), Err(vec![ProfileError::NoAdmin]));
}

#[test]
fn toml_round_trip() {
    let mut p = DeploymentProfile::conservative_default("acme", "adi");
    p.objectives
        .push(objective(Direction::Decrease, Some(9.3), Some(1.0)));
    p.decision_classes.push(class("merge.bugfix"));
    let text = p.to_toml();
    assert!(text.contains("name = \"acme\""));
    let back = DeploymentProfile::from_toml(&text).unwrap();
    assert_eq!(back, p);
}

#[test]
fn toml_parse_error_is_reported() {
    assert!(matches!(
        DeploymentProfile::from_toml("version = "),
        Err(LoadError::Parse(_))
    ));
}

#[test]
fn minimal_toml_uses_defaults() {
    let text = r#"
version = 3
name = "solo"
reach = "observe_only"

[[roles]]
principal = "adi"
role = "admin"
"#;
    let p = DeploymentProfile::from_toml(text).unwrap();
    assert_eq!(p.version, 3);
    assert_eq!(p.invariants, Invariants::default());
    assert!(p.objectives.is_empty() && p.sources.is_empty() && p.decision_classes.is_empty());
    assert!(p.is_observation_mode());
    assert_eq!(p.validate(), Ok(()));
}
