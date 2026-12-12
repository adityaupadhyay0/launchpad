#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_ops::*;
use serde_json::json;

fn spec(name: &str, effect: Effect) -> OperationSpec {
    OperationSpec {
        name: name.into(),
        summary: format!("Does {name}"),
        effect,
        input_schema: json!({"type": "object", "properties": {}}),
        output_schema: json!({"type": "object"}),
        decision_class: None,
    }
}

#[test]
fn register_keeps_sorted_and_rejects_duplicates() {
    let mut r = Registry::new();
    r.register(spec("zeta.run", Effect::SideEffect)).unwrap();
    r.register(spec("alpha.show", Effect::ReadOnly)).unwrap();
    let names: Vec<_> = r.list().iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["alpha.show", "zeta.run"]);
    assert_eq!(
        r.register(spec("alpha.show", Effect::ReadOnly)),
        Err(RegistryError::Duplicate("alpha.show".into()))
    );
    assert_eq!(
        r.get("zeta.run").map(|o| o.effect),
        Some(Effect::SideEffect)
    );
    assert!(r.get("nope.nope").is_none());
}

#[test]
fn names_are_validated() {
    let mut r = Registry::new();
    for bad in [
        "",
        "noDot",
        "Profile.show",
        "a.b.c",
        "a.",
        ".b",
        "a-b.c",
        "a.b c",
    ] {
        assert_eq!(
            r.register(spec(bad, Effect::ReadOnly)),
            Err(RegistryError::InvalidName(bad.into())),
            "{bad:?}"
        );
    }
    r.register(spec("profile.propose_change", Effect::PlanOnly))
        .unwrap();
}

#[test]
fn input_schema_must_be_object_schema() {
    let mut r = Registry::new();
    let mut s = spec("a.b", Effect::ReadOnly);
    s.input_schema = json!({"type": "string"});
    assert_eq!(
        r.register(s),
        Err(RegistryError::InvalidInputSchema("a.b".into()))
    );
    let mut s = spec("a.c", Effect::ReadOnly);
    s.input_schema = json!([1, 2]);
    assert_eq!(
        r.register(s),
        Err(RegistryError::InvalidInputSchema("a.c".into()))
    );
}

#[test]
fn builtin_matches_foundations_table() {
    let r = Registry::builtin();
    let got: Vec<(&str, Effect)> = r
        .list()
        .iter()
        .map(|o| (o.name.as_str(), o.effect))
        .collect();
    assert_eq!(
        got,
        vec![
            ("change.verify", Effect::ReadOnly),
            ("decisions.verify", Effect::ReadOnly),
            ("evidence.check", Effect::ReadOnly),
            ("governance.check", Effect::ReadOnly),
            ("insights.run", Effect::ReadOnly),
            ("intents.check", Effect::ReadOnly),
            ("learn.classes", Effect::ReadOnly),
            ("learn.lessons", Effect::ReadOnly),
            ("learn.postmortem", Effect::ReadOnly),
            ("learn.scorecard", Effect::ReadOnly),
            ("ledger.append", Effect::SideEffect),
            ("ledger.runs", Effect::ReadOnly),
            ("ledger.verify", Effect::ReadOnly),
            ("ops.list", Effect::ReadOnly),
            ("orchestration.show", Effect::ReadOnly),
            ("org.model", Effect::ReadOnly),
            ("profile.apply_change", Effect::SideEffect),
            ("profile.propose_change", Effect::PlanOnly),
            ("profile.show", Effect::ReadOnly),
            ("profile.validate", Effect::ReadOnly),
            ("release.plan", Effect::ReadOnly),
            ("repo.observe", Effect::ReadOnly),
            ("runs.list", Effect::ReadOnly),
            ("runs.show", Effect::ReadOnly),
            ("style.check", Effect::ReadOnly),
            ("style.learn", Effect::ReadOnly),
            ("team.measures", Effect::ReadOnly),
            ("work.abandon", Effect::SideEffect),
            ("work.begin", Effect::SideEffect),
            ("work.check", Effect::SideEffect),
            ("work.do", Effect::SideEffect),
            ("work.status", Effect::ReadOnly),
            ("workflows.accept", Effect::SideEffect),
            ("workflows.describe", Effect::ReadOnly),
            ("workflows.diff", Effect::ReadOnly),
            ("workflows.export", Effect::ReadOnly),
            ("workflows.import", Effect::SideEffect),
            ("workflows.lint", Effect::ReadOnly),
            ("workflows.list", Effect::ReadOnly),
            ("workflows.proposed", Effect::ReadOnly),
            ("workflows.save", Effect::SideEffect),
            ("workflows.show", Effect::ReadOnly),
        ]
    );
    for o in r.list() {
        assert!(
            !o.summary.trim().is_empty() && !o.summary.contains('\n'),
            "{}",
            o.name
        );
        assert_eq!(o.input_schema["type"], "object", "{}", o.name);
    }
}

#[test]
fn mcp_tools_carry_effect_annotations() {
    let r = Registry::builtin();
    let tools = r.to_mcp_tools();
    assert_eq!(tools.len(), r.list().len());
    let apply = tools
        .iter()
        .find(|t| t["name"] == "profile_apply_change")
        .unwrap();
    assert_eq!(
        apply["annotations"],
        json!({"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false})
    );
    let propose = tools
        .iter()
        .find(|t| t["name"] == "profile_propose_change")
        .unwrap();
    assert_eq!(
        propose["annotations"],
        json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true})
    );
    let show = tools.iter().find(|t| t["name"] == "profile_show").unwrap();
    assert_eq!(show["annotations"]["readOnlyHint"], true);
    assert_eq!(show["inputSchema"]["type"], "object");
    assert!(show["description"].as_str().is_some_and(|d| !d.is_empty()));
}

#[test]
fn openapi_has_one_post_per_operation() {
    let r = Registry::builtin();
    let doc = r.to_openapi();
    assert_eq!(doc["openapi"], "3.1.0");
    assert_eq!(doc["info"]["title"], "Launchpad API");
    let paths = doc["paths"].as_object().unwrap();
    assert_eq!(paths.len(), r.list().len());
    let post = &paths["/v1/ops/ledger.append"]["post"];
    assert_eq!(post["operationId"], "ledger_append");
    assert_eq!(post["x-launchpad-effect"], "side_effect");
    assert_eq!(
        post["requestBody"]["content"]["application/json"]["schema"]["type"],
        "object"
    );
    assert!(post["responses"]["200"]["content"]["application/json"]["schema"].is_object());
}

#[test]
fn surfaces_stay_in_parity() {
    // INT-10: every surface exposes exactly the registry's operations.
    let r = Registry::builtin();
    let mut mcp: Vec<String> = r
        .to_mcp_tools()
        .iter()
        .map(|t| t["name"].as_str().unwrap().replace('_', "."))
        .collect();
    let mut api: Vec<String> = r.to_openapi()["paths"]
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.trim_start_matches("/v1/ops/").to_string())
        .collect();
    let mut reg: Vec<String> = r.list().iter().map(|o| o.name.replace('_', ".")).collect();
    mcp.sort();
    api = api.into_iter().map(|n| n.replace('_', ".")).collect();
    api.sort();
    reg.sort();
    assert_eq!(mcp, reg);
    assert_eq!(api, reg);
}
