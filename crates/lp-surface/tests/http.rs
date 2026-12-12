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

fn git_repo_with_two_teams() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let run = |who: &str, when: i64, args: &[&str]| {
        let date = format!("@{when} +0000");
        let ok = std::process::Command::new("git")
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
            .args(args)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .status()
            .unwrap()
            .success();
        assert!(ok);
    };
    run("x", 1_700_000_000, &["init", "-q", "-b", "main"]);
    let mut t = 1_700_000_000_i64;
    for n in 0..30 {
        for (who, file) in [
            (["ana", "ben", "cy"][n % 3], "packages/api/src/h.ts"),
            (["dee", "eli", "fay"][n % 3], "packages/ui/src/view.tsx"),
        ] {
            t += 3600;
            let p = r.join(file);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            let old = std::fs::read_to_string(&p).unwrap_or_default();
            std::fs::write(&p, format!("{old}{n}\n")).unwrap();
            run(who, t, &["add", "-A"]);
            run(
                who,
                t,
                &["commit", "-q", "-m", &format!("feat: {file} {n}")],
            );
        }
    }
    d
}

#[test]
fn the_organisation_model_is_an_operation() {
    let d = git_repo_with_two_teams();
    let s = Surface::new(d.path(), false);
    let v = s
        .call("org.model", &serde_json::json!({ "days": 3650 }))
        .unwrap();
    assert_eq!(v["org"]["teams"].as_array().unwrap().len(), 2, "{v}");
    assert!(v["org"]["sentence"].as_str().unwrap().contains("team"));
    assert_eq!(v["plan"].as_array().unwrap().len(), 6);
    assert!(v["findings"].is_array());
    // Declared ownership replaces the inference.
    std::fs::create_dir_all(d.path().join(".launchpad")).unwrap();
    std::fs::write(
        d.path().join(".launchpad/people.toml"),
        "[[team]]\nname = \"web\"\nowns = [\"packages/ui\"]\n\n[[team]]\nname = \"backend\"\nowns = [\"packages/api\"]\n",
    )
    .unwrap();
    let v = s
        .call("org.model", &serde_json::json!({ "days": 3650 }))
        .unwrap();
    assert_eq!(v["org"]["declared"], true, "{v}");
    let names: Vec<&str> = v["org"]["teams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"web") && names.contains(&"backend"),
        "{names:?}"
    );
    // insights.run sees the same declared structure.
    let i = s
        .call("insights.run", &serde_json::json!({ "days": 3650 }))
        .unwrap();
    assert_eq!(i["insights"]["org"]["declared"], true);
}

#[test]
fn the_house_style_is_an_operation() {
    let d = tempfile::tempdir().unwrap();
    for i in 0..14 {
        let p = d.path().join(format!("src/m{i}.rs"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            p,
            format!("/// Item {i}.\npub fn item_{i}() -> u8 {{ {i} }}\n"),
        )
        .unwrap();
    }
    let s = Surface::new(d.path(), false);
    let v = s.call("style.learn", &serde_json::json!({})).unwrap();
    assert_eq!(v["files_scanned"], 14, "{v}");
    let docs = v["conventions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "rust.public-docs")
        .unwrap();
    assert_eq!(docs["way"], "documented");
    assert_eq!(docs["strength"], "strong");
}

#[test]
fn the_house_style_check_is_an_operation() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let git = |args: &[&str]| {
        assert!(
            std::process::Command::new("git")
                .arg("-C")
                .arg(r)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    git(&["init", "-q"]);
    for i in 0..14 {
        let p = r.join(format!("src/m{i}.rs"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            p,
            format!("/// Item {i}.\npub fn item_{i}() -> u8 {{ {i} }}\n"),
        )
        .unwrap();
    }
    git(&["add", "-A"]);
    git(&["commit", "-qm", "start"]);
    let s = Surface::new(r, false);
    // Nothing confirmed yet.
    assert!(s.call("style.check", &serde_json::json!({})).is_err());
    let style = lp_style::learn(r, &lp_style::Options::default()).unwrap();
    let mut conv = lp_style::confirmed::propose(&style, None);
    lp_style::confirmed::confirm_settled(&mut conv, &style);
    conv.save(&lp_style::confirmed::confirmed_path(r)).unwrap();
    std::fs::write(r.join("src/new.rs"), "pub fn bare() -> u8 { 1 }\n").unwrap();
    let v = s.call("style.check", &serde_json::json!({})).unwrap();
    assert_eq!(v["violations"][0]["file"], "src/new.rs", "{v}");
    assert!(
        s.call("style.check", &serde_json::json!({ "base": "--output=x" }))
            .is_err()
    );
}
