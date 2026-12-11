#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;

fn lp(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn organisation_commands_attribute_every_decision() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("repo");
    let org = d.path().join("org");
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    std::fs::write(
        r.join(".launchpad/config.toml"),
        format!("org = {:?}\n", org.display().to_string()),
    )
    .unwrap();
    std::fs::write(
        r.join(".launchpad/people.toml"),
        "[[person]]\nname = \"asha\"\nroles = [\"admin\"]\n\n[[person]]\nname = \"meera\"\nroles = [\"viewer\"]\n",
    )
    .unwrap();
    let rp = r.to_str().unwrap();

    let out = lp(&[
        "promote",
        "Run the formatter.",
        "--to",
        "org",
        "--as",
        "meera",
        "--repo",
        rp,
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("does not hold role admin"));
    let out = lp(&[
        "promote",
        "Run the formatter.",
        "--to",
        "org",
        "--as",
        "asha",
        "--repo",
        rp,
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(org.join("lessons.md").is_file());

    let out = lp(&["audit", "--repo", rp]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        text.contains("asha") && text.contains("lesson.promote"),
        "{text}"
    );
    assert!(text.contains("1 actions, 0 unattributed"), "{text}");

    let people = String::from_utf8_lossy(&lp(&["people", "--repo", rp]).stdout).to_string();
    assert!(
        people.contains("asha") && people.contains("1 actions"),
        "{people}"
    );

    let ws = d.path().join("launchpad-workspace.toml");
    std::fs::write(
        &ws,
        "name = \"acme\"\n[[repo]]\npath = \"repo\"\nteam = \"core\"\n",
    )
    .unwrap();
    let out = lp(&["workspace", "--file", ws.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("| core | 0 |"));

    for args in [
        vec!["autonomy", "--repo", rp],
        vec!["review-time", "--repo", rp],
        vec!["improve", "--repo", rp],
    ] {
        let out = lp(&args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn workflows_travel_through_a_registry_index() {
    let d = tempfile::tempdir().unwrap();
    let a = d.path().join("a");
    let b = d.path().join("b");
    let index = d.path().join("index");
    std::fs::create_dir_all(a.join(".launchpad/workflows")).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::create_dir_all(&index).unwrap();
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&index)
            .args(["init", "-q", "-b", "main"])
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(
        a.join(".launchpad/workflows/careful.toml"),
        "schema = 1\nname = \"careful\"\ntitle = \"Careful\"\nversion = \"1.0.0\"\nprinciple = \"Lint, then verify.\"\nharness = \"standard\"\n\n[[stages]]\nid = \"lint\"\ninstruction = \"Fix whatever the linter reports.\"\nscope = \"any\"\ncheck = \"command\"\ncommand = \"cargo clippy\"\n\n[[stages]]\nid = \"finish\"\ninstruction = \"Finish the change; keep tests green.\"\nscope = \"any\"\ncheck = \"tests_pass\"\n",
    )
    .unwrap();
    let (ap, bp, ip) = (
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        index.to_str().unwrap(),
    );
    let out = lp(&[
        "workflows",
        "publish",
        "careful",
        "--index",
        ip,
        "--score",
        "--repo",
        ap,
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let found =
        String::from_utf8_lossy(&lp(&["workflows", "search", "careful", "--index", ip]).stdout)
            .to_string();
    assert!(
        found.contains("careful@1.0.0") && found.contains("runs: cargo clippy"),
        "{found}"
    );

    let out = lp(&[
        "workflows",
        "install",
        "careful@1.0.0",
        "--index",
        ip,
        "--repo",
        bp,
    ]);
    assert_eq!(out.status.code(), Some(2), "commands need approval");
    assert!(!b.join(".launchpad/workflows/careful.toml").exists());
    let out = lp(&[
        "workflows",
        "install",
        "careful@1.0.0",
        "--index",
        ip,
        "--approve-commands",
        "--repo",
        bp,
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(b.join(".launchpad/workflows/careful.toml").is_file());
}

#[test]
fn issues_and_pull_requests_are_checked_before_anything_leaves() {
    let d = tempfile::tempdir().unwrap();
    let rp = d.path().to_str().unwrap();
    let out = lp(&["issue", "svn:acme#1", "--repo", rp]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown source"));
    let out = lp(&[
        "pr",
        "WI-1",
        "--to",
        "github:acme/shop",
        "--as",
        "asha",
        "--repo",
        rp,
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("WI-1"));
}
