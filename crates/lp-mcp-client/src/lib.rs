//! Launchpad as an MCP client: talk to any MCP server over stdio (newline-delimited JSON-RPC 2.0),
//! so work can come from GitHub, GitLab, Jira, Slack or anything else that speaks MCP.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// Errors.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("cannot start the MCP server: {0}")]
    Spawn(String),
    #[error("the MCP server did not answer in time")]
    Timeout,
    #[error("the MCP server closed the connection")]
    Closed,
    #[error("MCP error: {0}")]
    Remote(String),
    #[error("{0}")]
    Io(String),
}

/// One tool the server offers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, rename = "inputSchema")]
    pub input_schema: Value,
}

/// A configured server (`[[mcp_servers]]` in `.launchpad/config.toml`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

/// A live connection.
pub struct McpClient {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next_id: u64,
    timeout: Duration,
}

/// Expand `${VAR}` from the environment (values never stored).
pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        if let Some(j) = after.find('}') {
            out.push_str(&std::env::var(&after[..j]).unwrap_or_default());
            rest = &after[j + 1..];
        } else {
            out.push_str(&rest[i..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

impl McpClient {
    /// Start a server and complete the MCP handshake.
    pub fn spawn(cfg: &ServerConfig, cwd: &std::path::Path) -> Result<Self, McpError> {
        let mut cmd = Command::new(expand_env(&cfg.command));
        cmd.args(cfg.args.iter().map(|a| expand_env(a)))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (k, v) in &cfg.env {
            cmd.env(k, expand_env(v));
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| McpError::Spawn(format!("{}: {e}", cfg.command)))?;
        let stdin = child.stdin.take().ok_or(McpError::Closed)?;
        let stdout = child.stdout.take().ok_or(McpError::Closed)?;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(l) = line else { break };
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        let mut c = Self {
            child,
            stdin,
            lines: rx,
            next_id: 1,
            timeout: Duration::from_secs(30),
        };
        c.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "launchpad", "version": env!("CARGO_PKG_VERSION")}}),
        )?;
        c.notify("notifications/initialized", json!({}))?;
        Ok(c)
    }

    fn send(&mut self, msg: &Value) -> Result<(), McpError> {
        let mut line = serde_json::to_string(msg).map_err(|e| McpError::Io(e.to_string()))?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .map_err(|e| McpError::Io(e.to_string()))?;
        self.stdin.flush().map_err(|e| McpError::Io(e.to_string()))
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    /// One request, waiting for its response (server notifications are skipped).
    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let deadline = std::time::Instant::now() + self.timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let line = match self.lines.recv_timeout(left) {
                Ok(l) => l,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Err(McpError::Timeout),
                Err(_) => return Err(McpError::Closed),
            };
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(e) = v.get("error") {
                return Err(McpError::Remote(
                    e.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("error")
                        .to_string(),
                ));
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// The tools the server offers.
    pub fn list_tools(&mut self) -> Result<Vec<Tool>, McpError> {
        let r = self.request("tools/list", json!({}))?;
        serde_json::from_value(r.get("tools").cloned().unwrap_or(json!([])))
            .map_err(|e| McpError::Io(e.to_string()))
    }

    /// Call a tool; returns the result (content array and isError).
    pub fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, McpError> {
        self.request("tools/call", json!({"name": name, "arguments": arguments}))
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The text content of a tool result, joined.
pub fn result_text(result: &Value) -> String {
    result
        .get("content")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|c| c.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Servers configured in `<repo>/.launchpad/config.toml` under `[[mcp_servers]]`.
pub fn configured_servers(repo: &std::path::Path) -> Vec<ServerConfig> {
    #[derive(Deserialize)]
    struct Cfg {
        #[serde(default)]
        mcp_servers: Vec<ServerConfig>,
    }
    std::fs::read_to_string(repo.join(".launchpad").join("config.toml"))
        .ok()
        .and_then(|t| toml::from_str::<Cfg>(&t).ok())
        .map(|c| c.mcp_servers)
        .unwrap_or_default()
}
