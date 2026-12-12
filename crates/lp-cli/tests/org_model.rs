#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Contract for `launchpad org` (WI-093): the organisation model on the command line,
//! progressive (sentence first), with levels of intelligence and their costs, and a team
//! structure that is proposed from history, corrected by a person, and then declared.

use std::path::Path;
use std::process::{Command, Output};

fn lp(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(args)
        .env("LAUNCHPAD_COLOR", "never")
        .output()
        .unwrap()
}

fn out(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn commit(r: &Path, who: &str, when: i64, files: &[(&str, &str)], msg: &str) {
    for (f, body) in files {
        let p = r.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let old = std::fs::read_to_string(&p).unwrap_or_default();
        std::fs::write(&p, format!("{old}{body}")).unwrap();
    }
    let date = format!("@{when} +0000");
    for args in [vec!["add", "-A"], vec!["commit", "-q", "-m", msg]] {
        let ok = Command::new("git")
            .arg("-C")
            .arg(r)
            .args([
                "-c",
                &format!("user.name={who}"),
                "-c",
                &format!("user.email={who}@example.com"),
                "-c",
                "commit.gpgsign=false",
            ])
            .args(&args)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .status()
            .unwrap()
            .success();
        assert!(ok);
    }
}

/// Two groups of three people: one works in packages/api with tests, the other in packages/ui.
fn team_repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    assert!(
        Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .arg(r)
            .status()
            .unwrap()
            .success()
    );
    let mut t = 1_700_000_000_i64;
    for n in 0..30 {
        t += 3600 * 5;
        commit(
            r,
            ["ana", "ben", "cy"][n % 3],
            t,
            &[
                ("packages/api/src/h.ts", "x\n"),
                ("packages/api/src/h.test.ts", "t\n"),
            ],
            &format!("feat: api {n}"),
        );
        t += 3600;
        commit(
            r,
            ["dee", "eli", "fay"][n % 3],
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
    }
    d
}

fn solo_repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    assert!(
        Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .arg(r)
            .status()
            .unwrap()
            .success()
    );
    let mut t = 1_700_000_000_i64;
    for n in 0..20 {
        t += 3600;
        commit(
            r,
            "solo",
            t,
            &[("src/main.rs", "x\n")],
            &format!("feat: step {n}"),
        );
    }
    d
}

#[test]
fn the_model_reads_sentence_first_then_teams() {
    let d = team_repo();
    let r = d.path().to_str().unwrap();
    let o = lp(&["org", "--repo", r, "--days", "3650"]);
    let text = out(&o);
    assert!(o.status.success(), "{text}");
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap();
    assert!(
        first.contains("inferred team"),
        "the first line is the sentence: {text}"
    );
    assert!(text.contains("TEAMS"), "{text}");
    assert!(text.contains("inferred"), "{text}");
    // anonymous by default
    assert!(!text.contains("ana") && !text.contains("eli"), "{text}");
}

#[test]
fn json_carries_the_model_and_the_levels() {
    let d = team_repo();
    let r = d.path().to_str().unwrap();
    let o = lp(&["org", "--repo", r, "--days", "3650", "--json"]);
    assert!(o.status.success(), "{}", out(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["org"]["teams"].as_array().unwrap().len(), 2, "{v}");
    assert_eq!(v["org"]["mode"], "team");
    assert_eq!(v["plan"].as_array().unwrap().len(), 6, "{v}");
}

#[test]
fn levels_state_their_cost_before_anything_is_switched_on() {
    let d = team_repo();
    let r = d.path().to_str().unwrap();
    let o = lp(&[
        "org",
        "--repo",
        r,
        "--days",
        "3650",
        "--plan",
        "--goal",
        "organisation",
    ]);
    let text = out(&o);
    assert!(o.status.success(), "{text}");
    assert!(text.contains("free, on this machine"), "{text}");
    assert!(text.contains('$'), "paid levels show an estimate: {text}");
    assert!(text.contains("not built yet"), "{text}");
    assert!(text.contains("recommended"), "{text}");
}

#[test]
fn a_proposed_structure_is_corrected_then_declared() {
    let d = team_repo();
    let r = d.path().to_str().unwrap();
    let o = lp(&["org", "--repo", r, "--days", "3650", "--propose"]);
    assert!(o.status.success(), "{}", out(&o));
    let proposed = d.path().join(".launchpad/proposed/people.toml");
    let text = std::fs::read_to_string(&proposed).unwrap();
    let v: toml::Value = toml::from_str(&text).unwrap();
    let teams = v["team"].as_array().unwrap();
    assert_eq!(teams.len(), 2, "{text}");
    assert!(
        teams
            .iter()
            .all(|t| !t["owns"].as_array().unwrap().is_empty())
    );
    assert!(
        v.get("person").is_none(),
        "no names without --names: {text}"
    );
    assert!(!d.path().join(".launchpad/people.toml").exists());

    let o = lp(&["org", "--repo", r, "--accept"]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(d.path().join(".launchpad/people.toml").is_file());
    assert!(!proposed.exists());
    let o = lp(&["org", "--repo", r, "--accept"]);
    assert_eq!(
        o.status.code(),
        Some(2),
        "nothing left to accept: {}",
        out(&o)
    );

    // Declared structure now drives the model, and insights agrees.
    let o = lp(&["org", "--repo", r, "--days", "3650"]);
    assert!(out(&o).contains("declared"), "{}", out(&o));
    let o = lp(&["insights", "--repo", r, "--days", "3650", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["org"]["declared"], true, "{v}");
}

#[test]
fn names_are_proposed_only_when_asked() {
    let d = team_repo();
    let r = d.path().to_str().unwrap();
    let o = lp(&["org", "--repo", r, "--days", "3650", "--propose", "--names"]);
    assert!(o.status.success(), "{}", out(&o));
    let text = std::fs::read_to_string(d.path().join(".launchpad/proposed/people.toml")).unwrap();
    let v: toml::Value = toml::from_str(&text).unwrap();
    let people = v["person"].as_array().unwrap();
    assert_eq!(people.len(), 6, "{text}");
    assert!(text.contains("ana") && text.contains("fay"));
}

#[test]
fn one_person_has_no_team_structure_to_propose() {
    let d = solo_repo();
    let r = d.path().to_str().unwrap();
    let o = lp(&["org", "--repo", r, "--days", "3650"]);
    let text = out(&o);
    assert!(o.status.success(), "{text}");
    assert!(text.contains("One person"), "{text}");
    assert!(!text.contains("TEAMS"), "{text}");
    let o = lp(&["org", "--repo", r, "--days", "3650", "--propose"]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(!d.path().join(".launchpad/proposed/people.toml").exists());
}
