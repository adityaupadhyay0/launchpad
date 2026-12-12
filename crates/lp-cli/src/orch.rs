//! `launchpad orchestration`, `launchpad intent`, `launchpad measures` and
//! `launchpad reviews`: how the team works, what changes are for, whether the team is getting
//! faster, and what reviewers keep asking for. Every decision is recorded.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use lp_orch::intent::{self, IntentStatus};
use lp_orch::{Orchestration, Prices, record};

use crate::orgmodel::Paint;

#[derive(Debug, Subcommand)]
pub enum OrchCmd {
    /// What is in force: the layers, and for a path the settings with the layer that set each.
    Show {
        /// A file or directory to resolve.
        #[arg(long)]
        path: Option<String>,
    },
    /// Write the Launchpad Method to .launchpad/orchestration.toml to start changing it.
    Init {
        /// Make the areas that need the most fixes strict.
        #[arg(long)]
        from_history: bool,
        /// Start from a field-guide orchestration instead of the Method.
        #[arg(long, value_name = "CARD")]
        from: Option<String>,
    },
    /// The field guide: orchestrations to read and borrow from, built from public writing.
    /// With a name, the whole card; with --draft, its orchestration written to
    /// .launchpad/proposed/orchestration.toml beside yours, nothing changed.
    Guide {
        name: Option<String>,
        #[arg(long)]
        draft: bool,
    },
    /// Change one setting on one layer: `set area:src/pay rigour=strict`.
    Set {
        /// defaults, team:<name> or area:<path>.
        layer: String,
        /// key=value, e.g. rigour=proof, wip_limit=4, agents=false, reviewers=owner,team.
        setting: String,
        /// Show what the change would have done to this many recent commits, and change
        /// nothing.
        #[arg(long, value_name = "COMMITS")]
        replay: Option<usize>,
    },
    /// What checking the current change will cost and which checks run, per area touched.
    Estimate {
        /// Compare with this commit (default: the last commit).
        #[arg(long, default_value = "HEAD")]
        base: String,
    },
    /// The record of every decision about how the team works, and whether it is intact.
    Record,
}

#[derive(Debug, Subcommand)]
pub enum IntentCmd {
    /// Draft an intent: what changes in an area are for.
    New {
        /// One line: what this is about.
        title: String,
        /// The path it covers.
        #[arg(long)]
        area: String,
        /// Something a change here must do (repeatable).
        #[arg(long)]
        must: Vec<String>,
        /// Something a change here must never do (repeatable).
        #[arg(long)]
        never: Vec<String>,
        /// A test file that holds it (repeatable).
        #[arg(long)]
        test: Vec<String>,
        /// Where it came from: a ticket or request.
        #[arg(long)]
        source: Option<String>,
    },
    /// Draft an intent from a ticket: one model drafts what a change must and must never do,
    /// a different model reads the draft back without seeing the ticket, and the owner compares
    /// the two before confirming.
    FromTicket {
        /// A file holding the ticket's text (or - for standard input).
        file: PathBuf,
        /// The path it covers.
        #[arg(long)]
        area: String,
        /// A test file that holds it (repeatable).
        #[arg(long)]
        test: Vec<String>,
        /// Model that drafts (default: the repository's planning model).
        #[arg(long)]
        draft_model: Option<String>,
        /// A different model that reads the draft back.
        #[arg(long)]
        restate_model: Option<String>,
    },
    /// Every intent and its state.
    List,
    /// An intent read back in plain words.
    Show { id: String },
    /// Confirm an intent as yourself; its tests are fingerprinted now.
    Confirm { id: String },
    /// Intents that need a person: drafts, missing tests, tests changed since confirmation.
    Check,
}

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

pub fn run_orchestration(repo: &Path, cmd: &OrchCmd, json: bool) -> Result<ExitCode, String> {
    let paint = Paint::new();
    let teams = lp_orch::declared_teams(repo);
    let (mut o, exists) = Orchestration::load_or_default(repo).map_err(err)?;
    match cmd {
        OrchCmd::Show { path } => {
            if json {
                let resolved = path.as_ref().map(|p| o.resolve(p, &teams));
                crate::print_json(&serde_json::json!({
                    "orchestration": o, "written": exists, "resolved": resolved
                }))?;
                return Ok(ExitCode::SUCCESS);
            }
            println!(
                "{}  {}",
                paint.head(&o.name.to_uppercase()),
                paint.dim(if exists {
                    ".launchpad/orchestration.toml"
                } else {
                    "the default; `launchpad orchestration init` to change it"
                })
            );
            if !o.description.is_empty() {
                println!("{}", paint.dim(&o.description));
            }
            let d = o.resolve(".", &[]);
            println!(
                "\n{}  workflow {} · rigour {} · reviewers {} · at most {} agent changes open · agents {}",
                paint.head("defaults"),
                d.workflow,
                d.rigour.as_str(),
                d.reviewers.join(", "),
                d.wip_limit,
                if d.agents { "on" } else { "off" }
            );
            for (name, l) in &o.team {
                println!("{}  {}", paint.head(&format!("team {name}")), layer_line(l));
            }
            for (name, l) in &o.area {
                println!("{}  {}", paint.head(&format!("area {name}")), layer_line(l));
            }
            if let Some(p) = path {
                let r = o.resolve(p, &teams);
                println!("\n{} {}", paint.head("IN FORCE FOR"), p);
                for (k, v) in [
                    ("workflow", r.workflow.clone()),
                    ("rigour", r.rigour.as_str().to_string()),
                    ("reviewers", r.reviewers.join(", ")),
                    ("wip_limit", r.wip_limit.to_string()),
                    ("agents", r.agents.to_string()),
                    ("intents", r.intents.to_string()),
                ] {
                    println!(
                        "  {k:<10} {v:<20} {}",
                        paint.dim(&format!("set by {}", r.set_by[k]))
                    );
                }
                println!("  {:<10} {}", "checks", r.checks.join(", "));
            }
            Ok(ExitCode::SUCCESS)
        }
        OrchCmd::Init { from_history, from } => {
            if exists {
                return Err(".launchpad/orchestration.toml already exists; change it with `launchpad orchestration set`".into());
            }
            if let Some(name) = from {
                let card = lp_orch::guide::card(name)
                    .ok_or_else(|| format!("no orchestration {name} in the field guide; see `launchpad orchestration guide`"))?;
                o = card.orchestration.clone();
            }
            let mut strict = Vec::new();
            if *from_history {
                let ins = crate::orgmodel::read_history(repo, None, false)?;
                for h in ins.hotspots.iter().filter(|h| h.fixes >= 3).take(5) {
                    let area = h
                        .file
                        .rsplit_once('/')
                        .map_or(h.file.as_str(), |(d, _)| d)
                        .to_string();
                    let covered = strict.iter().any(|s: &String| {
                        area == *s
                            || area.starts_with(&format!("{s}/"))
                            || s.starts_with(&format!("{area}/"))
                    });
                    if !covered && !o.area.contains_key(&area) {
                        o.set(&format!("area:{area}"), "rigour", "strict")
                            .map_err(err)?;
                        strict.push(area);
                    }
                }
            }
            o.save(repo).map_err(err)?;
            record::append(
                repo,
                &record::who(repo),
                "orchestration.init",
                serde_json::json!({ "from": "Launchpad Method", "strict_areas": strict }),
            )
            .map_err(err)?;
            println!(
                "{} Wrote the Launchpad Method to .launchpad/orchestration.toml",
                paint.good("✓")
            );
            for a in &strict {
                println!(
                    "  {} {a}: strict, because it needs the most fixes",
                    paint.warn("!")
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        OrchCmd::Set {
            layer,
            setting,
            replay,
        } => {
            let (k, v) = setting
                .split_once('=')
                .ok_or_else(|| "write the setting as key=value, e.g. rigour=strict".to_string())?;
            let before = o.clone();
            o.set(layer, k.trim(), v.trim()).map_err(err)?;
            if o == before {
                println!("Nothing changed.");
                return Ok(ExitCode::SUCCESS);
            }
            if let Some(n) = replay {
                let r = lp_orch::replay(repo, &before, &o, *n);
                if json {
                    crate::print_json(&serde_json::to_value(&r).map_err(err)?)?;
                    return Ok(ExitCode::SUCCESS);
                }
                println!(
                    "{}  {}",
                    paint.head("REPLAY"),
                    paint.dim(&format!(
                        "{layer}: {} = {} over the last {} commits; nothing changed yet",
                        k.trim(),
                        v.trim(),
                        r.current.commits
                    ))
                );
                let row = |label: &str, a: String, b: String| {
                    let mark = if a == b {
                        paint.dim("=")
                    } else {
                        paint.warn("→")
                    };
                    println!("  {label:<26} {a:>10} {mark} {b}");
                };
                row(
                    "model reviews",
                    r.current.model_reviews.to_string(),
                    r.proposed.model_reviews.to_string(),
                );
                row(
                    "model review cost",
                    format!("${:.4}", r.current.usd),
                    format!("${:.4}", r.proposed.usd),
                );
                row(
                    "held for a person",
                    r.current.held.to_string(),
                    r.proposed.held.to_string(),
                );
                row(
                    "needing a proof",
                    r.current.proof.to_string(),
                    r.proposed.proof.to_string(),
                );
                for (sha, subject, what) in r.changed.iter().take(10) {
                    println!(
                        "    {sha} {}  {}",
                        subject.chars().take(60).collect::<String>(),
                        paint.dim(what)
                    );
                }
                println!(
                    "\n  {}",
                    paint.dim(&format!(
                        "Make it so: launchpad orchestration set {layer} {}={}",
                        k.trim(),
                        v.trim()
                    ))
                );
                return Ok(ExitCode::SUCCESS);
            }
            o.save(repo).map_err(err)?;
            let d = record::append(
                repo,
                &record::who(repo),
                "orchestration.set",
                serde_json::json!({ "layer": layer, "key": k.trim(), "value": v.trim() }),
            )
            .map_err(err)?;
            println!(
                "{} {layer}: {} = {}  {}",
                paint.good("✓"),
                k.trim(),
                v.trim(),
                paint.dim(&format!("recorded as decision {}", d.seq))
            );
            Ok(ExitCode::SUCCESS)
        }
        OrchCmd::Estimate { base } => {
            let per_file = added_lines(repo, base)?;
            let mut by_area: std::collections::BTreeMap<String, (lp_orch::Resolved, u32)> =
                std::collections::BTreeMap::new();
            for (f, n) in per_file {
                if f.starts_with(".launchpad/") || f.starts_with(".agents/") {
                    continue;
                }
                let r = o.resolve(&f, &teams);
                let key = r
                    .area
                    .clone()
                    .or_else(|| r.team.clone())
                    .unwrap_or_else(|| "defaults".into());
                by_area.entry(key).or_insert((r, 0)).1 += n;
            }
            let estimates: Vec<lp_orch::Estimate> = by_area
                .values()
                .map(|(r, n)| lp_orch::estimate(r, *n, Prices::default()))
                .collect();
            let total: f64 = estimates.iter().map(|e| e.usd).sum();
            let (wip_ok, open, limit) = lp_orch::wip_allows(repo, &o);
            if json {
                crate::print_json(&serde_json::json!({
                    "estimates": estimates, "usd": total,
                    "wip": {"open": open, "limit": limit, "allows": wip_ok}
                }))?;
                return Ok(ExitCode::SUCCESS);
            }
            println!(
                "{}  {}",
                paint.head("COST OF CHECKING THIS CHANGE"),
                paint.dim(&format!("since {base}"))
            );
            if estimates.is_empty() {
                println!("Nothing changed.");
            }
            for (key, e) in by_area.keys().zip(&estimates) {
                println!(
                    "  {key:<28} {:>5} lines  {:<8}  {}",
                    e.added_lines,
                    e.rigour.as_str(),
                    if e.model_review {
                        format!(
                            "model review ~{} tokens, ${:.4}{}",
                            e.input_tokens + e.output_tokens,
                            e.usd,
                            if e.auto_approved { "" } else { " (asks first)" }
                        )
                    } else {
                        paint.good("free checks only")
                    }
                );
            }
            println!(
                "  {}",
                paint.dim(&format!(
                    "total ${total:.4}; free checks cost nothing and run first"
                ))
            );
            println!(
                "  {}",
                if wip_ok {
                    paint.dim(&format!("{open} of {limit} agent changes open"))
                } else {
                    paint.warn(&format!(
                        "{open} agent changes open, limit {limit}: review before starting more"
                    ))
                }
            );
            Ok(ExitCode::SUCCESS)
        }
        OrchCmd::Guide { name, draft } => {
            let Some(name) = name else {
                let cards = lp_orch::guide::cards();
                if json {
                    crate::print_json(&serde_json::to_value(&cards).map_err(err)?)?;
                    return Ok(ExitCode::SUCCESS);
                }
                println!(
                    "{}  {}",
                    paint.head("FIELD GUIDE"),
                    paint.dim("orchestrations to read and borrow from")
                );
                for c in &cards {
                    println!(
                        "\n  {}  {}",
                        paint.head(&c.name),
                        if c.status == "draft" {
                            paint.warn("draft")
                        } else {
                            paint.good("published")
                        }
                    );
                    println!("  {}", c.title);
                    println!("  {}", paint.dim(&c.summary));
                }
                println!(
                    "\n{}",
                    paint.dim("Drafts are built from public writing, not checked with anyone at the company, and imply no endorsement. `launchpad orchestration guide <name>` to read one.")
                );
                return Ok(ExitCode::SUCCESS);
            };
            let c = lp_orch::guide::card(name)
                .ok_or_else(|| format!("no orchestration {name} in the field guide"))?;
            if *draft {
                let p = repo.join(".launchpad/proposed/orchestration.toml");
                if let Some(d) = p.parent() {
                    std::fs::create_dir_all(d).map_err(err)?;
                }
                let body = toml::to_string_pretty(&c.orchestration).map_err(err)?;
                std::fs::write(&p, format!("# Draft from the field guide: {}\n# {}\n# Nothing is in force until you copy what you want into .launchpad/orchestration.toml\n# or set it with `launchpad orchestration set`.\n\n{body}", c.title, c.built_from)).map_err(err)?;
                println!(
                    "{} Wrote .launchpad/proposed/orchestration.toml; nothing changed in how the team works.",
                    paint.good("✓")
                );
                let teams = lp_orch::declared_teams(repo);
                let mine = o.resolve(".", &teams);
                let theirs = c.orchestration.resolve(".", &teams);
                for (k, a, b) in [
                    ("workflow", mine.workflow.clone(), theirs.workflow.clone()),
                    (
                        "rigour",
                        mine.rigour.as_str().to_string(),
                        theirs.rigour.as_str().to_string(),
                    ),
                    (
                        "reviewers",
                        mine.reviewers.join(", "),
                        theirs.reviewers.join(", "),
                    ),
                ] {
                    if a != b {
                        println!(
                            "  {k:<10} {a} → {b}   `launchpad orchestration set defaults {k}={}`",
                            b.replace(", ", ",")
                        );
                    }
                }
                return Ok(ExitCode::SUCCESS);
            }
            if json {
                crate::print_json(&serde_json::to_value(&c).map_err(err)?)?;
                return Ok(ExitCode::SUCCESS);
            }
            println!(
                "{}  {}",
                paint.head(&c.title.to_uppercase()),
                if c.status == "draft" {
                    paint.warn("draft")
                } else {
                    paint.good("published")
                }
            );
            println!("{}\n", c.summary);
            let section = |t: &str, items: &[String]| {
                if !items.is_empty() {
                    println!("{}", paint.head(t));
                    for i in items {
                        println!("  · {i}");
                    }
                    println!();
                }
            };
            println!("{}", paint.head("HOW THE WORK FLOWS"));
            for (i, f) in c.flow.iter().enumerate() {
                println!("  {}. {f}", i + 1);
            }
            println!();
            section("WHO DOES WHAT", &c.roles);
            section("WHAT IT NEEDS", &c.prerequisites);
            section("FITS", &c.fits);
            section("DOES NOT FIT", &c.does_not_fit);
            let r = c.orchestration.resolve(".", &[]);
            println!("{}", paint.head("AS AN ORCHESTRATION"));
            println!(
                "  workflow {} · rigour {} · reviewers {}",
                r.workflow,
                r.rigour.as_str(),
                r.reviewers.join(", ")
            );
            println!("\n{}", paint.dim(&c.built_from));
            for s in &c.sources {
                println!("{}", paint.dim(s));
            }
            println!(
                "\n{}",
                paint.dim(&format!(
                    "Borrow from it: `launchpad orchestration guide {} --draft`",
                    c.name
                ))
            );
            Ok(ExitCode::SUCCESS)
        }
        OrchCmd::Record => {
            let list = record::entries(repo).map_err(err)?;
            let verified = record::verify_entries(&list);
            if json {
                crate::print_json(&serde_json::json!({
                    "decisions": list, "intact": verified.is_ok(),
                    "error": verified.as_ref().err().map(ToString::to_string)
                }))?;
            } else {
                for d in &list {
                    println!(
                        "{:>4}  {:<26} {:<16} {}",
                        d.seq,
                        d.kind,
                        d.by,
                        paint.dim(&d.detail.to_string())
                    );
                }
                match &verified {
                    Ok(n) => println!("{} {n} decisions, chain intact", paint.good("✓")),
                    Err(e) => println!("{} {e}", paint.bad("✗")),
                }
            }
            Ok(if verified.is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
    }
}

fn layer_line(l: &lp_orch::Layer) -> String {
    let mut parts = Vec::new();
    if let Some(w) = &l.workflow {
        parts.push(format!("workflow {w}"));
    }
    if let Some(r) = l.rigour {
        parts.push(format!("rigour {}", r.as_str()));
    }
    if let Some(r) = &l.reviewers {
        parts.push(format!("reviewers {}", r.join(", ")));
    }
    if let Some(w) = l.wip_limit {
        parts.push(format!("wip {w}"));
    }
    if let Some(a) = l.agents {
        parts.push(format!("agents {}", if a { "on" } else { "off" }));
    }
    if let Some(i) = l.intents {
        parts.push(format!(
            "intents {}",
            if i { "required" } else { "optional" }
        ));
    }
    parts.join(" · ")
}

/// Added lines per file since `base`, including untracked files.
fn added_lines(repo: &Path, base: &str) -> Result<Vec<(String, u32)>, String> {
    if base.starts_with('-') {
        return Err(format!("not a revision: {base}"));
    }
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["diff", "--numstat", base, "--"])
        .output()
        .map_err(err)?;
    let mut v: Vec<(String, u32)> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let added = p.next()?.parse().ok()?;
            let _ = p.next();
            Some((p.next()?.to_string(), added))
        })
        .collect();
    let untracked = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["ls-files", "--others", "--exclude-standard"])
        .output()
        .map_err(err)?;
    for f in String::from_utf8_lossy(&untracked.stdout).lines() {
        let n = std::fs::read_to_string(repo.join(f))
            .map(|t| t.lines().count() as u32)
            .unwrap_or(0);
        v.push((f.to_string(), n));
    }
    Ok(v)
}

pub fn run_intent(repo: &Path, cmd: &IntentCmd, json: bool) -> Result<ExitCode, String> {
    let paint = Paint::new();
    match cmd {
        IntentCmd::New {
            title,
            area,
            must,
            never,
            test,
            source,
        } => {
            let i = intent::create(
                repo,
                title,
                area,
                must.clone(),
                never.clone(),
                test.clone(),
                source.clone(),
            )
            .map_err(err)?;
            record::append(
                repo,
                &record::who(repo),
                "intent.draft",
                serde_json::json!({"id": i.id, "area": i.area}),
            )
            .map_err(err)?;
            if json {
                crate::print_json(&serde_json::to_value(&i).map_err(err)?)?;
            } else {
                println!("{} Drafted {}", paint.good("✓"), i.id);
                println!("  {}", intent::readback(&i));
                println!(
                    "  {}",
                    paint.dim(&format!(
                        "If that says what you meant, `launchpad intent confirm {}`{}.",
                        i.id,
                        i.owner
                            .as_deref()
                            .map(|o| format!(" (owner: {o})"))
                            .unwrap_or_default()
                    ))
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        IntentCmd::FromTicket {
            file,
            area,
            test,
            draft_model,
            restate_model,
        } => {
            let ticket = if file.as_os_str() == "-" {
                let mut t = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut t).map_err(err)?;
                t
            } else {
                std::fs::read_to_string(file)
                    .map_err(|e| format!("cannot read {}: {e}", file.display()))?
            };
            let r = crate::gate::Reviewer::for_repo(repo, None, draft_model.as_deref())?;
            let restate = restate_model.clone().unwrap_or_else(|| {
                if r.model.contains("haiku")
                    || r.model.contains("sonnet")
                    || r.model.contains("opus")
                {
                    if r.model.contains("haiku") {
                        "sonnet".into()
                    } else {
                        "haiku".into()
                    }
                } else if r.model.contains("neon") {
                    "gemini-4-hydrogen-medium".into()
                } else {
                    "gemini-4-neon-medium".into()
                }
            });
            let draft = r.model.clone();
            let i = intent::from_ticket(
                repo,
                &ticket,
                &file.display().to_string(),
                area,
                test.clone(),
                |role, prompt| {
                    let model = if role == "draft" {
                        draft.clone()
                    } else {
                        restate.clone()
                    };
                    let req = lp_model::ModelRequest {
                        stage: lp_model::Stage::Plan,
                        model,
                        prompt: prompt.to_string(),
                        mode: lp_model::Mode::ReadOnly,
                        workdir: None,
                        timeout_s: 300,
                    };
                    r.gateway.complete(&req).map(|x| x.text).map_err(err)
                },
            )?;
            record::append(
                repo,
                &record::who(repo),
                "intent.draft",
                serde_json::json!({"id": i.id, "area": i.area, "from": i.source}),
            )
            .map_err(err)?;
            if json {
                crate::print_json(&serde_json::to_value(&i).map_err(err)?)?;
                return Ok(ExitCode::SUCCESS);
            }
            println!(
                "{} Drafted {} from {}",
                paint.good("✓"),
                i.id,
                file.display()
            );
            println!("\n  {}", paint.head("WHAT IT SAYS"));
            println!("  {}", intent::readback(&i));
            println!(
                "\n  {}",
                paint.head(&format!("HOW {restate} READ IT, WITHOUT THE TICKET"))
            );
            println!("  {}", i.restatement.as_deref().unwrap_or(""));
            println!(
                "\n  {}",
                paint.dim(&format!(
                    "If both say what you meant, `launchpad intent confirm {}`; otherwise edit .launchpad/intents/{}.toml.",
                    i.id, i.id
                ))
            );
            Ok(ExitCode::SUCCESS)
        }
        IntentCmd::List => {
            let all = intent::list(repo).map_err(err)?;
            if json {
                crate::print_json(&serde_json::to_value(&all).map_err(err)?)?;
                return Ok(ExitCode::SUCCESS);
            }
            if all.is_empty() {
                println!(
                    "No intents yet. `launchpad intent new \"<what>\" --area <path> --must \"...\"`"
                );
            }
            for i in &all {
                let mark = match i.status {
                    IntentStatus::Confirmed => paint.good("✓"),
                    IntentStatus::Draft => paint.warn("·"),
                };
                println!("{mark} {}  {}  {}", i.id, i.title, paint.dim(&i.area));
            }
            Ok(ExitCode::SUCCESS)
        }
        IntentCmd::Show { id } => {
            let i = intent::get(repo, id).map_err(err)?;
            if json {
                crate::print_json(
                    &serde_json::json!({"intent": i, "readback": intent::readback(&i)}),
                )?;
            } else {
                println!("{}", intent::readback(&i));
            }
            Ok(ExitCode::SUCCESS)
        }
        IntentCmd::Confirm { id } => {
            let by = record::who(repo);
            let i = intent::confirm(repo, id, &by).map_err(err)?;
            record::append(
                repo,
                &by,
                "intent.confirm",
                serde_json::json!({"id": i.id, "tests_fingerprint": i.tests_fingerprint}),
            )
            .map_err(err)?;
            println!("{} {} confirmed by {by}", paint.good("✓"), i.id);
            Ok(ExitCode::SUCCESS)
        }
        IntentCmd::Check => {
            let issues = intent::check(repo).map_err(err)?;
            if json {
                crate::print_json(&serde_json::to_value(&issues).map_err(err)?)?;
            } else if issues.is_empty() {
                println!(
                    "{} Every intent is confirmed and held by unchanged tests.",
                    paint.good("✓")
                );
            } else {
                for i in &issues {
                    println!("{} {}: {}", paint.warn("!"), i.id, i.detail);
                }
            }
            let blocking = issues.iter().any(|i| {
                matches!(
                    i.kind,
                    intent::IssueKind::TestsChanged | intent::IssueKind::TestMissing
                )
            });
            Ok(if blocking {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            })
        }
    }
}

pub fn run_measures(repo: &Path, days: u32, github: bool, json: bool) -> Result<ExitCode, String> {
    let paint = Paint::new();
    let reviews = if github {
        lp_orch::measures::review_hours_from_github(repo)
    } else {
        None
    };
    if github && reviews.is_none() {
        eprintln!("Could not read pull requests from GitHub (is `gh` signed in?).");
    }
    let m = lp_orch::measures::measure(repo, days, reviews);
    if json {
        crate::print_json(&serde_json::to_value(&m).map_err(err)?)?;
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "{}  {}",
        paint.head("TEAM MEASURES"),
        paint.dim(&format!(
            "last {days} days, {} changes, measured on changes, never people",
            m.changes
        ))
    );
    let pct = |x: f64| format!("{:.0}%", x * 100.0);
    println!("  trusted changes per week     {}", m.trusted_per_week);
    println!(
        "  follow-up fixes per change   {}",
        pct(m.follow_up_fix_rate)
    );
    println!(
        "  checked against house style  {}",
        m.checked_share
            .map_or_else(|| paint.dim("not yet measured"), pct)
    );
    println!(
        "  newcomer to first safe change {}",
        m.newcomer_median_days.map_or_else(
            || paint.dim("no newcomers"),
            |d| format!("{d} days (median of {})", m.newcomers)
        )
    );
    println!(
        "  review time per change      {}",
        m.review_median_hours.map_or_else(
            || paint.dim("needs --github"),
            |h| format!(
                "{h} hours (median of {} pull requests)",
                m.reviewed_pull_requests
            )
        )
    );
    if !m.weeks.is_empty() {
        println!("\n  {}", paint.dim("week          changes  trusted"));
        for w in m.weeks.iter().rev().take(8).rev() {
            println!("  {}  {:>7}  {:>7}", w.week, w.changes, w.trusted);
        }
    }
    for n in &m.notes {
        println!("{}", paint.dim(n));
    }
    Ok(ExitCode::SUCCESS)
}

pub fn run_reviews(
    repo: &Path,
    from: Option<&Path>,
    min: usize,
    pages: usize,
    rule: Option<&str>,
    json: bool,
) -> Result<ExitCode, String> {
    let paint = Paint::new();
    let comments = match from {
        Some(f) => lp_style::reviews::from_file(f).map_err(err)?,
        None => lp_style::reviews::from_github(repo, pages).map_err(err)?,
    };
    let found = lp_style::reviews::repeated(&comments, min.max(2));
    if let Some(avoid) = rule {
        let c = found
            .iter()
            .find(|c| c.avoid == avoid || c.avoid.eq_ignore_ascii_case(avoid))
            .ok_or_else(|| format!("no repeated correction about {avoid}"))?;
        let mut conv = lp_style::confirmed::Conventions::load(repo)
            .map_err(err)?
            .unwrap_or_default();
        let id = lp_style::confirmed::custom_id(&c.avoid);
        let message = match &c.prefer {
            Some(p) => format!("Reviewers asked for {p} instead of {}", c.avoid),
            None => format!("Reviewers asked not to add {}", c.avoid),
        };
        conv.add_custom(lp_style::confirmed::CustomRule {
            id: id.clone(),
            forbid: c.avoid.clone(),
            prefer: c.prefer.clone(),
            message,
            status: lp_style::confirmed::Status::Confirmed,
            paths: Vec::new(),
            source: Some(format!(
                "{} review comments by {} reviewer{}",
                c.count,
                c.reviewers,
                if c.reviewers == 1 { "" } else { "s" }
            )),
        });
        conv.save(&lp_style::confirmed::confirmed_path(repo))
            .map_err(err)?;
        record::append(
            repo,
            &record::who(repo),
            "conventions.rule_from_reviews",
            serde_json::json!({"id": id, "count": c.count}),
        )
        .map_err(err)?;
        let _ = lp_style::context::stale(repo, &conv)
            .is_empty()
            .then_some(())
            .or_else(|| {
                lp_style::context::write(repo, &conv, false)
                    .ok()
                    .map(|_| ())
            });
        println!(
            "{} {id} is now checked on every change. Undo with `launchpad conventions --reject {id}`.",
            paint.good("✓")
        );
        return Ok(ExitCode::SUCCESS);
    }
    if json {
        crate::print_json(&serde_json::json!({"comments": comments.len(), "repeated": found}))?;
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "{}  {}",
        paint.head("WHAT REVIEWERS KEEP SAYING"),
        paint.dim(&format!("{} review comments read", comments.len()))
    );
    if found.is_empty() {
        println!("No correction was made {} times or more.", min.max(2));
    }
    for c in &found {
        let what = match &c.prefer {
            Some(p) => format!("{p} instead of {}", c.avoid),
            None => format!("not {}", c.avoid),
        };
        println!(
            "  {} {what}  {}",
            paint.warn("↻"),
            paint.dim(&format!(
                "{} times, {} reviewer{}{}",
                c.count,
                c.reviewers,
                if c.reviewers == 1 { "" } else { "s" },
                c.matches_convention
                    .as_deref()
                    .map(|m| format!(", matches {m}"))
                    .unwrap_or_default()
            ))
        );
        if let Some(e) = c.examples.first() {
            let body: String = e.body.chars().take(90).collect();
            println!("      {}", paint.dim(&format!("\"{body}\"")));
        }
        println!(
            "      {}",
            paint.dim(&format!(
                "make it a rule: launchpad reviews --rule '{}'",
                c.avoid
            ))
        );
    }
    Ok(ExitCode::SUCCESS)
}
