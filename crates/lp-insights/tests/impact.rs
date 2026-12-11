#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_insights::impact::*;
use std::path::Path;
use std::process::Command;

fn git(r: &Path, args: &[&str], when: i64) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(r)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@e",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .env("GIT_AUTHOR_DATE", format!("{when} +0000"))
        .env("GIT_COMMITTER_DATE", format!("{when} +0000"))
        .status()
        .unwrap()
        .success();
    assert!(ok, "{args:?}");
}

fn commit(r: &Path, files: &[&str], msg: &str, when: i64, n: usize) {
    for f in files {
        let p = r.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, format!("{n}\n")).unwrap();
    }
    git(r, &["add", "-A"], when);
    git(r, &["commit", "-q", "-m", msg], when);
}

#[test]
fn impact_compares_before_after_and_launchpad_work() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"], 1_700_000_000);
    let mut t = 1_700_000_000_i64;
    for n in 0..12 {
        t += 86_400;
        commit(r, &["src/a.rs"], &format!("feat: before {n}"), t, n);
        t += 3600;
        commit(r, &["src/a.rs"], &format!("fix: oops {n}"), t, n + 100);
    }
    let adoption = t + 86_400;
    t = adoption;
    for n in 0..12 {
        t += 86_400;
        git(r, &["switch", "-q", "-c", &format!("lp/WI-{n:03}")], t);
        commit(
            r,
            &[&format!("src/b{n}.rs"), &format!("tests/b{n}.rs")],
            &format!("feat: with launchpad {n}"),
            t,
            n,
        );
        git(r, &["switch", "-q", "main"], t);
        git(
            r,
            &[
                "merge",
                "-q",
                "--no-ff",
                "-m",
                &format!("Merge lp/WI-{n:03}"),
                &format!("lp/WI-{n:03}"),
            ],
            t + 60,
        );
        commit(
            r,
            &["src/other.rs"],
            &format!("feat: by hand {n}"),
            t + 120,
            n,
        );
    }
    let i = impact(r, 12, Some(adoption)).unwrap();
    assert_eq!(i.before.commits, 24);
    assert!(i.before.rework_share > 0.4, "{:?}", i.before);
    assert_eq!(i.launchpad.commits, 12);
    assert_eq!(i.other.commits, 12);
    assert!((i.launchpad.with_tests_share - 1.0).abs() < 1e-9);
    assert_eq!(i.other.with_tests_share, 0.0);
    let md = impact_markdown(&i);
    assert!(
        md.contains("| Sample (commits) | 24 | 24 | 12 | 12 |"),
        "{md}"
    );
    assert!(md.contains("Since adoption"), "{md}");
}
