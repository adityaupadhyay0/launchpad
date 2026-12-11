//! Delivery and operations: conventional-commit releases (SRS OPS releases).

use std::path::Path;
use std::process::{Command, Output};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Semantic version bump level derived from conventional commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bump {
    /// Breaking change (`!` or `BREAKING CHANGE` in body).
    Major,
    /// New feature (`feat`).
    Minor,
    /// Bug fix (`fix`) or other change.
    Patch,
}

/// A planned release computed from conventional commits since the last tag.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReleasePlan {
    /// Current version without leading `v`, or `None` if no release tag exists.
    pub current: Option<String>,
    /// Next semantic version without leading `v`.
    pub next: String,
    /// Computed version bump.
    pub bump: Bump,
    /// Formatted Markdown release notes ending with a single newline.
    pub notes: String,
}

/// Errors returned by delivery and release operations.
#[derive(Debug, Error)]
pub enum DeliverError {
    /// No commits exist since the last release tag.
    #[error("nothing to release since the last tag")]
    NothingToRelease,
    /// A git command failed.
    #[error("git error: {0}")]
    Git(String),
    /// An I/O error occurred.
    #[error("io error: {0}")]
    Io(String),
    /// `.launchpad/deploy.toml` is missing.
    #[error("no deploy config (.launchpad/deploy.toml)")]
    NoDeployConfig,
    /// The requested environment is not defined in `.launchpad/deploy.toml`.
    #[error("unknown environment: {0}")]
    UnknownEnvironment(String),
}

fn git_cmd(repo: &Path, args: &[&str]) -> Result<Output, DeliverError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo);
    // A release commit or tag needs an author. Use the person's own identity;
    // fall back to Launchpad only on machines with none configured.
    if matches!(args.first(), Some(&"commit") | Some(&"tag")) && !has_identity(repo) {
        cmd.args([
            "-c",
            "user.name=Launchpad",
            "-c",
            "user.email=launchpad@localhost",
        ]);
    }
    cmd.args(args);
    if let Some(parent) = repo.parent()
        && !parent.as_os_str().is_empty()
    {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    cmd.output().map_err(|e| DeliverError::Io(e.to_string()))
}

fn has_identity(repo: &Path) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["config", "user.email"])
        .output()
        .map(|o| o.status.success() && !o.stdout.trim_ascii().is_empty())
        .unwrap_or(false)
}

fn git_ok(repo: &Path, args: &[&str]) -> Result<String, DeliverError> {
    let out = git_cmd(repo, args)?;
    if !out.status.success() {
        return Err(DeliverError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

struct ParsedCommit {
    kind: Option<String>,
    scope: Option<String>,
    description: String,
    breaking: bool,
}

fn parse_commit(subject: &str, body: &str) -> ParsedCommit {
    let body_breaking = body.contains("BREAKING CHANGE");
    if let Some((raw_prefix, desc)) = subject.split_once(": ") {
        let (prefix, bang) = match raw_prefix.strip_suffix('!') {
            Some(p) => (p, true),
            None => (raw_prefix, false),
        };
        let (kind, scope) = if let Some((k, rest)) = prefix.split_once('(') {
            if let Some(s) = rest.strip_suffix(')') {
                (k, Some(s))
            } else {
                (prefix, None)
            }
        } else {
            (prefix, None)
        };
        if !kind.is_empty()
            && !kind.chars().any(char::is_whitespace)
            && scope.is_none_or(|s| !s.is_empty())
        {
            return ParsedCommit {
                kind: Some(kind.to_string()),
                scope: scope.map(str::to_string),
                description: desc.to_string(),
                breaking: bang || body_breaking,
            };
        }
    }
    ParsedCommit {
        kind: None,
        scope: None,
        description: subject.to_string(),
        breaking: body_breaking,
    }
}

fn bump_semver(version: &str, bump: Bump) -> Result<String, DeliverError> {
    let mut parts = version.split('.');
    let parse_part = |p: Option<&str>| -> Result<u64, DeliverError> {
        p.and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| DeliverError::Git(format!("invalid semver version: {version}")))
    };
    let major = parse_part(parts.next())?;
    let minor = parse_part(parts.next())?;
    let patch = parse_part(parts.next())?;
    if parts.next().is_some() {
        return Err(DeliverError::Git(format!(
            "invalid semver version: {version}"
        )));
    }
    Ok(match bump {
        Bump::Major => format!("{}.0.0", major + 1),
        Bump::Minor => format!("{major}.{}.0", minor + 1),
        Bump::Patch => format!("{major}.{minor}.{}", patch + 1),
    })
}

fn format_entry(commit: &ParsedCommit) -> String {
    match &commit.scope {
        Some(scope) => format!("- {scope}: {}", commit.description),
        None => format!("- {}", commit.description),
    }
}

/// Plan the next release for `repo` from conventional commits since the last `v[0-9]*` tag.
pub fn plan_release(repo: &Path) -> Result<ReleasePlan, DeliverError> {
    let describe = git_cmd(
        repo,
        &["describe", "--tags", "--abbrev=0", "--match", "v[0-9]*"],
    )?;
    let (tag, current) = if describe.status.success() {
        let t = String::from_utf8_lossy(&describe.stdout).trim().to_string();
        let ver = t.strip_prefix('v').unwrap_or(&t).to_string();
        (Some(t), Some(ver))
    } else {
        (None, None)
    };

    let range = tag.as_ref().map(|t| format!("{t}..HEAD"));
    let mut log_args = vec!["log", "--format=%s%x1f%b%x1e"];
    if let Some(r) = &range {
        log_args.push(r.as_str());
    }
    let log_out = git_ok(repo, &log_args)?;

    let commits: Vec<ParsedCommit> = log_out
        .split('\x1e')
        .filter_map(|rec| {
            let trimmed = rec.trim_matches(|c| c == '\r' || c == '\n');
            if trimmed.is_empty() {
                return None;
            }
            let (subject, body) = trimmed.split_once('\x1f').unwrap_or((trimmed, ""));
            Some(parse_commit(subject.trim(), body.trim()))
        })
        .collect();

    if commits.is_empty() {
        return Err(DeliverError::NothingToRelease);
    }

    let bump = if commits.iter().any(|c| c.breaking) {
        Bump::Major
    } else if commits.iter().any(|c| c.kind.as_deref() == Some("feat")) {
        Bump::Minor
    } else {
        Bump::Patch
    };

    let base_ver = current.as_deref().unwrap_or("0.0.0");
    let next = bump_semver(base_ver, bump)?;

    let mut breaking_lines = Vec::new();
    let mut feat_lines = Vec::new();
    let mut fix_lines = Vec::new();
    let mut other_lines = Vec::new();

    for c in &commits {
        let entry = format_entry(c);
        if c.breaking {
            breaking_lines.push(entry);
        } else if c.kind.as_deref() == Some("feat") {
            feat_lines.push(entry);
        } else if c.kind.as_deref() == Some("fix") {
            fix_lines.push(entry);
        } else {
            other_lines.push(entry);
        }
    }

    let mut notes = format!("## v{next}\n");
    for (heading, lines) in [
        ("### Breaking changes", &breaking_lines),
        ("### Features", &feat_lines),
        ("### Fixes", &fix_lines),
        ("### Other", &other_lines),
    ] {
        if !lines.is_empty() {
            notes.push('\n');
            notes.push_str(heading);
            notes.push('\n');
            for line in lines {
                notes.push_str(line);
                notes.push('\n');
            }
        }
    }

    Ok(ReleasePlan {
        current,
        next,
        bump,
        notes,
    })
}

/// Apply a planned release locally: update `CHANGELOG.md`, commit, and create an annotated tag.
pub fn apply_release(repo: &Path, plan: &ReleasePlan) -> Result<(), DeliverError> {
    let changelog_path = repo.join("CHANGELOG.md");
    let previous = if changelog_path.exists() {
        let raw = std::fs::read_to_string(&changelog_path)
            .map_err(|e| DeliverError::Io(e.to_string()))?;
        let rest = raw
            .strip_prefix("# Changelog")
            .unwrap_or(&raw)
            .trim_start_matches(['\r', '\n']);
        if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        }
    } else {
        None
    };

    let mut content = format!("# Changelog\n\n{}", plan.notes);
    if let Some(prev) = previous {
        content.push('\n');
        content.push_str(&prev);
    }

    std::fs::write(&changelog_path, content).map_err(|e| DeliverError::Io(e.to_string()))?;
    git_ok(repo, &["add", "CHANGELOG.md"])?;

    let commit_msg = format!("chore(release): v{}", plan.next);
    git_ok(repo, &["commit", "-m", &commit_msg])?;

    let tag_name = format!("v{}", plan.next);
    let tag_msg = format!("Release v{}", plan.next);
    git_ok(repo, &["tag", "-a", &tag_name, "-m", &tag_msg])?;

    Ok(())
}

/// A planned deployment for a target environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployPlan {
    /// Target environment name.
    pub environment: String,
    /// Shell-free command line to execute.
    pub command: String,
}

/// Outcome of executing a deployment command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeployOutcome {
    /// Whether the command exited with status 0.
    pub success: bool,
    /// Process exit code, or `None` if terminated by signal or failed to start.
    pub exit_code: Option<i32>,
    /// Last 20 lines of stderr (if non-empty) or stdout, or the spawn error message.
    pub output_tail: String,
}

#[derive(Deserialize)]
struct DeployConfig {
    #[serde(default)]
    environments: std::collections::BTreeMap<String, EnvironmentConfig>,
}

#[derive(Deserialize)]
struct EnvironmentConfig {
    #[serde(default)]
    command: Option<String>,
}

/// Plan a deployment for `environment` by reading `<repo>/.launchpad/deploy.toml`.
pub fn plan_deploy(repo: &Path, environment: &str) -> Result<DeployPlan, DeliverError> {
    let config_path = repo.join(".launchpad").join("deploy.toml");
    let raw = match std::fs::read_to_string(&config_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(DeliverError::NoDeployConfig);
        }
        Err(e) => return Err(DeliverError::Io(e.to_string())),
    };
    let cfg: DeployConfig = toml::from_str(&raw).map_err(|e| DeliverError::Io(e.to_string()))?;
    let command = cfg
        .environments
        .get(environment)
        .and_then(|env_cfg| env_cfg.command.as_ref())
        .ok_or_else(|| DeliverError::UnknownEnvironment(environment.to_string()))?;
    Ok(DeployPlan {
        environment: environment.to_string(),
        command: command.clone(),
    })
}

fn tail_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// Execute a planned deployment command in `repo`.
pub fn execute_deploy(repo: &Path, plan: &DeployPlan) -> Result<DeployOutcome, DeliverError> {
    let mut parts = plan.command.split_whitespace();
    let Some(program) = parts.next() else {
        return Ok(DeployOutcome {
            success: false,
            exit_code: None,
            output_tail: "empty deploy command".to_string(),
        });
    };
    let mut cmd = Command::new(program);
    cmd.args(parts)
        .current_dir(repo)
        .stdin(std::process::Stdio::null());
    match cmd.output() {
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let raw_tail = if !stderr.trim().is_empty() {
                tail_lines(&stderr, 20)
            } else {
                tail_lines(&stdout, 20)
            };
            Ok(DeployOutcome {
                success: out.status.success(),
                exit_code: out.status.code(),
                output_tail: raw_tail,
            })
        }
        Err(e) => Ok(DeployOutcome {
            success: false,
            exit_code: None,
            output_tail: e.to_string(),
        }),
    }
}
