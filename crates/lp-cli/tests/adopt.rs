#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output};

fn lp(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(args)
        .output()
        .unwrap()
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    std::fs::write(
        r.join("Cargo.toml"),
        "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        r.join("CONTRIBUTING.md"),
        "Every change must have a test.\n",
    )
    .unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "chore: start"]);
    for i in 0..4 {
        std::fs::write(r.join(format!("f{i}.rs")), "a\nb\nc\n").unwrap();
        std::fs::write(r.join(format!("t{i}_test.rs")), "t\n").unwrap();
        git(r, &["add", "-A"]);
        git(r, &["commit", "-q", "-m", &format!("fix: bug {i}")]);
    }
    d
}

fn s(o: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&o.stdout).to_string(),
        String::from_utf8_lossy(&o.stderr).to_string(),
    )
}

#[test]
fn adopt_proposes_without_touching_anything_outside_proposed() {
    let d = repo();
    let r = d.path();
    let out = lp(&["adopt", "--repo", r.to_str().unwrap()]);
    let (stdout, stderr) = s(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout
            .trim_end()
            .ends_with("next: edit .launchpad/proposed/, then launchpad adopt --accept"),
        "{stdout}"
    );
    assert!(r.join(".launchpad/proposed/config.toml").is_file());
    assert!(r.join(".launchpad/proposed/workflows/fixes.toml").is_file());
    assert!(r.join(".launchpad/adoption.md").is_file());
    assert!(!r.join(".launchpad/config.toml").exists());
    assert!(!r.join(".launchpad/workflows").exists());
}

#[test]
fn adopt_json_is_one_value() {
    let d = repo();
    let out = lp(&[
        "adopt",
        "--repo",
        d.path().to_str().unwrap(),
        "--json",
        "--max-commits",
        "50",
    ]);
    let (stdout, stderr) = s(&out);
    assert!(out.status.success(), "{stderr}");
    let v: serde_json::Value =
        serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    assert!(v.is_object());
}

#[test]
fn accept_moves_files_and_refuses_to_overwrite_without_force() {
    let d = repo();
    let r = d.path();
    let rp = r.to_str().unwrap();
    assert!(lp(&["adopt", "--repo", rp]).status.success());

    let out = lp(&["adopt", "--repo", rp, "--accept"]);
    let (so, se) = s(&out);
    assert!(out.status.success(), "{so}\n{se}");
    assert!(r.join(".launchpad/config.toml").is_file());
    assert!(r.join(".launchpad/workflows/fixes.toml").is_file());

    // Propose again, then accept over the existing files.
    assert!(lp(&["adopt", "--repo", rp]).status.success());
    std::fs::write(r.join(".launchpad/config.toml"), "# mine\n").unwrap();
    let out = lp(&["adopt", "--repo", rp, "--accept"]);
    let (_, se) = s(&out);
    assert_eq!(out.status.code(), Some(2), "{se}");
    assert!(se.lines().any(|l| l.starts_with("next: ")), "{se}");
    assert_eq!(
        std::fs::read_to_string(r.join(".launchpad/config.toml")).unwrap(),
        "# mine\n"
    );

    let out = lp(&["adopt", "--repo", rp, "--accept", "--force"]);
    assert!(out.status.success(), "{:?}", s(&out));
    assert_ne!(
        std::fs::read_to_string(r.join(".launchpad/config.toml")).unwrap(),
        "# mine\n"
    );
}
