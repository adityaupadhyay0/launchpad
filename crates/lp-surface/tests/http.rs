#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_surface::*;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

/// Start a server for `n` requests; returns its address and the thread.
fn start(
    allow: bool,
    token: Option<&str>,
    n: usize,
) -> (String, std::thread::JoinHandle<()>, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    let surface = Arc::new(Surface::new(d.path(), allow));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let token = token.map(str::to_string);
    let h = std::thread::spawn(move || {
        serve_http(surface, listener, token, Some(n)).unwrap();
    });
    (addr, h, d)
}

/// Send one raw request; returns (status code, parsed JSON body).
fn send(addr: &str, method: &str, path: &str, auth: Option<&str>, body: &str) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(t) = auth {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    let status: u16 = resp.split(' ').nth(1).unwrap().parse().unwrap();
    let (head, body) = resp.split_once("\r\n\r\n").unwrap();
    assert!(
        head.to_ascii_lowercase()
            .contains("content-type: application/json"),
        "{head}"
    );
    (status, serde_json::from_str(body).unwrap())
}

#[test]
fn http_api_serves_every_operation_with_mapped_errors() {
    let (a, h, _d) = start(false, None, 9);
    let (st, v) = send(&a, "GET", "/v1/health", None, "");
    assert_eq!((st, v["status"].as_str()), (200, Some("ok")));

    let (st, v) = send(&a, "GET", "/v1/openapi.json", None, "");
    assert_eq!(st, 200);
    assert!(v["paths"]["/v1/ops/workflows.show"]["post"].is_object());

    let (st, v) = send(
        &a,
        "POST",
        "/v1/ops/workflows.show",
        None,
        r#"{"name":"test-first"}"#,
    );
    assert_eq!(st, 200);
    assert_eq!(v["workflow"]["stages"][1]["id"], "green");

    let err = |v: &Value| {
        (
            v["error"]["kind"].as_str().unwrap().to_string(),
            v["error"]["message"].as_str().unwrap().to_string(),
        )
    };
    let (st, v) = send(&a, "POST", "/v1/ops/workflows.show", None, "{}");
    assert_eq!(
        (st, err(&v)),
        (400, ("invalid_input".into(), "missing field: name".into()))
    );
    let (st, v) = send(&a, "POST", "/v1/ops/no.such", None, "{}");
    assert_eq!((st, err(&v).0), (404, "unknown_operation".into()));
    let (st, v) = send(&a, "POST", "/v1/ops/work.do", None, r#"{"title":"x"}"#);
    assert_eq!((st, err(&v).0), (403, "not_allowed".into()));
    let (st, v) = send(&a, "POST", "/v1/ops/ops.list", None, "not json");
    assert_eq!(
        (st, err(&v)),
        (400, ("invalid_input".into(), "body must be JSON".into()))
    );
    let (st, v) = send(&a, "GET", "/v1/ops/ops.list", None, "");
    assert_eq!((st, err(&v).0), (405, "method_not_allowed".into()));
    let (st, v) = send(&a, "GET", "/elsewhere", None, "");
    assert_eq!((st, err(&v).0), (404, "not_found".into()));
    h.join().unwrap();
}

#[test]
fn http_api_requires_the_token_when_one_is_set() {
    let (a, h, _d) = start(false, Some("s3cret"), 3);
    let (st, v) = send(&a, "GET", "/v1/health", None, "");
    assert_eq!(
        (st, v["error"]["kind"].as_str()),
        (401, Some("unauthorized"))
    );
    let (st, _) = send(&a, "GET", "/v1/health", Some("wrong"), "");
    assert_eq!(st, 401);
    let (st, _) = send(&a, "POST", "/v1/ops/ops.list", Some("s3cret"), "{}");
    assert_eq!(st, 200);
    h.join().unwrap();
}

#[test]
fn http_events_are_server_sent_events() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join(".launchpad")).unwrap();
    std::fs::write(
        d.path().join(".launchpad/events.jsonl"),
        "{\"kind\":\"planned\"}\n{\"kind\":\"attempt_started\"}\n{\"kind\":\"finished\"}\n",
    )
    .unwrap();
    let surface = Arc::new(Surface::new(d.path(), false));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let h = std::thread::spawn(move || serve_http(surface, listener, None, Some(2)).unwrap());
    let get = |path: &str| {
        let mut s = TcpStream::connect(&addr).unwrap();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        resp
    };
    let all = get("/v1/events");
    assert!(
        all.to_ascii_lowercase()
            .contains("content-type: text/event-stream"),
        "{all}"
    );
    let body = all.split_once("\r\n\r\n").unwrap().1;
    assert_eq!(
        body,
        "id: 0\ndata: {\"kind\":\"planned\"}\n\nid: 1\ndata: {\"kind\":\"attempt_started\"}\n\nid: 2\ndata: {\"kind\":\"finished\"}\n\n"
    );
    let since = get("/v1/events?since=2");
    let body = since.split_once("\r\n\r\n").unwrap().1;
    assert_eq!(body, "id: 2\ndata: {\"kind\":\"finished\"}\n\n");
    h.join().unwrap();
}

#[test]
fn the_view_page_is_served_at_the_root() {
    let d = tempfile::tempdir().unwrap();
    let surface = Arc::new(Surface::new(d.path(), false));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let h = std::thread::spawn(move || serve_http(surface, listener, None, Some(1)).unwrap());
    let mut s = TcpStream::connect(&addr).unwrap();
    write!(
        s,
        "GET / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n"
    )
    .unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    h.join().unwrap();
    let (head, body) = resp.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(
        head.to_ascii_lowercase()
            .contains("content-type: text/html"),
        "{head}"
    );
    assert!(body.contains("<title>Launchpad</title>"));
    for id in ["id=\"runs\"", "id=\"run\"", "id=\"proof\""] {
        assert!(body.contains(id), "missing {id}");
    }
    assert!(
        !body.contains("https://"),
        "the page loads nothing from the internet"
    );
}

/// GET a page; returns (head, body).
fn page(addr: &str, path: &str) -> (String, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n"
    )
    .unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    let (head, body) = resp.split_once("\r\n\r\n").unwrap();
    (head.to_string(), body.to_string())
}

fn studio() -> String {
    let (a, h, _d) = start(false, None, 1);
    let (head, body) = page(&a, "/workflows");
    h.join().unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(
        head.to_ascii_lowercase()
            .contains("content-type: text/html"),
        "{head}"
    );
    body
}

fn has_all(body: &str, needles: &[&str]) {
    for n in needles {
        assert!(body.contains(n), "the studio page is missing {n:?}");
    }
}

#[test]
fn the_studio_is_served_like_the_view_and_linked_from_it() {
    // The shell loads without the token (its data calls need it); only GET is served.
    let (a, h, _d) = start(false, Some("s3cret"), 3);
    let (head, _) = page(&a, "/workflows");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let (st, v) = send(&a, "POST", "/workflows", Some("s3cret"), "{}");
    assert_eq!(
        (st, v["error"]["kind"].as_str()),
        (405, Some("method_not_allowed"))
    );
    let (_, view) = page(&a, "/");
    assert!(view.contains("href=\"/workflows\""));
    h.join().unwrap();
}

#[test]
fn the_studio_makes_no_external_requests() {
    let body = studio().to_ascii_lowercase();
    for bad in [
        "src=\"http",
        "src='http",
        "src=\"//",
        "href=\"http",
        "href='http",
        "<link",
        "@import",
        "url(http",
        "url(\"http",
        "fetch(\"http",
        "fetch('http",
        "fetch(`http",
    ] {
        assert!(
            !body.contains(bad),
            "the page loads from elsewhere: {bad:?}"
        );
    }
}

#[test]
fn the_studio_shares_the_visual_language() {
    let body = studio();
    let lower = body.to_ascii_lowercase();
    has_all(
        &lower,
        &[
            "<!doctype html>",
            "lang=\"en\"",
            "name=\"viewport\"",
            "#0b0b10",
            "#b9a6ff",
            "#e8c468",
            "mint",
            "coral",
            "prefers-color-scheme: light",
            "prefers-reduced-motion",
        ],
    );
    // Motion stays under 150 ms.
    let style = lower
        .split_once("<style>")
        .and_then(|(_, s)| s.split_once("</style>"))
        .unwrap()
        .0;
    let mut rest = style;
    while let Some(i) = rest.find("ms") {
        let before = &rest[..i];
        let digits: String = before
            .chars()
            .rev()
            .take_while(char::is_ascii_digit)
            .collect();
        if !digits.is_empty() {
            let n: u32 = digits.chars().rev().collect::<String>().parse().unwrap();
            assert!(n < 150, "motion of {n}ms");
        }
        rest = &rest[i + 2..];
    }
}

#[test]
fn the_studio_shows_the_overview_first_and_zooms() {
    let body = studio();
    has_all(
        &body,
        &[
            // The rail.
            "Proposed",
            "Yours",
            "Library",
            "Built-in",
            "type=\"search\"",
            // Four levels.
            "Sentence",
            "Steps",
            "Details",
            "Source",
            // Rare fields sit behind More.
            "More",
            "aria-label",
        ],
    );
}

#[test]
fn the_studio_prefers_recognition_over_recall() {
    let body = studio();
    has_all(&body, &["Only tests may change", "draggable", "altKey"]);
    has_all(&body, &["ArrowUp", "ArrowDown"]);
    let lower = body.to_lowercase();
    has_all(
        &lower,
        &[
            "failing tests",
            "make tests pass",
            "refactor",
            "human approval",
            "run a command",
            "spec document",
        ],
    );
}

#[test]
fn the_studio_states_consequences_and_keeps_drafts_safe() {
    let body = studio();
    has_all(
        &body,
        &[
            "What this edit changes",
            "Save",
            "disabled",
            "localStorage",
            "try",
            "catch",
            "ctrlKey",
            "shiftKey",
            // The words come from the operations, not from the page.
            "workflows.describe",
            "workflows.diff",
            "workflows.lint",
            "workflows.save",
        ],
    );
}

#[test]
fn the_studio_offers_templates_import_and_proposals() {
    let body = studio();
    has_all(
        &body,
        &[
            "New",
            "Import",
            "Accept",
            "Edit",
            "Discard",
            "workflows.list",
            "workflows.import",
            "workflows.proposed",
            "workflows.accept",
        ],
    );
}
