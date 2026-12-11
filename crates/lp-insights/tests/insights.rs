#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_insights::*;
use std::path::Path;
use std::process::Command;

fn git(r: &Path, args: &[&str], author: &str, when: i64) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(r)
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .env("GIT_AUTHOR_NAME", author)
        .env("GIT_AUTHOR_EMAIL", format!("{author}@example.com"))
        .env("GIT_COMMITTER_NAME", author)
        .env("GIT_COMMITTER_EMAIL", format!("{author}@example.com"))
        .env("GIT_AUTHOR_DATE", format!("{when} +0000"))
        .env("GIT_COMMITTER_DATE", format!("{when} +0000"))
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn commit(r: &Path, author: &str, when: i64, files: &[(&str, &str)], msg: &str) {
    for (p, t) in files {
        let f = r.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        let mut old = std::fs::read_to_string(&f).unwrap_or_default();
        old.push_str(t);
        std::fs::write(f, old).unwrap();
    }
    git(r, &["add", "-A"], author, when);
    git(r, &["commit", "-q", "-m", msg], author, when);
}

#[test]
fn an_organisation_is_read_from_its_history() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"], "x", 1_700_000_000);
    let mut t = 1_700_000_000_i64;
    // Team one works in packages/api with tests; team two in packages/ui without tests.
    for n in 0..30 {
        t += 3600 * 5;
        let who = ["ana", "ben", "cy"][n % 3];
        commit(
            r,
            who,
            t,
            &[
                ("packages/api/src/h.ts", "x\n"),
                ("packages/api/src/h.test.ts", "t\n"),
            ],
            &format!("feat: api {n}"),
        );
        t += 3600;
        let who2 = ["dee", "eli", "fay"][n % 3];
        commit(
            r,
            who2,
            t,
            &[("packages/ui/src/view.tsx", "y\n")],
            &format!("feat: ui {n}"),
        );
        if n % 4 == 0 {
            t += 3600;
            commit(
                r,
                "eli",
                t,
                &[("packages/ui/src/view.tsx", "fix\n")],
                &format!("fix: ui bug {n}"),
            );
        }
        if n % 5 == 0 {
            t += 600;
            commit(
                r,
                "dependabot[bot]",
                t,
                &[("package.json", "{}\n")],
                "chore(deps): bump lodash from 4.17.20 to 4.17.21",
            );
        }
    }
    let ins = analyze(
        &[r.to_path_buf()],
        &Options {
            days: 365,
            ..Options::default()
        },
    )
    .unwrap();
    let s = &ins.summary;
    assert!(s.human_commits >= 60, "{s:?}");
    assert!(s.bot_commits >= 6);
    let ui = ins.areas.iter().find(|a| a.name == "packages/ui").unwrap();
    let api = ins.areas.iter().find(|a| a.name == "packages/api").unwrap();
    assert_eq!(api.verdict, "ready", "{api:?}");
    assert_ne!(ui.verdict, "ready", "{ui:?}");
    assert!(ui.rework_share > 0.0);
    assert!(ins.teams.len() >= 2, "{:?}", ins.teams);
    assert!(
        ins.hotspots
            .iter()
            .any(|h| h.file == "packages/ui/src/view.tsx")
    );
    assert!(ins.opportunities.iter().any(|o| o.kind == "Small fixes"));
    assert!(ins.capacity_hours_per_month > 0.0);
    assert!(!ins.plan.is_empty());
    // anonymous by default
    assert!(
        ins.teams
            .iter()
            .all(|t| t.core.iter().all(|c| c.starts_with("Contributor ")))
    );
    let proposed = propose_workflows(&ins);
    assert!(proposed.len() >= 3, "{proposed:?}");
    for (file, toml) in &proposed {
        assert!(file.ends_with(".toml"));
        assert!(toml.contains("launchpad insights"), "{toml}");
    }
    let md = insights_markdown(&ins);
    assert!(md.contains("## The plan"));
    let html = insights_html(&ins);
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(!html.contains("http://") && !html.contains("https://"));
    assert_eq!(area_of("packages/ui/src/a.ts"), "packages/ui");
    assert_eq!(area_of("tsdb/head.go"), "tsdb");
    assert_eq!(area_of("README.md"), "(root)");
}
