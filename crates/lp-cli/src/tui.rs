//! `launchpad studio`: the whole product in the terminal.
//!
//! Eight views over the same data the commands use, so nothing here can disagree with the
//! terminal output or the operations: overview, orchestration, house style, intents,
//! workflows, organisation, runs and the record. Every change made here goes through the same
//! functions as the commands and is written to the record of decisions.
//!
//! Anyone who wants a graphical interface builds it on the operations (`launchpad serve`,
//! `launchpad mcp`); Launchpad itself stays in the terminal.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap,
};

// Launchpad's palette: charcoal ink, lavender accent, gold for attention.
const ACCENT: Color = Color::Rgb(185, 166, 255);
const GOLD: Color = Color::Rgb(232, 196, 104);
const GOOD: Color = Color::Rgb(87, 194, 142);
const BAD: Color = Color::Rgb(255, 122, 122);
const DIM: Color = Color::Rgb(138, 143, 163);
const FAINT: Color = Color::Rgb(72, 76, 92);
const INK: Color = Color::Rgb(230, 230, 236);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Overview,
    Orchestration,
    Style,
    Intents,
    Workflows,
    Organisation,
    Runs,
    Record,
}

impl View {
    pub const ALL: [View; 8] = [
        View::Overview,
        View::Orchestration,
        View::Style,
        View::Intents,
        View::Workflows,
        View::Organisation,
        View::Runs,
        View::Record,
    ];
    fn title(self) -> &'static str {
        match self {
            View::Overview => "Overview",
            View::Orchestration => "Orchestration",
            View::Style => "House style",
            View::Intents => "Intents",
            View::Workflows => "Workflows",
            View::Organisation => "Organisation",
            View::Runs => "Runs",
            View::Record => "Record",
        }
    }
    fn keys(self) -> &'static str {
        match self {
            View::Overview => "⏎ open finding's workflow",
            View::Orchestration => {
                "r rigour · a agents · i intents · s style · +/- open changes · n new area · d draft a guide card"
            }
            View::Style => "c confirm · x reject · v other way · w write to AGENTS.md",
            View::Intents => "c confirm · ⏎ read back",
            View::Workflows => "⏎ more detail",
            View::Organisation => "",
            View::Runs => "",
            View::Record => "",
        }
    }
    pub fn parse(s: &str) -> Option<View> {
        View::ALL.into_iter().find(|v| {
            v.title().to_lowercase().replace(' ', "-") == s.to_lowercase()
                || v.title().to_lowercase().starts_with(&s.to_lowercase())
        })
    }
}

/// One row of the list on the left, and what the right pane shows for it.
#[derive(Debug, Clone, Default)]
struct Row {
    key: String,
    label: Line<'static>,
    detail: Vec<Line<'static>>,
}

pub struct App {
    repo: PathBuf,
    repo_name: String,
    pub view: View,
    rows: Vec<Row>,
    state: ListState,
    scroll: u16,
    status: Option<(String, Color)>,
    input: Option<(String, String)>,
    help: bool,
    level: usize,
    way: usize,
    insights: Option<Result<lp_insights::Insights, String>>,
    pub quit: bool,
}

fn s(t: impl Into<String>, c: Color) -> Span<'static> {
    Span::styled(t.into(), Style::default().fg(c))
}
fn b(t: impl Into<String>, c: Color) -> Span<'static> {
    Span::styled(
        t.into(),
        Style::default().fg(c).add_modifier(Modifier::BOLD),
    )
}
fn heading(t: &str) -> Line<'static> {
    Line::from(b(t.to_uppercase(), ACCENT))
}
fn plain(t: impl Into<String>) -> Line<'static> {
    Line::from(s(t, INK))
}
fn dim(t: impl Into<String>) -> Line<'static> {
    Line::from(s(t, DIM))
}
fn bar(share: f64, width: usize) -> Span<'static> {
    let n = ((share.clamp(0.0, 1.0)) * width as f64).round() as usize;
    let c = if share >= 0.85 {
        GOOD
    } else if share >= 0.7 {
        GOLD
    } else {
        DIM
    };
    s(format!("{}{}", "━".repeat(n), "╌".repeat(width - n)), c)
}

impl App {
    pub fn new(repo: &Path, view: View) -> Self {
        let repo_name = std::path::absolute(repo)
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "repository".into());
        let mut app = Self {
            repo: repo.to_path_buf(),
            repo_name,
            view,
            rows: Vec::new(),
            state: ListState::default(),
            scroll: 0,
            status: None,
            input: None,
            help: false,
            level: 1,
            way: 0,
            insights: None,
            quit: false,
        };
        app.load();
        app
    }

    fn insights(&mut self) -> Result<&lp_insights::Insights, String> {
        if self.insights.is_none() {
            self.insights = Some(crate::orgmodel::read_history(&self.repo, None, false));
        }
        match self.insights.as_ref() {
            Some(Ok(i)) => Ok(i),
            Some(Err(e)) => Err(e.clone()),
            None => Err("no history".into()),
        }
    }

    fn selected(&self) -> Option<&Row> {
        self.state.selected().and_then(|i| self.rows.get(i))
    }

    fn say(&mut self, msg: impl Into<String>, c: Color) {
        self.status = Some((msg.into(), c));
    }

    /// Rebuild the current view's rows from the repository, keeping the selection.
    pub fn load(&mut self) {
        let keep = self.selected().map(|r| r.key.clone());
        let rows = match self.view {
            View::Overview => self.overview(),
            View::Orchestration => self.orchestration(),
            View::Style => self.style(),
            View::Intents => self.intents(),
            View::Workflows => self.workflows(),
            View::Organisation => self.organisation(),
            View::Runs => self.runs(),
            View::Record => self.record(),
        };
        self.rows = rows.unwrap_or_else(|e| {
            vec![Row {
                key: "error".into(),
                label: Line::from(s("Could not read", BAD)),
                detail: vec![Line::from(s(e, BAD))],
            }]
        });
        let i = keep
            .and_then(|k| self.rows.iter().position(|r| r.key == k))
            .unwrap_or(0);
        self.state
            .select(if self.rows.is_empty() { None } else { Some(i) });
    }

    // ── views ─────────────────────────────────────────────────────────────────────────

    fn overview(&mut self) -> Result<Vec<Row>, String> {
        let repo = self.repo.clone();
        let mut rows = Vec::new();
        let mut summary = Vec::new();
        let ins = self.insights()?.clone();
        summary.push(Line::from(s(ins.org.sentence.clone(), INK)));
        summary.push(Line::default());
        let m = lp_orch::measures::measure(&repo, 90, None);
        summary.push(heading("Measured on changes, last 90 days"));
        summary.push(Line::from(vec![
            s(format!("  {:<30}", "trusted changes per week"), DIM),
            b(format!("{}", m.trusted_per_week), INK),
        ]));
        summary.push(Line::from(vec![
            s(format!("  {:<30}", "follow-up fixes per change"), DIM),
            b(format!("{:.0}%", m.follow_up_fix_rate * 100.0), INK),
        ]));
        summary.push(Line::from(vec![
            s(format!("  {:<30}", "checked against house style"), DIM),
            match m.checked_share {
                Some(x) => b(format!("{:.0}%", x * 100.0), INK),
                None => s("not yet", DIM),
            },
        ]));
        let (o, written) =
            lp_orch::Orchestration::load_or_default(&repo).map_err(|e| e.to_string())?;
        summary.push(Line::default());
        summary.push(heading("How this team works"));
        summary.push(Line::from(vec![
            b(format!("  {}", o.name), INK),
            s(
                if written {
                    "  in .launchpad/orchestration.toml"
                } else {
                    "  the default; press 2 to make it yours"
                },
                DIM,
            ),
        ]));
        let rec = lp_orch::record::entries(&repo).unwrap_or_default();
        let intact = lp_orch::record::verify_entries(&rec).is_ok();
        summary.push(Line::from(vec![
            s(format!("  {} decisions recorded, ", rec.len()), DIM),
            if intact {
                s("chain intact", GOOD)
            } else {
                s("chain broken", BAD)
            },
        ]));
        rows.push(Row {
            key: "summary".into(),
            label: Line::from(b("This repository", INK)),
            detail: summary.clone(),
        });
        let stems: Vec<String> = lp_insights::propose_workflows(&ins)
            .into_iter()
            .map(|(f, _)| f)
            .collect();
        let found = lp_insights::findings(&ins, &stems);
        if !found.is_empty() {
            summary.push(Line::default());
            summary.push(heading("What is true here"));
            for f in found.iter().take(3) {
                summary.push(Line::from(vec![
                    b(f.number.clone(), GOLD),
                    s(format!("  {}", f.kind), DIM),
                ]));
                summary.push(plain(f.claim.clone()));
                summary.push(Line::default());
            }
        }
        rows[0].detail = summary;
        for f in found.into_iter().take(6) {
            let mut d = vec![
                Line::from(vec![
                    b(f.number.clone(), GOLD),
                    s(format!("  {}", f.claim), INK),
                ]),
                Line::default(),
                plain(f.detail.clone()),
                Line::default(),
                Line::from(vec![s("confidence ", DIM), s(f.confidence.clone(), INK)]),
            ];
            if !f.workflow.is_empty() {
                d.push(Line::from(vec![
                    s("acts on it  ", DIM),
                    s(f.workflow.clone(), ACCENT),
                ]));
            }
            if !f.evidence.is_empty() {
                d.push(Line::default());
                d.push(dim(format!("rests on {}", f.evidence.join(" "))));
            }
            rows.push(Row {
                key: format!("finding:{}", f.claim),
                label: Line::from(vec![
                    s(format!("{:<9}", f.kind), DIM),
                    b(format!("{:<11}", f.number), GOLD),
                    s(f.claim.clone(), INK),
                ]),
                detail: d,
            });
        }
        Ok(rows)
    }

    fn orchestration(&mut self) -> Result<Vec<Row>, String> {
        let (o, written) =
            lp_orch::Orchestration::load_or_default(&self.repo).map_err(|e| e.to_string())?;
        let teams = lp_orch::declared_teams(&self.repo);
        let mut rows = Vec::new();
        let mut layer_row = |key: String, label: String, layer: &lp_orch::Layer, path: &str| {
            let r = o.resolve(path, &teams);
            let mut d = vec![
                Line::from(vec![
                    b(label.clone(), INK),
                    s(
                        if written {
                            ""
                        } else {
                            "   default, not yet written"
                        },
                        DIM,
                    ),
                ]),
                Line::default(),
            ];
            let set = |v: Option<String>, eff: String| -> Vec<Span<'static>> {
                match v {
                    Some(v) => vec![b(format!("{v:<14}"), ACCENT), s("set here", DIM)],
                    None => vec![s(format!("{eff:<14}"), INK), s("inherited", FAINT)],
                }
            };
            for (k, v, eff) in [
                ("workflow", layer.workflow.clone(), r.workflow.clone()),
                (
                    "rigour",
                    layer.rigour.map(|x| x.as_str().to_string()),
                    r.rigour.as_str().to_string(),
                ),
                (
                    "reviewers",
                    layer.reviewers.as_ref().map(|x| x.join(", ")),
                    r.reviewers.join(", "),
                ),
                (
                    "open changes",
                    layer.wip_limit.map(|x| x.to_string()),
                    r.wip_limit.to_string(),
                ),
                (
                    "agents",
                    layer.agents.map(|x| x.to_string()),
                    r.agents.to_string(),
                ),
                (
                    "intents",
                    layer
                        .intents
                        .map(|x| if x { "required" } else { "optional" }.to_string()),
                    if r.intents { "required" } else { "optional" }.to_string(),
                ),
                (
                    "house style",
                    layer.conventions.map(|x| x.to_string()),
                    r.conventions.to_string(),
                ),
            ] {
                let mut l = vec![s(format!("  {k:<14}"), DIM)];
                l.extend(set(v, eff));
                d.push(Line::from(l));
            }
            d.push(Line::default());
            d.push(heading("Checks that run here"));
            for c in &r.checks {
                d.push(Line::from(vec![s("  ✓ ", GOOD), s(c.clone(), INK)]));
            }
            let e = lp_orch::estimate(&r, 100, lp_orch::Prices::default());
            d.push(Line::default());
            d.push(dim(if e.model_review {
                format!(
                    "A 100-line change here costs about ${:.4} of model review.",
                    e.usd
                )
            } else {
                "A 100-line change here costs nothing: free checks only.".to_string()
            }));
            rows.push(Row {
                key,
                label: Line::from(vec![
                    s(format!("{:<9}", label.split(' ').next().unwrap_or("")), DIM),
                    s(
                        label
                            .split_once(' ')
                            .map_or(String::new(), |x| x.1.to_string()),
                        INK,
                    ),
                    s(format!("  {}", r.rigour.as_str()), rigour_colour(r.rigour)),
                ]),
                detail: d,
            });
        };
        layer_row(
            "defaults".into(),
            "defaults everywhere".into(),
            &o.defaults,
            ".",
        );
        for (name, l) in &o.team {
            let path = teams
                .iter()
                .find(|(n, _)| n == name)
                .and_then(|(_, p)| p.first().cloned())
                .unwrap_or_default();
            layer_row(format!("team:{name}"), format!("team {name}"), l, &path);
        }
        for (path, l) in &o.area {
            layer_row(format!("area:{path}"), format!("area {path}"), l, path);
        }
        for c in lp_orch::guide::cards() {
            let r = c.orchestration.resolve(".", &[]);
            let mut d = vec![
                Line::from(vec![b(c.title.clone(), INK)]),
                Line::from(s(
                    c.status.clone(),
                    if c.status == "draft" { GOLD } else { GOOD },
                )),
                Line::default(),
                plain(c.summary.clone()),
                Line::default(),
                heading("How the work flows"),
            ];
            for (i, f) in c.flow.iter().enumerate() {
                d.push(Line::from(vec![
                    s(format!("{}. ", i + 1), ACCENT),
                    s(f.clone(), INK),
                ]));
            }
            for (t, items) in [
                ("Fits", &c.fits),
                ("Does not fit", &c.does_not_fit),
                ("What it needs", &c.prerequisites),
            ] {
                if !items.is_empty() {
                    d.push(Line::default());
                    d.push(heading(t));
                    for x in items {
                        d.push(Line::from(vec![s("· ", DIM), s(x.clone(), INK)]));
                    }
                }
            }
            d.push(Line::default());
            d.push(Line::from(vec![
                s("as an orchestration  ", DIM),
                s(
                    format!(
                        "{} · {} · {}",
                        r.workflow,
                        r.rigour.as_str(),
                        r.reviewers.join(", ")
                    ),
                    ACCENT,
                ),
            ]));
            d.push(Line::default());
            d.push(dim(c.built_from.clone()));
            for src in &c.sources {
                d.push(dim(src.clone()));
            }
            d.push(Line::default());
            d.push(Line::from(s("d  open as a draft beside yours", ACCENT)));
            rows.push(Row {
                key: format!("guide:{}", c.name),
                label: Line::from(vec![
                    s(format!("{:<9}", "guide"), FAINT),
                    s(c.orchestration.name.clone(), DIM),
                ]),
                detail: d,
            });
        }
        Ok(rows)
    }

    fn style(&mut self) -> Result<Vec<Row>, String> {
        let style = lp_style::learn(&self.repo, &lp_style::Options::default())
            .map_err(|e| e.to_string())?;
        let conv = lp_style::confirmed::Conventions::load(&self.repo).map_err(|e| e.to_string())?;
        let mut rows = Vec::new();
        for c in &style.conventions {
            let status = conv
                .as_ref()
                .and_then(|cv| cv.rules.iter().find(|r| r.id == c.id))
                .map(|r| r.status);
            let (mark, mc) = match status {
                Some(lp_style::confirmed::Status::Confirmed) => ("✓", GOOD),
                Some(lp_style::confirmed::Status::Rejected) => ("✗", BAD),
                _ => match c.strength {
                    lp_style::Strength::Question => ("?", GOLD),
                    _ => ("·", DIM),
                },
            };
            let mut d = vec![
                Line::from(b(c.title.clone(), INK)),
                plain(c.statement.clone()),
                Line::default(),
                Line::from(vec![
                    bar(c.share, 30),
                    s(
                        format!("  {:.0}% of {} places", c.share * 100.0, c.total),
                        DIM,
                    ),
                ]),
                Line::default(),
            ];
            if c.ways.len() > 1 {
                d.push(heading("Ways found"));
                for (i, w) in c.ways.iter().enumerate() {
                    let chosen = i == self.way % c.ways.len();
                    d.push(Line::from(vec![
                        s(if chosen { "  ▸ " } else { "    " }, ACCENT),
                        s(format!("{:<5}", w.count), DIM),
                        s(w.statement.clone(), if chosen { INK } else { DIM }),
                    ]));
                }
                d.push(Line::default());
            }
            if !c.examples.is_empty() {
                d.push(heading("Examples"));
                for e in c.examples.iter().take(3) {
                    d.push(Line::from(vec![
                        s(format!("  {}:{}  ", e.file, e.line), DIM),
                        s(e.text.trim().to_string(), INK),
                    ]));
                }
                d.push(Line::default());
            }
            if !c.exceptions.is_empty() {
                d.push(heading("Exceptions"));
                for e in c.exceptions.iter().take(3) {
                    d.push(Line::from(vec![
                        s(format!("  {}:{}  ", e.file, e.line), DIM),
                        s(e.text.trim().to_string(), INK),
                    ]));
                }
            }
            for a in &c.areas {
                d.push(dim(format!("  {} does it differently", a.area)));
            }
            rows.push(Row {
                key: c.id.clone(),
                label: Line::from(vec![
                    s(format!("{mark} "), mc),
                    s(c.title.clone(), INK),
                    s(format!("  {:.0}%", c.share * 100.0), DIM),
                ]),
                detail: d,
            });
        }
        if let Some(cv) = &conv {
            for r in &cv.custom {
                rows.push(Row {
                    key: r.id.clone(),
                    label: Line::from(vec![
                        s("✓ ", GOOD),
                        s(r.message.clone(), INK),
                        s("  from reviews", DIM),
                    ]),
                    detail: vec![
                        Line::from(b(r.message.clone(), INK)),
                        Line::from(vec![s("forbids  ", DIM), s(r.forbid.clone(), INK)]),
                        dim(r.source.clone().unwrap_or_default()),
                    ],
                });
            }
        }
        Ok(rows)
    }

    fn intents(&mut self) -> Result<Vec<Row>, String> {
        let all = lp_orch::intent::list(&self.repo).map_err(|e| e.to_string())?;
        let issues = lp_orch::intent::check(&self.repo).map_err(|e| e.to_string())?;
        if all.is_empty() {
            return Ok(vec![Row {
                key: "none".into(),
                label: Line::from(s("No intents yet", DIM)),
                detail: vec![
                    plain("An intent says what changes in an area are for, in the team's words."),
                    Line::default(),
                    dim(
                        "launchpad intent new \"<what>\" --area <path> --must \"...\" --test <file>",
                    ),
                    dim("launchpad intent from-ticket <file>"),
                ],
            }]);
        }
        Ok(all
            .iter()
            .map(|i| {
                let mine: Vec<&lp_orch::intent::IntentIssue> =
                    issues.iter().filter(|x| x.id == i.id).collect();
                let (mark, c) = if !mine.is_empty() {
                    ("!", GOLD)
                } else if i.status == lp_orch::intent::IntentStatus::Confirmed {
                    ("✓", GOOD)
                } else {
                    ("·", DIM)
                };
                let mut d = vec![
                    Line::from(vec![
                        b(i.id.clone(), ACCENT),
                        s(format!("  {}", i.title), INK),
                    ]),
                    dim(format!(
                        "{} · owner {}",
                        i.area,
                        i.owner.clone().unwrap_or_else(|| "none".into())
                    )),
                    Line::default(),
                    plain(lp_orch::intent::readback(i)),
                    Line::default(),
                ];
                for m in &i.must {
                    d.push(Line::from(vec![s("  must   ", GOOD), s(m.clone(), INK)]));
                }
                for n in &i.never {
                    d.push(Line::from(vec![s("  never  ", BAD), s(n.clone(), INK)]));
                }
                for t in &i.tests {
                    d.push(Line::from(vec![s("  held by ", DIM), s(t.clone(), INK)]));
                }
                if let Some(r) = &i.restatement {
                    d.push(Line::default());
                    d.push(heading("A second model read it as"));
                    d.push(plain(r.clone()));
                }
                d.push(Line::default());
                for m in mine {
                    d.push(Line::from(s(format!("! {}", m.detail), GOLD)));
                }
                if let Some(by) = &i.confirmed_by {
                    d.push(dim(format!("confirmed by {by}")));
                }
                Row {
                    key: i.id.clone(),
                    label: Line::from(vec![
                        s(format!("{mark} "), c),
                        s(format!("{} ", i.id), DIM),
                        s(i.title.clone(), INK),
                    ]),
                    detail: d,
                }
            })
            .collect())
    }

    fn workflows(&mut self) -> Result<Vec<Row>, String> {
        let list = lp_workflow::list(&self.repo).map_err(|e| e.to_string())?;
        let level = [
            lp_workflow::Level::Sentence,
            lp_workflow::Level::Steps,
            lp_workflow::Level::Details,
            lp_workflow::Level::Source,
        ][self.level % 4];
        Ok(list
            .iter()
            .map(|(w, origin)| {
                let mut d = vec![
                    Line::from(vec![
                        b(w.title.clone(), INK),
                        s(
                            format!("  {} · {:?}", w.version, origin).to_lowercase(),
                            DIM,
                        ),
                    ]),
                    Line::default(),
                ];
                for l in lp_workflow::describe(w, level).lines() {
                    d.push(plain(l.to_string()));
                }
                for warning in lp_workflow::lint(w) {
                    d.push(Line::from(s(format!("! {warning}"), GOLD)));
                }
                Row {
                    key: w.name.clone(),
                    label: Line::from(vec![
                        s(w.name.clone(), INK),
                        s(format!("  {}", w.stages.len()), DIM),
                    ]),
                    detail: d,
                }
            })
            .collect())
    }

    fn organisation(&mut self) -> Result<Vec<Row>, String> {
        let ins = self.insights()?.clone();
        let org = &ins.org;
        let mut rows = vec![Row {
            key: "model".into(),
            label: Line::from(b("The model", INK)),
            detail: vec![
                plain(org.sentence.clone()),
                Line::default(),
                dim(format!(
                    "{} active people · {} teams{}",
                    org.active_people,
                    org.teams.len(),
                    if org.declared {
                        " (declared)"
                    } else {
                        " (inferred)"
                    }
                )),
                Line::default(),
                heading("Teams"),
            ],
        }];
        for t in &org.teams {
            rows[0].detail.push(Line::from(vec![
                b(format!("{:>4} ", t.people), INK),
                s(t.name.clone(), INK),
                s(format!("  {} changes", t.changes), DIM),
            ]));
        }
        if let Some(c) = org.congruence {
            rows[0].detail.push(Line::default());
            rows[0].detail.push(heading("Coordination that happens"));
            rows[0].detail.push(Line::from(vec![
                bar(c, 30),
                s(
                    format!("  {:.0}% of the meeting the code needs", c * 100.0),
                    DIM,
                ),
            ]));
        }
        let barriers = org.boundaries.iter().filter(|b| b.barrier).count();
        if barriers + org.islands.len() > 0 {
            rows[0].detail.push(Line::default());
            rows[0].detail.push(Line::from(vec![
                s(
                    format!(
                        "{barriers} barrier{} ",
                        if barriers == 1 { "" } else { "s" }
                    ),
                    if barriers > 0 { BAD } else { DIM },
                ),
                s(
                    format!(
                        "· {} island{}",
                        org.islands.len(),
                        if org.islands.len() == 1 { "" } else { "s" }
                    ),
                    if org.islands.is_empty() { DIM } else { GOLD },
                ),
                s("  ↓ to read each", FAINT),
            ]));
        }
        for t in &org.teams {
            rows.push(Row {
                key: format!("team:{}", t.name),
                label: Line::from(vec![
                    s("team    ", DIM),
                    s(t.name.clone(), INK),
                    s(format!("  {}", t.people), DIM),
                ]),
                detail: vec![
                    Line::from(b(t.name.clone(), INK)),
                    dim(format!(
                        "{} people · {} changes · {}",
                        t.people, t.changes, t.source
                    )),
                    Line::default(),
                    heading("Owns"),
                    plain(t.areas.join(", ")),
                ],
            });
        }
        for bd in &org.boundaries {
            let c = if bd.barrier { BAD } else { GOOD };
            let mut d = vec![
                Line::from(vec![b(format!("{} ⇄ {}", bd.a, bd.b), INK)]),
                Line::from(vec![
                    bar(bd.congruence, 30),
                    s(
                        format!(
                            "  {} of {} people who should meet do",
                            bd.met_pairs, bd.needed_pairs
                        ),
                        DIM,
                    ),
                ]),
                dim(format!("{} changes cross it", bd.crossing_changes)),
            ];
            if !bd.bridges.is_empty() {
                d.push(Line::from(vec![
                    s("bridges  ", DIM),
                    s(bd.bridges.join(", "), INK),
                ]));
            }
            rows.push(Row {
                key: format!("boundary:{}:{}", bd.a, bd.b),
                label: Line::from(vec![
                    s(if bd.barrier { "barrier " } else { "bridge  " }, c),
                    s(format!("{} ⇄ {}", bd.a, bd.b), INK),
                ]),
                detail: d,
            });
        }
        for i in &org.islands {
            rows.push(Row {
                key: format!("island:{}", i.area),
                label: Line::from(vec![s("island  ", GOLD), s(i.area.clone(), INK)]),
                detail: vec![
                    Line::from(b(i.area.clone(), INK)),
                    plain(format!(
                        "{} made {:.0}% of {} changes here.",
                        i.person,
                        i.share * 100.0,
                        i.changes
                    )),
                ],
            });
        }
        for c in &org.claims {
            let col = if c.verdict == "held" { GOOD } else { GOLD };
            rows.push(Row {
                key: format!("claim:{}", c.prediction),
                label: Line::from(vec![
                    s(format!("{:<8}", c.verdict), col),
                    s(c.prediction.clone(), INK),
                ]),
                detail: vec![
                    Line::from(b(c.prediction.clone(), INK)),
                    plain(c.detail.clone()),
                ],
            });
        }
        Ok(rows)
    }

    fn runs(&mut self) -> Result<Vec<Row>, String> {
        let v = lp_surface::runs::list_runs(&self.repo).map_err(|e| e.to_string())?;
        let runs = v["runs"].as_array().cloned().unwrap_or_default();
        if runs.is_empty() {
            return Ok(vec![Row {
                key: "none".into(),
                label: Line::from(s("No runs yet", DIM)),
                detail: vec![dim("launchpad do --title \"<what>\"")],
            }]);
        }
        Ok(runs
            .iter()
            .map(|r| {
                let id = r["work_item"].as_str().unwrap_or("").to_string();
                let state = r["state"].as_str().unwrap_or("").to_string();
                let c = match state.as_str() {
                    "verified" | "merged" => GOOD,
                    "failed" => BAD,
                    _ => GOLD,
                };
                let mut d = vec![
                    Line::from(vec![
                        b(id.clone(), ACCENT),
                        s(format!("  {}", r["title"].as_str().unwrap_or("")), INK),
                    ]),
                    Line::from(vec![
                        s(state.clone(), c),
                        s(
                            format!(
                                "  {} · {} attempts · {} tokens",
                                r["workflow"].as_str().unwrap_or(""),
                                r["attempts"],
                                r["tokens"]
                            ),
                            DIM,
                        ),
                    ]),
                    dim(r["branch"].as_str().unwrap_or("").to_string()),
                ];
                let gp = crate::gate::gate_path(&self.repo, &id);
                if let Ok(text) = std::fs::read_to_string(gp)
                    && let Ok(g) = serde_json::from_str::<crate::gate::Gate>(&text)
                {
                    d.push(Line::default());
                    d.push(heading("Orchestration gate"));
                    for a in &g.areas {
                        d.push(Line::from(vec![
                            s(format!("  {:<24}", a.area), INK),
                            s(format!("{:>5} lines  ", a.added_lines), DIM),
                            s(a.rigour.clone(), ACCENT),
                        ]));
                    }
                    for x in &g.style {
                        d.push(Line::from(s(format!("  ! {x}"), GOLD)));
                    }
                    if let Some(rv) = &g.review {
                        if rv.approve {
                            d.push(Line::from(s(
                                "  ✓ model review found nothing tests miss",
                                GOOD,
                            )));
                        }
                        for c in &rv.concerns {
                            d.push(Line::from(s(format!("  ! {c}"), GOLD)));
                        }
                    }
                    for h in &g.held {
                        d.push(Line::from(s(format!("  ■ {h}"), BAD)));
                    }
                }
                Row {
                    key: id.clone(),
                    label: Line::from(vec![
                        s("● ", c),
                        s(format!("{id:<10}"), DIM),
                        s(r["title"].as_str().unwrap_or("").to_string(), INK),
                    ]),
                    detail: d,
                }
            })
            .collect())
    }

    fn record(&mut self) -> Result<Vec<Row>, String> {
        let list = lp_orch::record::entries(&self.repo).map_err(|e| e.to_string())?;
        let verified = lp_orch::record::verify_entries(&list);
        if list.is_empty() {
            return Ok(vec![Row {
                key: "none".into(),
                label: Line::from(s("No decisions yet", DIM)),
                detail: vec![plain(
                    "Every change to how the team works is recorded here, hash-chained.",
                )],
            }]);
        }
        let chain = match &verified {
            Ok(n) => Line::from(s(format!("✓ {n} decisions, chain intact"), GOOD)),
            Err(e) => Line::from(s(format!("✗ {e}"), BAD)),
        };
        Ok(list
            .iter()
            .rev()
            .map(|d| {
                let detail = serde_json::to_string_pretty(&d.detail).unwrap_or_default();
                let mut lines = vec![
                    Line::from(vec![
                        b(format!("#{} ", d.seq), ACCENT),
                        s(d.kind.clone(), INK),
                    ]),
                    dim(format!("by {} · {}", d.by, when(d.at_unix_ms))),
                    Line::default(),
                ];
                lines.extend(detail.lines().map(|l| plain(l.to_string())));
                lines.push(Line::default());
                lines.push(dim(format!("hash {}", &d.hash[..16.min(d.hash.len())])));
                lines.push(chain.clone());
                Row {
                    key: d.seq.to_string(),
                    label: Line::from(vec![
                        s(format!("{:>4} ", d.seq), DIM),
                        s(d.kind.clone(), INK),
                        s(format!("  {}", d.by), DIM),
                    ]),
                    detail: lines,
                }
            })
            .collect())
    }

    // ── actions ───────────────────────────────────────────────────────────────────────

    fn record_decision(&mut self, kind: &str, detail: serde_json::Value) -> Option<u64> {
        let who = lp_orch::record::who(&self.repo);
        lp_orch::record::append(&self.repo, &who, kind, detail)
            .ok()
            .map(|d| d.seq)
    }

    fn set_layer(&mut self, key: &str, value: &str) {
        let Some(layer) = self.selected().map(|r| r.key.clone()) else {
            return;
        };
        let res = (|| -> Result<u64, String> {
            let (mut o, _) =
                lp_orch::Orchestration::load_or_default(&self.repo).map_err(|e| e.to_string())?;
            o.set(&layer, key, value).map_err(|e| e.to_string())?;
            o.save(&self.repo).map_err(|e| e.to_string())?;
            Ok(self
                .record_decision(
                    "orchestration.set",
                    serde_json::json!({"layer": layer, "key": key, "value": value}),
                )
                .unwrap_or(0))
        })();
        match res {
            Ok(n) => self.say(
                format!("{layer}: {key} = {value}   recorded as decision {n}"),
                GOOD,
            ),
            Err(e) => self.say(e, BAD),
        }
        self.load();
    }

    fn resolved_selected(&self) -> Option<lp_orch::Resolved> {
        let key = self.selected()?.key.clone();
        let (o, _) = lp_orch::Orchestration::load_or_default(&self.repo).ok()?;
        let teams = lp_orch::declared_teams(&self.repo);
        let path = if let Some(a) = key.strip_prefix("area:") {
            a.to_string()
        } else if let Some(t) = key.strip_prefix("team:") {
            teams
                .iter()
                .find(|(n, _)| n == t)
                .and_then(|(_, p)| p.first().cloned())
                .unwrap_or_default()
        } else {
            ".".into()
        };
        Some(o.resolve(&path, &teams))
    }

    fn style_decide(&mut self, confirm: bool) {
        let Some(id) = self.selected().map(|r| r.key.clone()) else {
            return;
        };
        let res = (|| -> Result<String, String> {
            let style = lp_style::learn(&self.repo, &lp_style::Options::default())
                .map_err(|e| e.to_string())?;
            let existing =
                lp_style::confirmed::Conventions::load(&self.repo).map_err(|e| e.to_string())?;
            let mut conv = lp_style::confirmed::propose(&style, existing.as_ref());
            if confirm {
                let way = style
                    .conventions
                    .iter()
                    .find(|c| c.id == id)
                    .filter(|c| c.ways.len() > 1)
                    .map(|c| c.ways[self.way % c.ways.len()].id.clone());
                conv.confirm(&id, way.as_deref(), &style)
                    .map_err(|e| e.to_string())?;
            } else {
                conv.reject(&id).map_err(|e| e.to_string())?;
            }
            conv.save(&lp_style::confirmed::confirmed_path(&self.repo))
                .map_err(|e| e.to_string())?;
            self.record_decision(
                "conventions.decide",
                serde_json::json!(if confirm {
                    serde_json::json!({"confirmed": [id]})
                } else {
                    serde_json::json!({"rejected": [id]})
                }),
            );
            let kept = lp_style::context::stale(&self.repo, &conv);
            Ok(if kept.is_empty() {
                format!("{} {id}", if confirm { "confirmed" } else { "rejected" })
            } else {
                format!(
                    "{} {id}; press w to update {}",
                    if confirm { "confirmed" } else { "rejected" },
                    kept.join(", ")
                )
            })
        })();
        match res {
            Ok(m) => self.say(m, GOOD),
            Err(e) => self.say(e, BAD),
        }
        self.load();
    }

    pub fn key(&mut self, k: KeyEvent) {
        if k.kind != KeyEventKind::Press {
            return;
        }
        if let Some((prompt, mut text)) = self.input.take() {
            match k.code {
                KeyCode::Enter => {
                    let path = text.trim().trim_end_matches('/').to_string();
                    if !path.is_empty() {
                        let rigour = self
                            .resolved_selected()
                            .map_or("standard", |r| r.rigour.as_str())
                            .to_string();
                        if let Some(i) = self.rows.iter().position(|r| r.key == "defaults") {
                            self.state.select(Some(i));
                        }
                        let res = (|| -> Result<(), String> {
                            let (mut o, _) = lp_orch::Orchestration::load_or_default(&self.repo)
                                .map_err(|e| e.to_string())?;
                            o.set(&format!("area:{path}"), "rigour", &rigour)
                                .map_err(|e| e.to_string())?;
                            o.save(&self.repo).map_err(|e| e.to_string())
                        })();
                        match res {
                            Ok(()) => {
                                self.record_decision("orchestration.set", serde_json::json!({"layer": format!("area:{path}"), "key": "rigour", "value": rigour}));
                                self.say(format!("new area {path}"), GOOD);
                                self.load();
                                if let Some(i) = self
                                    .rows
                                    .iter()
                                    .position(|r| r.key == format!("area:{path}"))
                                {
                                    self.state.select(Some(i));
                                }
                            }
                            Err(e) => self.say(e, BAD),
                        }
                    }
                }
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    text.pop();
                    self.input = Some((prompt, text));
                }
                KeyCode::Char(c) => {
                    text.push(c);
                    self.input = Some((prompt, text));
                }
                _ => self.input = Some((prompt, text)),
            }
            return;
        }
        if self.help {
            self.help = false;
            return;
        }
        let n = self.rows.len();
        let sel = self.state.selected().unwrap_or(0);
        match (k.code, k.modifiers) {
            (KeyCode::Char('q'), _) | (KeyCode::Esc, _) => self.quit = true,
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => self.quit = true,
            (KeyCode::Char('?'), _) => self.help = true,
            (KeyCode::Char(d @ '1'..='8'), _) => {
                self.switch(View::ALL[(d as usize) - ('1' as usize)])
            }
            (KeyCode::Tab, _) | (KeyCode::Right, _) | (KeyCode::Char('l'), _) => {
                let i = View::ALL.iter().position(|v| *v == self.view).unwrap_or(0);
                self.switch(View::ALL[(i + 1) % View::ALL.len()]);
            }
            (KeyCode::BackTab, _) | (KeyCode::Left, _) | (KeyCode::Char('h'), _) => {
                let i = View::ALL.iter().position(|v| *v == self.view).unwrap_or(0);
                self.switch(View::ALL[(i + View::ALL.len() - 1) % View::ALL.len()]);
            }
            (KeyCode::Down, _) | (KeyCode::Char('j'), _) if n > 0 => {
                self.state.select(Some((sel + 1).min(n - 1)));
                self.scroll = 0;
                self.way = 0;
            }
            (KeyCode::Up, _) | (KeyCode::Char('k'), _) => {
                self.state.select(Some(sel.saturating_sub(1)));
                self.scroll = 0;
                self.way = 0;
            }
            (KeyCode::Home, _) | (KeyCode::Char('g'), _) => self.state.select(Some(0)),
            (KeyCode::End, _) | (KeyCode::Char('G'), _) if n > 0 => self.state.select(Some(n - 1)),
            (KeyCode::PageDown, _) | (KeyCode::Char('J'), _) => {
                self.scroll = self.scroll.saturating_add(5)
            }
            (KeyCode::PageUp, _) | (KeyCode::Char('K'), _) => {
                self.scroll = self.scroll.saturating_sub(5)
            }
            (KeyCode::Char('R'), _) => {
                self.insights = None;
                self.load();
                self.say("reloaded", DIM);
            }
            (code, _) => self.view_key(code),
        }
    }

    fn view_key(&mut self, code: KeyCode) {
        let on_guide = self.selected().is_some_and(|r| r.key.starts_with("guide:"));
        if self.view == View::Orchestration && on_guide {
            if code == KeyCode::Char('d')
                && let Some(name) = self
                    .selected()
                    .and_then(|r| r.key.strip_prefix("guide:").map(str::to_string))
                && let Some(c) = lp_orch::guide::card(&name)
            {
                let p = self.repo.join(".launchpad/proposed/orchestration.toml");
                let res = p
                    .parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .map_err(|e| e.to_string())
                    .and_then(|()| {
                        toml::to_string_pretty(&c.orchestration).map_err(|e| e.to_string())
                    })
                    .and_then(|body| {
                        std::fs::write(
                            &p,
                            format!(
                                "# Draft from the field guide: {}\n# {}\n\n{body}",
                                c.title, c.built_from
                            ),
                        )
                        .map_err(|e| e.to_string())
                    });
                match res {
                    Ok(()) => self.say(
                        "wrote .launchpad/proposed/orchestration.toml; nothing in force changed",
                        GOOD,
                    ),
                    Err(e) => self.say(e, BAD),
                }
            }
            return;
        }
        match (self.view, code) {
            (View::Orchestration, KeyCode::Char('r')) => {
                if let Some(r) = self.resolved_selected() {
                    let next = match r.rigour {
                        lp_orch::Rigour::Light => "standard",
                        lp_orch::Rigour::Standard => "strict",
                        lp_orch::Rigour::Strict => "proof",
                        lp_orch::Rigour::Proof => "light",
                    };
                    self.set_layer("rigour", next);
                }
            }
            (View::Orchestration, KeyCode::Char('a')) => {
                if let Some(r) = self.resolved_selected() {
                    self.set_layer("agents", if r.agents { "false" } else { "true" });
                }
            }
            (View::Orchestration, KeyCode::Char('i')) => {
                if let Some(r) = self.resolved_selected() {
                    self.set_layer("intents", if r.intents { "false" } else { "true" });
                }
            }
            (View::Orchestration, KeyCode::Char('s')) => {
                if let Some(r) = self.resolved_selected() {
                    self.set_layer("conventions", if r.conventions { "false" } else { "true" });
                }
            }
            (View::Orchestration, KeyCode::Char('+' | '=')) => {
                if let Some(r) = self.resolved_selected() {
                    self.set_layer("wip_limit", &(r.wip_limit + 1).to_string());
                }
            }
            (View::Orchestration, KeyCode::Char('-')) => {
                if let Some(r) = self.resolved_selected()
                    && r.wip_limit > 1
                {
                    self.set_layer("wip_limit", &(r.wip_limit - 1).to_string());
                }
            }
            (View::Orchestration, KeyCode::Char('n')) => {
                self.input = Some(("New area (a path prefix): ".into(), String::new()));
            }
            (View::Style, KeyCode::Char('c')) => self.style_decide(true),
            (View::Style, KeyCode::Char('x')) => self.style_decide(false),
            (View::Style, KeyCode::Char('v')) => {
                self.way += 1;
                self.load();
            }
            (View::Style, KeyCode::Char('w')) => {
                let res = lp_style::confirmed::Conventions::load(&self.repo)
                    .map_err(|e| e.to_string())
                    .and_then(|c| c.ok_or_else(|| "confirm a convention first".to_string()))
                    .and_then(|c| {
                        lp_style::context::write(&self.repo, &c, false).map_err(|e| e.to_string())
                    });
                match res {
                    Ok(w) if w.kept.is_empty() => {
                        self.say(format!("wrote {}", w.written.join(", ")), GOOD)
                    }
                    Ok(w) => self.say(
                        format!(
                            "wrote {}; kept {} (edited by hand)",
                            w.written.join(", "),
                            w.kept.join(", ")
                        ),
                        GOLD,
                    ),
                    Err(e) => self.say(e, BAD),
                }
            }
            (View::Intents, KeyCode::Char('c')) => {
                if let Some(id) = self
                    .selected()
                    .map(|r| r.key.clone())
                    .filter(|k| k.starts_with("IN-"))
                {
                    let who = lp_orch::record::who(&self.repo);
                    match lp_orch::intent::confirm(&self.repo, &id, &who) {
                        Ok(i) => {
                            self.record_decision("intent.confirm", serde_json::json!({"id": i.id, "tests_fingerprint": i.tests_fingerprint}));
                            self.say(format!("{id} confirmed by {who}"), GOOD);
                        }
                        Err(e) => self.say(e.to_string(), BAD),
                    }
                    self.load();
                }
            }
            (View::Workflows, KeyCode::Enter) => {
                self.level += 1;
                self.load();
            }
            (View::Overview, KeyCode::Enter) => self.switch(View::Workflows),
            _ => {}
        }
    }

    fn switch(&mut self, v: View) {
        if self.view != v {
            self.view = v;
            self.scroll = 0;
            self.state.select(Some(0));
            self.status = None;
            self.load();
        }
    }

    pub fn needs_history(&self) -> bool {
        matches!(self.view, View::Overview | View::Organisation) && self.insights.is_none()
    }

    // ── drawing ───────────────────────────────────────────────────────────────────────

    pub fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        let outer = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Length(2),
                Constraint::Min(4),
                Constraint::Length(1),
            ])
            .split(area);

        let brand = Line::from(vec![
            b(" LΛUNCHPΛD ", ACCENT),
            s(" studio · ", DIM),
            s(self.repo_name.clone(), INK),
        ]);
        f.render_widget(Paragraph::new(brand), outer[0]);

        let mut tabs: Vec<Span> = vec![s(" ", DIM)];
        for (i, v) in View::ALL.iter().enumerate() {
            let on = *v == self.view;
            tabs.push(s(format!("{} ", i + 1), if on { ACCENT } else { FAINT }));
            tabs.push(if on {
                Span::styled(
                    v.title().to_string(),
                    Style::default()
                        .fg(INK)
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                )
            } else {
                s(v.title(), DIM)
            });
            tabs.push(s("   ", DIM));
        }
        f.render_widget(
            Paragraph::new(vec![Line::from(tabs), Line::default()]),
            outer[1],
        );

        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
            .split(outer[2]);
        let frame = |title: &str, focus: bool| {
            let b = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(if focus { ACCENT } else { FAINT }));
            if title.is_empty() {
                b
            } else {
                b.title(Span::styled(
                    format!(" {title} "),
                    Style::default().fg(if focus { INK } else { DIM }),
                ))
            }
        };
        let items: Vec<ListItem> = self
            .rows
            .iter()
            .map(|r| ListItem::new(r.label.clone()))
            .collect();
        let list = List::new(items)
            .block(frame(self.view.title(), true))
            .highlight_style(
                Style::default()
                    .bg(Color::Rgb(44, 40, 64))
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("▌ ");
        f.render_stateful_widget(list, body[0], &mut self.state);

        let detail = self
            .selected()
            .map(|r| r.detail.clone())
            .unwrap_or_default();
        let p = Paragraph::new(Text::from(detail))
            .block(frame("", false).padding(ratatui::widgets::Padding::new(2, 2, 1, 0)))
            .wrap(Wrap { trim: false })
            .scroll((self.scroll, 0));
        f.render_widget(p, body[1]);

        let foot = if let Some((prompt, text)) = &self.input {
            Line::from(vec![
                s(format!(" {prompt}"), ACCENT),
                s(text.clone(), INK),
                s("▏", ACCENT),
            ])
        } else if let Some((msg, c)) = &self.status {
            Line::from(vec![s(" ", DIM), s(msg.clone(), *c)])
        } else {
            let k = self.view.keys();
            Line::from(vec![
                s(" ↑↓ move · ←→ views · ", FAINT),
                s(k, DIM),
                s(
                    if k.is_empty() {
                        "? help · q quit"
                    } else {
                        " · ? help · q quit"
                    },
                    FAINT,
                ),
            ])
        };
        f.render_widget(Paragraph::new(foot), outer[3]);

        if self.help {
            let w = 64.min(area.width.saturating_sub(4));
            let h = 18.min(area.height.saturating_sub(2));
            let r = Rect::new((area.width - w) / 2, (area.height - h) / 2, w, h);
            f.render_widget(Clear, r);
            let lines = vec![
                heading("Keys"),
                plain("1-8 / ←→ / tab   switch view"),
                plain("↑↓ / j k         move"),
                plain("PgUp PgDn / J K  scroll the right pane"),
                plain("R                reload from the repository"),
                plain("q / esc          quit"),
                Line::default(),
                heading("Orchestration"),
                plain("r rigour · a agents · i intents · s house style"),
                plain("+ / - open agent changes · n new area"),
                Line::default(),
                heading("House style"),
                plain("c confirm · x reject · v choose another way · w write"),
                Line::default(),
                dim("Every change is written to the record of decisions."),
            ];
            f.render_widget(
                Paragraph::new(lines)
                    .block(frame("help", true).padding(ratatui::widgets::Padding::new(2, 2, 1, 0))),
                r,
            );
        }
    }
}

fn rigour_colour(r: lp_orch::Rigour) -> Color {
    match r {
        lp_orch::Rigour::Light => DIM,
        lp_orch::Rigour::Standard => INK,
        lp_orch::Rigour::Strict => GOLD,
        lp_orch::Rigour::Proof => ACCENT,
    }
}

fn when(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let (y, m, d) = {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        (yoe + era * 400 + i64::from(m <= 2), m, d)
    };
    let t = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        t / 3600,
        t % 3600 / 60
    )
}

/// One frame of a view, drawn without a live terminal, as ANSI text (for documentation and
/// for checking what a team will see).
pub fn snapshot(
    repo: &Path,
    view: View,
    width: u16,
    height: u16,
    keys: &str,
) -> Result<ExitCode, String> {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let mut app = App::new(repo, view);
    for c in keys.chars() {
        let code = match c {
            '↓' => KeyCode::Down,
            '↑' => KeyCode::Up,
            '⏎' => KeyCode::Enter,
            c => KeyCode::Char(c),
        };
        app.key(KeyEvent::new(code, KeyModifiers::NONE));
    }
    let mut t = Terminal::new(TestBackend::new(width, height)).map_err(|e| e.to_string())?;
    t.draw(|f| app.draw(f)).map_err(|e| e.to_string())?;
    let buf = t.backend().buffer().clone();
    let colour = |c: Color, fg: bool| -> String {
        match c {
            Color::Rgb(r, g, b) => format!("\x1b[{};2;{r};{g};{b}m", if fg { 38 } else { 48 }),
            _ => String::new(),
        }
    };
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            out.push_str("\x1b[0m");
            out.push_str(&colour(cell.fg, true));
            out.push_str(&colour(cell.bg, false));
            if cell.modifier.contains(Modifier::BOLD) {
                out.push_str("\x1b[1m");
            }
            if cell.modifier.contains(Modifier::UNDERLINED) {
                out.push_str("\x1b[4m");
            }
            out.push_str(cell.symbol());
        }
        out.push_str("\x1b[0m\n");
    }
    print!("{out}");
    Ok(ExitCode::SUCCESS)
}

pub fn run(repo: &Path, view: View) -> Result<ExitCode, String> {
    use std::io::IsTerminal as _;
    if !std::io::stdout().is_terminal() {
        return Err(
            "the studio needs a terminal; for scripts use the commands or `launchpad serve`".into(),
        );
    }
    let mut terminal = ratatui::init();
    let mut app = App::new_deferred(repo, view);
    let result = (|| -> Result<(), String> {
        loop {
            terminal.draw(|f| app.draw(f)).map_err(|e| e.to_string())?;
            if app.needs_history() {
                app.say("reading history…", DIM);
                terminal.draw(|f| app.draw(f)).map_err(|e| e.to_string())?;
                app.status = None;
                app.load();
                continue;
            }
            if event::poll(Duration::from_millis(250)).map_err(|e| e.to_string())?
                && let Event::Key(k) = event::read().map_err(|e| e.to_string())?
            {
                app.key(k);
            }
            if app.quit {
                return Ok(());
            }
        }
    })();
    ratatui::restore();
    result.map(|()| ExitCode::SUCCESS)
}

impl App {
    /// Like `new`, but views that read history wait for the first frame, so the screen
    /// appears at once and says what it is doing.
    fn new_deferred(repo: &Path, view: View) -> Self {
        let deferred = matches!(view, View::Overview | View::Organisation);
        let mut app = Self::new(repo, if deferred { View::Record } else { view });
        app.view = view;
        if !deferred {
            return app;
        }
        app.rows.clear();
        app.insights = None;
        app
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn git(r: &Path, args: &[&str]) {
        assert!(
            std::process::Command::new("git")
                .arg("-C")
                .arg(r)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .status()
                .is_ok_and(|s| s.success())
        );
    }

    fn screen(app: &mut App) -> String {
        let mut t = Terminal::new(TestBackend::new(140, 40)).unwrap_or_else(|_| unreachable!());
        let _ = t.draw(|f| app.draw(f));
        let buf = t.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn press(app: &mut App, c: KeyCode) {
        app.key(KeyEvent::new(c, KeyModifiers::NONE));
    }

    #[test]
    fn every_view_draws_and_edits_are_recorded() {
        let d = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let r = d.path();
        git(r, &["init", "-q"]);
        std::fs::create_dir_all(r.join("src")).unwrap_or_default();
        for i in 0..14 {
            std::fs::write(
                r.join(format!("src/m{i}.rs")),
                format!("/// Item {i}.\npub fn item_{i}() -> u8 {{ {i} }}\n"),
            )
            .unwrap_or_default();
        }
        git(r, &["add", "-A"]);
        git(r, &["commit", "-qm", "start"]);

        let mut app = App::new(r, View::Orchestration);
        let sc = screen(&mut app);
        assert!(sc.contains("LΛUNCHPΛD"), "{sc}");
        assert!(sc.contains("defaults everywhere"), "{sc}");
        assert!(sc.contains("CHECKS THAT RUN HERE"), "{sc}");

        // Rigour standard → strict, recorded.
        press(&mut app, KeyCode::Char('r'));
        let sc = screen(&mut app);
        assert!(sc.contains("rigour = strict"), "{sc}");
        assert_eq!(lp_orch::record::entries(r).map(|e| e.len()).unwrap_or(0), 1);

        // A new area, typed in the footer.
        press(&mut app, KeyCode::Char('n'));
        for c in "src/pay".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        assert!(screen(&mut app).contains("area src/pay"));

        // House style: confirm the selected convention.
        press(&mut app, KeyCode::Char('3'));
        let sc = screen(&mut app);
        assert!(sc.contains("House style"), "{sc}");
        press(&mut app, KeyCode::Char('c'));
        assert!(screen(&mut app).contains("confirmed"));
        assert!(lp_style::confirmed::confirmed_path(r).exists());

        for v in View::ALL {
            app.switch(v);
            let sc = screen(&mut app);
            assert!(sc.contains(v.title()), "{v:?}\n{sc}");
            assert!(!sc.contains("Could not read"), "{v:?}\n{sc}");
        }
        app.switch(View::Record);
        assert!(screen(&mut app).contains("chain intact"));

        press(&mut app, KeyCode::Char('?'));
        assert!(screen(&mut app).contains("KEYS"));
        press(&mut app, KeyCode::Char('x'));
        press(&mut app, KeyCode::Char('q'));
        assert!(app.quit);
    }
}
