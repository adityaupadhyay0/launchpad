//! Execution (EXE): run commands inside a sandbox directory with an allowlist of
//! programs, a scrubbed environment, a timeout and capped output, and create
//! isolated git worktrees to run them in.
//!
//! Honesty about isolation (EXE-08): this process-level sandbox scopes the working
//! directory and environment but does not isolate the network or the file system.
//! [`Sandbox::capabilities`] says so, and evidence bundles must record it.

use serde::{Deserialize, Serialize};
use std::io::Read;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use thiserror::Error;

/// Resource limits for one command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// Wall-clock limit in milliseconds.
    pub timeout_ms: u64,
    /// Maximum bytes kept per stream (stdout and stderr each).
    pub max_output_bytes: usize,
}

/// What may run and what environment it sees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecPolicy {
    /// Allowed program names, compared case-insensitively against the program's file
    /// stem (so `cargo` allows `cargo` and `cargo.exe`).
    pub allowed_programs: Vec<String>,
    /// Environment variables copied from the parent process; everything else is cleared.
    /// Names compare case-insensitively.
    pub env_passthrough: Vec<String>,
    /// Limits.
    pub limits: Limits,
}

impl ExecPolicy {
    /// A development default: programs `cargo`, `rustc`, `git`, `npm`, `node`, `python`,
    /// `pytest`, `go`, `make`; passthrough `PATH`, `PATHEXT`, `SystemRoot`, `ComSpec`, `TEMP`,
    /// `TMP`, `HOME`, `USERPROFILE`, `LOCALAPPDATA`, `APPDATA`, `CARGO_HOME`, `RUSTUP_HOME`,
    /// `RUSTUP_TOOLCHAIN`; timeout 600 000 ms; 1 MiB per stream.
    pub fn dev_default() -> Self {
        Self {
            allowed_programs: [
                "cargo", "rustc", "git", "npm", "node", "python", "pytest", "go", "make",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            env_passthrough: [
                "PATH",
                "PATHEXT",
                "SystemRoot",
                "ComSpec",
                "TEMP",
                "TMP",
                "HOME",
                "USERPROFILE",
                "LOCALAPPDATA",
                "APPDATA",
                "CARGO_HOME",
                "RUSTUP_HOME",
                "RUSTUP_TOOLCHAIN",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            limits: Limits {
                timeout_ms: 600_000,
                max_output_bytes: 1 << 20,
            },
        }
    }
}

/// One command to run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    /// Program name only, found on PATH; no directory separators.
    pub program: String,
    /// Arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// Working directory relative to the sandbox root; `.` by default.
    #[serde(default = "dot")]
    pub cwd: String,
    /// Extra environment variables, set after the passthrough ones.
    #[serde(default)]
    pub env: Vec<(String, String)>,
}

fn dot() -> String {
    ".".into()
}

impl CommandSpec {
    /// A command with `cwd` `.` and no extra environment.
    pub fn new(program: &str, args: &[&str]) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: dot(),
            env: vec![],
        }
    }
}

/// The result of a command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    /// Exit code; `None` when killed (timeout) or terminated by a signal.
    pub exit_code: Option<i32>,
    /// Whether the timeout fired and the process was killed.
    pub timed_out: bool,
    /// Stdout, lossy UTF-8, at most `max_output_bytes` bytes of the start of the stream.
    pub stdout: String,
    /// Stderr, same rule.
    pub stderr: String,
    /// Whether either stream was cut.
    pub truncated: bool,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,
}

impl Outcome {
    /// Exit code 0 and not timed out.
    pub fn success(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out
    }
}

/// What this sandbox actually enforces (EXE-08).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// Working directory confined to the sandbox root.
    pub cwd_scoped: bool,
    /// Environment cleared except the passthrough list.
    pub env_scrubbed: bool,
    /// Network access blocked.
    pub network_isolated: bool,
    /// Writes outside the root blocked.
    pub filesystem_isolated: bool,
}

/// Execution errors.
#[derive(Debug, Error)]
pub enum ExecError {
    /// The sandbox root is not an existing directory.
    #[error("sandbox root is not a directory: {0}")]
    BadRoot(String),
    /// The program is not on the allowlist, or contains a path separator.
    #[error("program not allowed: {0}")]
    NotAllowed(String),
    /// The working directory is absolute or contains `..`.
    #[error("working directory escapes the sandbox: {0}")]
    EscapesSandbox(String),
    /// The process could not be started.
    #[error("cannot start {program}: {source}")]
    Spawn {
        /// Program name.
        program: String,
        /// Underlying error.
        source: std::io::Error,
    },
    /// Other I/O error.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// A git command failed.
    #[error("git failed: {0}")]
    Git(String),
}

/// A directory in which commands run under a policy.
#[derive(Debug, Clone)]
pub struct Sandbox {
    root: PathBuf,
    policy: ExecPolicy,
}

impl Sandbox {
    /// Create a sandbox rooted at an existing directory.
    pub fn new(root: impl AsRef<Path>, policy: ExecPolicy) -> Result<Self, ExecError> {
        let root = root.as_ref();
        if !root.is_dir() {
            return Err(ExecError::BadRoot(root.display().to_string()));
        }
        Ok(Self {
            root: root.to_path_buf(),
            policy,
        })
    }

    /// The root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The policy.
    pub fn policy(&self) -> &ExecPolicy {
        &self.policy
    }

    /// What this sandbox enforces: cwd scoped and env scrubbed, but neither network nor
    /// file-system isolation.
    pub fn capabilities(&self) -> Capabilities {
        // EXE-08
        Capabilities {
            cwd_scoped: true,
            env_scrubbed: true,
            network_isolated: false,
            filesystem_isolated: false,
        }
    }

    /// Run a command. Checks, in order: program has no `/` or `\` and its file stem is
    /// allowed (else `NotAllowed`); `cwd` is not absolute, does not start with `/` or `\`,
    /// contains no `:` (drive letters) and has no `..` component (else `EscapesSandbox`; check
    /// all four on every platform). Then: clear the environment, copy passthrough variables that exist
    /// in this process, add `spec.env`; pipe stdout and stderr and read both on separate
    /// threads so neither can block; keep at most `max_output_bytes` of each (discard, but
    /// keep draining, the rest); wait with the timeout, polling about every 20 ms; on
    /// timeout kill the entire process tree (via [`kill_tree`]) and report
    /// `timed_out: true, exit_code: None`.
    pub fn run(&self, spec: &CommandSpec) -> Result<Outcome, ExecError> {
        // EXE-01: program has no `/` or `\` and its file stem is allowed.
        if spec.program.is_empty() || spec.program.contains('/') || spec.program.contains('\\') {
            return Err(ExecError::NotAllowed(spec.program.clone()));
        }
        let stem = Path::new(&spec.program)
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| ExecError::NotAllowed(spec.program.clone()))?;
        if !self
            .policy
            .allowed_programs
            .iter()
            .any(|p| p.eq_ignore_ascii_case(stem))
        {
            return Err(ExecError::NotAllowed(spec.program.clone()));
        }

        // EXE-02: cwd must not escape the sandbox.
        let cwd_path = Path::new(&spec.cwd);
        if cwd_path.is_absolute()
            || spec.cwd.starts_with('/')
            || spec.cwd.starts_with('\\')
            || spec.cwd.contains(':')
            || cwd_path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(ExecError::EscapesSandbox(spec.cwd.clone()));
        }

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(self.root.join(cwd_path))
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        for (k, v) in std::env::vars_os() {
            if self
                .policy
                .env_passthrough
                .iter()
                .any(|p| p.eq_ignore_ascii_case(&k.to_string_lossy()))
            {
                cmd.env(k, v);
            }
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        #[cfg(unix)]
        cmd.process_group(0);

        let start = Instant::now();
        let mut child = cmd.spawn().map_err(|source| ExecError::Spawn {
            program: spec.program.clone(),
            source,
        })?;

        let max_bytes = self.policy.limits.max_output_bytes;
        let stdout_handle = child
            .stdout
            .take()
            .map(|r| std::thread::spawn(move || read_capped(r, max_bytes)));
        let stderr_handle = child
            .stderr
            .take()
            .map(|r| std::thread::spawn(move || read_capped(r, max_bytes)));

        let timeout = Duration::from_millis(self.policy.limits.timeout_ms);
        let (exit_code, timed_out) = loop {
            if let Some(status) = child.try_wait()? {
                break (status.code(), false);
            }
            if start.elapsed() >= timeout {
                kill_tree(&mut child);
                break (None, true);
            }
            std::thread::sleep(Duration::from_millis(20));
        };

        let (stdout_bytes, stdout_trunc) = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let (stderr_bytes, stderr_trunc) = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        Ok(Outcome {
            exit_code,
            timed_out,
            stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
            stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
            truncated: stdout_trunc || stderr_trunc,
            duration_ms: start.elapsed().as_millis() as u64,
        })
    }
}

/// Kill `child` and all of its descendant processes, then reap `child`, ignoring errors.
pub fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let _ = Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let pgid = format!("-{}", child.id());
        let _ = Command::new("kill")
            .args(["-KILL", "--", &pgid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn read_capped<R: Read>(mut reader: R, max_bytes: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if kept.len() < max_bytes {
                    let take = n.min(max_bytes - kept.len());
                    kept.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (kept, truncated)
}

/// Create a detached git worktree of `rev` at `dest` (`git -C repo worktree add --detach dest rev`).
/// `dest` must not exist yet. Returns `dest`.
pub fn worktree_add(repo: &Path, rev: &str, dest: &Path) -> Result<PathBuf, ExecError> {
    if dest.exists() {
        return Err(ExecError::Git(format!(
            "destination already exists: {}",
            dest.display()
        )));
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "add", "--detach"])
        .arg(dest)
        .arg(rev)
        .output()?;
    if !output.status.success() {
        return Err(ExecError::Git(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(dest.to_path_buf())
}

/// Remove a worktree created by [`worktree_add`] (`git -C repo worktree remove --force dest`).
pub fn worktree_remove(repo: &Path, dest: &Path) -> Result<(), ExecError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "remove", "--force"])
        .arg(dest)
        .output()?;
    if !output.status.success() {
        return Err(ExecError::Git(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(())
}
