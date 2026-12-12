//! Launchpad insights: a Git X-ray of a team or organisation.
//!
//! Reads only git history (no forge API, no network). From it Launchpad infers the team
//! structure (who owns which code), where time goes (rework, churn, many hands, lead time),
//! which areas are ready for agents, what can be automated, and which practices of the most
//! reliable contributors are worth spreading to everyone: the individual's gain, made the
//! organisation's.
#![allow(clippy::type_complexity)]

pub mod adoption;
mod depth;
mod findings;
mod habits;
pub mod impact;
mod org;
mod propose;
mod report;

pub use depth::{Goal, Level, Prices, intelligence_plan};
pub use findings::{Finding, findings};
pub use habits::Habit;
pub use org::{AskAbout, Boundary, Claim, Coupling, Island, OrgModel, OrgTeam};
pub use propose::propose_workflows;
pub use report::insights_markdown;

use lp_learn::{WorkClass, classify_title};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Errors from reading history.
#[derive(Debug, thiserror::Error)]
pub enum InsightsError {
    /// A git command failed.
    #[error("git: {0}")]
    Git(String),
    /// Nothing to analyse.
    #[error("{0}")]
    Empty(String),
}

/// Hours assumed per change of each kind when estimating capacity. Stated in every report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HourModel {
    pub dependency_update: f64,
    pub small_fix: f64,
    pub docs: f64,
    pub tests: f64,
    pub refactor: f64,
    pub chore: f64,
    pub small_feature: f64,
}

impl Default for HourModel {
    fn default() -> Self {
        Self {
            dependency_update: 0.5,
            small_fix: 2.0,
            docs: 0.75,
            tests: 1.0,
            refactor: 2.5,
            chore: 0.5,
            small_feature: 3.0,
        }
    }
}

/// What to analyse.
#[derive(Debug, Clone)]
pub struct Options {
    /// Window in days, ending at the newest commit.
    pub days: u32,
    /// At most this many commits per repository.
    pub max_commits: usize,
    /// Show contributors' names (default: anonymous labels).
    pub names: bool,
    /// Hours per change kind.
    pub hours: HourModel,
    /// Declared teams from `people.toml`: (name, path prefixes owned). Empty means infer.
    pub declared_teams: Vec<(String, Vec<String>)>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            days: 180,
            max_commits: 20_000,
            names: false,
            hours: HourModel::default(),
            declared_teams: Vec::new(),
        }
    }
}

/// One non-merge commit.
#[derive(Debug, Clone)]
struct Commit {
    repo: String,
    sha: String,
    author: String,
    time: i64,
    subject: String,
    class: WorkClass,
    bot: bool,
    files: Vec<(String, u64)>,
}

impl Commit {
    fn lines(&self) -> u64 {
        self.files.iter().map(|(_, n)| n).sum()
    }
    fn touches_tests(&self) -> bool {
        self.files.iter().any(|(f, _)| lp_repo::is_test_path(f))
    }
    fn touches_source(&self) -> bool {
        self.files
            .iter()
            .any(|(f, _)| !lp_repo::is_test_path(f) && !is_doc(f))
    }
}

fn is_doc(path: &str) -> bool {
    let l = path.to_ascii_lowercase();
    l.ends_with(".md")
        || l.ends_with(".mdx")
        || l.ends_with(".rst")
        || l.ends_with(".txt")
        || l.starts_with("docs/")
}

fn is_bot(author: &str, email: &str) -> bool {
    let a = format!("{author} {email}").to_ascii_lowercase();
    a.contains("[bot]")
        || a.contains("dependabot")
        || a.contains("renovate")
        || a.contains("github-actions")
}

fn is_dependency_update(subject: &str, files: &[(String, u64)]) -> bool {
    let s = subject.to_ascii_lowercase();
    let manifest_only = !files.is_empty()
        && files.iter().all(|(f, _)| {
            let n = f.rsplit('/').next().unwrap_or(f);
            matches!(
                n,
                "package.json"
                    | "pnpm-lock.yaml"
                    | "yarn.lock"
                    | "package-lock.json"
                    | "go.mod"
                    | "go.sum"
                    | "Cargo.toml"
                    | "Cargo.lock"
                    | "requirements.txt"
                    | "poetry.lock"
                    | "pyproject.toml"
                    | "pom.xml"
                    | "build.gradle"
                    | "Gemfile.lock"
            )
        });
    (s.starts_with("bump ")
        || s.contains("deps")
        || s.contains("dependency")
        || s.contains("dependencies")
        || s.starts_with("update ") && (s.contains(" to v") || s.contains(" to ")))
        && (manifest_only || s.contains("bump") || s.contains("deps"))
        || manifest_only && (s.contains("bump") || s.contains("update") || s.contains("upgrade"))
}

/// Group files into areas: the first path segment, or the first two inside common
/// monorepo containers (`packages/ui`, `apps/web`, `crates/x`, `cmd/y`, ...).
pub fn area_of(path: &str) -> String {
    const CONTAINERS: [&str; 14] = [
        "packages",
        "apps",
        "crates",
        "services",
        "libs",
        "lib",
        "plugins",
        "modules",
        "cmd",
        "pkg",
        "internal",
        "components",
        "src",
        "web",
    ];
    let segs: Vec<&str> = path.split('/').collect();
    if segs.len() <= 1 {
        return "(root)".into();
    }
    if segs.len() >= 3 && CONTAINERS.contains(&segs[0]) {
        return format!("{}/{}", segs[0], segs[1]);
    }
    segs[0].to_string()
}

fn git(repo: &Path, args: &[&str]) -> Result<String, InsightsError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    if let Some(parent) = std::path::absolute(repo)
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let out = cmd
        .output()
        .map_err(|e| InsightsError::Git(e.to_string()))?;
    if !out.status.success() {
        return Err(InsightsError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn repo_name(repo: &Path) -> String {
    std::path::absolute(repo)
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "repo".into())
}

fn read_commits(
    repo: &Path,
    opts: &Options,
) -> Result<(Vec<Commit>, Vec<f64>, usize), InsightsError> {
    let name = repo_name(repo);
    let newest: i64 = git(repo, &["log", "-1", "--format=%ct"])?
        .trim()
        .parse()
        .unwrap_or(0);
    let since = newest - i64::from(opts.days) * 86_400;
    let since_arg = format!("--since={since}");
    let max_arg = format!("--max-count={}", opts.max_commits);
    let out = git(
        repo,
        &[
            "-c",
            "core.quotepath=false",
            "log",
            "--no-merges",
            "--first-parent",
            &since_arg,
            &max_arg,
            "--numstat",
            "--format=%x1e%h%x1f%aN%x1f%aE%x1f%at%x1f%s",
        ],
    )?;
    let mut commits = Vec::new();
    for rec in out.split('\u{1e}') {
        let mut lines = rec.lines();
        let Some(head) = lines.next() else { continue };
        let parts: Vec<&str> = head.split('\u{1f}').collect();
        if parts.len() < 5 {
            continue;
        }
        let mut files = Vec::new();
        for l in lines {
            let cols: Vec<&str> = l.split('\t').collect();
            if cols.len() < 3 {
                continue;
            }
            let add: u64 = cols[0].parse().unwrap_or(0);
            let del: u64 = cols[1].parse().unwrap_or(0);
            let path = renamed_to(cols[2]);
            files.push((path, add + del));
        }
        let subject = parts[4].to_string();
        commits.push(Commit {
            repo: name.clone(),
            sha: parts[0].to_string(),
            author: parts[1].to_string(),
            bot: is_bot(parts[1], parts[2]),
            time: parts[3].parse().unwrap_or(0),
            class: classify_title(&subject),
            subject,
            files,
        });
    }
    commits.sort_by_key(|c| c.time);

    // Lead time from merge commits: merge time minus the earliest author time it brought in.
    let mut lead_hours = Vec::new();
    let merges = git(
        repo,
        &[
            "log",
            "--merges",
            "--first-parent",
            &since_arg,
            "--max-count=120",
            "--format=%H %ct",
        ],
    )?;
    let merge_count = merges.lines().count();
    for l in merges.lines() {
        let mut it = l.split_whitespace();
        let (Some(h), Some(t)) = (it.next(), it.next().and_then(|t| t.parse::<i64>().ok())) else {
            continue;
        };
        let range = format!("{h}^1..{h}^2");
        if let Ok(times) = git(repo, &["log", "--format=%at", &range]) {
            if let Some(first) = times
                .lines()
                .filter_map(|x| x.trim().parse::<i64>().ok())
                .min()
            {
                lead_hours.push(((t - first).max(0)) as f64 / 3600.0);
            }
        }
    }
    Ok((commits, lead_hours, merge_count))
}

/// The new path of a numstat entry: `a/{old => new}/b` becomes `a/new/b`, `old => new` becomes
/// `new`.
fn renamed_to(raw: &str) -> String {
    if let (Some(open), Some(close)) = (raw.find('{'), raw.rfind('}')) {
        if open < close {
            if let Some((_, new)) = raw[open + 1..close].split_once(" => ") {
                let joined = format!("{}{}{}", &raw[..open], new, &raw[close + 1..]);
                return joined.replace("//", "/");
            }
        }
    }
    raw.split_once(" => ")
        .map_or_else(|| raw.to_string(), |(_, new)| new.to_string())
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let idx = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[idx.min(v.len() - 1)]
}

fn ratio(a: usize, b: usize) -> f64 {
    if b == 0 { 0.0 } else { a as f64 / b as f64 }
}

/// Overall numbers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub repos: Vec<String>,
    pub days: u32,
    pub commits: usize,
    pub human_commits: usize,
    pub bot_commits: usize,
    pub contributors: usize,
    pub areas: usize,
    pub with_tests_share: f64,
    pub fix_share: f64,
    pub rework_share: f64,
    pub median_lines: f64,
    pub lead_time_median_hours: Option<f64>,
    pub lead_time_p90_hours: Option<f64>,
    pub merges: usize,
    pub mix: BTreeMap<String, usize>,
}

/// One area of the code.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Area {
    pub name: String,
    pub commits: usize,
    pub lines: u64,
    pub contributors: usize,
    pub owners: Vec<(String, usize)>,
    pub top_owner_share: f64,
    pub with_tests_share: f64,
    pub fix_share: f64,
    pub rework_share: f64,
    pub small_share: f64,
    pub median_lines: f64,
    pub mix: BTreeMap<String, usize>,
    /// 0..1: how safely work here can be delegated to agents today.
    pub readiness: f64,
    /// `ready`, `needs tests first`, or `handle with care`.
    pub verdict: String,
    pub why: String,
}

/// A team inferred from who works where.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Team {
    pub name: String,
    pub areas: Vec<String>,
    pub members: usize,
    pub core: Vec<String>,
    pub commits: usize,
    pub share: f64,
}

/// A file that costs time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hotspot {
    pub file: String,
    pub area: String,
    pub changes: usize,
    pub fixes: usize,
    pub authors: usize,
    /// Short hashes of the fixes to this file (up to 8): the evidence.
    pub fix_commits: Vec<String>,
}

/// A kind of work that can move to agents.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Opportunity {
    pub kind: String,
    pub workflow: String,
    pub changes: usize,
    pub already_automated: usize,
    pub hours_per_change: f64,
    pub agent_share: f64,
    pub hours_per_month: f64,
    pub top_areas: Vec<String>,
    pub examples: Vec<String>,
    /// 90th percentile of lines changed by this kind of change.
    pub p90_lines: f64,
    /// Changes of this kind that came with tests.
    pub with_tests: usize,
    /// Of those with tests, how many needed a follow-up fix within two weeks.
    pub with_tests_followed_by_fix: usize,
    /// Of those without tests, how many needed a follow-up fix within two weeks.
    pub without_tests_followed_by_fix: usize,
}

/// One step of the plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub title: String,
    pub detail: String,
    pub command: Option<String>,
    pub hours_per_month: Option<f64>,
}

/// The whole X-ray.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Insights {
    pub summary: Summary,
    pub teams: Vec<Team>,
    pub areas: Vec<Area>,
    pub hotspots: Vec<Hotspot>,
    pub many_hands: Vec<Hotspot>,
    pub single_owner: Vec<String>,
    pub opportunities: Vec<Opportunity>,
    pub capacity_hours_per_month: f64,
    pub capacity_engineers: f64,
    /// Habits measured on changes, the surest helpful ones first.
    pub habits: Vec<Habit>,
    /// The model of the organisation: structure, coordination, and tested predictions.
    pub org: OrgModel,
    pub plan: Vec<Step>,
    pub hours: HourModel,
    pub notes: Vec<String>,
}

struct Labeler {
    names: bool,
    map: HashMap<String, String>,
}

impl Labeler {
    fn label(&mut self, author: &str) -> String {
        if self.names {
            return author.to_string();
        }
        let n = self.map.len();
        self.map
            .entry(author.to_string())
            .or_insert_with(|| {
                let letters: Vec<char> = ('A'..='Z').collect();
                if n < 26 {
                    format!("Contributor {}", letters[n])
                } else {
                    format!("Contributor {}", n + 1)
                }
            })
            .clone()
    }
}

/// Analyse one or more repositories.
pub fn analyze(repos: &[PathBuf], opts: &Options) -> Result<Insights, InsightsError> {
    let mut commits = Vec::new();
    let mut lead = Vec::new();
    let mut merges = 0usize;
    let multi = repos.len() > 1;
    for r in repos {
        let (mut c, l, m) = read_commits(r, opts)?;
        if multi {
            for cm in &mut c {
                let repo = cm.repo.clone();
                for (f, _) in &mut cm.files {
                    *f = format!("{repo}/{f}");
                }
            }
        }
        commits.extend(c);
        lead.extend(l);
        merges += m;
    }
    if commits.is_empty() {
        return Err(InsightsError::Empty(format!(
            "no commits in the last {} days of history; try a longer window with --days",
            opts.days
        )));
    }
    commits.sort_by_key(|c| c.time);
    let base_area = |f: &str| -> String {
        if multi {
            let (repo, rest) = f.split_once('/').unwrap_or((f, ""));
            let a = area_of(rest);
            if a == "(root)" {
                repo.to_string()
            } else {
                format!("{repo}/{a}")
            }
        } else {
            area_of(f)
        }
    };
    // Areas follow the code's own structure: an area holding more than a third of the work is
    // split one level deeper (`tokio` becomes `tokio/runtime`, `tokio/sync`, ...).
    let mut base_counts: HashMap<String, usize> = HashMap::new();
    for c in commits.iter().filter(|c| !c.bot) {
        let set: BTreeSet<String> = c.files.iter().map(|(f, _)| base_area(f)).collect();
        for a in set {
            *base_counts.entry(a).or_default() += 1;
        }
    }
    let human_total = commits.iter().filter(|c| !c.bot).count();
    let dominant: BTreeSet<String> = base_counts
        .into_iter()
        .filter(|(a, n)| a != "(root)" && *n >= 200 && *n * 3 > human_total)
        .map(|(a, _)| a)
        .collect();
    let area_fn = |f: &str| -> String {
        let a = base_area(f);
        if !dominant.contains(&a) {
            return a;
        }
        let rest = f
            .strip_prefix(a.as_str())
            .unwrap_or("")
            .trim_start_matches('/');
        let mut segs: Vec<&str> = rest.split('/').collect();
        if segs.len() > 1 && matches!(segs[0], "src" | "lib" | "pkg" | "internal") {
            segs.remove(0);
        }
        if segs.len() > 1 {
            format!("{a}/{}", segs[0])
        } else {
            a
        }
    };

    // Rework: a fix touching a file another commit changed in the previous 14 days.
    const WINDOW: i64 = 14 * 86_400;
    let mut last_touch: HashMap<String, Vec<(i64, usize)>> = HashMap::new();
    let mut rework = vec![false; commits.len()];
    let mut followed_by_fix = vec![false; commits.len()];
    for (i, c) in commits.iter().enumerate() {
        if c.class == WorkClass::Fix && !c.bot {
            // Only source files count: re-touching a test or a doc is not a follow-up fix.
            for (f, _) in c
                .files
                .iter()
                .filter(|(f, _)| !lp_repo::is_test_path(f) && !is_doc(f))
            {
                if let Some(hist) = last_touch.get(f) {
                    for &(t, j) in hist.iter().rev() {
                        if c.time - t > WINDOW {
                            break;
                        }
                        if j != i && !commits[j].bot {
                            rework[i] = true;
                            followed_by_fix[j] = true;
                        }
                    }
                }
            }
        }
        for (f, _) in &c.files {
            last_touch.entry(f.clone()).or_default().push((c.time, i));
        }
    }

    let human: Vec<usize> = (0..commits.len()).filter(|&i| !commits[i].bot).collect();
    let bot_commits = commits.len() - human.len();

    // Areas.
    struct Acc {
        commits: usize,
        lines: u64,
        authors: BTreeMap<String, usize>,
        tests: usize,
        source: usize,
        fixes: usize,
        rework: usize,
        small: usize,
        sizes: Vec<f64>,
        mix: BTreeMap<String, usize>,
    }
    let mut areas: BTreeMap<String, Acc> = BTreeMap::new();
    for &i in &human {
        let c = &commits[i];
        let mut seen = BTreeSet::new();
        for (f, n) in &c.files {
            let a = area_fn(f);
            let acc = areas.entry(a.clone()).or_insert_with(|| Acc {
                commits: 0,
                lines: 0,
                authors: BTreeMap::new(),
                tests: 0,
                source: 0,
                fixes: 0,
                rework: 0,
                small: 0,
                sizes: Vec::new(),
                mix: BTreeMap::new(),
            });
            acc.lines += n;
            if seen.insert(a) {
                acc.commits += 1;
                *acc.authors.entry(c.author.clone()).or_default() += 1;
                if c.touches_tests() {
                    acc.tests += 1;
                }
                if c.touches_source() {
                    acc.source += 1;
                }
                if c.class == WorkClass::Fix {
                    acc.fixes += 1;
                }
                if rework[i] {
                    acc.rework += 1;
                }
                if c.lines() <= 150 {
                    acc.small += 1;
                }
                acc.sizes.push(c.lines() as f64);
                *acc.mix.entry(c.class.to_string()).or_default() += 1;
            }
        }
    }
    let mut labeler = Labeler {
        names: opts.names,
        map: HashMap::new(),
    };
    let min_area_commits = (human.len() / 200).max(3);
    let mut area_list: Vec<Area> = Vec::new();
    for (name, mut acc) in areas {
        if acc.commits < min_area_commits {
            continue;
        }
        let mut owners: Vec<(String, usize)> =
            acc.authors.iter().map(|(a, n)| (a.clone(), *n)).collect();
        owners.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let top_share = ratio(owners.first().map_or(0, |o| o.1), acc.commits);
        let tests_share = ratio(acc.tests, acc.source.max(1)).min(1.0);
        let fix_share = ratio(acc.fixes, acc.commits);
        let rework_share = ratio(acc.rework, acc.commits);
        let small_share = ratio(acc.small, acc.commits);
        let readiness =
            (0.5 * tests_share + 0.3 * small_share + 0.2 * (1.0 - (rework_share * 3.0).min(1.0)))
                .clamp(0.0, 1.0);
        let (verdict, why) = if tests_share < 0.25 && acc.source >= 5 {
            (
                "needs tests first",
                format!(
                    "only {:.0}% of changes here come with tests: an agent's work cannot be proven yet",
                    tests_share * 100.0
                ),
            )
        } else if rework_share > 0.15 || (top_share > 0.7 && acc.commits >= 20) {
            if rework_share > 0.15 {
                (
                    "handle with care",
                    format!(
                        "{:.0}% of changes are reworked within two weeks: use a strict workflow and review packets",
                        rework_share * 100.0
                    ),
                )
            } else {
                (
                    "handle with care",
                    format!(
                        "{:.0}% of changes come from one person: delegate with their review",
                        top_share * 100.0
                    ),
                )
            }
        } else if readiness >= 0.55 {
            (
                "ready",
                format!(
                    "{:.0}% of changes come with tests and {:.0}% are small",
                    tests_share * 100.0,
                    small_share * 100.0
                ),
            )
        } else {
            (
                "handle with care",
                format!(
                    "tests in {:.0}% of changes, {:.0}% small",
                    tests_share * 100.0,
                    small_share * 100.0
                ),
            )
        };
        let owners_l: Vec<(String, usize)> = owners
            .iter()
            .take(3)
            .map(|(a, n)| (labeler.label(a), *n))
            .collect();
        area_list.push(Area {
            name,
            commits: acc.commits,
            lines: acc.lines,
            contributors: acc.authors.len(),
            owners: owners_l,
            top_owner_share: top_share,
            with_tests_share: tests_share,
            fix_share,
            rework_share,
            small_share,
            median_lines: median(&mut acc.sizes),
            mix: acc.mix,
            readiness,
            verdict: verdict.into(),
            why,
        });
    }
    area_list.sort_by(|a, b| b.commits.cmp(&a.commits).then(a.name.cmp(&b.name)));

    // Teams: contributors' home areas, areas joined when they share most of their people.
    let mut person_area: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for &i in &human {
        let c = &commits[i];
        let mut seen = BTreeSet::new();
        for (f, _) in &c.files {
            let a = area_fn(f);
            if seen.insert(a.clone()) {
                *person_area
                    .entry(c.author.clone())
                    .or_default()
                    .entry(a)
                    .or_default() += 1;
            }
        }
    }
    let kept: BTreeSet<String> = area_list.iter().map(|a| a.name.clone()).collect();
    let mut area_people: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (p, m) in &person_area {
        let total: usize = m.values().sum();
        if total < 2 {
            continue;
        }
        for (a, n) in m {
            if kept.contains(a) && *n * 5 >= total {
                area_people.entry(a.clone()).or_default().insert(p.clone());
            }
        }
    }
    let names: Vec<String> = area_list.iter().map(|a| a.name.clone()).collect();
    let mut parent: Vec<usize> = (0..names.len()).collect();
    fn find(p: &mut [usize], x: usize) -> usize {
        let mut r = x;
        while p[r] != r {
            r = p[r];
        }
        let mut y = x;
        while p[y] != r {
            let n = p[y];
            p[y] = r;
            y = n;
        }
        r
    }
    for i in 0..names.len() {
        for j in (i + 1)..names.len() {
            let (Some(a), Some(b)) = (area_people.get(&names[i]), area_people.get(&names[j]))
            else {
                continue;
            };
            let inter = a.intersection(b).count();
            let uni = a.union(b).count();
            if uni > 0 && inter >= 2 && ratio(inter, uni) >= 0.5 {
                let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                parent[rj] = ri;
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..names.len() {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    let total_human = human.len().max(1);
    let mut teams = Vec::new();
    for idxs in groups.values() {
        let mut areas_t: Vec<&Area> = idxs.iter().map(|&i| &area_list[i]).collect();
        areas_t.sort_by_key(|a| std::cmp::Reverse(a.commits));
        let mut people: BTreeMap<String, usize> = BTreeMap::new();
        for a in &areas_t {
            if let Some(ps) = area_people.get(&a.name) {
                for p in ps {
                    *people.entry(p.clone()).or_default() +=
                        person_area[p].get(&a.name).copied().unwrap_or(0);
                }
            }
        }
        if people.is_empty() {
            continue;
        }
        let mut core: Vec<(String, usize)> = people.into_iter().collect();
        core.sort_by_key(|a| std::cmp::Reverse(a.1));
        let commits_t: usize = areas_t.iter().map(|a| a.commits).sum();
        let label = areas_t
            .iter()
            .take(2)
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(" + ");
        teams.push(Team {
            name: label,
            areas: areas_t.iter().map(|a| a.name.clone()).collect(),
            members: core.len(),
            core: core.iter().take(3).map(|(p, _)| labeler.label(p)).collect(),
            commits: commits_t,
            share: ratio(commits_t, total_human),
        });
    }
    teams.sort_by_key(|a| std::cmp::Reverse(a.commits));
    teams.truncate(12);

    // Hotspots and many hands.
    type FileStat = (usize, usize, BTreeSet<String>, Vec<String>);
    let mut file_stats: BTreeMap<String, FileStat> = BTreeMap::new();
    for &i in &human {
        let c = &commits[i];
        for (f, _) in &c.files {
            let e = file_stats.entry(f.clone()).or_default();
            e.0 += 1;
            if c.class == WorkClass::Fix {
                e.1 += 1;
                if e.3.len() < 8 {
                    e.3.push(c.sha.clone());
                }
            }
            e.2.insert(c.author.clone());
        }
    }
    let to_hot = |(f, (ch, fx, au, shas)): (&String, &FileStat)| Hotspot {
        file: f.clone(),
        area: area_fn(f),
        changes: *ch,
        fixes: *fx,
        authors: au.len(),
        fix_commits: shas.clone(),
    };
    let mut hotspots: Vec<Hotspot> = file_stats
        .iter()
        .filter(|(f, s)| s.1 >= 2 && !lp_repo::is_test_path(f) && !is_doc(f))
        .map(to_hot)
        .collect();
    hotspots.sort_by(|a, b| b.fixes.cmp(&a.fixes).then(b.changes.cmp(&a.changes)));
    hotspots.truncate(10);
    let mut many: Vec<Hotspot> = file_stats
        .iter()
        .filter(|(f, s)| s.2.len() >= 6 && !lp_repo::is_test_path(f) && !is_doc(f))
        .map(to_hot)
        .collect();
    many.sort_by(|a, b| b.authors.cmp(&a.authors).then(b.changes.cmp(&a.changes)));
    many.truncate(10);
    let single_owner: Vec<String> = area_list
        .iter()
        .filter(|a| a.top_owner_share >= 0.6 && a.commits >= 20)
        .map(|a| {
            format!(
                "{} ({:.0}% of {} changes by one person)",
                a.name,
                a.top_owner_share * 100.0,
                a.commits
            )
        })
        .collect();

    // Opportunities.
    let months = f64::from(opts.days) / 30.4;
    let h = &opts.hours;
    #[derive(Default)]
    struct OppAcc {
        workflow: String,
        hours: f64,
        share: f64,
        changes: usize,
        bots: usize,
        areas: BTreeMap<String, usize>,
        examples: Vec<String>,
        sizes: Vec<f64>,
        with_tests: usize,
        with_tests_fixed: usize,
        without_tests_fixed: usize,
    }
    let mut opp: BTreeMap<&str, OppAcc> = BTreeMap::new();
    for (i, c) in commits.iter().enumerate() {
        let lines = c.lines();
        let tests = c.touches_tests();
        let kind: Option<(&str, &str, f64, f64)> = if is_dependency_update(&c.subject, &c.files) {
            Some((
                "Dependency and toolchain updates",
                "change",
                h.dependency_update,
                0.8,
            ))
        } else if c.bot {
            None
        } else {
            match c.class {
                WorkClass::Fix if lines <= 80 => {
                    Some(("Small fixes", "test-first", h.small_fix, 0.5))
                }
                WorkClass::Docs => Some(("Documentation", "change", h.docs, 0.7)),
                WorkClass::Test => Some(("Test-only work", "test-first", h.tests, 0.6)),
                WorkClass::Refactor if lines <= 300 => {
                    Some(("Refactors", "safe-refactor", h.refactor, 0.4))
                }
                WorkClass::Chore => Some(("Chores", "change", h.chore, 0.7)),
                WorkClass::Feature if lines <= 150 && tests => Some((
                    "Small features with tests",
                    "contract-first",
                    h.small_feature,
                    0.3,
                )),
                _ => None,
            }
        };
        if let Some((k, wf, hrs, share)) = kind {
            let e = opp.entry(k).or_insert_with(|| OppAcc {
                workflow: wf.to_string(),
                hours: hrs,
                share,
                ..OppAcc::default()
            });
            if c.bot {
                e.bots += 1;
            } else {
                e.changes += 1;
                e.sizes.push(lines as f64);
                if tests {
                    e.with_tests += 1;
                    e.with_tests_fixed += usize::from(followed_by_fix[i]);
                } else {
                    e.without_tests_fixed += usize::from(followed_by_fix[i]);
                }
                if let Some((f, _)) = c.files.first() {
                    *e.areas.entry(area_fn(f)).or_default() += 1;
                }
                if e.examples.len() < 3 {
                    e.examples.push(c.subject.chars().take(90).collect());
                }
            }
        }
    }
    let mut opportunities: Vec<Opportunity> = opp
        .into_iter()
        .map(|(k, mut e)| {
            let mut ta: Vec<(String, usize)> = e.areas.into_iter().collect();
            ta.sort_by_key(|a| std::cmp::Reverse(a.1));
            Opportunity {
                kind: k.to_string(),
                workflow: e.workflow,
                changes: e.changes,
                already_automated: e.bots,
                hours_per_change: e.hours,
                agent_share: e.share,
                hours_per_month: e.changes as f64 * e.hours * e.share / months.max(0.1),
                top_areas: ta.into_iter().take(3).map(|(a, _)| a).collect(),
                examples: e.examples,
                p90_lines: pct(&mut e.sizes, 0.9),
                with_tests: e.with_tests,
                with_tests_followed_by_fix: e.with_tests_fixed,
                without_tests_followed_by_fix: e.without_tests_fixed,
            }
        })
        .filter(|o| o.changes > 0)
        .collect();
    opportunities.sort_by(|a, b| b.hours_per_month.total_cmp(&a.hours_per_month));
    let capacity: f64 = opportunities.iter().map(|o| o.hours_per_month).sum();

    // Habits worth spreading, measured on changes rather than people.
    let facts: Vec<habits::ChangeFacts<'_>> = human
        .iter()
        .map(|&i| &commits[i])
        .zip(human.iter())
        .filter(|(c, _)| c.touches_source() && c.class != WorkClass::Docs)
        .map(|(c, &i)| habits::ChangeFacts {
            sha: &c.sha,
            lines: c.lines(),
            tests: c.touches_tests(),
            files: c
                .files
                .iter()
                .filter(|(f, _)| !lp_repo::is_test_path(f) && !is_doc(f))
                .count(),
            areas: c
                .files
                .iter()
                .filter(|(f, _)| !lp_repo::is_test_path(f))
                .map(|(f, _)| area_fn(f))
                .collect::<BTreeSet<_>>()
                .len(),
            followed_by_fix: followed_by_fix[i],
        })
        .collect();
    let habits = habits::habits(&facts);

    // Summary.
    let mut sizes: Vec<f64> = human.iter().map(|&i| commits[i].lines() as f64).collect();
    let mut mix: BTreeMap<String, usize> = BTreeMap::new();
    for &i in &human {
        *mix.entry(commits[i].class.to_string()).or_default() += 1;
    }
    let src = human
        .iter()
        .filter(|&&i| commits[i].touches_source())
        .count();
    let with_tests = human
        .iter()
        .filter(|&&i| commits[i].touches_source() && commits[i].touches_tests())
        .count();
    let mut lead_m = lead.clone();
    let mut lead_p = lead.clone();
    let summary = Summary {
        repos: repos.iter().map(|r| repo_name(r)).collect(),
        days: opts.days,
        commits: commits.len(),
        human_commits: human.len(),
        bot_commits,
        contributors: person_area.len(),
        areas: area_list.len(),
        with_tests_share: ratio(with_tests, src),
        fix_share: ratio(
            human
                .iter()
                .filter(|&&i| commits[i].class == WorkClass::Fix)
                .count(),
            human.len(),
        ),
        rework_share: ratio(human.iter().filter(|&&i| rework[i]).count(), human.len()),
        median_lines: median(&mut sizes),
        lead_time_median_hours: if lead.len() >= 3 {
            Some(median(&mut lead_m))
        } else {
            None
        },
        lead_time_p90_hours: if lead.len() >= 3 {
            Some(pct(&mut lead_p, 0.9))
        } else {
            None
        },
        merges,
        mix,
    };

    // The plan.
    let mut plan = Vec::new();
    let ready: Vec<&Area> = area_list
        .iter()
        .filter(|a| a.verdict == "ready")
        .take(3)
        .collect();
    if let Some(o) = opportunities.first() {
        let where_ = if ready.is_empty() {
            o.top_areas.join(", ")
        } else {
            ready
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        plan.push(Step {
            title: format!("Delegate {} first", o.kind.to_lowercase()),
            detail: format!(
                "{} such changes in {} days; with the {} workflow agents can take about {:.0}% of them, in {}.",
                o.changes, opts.days, o.workflow, o.agent_share * 100.0, where_
            ),
            command: Some(format!("launchpad do \"<the next one>\" --workflow {}", o.workflow)),
            hours_per_month: Some(o.hours_per_month),
        });
    }
    for o in opportunities.iter().skip(1).take(2) {
        plan.push(Step {
            title: format!("Then {}", o.kind.to_lowercase()),
            detail: format!(
                "{} changes; workflow {}; mostly in {}.",
                o.changes,
                o.workflow,
                o.top_areas.join(", ")
            ),
            command: None,
            hours_per_month: Some(o.hours_per_month),
        });
    }
    if let Some(hb) = habits.iter().find(|h| h.helps && h.confidence != "thin") {
        plan.push(Step {
            title: format!("Make \"{}\" how everyone works", hb.title.to_lowercase()),
            detail: hb.statement.clone(),
            command: Some("launchpad insights --propose".into()),
            hours_per_month: None,
        });
    }
    let need_tests: Vec<&Area> = area_list
        .iter()
        .filter(|a| a.verdict == "needs tests first")
        .take(3)
        .collect();
    if !need_tests.is_empty() {
        plan.push(Step {
            title: "Add tests where agents cannot be checked yet".into(),
            detail: format!(
                "{}: changes here rarely come with tests, so no one can prove an agent's work. A test-first workflow builds the safety net as work happens.",
                need_tests.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
            ),
            command: Some("launchpad do \"add tests for <module>\" --workflow test-first".into()),
            hours_per_month: None,
        });
    }
    if let Some(hs) = hotspots.first() {
        plan.push(Step {
            title: "Put the hotspots under a stricter workflow".into(),
            detail: format!(
                "{} was fixed {} times in {} changes by {} people. Each change there starts with a failing test that shows the problem, then the smallest fix.",
                hs.file, hs.fixes, hs.changes, hs.authors
            ),
            command: Some("launchpad insights --propose".into()),
            hours_per_month: None,
        });
    }
    if let Some(s) = single_owner.first() {
        plan.push(Step {
            title: "Lower the single-owner risk".into(),
            detail: format!("{s}. Encoding how that person works as a workflow lets others, and agents, work there safely."),
            command: Some("launchpad workflows import <their notes or skill>".into()),
            hours_per_month: None,
        });
    }

    let newest = commits.last().map_or(0, |c| c.time);
    let org_changes: Vec<org::OrgChange<'_>> = human
        .iter()
        .map(|&i| {
            let c = &commits[i];
            let src: Vec<&str> = c
                .files
                .iter()
                .filter(|(f, _)| !lp_repo::is_test_path(f) && !is_doc(f))
                .map(|(f, _)| f.as_str())
                .collect();
            org::OrgChange {
                time: c.time,
                author: &c.author,
                sha: &c.sha,
                areas: src.iter().map(|f| area_fn(f)).collect(),
                files: src,
                followed_by_fix: followed_by_fix[i],
            }
        })
        .filter(|c| !c.areas.is_empty())
        .collect();
    let org_model = org::model(
        &org_changes,
        &org::OrgContext {
            declared: &opts.declared_teams,
            newest,
        },
        &mut |a| labeler.label(a),
    );

    let mut notes = vec![format!(
        "Read from git alone: {} commits by {} contributors over {} days. Contributors are shown as anonymous labels{}.",
        commits.len(),
        person_area.len(),
        opts.days,
        if opts.names {
            " (names shown on request)"
        } else {
            ""
        }
    )];
    notes.push("Hours are estimates from the stated hours per change and the share agents can take; tune them with --hours.".into());
    if merges < 3 {
        notes.push("This repository squash-merges or rebases, so lead time needs the forge's review data (through an MCP server); it is not estimated here.".into());
    }
    if human.len() < 100 {
        notes.push(format!(
            "Only {} changes by people in {} days: findings are marked thin until there is more history. A longer window may help: --days {}.",
            human.len(),
            opts.days,
            (opts.days * 4).min(3650)
        ));
    }
    notes.push("Habits compare changes, not people, and show association in this history, not proof of cause.".into());
    if bot_commits > 0 {
        notes.push(format!(
            "{bot_commits} commits by bots are counted as already automated."
        ));
    }

    Ok(Insights {
        summary,
        teams,
        areas: area_list,
        hotspots,
        many_hands: many,
        single_owner,
        opportunities,
        capacity_hours_per_month: capacity,
        capacity_engineers: capacity / 140.0,
        habits,
        org: org_model,
        plan,
        hours: opts.hours.clone(),
        notes,
    })
}

/// [`analyze`] for one repository, cached under `.launchpad/cache/` by the commit at HEAD and
/// the options, so a second look at an unchanged repository costs a file read.
pub fn analyze_cached(repo: &Path, opts: &Options) -> Result<Insights, InsightsError> {
    let head = git(repo, &["rev-parse", "HEAD"])
        .map(|h| h.trim().to_string())
        .unwrap_or_default();
    if head.is_empty() {
        return analyze(&[repo.to_path_buf()], opts);
    }
    let key = format!(
        "insights-{}-{}-{}-{}-{}-{}.json",
        env!("CARGO_PKG_VERSION"),
        &head[..head.len().min(16)],
        opts.days,
        opts.max_commits,
        u8::from(opts.names),
        (serde_json::to_string(&opts.hours).unwrap_or_default()
            + &serde_json::to_string(&opts.declared_teams).unwrap_or_default())
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            })
    );
    let dir = repo.join(".launchpad").join("cache");
    let path = dir.join(&key);
    if let Some(ins) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Insights>(&t).ok())
    {
        return Ok(ins);
    }
    let ins = analyze(&[repo.to_path_buf()], opts)?;
    if std::fs::create_dir_all(&dir).is_ok() {
        // The cache ignores itself, so it is never committed in any repository.
        let ignore = dir.join(".gitignore");
        if !ignore.exists() {
            let _ = std::fs::write(&ignore, "*\n");
        }
        if let Ok(old) = std::fs::read_dir(&dir) {
            for e in old.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with("insights-") && n != key {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        if let Ok(text) = serde_json::to_string(&ins) {
            let _ = std::fs::write(&path, text);
        }
    }
    Ok(ins)
}

#[cfg(test)]
mod tests {
    use super::renamed_to;

    #[test]
    fn renames_resolve_to_the_new_path() {
        assert_eq!(
            renamed_to("tokio/{src => examples_old}/x.rs"),
            "tokio/examples_old/x.rs"
        );
        assert_eq!(renamed_to("{a => b}/c.rs"), "b/c.rs");
        assert_eq!(renamed_to("src/{old.rs => new.rs}"), "src/new.rs");
        assert_eq!(renamed_to("a/{ => sub}/c.rs"), "a/sub/c.rs");
        assert_eq!(renamed_to("old.rs => new.rs"), "new.rs");
        assert_eq!(renamed_to("plain/path.rs"), "plain/path.rs");
    }
}
