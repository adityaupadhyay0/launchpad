#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;

use lp_org::{autonomy, improve, people, review, workspace};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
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
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(r: &Path, path: &str, text: &str) {
    let f = r.join(path);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(f, text).unwrap();
}

fn ledger(r: &Path, id: &str, class: &str, at_ms: u64, outcome: lp_ledger::Outcome) {
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    lp_ledger::FileLedger::open(r.join(".launchpad/ledger.jsonl"))
        .append(lp_ledger::NewEntry {
            run_id: format!("run-{id}"),
            work_item: id.into(),
            work_class: Some(class.into()),
            actor: lp_core::Actor::Launchpad {
                run_id: format!("run-{id}"),
            },
            at_unix_ms: at_ms,
            models: vec![],
            costs: lp_ledger::CostTerms::default(),
            outcome,
        })
        .unwrap();
}

const PEOPLE: &str = r#"
[[person]]
name = "asha"
roles = ["admin"]

[[person]]
name = "ravi"
roles = ["approver"]
teams = ["payments"]

[[person]]
name = "meera"
roles = ["viewer"]

[[team]]
name = "payments"
owns = ["src/pay"]
"#;

#[test]
fn people_hold_roles_and_every_action_is_attributed() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, ".launchpad/people.toml", PEOPLE);
    let p = people::People::load(r).unwrap();
    assert!(p.has_role("ravi", "approver", Some("payments")));
    assert!(!p.has_role("ravi", "approver", Some("web")));
    assert!(
        p.has_role("asha", "approver", None),
        "admins hold every role"
    );
    assert!(p.require("meera", "approver", None).is_err());
    assert!(matches!(
        p.require("", "approver", None),
        Err(lp_org::OrgError::Unattributed)
    ));
    assert_eq!(p.team_of("src/pay/card.rs"), Some("payments"));
    assert_eq!(p.approvers(Some("payments")), vec!["ravi"]);

    assert!(people::record(r, " ", "x", "y", "").is_err());
    people::record(r, "asha", "workflow.accept", "tdd", "").unwrap();
    write(
        r,
        ".launchpad/approvals.jsonl",
        "{\"work_item\":\"WI-1\",\"stage\":\"review\",\"principal\":\"ravi\",\"at_unix_ms\":5}\n",
    );
    let all = people::actions(r);
    assert_eq!(all.len(), 2);
    assert_eq!(people::unattributed(r), 0);
}

#[test]
fn review_is_routed_by_risk_and_timed_from_verified_to_merged() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, ".launchpad/people.toml", PEOPLE);
    let p = people::People::load(r).unwrap();
    let (route, _) = review::route(&p, "low", &[], &["src/pay/a.rs".into()]);
    assert_eq!(route, review::Route::Evidence);
    let (route, why) = review::route(
        &p,
        "high",
        &["dependency manifests changed".into()],
        &["src/pay/a.rs".into(), "Cargo.toml".into()],
    );
    assert_eq!(
        route,
        review::Route::Approvers {
            names: vec!["ravi".into()],
            team: Some("payments".into())
        }
    );
    assert!(why.contains("dependency"), "{why}");

    git(r, &["init", "-q", "-b", "main"]);
    write(r, "README.md", "x\n");
    git(r, &["add", "README.md"]);
    git(r, &["commit", "-q", "-m", "init"]);
    git(r, &["switch", "-q", "-c", "lp/WI-1"]);
    write(r, "src/pay/a.rs", "fn a() {}\n");
    git(r, &["add", "src"]);
    git(
        r,
        &["commit", "-q", "-m", "lp: pay [implement] (attempt 0)"],
    );
    git(r, &["switch", "-q", "main"]);
    git(
        r,
        &["merge", "-q", "--no-ff", "-m", "Merge lp/WI-1", "lp/WI-1"],
    );
    let merged_s: u64 = git(r, &["log", "-1", "--format=%ct"]).parse().unwrap();
    ledger(
        r,
        "WI-1",
        "tdd",
        (merged_s - 7200) * 1000,
        lp_ledger::Outcome::Accepted,
    );
    let rows = review::review_times(r);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].class, "tdd");
    assert_eq!(rows[0].team, "payments");
    assert!((rows[0].median_hours - 2.0).abs() < 0.01, "{rows:?}");
    assert!(review::review_times_markdown(&rows).contains("too few"));
}

#[test]
fn a_traced_defect_holds_its_class_until_an_admin_decides() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, ".launchpad/people.toml", PEOPLE);
    git(r, &["init", "-q", "-b", "main"]);
    write(r, "src/lib.rs", "fn a() -> i32 { 1 }\n");
    git(r, &["add", "src"]);
    git(r, &["commit", "-q", "-m", "init"]);
    git(r, &["switch", "-q", "-c", "lp/WI-7"]);
    write(
        r,
        "src/lib.rs",
        "fn a() -> i32 { 1 }\nfn b() -> i32 { 2 + 2 }\n",
    );
    git(r, &["add", "src"]);
    git(r, &["commit", "-q", "-m", "lp: add b [green] (attempt 0)"]);
    let bad = git(r, &["rev-parse", "HEAD"]);
    git(r, &["switch", "-q", "main"]);
    git(
        r,
        &["merge", "-q", "--no-ff", "-m", "Merge lp/WI-7", "lp/WI-7"],
    );
    ledger(r, "WI-7", "tdd", 1, lp_ledger::Outcome::Accepted);
    write(
        r,
        "src/lib.rs",
        "fn a() -> i32 { 1 }\nfn b() -> i32 { 4 }\n",
    );
    git(r, &["commit", "-q", "-am", "fix: b"]);

    assert_eq!(
        autonomy::introducing_commits(r, "HEAD").unwrap(),
        vec![bad.clone()]
    );
    assert!(autonomy::link_defect(r, "HEAD", "").is_err());
    let found = autonomy::link_defect(r, "HEAD", "asha").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].work_item.as_deref(), Some("WI-7"));
    assert_eq!(found[0].class, "tdd");
    assert!(autonomy::requires_approval(r, "tdd"));
    assert_eq!(autonomy::change_failure(r), (1, 1));

    assert!(
        autonomy::decide(r, "tdd", false, "ravi").is_err(),
        "only an admin decides"
    );
    let st = autonomy::decide(r, "tdd", false, "asha").unwrap();
    assert!(!st.require_approval);
    assert_eq!(st.decided_by.as_deref(), Some("asha"));
    assert!(!autonomy::requires_approval(r, "tdd"));
    assert!(
        people::actions(r)
            .iter()
            .any(|a| a.action == "autonomy.decide" && a.principal == "asha")
    );
}

#[test]
fn a_good_record_proposes_more_autonomy_which_only_an_admin_applies() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, ".launchpad/people.toml", PEOPLE);
    write(
        r,
        ".launchpad/autonomy.toml",
        "[thresholds]\nmin_runs = 3\nmin_first_try = 0.6\nwindow_days = 30\n",
    );
    for i in 0..4 {
        ledger(
            r,
            &format!("WI-{i}"),
            "tdd",
            1,
            lp_ledger::Outcome::Accepted,
        );
    }
    let props = autonomy::proposals(r).unwrap();
    let p = props.iter().find(|p| p.class == "tdd").expect("a proposal");
    assert_eq!(
        (p.change.as_str(), p.to.as_str()),
        ("raise", "decide_with_veto")
    );
    assert_eq!(
        autonomy::Autonomy::load(r).unwrap().state("tdd").level,
        "propose_and_wait"
    );
    let st = autonomy::decide(r, "tdd", true, "asha").unwrap();
    assert_eq!(st.level, "decide_with_veto");
}

#[test]
fn failures_become_reviewable_workflow_improvements() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(
        r,
        ".launchpad/runs/WI-1.json",
        "{\"work_item\":\"WI-1\",\"workflow\":\"tdd@1.0.0\"}",
    );
    let ev = |reason: &str| {
        format!(
            "{{\"kind\":\"attempt_finished\",\"work_item\":\"WI-1\",\"stage\":\"green\",\"passed\":false,\"reason\":\"{reason}\"}}\n"
        )
    };
    let tdd = lp_workflow::find(r, "tdd").unwrap();
    let green = tdd.stages.iter().find(|s| s.id == "green").unwrap();
    let budget = green.max_changed_lines;
    let mut events = String::new();
    for _ in 0..2 {
        events.push_str(&ev(
            "green: the change is too large: 2 files (budget -), 90 lines changed (budget 60)",
        ));
        events.push_str(&ev(
            "stage scope: tests/x.rs (green: test files may not change)",
        ));
    }
    write(r, ".launchpad/events.jsonl", &events);
    let imps = improve::propose_improvements(r).unwrap();
    assert_eq!(imps.len(), 1);
    assert_eq!(imps[0].name, "tdd");
    assert!(!imps[0].changes.is_empty());
    let text = std::fs::read_to_string(r.join(&imps[0].path)).unwrap();
    assert!(text.starts_with("# why: "), "{text}");
    let proposed = lp_workflow::parse_workflow(&text).unwrap();
    assert_eq!(proposed.version, "1.0.1");
    let g = proposed.stages.iter().find(|s| s.id == "green").unwrap();
    if let Some(b) = budget {
        assert!(g.max_changed_lines.unwrap() > b);
    }
    assert!(g.instruction.contains("are refused"));
}

#[test]
fn a_lesson_promoted_by_an_admin_reaches_every_repository_in_the_org() {
    let d = tempfile::tempdir().unwrap();
    let org = d.path().join("org");
    let a = d.path().join("a");
    let b = d.path().join("b");
    for r in [&a, &b] {
        write(
            r,
            ".launchpad/config.toml",
            &format!(
                "org = {:?}\nteam = \"payments\"\n",
                org.display().to_string()
            ),
        );
        write(r, ".launchpad/people.toml", PEOPLE);
    }
    assert!(improve::promote(&a, "Run the formatter.", "org", "ravi").is_err());
    improve::promote(&a, "Run the formatter.", "org", "asha").unwrap();
    improve::promote(&a, "Run the formatter.", "org", "asha").unwrap();
    assert_eq!(improve::library_lessons(&b), vec!["Run the formatter."]);
    improve::promote(&b, "Keep money in integer cents.", "team", "asha").unwrap();
    assert_eq!(improve::library_lessons(&a).len(), 2);
}

#[test]
fn a_workspace_sums_each_repositorys_ledger() {
    let d = tempfile::tempdir().unwrap();
    let a = d.path().join("a");
    let b = d.path().join("b");
    ledger(&a, "WI-1", "tdd", 1, lp_ledger::Outcome::Accepted);
    ledger(&a, "WI-2", "tdd", 2, lp_ledger::Outcome::Failed);
    ledger(&b, "WI-1", "change", 3, lp_ledger::Outcome::Accepted);
    let file = d.path().join(workspace::FILE);
    std::fs::write(
        &file,
        "name = \"acme\"\n[[repo]]\npath = \"a\"\nteam = \"payments\"\n[[repo]]\npath = \"b\"\nteam = \"web\"\n",
    )
    .unwrap();
    let s = workspace::summary(&file).unwrap();
    assert_eq!((s.total.runs, s.total.accepted, s.total.failed), (3, 2, 1));
    assert!(s.total.ledger_ok);
    assert_eq!(s.teams["payments"].runs, 2);
    assert!(workspace::summary_markdown(&s).contains("| web | 1 | 1 |"));
}
