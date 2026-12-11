//! Zero-authoring adoption: read how a team already works and propose a configuration and
//! workflows for people to edit. Deterministic; no model calls.

use crate::{LearnError, classify_title};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

/// How one kind of work is done today.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ClassPractice {
    pub commits: usize,
    /// Share of these commits that changed a test.
    pub test_share: f64,
    pub p50_lines: u64,
    pub p90_lines: u64,
}

/// What Launchpad observed.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Practice {
    pub branch: Option<String>,
    pub build: Option<String>,
    pub test: Option<String>,
    pub lint: Option<String>,
    pub commits_read: usize,
    pub conventional_share: f64,
    pub classes: BTreeMap<String, ClassPractice>,
    pub ci_files: Vec<String>,
    pub ci_commands: Vec<String>,
    pub docs: Vec<String>,
    pub tests_required: Vec<String>,
}

/// What Launchpad proposes.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Proposal {
    pub config_toml: String,
    /// (file name, TOML)
    pub workflows: Vec<(String, String)>,
    pub reasons: Vec<String>,
    pub harness: String,
}

fn git(repo: &Path, args: &[&str]) -> Result<String, LearnError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    if let Some(parent) = std::path::absolute(repo)
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let out = cmd.output().map_err(|e| LearnError::Io(e.to_string()))?;
    if !out.status.success() {
        return Err(LearnError::Io(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn pct(v: &mut [u64], p: f64) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[i.min(v.len() - 1)]
}

fn detect_commands(repo: &Path) -> (Option<String>, Option<String>, Option<String>) {
    let read = |f: &str| std::fs::read_to_string(repo.join(f)).ok();
    if let Some(pkg) = read("package.json") {
        let v: serde_json::Value = serde_json::from_str(&pkg).unwrap_or_default();
        let has = |k: &str| v["scripts"].get(k).is_some();
        return (
            has("build").then(|| "npm run build".to_string()),
            has("test").then(|| "npm test".to_string()),
            has("lint").then(|| "npm run lint".to_string()),
        );
    }
    if read("Cargo.toml").is_some() {
        return (Some("cargo build".into()), Some("cargo test".into()), None);
    }
    if read("go.mod").is_some() {
        return (
            Some("go build ./...".into()),
            Some("go test ./...".into()),
            Some("go vet ./...".into()),
        );
    }
    if read("pyproject.toml").is_some()
        || read("pytest.ini").is_some()
        || read("setup.py").is_some()
    {
        return (None, Some("pytest".into()), None);
    }
    if let Some(mk) = read("Makefile") {
        let has = |t: &str| mk.lines().any(|l| l.starts_with(&format!("{t}:")));
        return (
            has("build").then(|| "make build".to_string()),
            has("test").then(|| "make test".to_string()),
            has("lint").then(|| "make lint".to_string()),
        );
    }
    (None, None, None)
}

fn ci_files(repo: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(repo.join(".github").join("workflows")) {
        let mut names: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".yml") || n.ends_with(".yaml"))
            .collect();
        names.sort();
        out.extend(names.into_iter().map(|n| format!(".github/workflows/{n}")));
    }
    for f in [".gitlab-ci.yml", "Jenkinsfile", "azure-pipelines.yml"] {
        if repo.join(f).is_file() {
            out.push(f.to_string());
        }
    }
    out
}

fn ci_commands(repo: &Path, files: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in files {
        let Ok(text) = std::fs::read_to_string(repo.join(f)) else {
            continue;
        };
        for l in text.lines() {
            let t = l.trim().trim_start_matches("- ").trim();
            let cmd = t
                .strip_prefix("run:")
                .or_else(|| t.strip_prefix("script:"))
                .map(str::trim);
            if let Some(c) = cmd {
                let c = c.trim_matches(['"', '\'', '|']).trim();
                if !c.is_empty() && !out.iter().any(|x| x == c) {
                    out.push(c.to_string());
                }
            }
            if out.len() >= 20 {
                return out;
            }
        }
    }
    out
}

fn is_lint(cmd: &str) -> bool {
    let c = cmd.to_ascii_lowercase();
    [
        "lint", "clippy", "eslint", "ruff", "golangci", "flake8", "rubocop", "pylint",
    ]
    .iter()
    .any(|k| c.contains(k))
}

/// Observe how the repository's work is done today, from at most `max_commits` commits.
pub fn observe_practice(repo: &Path, max_commits: usize) -> Result<Practice, LearnError> {
    let (build, test, lint) = detect_commands(repo);
    let branch = git(repo, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty() && b != "HEAD");
    let log = git(
        repo,
        &[
            "-c",
            "core.quotepath=false",
            "log",
            "--no-merges",
            &format!("--max-count={max_commits}"),
            "--numstat",
            "--format=%x1e%s",
        ],
    )?;
    let mut classes: BTreeMap<String, (usize, usize, Vec<u64>)> = BTreeMap::new();
    let (mut n, mut conventional) = (0usize, 0usize);
    for rec in log.split('\u{1e}') {
        let mut lines = rec.lines();
        let Some(subject) = lines.next() else {
            continue;
        };
        if subject.trim().is_empty() {
            continue;
        }
        n += 1;
        if subject.split_once(':').is_some_and(|(p, _)| {
            let k = p
                .split('(')
                .next()
                .unwrap_or(p)
                .trim()
                .trim_end_matches('!');
            matches!(
                k,
                "feat"
                    | "fix"
                    | "refactor"
                    | "perf"
                    | "test"
                    | "docs"
                    | "chore"
                    | "build"
                    | "ci"
                    | "style"
                    | "revert"
            )
        }) {
            conventional += 1;
        }
        let mut size = 0u64;
        let mut tests = false;
        for l in lines {
            let c: Vec<&str> = l.split('\t').collect();
            if c.len() < 3 {
                continue;
            }
            size += c[0].parse::<u64>().unwrap_or(0) + c[1].parse::<u64>().unwrap_or(0);
            if lp_repo::is_test_path(c[2]) {
                tests = true;
            }
        }
        let e = classes
            .entry(classify_title(subject).as_str().to_string())
            .or_default();
        e.0 += 1;
        if tests {
            e.1 += 1;
        }
        e.2.push(size);
    }
    let classes = classes
        .into_iter()
        .map(|(k, (c, t, mut sizes))| {
            (
                k,
                ClassPractice {
                    commits: c,
                    test_share: if c == 0 { 0.0 } else { t as f64 / c as f64 },
                    p50_lines: pct(&mut sizes, 0.5),
                    p90_lines: pct(&mut sizes, 0.9),
                },
            )
        })
        .collect();
    let ci = ci_files(repo);
    let ci_cmds = ci_commands(repo, &ci);
    let mut docs = Vec::new();
    let mut tests_required = Vec::new();
    for f in [
        "CONTRIBUTING.md",
        "CODEOWNERS",
        ".github/CODEOWNERS",
        ".github/pull_request_template.md",
        ".github/PULL_REQUEST_TEMPLATE.md",
        ".gitlab/merge_request_templates/Default.md",
    ] {
        if let Ok(text) = std::fs::read_to_string(repo.join(f)) {
            docs.push(f.to_string());
            for l in text.lines() {
                let low = l.to_ascii_lowercase();
                if low.contains("test")
                    && (low.contains("must") || low.contains("required") || low.contains("should"))
                {
                    tests_required.push(
                        l.trim()
                            .trim_start_matches(['-', '*', '#'])
                            .trim()
                            .to_string(),
                    );
                }
            }
        }
    }
    let lint = lint.or_else(|| ci_cmds.iter().find(|c| is_lint(c)).cloned());
    Ok(Practice {
        branch,
        build,
        test,
        lint,
        commits_read: n,
        conventional_share: if n == 0 {
            0.0
        } else {
            conventional as f64 / n as f64
        },
        classes,
        ci_files: ci,
        ci_commands: ci_cmds,
        docs,
        tests_required,
    })
}

fn budget(lines: u64) -> usize {
    (lines.max(1).div_ceil(10) * 10) as usize
}

fn shaped(
    base: &str,
    name: &str,
    title: &str,
    principle: String,
    harness: lp_workflow::Harness,
    max_lines: usize,
) -> Option<(String, String)> {
    let mut w = lp_workflow::builtin()
        .into_iter()
        .find(|w| w.name == base)?;
    w.name = name.to_string();
    w.title = title.to_string();
    w.version = "0.1.0".into();
    w.principle = principle;
    w.source = Some(format!(
        "launchpad adopt, from this repository's history; based on {base}"
    ));
    w.harness = harness;
    for st in &mut w.stages {
        if !matches!(st.scope, lp_workflow::StageScope::Tests) {
            st.max_changed_lines =
                Some(st.max_changed_lines.map_or(max_lines, |x| x.min(max_lines)));
        }
    }
    let text = toml::to_string(&w).ok()?;
    lp_workflow::parse_workflow(&text).ok()?;
    Some((format!("{name}.toml"), text))
}

/// Propose a configuration and workflows from what was observed.
pub fn propose(p: &Practice) -> Proposal {
    let strict = !p.tests_required.is_empty();
    let harness = if strict {
        lp_workflow::Harness::Strict
    } else {
        lp_workflow::Harness::Standard
    };
    let hname = if strict { "strict" } else { "standard" };
    let mut reasons = Vec::new();
    let mut workflows = Vec::new();
    if let Some(fix) = p.classes.get("fix")
        && fix.commits >= 3
        && fix.test_share >= 0.5
    {
        let b = budget(fix.p90_lines);
        reasons.push(format!(
            "fixes: {:.0}% of {} fixes changed tests, so fixes start with a failing test (test-first); budget {b} lines, the 90th percentile of fix size",
            fix.test_share * 100.0,
            fix.commits
        ));
        workflows.extend(shaped(
            "test-first",
            "fixes",
            "Fixes, the way this team does them",
            format!("{:.0}% of fixes here come with a test: prove the bug with a failing test, then fix it within the usual size.", fix.test_share * 100.0),
            harness,
            b,
        ));
    }
    if let Some(rf) = p.classes.get("refactor")
        && rf.commits >= 1
        && rf.p90_lines < 400
    {
        let b = budget(rf.p90_lines);
        reasons.push(format!("refactors: 90% of refactors here change at most {} lines, so safe-refactor gets a {b}-line budget", rf.p90_lines));
        workflows.extend(shaped(
            "safe-refactor",
            "refactors",
            "Refactors, the way this team does them",
            "Restructure without changing behaviour, within the size refactors usually have here; every existing test stays green.".into(),
            harness,
            b,
        ));
    }
    if strict {
        reasons.push(format!(
            "harness strict: contributor docs require tests (\"{}\")",
            p.tests_required[0]
        ));
    } else {
        reasons.push("harness standard: no contributor rule requiring tests was found".into());
    }
    let mut cfg = String::from(
        "# Proposed by launchpad adopt from how this repository already works.\n# Edit freely, then: launchpad adopt --accept\n",
    );
    if let Some(b) = &p.branch {
        cfg.push_str(&format!("base = \"{b}\"\n"));
    }
    for (k, v) in [("build", &p.build), ("test", &p.test), ("lint", &p.lint)] {
        if let Some(c) = v {
            cfg.push_str(&format!("{k} = \"{}\"\n", c.replace('"', "\\\"")));
        }
    }
    if p.lint.is_some() && p.ci_commands.iter().any(|c| Some(c) == p.lint.as_ref()) {
        reasons.push(format!(
            "lint: taken from CI ({})",
            p.lint.clone().unwrap_or_default()
        ));
    }
    cfg.push_str(&format!("# Proposed workflows use the {hname} harness.\n"));
    Proposal {
        config_toml: cfg,
        workflows,
        reasons,
        harness: hname.into(),
    }
}

/// The adoption report as Markdown.
pub fn adoption_markdown(p: &Practice, prop: &Proposal) -> String {
    let mut o = String::from("# How this repository works today\n\n");
    o.push_str(&format!(
        "{} commits read; {:.0}% use conventional commit titles.\n\n| Kind | Commits | With tests | Median lines | 90th pct lines |\n|---|---|---|---|---|\n",
        p.commits_read,
        p.conventional_share * 100.0
    ));
    for (k, c) in &p.classes {
        o.push_str(&format!(
            "| {k} | {} | {:.0}% | {} | {} |\n",
            c.commits,
            c.test_share * 100.0,
            c.p50_lines,
            c.p90_lines
        ));
    }
    if !p.ci_files.is_empty() {
        o.push_str(&format!(
            "\nCI: {} running {}.\n",
            p.ci_files.join(", "),
            p.ci_commands.join("; ")
        ));
    }
    if !p.tests_required.is_empty() {
        o.push_str(&format!(
            "\nContributor rules on tests: {}\n",
            p.tests_required.join(" / ")
        ));
    }
    o.push_str("\n## Proposed\n\n");
    for r in &prop.reasons {
        o.push_str(&format!("- {r}\n"));
    }
    for (f, _) in &prop.workflows {
        o.push_str(&format!("- workflow `.launchpad/proposed/workflows/{f}`\n"));
    }
    o.push_str("\nnext: edit .launchpad/proposed/, then launchpad adopt --accept\n");
    o
}
