//! Versioned HTTP/1.1 API over [`Surface`] (INT-08, INT-11).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::{CallError, Surface};

const MAX_BODY_BYTES: usize = 1024 * 1024;

/// Serve the versioned HTTP/1.1 API and local web view over `surface` on `listener` (INT-08, INT-09, INT-11, UX-11, UX-13).
///
/// Routes:
/// - `GET /` and `GET /view` — self-contained HTML view page (served without bearer token).
/// - `GET /workflows` — the workflow studio (served without bearer token; its data calls need it).
/// - `GET /v1/health` — liveness check.
/// - `GET /v1/openapi.json` — OpenAPI schema for registered operations.
/// - `GET /v1/events` — server-sent events from `<root>/.launchpad/events.jsonl`,
///   supporting `since=<n>` query parameter and `Last-Event-ID` header.
/// - `POST /v1/ops/<op>` — invoke a registered operation.
///
/// Each accepted connection is handled on its own thread. When `token` is
/// `Some`, every data route request must carry `Authorization: Bearer <token>`. When
/// `max_requests` is `Some(n)`, stops accepting after `n` connections and waits
/// for all worker threads to finish before returning.
pub fn serve_http(
    surface: Arc<Surface>,
    listener: TcpListener,
    token: Option<String>,
    max_requests: Option<usize>,
) -> std::io::Result<()> {
    let mut handles = Vec::new();
    let mut accepted = 0usize;

    loop {
        if let Some(max) = max_requests
            && accepted >= max
        {
            break;
        }
        let (stream, _) = listener.accept()?;
        accepted += 1;
        let surface = Arc::clone(&surface);
        let token = token.clone();
        let handle = std::thread::spawn(move || {
            handle_connection(stream, &surface, token.as_deref());
        });
        if max_requests.is_some() {
            handles.push(handle);
        }
    }

    for handle in handles {
        let _ = handle.join();
    }

    Ok(())
}

struct ParsedRequest {
    method: String,
    path: String,
    query: Option<String>,
    authorization: Option<String>,
    last_event_id: Option<String>,
    host: Option<String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

/// Request heads (request line and headers) larger than this are refused with 431 (INTG-06).
pub const MAX_HEAD_BYTES: usize = 16 * 1024;
/// At most this many header lines.
pub const MAX_HEADERS: usize = 100;
/// A client that sends nothing for this long is dropped (INTG-06).
pub const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// OAuth 2.1 resource-server settings (INTG-06), from the environment:
/// `LAUNCHPAD_OAUTH_ISSUER` (the authorization server), `LAUNCHPAD_OAUTH_INTROSPECT`
/// (its RFC 7662 introspection endpoint), `LAUNCHPAD_OAUTH_CLIENT_ID` and
/// `LAUNCHPAD_OAUTH_CLIENT_SECRET` (this resource's credentials for introspection),
/// optionally `LAUNCHPAD_OAUTH_AUDIENCE` and `LAUNCHPAD_PUBLIC_URL`.
#[derive(Debug, Clone)]
pub struct OAuth {
    /// Authorization server issuer URL.
    pub issuer: String,
    /// Introspection endpoint.
    pub introspect: String,
    /// Client id for introspection.
    pub client_id: String,
    /// Client secret for introspection.
    pub client_secret: String,
    /// Required audience, if any.
    pub audience: Option<String>,
    /// This server's public URL, used in the protected-resource metadata.
    pub public_url: Option<String>,
}

impl OAuth {
    /// Read the settings; `None` unless issuer and introspection endpoint are both set.
    pub fn from_env() -> Option<Self> {
        let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Some(Self {
            issuer: get("LAUNCHPAD_OAUTH_ISSUER")?,
            introspect: get("LAUNCHPAD_OAUTH_INTROSPECT")?,
            client_id: get("LAUNCHPAD_OAUTH_CLIENT_ID").unwrap_or_default(),
            client_secret: get("LAUNCHPAD_OAUTH_CLIENT_SECRET").unwrap_or_default(),
            audience: get("LAUNCHPAD_OAUTH_AUDIENCE"),
            public_url: get("LAUNCHPAD_PUBLIC_URL"),
        })
    }

    /// What an introspection answer grants: `None` when the token is not usable here,
    /// otherwise whether it may run side-effecting operations (scope `launchpad:write`).
    pub fn grant(&self, introspection: &Value) -> Option<bool> {
        if introspection.get("active").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        if let Some(exp) = introspection.get("exp").and_then(Value::as_u64) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if exp <= now {
                return None;
            }
        }
        if let Some(aud) = &self.audience {
            let ok = match introspection.get("aud") {
                Some(Value::String(s)) => s == aud,
                Some(Value::Array(a)) => a.iter().any(|v| v.as_str() == Some(aud)),
                _ => false,
            };
            if !ok {
                return None;
            }
        }
        let scope = introspection
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("");
        Some(scope.split_whitespace().any(|s| s == "launchpad:write"))
    }

    /// Ask the authorization server about a token (RFC 7662). The token goes on stdin, never
    /// on a command line.
    fn introspect(&self, token: &str) -> Option<Value> {
        use std::io::Write as _;
        let mut child = std::process::Command::new("curl")
            .args(["-s", "--max-time", "5", "-X", "POST"])
            .args(["-u", &format!("{}:{}", self.client_id, self.client_secret)])
            .args(["-H", "Content-Type: application/x-www-form-urlencoded"])
            .args(["--data-binary", "@-", &self.introspect])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let body = format!("token={}&token_type_hint=access_token", url_encode(token));
        child.stdin.take()?.write_all(body.as_bytes()).ok()?;
        let out = child.wait_with_output().ok()?;
        serde_json::from_slice(&out.stdout).ok()
    }

    fn metadata(&self, host: &str) -> Value {
        let resource = self
            .public_url
            .clone()
            .unwrap_or_else(|| format!("http://{host}"));
        json!({
            "resource": resource,
            "authorization_servers": [self.issuer],
            "scopes_supported": ["launchpad:read", "launchpad:write"],
            "bearer_methods_supported": ["header"],
            "resource_name": "Launchpad",
        })
    }
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn oauth() -> &'static Option<OAuth> {
    static CELL: std::sync::OnceLock<Option<OAuth>> = std::sync::OnceLock::new();
    CELL.get_or_init(OAuth::from_env)
}

fn handle_connection(mut stream: TcpStream, surface: &Surface, token: Option<&str>) {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let response = match parse_request(&stream) {
        Ok(req) => dispatch(&req, surface, token),
        Err(resp) => resp,
    };
    let _ = write_response(&mut stream, &response);
}

fn parse_request(stream: &TcpStream) -> Result<ParsedRequest, HttpResponse> {
    // Nothing reads past the head cap plus the body cap, however the client behaves.
    let mut reader = BufReader::new(stream.take((MAX_HEAD_BYTES + MAX_BODY_BYTES + 1) as u64));
    let mut request_line = String::new();
    let n = reader
        .read_line(&mut request_line)
        .map_err(|_| error_response(400, "bad_request", "failed to read request line"))?;
    if n == 0 {
        return Err(error_response(400, "bad_request", "empty request"));
    }

    let trimmed_line = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed_line.split_whitespace();
    let method = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error_response(400, "bad_request", "missing HTTP method"))?
        .to_string();
    let raw_target = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error_response(400, "bad_request", "missing request target"))?;
    let version = parts
        .next()
        .ok_or_else(|| error_response(400, "bad_request", "missing HTTP version"))?;
    if parts.next().is_some() || !version.starts_with("HTTP/1.") {
        return Err(error_response(
            400,
            "bad_request",
            "malformed HTTP request line",
        ));
    }

    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (raw_target.to_string(), None),
    };

    let mut content_length: Option<usize> = None;
    let mut authorization: Option<String> = None;
    let mut last_event_id: Option<String> = None;
    let mut host: Option<String> = None;
    let mut head_bytes = request_line.len();
    let mut header_count = 0usize;
    if head_bytes > MAX_HEAD_BYTES {
        return Err(error_response(
            431,
            "headers_too_large",
            "request head exceeds 16 KiB",
        ));
    }

    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|_| error_response(400, "bad_request", "failed to read headers"))?;
        if n == 0 {
            return Err(error_response(
                400,
                "bad_request",
                "unexpected EOF in headers",
            ));
        }
        head_bytes += n;
        header_count += 1;
        if head_bytes > MAX_HEAD_BYTES || header_count > MAX_HEADERS {
            return Err(error_response(
                431,
                "headers_too_large",
                "request head exceeds 16 KiB or 100 headers",
            ));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        let (name, value) = trimmed
            .split_once(':')
            .ok_or_else(|| error_response(400, "bad_request", "malformed header"))?;
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        if name.is_empty() {
            return Err(error_response(400, "bad_request", "empty header name"));
        }
        if name == "content-length" {
            let parsed = value
                .parse::<usize>()
                .map_err(|_| error_response(400, "bad_request", "invalid Content-Length"))?;
            content_length = Some(parsed);
        } else if name == "authorization" {
            authorization = Some(value);
        } else if name == "last-event-id" {
            last_event_id = Some(value);
        } else if name == "host" {
            host = Some(value);
        }
    }

    let len = content_length.unwrap_or(0);
    if len > MAX_BODY_BYTES {
        return Err(error_response(
            413,
            "too_large",
            "request body exceeds 1 MiB limit",
        ));
    }

    let mut body = vec![0u8; len];
    if len > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|_| error_response(400, "bad_request", "incomplete request body"))?;
    }

    Ok(ParsedRequest {
        method,
        path,
        query,
        authorization,
        last_event_id,
        host,
        body,
    })
}

fn dispatch(req: &ParsedRequest, surface: &Surface, token: Option<&str>) -> HttpResponse {
    if req.path == "/insights" {
        if req.method != "GET" {
            return error_response(405, "method_not_allowed", "method not allowed");
        }
        let saved = surface.root().join(".launchpad/insights/index.html");
        let body = match std::fs::read(&saved) {
            Ok(b) => b,
            Err(_) => match lp_insights::analyze(
                &[surface.root().to_path_buf()],
                &lp_insights::Options::default(),
            ) {
                Ok(ins) => lp_insights::insights_html(&ins).into_bytes(),
                Err(e) => return error_response(500, "insights_failed", &e.to_string()),
            },
        };
        return HttpResponse {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body,
        };
    }
    if req.path == "/workflows" {
        if req.method != "GET" {
            return error_response(405, "method_not_allowed", "method not allowed");
        }
        return HttpResponse {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: include_str!("studio.html").as_bytes().to_vec(),
        };
    }
    if matches!(req.path.as_str(), "/" | "/view") {
        if req.method != "GET" {
            return error_response(405, "method_not_allowed", "method not allowed");
        }
        return HttpResponse {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: include_str!("view.html").as_bytes().to_vec(),
        };
    }

    if req.path == "/.well-known/oauth-protected-resource" {
        return match oauth() {
            Some(o) => json_response(200, o.metadata(req.host.as_deref().unwrap_or("localhost"))),
            None => error_response(404, "not_found", "OAuth is not configured"),
        };
    }

    let provided = req
        .authorization
        .as_deref()
        .and_then(|h| h.strip_prefix("Bearer "));
    let static_ok =
        |t: &str| provided.is_some_and(|p| constant_time_eq(p.as_bytes(), t.as_bytes()));
    if token.is_some() || oauth().is_some() {
        let mut allowed = token.is_some_and(static_ok);
        if !allowed
            && let (Some(o), Some(p)) = (oauth(), provided)
            && let Some(grant) = o.introspect(p).and_then(|v| o.grant(&v))
        {
            // A token without launchpad:write may only read.
            let writes = req.path.starts_with("/v1/ops/")
                && surface
                    .registry()
                    .get(req.path.trim_start_matches("/v1/ops/"))
                    .is_some_and(|s| s.effect == lp_ops::Effect::SideEffect);
            if writes && !grant {
                return error_response(
                    403,
                    "insufficient_scope",
                    "this operation needs the launchpad:write scope",
                );
            }
            allowed = true;
        }
        if !allowed {
            return error_response(401, "unauthorized", "missing or invalid bearer token");
        }
    }

    match req.path.as_str() {
        "/v1/health" => {
            if req.method != "GET" {
                return error_response(405, "method_not_allowed", "method not allowed");
            }
            json_response(
                200,
                json!({
                    "status": "ok",
                    "version": env!("CARGO_PKG_VERSION"),
                }),
            )
        }
        "/v1/openapi.json" => {
            if req.method != "GET" {
                return error_response(405, "method_not_allowed", "method not allowed");
            }
            json_response(200, surface.registry().to_openapi())
        }
        "/v1/events" => {
            if req.method != "GET" {
                return error_response(405, "method_not_allowed", "method not allowed");
            }
            handle_events(req, surface)
        }
        path if path.starts_with("/v1/ops/") => {
            let op_name = &path["/v1/ops/".len()..];
            if op_name.is_empty() {
                return error_response(404, "not_found", "not found");
            }
            if req.method != "POST" {
                return error_response(405, "method_not_allowed", "method not allowed");
            }
            let input: Value = if req.body.is_empty() {
                json!({})
            } else {
                match serde_json::from_slice(&req.body) {
                    Ok(v) => v,
                    Err(_) => return error_response(400, "invalid_input", "body must be JSON"),
                }
            };
            match surface.call(op_name, &input) {
                Ok(result) => json_response(200, result),
                Err(err) => map_call_error(err),
            }
        }
        _ => error_response(404, "not_found", "not found"),
    }
}

fn map_call_error(err: CallError) -> HttpResponse {
    match err {
        CallError::UnknownOperation(msg) => error_response(404, "unknown_operation", &msg),
        CallError::InvalidInput(msg) => error_response(400, "invalid_input", &msg),
        CallError::NotAllowed(msg) => error_response(403, "not_allowed", &msg),
        CallError::NeedsApproval(msg) => error_response(403, "needs_approval", &msg),
        CallError::NotImplemented(msg) => error_response(501, "not_implemented", &msg),
        CallError::Failed(msg) => error_response(500, "failed", &msg),
    }
}

fn json_response(status: u16, body: Value) -> HttpResponse {
    HttpResponse {
        status,
        content_type: "application/json",
        body: serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec()),
    }
}

fn handle_events(req: &ParsedRequest, surface: &Surface) -> HttpResponse {
    // INT-09: serve run events as SSE, supporting ?since=<n> or Last-Event-ID: k.
    let since_query = req.query.as_deref().and_then(|q| {
        q.split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(k, _)| *k == "since")
            .and_then(|(_, v)| v.parse::<usize>().ok())
    });
    let since = since_query
        .or_else(|| {
            req.last_event_id
                .as_deref()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .map(|k| k.saturating_add(1))
        })
        .unwrap_or(0);

    let events_path = surface.root().join(".launchpad").join("events.jsonl");
    let mut body = String::new();
    if let Ok(content) = std::fs::read_to_string(events_path) {
        for (i, line) in content.lines().enumerate() {
            if i >= since {
                body.push_str(&format!("id: {i}\ndata: {line}\n\n"));
            }
        }
    }

    HttpResponse {
        status: 200,
        content_type: "text/event-stream",
        body: body.into_bytes(),
    }
}

fn error_response(status: u16, kind: &str, message: &str) -> HttpResponse {
    json_response(
        status,
        json!({
            "error": {
                "kind": kind,
                "message": message,
            }
        }),
    )
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        _ => "Error",
    }
}

fn write_response(stream: &mut TcpStream, resp: &HttpResponse) -> std::io::Result<()> {
    // RFC 9728: tell an OAuth client where to find the authorization server.
    let challenge = if resp.status == 401 && oauth().is_some() {
        "WWW-Authenticate: Bearer resource_metadata=\"/.well-known/oauth-protected-resource\"\r\n"
    } else {
        ""
    };
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{challenge}Connection: close\r\n\r\n",
        resp.status,
        reason_phrase(resp.status),
        resp.content_type,
        resp.body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&resp.body)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_grants_follow_activity_expiry_audience_and_scope() {
        let o = OAuth {
            issuer: "https://id.example.com".into(),
            introspect: "https://id.example.com/introspect".into(),
            client_id: "lp".into(),
            client_secret: "s".into(),
            audience: Some("launchpad".into()),
            public_url: Some("https://lp.example.com".into()),
        };
        assert_eq!(o.grant(&json!({"active": false})), None);
        assert_eq!(o.grant(&json!({"active": true, "aud": "other"})), None);
        assert_eq!(
            o.grant(&json!({"active": true, "aud": "launchpad", "exp": 1})),
            None
        );
        assert_eq!(
            o.grant(&json!({"active": true, "aud": ["launchpad"], "scope": "launchpad:read"})),
            Some(false)
        );
        assert_eq!(
            o.grant(
                &json!({"active": true, "aud": "launchpad", "scope": "openid launchpad:write"})
            ),
            Some(true)
        );
        let m = o.metadata("localhost:7878");
        assert_eq!(m["resource"], "https://lp.example.com");
        assert_eq!(m["authorization_servers"][0], "https://id.example.com");
        assert_eq!(url_encode("a b/+"), "a%20b%2F%2B");
    }

    #[test]
    fn oversized_heads_are_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let dir = tempfile::tempdir().expect("dir");
        let surface = Arc::new(Surface::new(dir.path(), false));
        let h = std::thread::spawn(move || serve_http(surface, listener, None, Some(2)));
        let big = format!(
            "GET /v1/health HTTP/1.1\r\nHost: x\r\nX-Big: {}\r\n\r\n",
            "a".repeat(MAX_HEAD_BYTES)
        );
        let (status, v) = send_raw(&addr, big.as_bytes());
        assert_eq!(status, 431, "{v}");
        let mut many = String::from("GET /v1/health HTTP/1.1\r\n");
        for i in 0..(MAX_HEADERS + 1) {
            many.push_str(&format!("X-{i}: 1\r\n"));
        }
        many.push_str("\r\n");
        let (status, _) = send_raw(&addr, many.as_bytes());
        assert_eq!(status, 431);
        h.join().expect("join").expect("serve");
    }

    fn send_raw(addr: &str, raw: &[u8]) -> (u16, Value) {
        let mut s = TcpStream::connect(addr).expect("connect");
        s.write_all(raw).expect("write");
        let mut resp = String::new();
        s.read_to_string(&mut resp).expect("read");
        let status: u16 = resp
            .split(' ')
            .nth(1)
            .expect("status")
            .parse()
            .expect("u16");
        let (_, body) = resp.split_once("\r\n\r\n").expect("split");
        (status, serde_json::from_str(body).expect("json"))
    }

    #[test]
    fn rejects_body_over_1_mib_with_413() {
        let dir = tempfile::tempdir().expect("tempdir");
        let surface = Arc::new(Surface::new(dir.path(), false));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let h = std::thread::spawn(move || {
            serve_http(surface, listener, None, Some(1)).expect("serve");
        });

        let too_big = MAX_BODY_BYTES + 1;
        let req = format!(
            "POST /v1/ops/ops.list HTTP/1.1\r\nHost: localhost\r\nContent-Length: {too_big}\r\n\r\n"
        );
        let (status, body) = send_raw(&addr, req.as_bytes());
        assert_eq!(status, 413);
        assert_eq!(body["error"]["kind"], "too_large");
        h.join().expect("join");
    }

    #[test]
    fn rejects_malformed_request_with_400() {
        let dir = tempfile::tempdir().expect("tempdir");
        let surface = Arc::new(Surface::new(dir.path(), false));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let h = std::thread::spawn(move || {
            serve_http(surface, listener, None, Some(1)).expect("serve");
        });

        let (status, body) = send_raw(&addr, b"GARBAGE\r\n\r\n");
        assert_eq!(status, 400);
        assert_eq!(body["error"]["kind"], "bad_request");
        h.join().expect("join");
    }

    #[test]
    fn empty_post_body_treated_as_empty_object() {
        let dir = tempfile::tempdir().expect("tempdir");
        let surface = Arc::new(Surface::new(dir.path(), false));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let h = std::thread::spawn(move || {
            serve_http(surface, listener, None, Some(1)).expect("serve");
        });

        let req = b"POST /v1/ops/ops.list HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n";
        let (status, body) = send_raw(&addr, req);
        assert_eq!(status, 200);
        assert!(body["operations"].is_array());
        h.join().expect("join");
    }

    #[test]
    fn view_routes_are_served_without_token_while_data_routes_require_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let surface = Arc::new(Surface::new(dir.path(), false));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let h = std::thread::spawn(move || {
            serve_http(surface, listener, Some("s3cret".to_string()), Some(3)).expect("serve");
        });

        let get_raw = |path: &str| {
            let mut s = TcpStream::connect(&addr).expect("connect");
            write!(
                s,
                "GET {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n"
            )
            .expect("write");
            let mut resp = String::new();
            s.read_to_string(&mut resp).expect("read");
            resp
        };

        let root = get_raw("/");
        assert!(root.starts_with("HTTP/1.1 200"), "{root}");
        assert!(
            root.to_ascii_lowercase()
                .contains("content-type: text/html")
        );

        let view = get_raw("/view");
        assert!(view.starts_with("HTTP/1.1 200"), "{view}");
        assert!(view.contains("<title>Launchpad</title>"));

        let health = get_raw("/v1/health");
        assert!(health.starts_with("HTTP/1.1 401"), "{health}");

        h.join().expect("join");
    }
}
