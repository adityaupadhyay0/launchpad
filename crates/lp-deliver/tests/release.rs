#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_deliver::*;
use std::path::Path;
use std::process::Command;

fn git(r: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(r)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn commit(r: &Path, msg: &str) {
    git(r, &["commit", "-q", "--allow-empty", "-m", msg]);
}

#[test]
fn releases_follow_conventional_commits() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    commit(r, "chore: init");
    git(r, &["tag", "v0.1.0"]);
    assert!(matches!(
        plan_release(r),
        Err(DeliverError::NothingToRelease)
    ));

    commit(r, "feat: add export");
    commit(r, "fix(parser): handle empty input");
    commit(r, "docs: readme");
    let p = plan_release(r).unwrap();
    assert_eq!(p.current.as_deref(), Some("0.1.0"));
    assert_eq!(p.next, "0.2.0");
    assert_eq!(p.bump, Bump::Minor);
    assert_eq!(
        p.notes,
        "## v0.2.0\n\n### Features\n- add export\n\n### Fixes\n- parser: handle empty input\n\n### Other\n- readme\n"
    );

    apply_release(r, &p).unwrap();
    let changelog = std::fs::read_to_string(r.join("CHANGELOG.md")).unwrap();
    assert!(
        changelog.starts_with("# Changelog\n\n## v0.2.0\n"),
        "{changelog}"
    );
    assert_eq!(
        git(r, &["log", "-1", "--format=%s"]).trim(),
        "chore(release): v0.2.0"
    );
    assert_eq!(git(r, &["tag", "--points-at", "HEAD"]).trim(), "v0.2.0");

    commit(r, "fix: off by one");
    assert_eq!(plan_release(r).unwrap().next, "0.2.1");
    commit(r, "feat!: drop the old API");
    let p = plan_release(r).unwrap();
    assert_eq!((p.next.as_str(), p.bump), ("1.0.0", Bump::Major));
    assert!(
        p.notes
            .starts_with("## v1.0.0\n\n### Breaking changes\n- drop the old API\n"),
        "{}",
        p.notes
    );

    // A repository with no release tag starts from 0.0.0.
    let e = tempfile::tempdir().unwrap();
    git(e.path(), &["init", "-q", "-b", "main"]);
    commit(e.path(), "feat: first");
    let p = plan_release(e.path()).unwrap();
    assert_eq!((p.current, p.next.as_str()), (None, "0.1.0"));
}
