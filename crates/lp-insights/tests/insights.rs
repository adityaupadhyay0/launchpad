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
    // Every hotspot cites the fixes it rests on, and documentation is never a hotspot.
    let hot = ins
        .hotspots
        .iter()
        .find(|h| h.file == "packages/ui/src/view.tsx")
        .unwrap();
    assert_eq!(hot.fix_commits.len(), hot.fixes.min(8));
    assert!(ins.hotspots.iter().all(|h| !h.file.ends_with(".md")));
    // Habits are measured on changes, each with its sample sizes and a confidence.
    assert_eq!(ins.habits.len(), 3, "{:?}", ins.habits);
    for h in &ins.habits {
        assert_eq!(
            h.with_changes + h.without_changes,
            ins.habits[0].with_changes + ins.habits[0].without_changes
        );
        assert!(["strong", "moderate", "thin"].contains(&h.confidence.as_str()));
    }
    // The hotspot workflow reproduces the problem first, under a tight budget.
    let guard = proposed
        .iter()
        .find(|(f, _)| f == "hotspot-guard.toml")
        .map(|(_, t)| t.clone())
        .unwrap();
    assert!(guard.contains("reproduces the problem") && guard.contains("max_changed_lines = 90"));
    // Findings point at proposed workflows and carry their evidence.
    let stems: Vec<String> = proposed.iter().map(|(f, _)| f.clone()).collect();
    let fs = findings(&ins, &stems);
    assert!(!fs.is_empty() && fs.len() <= 3);
    for f in &fs {
        assert!(stems.contains(&format!("{}.toml", f.workflow)), "{f:?}");
    }
    assert!(
        fs.iter()
            .any(|f| f.kind == "hotspot" && !f.evidence.is_empty())
    );
    // A second look at an unchanged repository comes from the cache, identical.
    let opts = Options {
        days: 365,
        ..Options::default()
    };
    let a = analyze_cached(r, &opts).unwrap();
    assert!(r.join(".launchpad/cache").is_dir());
    assert_eq!(
        std::fs::read_to_string(r.join(".launchpad/cache/.gitignore")).unwrap(),
        "*\n"
    );
    let b = analyze_cached(r, &opts).unwrap();
    let c = analyze_cached(r, &opts).unwrap();
    assert_eq!(
        serde_json::to_string(&b).unwrap(),
        serde_json::to_string(&c).unwrap()
    );
    assert_eq!(a.summary.commits, b.summary.commits);
    assert_eq!(a.hotspots.len(), b.hotspots.len());
    assert_eq!(a.habits[0].statement, b.habits[0].statement);
    // The organisation: two groups of people, so two inferred teams, each responsible for the
    // area it works in; declared ownership replaces the inference.
    let o = &ins.org;
    assert_eq!(o.mode, "team", "{o:?}");
    assert_eq!(o.teams.len(), 2, "{:?}", o.teams);
    assert!(
        o.teams
            .iter()
            .all(|t| t.source == "inferred" && t.members.len() == 3)
    );
    assert!(!o.sentence.is_empty());
    let declared = analyze(
        &[r.to_path_buf()],
        &Options {
            days: 365,
            declared_teams: vec![
                ("web".into(), vec!["packages/ui".into()]),
                ("backend".into(), vec!["packages/api/".into()]),
            ],
            ..Options::default()
        },
    )
    .unwrap();
    assert!(declared.org.declared);
    let names: Vec<&str> = declared.org.teams.iter().map(|t| t.name.as_str()).collect();
    assert!(
        names.contains(&"web") && names.contains(&"backend"),
        "{names:?}"
    );
    // Levels: the free ones are on, the paid ones say what they cost and wait.
    let plan = intelligence_plan(&ins, Goal::Team, &Prices::default());
    assert_eq!(plan.len(), 6);
    assert!(plan.iter().take(3).all(|l| l.usd == 0.0 && l.local));
    let classify = plan.iter().find(|l| l.id == 4).unwrap();
    assert!(classify.usd > 0.0 && classify.cost.contains('$') && !classify.local);
    assert_eq!(area_of("packages/ui/src/a.ts"), "packages/ui");
    assert_eq!(area_of("tsdb/head.go"), "tsdb");
    assert_eq!(area_of("README.md"), "(root)");
}
