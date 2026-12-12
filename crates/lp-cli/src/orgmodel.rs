//! `launchpad org`: the organisation model on the command line. It reads sentence first, then
//! detail; levels of intelligence state their cost before anything is switched on; and the team
//! structure is proposed from history, corrected by a person, and then declared.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use lp_insights::{Goal, Insights, OrgModel, Prices};

/// Declared teams from `people.toml`, as the history engine takes them.
pub fn declared_teams(repo: &Path) -> Vec<(String, Vec<String>)> {
    lp_org::people::People::load(repo)
        .map(|p| {
            p.teams
                .into_iter()
                .filter(|t| !t.owns.is_empty())
                .map(|t| (t.name, t.owns))
                .collect()
        })
        .unwrap_or_default()
}

/// Read one repository's history with declared teams; without `days`, widen the window
/// (180, 365, 730 days) until there are at least 400 changes by people.
pub fn read_history(repo: &Path, days: Option<u32>, names: bool) -> Result<Insights, String> {
    let windows: Vec<u32> = days.map_or_else(|| vec![180, 365, 730], |d| vec![d.clamp(1, 3650)]);
    let declared = declared_teams(repo);
    let mut last = None;
    for (k, d) in windows.iter().enumerate() {
        let opts = lp_insights::Options {
            days: *d,
            names,
            declared_teams: declared.clone(),
            ..lp_insights::Options::default()
        };
        let ins = lp_insights::analyze_cached(repo, &opts).map_err(|e| e.to_string())?;
        let enough = ins.summary.human_commits >= 400 || k + 1 == windows.len();
        last = Some(ins);
        if enough {
            break;
        }
    }
    last.ok_or_else(|| "no history".to_string())
}

pub(crate) struct Paint {
    color: bool,
}

impl Paint {
    pub(crate) fn new() -> Self {
        use std::io::IsTerminal as _;
        let forced = std::env::var("LAUNCHPAD_COLOR").ok();
        let color = match forced.as_deref() {
            Some("always") => true,
            Some("never") => false,
            _ => std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        };
        Self { color }
    }
    pub(crate) fn p(&self, code: &str, t: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{t}\x1b[0m")
        } else {
            t.to_string()
        }
    }
    pub(crate) fn head(&self, t: &str) -> String {
        self.p("1", t)
    }
    pub(crate) fn dim(&self, t: &str) -> String {
        self.p("38;2;138;143;163", t)
    }
    pub(crate) fn good(&self, t: &str) -> String {
        self.p("38;2;87;194;142", t)
    }
    pub(crate) fn warn(&self, t: &str) -> String {
        self.p("38;2;217;164;65", t)
    }
    pub(crate) fn bad(&self, t: &str) -> String {
        self.p("38;2;232;101;93", t)
    }
}

fn pct(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

fn print_model(o: &OrgModel, ins: &Insights, goal: Goal, paint: &Paint) {
    println!();
    println!("  {}", paint.head(&o.sentence));
    if o.mode == "solo" {
        println!(
            "  {}",
            paint.dim("No team structure: one person works here.")
        );
    } else {
        println!();
        println!("  {}", paint.head("TEAMS"));
        for t in &o.teams {
            println!(
                "  {}  {}",
                t.name,
                paint.dim(&format!(
                    "{} area{} · {} people · {}",
                    t.areas.len(),
                    if t.areas.len() == 1 { "" } else { "s" },
                    t.people,
                    t.source
                ))
            );
        }
        if !o.boundaries.is_empty() {
            println!();
            println!("  {}", paint.head("BOUNDARIES"));
            for b in &o.boundaries {
                let mark = if b.barrier {
                    paint.bad("BARRIER")
                } else if b.congruence >= 0.5 {
                    paint.good("bridged")
                } else {
                    paint.warn("thin")
                };
                println!(
                    "  {} ↔ {}  {}  {}",
                    b.a,
                    b.b,
                    mark,
                    paint.dim(&format!(
                        "{} of {} pairs who need to coordinate have worked on the same files ({}) · {} bridge{}",
                        b.met_pairs,
                        b.needed_pairs,
                        pct(b.congruence),
                        b.bridges.len(),
                        if b.bridges.len() == 1 { "" } else { "s" }
                    ))
                );
            }
        }
        if !o.islands.is_empty() {
            println!();
            println!("  {}", paint.head("ISLANDS"));
            for i in &o.islands {
                println!(
                    "  {}  {}",
                    i.area,
                    paint.dim(&format!(
                        "{} made {} of {} changes",
                        i.person,
                        pct(i.share),
                        i.changes
                    ))
                );
            }
        }
    }
    if !o.claims.is_empty() {
        println!();
        println!("  {}", paint.head("PREDICTIONS"));
        for c in &o.claims {
            let v = match c.verdict.as_str() {
                "held" => paint.good("held"),
                "did not hold" => paint.bad("did not hold"),
                other => paint.dim(other),
            };
            println!("  {v}  {}", c.prediction);
            println!("    {}", paint.dim(&c.detail));
        }
    }
    let plan = lp_insights::intelligence_plan(ins, goal, &Prices::default());
    if let Some(l) = plan.iter().find(|l| l.recommended && l.status != "on") {
        println!();
        println!(
            "  {}",
            paint.dim(&format!(
                "go deeper: {} · {} · launchpad org --plan",
                l.name, l.cost
            ))
        );
    }
}

fn print_plan(ins: &Insights, goal: Goal, paint: &Paint) {
    let plan = lp_insights::intelligence_plan(ins, goal, &Prices::default());
    println!();
    println!(
        "  {}",
        paint.head(&format!(
            "Levels of intelligence for this repository (goal: {})",
            match goal {
                Goal::Solo => "solo",
                Goal::Team => "team",
                Goal::Organisation => "organisation",
            }
        ))
    );
    for l in &plan {
        let status = match l.status.as_str() {
            "on" => paint.good("on"),
            "not built yet" | "needs a connector" => paint.dim(&l.status),
            other => paint.warn(other),
        };
        println!();
        println!("  {}. {}  [{}]", l.id, paint.head(&l.name), status);
        println!("     {}", l.adds);
        println!("     {}", paint.dim(&format!("cost: {}", l.cost)));
        if l.recommended {
            println!("     {}", paint.good(&format!("recommended: {}", l.why)));
        } else {
            println!("     {}", paint.dim(&l.why));
        }
    }
    println!();
    println!(
        "  {}",
        paint.dim("Levels 1 to 3 read git on this machine and cost nothing. Nothing paid is switched on without your yes.")
    );
}

/// The people.toml text for a proposed structure.
fn proposal(o: &OrgModel, names_by_team: &[(String, Vec<String>)]) -> String {
    let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let mut out = String::from(
        "# Proposed by `launchpad org --propose` from git history. Correct it, then run\n# `launchpad org --accept`. Declared teams replace what history suggests.\n",
    );
    for t in &o.teams {
        out.push_str(&format!(
            "\n[[team]]\nname = {}\nowns = [{}]\n",
            q(&t.name),
            t.areas.iter().map(|a| q(a)).collect::<Vec<_>>().join(", ")
        ));
    }
    for (team, people) in names_by_team {
        for p in people {
            out.push_str(&format!(
                "\n[[person]]\nname = {}\nteams = [{}]\n",
                q(p),
                q(team)
            ));
        }
    }
    out
}

/// `launchpad org`.
#[allow(clippy::too_many_arguments)]
pub fn run_org(
    repo: &Path,
    days: Option<u32>,
    names: bool,
    goal: Option<&str>,
    plan: bool,
    propose: bool,
    accept: bool,
    force: bool,
    json: bool,
) -> Result<ExitCode, String> {
    let lp_dir = repo.join(".launchpad");
    let proposed_path = lp_dir.join("proposed").join("people.toml");
    if accept {
        let target = lp_dir.join("people.toml");
        if !proposed_path.is_file() {
            eprintln!("nothing to accept: run launchpad org --propose first");
            return Ok(ExitCode::from(2));
        }
        if target.exists() && !force {
            return Err(
                ".launchpad/people.toml already exists; accept with --force to replace it".into(),
            );
        }
        let text = std::fs::read_to_string(&proposed_path).map_err(|e| e.to_string())?;
        toml::from_str::<toml::Value>(&text)
            .map_err(|e| format!(".launchpad/proposed/people.toml: {e}"))?;
        std::fs::write(&target, &text).map_err(|e| e.to_string())?;
        std::fs::remove_file(&proposed_path).map_err(|e| e.to_string())?;
        println!("accepted .launchpad/people.toml: the declared structure now drives the model");
        return Ok(ExitCode::SUCCESS);
    }

    let goal = match goal {
        Some(g) => Some(
            Goal::parse(g)
                .ok_or_else(|| format!("--goal must be solo, team or organisation: {g}"))?,
        ),
        None => None,
    };
    let ins = read_history(repo, days, false)?;
    let o = &ins.org;
    let goal = goal.unwrap_or_else(|| Goal::from_mode(&o.mode));

    let mut written: Option<PathBuf> = None;
    if propose && o.mode != "solo" && !o.teams.is_empty() {
        let named = if names {
            let with_names = read_history(repo, days, true)?;
            with_names
                .org
                .teams
                .iter()
                .map(|t| (t.name.clone(), t.members.clone()))
                .collect()
        } else {
            Vec::new()
        };
        std::fs::create_dir_all(proposed_path.parent().unwrap_or(&lp_dir))
            .map_err(|e| e.to_string())?;
        std::fs::write(&proposed_path, proposal(o, &named)).map_err(|e| e.to_string())?;
        written = Some(proposed_path.clone());
    }

    if json {
        let plan = lp_insights::intelligence_plan(&ins, goal, &Prices::default());
        crate::print_json(&serde_json::json!({
            "org": o,
            "plan": plan,
            "proposed": written.as_ref().map(|_| ".launchpad/proposed/people.toml"),
        }))?;
        return Ok(ExitCode::SUCCESS);
    }
    let paint = Paint::new();
    if plan {
        print_plan(&ins, goal, &paint);
    } else {
        print_model(o, &ins, goal, &paint);
    }
    if propose {
        println!();
        if written.is_some() {
            println!(
                "  proposed .launchpad/proposed/people.toml: correct it, then launchpad org --accept"
            );
        } else {
            println!("  nothing to propose: one person works here, so there is no team structure");
        }
    }
    Ok(ExitCode::SUCCESS)
}
