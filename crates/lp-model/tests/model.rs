#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_model::*;
use serde_json::json;

const AGY: &str = r#"{"conversation_id":"55aa","status":"SUCCESS","response":"{\"answer\": \"pong\"}\n","duration_seconds":2.56,"num_turns":1,"usage":{"input_tokens":16765,"output_tokens":49,"thinking_tokens":43,"cache_read_tokens":0,"total_tokens":16814}}"#;

fn req(mode: Mode) -> ModelRequest {
    ModelRequest {
        stage: Stage::Plan,
        model: "gemini-4-hydrogen-low".into(),
        prompt: "Say \"hi\" & {go}".into(),
        mode,
        workdir: None,
        timeout_s: 90,
    }
}

#[test]
fn parses_real_agy_output() {
    let r = parse_agy_output(AGY, "gemini-4-hydrogen-low").unwrap();
    assert_eq!(r.status, "SUCCESS");
    assert_eq!(r.text, "{\"answer\": \"pong\"}\n");
    assert_eq!(
        r.usage,
        Usage {
            input_tokens: 16765,
            output_tokens: 49,
            thinking_tokens: 43,
            cache_read_tokens: 0
        }
    );
    assert!(r.denied_actions.is_empty());
    assert_eq!(
        (r.provider.as_str(), r.model.as_str()),
        ("agy", "gemini-4-hydrogen-low")
    );

    let noisy = format!(
        "Loading...\r\n{}",
        AGY.replace("}}", "},\"denied_actions\":[\"run_command: cargo test\"]}")
    );
    let r = parse_agy_output(&noisy, "m").unwrap();
    assert_eq!(r.denied_actions, vec!["run_command: cargo test"]);

    assert!(matches!(
        parse_agy_output("not json", "m"),
        Err(ModelError::Provider(_))
    ));
    assert!(matches!(
        parse_agy_output(r#"{"status":"SUCCESS"}"#, "m"),
        Err(ModelError::Provider(_))
    ));
    let minimal = parse_agy_output(r#"{"status":"ERROR","response":""}"#, "m").unwrap();
    assert_eq!(minimal.usage, Usage::default());
}

#[test]
fn extracts_json_from_model_text() {
    assert_eq!(
        extract_json("Here you go:\n```json\n{\"a\": 1}\n```\nthanks"),
        Some(json!({"a": 1}))
    );
    assert_eq!(
        extract_json("plan: {\"s\": \"a } brace\", \"n\": {\"x\": [1, 2]}} trailing }"),
        Some(json!({"s": "a } brace", "n": {"x": [1, 2]}}))
    );
    assert_eq!(
        extract_json("escaped: {\"q\": \"say \\\"}\\\" ok\"}"),
        Some(json!({"q": "say \"}\" ok"}))
    );
    assert_eq!(
        extract_json("{not json} then {\"ok\": true}"),
        Some(json!({"ok": true}))
    );
    assert_eq!(extract_json("no object here"), None);
}

#[test]
fn agy_arguments() {
    let a = AgyGateway::args(&req(Mode::ReadOnly));
    assert_eq!(
        a,
        vec![
            "-p",
            "Say \"hi\" & {go}",
            "--mode",
            "plan",
            "--model",
            "gemini-4-hydrogen-low",
            "--output-format",
            "json",
            "--print-timeout",
            "90s"
        ]
    );
    assert_eq!(AgyGateway::args(&req(Mode::Edit))[3], "accept-edits");
}

#[test]
fn agy_edit_needs_workdir_and_missing_program_is_spawn_error() {
    let g = AgyGateway {
        program: "agy".into(),
    };
    assert!(matches!(
        g.complete(&req(Mode::Edit)),
        Err(ModelError::NoWorkdir)
    ));
    let missing = AgyGateway {
        program: "definitely-not-a-real-program-xyz".into(),
    };
    assert!(matches!(
        missing.complete(&req(Mode::ReadOnly)),
        Err(ModelError::Spawn(_))
    ));
}

#[test]
fn routing() {
    let r = Router {
        plan: "p".into(),
        implement: vec!["cheap".into(), "strong".into()],
        review: "rev".into(),
    };
    assert_eq!(r.model_for(Stage::Plan, 5), "p");
    assert_eq!(r.model_for(Stage::Implement, 0), "cheap");
    assert_eq!(r.model_for(Stage::Implement, 1), "strong");
    assert_eq!(r.model_for(Stage::Implement, 9), "strong");
    assert_eq!(r.model_for(Stage::Review, 0), "rev");
    let empty = Router {
        plan: "p".into(),
        implement: vec![],
        review: "rev".into(),
    };
    assert_eq!(empty.model_for(Stage::Implement, 0), "p");
}

#[test]
fn scripted_gateway_replies_records_and_writes() {
    let d = tempfile::tempdir().unwrap();
    let g = ScriptedGateway::new(vec![
        ScriptedReply {
            text: "first".into(),
            writes: vec![],
        },
        ScriptedReply {
            text: "edited".into(),
            writes: vec![("src/new/file.rs".into(), "fn x() {}\n".into())],
        },
    ]);
    let r1 = g.complete(&req(Mode::ReadOnly)).unwrap();
    assert_eq!(
        (r1.text.as_str(), r1.status.as_str(), r1.provider.as_str()),
        ("first", "SUCCESS", "scripted")
    );
    assert_eq!(r1.usage.input_tokens, "Say \"hi\" & {go}".len() as u64);
    assert_eq!(r1.usage.output_tokens, 5);

    let mut e = req(Mode::Edit);
    e.workdir = Some(d.path().to_path_buf());
    g.complete(&e).unwrap();
    assert_eq!(
        std::fs::read_to_string(d.path().join("src/new/file.rs")).unwrap(),
        "fn x() {}\n"
    );
    assert!(matches!(
        g.complete(&req(Mode::ReadOnly)),
        Err(ModelError::Exhausted)
    ));
    assert_eq!(g.calls().len(), 3);
    assert_eq!(g.calls()[1].mode, Mode::Edit);
}

#[test]
fn agy_denied_actions_may_be_objects() {
    let out = r#"{"conversation_id":"c","status":"SUCCESS","response":"ok","usage":{"total_tokens":5},"denied_actions":["run_command",{"tool":"write_file","path":"src/x.rs"}]}"#;
    let r = parse_agy_output(out, "m").unwrap();
    assert_eq!(r.text, "ok");
    assert_eq!(r.denied_actions.len(), 2);
    assert_eq!(r.denied_actions[0], "run_command");
    assert!(r.denied_actions[1].contains("write_file"));
    let err = parse_agy_output(r#"{"status": 1, "response": "x"}"#, "m").unwrap_err();
    assert!(err.to_string().contains(r#"{"status": 1"#), "{err}");
}

#[test]
fn claude_code_is_a_worker_too() {
    let a = ClaudeCodeGateway::args(&req(Mode::ReadOnly));
    assert_eq!(a[0], "-p");
    let pos = |flag: &str| a.iter().position(|x| x == flag).unwrap();
    assert_eq!(a[pos("--output-format") + 1], "json");
    assert_eq!(a[pos("--permission-mode") + 1], "plan");
    assert_eq!(a[pos("--model") + 1], req(Mode::ReadOnly).model);
    let e = ClaudeCodeGateway::args(&req(Mode::Edit));
    assert_eq!(
        e[e.iter().position(|x| x == "--permission-mode").unwrap() + 1],
        "acceptEdits"
    );

    let out = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s","total_cost_usd":0.01,"usage":{"input_tokens":120,"output_tokens":30,"cache_read_input_tokens":500},"permission_denials":[{"tool_name":"Bash","tool_input":{"command":"cargo test"}}]}"#;
    let r = parse_claude_output(out, "sonnet").unwrap();
    assert_eq!(r.text, "done");
    assert_eq!(r.status, "SUCCESS");
    assert_eq!(r.provider, "claude-code");
    assert_eq!(r.model, "sonnet");
    assert_eq!((r.usage.input_tokens, r.usage.output_tokens), (120, 30));
    assert_eq!(r.usage.cache_read_tokens, 500);
    assert_eq!(r.denied_actions.len(), 1);
    assert!(r.denied_actions[0].contains("Bash"));
    let err = parse_claude_output(
        r#"{"type":"result","subtype":"error_max_turns","is_error":true,"result":""}"#,
        "m",
    )
    .unwrap();
    assert_eq!(err.status, "ERROR: error_max_turns");
    assert!(parse_claude_output("no json here", "m").is_err());

    assert_eq!(gateway_for("agy").unwrap().name(), "agy");
    assert_eq!(gateway_for("claude").unwrap().name(), "claude-code");
    assert!(gateway_for("nope").is_err());
}
