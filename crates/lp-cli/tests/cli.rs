#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output};

fn lp(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(args)
        .output()
        .unwrap()
}

fn json(out: &Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not one JSON value ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn p(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn ops_list_text_and_json() {
    let out = lp(&["ops", "list"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 35);
    assert!(
        text.lines()
            .any(|l| l.starts_with("profile.apply_change") && l.contains("side_effect"))
    );

    let out = lp(&["ops", "list", "--json"]);
    assert!(out.status.success());
    assert_eq!(json(&out).as_array().unwrap().len(), 35);
}

#[test]
fn ops_schema_surfaces() {
    let mcp = json(&lp(&["ops", "schema", "--format", "mcp"]));
    assert_eq!(mcp.as_array().unwrap().len(), 35);
    let api = json(&lp(&["ops", "schema", "--format", "openapi"]));
    assert_eq!(api["openapi"], "3.1.0");
}

#[test]
fn profile_init_validate_and_refuse_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("launchpad.toml");
    let out = lp(&[
        "profile",
        "init",
        p(&path),
        "--name",
        "acme",
        "--admin",
        "adi",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("name = \"acme\"")
    );

    let out = lp(&["profile", "validate", p(&path)]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "valid");

    let out = lp(&["profile", "init", p(&path), "--name", "x", "--admin", "y"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn profile_validate_reports_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.toml");
    std::fs::write(&path, "version = 1\nname = \"\"\nreach = \"propose\"\n").unwrap();
    let out = lp(&["profile", "validate", p(&path), "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(v["valid"], false);
    assert_eq!(v["errors"].as_array().unwrap().len(), 2); // empty name, no admin
}

#[test]
fn profile_check_change_enforces_admin_and_version() {
    let dir = tempfile::tempdir().unwrap();
    let cur = dir.path().join("cur.toml");
    let new = dir.path().join("new.toml");
    assert!(
        lp(&[
            "profile",
            "init",
            p(&cur),
            "--name",
            "acme",
            "--admin",
            "adi"
        ])
        .status
        .success()
    );
    let text = std::fs::read_to_string(&cur)
        .unwrap()
        .replace("version = 1", "version = 2")
        .replace("reach = \"propose\"", "reach = \"open_pull_requests\"");
    std::fs::write(&new, text).unwrap();

    let ok = lp(&[
        "profile",
        "check-change",
        p(&cur),
        p(&new),
        "--principal",
        "adi",
        "--json",
    ]);
    assert!(ok.status.success());
    assert_eq!(json(&ok)["authorized"], true);

    let denied = lp(&[
        "profile",
        "check-change",
        p(&cur),
        p(&new),
        "--principal",
        "mallory",
        "--json",
    ]);
    assert_eq!(denied.status.code(), Some(1));
    let v = json(&denied);
    assert_eq!(v["authorized"], false);
    assert!(v["error"].as_str().unwrap().contains("mallory"));
}

#[test]
fn ledger_verify_empty_and_missing_paths() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.jsonl");
    let out = lp(&["ledger", "verify", p(&path), "--json"]);
    assert!(out.status.success());
    assert_eq!(json(&out)["entries"], 0);

    std::fs::write(&path, "garbage\n").unwrap();
    let out = lp(&["ledger", "verify", p(&path), "--json"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(json(&out)["ok"], false);
}

#[test]
fn missing_profile_is_usage_error() {
    let out = lp(&["profile", "validate", "does/not/exist.toml"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!out.stderr.is_empty());
}

#[test]
fn observe_writes_report_and_reads_nothing_else() {
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(
        repo.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let report = out_dir.path().join("report.md");
    let out = lp(&["observe", p(repo.path()), "--out", p(&report)]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.starts_with("# Observation report: "));
    assert_eq!(
        std::fs::read_to_string(&report).unwrap().trim(),
        stdout.trim()
    );

    let out = lp(&["observe", p(repo.path()), "--json", "--max-commits", "5"]);
    assert!(out.status.success());
    let v = json(&out);
    assert_eq!(v["modules"][0]["name"], "demo");
    assert_eq!(v["commands"]["test"][0], "cargo test --workspace");

    let missing = lp(&["observe", "no/such/dir"]);
    assert_eq!(missing.status.code(), Some(2));
}

fn git(dir: &std::path::Path, args: &[&str]) {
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

#[test]
fn verify_reports_layers_and_exit_codes() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("a.txt"), "one\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    git(r, &["switch", "-q", "-c", "work"]);
    std::fs::write(r.join("a.txt"), "two\n").unwrap();
    std::fs::write(r.join("b.txt"), "new\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "work"]);

    let ok = lp(&[
        "verify",
        "--repo",
        p(r),
        "--head",
        "work",
        "--build",
        "git --version",
        "--test",
        "git ls-files --error-unmatch b.txt",
    ]);
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stdout)
    );
    let text = String::from_utf8(ok.stdout).unwrap();
    assert!(
        text.lines()
            .any(|l| l.starts_with("scope") && l.contains("passed"))
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with("lint") && l.contains("skipped"))
    );
    assert_eq!(text.lines().last().unwrap().trim(), "PASSED");

    let bad = lp(&[
        "verify",
        "--repo",
        p(r),
        "--head",
        "work",
        "--allow",
        "a.txt",
        "--json",
    ]);
    assert_eq!(bad.status.code(), Some(1));
    let v = json(&bad);
    assert_eq!(v["passed"], false);
    assert_eq!(v["scope_violations"][0]["path"], "b.txt");

    let err = lp(&["verify", "--repo", p(r), "--head", "no-such-branch"]);
    assert_eq!(err.status.code(), Some(2));
}

fn lp_scripted(replies: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .env("LAUNCHPAD_SCRIPTED_REPLIES", replies)
        .args(args)
        .output()
        .unwrap()
}

const DO_PLAN: &str = r#"{"intent": {"goal": "add hello"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}], "steps": [{"description": "write hello.txt"}], "scope": ["hello.txt"], "risk": "low", "questions": []}"#;

#[test]
fn do_plans_implements_and_verifies_with_scripted_models() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);

    let replies_dir = tempfile::tempdir().unwrap();
    let replies = replies_dir.path().join("replies.json");
    let script = serde_json::json!([
        {"text": DO_PLAN, "writes": []},
        {"text": "done", "writes": [["hello.txt", "hello\n"]]}
    ]);
    std::fs::write(&replies, script.to_string()).unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "do",
            "--repo",
            p(r),
            "--id",
            "WI-0005",
            "--title",
            "Add hello",
            "--build",
            "git --version",
            "--test",
            "git ls-files --error-unmatch hello.txt",
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("add hello"));
    assert!(
        text.lines()
            .any(|l| l.starts_with("attempt 1 gemini-4-hydrogen-low: passed")),
        "{text}"
    );
    assert_eq!(text.lines().last().unwrap().trim(), "VERIFIED lp/WI-0005");

    let q = replies_dir.path().join("q.json");
    std::fs::write(&q, serde_json::json!([{"text": "{\"intent\": {\"goal\": \"g\"}, \"risk\": \"low\", \"questions\": [\"Which file?\"]}", "writes": []}]).to_string()).unwrap();
    let out = lp_scripted(
        &q,
        &["do", "--repo", p(r), "--title", "Vague", "--plan-only"],
    );
    assert_eq!(out.status.code(), Some(3));
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        text.contains("QUESTIONS") && text.contains("- Which file?"),
        "{text}"
    );
}

#[test]
fn workflows_list_show_and_do_with_test_first() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);

    let out = lp(&["workflows", "--repo", p(r)]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        text.lines()
            .any(|l| l.starts_with("test-first 1.0.0 strict builtin Test-first change")),
        "{text}"
    );
    assert_eq!(text.lines().count(), 10, "{text}");
    let v = json(&lp(&["workflows", "--repo", p(r), "--json"]));
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 10);
    assert_eq!(arr[8]["name"], "test-first");
    assert_eq!(arr[8]["origin"], "builtin");
    assert_eq!(arr[8]["stages"][0]["check"], "tests_fail");

    let out = lp(&["workflows", "--repo", p(r), "--show", "test-first"]);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("Kent Beck"), "{text}");
    assert!(text.contains("red (tests, tests_fail): "), "{text}");
    assert!(text.contains("green (code, tests_pass): "), "{text}");
    let out = lp(&["workflows", "--repo", p(r), "--show", "nope"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("workflow not found: nope"));

    let plan = r#"{"intent": {"goal": "add hello"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}],
"steps": [{"description": "test then add", "files": ["hello.txt"]}], "scope": ["tests/", "hello.txt"], "risk": "low", "questions": []}"#;
    let replies_dir = tempfile::tempdir().unwrap();
    let replies = replies_dir.path().join("replies.json");
    let script = serde_json::json!([
        {"text": plan, "writes": []},
        {"text": "red", "writes": [["tests/hello.rs", "#[test]\nfn hello() {}\n"]]},
        {"text": "green", "writes": [["hello.txt", "hello\n"]]}
    ]);
    std::fs::write(&replies, script.to_string()).unwrap();
    let args = [
        "do",
        "--repo",
        p(r),
        "--id",
        "WI-0007",
        "--title",
        "Add hello test-first",
        "--workflow",
        "test-first",
        "--build",
        "git --version",
        "--test",
        "git ls-files --error-unmatch hello.txt",
    ];
    let out = lp_scripted(&replies, &args);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("workflow: test-first@1.0.0"), "{text}");
    assert!(
        text.lines()
            .any(|l| l.starts_with("attempt 1 [red] gemini-4-hydrogen-low: passed")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with("attempt 1 [green] gemini-4-hydrogen-low: passed")),
        "{text}"
    );
    assert_eq!(text.lines().last().unwrap().trim(), "VERIFIED lp/WI-0007");

    let mut bad = args.to_vec();
    bad[8] = "nope";
    let out = lp_scripted(&replies, &bad);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn mcp_server_over_stdio() {
    use std::io::Write;
    let d = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(["mcp", "--root", p(d.path())])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"ops_list","arguments":{{}}}}}}"#).unwrap();
    }
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let lines: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "launchpad");
    assert!(
        lines[1]["result"]["structuredContent"]["operations"]
            .as_array()
            .unwrap()
            .len()
            >= 14
    );
}

#[test]
fn approval_stages_from_the_command_line() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    std::fs::create_dir_all(r.join(".launchpad/workflows")).unwrap();
    std::fs::write(
        r.join(".launchpad/workflows/gated.toml"),
        "schema = 1\nname = \"gated\"\ntitle = \"Gated\"\nversion = \"1.0.0\"\nprinciple = \"p\"\nharness = \"strict\"\n\n[[stages]]\nid = \"draft\"\ninstruction = \"draft\"\nscope = \"any\"\ncheck = \"none\"\n\n[[stages]]\nid = \"review\"\ninstruction = \"review\"\nscope = \"any\"\ncheck = \"approval\"\n\n[[stages]]\nid = \"finish\"\ninstruction = \"finish\"\nscope = \"any\"\ncheck = \"tests_pass\"\n",
    )
    .unwrap();
    std::fs::write(
        r.join("profile.toml"),
        "version = 1\nname = \"demo\"\nreach = \"propose\"\n\n[[objectives]]\nmetric = \"lead_time\"\ndirection = \"decrease\"\nscope = \"team\"\n\n[[roles]]\nprincipal = \"adi\"\nrole = \"approver\"\n",
    )
    .unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);

    let plan = r#"{"intent": {"goal": "add hello"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}],
"steps": [{"description": "add", "files": ["hello.txt"]}], "scope": ["hello.txt", "notes.txt"], "risk": "low", "questions": []}"#;
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.json");
    std::fs::write(
        &first,
        serde_json::json!([
            {"text": plan, "writes": []},
            {"text": "draft", "writes": [["notes.txt", "draft\n"]]}
        ])
        .to_string(),
    )
    .unwrap();
    let base = ["--repo", p(r), "--id", "WI-0011"];
    let mut args = vec!["do"];
    args.extend(base);
    args.extend([
        "--title",
        "Hello",
        "--workflow",
        "gated",
        "--build",
        "git --version",
        "--test",
        "git ls-files --error-unmatch hello.txt",
    ]);
    let out = lp_scripted(&first, &args);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(
        out.status.code(),
        Some(4),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        text.lines().last().unwrap().trim(),
        "AWAITING APPROVAL review (approver) lp/WI-0011"
    );

    // Resume before approval is refused.
    let second = dir.path().join("second.json");
    std::fs::write(
        &second,
        serde_json::json!([
            {"text": "finish", "writes": [["hello.txt", "hello\n"]]}
        ])
        .to_string(),
    )
    .unwrap();
    let mut resume = vec!["do"];
    resume.extend(base);
    resume.extend([
        "--title",
        "Hello",
        "--resume",
        "--build",
        "git --version",
        "--test",
        "git ls-files --error-unmatch hello.txt",
    ]);
    let out = lp_scripted(&second, &resume);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("review of WI-0011 is not approved yet"));

    // Approvals check the profile's roles; the wrong stage is refused.
    let approve = |who: &str, stage: &str| {
        lp(&[
            "approve",
            "--repo",
            p(r),
            "--id",
            "WI-0011",
            "--stage",
            stage,
            "--as",
            who,
            "--profile",
            p(&r.join("profile.toml")),
        ])
    };
    let out = approve("mallory", "review");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("mallory does not hold role approver"));
    assert_eq!(approve("adi", "draft").status.code(), Some(2));
    let out = approve("adi", "review");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "approved review for WI-0011 by adi"
    );
    let approvals = std::fs::read_to_string(r.join(".launchpad/approvals.jsonl")).unwrap();
    assert_eq!(approvals.lines().count(), 1);

    let out = lp_scripted(&second, &resume);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(text.lines().last().unwrap().trim(), "VERIFIED lp/WI-0011");

    // Approving is for humans: no operation offers it to agents.
    let ops = json(&lp(&["ops", "list", "--json"]));
    assert!(
        ops.as_array()
            .unwrap()
            .iter()
            .all(|o| !o["name"].as_str().unwrap().contains("approve"))
    );
}

#[test]
fn replay_compares_a_work_item_under_another_workflow() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let plan = r#"{"intent": {"goal": "add hello"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}],
"steps": [{"description": "add", "files": ["hello.txt"]}], "scope": ["hello.txt", "tests/"], "risk": "low", "questions": []}"#;
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.json");
    std::fs::write(
        &first,
        serde_json::json!([
            {"text": plan, "writes": []},
            {"text": "done", "writes": [["hello.txt", "hello\n"]]}
        ])
        .to_string(),
    )
    .unwrap();
    let out = lp_scripted(
        &first,
        &[
            "do",
            "--repo",
            p(r),
            "--id",
            "WI-0021",
            "--title",
            "Add hello",
            "--description",
            "Create hello.txt",
            "--build",
            "git --version",
            "--test",
            "git ls-files --error-unmatch hello.txt",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let saved: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(r.join(".launchpad/requests/WI-0021.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved["title"], "Add hello");
    assert_eq!(saved["description"], "Create hello.txt");

    let second = dir.path().join("second.json");
    std::fs::write(
        &second,
        serde_json::json!([
            {"text": plan, "writes": []},
            {"text": "red", "writes": [["tests/hello.rs", "#[test]\nfn hello() {}\n"]]},
            {"text": "green", "writes": [["hello.txt", "hello\n"]]}
        ])
        .to_string(),
    )
    .unwrap();
    let out = lp_scripted(
        &second,
        &[
            "replay",
            "--repo",
            p(r),
            "--id",
            "WI-0021",
            "--as",
            "WI-0022",
            "--workflow",
            "test-first",
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("| | WI-0021 | WI-0022 |"), "{text}");
    assert!(
        text.contains("| Workflow | change | test-first |"),
        "{text}"
    );
    assert!(text.contains("| Outcome | accepted | accepted |"), "{text}");
    assert!(text.contains("| Attempts | 1 | 2 |"), "{text}");
    let out = lp(&[
        "replay",
        "--repo",
        p(r),
        "--id",
        "WI-9999",
        "--as",
        "WI-0023",
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no recorded request for WI-9999"));
}

#[test]
fn auto_workflow_chooses_by_work_class() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let plan = r#"{"intent": {"goal": "fix greeting"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}],
"steps": [{"description": "fix", "files": ["hello.txt"]}], "scope": ["hello.txt", "tests/"], "risk": "low", "questions": []}"#;
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    std::fs::write(
        &replies,
        serde_json::json!([
            {"text": plan, "writes": []},
            {"text": "red", "writes": [["tests/hello.rs", "#[test]\nfn hello() {}\n"]]},
            {"text": "green", "writes": [["hello.txt", "hello\n"]]}
        ])
        .to_string(),
    )
    .unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "do",
            "--repo",
            p(r),
            "--id",
            "WI-0031",
            "--title",
            "Fix the greeting",
            "--workflow",
            "auto",
            "--build",
            "git --version",
            "--test",
            "git ls-files --error-unmatch hello.txt",
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains(
            "workflow: auto -> test-first@1.0.0 (default for fix work: no recorded evidence yet)"
        ),
        "{text}"
    );
}

#[test]
fn deploys_are_governed_dry_by_default_and_recorded() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    std::fs::write(
        r.join(".launchpad/deploy.toml"),
        "[environments.staging]\ncommand = \"git --version\"\n",
    )
    .unwrap();
    let profile = |reach: &str, autonomy: &str| {
        let path = r.join(format!("p-{reach}-{autonomy}.toml"));
        std::fs::write(&path, format!("version = 1\nname = \"demo\"\nreach = \"{reach}\"\n\n[[objectives]]\nmetric = \"lead_time\"\ndirection = \"decrease\"\nscope = \"team\"\n\n[[decision_classes]]\nid = \"deploy\"\ndescription = \"Deploy\"\nreversibility = \"costly_to_reverse\"\nblast_radius = \"repository\"\nknowledge_type = \"codified\"\nverifiability = \"machine_verifiable\"\nautonomy = \"{autonomy}\"\n\n[[roles]]\nprincipal = \"adi\"\nrole = \"admin\"\n")).unwrap();
        path
    };
    let run = |extra: &[&str]| {
        let mut a = vec!["deploy", "--repo", p(r), "--env", "staging"];
        a.extend_from_slice(extra);
        lp(&a)
    };
    let out = run(&[]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "would run: git --version (dry run; add --execute)"
    );

    let out = run(&["--execute"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("deploying needs a deployment profile (--profile)")
    );

    let weak = profile("propose", "decide_and_log");
    let out = run(&["--execute", "--profile", p(&weak)]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("deploying needs reach deploy; the profile grants propose")
    );

    let gated = profile("deploy", "propose_and_wait");
    let out = run(&["--execute", "--profile", p(&gated)]);
    assert_eq!(out.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("deploy needs approval under decision class deploy")
    );

    let open = profile("deploy", "decide_and_log");
    let out = run(&["--execute", "--profile", p(&open)]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .last()
            .unwrap()
            .trim(),
        "deployed staging"
    );
    let ledger = std::fs::read_to_string(r.join(".launchpad/ledger.jsonl")).unwrap();
    let entry: serde_json::Value = serde_json::from_str(ledger.lines().last().unwrap()).unwrap();
    assert_eq!(entry["work_item"], "deploy-staging");
    assert_eq!(entry["work_class"], "deploy");
    assert_eq!(entry["outcome"], "accepted");
}

#[test]
fn incidents_reproduce_fix_and_write_a_postmortem() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let plan = r#"{"intent": {"goal": "restore hello"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}],
"steps": [{"description": "reproduce then fix", "files": ["hello.txt"]}], "scope": ["hello.txt", "tests/"], "risk": "medium", "questions": []}"#;
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    std::fs::write(&replies, serde_json::json!([
        {"text": plan, "writes": []},
        {"text": "reproduced", "writes": [["tests/hello.rs", "#[test]\nfn hello_exists() {}\n"]]},
        {"text": "fixed", "writes": [["hello.txt", "hello\n"]]}
    ]).to_string()).unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "incident",
            "--repo",
            p(r),
            "--id",
            "WI-0041",
            "--title",
            "hello.txt is missing",
            "--description",
            "Users report the greeting file is gone",
            "--build",
            "git --version",
            "--test",
            "git ls-files --error-unmatch hello.txt",
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("workflow: incident@1.0.0"), "{text}");
    let line = text
        .lines()
        .find(|l| l.starts_with("postmortem: "))
        .unwrap();
    let rel = line.trim_start_matches("postmortem: ").trim();
    assert!(
        rel.starts_with(".launchpad/postmortems/run-WI-0041-") && rel.ends_with(".md"),
        "{rel}"
    );
    let pm = std::fs::read_to_string(r.join(rel)).unwrap();
    assert!(pm.starts_with("# Postmortem: WI-0041 ("), "{pm}");
    assert_eq!(text.lines().last().unwrap().trim(), "VERIFIED lp/WI-0041");
}

#[test]
fn init_detects_commands_and_do_uses_them() {
    // A Rust repository on a branch that is not "main".
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "trunk"]);
    std::fs::write(
        r.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(r.join("src")).unwrap();
    std::fs::write(r.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let out = lp(&["init", "--repo", p(r)]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("wrote .launchpad/config.toml"));
    let cfg = std::fs::read_to_string(r.join(".launchpad/config.toml")).unwrap();
    for line in [
        "base = \"trunk\"",
        "build = \"cargo build --workspace\"",
        "test = \"cargo test --workspace\"",
        "lint = \"cargo clippy --workspace -- -D warnings\"",
    ] {
        assert!(cfg.lines().any(|l| l == line), "missing {line} in\n{cfg}");
    }
    let again = lp(&["init", "--repo", p(r)]);
    assert_eq!(again.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&again.stderr)
            .contains(".launchpad/config.toml already exists (use --force)")
    );
    assert!(lp(&["init", "--repo", p(r), "--force"]).status.success());

    // A Node repository: only the scripts that exist become commands.
    let n = tempfile::tempdir().unwrap();
    git(n.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(
        n.path().join("package.json"),
        r#"{"name": "x", "scripts": {"test": "jest", "lint": "eslint ."}}"#,
    )
    .unwrap();
    assert!(lp(&["init", "--repo", p(n.path())]).status.success());
    let cfg = std::fs::read_to_string(n.path().join(".launchpad/config.toml")).unwrap();
    assert!(cfg.lines().any(|l| l == "test = \"npm test\""), "{cfg}");
    assert!(cfg.lines().any(|l| l == "lint = \"npm run lint\""), "{cfg}");
    assert!(!cfg.lines().any(|l| l.starts_with("build = ")), "{cfg}");

    // `do` takes build, test and base from the config when no flag is given.
    let w = tempfile::tempdir().unwrap();
    let wr = w.path();
    git(wr, &["init", "-q", "-b", "main"]);
    std::fs::write(wr.join("README.md"), "demo\n").unwrap();
    std::fs::create_dir_all(wr.join(".launchpad")).unwrap();
    std::fs::write(wr.join(".launchpad/config.toml"), "base = \"main\"\nbuild = \"git --version\"\ntest = \"git ls-files --error-unmatch hello.txt\"\n").unwrap();
    git(wr, &["add", "-A"]);
    git(wr, &["commit", "-q", "-m", "base"]);
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    std::fs::write(
        &replies,
        serde_json::json!([
            {"text": DO_PLAN, "writes": []},
            {"text": "done", "writes": [["hello.txt", "hello\n"]]}
        ])
        .to_string(),
    )
    .unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "do",
            "--repo",
            p(wr),
            "--id",
            "WI-0051",
            "--title",
            "Add hello",
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(text.lines().last().unwrap().trim(), "VERIFIED lp/WI-0051");
}

#[test]
fn one_line_start_progress_and_result_card() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    std::fs::write(
        &replies,
        serde_json::json!([
            {"text": DO_PLAN, "writes": []},
            {"text": "done", "writes": [["hello.txt", "hello\n"]]}
        ])
        .to_string(),
    )
    .unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "do",
            "Add hello",
            "--repo",
            p(r),
            "--id",
            "WI-0061",
            "--build",
            "git --version",
            "--test",
            "git ls-files --error-unmatch hello.txt",
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "{text}{err}");
    // Progress goes to stderr, so stdout stays clean for scripts.
    assert!(err.contains("-> planned"), "{err}");
    assert!(
        err.contains("-> implement: attempt 1 with gemini-4-hydrogen-low"),
        "{err}"
    );
    assert!(err.contains("   passed"), "{err}");
    // The result card comes just before the final line.
    for line in [
        "outcome: verified",
        "branch: lp/WI-0061",
        "files: hello.txt",
        "tests added: none",
        "next: launchpad review WI-0061, then launchpad merge WI-0061",
    ] {
        assert!(
            text.lines().any(|l| l.trim() == line),
            "missing {line:?} in\n{text}"
        );
    }
    assert!(
        text.lines().any(|l| l.trim().starts_with("tokens: ")),
        "{text}"
    );
    assert_eq!(text.lines().last().unwrap().trim(), "VERIFIED lp/WI-0061");

    let out = lp(&["do", "--repo", p(r)]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("what should Launchpad do? try: launchpad do \"<task>\"")
    );
}

#[test]
fn verification_cache_is_bounded() {
    let run = |policy: &str, id: &str| -> bool {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        git(r, &["init", "-q", "-b", "main"]);
        std::fs::write(
            r.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(r.join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir_all(r.join(".launchpad")).unwrap();
        std::fs::write(
            r.join(".launchpad/config.toml"),
            format!("verify_cache = \"{policy}\"\n"),
        )
        .unwrap();
        git(r, &["add", "-A"]);
        git(r, &["commit", "-q", "-m", "base"]);
        std::fs::create_dir_all(r.join("target/verify/debug")).unwrap();
        std::fs::write(
            r.join("target/verify/debug/big.bin"),
            vec![0u8; 2 * 1024 * 1024],
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let replies = dir.path().join("r.json");
        std::fs::write(
            &replies,
            serde_json::json!([
                {"text": DO_PLAN, "writes": []},
                {"text": "done", "writes": [["hello.txt", "hello\n"]]}
            ])
            .to_string(),
        )
        .unwrap();
        let out = lp_scripted(
            &replies,
            &[
                "do",
                "Add hello",
                "--repo",
                p(r),
                "--id",
                id,
                "--build",
                "git --version",
                "--test",
                "git ls-files --error-unmatch hello.txt",
            ],
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        r.join("target/verify").exists()
    };
    assert!(
        !run("clean", "WI-0071"),
        "clean removes the cache after the run"
    );
    assert!(run("keep", "WI-0072"), "keep leaves it");
    assert!(!run("1", "WI-0073"), "a limit of 1 MB removes a 2 MB cache");
    assert!(
        run("100", "WI-0074"),
        "a limit of 100 MB keeps a 2 MB cache"
    );
}

#[test]
fn every_error_says_what_to_do_next() {
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    std::fs::write(
        &replies,
        serde_json::json!([
            {"text": DO_PLAN, "writes": []},
            {"text": "done", "writes": [["hello.txt", "hello\n"]]}
        ])
        .to_string(),
    )
    .unwrap();
    let next_line = |out: &Output| -> String {
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        err.lines()
            .find(|l| l.starts_with("next: "))
            .unwrap_or_else(|| panic!("no next line in\n{err}"))
            .to_string()
    };

    let plain = tempfile::tempdir().unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "do",
            "Add hello",
            "--repo",
            p(plain.path()),
            "--test",
            "git --version",
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        next_line(&out),
        "next: run Launchpad inside a git repository (git init), or pass --repo <path>"
    );

    let r = tempfile::tempdir().unwrap();
    git(r.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(r.path().join("README.md"), "x\n").unwrap();
    git(r.path(), &["add", "-A"]);
    git(r.path(), &["commit", "-q", "-m", "base"]);
    let out = lp_scripted(
        &replies,
        &[
            "do",
            "Add hello",
            "--repo",
            p(r.path()),
            "--workflow",
            "nope",
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        next_line(&out),
        "next: launchpad workflows (lists the workflows you can use)"
    );

    let out = lp(&["do", "Add hello", "--repo", p(r.path()), "--worker", "nope"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        next_line(&out),
        "next: choose --worker agy or --worker claude"
    );

    let out = lp_scripted(
        &replies,
        &[
            "do",
            "Add hello",
            "--repo",
            p(r.path()),
            "--base",
            "no-such-branch",
            "--test",
            "git --version",
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        next_line(&out),
        "next: pass --base <branch>, or set base in .launchpad/config.toml (launchpad init)"
    );
}

#[test]
fn skills_are_imported_by_understanding() {
    let r = tempfile::tempdir().unwrap();
    git(r.path(), &["init", "-q", "-b", "main"]);
    let skill = r.path().join("SKILL.md");
    std::fs::write(&skill, "# Surgical\n\n- Write a failing test first.\n- Touch only what you must.\n- Prefer simple code.\n").unwrap();
    let toml = "schema = 1\nname = \"surgical-tdd\"\ntitle = \"Surgical TDD\"\nversion = \"1.0.0\"\nprinciple = \"Failing test first; minimal diff.\"\nharness = \"strict\"\n\n[[stages]]\nid = \"red\"\ninstruction = \"Write a failing test.\"\nscope = \"tests\"\ncheck = \"tests_fail\"\n\n[[stages]]\nid = \"green\"\ninstruction = \"Make it pass. Prefer simple code.\"\nscope = \"code\"\ncheck = \"tests_pass\"\nmax_changed_lines = 40\n";
    let good = serde_json::json!({"workflow_toml": toml, "enforced": ["Write a failing test first", "Touch only what you must"], "advisory": ["Prefer simple code"]}).to_string();
    let bad = serde_json::json!({"workflow_toml": "schema = 1\nname = \"x\"", "enforced": [], "advisory": []}).to_string();
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    // The first answer is not a valid workflow; Launchpad asks once more and accepts the second.
    std::fs::write(
        &replies,
        serde_json::json!([{"text": bad, "writes": []}, {"text": good, "writes": []}]).to_string(),
    )
    .unwrap();
    let out = lp_scripted(
        &replies,
        &["workflows", "import", p(&skill), "--repo", p(r.path())],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("imported surgical-tdd -> .launchpad/workflows/surgical-tdd.toml"),
        "{text}"
    );
    assert!(
        text.contains("enforced: Write a failing test first"),
        "{text}"
    );
    assert!(text.contains("advice only: Prefer simple code"), "{text}");
    let saved =
        std::fs::read_to_string(r.path().join(".launchpad/workflows/surgical-tdd.toml")).unwrap();
    assert!(saved.contains("max_changed_lines = 40"), "{saved}");
    assert!(
        saved.contains("source = "),
        "the source skill is credited: {saved}"
    );
    // It is now an ordinary repository workflow.
    let listed =
        String::from_utf8_lossy(&lp(&["workflows", "--repo", p(r.path())]).stdout).to_string();
    assert!(
        listed
            .lines()
            .any(|l| l.starts_with("surgical-tdd 1.0.0 strict repo")),
        "{listed}"
    );
    // Importing again over an existing file needs --force.
    std::fs::write(
        &replies,
        serde_json::json!([{"text": good, "writes": []}]).to_string(),
    )
    .unwrap();
    let again = lp_scripted(
        &replies,
        &["workflows", "import", p(&skill), "--repo", p(r.path())],
    );
    assert_eq!(again.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&again.stderr).contains("already exists (use --force)"));
}

const SURGICAL: &str = "schema = 1\nname = \"surgical-tdd\"\ntitle = \"Surgical TDD\"\nversion = \"1.0.0\"\nprinciple = \"Failing test first; minimal diff.\"\nharness = \"strict\"\n\n[[stages]]\nid = \"red\"\ninstruction = \"Write a failing test.\"\nscope = \"tests\"\ncheck = \"tests_fail\"\n\n[[stages]]\nid = \"green\"\ninstruction = \"Make it pass. Prefer simple code.\"\nscope = \"code\"\ncheck = \"tests_pass\"\nmax_changed_lines = 40\n";
const SURGICAL_SENTENCE: &str = "Surgical TDD: red (tests that fail first), then green (until tests pass); strictly verified, changes kept under 40 lines.";

/// Scripted replies: `n` identical good import answers.
fn import_replies(dir: &Path, n: usize) -> std::path::PathBuf {
    let good =
        serde_json::json!({"workflow_toml": SURGICAL, "enforced": ["Test first"], "advisory": []})
            .to_string();
    let path = dir.join("replies.json");
    let all: Vec<_> = (0..n)
        .map(|_| serde_json::json!({"text": good, "writes": []}))
        .collect();
    std::fs::write(&path, serde_json::Value::from(all).to_string()).unwrap();
    path
}

fn surgical_count(text: &str) -> usize {
    text.lines()
        .filter(|l| l.trim() == "name = \"surgical-tdd\"")
        .count()
}

#[test]
fn import_dry_run_prints_the_workflow_without_saving() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("repo");
    std::fs::create_dir_all(&r).unwrap();
    let skill = d.path().join("SKILL.md");
    std::fs::write(&skill, "# Surgical\n\n- Test first.\n").unwrap();
    let out = lp_scripted(
        &import_replies(d.path(), 1),
        &[
            "workflows",
            "import",
            p(&skill),
            "--dry-run",
            "--repo",
            p(&r),
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(surgical_count(&text), 1, "{text}");
    assert!(text.contains(SURGICAL_SENTENCE), "{text}");
    assert!(!r.join(".launchpad/workflows").exists());
}

#[test]
fn import_of_a_directory_takes_every_skill_up_to_twenty() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("repo");
    std::fs::create_dir_all(&r).unwrap();
    let pack = d.path().join("pack");
    for (file, text) in [
        ("tools/tdd/SKILL.md", "# One\n"),
        ("skills/two.md", "# Two\n"),
        ("skills/deep/SKILL.md", "# Three\n"),
        ("README.md", "# Not a skill\n"),
        ("docs/notes.md", "# Not a skill\n"),
        ("skills/data.txt", "not markdown\n"),
    ] {
        let f = pack.join(file);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }
    let run = || {
        let out = lp_scripted(
            &import_replies(d.path(), 30),
            &[
                "workflows",
                "import",
                p(&pack),
                "--dry-run",
                "--repo",
                p(&r),
            ],
        );
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            out.status.success(),
            "{text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        surgical_count(&text)
    };
    assert_eq!(run(), 3);

    for i in 0..25 {
        std::fs::write(pack.join(format!("skills/s{i}.md")), "# Skill\n").unwrap();
    }
    assert_eq!(run(), 20);

    // A folder with no skills says so.
    let empty = d.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let out = lp_scripted(
        &import_replies(d.path(), 1),
        &["workflows", "import", p(&empty), "--repo", p(&r)],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no skills"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn import_of_a_directory_saves_the_workflows() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("repo");
    std::fs::create_dir_all(&r).unwrap();
    let pack = d.path().join("pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("SKILL.md"), "# One\n").unwrap();
    let out = lp_scripted(
        &import_replies(d.path(), 1),
        &["workflows", "import", p(&pack), "--repo", p(&r)],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(r.join(".launchpad/workflows/surgical-tdd.toml").exists());
}

#[test]
fn import_from_github_clones_shallowly() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("repo");
    std::fs::create_dir_all(&r).unwrap();
    // A local stand-in for https://github.com/acme/pack (git's url.insteadOf; no network).
    let work = d.path().join("work");
    for file in ["skills/a/SKILL.md", "skills/b/SKILL.md"] {
        let f = work.join(file);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "# Skill\n").unwrap();
    }
    git(&work, &["init", "-q", "-b", "main"]);
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "skills"]);
    let hub = d.path().join("hub");
    std::fs::create_dir_all(hub.join("acme")).unwrap();
    git(
        &work,
        &["clone", "-q", "--bare", ".", p(&hub.join("acme/pack.git"))],
    );
    let base = format!(
        "file:///{}/",
        p(&hub).replace('\\', "/").trim_start_matches('/')
    );
    let replies = import_replies(d.path(), 5);
    for (url, expected) in [
        ("https://github.com/acme/pack", 2),
        ("https://github.com/acme/pack/tree/main/skills/a", 1),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_launchpad"))
            .env("LAUNCHPAD_SCRIPTED_REPLIES", &replies)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", format!("url.{base}.insteadOf"))
            .env("GIT_CONFIG_VALUE_0", "https://github.com/")
            .args(["workflows", "import", url, "--dry-run", "--repo", p(&r)])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            out.status.success(),
            "{url}: {text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(surgical_count(&text), expected, "{url}: {text}");
    }
    assert!(!r.join(".launchpad/workflows").exists());
}

/// Stops the studio server when a test ends, passing or not.
struct Running(std::process::Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn studio_serves_the_page_and_allows_only_the_studio_side_effects() {
    use std::io::{BufRead, Read, Write};
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("repo");
    std::fs::create_dir_all(r.join(".launchpad/proposed/workflows")).unwrap();
    std::fs::write(
        r.join(".launchpad/proposed/workflows/offered.toml"),
        SURGICAL.replace("\"surgical-tdd\"", "\"offered\""),
    )
    .unwrap();
    let mut studio = Running(
        Command::new(env!("CARGO_BIN_EXE_launchpad"))
            .args(["studio", "--no-open"])
            .current_dir(&r)
            .env("LAUNCHPAD_SCRIPTED_REPLIES", import_replies(d.path(), 1))
            .env_remove("LAUNCHPAD_TOKEN")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    // As with `launchpad serve`, the address is announced on stderr. Keep the pipe open.
    let mut stderr = std::io::BufReader::new(studio.0.stderr.take().unwrap());
    let mut seen = String::new();
    let addr = loop {
        let mut line = String::new();
        let n = stderr.read_line(&mut line).unwrap();
        assert!(n > 0, "the studio did not start: {seen}");
        seen.push_str(&line);
        if let Some((_, rest)) = line.split_once("listening on http://") {
            break rest
                .split(|c: char| c == '/' || c.is_whitespace())
                .next()
                .unwrap()
                .to_string();
        }
    };
    let send = |method: &str, path: &str, body: &str| -> (u16, String) {
        let mut s = std::net::TcpStream::connect(&addr).unwrap();
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        let status = resp.split(' ').nth(1).unwrap().parse().unwrap();
        let body = resp.split_once("\r\n\r\n").unwrap().1.to_string();
        (status, body)
    };
    let op = |name: &str, input: serde_json::Value| -> (u16, serde_json::Value) {
        let (st, body) = send("POST", &format!("/v1/ops/{name}"), &input.to_string());
        (st, serde_json::from_str(&body).unwrap())
    };

    let (st, page) = send("GET", "/workflows", "");
    assert_eq!(st, 200);
    assert!(page.contains("What this edit changes"));

    // Import understands the skill and saves nothing.
    let (st, v) = op(
        "workflows.import",
        serde_json::json!({"text": "# Surgical\n", "source": "pasted"}),
    );
    assert_eq!(st, 200, "{v}");
    assert!(
        v["toml"]
            .as_str()
            .unwrap()
            .contains("name = \"surgical-tdd\""),
        "{v}"
    );
    assert_eq!(v["sentence"], SURGICAL_SENTENCE);
    assert!(v["warnings"].is_array(), "{v}");
    assert!(!r.join(".launchpad/workflows").exists());

    let (st, v) = op("workflows.save", serde_json::json!({"text": SURGICAL}));
    assert_eq!(st, 200, "{v}");
    assert!(r.join(".launchpad/workflows/surgical-tdd.toml").exists());
    let (st, v) = op("workflows.accept", serde_json::json!({"name": "offered"}));
    assert_eq!(st, 200, "{v}");
    assert!(r.join(".launchpad/workflows/offered.toml").exists());

    // Everything else with side effects stays refused.
    let (st, v) = op("work.do", serde_json::json!({"title": "x"}));
    assert_eq!(st, 403, "{v}");
    assert_eq!(v["error"]["kind"], "not_allowed");
}

#[test]
fn bench_replays_history_and_grades_with_held_back_tests() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(r.join("src")).unwrap();
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    std::fs::write(r.join("src/val.rs"), "1\n").unwrap();
    std::fs::write(
        r.join(".launchpad/config.toml"),
        "base = \"main\"\nbuild = \"git --version\"\ntest = \"git --version\"\n",
    )
    .unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "init"]);
    // The change to replay: src/val.rs becomes 2, and a new test states it.
    std::fs::create_dir_all(r.join("tests")).unwrap();
    std::fs::write(r.join("src/val.rs"), "2\n").unwrap();
    std::fs::write(r.join("tests/new.rs"), "2\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "feat: val becomes two"]);

    let out = lp(&["bench", "mine", "--repo", p(r)]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("saved 1 tasks"));

    let grade = "git diff --no-index --quiet tests/new.rs src/val.rs";
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    // Bare agent arm: one model call, no verification.
    std::fs::write(
        &replies,
        serde_json::json!([{"text": "done", "writes": [["src/val.rs", "2\n"]]}]).to_string(),
    )
    .unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "bench",
            "run",
            "--repo",
            p(r),
            "--arm",
            "bare",
            "--grade",
            grade,
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("bare: 1/1 resolved"), "{text}");

    // Launchpad arm: plan, implement, verify with the repository's own commands, then the same grading.
    let plan = r#"{"intent": {"goal": "val is two"}, "acceptance": [{"id": "AC-1", "text": "val is 2"}], "steps": [{"description": "edit", "files": ["src/val.rs"]}], "scope": ["src/"], "risk": "low", "questions": []}"#;
    std::fs::write(&replies, serde_json::json!([{"text": plan, "writes": []}, {"text": "wrong", "writes": [["src/val.rs", "3\n"]]}]).to_string()).unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "bench",
            "run",
            "--repo",
            p(r),
            "--arm",
            "launchpad",
            "--grade",
            grade,
            "--max-attempts",
            "1",
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("launchpad: 0/1 resolved"), "{text}");

    // The repository the tasks came from is never changed.
    assert_eq!(
        std::fs::read_to_string(r.join("src/val.rs"))
            .unwrap()
            .trim(),
        "2"
    );
    let results = std::fs::read_to_string(r.join(".launchpad/bench/results.jsonl")).unwrap();
    let rows: Vec<serde_json::Value> = results
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (
            rows[0]["arm"].as_str(),
            rows[0]["resolved"].as_bool(),
            rows[0]["valid"].as_bool()
        ),
        (Some("bare"), Some(true), Some(true))
    );
    assert_eq!(
        (rows[1]["arm"].as_str(), rows[1]["resolved"].as_bool()),
        (Some("launchpad"), Some(false))
    );
    assert_eq!(rows[0]["human_files"], serde_json::json!(["src/val.rs"]));
    assert_eq!(rows[0]["files_touched"], serde_json::json!(["src/val.rs"]));

    let rep = String::from_utf8_lossy(&lp(&["bench", "report", "--repo", p(r)]).stdout).to_string();
    assert!(
        rep.contains("| Arm | Tasks | Resolved | Mean tokens | Mean seconds | File overlap |"),
        "{rep}"
    );
    assert!(
        rep.lines()
            .any(|l| l.starts_with("| bare | 1 | 1 (100%) |")),
        "{rep}"
    );
    assert!(
        rep.lines()
            .any(|l| l.starts_with("| launchpad | 1 | 0 (0%) |")),
        "{rep}"
    );
}

#[test]
fn workflows_export_from_the_command_line() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("skills");
    let o = lp(&[
        "workflows",
        "export",
        "test-first",
        "--to",
        "claude-skill",
        "--out",
        p(&out),
        "--repo",
        p(d.path()),
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let skill = std::fs::read_to_string(out.join("test-first/SKILL.md")).unwrap();
    assert!(skill.starts_with("---\nname: test-first"));
    assert!(String::from_utf8_lossy(&o.stdout).contains("wrote "));
    let o = lp(&[
        "workflows",
        "export",
        "test-first",
        "--to",
        "agents-md",
        "--repo",
        p(d.path()),
    ]);
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("## Workflow: Test-first change"));
    assert_eq!(
        lp(&[
            "workflows",
            "export",
            "nope",
            "--to",
            "agents-md",
            "--repo",
            p(d.path())
        ])
        .status
        .code(),
        Some(2)
    );
}

#[test]
fn status_and_show_tell_the_same_story_as_the_view() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let none = String::from_utf8_lossy(&lp(&["status", "--repo", p(r)]).stdout).to_string();
    assert!(none.contains("No runs yet"), "{none}");
    assert!(none.contains("launchpad do \"<task>\""), "{none}");

    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    let script = serde_json::json!([
        {"text": DO_PLAN, "writes": []},
        {"text": "done", "writes": [["hello.txt", "hello\n"]]}
    ]);
    std::fs::write(&replies, script.to_string()).unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "do",
            "Add hello",
            "--repo",
            p(r),
            "--id",
            "WI-0081",
            "--build",
            "git --version",
            "--test",
            "git ls-files --error-unmatch hello.txt",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let st = String::from_utf8_lossy(&lp(&["status", "--repo", p(r)]).stdout).to_string();
    let line = st
        .lines()
        .find(|l| l.contains("WI-0081"))
        .unwrap_or_else(|| panic!("{st}"));
    assert!(
        line.contains("verified") && line.contains("Add hello") && line.contains("change@1.0.0"),
        "{line}"
    );

    let show =
        String::from_utf8_lossy(&lp(&["show", "WI-0081", "--repo", p(r)]).stdout).to_string();
    for part in [
        "WI-0081  verified",
        "Add hello",
        "Goal: add hello",
        "AC-1",
        "Proof",
        "proven",
        "not checked",
        "next: launchpad review WI-0081, then launchpad merge WI-0081",
    ] {
        assert!(show.contains(part), "missing {part:?} in\n{show}");
    }
    let j = json(&lp(&["show", "WI-0081", "--repo", p(r), "--json"]));
    assert_eq!(j["state"], "verified");
    let o = lp(&["show", "WI-9999", "--repo", p(r)]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn workflows_can_be_authored_linted_and_tried() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);

    let out = lp(&[
        "workflows",
        "new",
        "my-flow",
        "--from",
        "test-first",
        "--repo",
        p(r),
    ]);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(r.join(".launchpad/workflows/my-flow.toml").exists());
    assert!(
        text.contains("next: edit .launchpad/workflows/my-flow.toml"),
        "{text}"
    );
    let again = lp(&["workflows", "new", "my-flow", "--repo", p(r)]);
    assert_eq!(again.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&again.stderr).contains("already exists"));

    let lint_ok = lp(&["workflows", "lint", "my-flow", "--repo", p(r)]);
    let lt = String::from_utf8_lossy(&lint_ok.stdout).to_string();
    assert!(lint_ok.status.success(), "{lt}");
    assert!(lt.contains("ok: my-flow 0.1.0"), "{lt}");

    std::fs::write(r.join("broken.toml"), "schema = 1\nname = \"x\"\n").unwrap();
    let bad = lp(&["workflows", "lint", "broken.toml", "--repo", p(r)]);
    assert_eq!(bad.status.code(), Some(2));

    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    std::fs::write(
        &replies,
        serde_json::json!([{"text": DO_PLAN, "writes": []}]).to_string(),
    )
    .unwrap();
    let tried = lp_scripted(
        &replies,
        &["workflows", "try", "my-flow", "Add hello", "--repo", p(r)],
    );
    let tt = String::from_utf8_lossy(&tried.stdout).to_string();
    assert!(
        tried.status.success(),
        "{tt}{}",
        String::from_utf8_lossy(&tried.stderr)
    );
    assert!(tt.contains("Goal: add hello"), "{tt}");
    assert!(tt.contains("stage 1 "), "{tt}");
    assert!(tt.contains("tests_fail"), "{tt}");
    assert!(tt.contains("nothing was changed"), "{tt}");
    assert!(!r.join("hello.txt").exists());
}

#[test]
fn the_workflow_is_chosen_automatically_unless_the_repo_says_otherwise() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    let script = serde_json::json!([{"text": DO_PLAN, "writes": []}]);
    std::fs::write(&replies, script.to_string()).unwrap();

    let auto = lp_scripted(
        &replies,
        &["do", "Add hello", "--repo", p(r), "--plan-only"],
    );
    let a =
        String::from_utf8_lossy(&auto.stdout).to_string() + &String::from_utf8_lossy(&auto.stderr);
    assert!(a.contains("workflow: auto -> change"), "{a}");

    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    std::fs::write(r.join(".launchpad/config.toml"), "workflow = \"change\"\n").unwrap();
    let fixed = lp_scripted(
        &replies,
        &["do", "Add hello", "--repo", p(r), "--plan-only"],
    );
    let f = String::from_utf8_lossy(&fixed.stdout).to_string()
        + &String::from_utf8_lossy(&fixed.stderr);
    assert!(fixed.status.success(), "{f}");
    assert!(!f.contains("workflow: auto"), "{f}");
}

fn verified_run(r: &Path, id: &str) {
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    let script = serde_json::json!([
        {"text": DO_PLAN, "writes": []},
        {"text": "done", "writes": [["hello.txt", "hello\n"]]}
    ]);
    std::fs::write(&replies, script.to_string()).unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "do",
            "Add hello",
            "--repo",
            p(r),
            "--id",
            id,
            "--workflow",
            "change",
            "--build",
            "git --version",
            "--test",
            "git ls-files --error-unmatch hello.txt",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_verified_change_is_reviewed_and_merged_from_launchpad() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    verified_run(r, "WI-0082");

    let review = lp(&["review", "WI-0082", "--repo", p(r)]);
    let rv = String::from_utf8_lossy(&review.stdout).to_string();
    assert!(review.status.success(), "{rv}");
    assert!(rv.contains("WI-0082  verified"), "{rv}");
    assert!(rv.contains("hello.txt"), "{rv}");
    assert!(rv.contains("next: launchpad merge WI-0082"), "{rv}");

    std::fs::write(r.join("README.md"), "dirty\n").unwrap();
    let dirty = lp(&["merge", "WI-0082", "--repo", p(r)]);
    assert_eq!(dirty.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&dirty.stderr).contains("uncommitted changes"));
    git(r, &["checkout", "--", "README.md"]);

    let merged = lp(&["merge", "WI-0082", "--repo", p(r)]);
    let m = String::from_utf8_lossy(&merged.stdout).to_string();
    assert!(
        merged.status.success(),
        "{m}{}",
        String::from_utf8_lossy(&merged.stderr)
    );
    assert!(m.contains("merged lp/WI-0082 into main"), "{m}");
    assert!(r.join("hello.txt").exists());

    let st = String::from_utf8_lossy(&lp(&["status", "--repo", p(r)]).stdout).to_string();
    let line = st
        .lines()
        .find(|l| l.contains("WI-0082"))
        .unwrap_or_else(|| panic!("{st}"));
    assert!(line.contains("merged"), "{line}");
    let again = lp(&["merge", "WI-0082", "--repo", p(r)]);
    assert_eq!(again.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&again.stderr).contains("already merged"));
    assert_eq!(
        lp(&["merge", "WI-9999", "--repo", p(r)]).status.code(),
        Some(2)
    );
}

#[test]
fn a_run_shows_its_expected_cost_before_it_starts() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    std::fs::write(
        &replies,
        serde_json::json!([{"text": DO_PLAN, "writes": []}]).to_string(),
    )
    .unwrap();
    let plan = |r: &Path| {
        let o = lp_scripted(
            &replies,
            &[
                "do",
                "Add hello",
                "--repo",
                p(r),
                "--workflow",
                "change",
                "--plan-only",
            ],
        );
        String::from_utf8_lossy(&o.stderr).to_string()
    };
    let first = plan(r);
    assert!(
        first.contains("estimate: no history yet for feature work with change"),
        "{first}"
    );

    verified_run(r, "WI-0083");
    git(r, &["switch", "-q", "main"]);
    verified_run(r, "WI-0084");
    let later = plan(r);
    let line = later
        .lines()
        .find(|l| l.starts_with("estimate: ~"))
        .unwrap_or_else(|| panic!("{later}"));
    assert!(
        line.contains(" tokens from 2 runs of feature work with change"),
        "{line}"
    );
    let n: u64 = line["estimate: ~".len()..]
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(n > 0, "{line}");
}

#[test]
fn a_detached_run_keeps_going_and_says_when_it_is_done() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let marks = tempfile::tempdir().unwrap();
    let m = marks.path().to_string_lossy().replace('\\', "/");
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    std::fs::write(
        r.join(".launchpad/config.toml"),
        format!("notify = \"git init -q {m}/{{id}}-{{outcome}}\"\n"),
    )
    .unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "config"]);

    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    let script = serde_json::json!([
        {"text": DO_PLAN, "writes": []},
        {"text": "done", "writes": [["hello.txt", "hello\n"]]}
    ]);
    std::fs::write(&replies, script.to_string()).unwrap();
    let started = std::time::Instant::now();
    let out = lp_scripted(
        &replies,
        &[
            "do",
            "Add hello",
            "--repo",
            p(r),
            "--id",
            "WI-0086",
            "--workflow",
            "change",
            "--build",
            "git --version",
            "--test",
            "git ls-files --error-unmatch hello.txt",
            "--detach",
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("started WI-0086 in the background"), "{text}");
    assert!(text.contains("next: launchpad show WI-0086"), "{text}");
    // On Windows a child inherits the caller's pipe handles, so a caller that reads our output
    // through a pipe waits for the run; in a terminal `--detach` returns at once.
    #[cfg(not(windows))]
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    let _ = started;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        let shown = lp(&["show", "WI-0086", "--repo", p(r), "--json"]);
        if shown.status.success() {
            let j: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
            if j["state"] == "verified" {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "detached run did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !marks.path().join("WI-0086-verified").exists() {
        assert!(std::time::Instant::now() < deadline, "no notification");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[test]
fn a_written_contract_skips_planning_and_the_card_shows_where_time_went() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    // no planning reply: the first model call is the implementation
    let script = serde_json::json!([{"text": "done", "writes": [["hello.txt", "hello\n"]]}]);
    std::fs::write(&replies, script.to_string()).unwrap();
    let out = lp_scripted(
        &replies,
        &[
            "do",
            "Add hello",
            "--repo",
            p(r),
            "--id",
            "WI-0087",
            "--workflow",
            "change",
            "--description",
            "1. hello.txt exists and says hello",
            "--no-plan",
            "--build",
            "git --version",
            "--test",
            "git ls-files --error-unmatch hello.txt",
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "{text}{err}");
    assert!(
        err.contains("-> planned (from the description, no model call)"),
        "{err}"
    );
    assert!(text.lines().any(|l| l.trim() == "Add hello"), "{text}");
    assert!(
        text.contains("- AC-1: hello.txt exists and says hello"),
        "{text}"
    );
    let time = text
        .lines()
        .find(|l| l.starts_with("time: "))
        .unwrap_or_else(|| panic!("{text}"));
    for part in ["plan ", "implement ", "verify ", "total "] {
        assert!(time.contains(part), "{time}");
    }
}

#[test]
fn bench_validate_keeps_only_discriminating_tasks() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(r.join("src")).unwrap();
    std::fs::create_dir_all(r.join("tests")).unwrap();
    std::fs::write(r.join("src/lib.rs"), "one\n").unwrap();
    std::fs::write(r.join("tests/it.rs"), "a\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "init"]);
    std::fs::write(r.join("src/lib.rs"), "one\nMAGIC\n").unwrap();
    std::fs::write(r.join("tests/it.rs"), "a\nb\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "feat: add magic"]);
    std::fs::write(r.join("src/lib.rs"), "one\nMAGIC\ntwo\n").unwrap();
    std::fs::write(r.join("tests/it.rs"), "a\nb\nc\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "feat: add two"]);
    assert!(lp(&["bench", "mine", "--repo", p(r)]).status.success());

    let out = lp(&[
        "bench",
        "validate",
        "--repo",
        p(r),
        "--grade",
        "git grep -q MAGIC -- src",
    ]);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("valid   ") && text.contains("feat: add magic"),
        "{text}"
    );
    assert!(
        text.contains("tests already pass before the change"),
        "{text}"
    );
    assert!(text.contains("kept 1 of 2 tasks"), "{text}");
    let kept = std::fs::read_to_string(r.join(".launchpad/bench/tasks.jsonl")).unwrap();
    assert_eq!(kept.lines().count(), 1);
    let all = std::fs::read_to_string(r.join(".launchpad/bench/tasks.all.jsonl")).unwrap();
    assert_eq!(all.lines().count(), 2);
    assert!(
        git_out(r, &["worktree", "list"]).lines().count() == 1,
        "workspaces cleaned up"
    );
}

fn git_out(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn ui_repo_run(id: &str, envs: &[(&str, &str)]) -> (tempfile::TempDir, Output) {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let rd = tempfile::tempdir().unwrap();
    let rep = rd.path().join("r.json");
    std::fs::write(
        &rep,
        serde_json::json!([
            {"text": DO_PLAN, "writes": []},
            {"text": "done", "writes": [["hello.txt", "hello\n"]]}
        ])
        .to_string(),
    )
    .unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_launchpad"));
    c.env("LAUNCHPAD_SCRIPTED_REPLIES", &rep)
        .env_remove("NO_COLOR")
        .env_remove("LAUNCHPAD_COLOR")
        .env_remove("LAUNCHPAD_ASCII");
    for (k, v) in envs {
        c.env(k, v);
    }
    let out = c
        .args([
            "do",
            "Add hello",
            "--repo",
            p(r),
            "--id",
            id,
            "--build",
            "git --version",
            "--test",
            "git ls-files --error-unmatch hello.txt",
        ])
        .output()
        .unwrap();
    (d, out)
}

#[test]
fn ui_color_always_styles_do_progress_and_card() {
    let (_d, out) = ui_repo_run("WI-0831", &[("LAUNCHPAD_COLOR", "always")]);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "{text}{err}");
    assert!(text.contains("\x1b["), "{text}");
    for c in ["╭", "╮", "│", "╰", "╯"] {
        assert!(text.contains(c), "missing {c} in\n{text}");
    }
    assert!(err.contains("\x1b["), "{err}");
    assert!(err.contains("◆ launchpad"), "{err}");
    assert!(err.contains("WI-0831"), "{err}");
    assert!(err.contains("\x1b[38;2;185;166;255m"), "{err}");
}

#[test]
fn ui_color_unset_keeps_plain_output() {
    let (_d, out) = ui_repo_run("WI-0832", &[]);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "{text}{err}");
    assert!(!text.contains("\x1b["), "{text}");
    assert!(!err.contains("\x1b["), "{err}");
    assert!(!text.contains('╭'), "{text}");
    assert!(err.contains("-> planned"), "{err}");
}

#[test]
fn ui_color_never_overrides_and_ascii_symbols() {
    let (_d, out) = ui_repo_run("WI-0833", &[("LAUNCHPAD_COLOR", "never")]);
    assert!(!String::from_utf8_lossy(&out.stdout).contains("\x1b["));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("\x1b["));
    let (_d, out) = ui_repo_run(
        "WI-0834",
        &[("LAUNCHPAD_COLOR", "always"), ("LAUNCHPAD_ASCII", "1")],
    );
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(err.contains("\x1b["), "{err}");
    assert!(
        !err.contains('✓') && !err.contains('◆') && !err.contains('›'),
        "{err}"
    );
}

#[test]
fn ui_16_colour_fallback_without_truecolor() {
    let (_d, out) = ui_repo_run(
        "WI-0835",
        &[("LAUNCHPAD_COLOR", "always"), ("COLORTERM", "")],
    );
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(err.contains("\x1b["), "{err}");
    assert!(!err.contains("38;2;"), "{err}");
}

#[test]
fn ui_status_and_show_are_styled_with_color_always() {
    let (d, out) = ui_repo_run("WI-0836", &[]);
    assert!(out.status.success());
    let r = d.path();
    let run = |args: &[&str], color: bool| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_launchpad"));
        c.env_remove("NO_COLOR").env_remove("LAUNCHPAD_COLOR");
        if color {
            c.env("LAUNCHPAD_COLOR", "always");
        }
        String::from_utf8_lossy(&c.args(args).output().unwrap().stdout).to_string()
    };
    let st = run(&["status", "--repo", p(r)], true);
    assert!(st.contains("\x1b["), "{st}");
    assert!(st.contains("WI-0836"), "{st}");
    assert!(st.contains('─'), "header rule missing: {st}");
    let plain = run(&["status", "--repo", p(r)], false);
    assert!(!plain.contains("\x1b["), "{plain}");
    let show = run(&["show", "WI-0836", "--repo", p(r)], true);
    assert!(show.contains("\x1b[38;2;185;166;255m"), "{show}");
    assert!(show.contains('✓') || show.contains('○'), "{show}");
}

#[test]
fn ui_workflows_show_draws_a_pipeline_and_errors_are_styled() {
    let o = Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .env("LAUNCHPAD_COLOR", "always")
        .args(["workflows", "--show", "change"])
        .output()
        .unwrap();
    let t = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(t.contains("\x1b["), "{t}");
    assert!(t.contains("●─"), "{t}");
    let not_git = tempfile::tempdir().unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .env("LAUNCHPAD_COLOR", "always")
        .args(["do", "something", "--repo", p(not_git.path())])
        .output()
        .unwrap();
    let e = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(e.contains("\x1b[38;2;255;122;122m"), "{e}");
    assert!(e.contains("✗ error:"), "{e}");
    assert!(e.contains("\x1b[38;2;232;196;104m"), "{e}");
}
/// `launchpad connect <args>` with a throwaway home directory, so nothing real is ever touched.
fn connect(home: &Path, args: &[&str]) -> Output {
    let mut all = vec!["connect"];
    all.extend(args);
    Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .env("HOME", home)
        .env("USERPROFILE", home)
        .args(all)
        .output()
        .unwrap()
}

fn same_path(a: &str, b: &Path) -> bool {
    let a = Path::new(a);
    a.is_absolute() && a.canonicalize().unwrap() == b.canonicalize().unwrap()
}

/// The server entry runs this executable as `mcp --root <repo>`, with absolute paths.
fn assert_launchpad_command(command: &str, args: &[serde_json::Value], repo: &Path) {
    assert!(
        same_path(command, Path::new(env!("CARGO_BIN_EXE_launchpad"))),
        "{command}"
    );
    assert_eq!(args[0], "mcp", "{args:?}");
    assert_eq!(args[1], "--root", "{args:?}");
    assert!(same_path(args[2].as_str().unwrap(), repo), "{args:?}");
}

fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn file_count(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().count()
}

#[test]
fn connect_prints_the_entry_where_it_goes_and_the_prompt() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for (tool, expected) in [
        (
            "claude-code",
            vec!["claude mcp add launchpad -- ", ".mcp.json"],
        ),
        ("antigravity", vec!["mcpServers", "mcp_config.json"]),
        ("opencode", vec!["opencode.json", "\"mcp\""]),
        ("cursor", vec![".cursor/mcp.json", "mcpServers"]),
        (
            "codex",
            vec!["[mcp_servers.launchpad]", ".codex/config.toml"],
        ),
        ("vscode", vec![".vscode/mcp.json", "\"servers\""]),
    ] {
        let out = connect(home.path(), &[tool, "--repo", p(d.path())]);
        let raw = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            out.status.success(),
            "{tool}: {raw}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Paths read the same whatever the separator or its JSON escaping.
        let text = raw.replace("\\\\", "/").replace('\\', "/");
        for want in expected {
            assert!(text.contains(want), "{tool} should say {want}: {text}");
        }
        let exe = env!("CARGO_BIN_EXE_launchpad").replace('\\', "/");
        assert!(text.contains(&exe), "{tool}: {text}");
        assert!(text.contains("--root"), "{tool}: {text}");
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            words.contains(
                "Use the launchpad MCP tools: call work.begin, edit files in the returned workdir, call work.check after each stage until done."
            ),
            "{tool}: {text}"
        );
    }
    // Without --write nothing is written anywhere.
    assert_eq!(file_count(d.path()), 0);
    assert_eq!(file_count(home.path()), 0);

    let out = connect(home.path(), &["notepad", "--repo", p(d.path())]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn connect_write_merges_into_the_repos_own_config() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let home = tempfile::tempdir().unwrap();
    let write = |tool: &str| {
        let out = connect(home.path(), &[tool, "--repo", p(r), "--write"]);
        assert!(
            out.status.success(),
            "{tool}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    };

    // New files, including the folder they live in.
    write("claude-code");
    let v = read_json(&r.join(".mcp.json"));
    let entry = &v["mcpServers"]["launchpad"];
    assert_launchpad_command(
        entry["command"].as_str().unwrap(),
        entry["args"].as_array().unwrap(),
        r,
    );

    // Existing files keep every other server and setting; a second write changes nothing.
    std::fs::create_dir_all(r.join(".cursor")).unwrap();
    std::fs::write(
        r.join(".cursor/mcp.json"),
        r#"{"mcpServers": {"other": {"command": "other", "args": ["x"]}}, "extra": 1}"#,
    )
    .unwrap();
    write("cursor");
    let once = std::fs::read_to_string(r.join(".cursor/mcp.json")).unwrap();
    write("cursor");
    assert_eq!(
        std::fs::read_to_string(r.join(".cursor/mcp.json")).unwrap(),
        once
    );
    let v = read_json(&r.join(".cursor/mcp.json"));
    assert_eq!(v["extra"], 1);
    assert_eq!(
        v["mcpServers"]["other"],
        serde_json::json!({"command": "other", "args": ["x"]})
    );
    let entry = &v["mcpServers"]["launchpad"];
    assert_launchpad_command(
        entry["command"].as_str().unwrap(),
        entry["args"].as_array().unwrap(),
        r,
    );

    // VS Code keeps its servers under `servers`.
    std::fs::create_dir_all(r.join(".vscode")).unwrap();
    std::fs::write(
        r.join(".vscode/mcp.json"),
        r#"{"servers": {"other": {"command": "other"}}, "inputs": []}"#,
    )
    .unwrap();
    write("vscode");
    let v = read_json(&r.join(".vscode/mcp.json"));
    assert_eq!(v["servers"]["other"]["command"], "other");
    assert_eq!(v["inputs"], serde_json::json!([]));
    let entry = &v["servers"]["launchpad"];
    assert_launchpad_command(
        entry["command"].as_str().unwrap(),
        entry["args"].as_array().unwrap(),
        r,
    );

    // OpenCode: `mcp` section, with the program and its arguments in one `command` array.
    std::fs::write(
        r.join("opencode.json"),
        r#"{"theme": "dark", "mcp": {"other": {"type": "remote", "url": "https://example.com"}}}"#,
    )
    .unwrap();
    write("opencode");
    let v = read_json(&r.join("opencode.json"));
    assert_eq!(v["theme"], "dark");
    assert_eq!(v["mcp"]["other"]["url"], "https://example.com");
    let entry = &v["mcp"]["launchpad"];
    assert_eq!(entry["type"], "local");
    let command = entry["command"].as_array().unwrap();
    assert_launchpad_command(command[0].as_str().unwrap(), &command[1..], r);

    assert_eq!(file_count(home.path()), 0);
}

#[test]
fn connect_write_never_damages_a_config_it_cannot_read() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let home = tempfile::tempdir().unwrap();
    for bad in ["{ not json", "[1, 2]", r#"{"mcpServers": "oops"}"#] {
        std::fs::write(r.join(".mcp.json"), bad).unwrap();
        let out = connect(home.path(), &["claude-code", "--repo", p(r), "--write"]);
        assert_eq!(out.status.code(), Some(2), "{bad}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(".mcp.json"),
            "{bad}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(r.join(".mcp.json")).unwrap(),
            bad,
            "left as it was"
        );
    }
}

#[test]
fn connect_write_never_writes_in_the_home_directory() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for (tool, snippet) in [
        ("codex", "[mcp_servers.launchpad]"),
        ("antigravity", "mcpServers"),
    ] {
        let out = connect(home.path(), &[tool, "--repo", p(d.path()), "--write"]);
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            out.status.success(),
            "{tool}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains(snippet), "{tool}: {text}");
    }
    assert_eq!(file_count(home.path()), 0);
    assert_eq!(file_count(d.path()), 0);
}

#[test]
fn the_readme_explains_using_launchpad_from_your_agent() {
    let readme = include_str!("../../../README.md");
    let section = readme
        .split_once("Use Launchpad from your agent")
        .expect("README section `Use Launchpad from your agent`")
        .1;
    for want in [
        "work.begin",
        "work.check",
        "work.status",
        "work.abandon",
        "launchpad connect",
        "--write",
        "launchpad approve",
    ] {
        assert!(section.contains(want), "README should mention {want}");
    }
}
