#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_surface::*;
use serde_json::{Value, json};

fn session(surface: &Surface, requests: &[Value], raw_extra: &str) -> Vec<Value> {
    let mut input = String::new();
    for r in requests {
        input.push_str(&r.to_string());
        input.push('\n');
    }
    input.push_str(raw_extra);
    let mut out = Vec::new();
    serve_mcp(surface, std::io::Cursor::new(input), &mut out).unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn mcp_initialize_list_and_call() {
    let d = tempfile::tempdir().unwrap();
    let s = Surface::new(d.path(), false);
    let replies = session(
        &s,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "workflows_show", "arguments": {"name": "test-first"}}}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "work_do", "arguments": {"title": "x"}}}),
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "nope", "arguments": {}}}),
            json!({"jsonrpc": "2.0", "id": 6, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": "seven", "method": "resources/unknown"}),
        ],
        "this is not json\n",
    );
    // The notification gets no reply; every request does, in order.
    assert_eq!(replies.len(), 8, "{replies:#?}");
    assert!(replies.iter().all(|r| r["jsonrpc"] == "2.0"));

    let init = &replies[0];
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "launchpad");
    assert!(init["result"]["capabilities"]["tools"].is_object());

    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), s.registry().list().len());
    let wd = tools.iter().find(|t| t["name"] == "work_do").unwrap();
    assert_eq!(wd["annotations"]["destructiveHint"], true);

    let shown = &replies[2]["result"];
    assert_eq!(shown["isError"], false);
    assert_eq!(shown["structuredContent"]["workflow"]["name"], "test-first");
    assert!(
        shown["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("test-first")
    );

    let denied = &replies[3]["result"];
    assert_eq!(denied["isError"], true);
    assert!(
        denied["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("has side effects")
    );

    assert_eq!(replies[4]["id"], 5);
    assert_eq!(replies[4]["error"]["code"], -32602);
    assert_eq!(replies[4]["error"]["message"], "unknown tool: nope");

    assert_eq!(replies[5]["id"], 6);
    assert_eq!(replies[5]["result"], json!({}));

    assert_eq!(replies[6]["id"], "seven");
    assert_eq!(replies[6]["error"]["code"], -32601);
    assert_eq!(
        replies[6]["error"]["message"],
        "method not found: resources/unknown"
    );

    assert_eq!(replies[7]["id"], Value::Null);
    assert_eq!(replies[7]["error"]["code"], -32700);
}

#[test]
fn mcp_negotiates_an_older_supported_version_and_falls_back_otherwise() {
    let d = tempfile::tempdir().unwrap();
    let s = Surface::new(d.path(), false);
    let r = session(
        &s,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"protocolVersion": "1999-01-01"}}),
        ],
        "",
    );
    assert_eq!(r[0]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(r[1]["result"]["protocolVersion"], "2025-06-18");
}
