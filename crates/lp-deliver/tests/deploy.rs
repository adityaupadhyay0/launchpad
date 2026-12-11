#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_deliver::*;

#[test]
fn deploy_plans_come_from_the_repository_config() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    assert!(matches!(
        plan_deploy(r, "staging"),
        Err(DeliverError::NoDeployConfig)
    ));
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    std::fs::write(
        r.join(".launchpad/deploy.toml"),
        "[environments.staging]\ncommand = \"git --version\"\n\n[environments.broken]\ncommand = \"git definitely-not-a-command\"\n",
    )
    .unwrap();
    let p = plan_deploy(r, "staging").unwrap();
    assert_eq!(
        p,
        DeployPlan {
            environment: "staging".into(),
            command: "git --version".into()
        }
    );
    assert!(
        matches!(plan_deploy(r, "prod"), Err(DeliverError::UnknownEnvironment(e)) if e == "prod")
    );

    let ok = execute_deploy(r, &p).unwrap();
    assert!(ok.success);
    assert_eq!(ok.exit_code, Some(0));
    assert!(ok.output_tail.contains("git version"), "{}", ok.output_tail);
    let bad = execute_deploy(r, &plan_deploy(r, "broken").unwrap()).unwrap();
    assert!(!bad.success);
    assert_ne!(bad.exit_code, Some(0));
}
