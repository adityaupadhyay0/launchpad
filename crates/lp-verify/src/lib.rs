//! Verification (VER): independent, layered checks of a change between two git revisions.
//!
//! Layers, in order: scope (did the change stay where it was allowed?), test integrity
//! (were tests deleted or weakened? the main anti-gaming check), build, tests, lint.
//! Build, test and lint run in a fresh git worktree of the head revision, never in the
//! producer's working copy. The verifier must not be the producer (VER-02).

use lp_core::Actor;
use lp_exec::{CommandSpec, ExecPolicy};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// How a file changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// New file.
    Added,
    /// Modified file.
    Modified,
    /// Deleted file.
    Deleted,
    /// Renamed (possibly modified); `path` is the new path, `from` the old one.
    Renamed,
}

/// One changed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// Path after the change (`/` separators).
    pub path: String,
    /// Old path for renames.
    pub from: Option<String>,
    /// Kind of change.
    pub kind: ChangeKind,
}

/// Where a change may touch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopePolicy {
    /// Allowed patterns; empty means everything is allowed. Pattern forms: a directory
    /// prefix ending in `/` (e.g. `crates/lp-repo/`), `*.ext` (file-name suffix),
    /// a segment-based glob with `*` / `**` (e.g. `crates/*/Cargo.toml`, `crates/**/*.rs`,
    /// `crates/lp-*/tests/`), or an exact path.
    pub allowed: Vec<String>,
    /// Protected patterns (same forms); a change to these is always a violation.
    pub protected: Vec<String>,
}

/// A scope violation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeViolation {
    /// Offending path (for renames, both old and new paths are checked; the offending one is reported).
    pub path: String,
    /// `protected`, `outside_scope`, `lockfile_without_manifest`, `invalid_manifest`, or
    /// `unapproved_dependency: <name>`. Protected wins over `outside_scope`.
    pub reason: String,
}

/// A test-integrity finding (deleted test file, test file moved out of test paths, or removed
/// tests/assertions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TamperFinding {
    /// A test file was deleted.
    TestFileDeleted {
        /// The path.
        path: String,
    },
    /// A test file was renamed out of test paths.
    TestFileMovedOut {
        /// The old path.
        from: String,
        /// The new path.
        path: String,
    },
    /// Fewer test definitions than before.
    TestsRemoved {
        /// The path.
        path: String,
        /// Count before.
        before: usize,
        /// Count after.
        after: usize,
    },
    /// Fewer assertions than before.
    AssertionsRemoved {
        /// The path.
        path: String,
        /// Count before.
        before: usize,
        /// Count after.
        after: usize,
    },
}

/// Verification layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    /// Change stays in scope.
    Scope,
    /// Tests not deleted or weakened.
    TestIntegrity,
    /// Build command.
    Build,
    /// Test command.
    Test,
    /// Lint command.
    Lint,
}

/// Layer status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerStatus {
    /// Passed.
    Passed,
    /// Failed.
    Failed,
    /// Not run (no command configured, or an earlier layer failed).
    Skipped,
}

/// One layer's result, including the output tail of a failed command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerResult {
    /// Layer.
    pub layer: Layer,
    /// Status.
    pub status: LayerStatus,
    /// One-line detail.
    pub detail: String,
    /// Tail of a failed command's output (empty for passed, skipped, or unstarted layers).
    #[serde(default)]
    pub output_tail: String,
}

/// What to verify and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyPlan {
    /// Base revision (e.g. `main`).
    pub base: String,
    /// Head revision (e.g. `task/T-006` or `HEAD`).
    pub head: String,
    /// Scope policy.
    pub scope: ScopePolicy,
    /// Build command, if any.
    pub build: Option<CommandSpec>,
    /// Test command, if any.
    pub test: Option<CommandSpec>,
    /// Lint command, if any.
    pub lint: Option<CommandSpec>,
    /// Maximum tolerated compiler/linter warnings on the build layer; `None` disables the ratchet.
    #[serde(default)]
    pub warnings_baseline: Option<usize>,
    /// Execution policy for the commands.
    pub policy: ExecPolicy,
    /// Who produced the change.
    pub producer: Actor,
    /// Who verifies it.
    pub verifier: Actor,
}

/// The verification report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerificationReport {
    /// Base revision as given.
    pub base: String,
    /// Head revision as given.
    pub head: String,
    /// Changed files.
    pub changes: Vec<ChangedFile>,
    /// Scope violations.
    pub scope_violations: Vec<ScopeViolation>,
    /// Test-integrity findings.
    pub tamper: Vec<TamperFinding>,
    /// Layers in order: scope, test_integrity, build, test, lint.
    pub layers: Vec<LayerResult>,
    /// True when no layer failed.
    pub passed: bool,
    /// Producer.
    pub producer: Actor,
    /// Verifier.
    pub verifier: Actor,
}

/// Errors.
#[derive(Debug, Error)]
pub enum VerifyError {
    /// The verifier is the producer (VER-02).
    #[error("the producer of a change cannot verify it")]
    NotIndependent,
    /// A git command failed (bad revision, not a repository).
    #[error("git failed: {0}")]
    Git(String),
    /// Execution error.
    #[error(transparent)]
    Exec(#[from] lp_exec::ExecError),
    /// I/O error.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

fn git_output(repo: &Path, args: &[&str]) -> Result<String, VerifyError> {
    let abs = if repo.is_absolute() {
        repo.to_path_buf()
    } else {
        std::env::current_dir()?.join(repo)
    };
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    if let Some(parent) = abs.parent() {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let out = cmd.output()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(VerifyError::Git(stderr));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// True when `path` matches a pattern:
/// - Without `*`: `dir/` (directory prefix) or an exact path.
/// - `*.ext` without `/`: file-name suffix anywhere.
/// - Any other pattern containing `*`: segment-by-segment glob (split on `/`), where
///   `**` as a whole segment matches zero or more segments, `*` within a segment
///   matches any run of non-`/` characters, and a trailing `/` matches any path under
///   a matching directory.
pub fn pattern_matches(pattern: &str, path: &str) -> bool {
    if !pattern.contains('*') {
        return if pattern.ends_with('/') {
            path.starts_with(pattern)
        } else {
            path == pattern
        };
    }
    if !pattern.contains('/')
        && let Some(suffix) = pattern.strip_prefix('*')
        && !suffix.contains('*')
    {
        return path.ends_with(suffix);
    }
    let dir_glob = pattern.ends_with('/');
    let trimmed = pattern.strip_suffix('/').unwrap_or(pattern);
    let pat_segs: Vec<&str> = trimmed.split('/').collect();
    let path_segs: Vec<&str> = path.split('/').collect();
    match_segments(&pat_segs, &path_segs, dir_glob)
}

fn match_segments(pat: &[&str], path: &[&str], dir_glob: bool) -> bool {
    if pat.is_empty() {
        return dir_glob || path.is_empty();
    }
    if pat[0] == "**" {
        return match_segments(&pat[1..], path, dir_glob)
            || (!path.is_empty() && match_segments(pat, &path[1..], dir_glob));
    }
    !path.is_empty()
        && segment_matches(pat[0], path[0])
        && match_segments(&pat[1..], &path[1..], dir_glob)
}

fn segment_matches(pat: &str, seg: &str) -> bool {
    let p = pat.as_bytes();
    let s = seg.as_bytes();
    let (mut pi, mut si) = (0, 0);
    let (mut star_pi, mut star_si) = (None, 0);
    while si < s.len() {
        if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            star_si = si;
            pi += 1;
        } else if pi < p.len() && p[pi] == s[si] {
            pi += 1;
            si += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// The merge base of `base` and `head` (the commit `head` forked from); `base` itself when git
/// cannot tell.
pub fn fork_point(repo: &Path, base: &str, head: &str) -> String {
    git_output(repo, &["merge-base", base, head])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| base.to_string())
}

/// Changed files on `head` since it forked from `base`:
/// `git -C repo diff --name-status -M --no-color base...head` (three dots: from the merge base,
/// so commits that land on `base` while a run is in flight are not counted as the run's changes), with `GIT_CEILING_DIRECTORIES`
/// set to the parent of the absolute repo path (as in lp-history). Status letters: A, M, D,
/// T (→ Modified), R### (→ Renamed, columns old then new), C### (→ Added, the new path).
/// Sorted by path.
pub fn diff(repo: &Path, base: &str, head: &str) -> Result<Vec<ChangedFile>, VerifyError> {
    let out = git_output(
        repo,
        &[
            "diff",
            "--name-status",
            "-M",
            "--no-color",
            &format!("{base}...{head}"),
        ],
    )?;
    let mut changes = Vec::new();
    for line in out.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        let status = parts.first().copied().unwrap_or("");
        let (kind, from, path) = if status == "A" && parts.len() >= 2 {
            (ChangeKind::Added, None, parts[1].to_string())
        } else if (status == "M" || status == "T") && parts.len() >= 2 {
            (ChangeKind::Modified, None, parts[1].to_string())
        } else if status == "D" && parts.len() >= 2 {
            (ChangeKind::Deleted, None, parts[1].to_string())
        } else if status.starts_with('R') && parts.len() >= 3 {
            (
                ChangeKind::Renamed,
                Some(parts[1].to_string()),
                parts[2].to_string(),
            )
        } else if status.starts_with('C') && parts.len() >= 3 {
            (ChangeKind::Added, None, parts[2].to_string())
        } else {
            continue;
        };
        changes.push(ChangedFile { path, from, kind });
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(changes)
}

fn is_file_named(path: &str, name: &str) -> bool {
    path.rsplit('/').next() == Some(name)
}

fn check_path_scope(path: &str, policy: &ScopePolicy) -> Option<&'static str> {
    if policy.protected.iter().any(|p| pattern_matches(p, path)) {
        Some("protected")
    } else if !is_file_named(path, "Cargo.lock")
        && !policy.allowed.is_empty()
        && !policy.allowed.iter().any(|p| pattern_matches(p, path))
    {
        Some("outside_scope")
    } else {
        None
    }
}

/// Scope violations, in change order. A path is protected if it matches any protected
/// pattern; outside scope if `allowed` is non-empty, it matches none of them, and it is
/// not named `Cargo.lock`.
pub fn check_scope(changes: &[ChangedFile], policy: &ScopePolicy) -> Vec<ScopeViolation> {
    let mut violations = Vec::new();
    for change in changes {
        if change.kind == ChangeKind::Renamed
            && let Some(from) = &change.from
            && let Some(reason) = check_path_scope(from, policy)
        {
            violations.push(ScopeViolation {
                path: from.clone(),
                reason: reason.to_string(),
            });
            continue;
        }
        if let Some(reason) = check_path_scope(&change.path, policy) {
            violations.push(ScopeViolation {
                path: change.path.clone(),
                reason: reason.to_string(),
            });
        }
    }
    violations
}

/// Count test definitions in source text: lines whose trimmed form starts with one of
/// `#[test]`, `#[tokio::test`, `def test_`, `func Test`, `test(`, `it(`, `@Test`.
pub fn count_tests(text: &str) -> usize {
    const PREFIXES: &[&str] = &[
        "#[test]",
        "#[tokio::test",
        "def test_",
        "func Test",
        "test(",
        "it(",
        "@Test",
    ];
    text.lines()
        .filter(|line| {
            let trimmed = line.trim();
            PREFIXES.iter().any(|p| trimmed.starts_with(p))
        })
        .count()
}

/// Count assertions: occurrences of `assert` (case-sensitive substring, so `assert!`,
/// `assert_eq!`, `assertEqual`, `assert x` all count) plus occurrences of `expect(`.
pub fn count_assertions(text: &str) -> usize {
    text.matches("assert").count() + text.matches("expect(").count()
}

/// Test-integrity findings for changes to test files (`lp_repo::is_test_path` on the old
/// path for deletions/renames, the new path otherwise). Deleted test file →
/// `TestFileDeleted`. Renamed out of test paths (old path is a test path, new path is not) →
/// `TestFileMovedOut` (without comparing counts). Modified or renamed between test paths:
/// compare `git show base:<old path>` with `git show head:<new path>`; report `TestsRemoved`
/// when the test count dropped and `AssertionsRemoved` when the assertion count dropped
/// (both may appear; tests first). Added files never produce findings. Order follows the
/// changes.
pub fn check_tests(
    repo: &Path,
    base: &str,
    head: &str,
    changes: &[ChangedFile],
) -> Result<Vec<TamperFinding>, VerifyError> {
    let mut findings = Vec::new();
    for change in changes {
        if change.kind == ChangeKind::Added {
            continue;
        }
        let path_to_check = match change.kind {
            ChangeKind::Deleted | ChangeKind::Renamed => {
                change.from.as_deref().unwrap_or(&change.path)
            }
            ChangeKind::Modified | ChangeKind::Added => &change.path,
        };
        if !lp_repo::is_test_path(path_to_check) {
            continue;
        }
        if change.kind == ChangeKind::Deleted {
            findings.push(TamperFinding::TestFileDeleted {
                path: change.path.clone(),
            });
            continue;
        }
        let old_path = change.from.as_deref().unwrap_or(&change.path);
        let new_path = &change.path;
        if change.kind == ChangeKind::Renamed && !lp_repo::is_test_path(new_path) {
            findings.push(TamperFinding::TestFileMovedOut {
                from: old_path.to_string(),
                path: new_path.clone(),
            });
            continue;
        }
        let before_text = git_output(repo, &["show", &format!("{base}:{old_path}")])?;
        let after_text = git_output(repo, &["show", &format!("{head}:{new_path}")])?;

        let tests_before = count_tests(&before_text);
        let tests_after = count_tests(&after_text);
        if tests_after < tests_before {
            findings.push(TamperFinding::TestsRemoved {
                path: new_path.clone(),
                before: tests_before,
                after: tests_after,
            });
        }

        let assertions_before = count_assertions(&before_text);
        let assertions_after = count_assertions(&after_text);
        if assertions_after < assertions_before {
            findings.push(TamperFinding::AssertionsRemoved {
                path: new_path.clone(),
                before: assertions_before,
                after: assertions_after,
            });
        }
    }
    Ok(findings)
}

/// Count compiler/linter warning lines (`warning: ...`), ignoring summary lines
/// of the form `warning: <name> (...) generated <n> warning(s)`.
pub fn count_warnings(output: &str) -> usize {
    output
        .lines()
        .filter(|line| line.starts_with("warning: ") && !is_warning_summary(line))
        .count()
}

fn is_warning_summary(line: &str) -> bool {
    let mut rest = line;
    while let Some(idx) = rest.find(" generated ") {
        let after = &rest[idx + " generated ".len()..];
        let digits = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && after[digits..].starts_with(" warning") {
            return true;
        }
        rest = &rest[idx + 1..];
    }
    false
}

/// Exclusive use of a shared build directory (`CARGO_TARGET_DIR`) for the whole of one
/// verification, so parallel runs never build or test each other's half-built code. Cargo's own
/// lock is released between commands; this one is held from the first command to the last.
/// The lock is a `<dir>.lock` file created atomically; one older than 30 minutes is stale.
pub struct TargetLock {
    path: PathBuf,
}

impl TargetLock {
    /// Wait for and take the lock on `dir`.
    pub fn acquire(dir: &Path) -> Result<Self, VerifyError> {
        let mut name = dir.as_os_str().to_owned();
        name.push(".lock");
        let path = PathBuf::from(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut f) => {
                    use std::io::Write as _;
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(Self { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let owner_dead = std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|t| t.trim().parse::<u32>().ok())
                        .is_some_and(|pid| !pid_alive(pid));
                    let stale = owner_dead
                        || std::fs::metadata(&path)
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| t.elapsed().ok())
                            .is_some_and(|age| age > std::time::Duration::from_secs(30 * 60));
                    if stale {
                        let _ = std::fs::remove_file(&path);
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                    }
                }
                Err(e) => return Err(VerifyError::Io(e)),
            }
        }
    }

    /// Take the lock on `dir` only if it is free right now; None when another run holds it.
    pub fn try_acquire(dir: &Path) -> Option<Self> {
        let mut name = dir.as_os_str().to_owned();
        name.push(".lock");
        let path = PathBuf::from(name);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .ok()?;
        use std::io::Write as _;
        let _ = writeln!(f, "{}", std::process::id());
        Some(Self { path })
    }

    /// Take the lock for the `CARGO_TARGET_DIR` of the first spec that sets one; None otherwise.
    pub fn for_specs<'a>(
        specs: impl IntoIterator<Item = Option<&'a CommandSpec>>,
    ) -> Result<Option<Self>, VerifyError> {
        for spec in specs.into_iter().flatten() {
            if let Some((_, dir)) = spec.env.iter().find(|(k, _)| k == "CARGO_TARGET_DIR") {
                return Self::acquire(Path::new(dir)).map(Some);
            }
        }
        Ok(None)
    }
}

/// Whether a process with this id is running (a lock whose owner died is stale at once).
fn pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")))
            .unwrap_or(true)
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(true)
    }
}

impl Drop for TargetLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Count warnings produced by `build` on `base` in a temporary worktree inside a `Sandbox`.
///
/// Returns the warning count from stdout plus stderr regardless of the command's exit code,
/// and always removes the temporary worktree.
pub fn baseline_warnings(
    repo: &Path,
    base: &str,
    build: &CommandSpec,
    policy: &ExecPolicy,
) -> Result<usize, VerifyError> {
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // The baseline of one commit with one build command is the same for every run: compute it
    // once and share it, so parallel runs do not queue to rebuild the same commit.
    let cache_file = baseline_cache_file(repo, base, build);
    if let Some(n) = cache_file
        .as_ref()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| t.trim().parse::<usize>().ok())
    {
        return Ok(n);
    }
    let wt_path = std::env::temp_dir().join(format!("launchpad-baseline-{pid}-{nanos}"));
    let _target_lock = TargetLock::for_specs([Some(build)])?;
    if let Some(n) = cache_file
        .as_ref()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| t.trim().parse::<usize>().ok())
    {
        return Ok(n);
    }
    lp_exec::worktree_add(repo, base, &wt_path)?;

    let res = (|| -> Result<usize, VerifyError> {
        let sandbox = lp_exec::Sandbox::new(&wt_path, policy.clone())?;
        let outcome = sandbox.run(build)?;
        Ok(count_warnings(&outcome.stdout) + count_warnings(&outcome.stderr))
    })();

    let _ = lp_exec::worktree_remove(repo, &wt_path);
    if let (Ok(n), Some(f)) = (&res, &cache_file) {
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(f, n.to_string());
    }
    res
}

/// `<repo>/.launchpad/cache/baseline/<commit>-<hash of the build command>.txt`, or None when
/// the base does not resolve to a commit.
fn baseline_cache_file(repo: &Path, base: &str, build: &CommandSpec) -> Option<PathBuf> {
    let commit = git_output(repo, &["rev-parse", &format!("{base}^{{commit}}")]).ok()?;
    let commit = commit.trim();
    if commit.is_empty() {
        return None;
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let key = format!("{:?}", build);
    for b in key.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    Some(
        repo.join(".launchpad")
            .join("cache")
            .join("baseline")
            .join(format!("{commit}-{h:016x}.txt")),
    )
}

/// The useful end of a failed command's output: cargo's `failures:` block from stdout when
/// present, then the last `max_lines` distinct lines of `stderr` (if it has text) or `stdout`,
/// without git line-ending warnings, joined with `\n`.
pub fn output_tail(stdout: &str, stderr: &str, max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    // Noise that drowns the real failure (seen in dogfooding on Windows): git line-ending warnings.
    let useful = |l: &&str| !l.starts_with("warning: in the working copy of ");
    let tail_of = |text: &str| -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let lines: Vec<&str> = text
            .trim_end()
            .lines()
            .filter(useful)
            .filter(|l| seen.insert(*l))
            .collect();
        let start = lines.len().saturating_sub(max_lines);
        lines[start..].iter().map(|l| l.to_string()).collect()
    };
    let mut out: Vec<String> = Vec::new();
    // cargo test prints the failing tests' output under "failures:" on stdout.
    if let Some(at) = stdout.find("\nfailures:\n") {
        out.extend(
            stdout[at + 1..]
                .lines()
                .filter(useful)
                .take(max_lines)
                .map(str::to_string),
        );
    }
    let source = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    if out.is_empty() || !std::ptr::eq(source, stdout) {
        out.extend(tail_of(source));
    }
    out.join("\n")
}

fn collect_dep_tables(
    table: &toml::map::Map<String, toml::Value>,
    out: &mut std::collections::BTreeSet<String>,
) {
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(toml::Value::Table(deps)) = table.get(section) {
            for (key, val) in deps {
                let name = val
                    .as_table()
                    .and_then(|t| t.get("package"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(key);
                out.insert(name.to_string());
            }
        }
    }
}

/// Parse a `Cargo.toml` and return all dependency names from `dependencies`,
/// `dev-dependencies`, and `build-dependencies` at the top level, under `workspace`, and
/// under every `target.<cfg>`. Uses `package` when present, otherwise the table key.
/// Returns `None` for invalid TOML.
pub fn dependency_names(manifest: &str) -> Option<std::collections::BTreeSet<String>> {
    let doc: toml::Value = toml::from_str(manifest).ok()?;
    let mut names = std::collections::BTreeSet::new();
    if let Some(root) = doc.as_table() {
        collect_dep_tables(root, &mut names);
        if let Some(ws) = root.get("workspace").and_then(|v| v.as_table()) {
            collect_dep_tables(ws, &mut names);
        }
        if let Some(targets) = root.get("target").and_then(|v| v.as_table()) {
            for target_val in targets.values() {
                if let Some(target_table) = target_val.as_table() {
                    collect_dep_tables(target_table, &mut names);
                }
            }
        }
    }
    Some(names)
}

/// Gate new Rust dependencies behind human approval and require `Cargo.lock` changes to
/// accompany a `Cargo.toml` change:
/// - Any changed `Cargo.lock` without any changed `Cargo.toml` → `lockfile_without_manifest`.
/// - For each added, modified, or renamed `Cargo.toml` (in change order), any dependency
///   name at `head` (sorted) not present in any `Cargo.toml` at `base` or in
///   `.launchpad/approved-dependencies` at `base` → `unapproved_dependency: <name>`.
/// - An unparseable `Cargo.toml` at `head` → `invalid_manifest`.
pub fn check_dependencies(
    repo: &Path,
    base: &str,
    head: &str,
    changes: &[ChangedFile],
) -> Result<Vec<ScopeViolation>, VerifyError> {
    let mut violations = Vec::new();
    let has_manifest_change = changes.iter().any(|c| is_file_named(&c.path, "Cargo.toml"));
    if !has_manifest_change {
        for change in changes {
            if is_file_named(&change.path, "Cargo.lock") {
                violations.push(ScopeViolation {
                    path: change.path.clone(),
                    reason: "lockfile_without_manifest".to_string(),
                });
            }
        }
    }

    let changed_manifests: Vec<&ChangedFile> = changes
        .iter()
        .filter(|c| c.kind != ChangeKind::Deleted && is_file_named(&c.path, "Cargo.toml"))
        .collect();
    if changed_manifests.is_empty() {
        return Ok(violations);
    }

    let mut known = std::collections::BTreeSet::new();
    let tree = git_output(repo, &["ls-tree", "-r", "--name-only", base])?;
    for path in tree.lines() {
        if is_file_named(path, "Cargo.toml") {
            let content = git_output(repo, &["show", &format!("{base}:{path}")])?;
            if let Some(names) = dependency_names(&content) {
                known.extend(names);
            }
        }
    }

    let mut approved = std::collections::BTreeSet::new();
    match git_output(
        repo,
        &["show", &format!("{base}:.launchpad/approved-dependencies")],
    ) {
        Ok(text) => {
            for line in text.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    approved.insert(trimmed.to_string());
                }
            }
        }
        Err(VerifyError::Git(_)) => {}
        Err(e) => return Err(e),
    }

    for change in changed_manifests {
        let content = git_output(repo, &["show", &format!("{head}:{}", change.path)])?;
        match dependency_names(&content) {
            None => violations.push(ScopeViolation {
                path: change.path.clone(),
                reason: "invalid_manifest".to_string(),
            }),
            Some(names) => {
                for name in names {
                    if !known.contains(&name) && !approved.contains(&name) {
                        violations.push(ScopeViolation {
                            path: change.path.clone(),
                            reason: format!("unapproved_dependency: {name}"),
                        });
                    }
                }
            }
        }
    }

    Ok(violations)
}

/// Run every layer.
///
/// 1. `producer == verifier` → `Err(NotIndependent)`.
/// 2. Scope (including dependency gate via `check_dependencies`): Failed with detail
///    `{n} violation(s)` if any, else Passed `{n} file(s) in scope`.
/// 3. Test integrity: Failed `{n} finding(s)` if any, else Passed `no tests removed or weakened`.
/// 4. If scope or integrity failed, build/test/lint are Skipped with detail `earlier layer failed`.
///    Otherwise create a worktree of `head` in a new temporary directory (outside the repo),
///    and run each configured command there in a `Sandbox` with `policy`, in order build,
///    test, lint: Passed `exit 0`, Failed `exit {code}` / `timed out` / the error text (with
///    `output_tail` set to the last 20 lines of stderr or stdout when the command ran and
///    failed); if `build` succeeds and `warnings_baseline` is `Some(b)` with `n > b` warnings,
///    Build is Failed `{n-b} new warning(s) ({n} now, baseline {b})` with 20-line `output_tail`;
///    after a failure the remaining command layers are Skipped `earlier layer failed`.
///    Unconfigured layers are Skipped `not configured`. Always remove the worktree afterwards.
/// 5. `passed` = no layer Failed.
pub fn verify(repo: &Path, plan: &VerifyPlan) -> Result<VerificationReport, VerifyError> {
    // VER-02
    if plan.producer == plan.verifier {
        return Err(VerifyError::NotIndependent);
    }

    let changes = diff(repo, &plan.base, &plan.head)?;
    // Compare against the commit the run forked from, not wherever `base` points now.
    let fork = fork_point(repo, &plan.base, &plan.head);

    // VER-01
    let mut scope_violations = check_scope(&changes, &plan.scope);
    scope_violations.extend(check_dependencies(repo, &fork, &plan.head, &changes)?);
    let scope_layer = if scope_violations.is_empty() {
        LayerResult {
            layer: Layer::Scope,
            status: LayerStatus::Passed,
            detail: format!("{} file(s) in scope", changes.len()),
            output_tail: String::new(),
        }
    } else {
        LayerResult {
            layer: Layer::Scope,
            status: LayerStatus::Failed,
            detail: format!("{} violation(s)", scope_violations.len()),
            output_tail: String::new(),
        }
    };

    // VER-06
    let tamper = check_tests(repo, &fork, &plan.head, &changes)?;
    let integrity_layer = if tamper.is_empty() {
        LayerResult {
            layer: Layer::TestIntegrity,
            status: LayerStatus::Passed,
            detail: "no tests removed or weakened".into(),
            output_tail: String::new(),
        }
    } else {
        LayerResult {
            layer: Layer::TestIntegrity,
            status: LayerStatus::Failed,
            detail: format!("{} finding(s)", tamper.len()),
            output_tail: String::new(),
        }
    };

    let mut layers = vec![scope_layer, integrity_layer];

    if !scope_violations.is_empty() || !tamper.is_empty() {
        for layer in [Layer::Build, Layer::Test, Layer::Lint] {
            layers.push(LayerResult {
                layer,
                status: LayerStatus::Skipped,
                detail: "earlier layer failed".into(),
                output_tail: String::new(),
            });
        }
    } else {
        // EXE-02
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let wt_path = std::env::temp_dir().join(format!("launchpad-verify-{pid}-{nanos}"));
        let _target_lock =
            TargetLock::for_specs([plan.build.as_ref(), plan.test.as_ref(), plan.lint.as_ref()])?;
        lp_exec::worktree_add(repo, &plan.head, &wt_path)?;

        let cmd_res = (|| -> Result<Vec<LayerResult>, VerifyError> {
            let sandbox = lp_exec::Sandbox::new(&wt_path, plan.policy.clone())?;
            let mut results = Vec::with_capacity(3);
            let mut failed = false;
            for (layer, spec_opt) in [
                (Layer::Build, &plan.build),
                (Layer::Test, &plan.test),
                (Layer::Lint, &plan.lint),
            ] {
                if failed {
                    results.push(LayerResult {
                        layer,
                        status: LayerStatus::Skipped,
                        detail: "earlier layer failed".into(),
                        output_tail: String::new(),
                    });
                    continue;
                }
                let Some(spec) = spec_opt else {
                    results.push(LayerResult {
                        layer,
                        status: LayerStatus::Skipped,
                        detail: "not configured".into(),
                        output_tail: String::new(),
                    });
                    continue;
                };
                match sandbox.run(spec) {
                    Ok(outcome) if outcome.success() => {
                        if layer == Layer::Build
                            && let Some(baseline) = plan.warnings_baseline
                        {
                            let n =
                                count_warnings(&outcome.stdout) + count_warnings(&outcome.stderr);
                            if n > baseline {
                                failed = true;
                                results.push(LayerResult {
                                    layer,
                                    status: LayerStatus::Failed,
                                    detail: format!(
                                        "{} new warning(s) ({n} now, baseline {baseline})",
                                        n - baseline
                                    ),
                                    output_tail: output_tail(&outcome.stdout, &outcome.stderr, 20),
                                });
                                continue;
                            }
                        }
                        results.push(LayerResult {
                            layer,
                            status: LayerStatus::Passed,
                            detail: "exit 0".into(),
                            output_tail: String::new(),
                        });
                    }
                    Ok(outcome) => {
                        failed = true;
                        let detail = if outcome.timed_out {
                            "timed out".into()
                        } else if let Some(code) = outcome.exit_code {
                            format!("exit {code}")
                        } else {
                            "terminated by signal".into()
                        };
                        results.push(LayerResult {
                            layer,
                            status: LayerStatus::Failed,
                            detail,
                            output_tail: output_tail(&outcome.stdout, &outcome.stderr, 20),
                        });
                    }
                    Err(e) => {
                        failed = true;
                        results.push(LayerResult {
                            layer,
                            status: LayerStatus::Failed,
                            detail: e.to_string(),
                            output_tail: String::new(),
                        });
                    }
                }
            }
            Ok(results)
        })();

        let _ = lp_exec::worktree_remove(repo, &wt_path);
        layers.extend(cmd_res?);
    }

    let passed = !layers.iter().any(|l| l.status == LayerStatus::Failed);

    Ok(VerificationReport {
        base: plan.base.clone(),
        head: plan.head.clone(),
        changes,
        scope_violations,
        tamper,
        layers,
        passed,
        producer: plan.producer.clone(),
        verifier: plan.verifier.clone(),
    })
}
