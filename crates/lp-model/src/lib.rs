//! Model gateway (MOD): one interface over model providers, so Launchpad stays
//! model-agnostic (MOD-01) and can route each stage to a different model (MOD-02).
//!
//! Providers in this crate:
//! - [`AgyGateway`]: runs the unmodified Antigravity CLI (`agy -p`) as a subprocess.
//!   Antigravity's terms allow calling its CLI from another harness; Launchpad never
//!   reads or reuses Antigravity's credentials and never proxies raw model calls.
//! - [`ScriptedGateway`]: deterministic responses for tests, optionally writing files to
//!   simulate an editing agent.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;
use thiserror::Error;

/// Pipeline stage a model call serves (MOD-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Understanding a request and producing a plan.
    Plan,
    /// Editing code.
    Implement,
    /// Reviewing a change.
    Review,
}

/// What the model may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Read and answer only.
    ReadOnly,
    /// May edit files in `workdir`.
    Edit,
}

/// One model call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRequest {
    /// Stage served.
    pub stage: Stage,
    /// Model identifier understood by the provider.
    pub model: String,
    /// The full prompt.
    pub prompt: String,
    /// Mode.
    pub mode: Mode,
    /// Working directory for the call (required for `Edit`).
    pub workdir: Option<PathBuf>,
    /// Timeout in seconds.
    pub timeout_s: u64,
}

/// Token usage of one call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Input tokens.
    #[serde(default)]
    pub input_tokens: u64,
    /// Output tokens.
    #[serde(default)]
    pub output_tokens: u64,
    /// Thinking tokens.
    #[serde(default)]
    pub thinking_tokens: u64,
    /// Input tokens served from cache.
    #[serde(default)]
    pub cache_read_tokens: u64,
}

/// One model answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelResponse {
    /// The answer text.
    pub text: String,
    /// Provider status (e.g. `SUCCESS`).
    pub status: String,
    /// Usage.
    pub usage: Usage,
    /// Actions the provider refused (e.g. blocked shell commands).
    pub denied_actions: Vec<String>,
    /// Provider name, e.g. `agy`, `scripted`.
    pub provider: String,
    /// Model used.
    pub model: String,
}

/// Gateway errors.
#[derive(Debug, Error)]
pub enum ModelError {
    /// The provider process could not be started.
    #[error("cannot start provider: {0}")]
    Spawn(String),
    /// The provider failed or returned an unusable answer.
    #[error("provider failed: {0}")]
    Provider(String),
    /// The provider timed out.
    #[error("provider timed out after {0} s")]
    Timeout(u64),
    /// An `Edit` request without a working directory.
    #[error("edit requests need a working directory")]
    NoWorkdir,
    /// A scripted gateway ran out of responses.
    #[error("no scripted response left")]
    Exhausted,
}

impl ModelError {
    /// True when the provider ran out of time mid-turn: its edits may still be complete, so the
    /// attempt is verified rather than thrown away.
    pub fn is_timeout(&self) -> bool {
        match self {
            ModelError::Timeout(_) => true,
            ModelError::Provider(msg) => {
                let m = msg.to_ascii_lowercase();
                m.contains("deadline_exceeded")
                    || m.contains("print timeout")
                    || m.contains("timed out")
            }
            _ => false,
        }
    }

    /// True when the provider refused for quota or rate limits: another model, possibly from
    /// another quota pool, may still answer.
    pub fn is_quota(&self) -> bool {
        let ModelError::Provider(msg) = self else {
            return false;
        };
        let m = msg.to_ascii_lowercase();
        m.contains("resource_exhausted")
            || m.contains("quota")
            || m.contains("rate limit")
            || m.contains("usage limit")
            || m.contains("overloaded")
            || m.contains("(code 429)")
            || m.contains("status 429")
    }
}

/// A model provider.
pub trait ModelGateway: Send + Sync {
    /// Provider name.
    fn name(&self) -> &str;
    /// Perform one call.
    fn complete(&self, request: &ModelRequest) -> Result<ModelResponse, ModelError>;
}

/// Which model serves which stage (MOD-02).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Router {
    /// Model for planning.
    pub plan: String,
    /// Implementation models, cheapest first; attempt `n` (0-based) uses
    /// `implement[min(n, len - 1)]`.
    pub implement: Vec<String>,
    /// Model for review.
    pub review: String,
}

impl Router {
    /// Model for a stage and attempt. `implement` must be non-empty for `Implement`
    /// (an empty list falls back to `plan`).
    pub fn model_for(&self, stage: Stage, attempt: usize) -> &str {
        // MOD-02
        match stage {
            Stage::Plan => &self.plan,
            Stage::Implement => {
                if self.implement.is_empty() {
                    &self.plan
                } else {
                    &self.implement[attempt.min(self.implement.len() - 1)]
                }
            }
            Stage::Review => &self.review,
        }
    }
}

#[derive(Deserialize)]
struct AgyRawOutput {
    status: String,
    response: String,
    #[serde(default)]
    usage: Usage,
    #[serde(default)]
    denied_actions: Vec<serde_json::Value>,
}

/// Parse `agy --output-format json` stdout. Fields: `status` (string), `response` (string),
/// `usage` (object with the [`Usage`] fields, all optional), `denied_actions` (optional
/// array; string entries are kept as they are, any other entry as compact JSON — agy reports
/// denied tool calls as objects). Anything before the first `{` is ignored. `provider` is `agy`, `model`
/// is the given model. Missing `status` or `response`, or invalid JSON → `Provider` error
/// that quotes the start of the output.
pub fn parse_agy_output(stdout: &str, model: &str) -> Result<ModelResponse, ModelError> {
    let start = stdout
        .find('{')
        .ok_or_else(|| ModelError::Provider("no JSON object found in output".to_string()))?;
    let mut iter = serde_json::Deserializer::from_str(&stdout[start..]).into_iter::<AgyRawOutput>();
    let raw = iter
        .next()
        .ok_or_else(|| ModelError::Provider("empty JSON output".to_string()))?
        .map_err(|e| {
            let head: String = stdout[start..].chars().take(300).collect();
            ModelError::Provider(format!("{e} in output: {head}"))
        })?;
    Ok(ModelResponse {
        text: raw.response,
        status: raw.status,
        usage: raw.usage,
        denied_actions: raw
            .denied_actions
            .into_iter()
            .map(|v| match v {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            })
            .collect(),
        provider: "agy".to_string(),
        model: model.to_string(),
    })
}

/// Extract the first JSON object from model text: prefer the contents of the first
/// fenced block that starts with ```` ```json ```` if it parses; otherwise, trying each `{`
/// in order, the first balanced `{...}` that parses as JSON (braces inside JSON strings,
/// with escapes, do not count). `None` if nothing parses.
pub fn extract_json(text: &str) -> Option<Value> {
    if let Some(fence_start) = text.find("```json") {
        let after_fence = &text[fence_start + "```json".len()..];
        if let Some(fence_end) = after_fence.find("```") {
            let candidate = after_fence[..fence_end].trim();
            if let Ok(val) = serde_json::from_str::<Value>(candidate) {
                return Some(val);
            }
        }
    }

    for (start, ch) in text.char_indices() {
        if ch != '{' {
            continue;
        }
        let mut depth: usize = 0;
        let mut in_string = false;
        let mut escaped = false;
        for (rel_idx, c) in text[start..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if in_string {
                if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    in_string = false;
                }
            } else if c == '"' {
                in_string = true;
            } else if c == '{' {
                depth += 1;
            } else if c == '}' {
                depth -= 1;
                if depth == 0 {
                    let slice = &text[start..start + rel_idx + c.len_utf8()];
                    if let Ok(val) = serde_json::from_str::<Value>(slice) {
                        return Some(val);
                    }
                    break;
                }
            }
        }
    }
    None
}

/// The Antigravity CLI as a provider.
#[derive(Debug, Clone)]
pub struct AgyGateway {
    /// Program to run, normally `agy`.
    pub program: String,
}

impl AgyGateway {
    /// Arguments for a request, in this order:
    /// `-p <prompt> --mode <plan|accept-edits> --model <model> --output-format json --print-timeout <timeout_s>s`
    /// (`ReadOnly` → `plan`, `Edit` → `accept-edits`).
    pub fn args(request: &ModelRequest) -> Vec<String> {
        let mode = match request.mode {
            Mode::ReadOnly => "plan",
            Mode::Edit => "accept-edits",
        };
        vec![
            "-p".to_string(),
            request.prompt.clone(),
            "--mode".to_string(),
            mode.to_string(),
            "--model".to_string(),
            request.model.clone(),
            "--output-format".to_string(),
            "json".to_string(),
            "--print-timeout".to_string(),
            format!("{}s", request.timeout_s),
        ]
    }
}

impl ModelGateway for AgyGateway {
    fn name(&self) -> &str {
        "agy"
    }

    /// Run `program` with [`AgyGateway::args`] in `workdir` (or the current directory for
    /// `ReadOnly` without one); `Edit` without `workdir` → `NoWorkdir`. Kill it after
    /// `timeout_s + 30` seconds (→ `Timeout`). Non-zero exit → `Provider(stderr)`.
    /// Parse stdout with [`parse_agy_output`].
    fn complete(&self, request: &ModelRequest) -> Result<ModelResponse, ModelError> {
        let stdout_str = run_cli_process(&self.program, &Self::args(request), request)?;
        parse_agy_output(&stdout_str, &request.model)
    }
}

fn run_cli_process(
    program: &str,
    args: &[String],
    request: &ModelRequest,
) -> Result<String, ModelError> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    if request.mode == Mode::Edit && request.workdir.is_none() {
        return Err(ModelError::NoWorkdir);
    }

    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = &request.workdir {
        cmd.current_dir(dir);
    }

    let mut child = cmd.spawn().map_err(|e| ModelError::Spawn(e.to_string()))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let stdout_handle = std::thread::spawn(move || -> String {
        let mut buf = String::new();
        if let Some(mut out) = stdout {
            let _ = out.read_to_string(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || -> String {
        let mut buf = String::new();
        if let Some(mut err) = stderr {
            let _ = err.read_to_string(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + Duration::from_secs(request.timeout_s.saturating_add(30));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(ModelError::Timeout(request.timeout_s));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(ModelError::Provider(e.to_string()));
            }
        }
    };

    let stdout_str = stdout_handle.join().unwrap_or_default();
    let stderr_str = stderr_handle.join().unwrap_or_default();
    if !status.success() {
        return Err(ModelError::Provider(stderr_str));
    }
    Ok(stdout_str)
}

#[derive(Deserialize)]
struct ClaudeRawUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
}

#[derive(Deserialize)]
struct ClaudeRawOutput {
    #[serde(default)]
    result: String,
    #[serde(default)]
    is_error: bool,
    #[serde(default)]
    subtype: String,
    #[serde(default)]
    usage: Option<ClaudeRawUsage>,
    #[serde(default)]
    permission_denials: Vec<serde_json::Value>,
}

/// Parse `claude -p --output-format json` stdout.
pub fn parse_claude_output(stdout: &str, model: &str) -> Result<ModelResponse, ModelError> {
    let start = stdout
        .find('{')
        .ok_or_else(|| ModelError::Provider("no JSON object found in output".to_string()))?;
    let mut iter =
        serde_json::Deserializer::from_str(&stdout[start..]).into_iter::<ClaudeRawOutput>();
    let raw = iter
        .next()
        .ok_or_else(|| ModelError::Provider("empty JSON output".to_string()))?
        .map_err(|e| {
            let head: String = stdout[start..].chars().take(300).collect();
            ModelError::Provider(format!("{e} in output: {head}"))
        })?;
    let usage = raw.usage.map_or_else(Usage::default, |u| Usage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        thinking_tokens: 0,
        cache_read_tokens: u.cache_read_input_tokens,
    });
    let status = if raw.is_error {
        format!("ERROR: {}", raw.subtype)
    } else {
        "SUCCESS".to_string()
    };
    Ok(ModelResponse {
        text: raw.result,
        status,
        usage,
        denied_actions: raw
            .permission_denials
            .into_iter()
            .map(|v| match v {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            })
            .collect(),
        provider: "claude-code".to_string(),
        model: model.to_string(),
    })
}

/// The Claude Code CLI as a provider.
#[derive(Debug, Clone)]
pub struct ClaudeCodeGateway {
    /// Program to run, normally `claude`.
    pub program: String,
}

impl ClaudeCodeGateway {
    /// Arguments for a request, in this order:
    /// `-p <prompt> --output-format json --permission-mode <plan|acceptEdits> --model <model>`
    /// (`ReadOnly` → `plan`, `Edit` → `acceptEdits`).
    pub fn args(request: &ModelRequest) -> Vec<String> {
        let mode = match request.mode {
            Mode::ReadOnly => "plan",
            Mode::Edit => "acceptEdits",
        };
        vec![
            "-p".to_string(),
            request.prompt.clone(),
            "--output-format".to_string(),
            "json".to_string(),
            "--permission-mode".to_string(),
            mode.to_string(),
            "--model".to_string(),
            request.model.clone(),
            // Launchpad governs the worker; it must not inherit the repository's own Claude Code
            // project settings (which belong to whoever works in the repository).
            "--setting-sources".to_string(),
            "user".to_string(),
        ]
    }
}

impl ModelGateway for ClaudeCodeGateway {
    fn name(&self) -> &str {
        "claude-code"
    }

    /// Run `program` with [`ClaudeCodeGateway::args`] in `workdir` (or the current directory for
    /// `ReadOnly` without one); `Edit` without `workdir` → `NoWorkdir`. Kill it after
    /// `timeout_s + 30` seconds (→ `Timeout`). Non-zero exit → `Provider(stderr)`.
    /// Parse stdout with [`parse_claude_output`].
    fn complete(&self, request: &ModelRequest) -> Result<ModelResponse, ModelError> {
        let stdout_str = run_cli_process(&self.program, &Self::args(request), request)?;
        parse_claude_output(&stdout_str, &request.model)
    }
}

/// Return a [`ModelGateway`] for the given worker name (`agy` or `claude`).
pub fn gateway_for(worker: &str) -> Result<Box<dyn ModelGateway>, ModelError> {
    let base: Box<dyn ModelGateway> = match worker {
        "agy" => Box::new(AgyGateway {
            program: "agy".to_string(),
        }),
        "claude" => Box::new(ClaudeCodeGateway {
            program: "claude".to_string(),
        }),
        _ => {
            return Err(ModelError::Provider(format!(
                "unknown worker {worker} (use agy or claude)"
            )));
        }
    };
    Ok(Box::new(RoutedGateway { base }))
}

/// Routes each request by a worker prefix on its model name, so one model ladder can mix
/// workers and their quota pools: `claude-code:sonnet` runs `sonnet` through the Claude Code
/// CLI, `agy:gemini-4-carbon-high` through Antigravity; an unprefixed model uses the base worker.
pub struct RoutedGateway {
    /// Worker for unprefixed models.
    pub base: Box<dyn ModelGateway>,
}

/// Split `worker:model` into its worker and model (`None` worker when unprefixed).
pub fn split_worker(model: &str) -> (Option<&str>, &str) {
    for w in ["claude-code", "agy"] {
        if let Some(rest) = model.strip_prefix(w).and_then(|r| r.strip_prefix(':')) {
            return (Some(w), rest);
        }
    }
    (None, model)
}

impl ModelGateway for RoutedGateway {
    fn name(&self) -> &str {
        self.base.name()
    }

    fn complete(&self, request: &ModelRequest) -> Result<ModelResponse, ModelError> {
        match split_worker(&request.model) {
            (None, _) => self.base.complete(request),
            (Some(worker), model) => {
                let mut req = request.clone();
                req.model = model.to_string();
                match worker {
                    "claude-code" => ClaudeCodeGateway {
                        program: "claude".to_string(),
                    }
                    .complete(&req),
                    _ => AgyGateway {
                        program: "agy".to_string(),
                    }
                    .complete(&req),
                }
            }
        }
    }
}

/// A scripted reply: the text to return, and files to write (relative to the request's
/// `workdir`) before returning, to simulate an editing agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptedReply {
    /// Response text.
    pub text: String,
    /// `(relative path, content)` pairs written for `Edit` requests.
    pub writes: Vec<(String, String)>,
}

/// Deterministic gateway for tests.
#[derive(Debug, Default)]
pub struct ScriptedGateway {
    replies: Mutex<VecDeque<ScriptedReply>>,
    calls: Mutex<Vec<ModelRequest>>,
}

impl ScriptedGateway {
    /// A gateway that returns `replies` in order.
    pub fn new(replies: Vec<ScriptedReply>) -> Self {
        Self {
            replies: Mutex::new(VecDeque::from(replies)),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Every request received so far, in order.
    pub fn calls(&self) -> Vec<ModelRequest> {
        self.calls
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

impl ModelGateway for ScriptedGateway {
    fn name(&self) -> &str {
        "scripted"
    }

    /// Record the request; pop the next reply (none left → `Exhausted`); for `Edit` requests
    /// write its files under `workdir` (creating parent directories; no workdir → `NoWorkdir`);
    /// return status `SUCCESS`, usage `input_tokens` = prompt length in bytes,
    /// `output_tokens` = text length in bytes, provider `scripted`, the request's model.
    fn complete(&self, request: &ModelRequest) -> Result<ModelResponse, ModelError> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(request.clone());
        }

        let reply = self
            .replies
            .lock()
            .map_err(|e| ModelError::Provider(e.to_string()))?
            .pop_front()
            .ok_or(ModelError::Exhausted)?;

        if request.mode == Mode::Edit {
            let workdir = request.workdir.as_ref().ok_or(ModelError::NoWorkdir)?;
            for (rel_path, content) in &reply.writes {
                let full_path = workdir.join(rel_path);
                if let Some(parent) = full_path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| ModelError::Provider(e.to_string()))?;
                }
                std::fs::write(&full_path, content)
                    .map_err(|e| ModelError::Provider(e.to_string()))?;
            }
        }

        Ok(ModelResponse {
            text: reply.text.clone(),
            status: "SUCCESS".to_string(),
            usage: Usage {
                input_tokens: request.prompt.len() as u64,
                output_tokens: reply.text.len() as u64,
                thinking_tokens: 0,
                cache_read_tokens: 0,
            },
            denied_actions: Vec::new(),
            provider: "scripted".to_string(),
            model: request.model.clone(),
        })
    }
}

#[cfg(test)]
mod routing_tests {
    use super::split_worker;

    #[test]
    fn a_ladder_can_mix_workers() {
        assert_eq!(
            split_worker("claude-code:sonnet"),
            (Some("claude-code"), "sonnet")
        );
        assert_eq!(
            split_worker("agy:gemini-4-carbon-high"),
            (Some("agy"), "gemini-4-carbon-high")
        );
        assert_eq!(
            split_worker("claude-sonnet-5-5-high"),
            (None, "claude-sonnet-5-5-high")
        );
    }
}
