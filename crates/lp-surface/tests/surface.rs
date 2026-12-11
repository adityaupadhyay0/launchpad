#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_surface::*;
use serde_json::json;
use std::process::Command;

fn surface(allow: bool) -> (tempfile::TempDir, Surface) {
    let d = tempfile::tempdir().unwrap();
    let s = Surface::new(d.path(), allow);
    (d, s)
}

#[test]
fn ops_list_covers_the_registry_including_workflows() {
    let (_d, s) = surface(false);
    let out = s.call("ops.list", &json!({})).unwrap();
    let ops = out["operations"].as_array().unwrap();
    assert_eq!(ops.len(), s.registry().list().len());
    let find = |n: &str| ops.iter().find(|o| o["name"] == n).cloned().unwrap();
    assert_eq!(find("workflows.list")["effect"], "read_only");
    assert_eq!(find("workflows.show")["effect"], "read_only");
    assert_eq!(find("work.do")["effect"], "side_effect");
    // Every operation's input schema is an object schema.
    for op in s.registry().list() {
        assert_eq!(op.input_schema["type"], "object", "{}", op.name);
    }
}

#[test]
fn workflows_through_the_surface() {
    let (_d, s) = surface(false);
    let out = s.call("workflows.list", &json!({})).unwrap();
    let w = out["workflows"].as_array().unwrap();
    assert_eq!(w.len(), 10);
    assert_eq!(w[8]["name"], "test-first");
    assert_eq!(w[8]["origin"], "builtin");
    assert_eq!(w[8]["harness"], "strict");

    let tf = s
        .call("workflows.show", &json!({"name": "test-first"}))
        .unwrap();
    assert_eq!(tf["workflow"]["stages"][0]["id"], "red");
    assert_eq!(tf["origin"], "builtin");

    match s.call("workflows.show", &json!({"name": "nope"})) {
        Err(CallError::Failed(m)) => assert!(m.contains("nope"), "{m}"),
        other => panic!("{other:?}"),
    }
    match s.call("workflows.show", &json!({})) {
        Err(CallError::InvalidInput(m)) => assert_eq!(m, "missing field: name"),
        other => panic!("{other:?}"),
    }
    match s.call("no.such", &json!({})) {
        Err(CallError::UnknownOperation(m)) => assert_eq!(m, "no.such"),
        other => panic!("{other:?}"),
    }
    match s.call("ops.list", &json!(["not", "an", "object"])) {
        Err(CallError::InvalidInput(m)) => assert_eq!(m, "input must be a JSON object"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn paths_stay_inside_the_root() {
    let (_d, s) = surface(false);
    for bad in ["../x", "/etc/passwd", "C:\\Windows", "a/../../b"] {
        match s.call("ledger.verify", &json!({"path": bad})) {
            Err(CallError::InvalidInput(m)) => {
                assert_eq!(m, format!("path escapes the root: {bad}"))
            }
            other => panic!("{bad}: {other:?}"),
        }
    }
    match s.call("ledger.verify", &json!({"path": "missing.jsonl"})) {
        Err(CallError::Failed(m)) => assert!(m.contains("missing.jsonl"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn profiles_and_observation() {
    let (d, s) = surface(false);
    let profile = lp_core::DeploymentProfile::conservative_default("demo", "adi");
    std::fs::write(d.path().join("profile.toml"), profile.to_toml()).unwrap();
    let v = s
        .call("profile.validate", &json!({"path": "profile.toml"}))
        .unwrap();
    assert_eq!(v, json!({"ok": true, "errors": []}));
    let shown = s
        .call("profile.show", &json!({"path": "profile.toml"}))
        .unwrap();
    assert_eq!(shown["profile"]["name"], "demo");

    let r = d.path();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(r)
                .args([
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.com",
                    "-c",
                    "commit.gpgsign=false"
                ])
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "docs: start"]);
    let a = s.call("repo.observe", &json!({})).unwrap();
    assert!(a["assessment"].is_object(), "{a}");
    assert!(a["markdown"].as_str().unwrap().contains('#'));
}

#[test]
fn side_effects_need_an_explicit_grant() {
    let (_d, s) = surface(false);
    match s.call("work.do", &json!({"title": "x"})) {
        Err(CallError::NotAllowed(m)) => assert_eq!(
            m,
            "work.do has side effects; this surface was started without side effects allowed"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn work_do_runs_a_workflow_through_the_surface() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(r)
                .args([
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.com",
                    "-c",
                    "commit.gpgsign=false"
                ])
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "docs: start"]);

    let plan = r#"{"intent": {"goal": "add hello"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}],
"steps": [{"description": "add it", "files": ["hello.txt"]}], "scope": ["hello.txt"], "risk": "low", "questions": []}"#;
    let replies = vec![
        lp_model::ScriptedReply {
            text: plan.into(),
            writes: vec![],
        },
        lp_model::ScriptedReply {
            text: "done".into(),
            writes: vec![("hello.txt".into(), "hello\n".into())],
        },
    ];
    let s = Surface::new(r, true).with_scripted_replies(replies);
    let out = s
        .call(
            "work.do",
            &json!({
                "title": "Add hello",
                "id": "WI-0009",
                "build": "git --version",
                "test": "git ls-files --error-unmatch hello.txt"
            }),
        )
        .unwrap();
    assert_eq!(out["outcome"], "verified", "{out:#}");
    assert_eq!(out["branch"], "lp/WI-0009");
    assert_eq!(out["workflow"], "change@1.0.0");
    assert_eq!(out["report"]["attempts"].as_array().unwrap().len(), 1);

    // The run is recorded: a ledger entry plus its evidence bundle.
    let run_id = out["run_id"].as_str().unwrap().to_string();
    assert!(run_id.starts_with("run-WI-0009-"), "{run_id}");
    let v = s
        .call("ledger.verify", &json!({"path": ".launchpad/ledger.jsonl"}))
        .unwrap();
    assert_eq!(
        (v["ok"].as_bool(), v["entries"].as_u64()),
        (Some(true), Some(1))
    );
    let runs = s.call("ledger.runs", &json!({})).unwrap();
    let run = &runs["runs"][0];
    assert_eq!(run["run_id"], run_id.as_str());
    assert_eq!(run["work_item"], "WI-0009");
    assert_eq!(run["outcome"], "accepted");
    assert_eq!(run["workflow"], "change");
    let ev: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(r.join(format!(".launchpad/evidence/{run_id}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(ev["intent"], "add hello");

    let q = Surface::new(r, true).with_scripted_replies(vec![lp_model::ScriptedReply {
        text: r#"{"intent": {"goal": "?"}, "risk": "low", "questions": ["Which file?"]}"#.into(),
        writes: vec![],
    }]);
    let out = q
        .call("work.do", &json!({"title": "Vague", "plan_only": true}))
        .unwrap();
    assert_eq!(out["outcome"], "questions");
    assert_eq!(out["questions"], json!(["Which file?"]));
    assert!(out["plan"].is_object());
}

const PROFILE: &str = r#"version = 1
name = "demo"
reach = "propose"

[[objectives]]
metric = "lead_time"
direction = "decrease"
scope = "team"

[[decision_classes]]
id = "code.change"
description = "Change code on a branch"
reversibility = "reversible"
blast_radius = "module"
knowledge_type = "codified"
verifiability = "machine_verifiable"
autonomy = "AUTONOMY"

[[roles]]
principal = "adi"
role = "admin"
"#;

fn governed(autonomy: &str, reach: &str) -> (tempfile::TempDir, Surface) {
    let d = tempfile::tempdir().unwrap();
    let text = PROFILE
        .replace("AUTONOMY", autonomy)
        .replace("reach = \"propose\"", &format!("reach = \"{reach}\""));
    let profile = lp_core::DeploymentProfile::from_toml(&text).unwrap();
    // Side effects are not "allowed" by flag: the profile decides.
    let s = Surface::new(d.path(), false).with_profile(profile);
    (d, s)
}

#[test]
fn the_profile_governs_side_effects_on_every_surface() {
    let spec = |s: &Surface| s.registry().get("work.do").unwrap().clone();
    let (_d, s) = governed("prohibited", "propose");
    assert_eq!(spec(&s).decision_class.as_deref(), Some("code.change"));
    match s.call("work.do", &json!({"title": "x"})) {
        Err(CallError::NotAllowed(m)) => {
            assert_eq!(m, "work.do is denied under decision class code.change")
        }
        other => panic!("{other:?}"),
    }
    let (_d, s) = governed("propose_and_wait", "propose");
    match s.call("work.do", &json!({"title": "x"})) {
        Err(CallError::NeedsApproval(m)) => {
            assert_eq!(m, "work.do needs approval under decision class code.change")
        }
        other => panic!("{other:?}"),
    }
    let (_d, s) = governed("decide_and_log", "observe_only");
    match s.call("work.do", &json!({"title": "x"})) {
        Err(CallError::NotAllowed(m)) => {
            assert_eq!(
                m,
                "work.do needs reach propose; the profile grants observe_only"
            )
        }
        other => panic!("{other:?}"),
    }
    // Allowed by the profile: the call goes through to the operation itself
    // (here it fails inside, because the root is not a git repository).
    let (_d, s) = governed("decide_and_log", "propose");
    let plan = r#"{"intent": {"goal": "g"}, "acceptance": [{"id": "AC-1", "text": "t"}],
"steps": [{"description": "s", "files": ["a"]}], "scope": ["a"], "risk": "low", "questions": []}"#;
    let s = s.with_scripted_replies(vec![lp_model::ScriptedReply {
        text: plan.into(),
        writes: vec![],
    }]);
    assert!(matches!(
        s.call("work.do", &json!({"title": "x"})),
        Err(CallError::Failed(_))
    ));
    // Read-only operations never consult governance.
    let (_d, s) = governed("prohibited", "observe_only");
    assert!(s.call("ops.list", &json!({})).is_ok());
}

#[test]
fn runs_can_be_listed_and_shown_with_their_proof() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(r)
                .args([
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.com",
                    "-c",
                    "commit.gpgsign=false"
                ])
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "docs: start"]);
    let s0 = Surface::new(r, true);
    assert_eq!(s0.call("runs.list", &json!({})).unwrap()["runs"], json!([]));

    let plan = r#"{"intent": {"goal": "add hello"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}],
"steps": [{"description": "add it", "files": ["hello.txt"]}], "scope": ["hello.txt"], "risk": "low", "questions": []}"#;
    let s = Surface::new(r, true).with_scripted_replies(vec![
        lp_model::ScriptedReply {
            text: plan.into(),
            writes: vec![],
        },
        lp_model::ScriptedReply {
            text: "done".into(),
            writes: vec![("hello.txt".into(), "hello\n".into())],
        },
    ]);
    s.call("work.do", &json!({"title": "Add hello", "id": "WI-0009", "build": "git --version", "test": "git ls-files --error-unmatch hello.txt"})).unwrap();

    let runs = s.call("runs.list", &json!({})).unwrap();
    let run = &runs["runs"][0];
    assert_eq!(run["work_item"], "WI-0009");
    assert_eq!(run["title"], "Add hello");
    assert_eq!(run["state"], "verified");
    assert_eq!(run["workflow"], "change@1.0.0");
    assert_eq!(run["attempts"], 1);
    assert_eq!(run["branch"], "lp/WI-0009");

    let shown = s.call("runs.show", &json!({"id": "WI-0009"})).unwrap();
    assert_eq!(shown["state"], "verified");
    assert_eq!(shown["plan"]["intent"]["goal"], "add hello");
    assert!(
        shown["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "finished")
    );
    let proof = shown["proof"].as_array().unwrap();
    let status = |name: &str| {
        proof
            .iter()
            .find(|p| p["name"] == name)
            .map(|p| p["status"].as_str().unwrap().to_string())
    };
    assert_eq!(status("scope").as_deref(), Some("proven"));
    assert_eq!(status("test").as_deref(), Some("proven"));
    assert_eq!(status("lint").as_deref(), Some("not run"));
    assert!(
        proof.iter().any(|p| p["status"] == "not checked"),
        "unchecked items are shown, not hidden: {proof:?}"
    );
    assert_eq!(
        shown["next"],
        "launchpad review WI-0009, then launchpad merge WI-0009"
    );
    match s.call("runs.show", &json!({"id": "WI-9999"})) {
        Err(CallError::Failed(m)) => assert!(m.contains("WI-9999"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn lessons_reach_every_prompt_unless_turned_off() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    assert!(prompt_lessons(r, &RepoConfig::default()).is_empty());
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    std::fs::write(
        r.join(".launchpad/lessons.md"),
        "# Lessons\n\n- keep diffs small\n- run the tests\n",
    )
    .unwrap();
    let on = prompt_lessons(r, &RepoConfig::default());
    assert_eq!(
        on,
        vec!["keep diffs small".to_string(), "run the tests".to_string()]
    );
    std::fs::write(r.join(".launchpad/config.toml"), "lessons = \"off\"\n").unwrap();
    let cfg = RepoConfig::load(r).unwrap();
    assert_eq!(cfg.lessons.as_deref(), Some("off"));
    assert!(prompt_lessons(r, &cfg).is_empty());
}

/// A repository where an agent can work: the commands come from the repo's own config, and the
/// tests pass once `hello.txt` is committed.
fn agent_repo(extra: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(r)
                .args([
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.com",
                    "-c",
                    "commit.gpgsign=false"
                ])
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q", "-b", "main"]);
    let write = |path: &str, text: &str| {
        let full = r.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    };
    write("README.md", "demo\n");
    write(
        ".launchpad/config.toml",
        "build = \"git --version\"\ntest = \"git ls-files --error-unmatch hello.txt\"\n",
    );
    for (path, text) in extra {
        write(path, text);
    }
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "docs: start"]);
    d
}

/// No scripted replies: any model call fails, so these runs prove that none is made.
fn agent_surface(r: &std::path::Path) -> Surface {
    Surface::new(r, true).with_scripted_replies(vec![])
}

fn workdir(begun: &serde_json::Value) -> std::path::PathBuf {
    std::path::PathBuf::from(begun["workdir"].as_str().unwrap())
}

fn edit(dir: &std::path::Path, path: &str, text: &str) {
    let full = dir.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, text).unwrap();
}

fn check(s: &Surface, id: &str) -> serde_json::Value {
    s.call("work.check", &json!({"id": id})).unwrap()
}

fn assert_retry(out: &serde_json::Value, stage: &str, feedback: &str) {
    assert_eq!(out["passed"], false, "{out:#}");
    assert_eq!(out["stage"], stage, "{out:#}");
    assert_ne!(out["done"], true, "{out:#}");
    assert!(
        out["feedback"].as_str().unwrap().contains(feedback),
        "{feedback}: {out:#}"
    );
}

#[test]
fn agent_driven_operations_are_registered_and_governed() {
    let (_d, s) = surface(false);
    for (op, input) in [
        ("work.begin", json!({"title": "x"})),
        ("work.check", json!({"id": "WI-0001"})),
        ("work.abandon", json!({"id": "WI-0001"})),
    ] {
        assert_eq!(
            s.registry().get(op).unwrap().effect,
            lp_ops::Effect::SideEffect,
            "{op}"
        );
        match s.call(op, &input) {
            Err(CallError::NotAllowed(m)) => {
                assert!(m.starts_with(&format!("{op} has side effects")), "{m}")
            }
            other => panic!("{op}: {other:?}"),
        }
        match s.call(op, &json!({})) {
            Err(CallError::InvalidInput(m)) => assert!(m.starts_with("missing field: "), "{m}"),
            other => panic!("{op}: {other:?}"),
        }
    }
    assert_eq!(
        s.registry().get("work.status").unwrap().effect,
        lp_ops::Effect::ReadOnly
    );
    match s.call("work.status", &json!({"id": "WI-9999"})) {
        Err(CallError::Failed(m)) => assert!(m.contains("WI-9999"), "{m}"),
        other => panic!("{other:?}"),
    }

    // The profile governs an agent's change exactly as it governs Launchpad's own.
    let (_d, s) = governed("prohibited", "propose");
    match s.call("work.begin", &json!({"title": "x"})) {
        Err(CallError::NotAllowed(m)) => {
            assert_eq!(m, "work.begin is denied under decision class code.change")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn work_begin_prepares_a_worktree_and_the_brief() {
    let d = agent_repo(&[]);
    let r = d.path();
    let s = agent_surface(r);
    let out = s
        .call(
            "work.begin",
            &json!({
                "title": "Add hello",
                "description": "1. hello.txt exists and says hello",
                "workflow": "test-first",
                "id": "WI-0200"
            }),
        )
        .unwrap();
    assert_eq!(out["id"], "WI-0200");
    let wf = lp_workflow::find(r, "test-first").unwrap();
    assert_eq!(out["workflow"], lp_workflow::sentence(&wf));
    let stages = out["stages"].as_array().unwrap();
    assert_eq!(stages.len(), wf.stages.len());
    for (got, want) in stages.iter().zip(&wf.stages) {
        assert_eq!(got["id"], want.id.as_str());
        assert_eq!(got["promise"], lp_workflow::stage_promise(want));
        assert_eq!(got["instruction"], want.instruction.as_str());
    }
    assert_eq!(out["current_stage"], "red");
    let rules: Vec<&str> = out["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    for want in [
        "Never delete or weaken existing tests.",
        "Do not add dependencies that are not listed in .launchpad/approved-dependencies.",
    ] {
        assert!(rules.iter().any(|x| x.contains(want)), "{want}: {rules:?}");
    }

    // The workdir is a worktree of the repository on the work item's branch.
    let wd = workdir(&out);
    assert!(wd.is_absolute(), "{}", wd.display());
    assert_eq!(
        wd.canonicalize().unwrap(),
        r.join(".launchpad/worktrees/WI-0200")
            .canonicalize()
            .unwrap()
    );
    assert!(wd.join("README.md").is_file());
    let branch = Command::new("git")
        .arg("-C")
        .arg(&wd)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&branch.stdout).trim(), "lp/WI-0200");

    // The request is recorded.
    let req: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(r.join(".launchpad/requests/WI-0200.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(req["title"], "Add hello");
    assert_eq!(req["description"], "1. hello.txt exists and says hello");
    assert_eq!(req["workflow"], "test-first");

    // Status is the same view as runs.show, and the plan came from the description.
    let status = s.call("work.status", &json!({"id": "WI-0200"})).unwrap();
    assert_eq!(
        status,
        s.call("runs.show", &json!({"id": "WI-0200"})).unwrap()
    );
    assert_eq!(status["title"], "Add hello");
    assert_eq!(status["state"], "running");
    assert_eq!(
        status["plan"]["acceptance"][0]["text"],
        "hello.txt exists and says hello"
    );

    // The same id cannot be begun twice: work in progress is not thrown away.
    edit(&wd, "draft.txt", "mine\n");
    assert!(
        s.call("work.begin", &json!({"title": "Again", "id": "WI-0200"}))
            .is_err()
    );
    assert!(wd.join("draft.txt").is_file());
}

#[test]
fn work_begin_chooses_the_id_and_the_workflow() {
    let d = agent_repo(&[]);
    let r = d.path();
    let s = agent_surface(r);
    let rec = lp_learn::recommend(r, lp_learn::classify_title("Add hello")).unwrap();
    let wf = lp_workflow::find(r, &rec.workflow).unwrap();
    let first = s
        .call("work.begin", &json!({"title": "Add hello"}))
        .unwrap();
    assert_eq!(first["workflow"], lp_workflow::sentence(&wf));
    assert_eq!(first["current_stage"], wf.stages[0].id.as_str());

    let second = s.call("work.begin", &json!({"title": "Add bye"})).unwrap();
    for out in [&first, &second] {
        let id = out["id"].as_str().unwrap();
        let digits = id.strip_prefix("WI-").unwrap();
        assert!(
            digits.len() == 4 && digits.chars().all(|c| c.is_ascii_digit()),
            "{id}"
        );
        assert!(workdir(out).is_dir());
    }
    assert_ne!(first["id"], second["id"]);

    match s.call("work.begin", &json!({"title": "x", "workflow": "nope"})) {
        Err(CallError::Failed(m)) => assert!(m.contains("nope"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_agent_is_checked_stage_by_stage_until_verified() {
    let d = agent_repo(&[]);
    let r = d.path();
    let s = agent_surface(r);
    let begun = s
        .call(
            "work.begin",
            &json!({"title": "Add hello", "workflow": "test-first", "id": "WI-0201"}),
        )
        .unwrap();
    let wd = workdir(&begun);

    // Nothing changed yet.
    assert_retry(&check(&s, "WI-0201"), "red", "- no files were changed");

    // Code in a tests-only stage: the same words `do` gives the model.
    edit(&wd, "hello.txt", "hello\n");
    assert_retry(
        &check(&s, "WI-0201"),
        "red",
        "- stage scope: hello.txt (red: only test files may change)",
    );
    let _ = std::fs::remove_file(wd.join("hello.txt"));

    edit(&wd, "tests/hello.rs", "#[test]\nfn hello() {}\n");
    let red = check(&s, "WI-0201");
    assert_eq!(red["passed"], true, "{red:#}");
    assert_eq!(red["stage"], "red");
    assert_eq!(red["next_stage"], "green");
    assert_ne!(red["done"], true);
    assert_ne!(red["approval_needed"], true);
    assert!(red["proof"].is_array());
    let status = s.call("work.status", &json!({"id": "WI-0201"})).unwrap();
    assert_eq!(status["state"], "running", "{status:#}");

    // Tests may not move in the code stage.
    let test_file = std::fs::read_to_string(wd.join("tests/hello.rs")).unwrap();
    edit(
        &wd,
        "tests/hello.rs",
        "// changed\n#[test]\nfn hello() {}\n",
    );
    assert_retry(
        &check(&s, "WI-0201"),
        "green",
        "- stage scope: tests/hello.rs (green: test files may not change)",
    );
    edit(&wd, "tests/hello.rs", &test_file);

    edit(&wd, "hello.txt", "hello\n");
    let green = check(&s, "WI-0201");
    assert_eq!(green["passed"], true, "{green:#}");
    assert_eq!(green["stage"], "green");
    assert_eq!(green["done"], true);
    assert!(green["next_stage"].is_null(), "{green:#}");
    let proof = green["proof"].as_array().unwrap();
    for name in ["scope", "test_integrity", "build", "test"] {
        assert!(
            proof
                .iter()
                .any(|p| p["name"] == name && p["status"] == "proven"),
            "{name}: {proof:?}"
        );
    }

    // The run finished as any verified run does: report, evidence, ledger.
    let shown = s.call("work.status", &json!({"id": "WI-0201"})).unwrap();
    assert_eq!(shown["state"], "verified");
    assert_eq!(shown["workflow"], "test-first@1.0.0");
    assert_eq!(shown["branch"], "lp/WI-0201");
    let attempts: Vec<(&str, bool)> = shown["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["stage"].as_str().unwrap(), a["passed"].as_bool().unwrap()))
        .collect();
    assert_eq!(
        attempts,
        [
            ("red", false),
            ("red", false),
            ("red", true),
            ("green", false),
            ("green", true)
        ]
    );
    for a in shown["attempts"].as_array().unwrap() {
        assert!(a["model"].as_str().unwrap().starts_with("agent"), "{a}");
    }
    let runs = s.call("ledger.runs", &json!({})).unwrap();
    let runs = runs["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["work_item"], "WI-0201");
    assert_eq!(runs[0]["outcome"], "accepted");
    let run_id = runs[0]["run_id"].as_str().unwrap();
    let evidence: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(r.join(format!(".launchpad/evidence/{run_id}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(evidence["work_item"], "WI-0201");

    // The change is on the branch, not in the user's checkout; a finished run takes no more checks.
    assert!(!r.join("hello.txt").exists());
    let on_branch = Command::new("git")
        .arg("-C")
        .arg(r)
        .args(["cat-file", "-e", "lp/WI-0201:hello.txt"])
        .status()
        .unwrap();
    assert!(on_branch.success());
    assert!(s.call("work.check", &json!({"id": "WI-0201"})).is_err());
}

#[test]
fn a_tests_first_stage_refuses_tests_that_already_pass() {
    let d = agent_repo(&[("hello.txt", "hello\n")]);
    let s = agent_surface(d.path());
    let begun = s
        .call(
            "work.begin",
            &json!({"title": "Add hello", "workflow": "test-first", "id": "WI-0202"}),
        )
        .unwrap();
    edit(
        &workdir(&begun),
        "tests/hello.rs",
        "#[test]\nfn hello() {}\n",
    );
    assert_retry(
        &check(&s, "WI-0202"),
        "red",
        "- red: the tests passed, but they must fail before the change",
    );
}

#[test]
fn an_agent_cannot_weaken_tests_to_pass() {
    let old_test = "#[test]\nfn old() {\n    assert!(true);\n}\n";
    let d = agent_repo(&[("tests/old.rs", old_test)]);
    let s = agent_surface(d.path());
    let begun = s
        .call(
            "work.begin",
            &json!({"title": "Add hello", "workflow": "change", "id": "WI-0203"}),
        )
        .unwrap();
    let wd = workdir(&begun);
    edit(&wd, "hello.txt", "hello\n");
    std::fs::remove_file(wd.join("tests/old.rs")).unwrap();
    let out = check(&s, "WI-0203");
    assert_retry(&out, "implement", "- tests: tests/old.rs: deleted");
    assert!(
        out["proof"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "test_integrity" && p["status"] == "failed"),
        "{out:#}"
    );

    // Put right, the same run passes.
    edit(&wd, "tests/old.rs", old_test);
    edit(&wd, "hello.txt", "hello\n");
    let out = check(&s, "WI-0203");
    assert_eq!(out["passed"], true, "{out:#}");
    assert_eq!(out["done"], true);
}

#[test]
fn an_agent_is_held_to_budgets_and_commands() {
    let wf = "schema = 1\nname = \"small\"\ntitle = \"Small\"\nversion = \"1.0.0\"\nprinciple = \"p\"\nharness = \"standard\"\n\n[[stages]]\nid = \"notes\"\ninstruction = \"write notes\"\nscope = \"any\"\ncheck = \"command\"\ncommand = \"git ls-files --error-unmatch notes.txt\"\nmax_changed_lines = 3\n\n[[stages]]\nid = \"finish\"\ninstruction = \"finish\"\nscope = \"any\"\ncheck = \"tests_pass\"\n";
    let d = agent_repo(&[(".launchpad/workflows/small.toml", wf)]);
    let s = agent_surface(d.path());
    let begun = s
        .call(
            "work.begin",
            &json!({"title": "Add hello", "workflow": "small", "id": "WI-0204"}),
        )
        .unwrap();
    let wd = workdir(&begun);

    edit(&wd, "notes.txt", "1\n2\n3\n4\n5\n");
    assert_retry(
        &check(&s, "WI-0204"),
        "notes",
        "- notes: the change is too large: 1 files (budget -), 5 lines changed (budget 3)",
    );
    let _ = std::fs::remove_file(wd.join("notes.txt"));

    edit(&wd, "other.txt", "1\n");
    assert_retry(
        &check(&s, "WI-0204"),
        "notes",
        "- notes: git ls-files --error-unmatch notes.txt failed (exit",
    );

    edit(&wd, "notes.txt", "1\n");
    let out = check(&s, "WI-0204");
    assert_eq!(out["passed"], true, "{out:#}");
    assert_eq!(out["next_stage"], "finish");
}

#[test]
fn approval_stays_with_people() {
    let wf = "schema = 1\nname = \"gated\"\ntitle = \"Gated\"\nversion = \"1.0.0\"\nprinciple = \"p\"\nharness = \"strict\"\n\n[[stages]]\nid = \"draft\"\ninstruction = \"draft\"\nscope = \"any\"\ncheck = \"none\"\n\n[[stages]]\nid = \"review\"\ninstruction = \"review\"\nscope = \"any\"\ncheck = \"approval\"\n\n[[stages]]\nid = \"finish\"\ninstruction = \"finish\"\nscope = \"any\"\ncheck = \"tests_pass\"\n";
    let d = agent_repo(&[(".launchpad/workflows/gated.toml", wf)]);
    let s = agent_surface(d.path());
    let begun = s
        .call(
            "work.begin",
            &json!({"title": "Add hello", "workflow": "gated", "id": "WI-0205"}),
        )
        .unwrap();
    edit(&workdir(&begun), "notes.txt", "draft\n");
    let out = check(&s, "WI-0205");
    assert_eq!(out["passed"], true, "{out:#}");
    assert_eq!(out["stage"], "draft");
    assert_eq!(out["approval_needed"], true);
    assert_ne!(out["done"], true);

    let status = s.call("work.status", &json!({"id": "WI-0205"})).unwrap();
    assert_eq!(status["state"], "awaiting_approval", "{status:#}");
    assert_eq!(
        status["next"],
        "launchpad approve --id WI-0205 --stage review --as <you>"
    );

    // Checking again does not get past the gate, and no operation offers a way round it.
    let again = check(&s, "WI-0205");
    assert_eq!(again["approval_needed"], true, "{again:#}");
    assert_ne!(again["done"], true);
    assert!(
        s.registry()
            .list()
            .iter()
            .all(|o| !o.name.contains("approve"))
    );
}

#[test]
fn work_can_be_abandoned() {
    let d = agent_repo(&[]);
    let r = d.path();
    let s = agent_surface(r);
    let begun = s
        .call(
            "work.begin",
            &json!({"title": "Add hello", "workflow": "change", "id": "WI-0206"}),
        )
        .unwrap();
    let wd = workdir(&begun);
    edit(&wd, "hello.txt", "half done\n");
    s.call("work.abandon", &json!({"id": "WI-0206"})).unwrap();
    assert!(!wd.exists(), "the worktree is removed");
    let worktrees = Command::new("git")
        .arg("-C")
        .arg(r)
        .args(["worktree", "list"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&worktrees.stdout).lines().count(),
        1
    );
    let status = s.call("work.status", &json!({"id": "WI-0206"})).unwrap();
    assert_eq!(status["state"], "failed");
    assert!(s.call("work.check", &json!({"id": "WI-0206"})).is_err());
}

#[test]
fn agent_work_stays_inside_its_worktrees() {
    let d = agent_repo(&[]);
    let r = d.path();
    let s = agent_surface(r);
    std::fs::create_dir_all(r.join(".launchpad/keep")).unwrap();
    std::fs::write(r.join(".launchpad/keep/file.txt"), "keep\n").unwrap();
    for bad in ["../keep", "..\\keep", "../../outside", "a/b", ""] {
        assert!(
            s.call("work.begin", &json!({"title": "x", "id": bad}))
                .is_err(),
            "begin {bad:?}"
        );
        for op in ["work.check", "work.abandon"] {
            assert!(s.call(op, &json!({"id": bad})).is_err(), "{op} {bad:?}");
        }
    }
    assert!(r.join(".launchpad/keep/file.txt").is_file());
    for op in ["work.check", "work.abandon"] {
        match s.call(op, &json!({"id": "WI-9999"})) {
            Err(CallError::Failed(m)) => assert!(m.contains("WI-9999"), "{m}"),
            other => panic!("{op}: {other:?}"),
        }
    }
}

#[test]
fn an_mcp_client_drives_a_workflow_and_is_named_in_the_record() {
    let d = agent_repo(&[]);
    let s = agent_surface(d.path());
    let call = |tool: &str, arguments: serde_json::Value| {
        let input = format!(
            "{}\n{}\n",
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "claude-code", "version": "1"}
            }}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                "name": tool,
                "arguments": arguments
            }})
        );
        let mut out = Vec::new();
        serve_mcp(&s, std::io::Cursor::new(input), &mut out).unwrap();
        let reply: serde_json::Value =
            serde_json::from_str(String::from_utf8(out).unwrap().lines().nth(1).unwrap()).unwrap();
        assert_eq!(reply["result"]["isError"], false, "{reply:#}");
        reply["result"]["structuredContent"].clone()
    };

    let begun = call(
        "work_begin",
        json!({"title": "Add hello", "workflow": "change", "id": "WI-0207"}),
    );
    edit(&workdir(&begun), "hello.txt", "hello\n");
    let done = call("work_check", json!({"id": "WI-0207"}));
    assert_eq!(done["passed"], true, "{done:#}");
    assert_eq!(done["done"], true);
    let status = call("work_status", json!({"id": "WI-0207"}));
    assert_eq!(status["state"], "verified");
    assert_eq!(status["attempts"][0]["model"], "agent:claude-code");
}

#[test]
fn the_repo_chooses_its_models() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join(".launchpad")).unwrap();
    std::fs::write(
        d.path().join(".launchpad/config.toml"),
        "models = [\"claude-sonnet-5-5-high\", \"claude-opus-5-5-high\"]\nplan_model = \"gemini-4-carbon-medium\"\n",
    )
    .unwrap();
    let cfg = RepoConfig::load(d.path()).unwrap();
    assert_eq!(
        cfg.models.unwrap(),
        vec!["claude-sonnet-5-5-high", "claude-opus-5-5-high"]
    );
    assert_eq!(cfg.plan_model.as_deref(), Some("gemini-4-carbon-medium"));
}

const FLOW: &str = r#"schema = 1
name = "my-flow"
title = "My flow"
version = "0.1.0"
principle = "Small steps."
harness = "strict"

[[stages]]
id = "red"
instruction = "Write a failing test first."
scope = "tests"
check = "tests_fail"

[[stages]]
id = "green"
instruction = "Make the tests pass simply."
scope = "code"
check = "tests_pass"
max_changed_lines = 40
"#;

/// The same workflow, loosened: less verification and a bigger budget.
fn loosened() -> String {
    FLOW.replace("harness = \"strict\"", "harness = \"standard\"")
        .replace("max_changed_lines = 40", "max_changed_lines = 400")
}

#[test]
fn studio_operations_are_registered_with_their_effects() {
    let (_d, s) = surface(false);
    for (name, effect) in [
        ("workflows.describe", lp_ops::Effect::ReadOnly),
        ("workflows.diff", lp_ops::Effect::ReadOnly),
        ("workflows.lint", lp_ops::Effect::ReadOnly),
        ("workflows.export", lp_ops::Effect::ReadOnly),
        ("workflows.proposed", lp_ops::Effect::ReadOnly),
        ("workflows.save", lp_ops::Effect::SideEffect),
        ("workflows.import", lp_ops::Effect::SideEffect),
        ("workflows.accept", lp_ops::Effect::SideEffect),
    ] {
        let spec = s.registry().get(name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(spec.effect, effect, "{name}");
    }
    // Writing needs the grant.
    for (op, input) in [
        ("workflows.save", json!({"text": FLOW})),
        (
            "workflows.import",
            json!({"text": "# skill", "source": "SKILL.md"}),
        ),
        ("workflows.accept", json!({"name": "my-flow"})),
    ] {
        match s.call(op, &input) {
            Err(CallError::NotAllowed(m)) => assert!(m.contains("has side effects"), "{m}"),
            other => panic!("{op}: {other:?}"),
        }
    }
}

#[test]
fn workflows_describe_uses_the_shared_words_at_every_level() {
    use lp_workflow::describe::{Level, describe, sentence, stage_promise};
    let (_d, s) = surface(false);
    let wf = lp_workflow::parse_workflow(FLOW).unwrap();
    for (word, level) in [
        ("sentence", Level::Sentence),
        ("steps", Level::Steps),
        ("details", Level::Details),
        ("source", Level::Source),
    ] {
        let v = s
            .call("workflows.describe", &json!({"text": FLOW, "level": word}))
            .unwrap();
        assert_eq!(v["text"], describe(&wf, level), "{word}");
        assert_eq!(v["sentence"], sentence(&wf), "{word}");
        let steps = v["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 2, "{word}");
        for (step, stage) in steps.iter().zip(&wf.stages) {
            assert_eq!(step["id"], stage.id);
            assert_eq!(step["promise"], stage_promise(stage));
            assert_eq!(step["instruction"], stage.instruction);
        }
        assert_eq!(steps[0]["scope"], "only tests may change");
        assert_eq!(steps[0]["check"], "the new tests must fail");
        assert!(steps[0]["budget"].is_null(), "{v}");
        assert_eq!(steps[1]["budget"], "at most 40 lines");
        assert_eq!(v["warnings"], json!([]));
    }

    // By name; the level defaults to steps.
    let tf = lp_workflow::find(std::path::Path::new("."), "test-first").unwrap();
    let v = s
        .call("workflows.describe", &json!({"name": "test-first"}))
        .unwrap();
    assert_eq!(v["sentence"], sentence(&tf));
    assert_eq!(v["text"], describe(&tf, Level::Steps));

    // Lint warnings come along.
    let weak = FLOW.replace("Write a failing test first.", "Test.");
    let v = s
        .call("workflows.describe", &json!({"text": weak}))
        .unwrap();
    assert_eq!(
        v["warnings"],
        json!(["stage red: instruction is too short to guide a model"])
    );

    for bad in [json!({}), json!({"text": FLOW, "level": "galaxy"})] {
        match s.call("workflows.describe", &bad) {
            Err(CallError::InvalidInput(_)) => {}
            other => panic!("{bad}: {other:?}"),
        }
    }
    match s.call("workflows.describe", &json!({"name": "nope"})) {
        Err(CallError::Failed(m)) => assert!(m.contains("nope"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn workflows_diff_states_consequences_in_plain_words() {
    let (_d, s) = surface(false);
    let new = loosened();
    let expected = lp_workflow::describe::diff(
        &lp_workflow::parse_workflow(FLOW).unwrap(),
        &lp_workflow::parse_workflow(&new).unwrap(),
    );
    let v = s
        .call("workflows.diff", &json!({"before": FLOW, "after": new}))
        .unwrap();
    assert_eq!(v, json!({"changes": expected}));
    let first = v["changes"][0].as_str().unwrap();
    assert!(first.ends_with("less is checked"), "{first}");

    let same = s
        .call("workflows.diff", &json!({"before": FLOW, "after": FLOW}))
        .unwrap();
    assert_eq!(same["changes"], json!([]));

    // `before` may be the name of a workflow.
    let tf = lp_workflow::find(std::path::Path::new("."), "test-first").unwrap();
    let v = s
        .call(
            "workflows.diff",
            &json!({"before": "test-first", "after": FLOW}),
        )
        .unwrap();
    let expected = lp_workflow::describe::diff(&tf, &lp_workflow::parse_workflow(FLOW).unwrap());
    assert_eq!(v["changes"], json!(expected));

    match s.call("workflows.diff", &json!({"before": FLOW})) {
        Err(CallError::InvalidInput(m)) => assert_eq!(m, "missing field: after"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn workflows_lint_reports_errors_without_failing() {
    let (_d, s) = surface(false);
    let ok = s.call("workflows.lint", &json!({"text": FLOW})).unwrap();
    assert_eq!(ok["ok"], true);
    assert_eq!(ok["warnings"], json!([]));
    assert!(ok["error"].is_null(), "{ok}");

    let weak = FLOW.replace("Write a failing test first.", "Test.");
    let v = s.call("workflows.lint", &json!({"text": weak})).unwrap();
    assert_eq!(v["ok"], true, "warnings do not block: {v}");
    assert_eq!(v["warnings"].as_array().unwrap().len(), 1);

    for bad in [
        "not toml [",
        "schema = 1\nname = \"x\"\n",
        &FLOW.replace("\"my-flow\"", "\"../evil\""),
    ] {
        let v = s.call("workflows.lint", &json!({"text": bad})).unwrap();
        assert_eq!(v["ok"], false, "{bad}");
        assert!(!v["error"].as_str().unwrap().is_empty(), "{v}");
    }
}

#[test]
fn workflows_save_writes_only_valid_workflows_and_says_what_changed() {
    let (d, s) = surface(true);
    let file = d.path().join(".launchpad/workflows/my-flow.toml");

    for bad in [
        "not toml [".to_string(),
        FLOW.replace("\"my-flow\"", "\"../evil\""),
    ] {
        assert!(matches!(
            s.call("workflows.save", &json!({"text": bad})),
            Err(CallError::InvalidInput(_) | CallError::Failed(_))
        ));
    }
    assert!(!file.exists());
    assert!(!d.path().join(".launchpad/evil.toml").exists());

    let v = s.call("workflows.save", &json!({"text": FLOW})).unwrap();
    assert_eq!(v["path"], ".launchpad/workflows/my-flow.toml");
    assert_eq!(v["changes"], json!([]), "there was no previous version");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), FLOW);
    let shown = s
        .call("workflows.show", &json!({"name": "my-flow"}))
        .unwrap();
    assert_eq!(shown["origin"], "repo");

    // Replacing an existing file is explicit.
    let new = loosened();
    match s.call("workflows.save", &json!({"text": new})) {
        Err(CallError::Failed(m)) => assert!(m.contains("already exists"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), FLOW);

    let v = s
        .call("workflows.save", &json!({"text": new, "force": true}))
        .unwrap();
    let expected = lp_workflow::describe::diff(
        &lp_workflow::parse_workflow(FLOW).unwrap(),
        &lp_workflow::parse_workflow(&new).unwrap(),
    );
    assert_eq!(v["changes"], json!(expected));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), new);
}

#[test]
fn workflows_export_through_the_surface() {
    let (_d, s) = surface(false);
    let tf = lp_workflow::find(std::path::Path::new("."), "test-first").unwrap();
    for format in ["claude-skill", "agents-md", "cursor-rules", "mcp-prompt"] {
        let v = s
            .call(
                "workflows.export",
                &json!({"name": "test-first", "format": format}),
            )
            .unwrap();
        assert_eq!(
            v["text"],
            lp_workflow::export(&tf, format.parse().unwrap()),
            "{format}"
        );
    }
    match s.call(
        "workflows.export",
        &json!({"name": "test-first", "format": "bogus"}),
    ) {
        Err(CallError::InvalidInput(m) | CallError::Failed(m)) => {
            assert!(m.contains("bogus"), "{m}")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn proposed_workflows_are_listed_and_accepted() {
    let (d, s) = surface(true);
    let none = s.call("workflows.proposed", &json!({})).unwrap();
    assert_eq!(none["workflows"], json!([]));

    let proposed = d.path().join(".launchpad/proposed/workflows");
    std::fs::create_dir_all(&proposed).unwrap();
    std::fs::write(proposed.join("my-flow.toml"), FLOW).unwrap();
    let v = s.call("workflows.proposed", &json!({})).unwrap();
    let list = v["workflows"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["name"], "my-flow");
    assert_eq!(
        list[0]["sentence"],
        lp_workflow::describe::sentence(&lp_workflow::parse_workflow(FLOW).unwrap())
    );
    // Listing reads; it accepts nothing.
    let saved = d.path().join(".launchpad/workflows/my-flow.toml");
    assert!(!saved.exists());

    s.call("workflows.accept", &json!({"name": "my-flow"}))
        .unwrap();
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), FLOW);
    assert!(!proposed.join("my-flow.toml").exists());
    assert_eq!(
        s.call("workflows.proposed", &json!({})).unwrap()["workflows"],
        json!([])
    );

    // An existing workflow is never replaced silently.
    std::fs::write(proposed.join("my-flow.toml"), loosened()).unwrap();
    match s.call("workflows.accept", &json!({"name": "my-flow"})) {
        Err(CallError::Failed(m)) => assert!(m.contains("already exists"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), FLOW);
    assert!(proposed.join("my-flow.toml").exists());

    // Names cannot leave the proposed folder.
    std::fs::write(
        d.path().join("outside.toml"),
        FLOW.replace("my-flow", "outside"),
    )
    .unwrap();
    for bad in ["../../../outside", "..\\..\\..\\outside", "missing"] {
        assert!(matches!(
            s.call("workflows.accept", &json!({"name": bad})),
            Err(CallError::InvalidInput(_) | CallError::Failed(_))
        ));
    }
    assert!(d.path().join("outside.toml").exists());
}
