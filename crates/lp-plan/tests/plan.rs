#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_model::{Mode, Router, ScriptedGateway, ScriptedReply, Stage};
use lp_plan::*;

fn request() -> WorkRequest {
    WorkRequest {
        id: "WI-0007".into(),
        title: "Add a version command".into(),
        description: "Print the crate version with `launchpad version`.".into(),
    }
}

fn router() -> Router {
    Router {
        plan: "planner".into(),
        implement: vec!["cheap".into()],
        review: "rev".into(),
    }
}

fn reply(text: &str) -> ScriptedReply {
    ScriptedReply {
        text: text.into(),
        writes: vec![],
    }
}

const GOOD: &str = r#"Sure.
```json
{"intent": {"goal": "Let users print the version", "evidence": ["title says version"], "uncertainty": null},
 "acceptance": [{"id": "AC-1", "text": "launchpad version prints 0.0.0"}, {"id": "AC-2", "text": "exit code 0"}],
 "steps": [{"description": "Add Version subcommand", "files": ["crates/lp-cli/src/main.rs"]}],
 "scope": ["crates/lp-cli/", "*.md"],
 "risk": "low",
 "questions": []}
```"#;

#[test]
fn prompt_has_required_parts_in_order() {
    let p = plan_prompt(&request(), "Rust workspace, 13 crates");
    assert!(p.starts_with("You are planning a software change. Do not edit any files."));
    let order = [
        "Work item WI-0007: Add a version command",
        "Print the crate version",
        "Repository:",
        "Rust workspace, 13 crates",
        "intent",
        "acceptance",
        "steps",
        "scope",
        "risk",
        "questions",
    ];
    let mut at = 0;
    for part in order {
        let i = p[at..]
            .find(part)
            .unwrap_or_else(|| panic!("missing or out of order: {part}"));
        at += i + part.len();
    }
}

#[test]
fn parses_a_good_plan() {
    let plan = parse_plan(GOOD).unwrap();
    assert_eq!(plan.intent.goal, "Let users print the version");
    assert_eq!(plan.acceptance.len(), 2);
    assert_eq!(plan.risk, Risk::Low);
    assert_eq!(plan.scope, vec!["crates/lp-cli/", "*.md"]);
    assert!(!needs_clarification(&plan));
}

#[test]
fn validation_messages() {
    let msg = |t: &str| match parse_plan(t) {
        Err(PlanError::Invalid(m)) => m,
        other => panic!("{other:?}"),
    };
    assert_eq!(msg("no json"), "no JSON object found");
    assert!(msg(r#"{"intent": 5}"#).starts_with("not a plan: "));
    assert_eq!(
        msg(r#"{"intent": {"goal": " "}, "risk": "low"}"#),
        "intent.goal is empty"
    );
    assert_eq!(
        msg(r#"{"intent": {"goal": "g"}, "risk": "low", "steps": [{"description": "d"}]}"#),
        "no acceptance criteria"
    );
    assert_eq!(
        msg(
            r#"{"intent": {"goal": "g"}, "risk": "low", "acceptance": [{"id": "AC-1", "text": "t"}]}"#
        ),
        "no steps"
    );
    assert_eq!(
        msg(
            r#"{"intent": {"goal": "g"}, "risk": "low", "acceptance": [{"id": "AC-2", "text": "t"}], "steps": [{"description": "d"}]}"#
        ),
        "acceptance ids must be AC-1..AC-n in order"
    );
    for bad in ["/etc/", "..", "a/../../b", "C:\\x", "\\\\server\\share"] {
        let t = format!(
            r#"{{"intent": {{"goal": "g"}}, "risk": "low", "acceptance": [{{"id": "AC-1", "text": "t"}}], "steps": [{{"description": "d"}}], "scope": [{}]}}"#,
            serde_json::to_string(bad).unwrap()
        );
        assert_eq!(
            msg(&t),
            format!("scope pattern escapes the repository: {bad}"),
            "{bad}"
        );
    }
    // Questions instead of a plan are valid.
    let q = parse_plan(
        r#"{"intent": {"goal": "g"}, "risk": "medium", "questions": ["Which output format?"]}"#,
    )
    .unwrap();
    assert!(needs_clarification(&q));
}

#[test]
fn make_plan_uses_router_and_repairs_once() {
    let g = ScriptedGateway::new(vec![reply("I think we should add a command."), reply(GOOD)]);
    let out = make_plan(&g, &router(), &request(), "summary").unwrap();
    assert_eq!(out.plan.acceptance[0].id, "AC-1");
    assert_eq!(out.usage.len(), 2);
    let calls = g.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|c| c.stage == Stage::Plan
        && c.mode == Mode::ReadOnly
        && c.model == "planner"
        && c.timeout_s == 300
        && c.workdir.is_none()));
    assert!(calls[1].prompt.starts_with(&calls[0].prompt));
    assert!(calls[1].prompt.ends_with("Your previous answer was invalid: no JSON object found. Answer again with only the JSON object."));
}

#[test]
fn make_plan_gives_up_after_one_repair() {
    let g = ScriptedGateway::new(vec![reply("nope"), reply("still nope")]);
    assert!(matches!(
        make_plan(&g, &router(), &request(), "s"),
        Err(PlanError::Invalid(_))
    ));
    assert_eq!(g.calls().len(), 2);
}

struct QuotaThenAnswer {
    seen: std::sync::Mutex<Vec<String>>,
}

impl lp_model::ModelGateway for QuotaThenAnswer {
    fn name(&self) -> &str {
        "test"
    }
    fn complete(
        &self,
        req: &lp_model::ModelRequest,
    ) -> Result<lp_model::ModelResponse, lp_model::ModelError> {
        self.seen.lock().unwrap().push(req.model.clone());
        if req.model.starts_with("gemini") {
            return Err(lp_model::ModelError::Provider(
                "RESOURCE_EXHAUSTED (code 429): Individual quota reached.".into(),
            ));
        }
        Ok(lp_model::ModelResponse {
            text: r#"{"intent": {"goal": "g"}, "risk": "low", "acceptance": [{"id": "AC-1", "text": "t"}], "steps": [{"description": "d"}]}"#.into(),
            status: "SUCCESS".into(),
            usage: lp_model::Usage::default(),
            denied_actions: vec![],
            provider: "test".into(),
            model: req.model.clone(),
        })
    }
}

#[test]
fn planning_survives_one_providers_quota() {
    let gw = QuotaThenAnswer {
        seen: std::sync::Mutex::new(vec![]),
    };
    let router = Router {
        plan: "gemini-4-carbon-medium".into(),
        implement: vec![
            "gemini-4-carbon-high".into(),
            "claude-sonnet-5-5-high".into(),
        ],
        review: "gemini-4-carbon-medium".into(),
    };
    let planned = make_plan(&gw, &router, &request(), "").unwrap();
    assert_eq!(planned.plan.intent.goal, "g");
    assert_eq!(
        *gw.seen.lock().unwrap(),
        vec![
            "gemini-4-carbon-medium",
            "gemini-4-carbon-high",
            "claude-sonnet-5-5-high"
        ]
    );
    assert!(lp_model::ModelError::Provider("Individual quota reached".into()).is_quota());
    assert!(!lp_model::ModelError::Provider("syntax error".into()).is_quota());
}
