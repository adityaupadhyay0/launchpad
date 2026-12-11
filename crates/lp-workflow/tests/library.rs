#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_workflow::*;

#[test]
fn one_persons_workflow_becomes_every_repositorys() {
    let org = tempfile::tempdir().unwrap();
    let alice = tempfile::tempdir().unwrap();
    let bob = tempfile::tempdir().unwrap();
    let org_s = org.path().to_string_lossy().replace('\\', "/");
    for r in [alice.path(), bob.path()] {
        std::fs::create_dir_all(r.join(".launchpad/workflows")).unwrap();
        std::fs::write(
            r.join(".launchpad/config.toml"),
            format!("org = \"{org_s}\"\n"),
        )
        .unwrap();
    }
    // Alice refines tdd in her repository and shares it.
    let mut mine = find(alice.path(), "tdd").unwrap();
    mine.name = "our-tdd".into();
    mine.version = "1.0.0".into();
    mine.stages[1].max_changed_lines = Some(80);
    std::fs::write(
        alice.path().join(".launchpad/workflows/our-tdd.toml"),
        toml::to_string(&mine).unwrap(),
    )
    .unwrap();
    let lib = library_for(alice.path());
    let (path, v) = share(alice.path(), &lib, "our-tdd", None, "patch").unwrap();
    assert!(path.ends_with("workflows/our-tdd.toml"));
    assert_eq!(v, "1.0.0");
    // Bob gets it without copying anything.
    let got = find(bob.path(), "our-tdd").unwrap();
    assert_eq!(got.stages[1].max_changed_lines, Some(80));
    assert!(got.source.unwrap().contains("shared from"));
    let listed = list(bob.path()).unwrap();
    assert!(
        listed
            .iter()
            .any(|(w, o)| w.name == "our-tdd" && *o == Origin::Org)
    );
    // Sharing again bumps past the library's version; a team level wins over the organisation.
    let (_, v2) = share(alice.path(), &lib, "our-tdd", None, "minor").unwrap();
    assert_eq!(v2, "1.1.0");
    let (_, _) = share(alice.path(), &lib, "our-tdd", Some("payments"), "patch").unwrap();
    std::fs::write(
        bob.path().join(".launchpad/config.toml"),
        format!("org = \"{org_s}\"\nteam = \"payments\"\n"),
    )
    .unwrap();
    let listed = list(bob.path()).unwrap();
    assert!(
        listed
            .iter()
            .any(|(w, o)| w.name == "our-tdd" && *o == Origin::Team)
    );
    // Only repository workflows can be shared.
    assert!(share(bob.path(), &library_for(bob.path()), "tdd", None, "patch").is_err());
}
