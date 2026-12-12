//! Launchpad house style: learn how a team already writes code, from the code itself.
//!
//! Each convention says what most of the code does, how much of it does so, where to see
//! it, and where the code does otherwise. Where the code disagrees with itself, the
//! convention is a question for the team, not a rule. Nothing here is a person's opinion
//! or a model's guess: every statement is counted from the repository.
//!
//! Rust is covered today. Other languages are listed as not yet covered rather than
//! guessed at.

pub mod check;
pub mod confirmed;
pub mod context;
pub mod replay;
pub mod reviews;
pub(crate) mod rust;
mod scan;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use scan::area_of;

/// How settled a convention is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strength {
    /// At least 85% of at least 12 places agree.
    Strong,
    /// At least 70% agree, or a strong share over too few places to be sure.
    Leaning,
    /// Under 70%: the code disagrees with itself, so the team decides.
    Question,
}

/// A place in the code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Site {
    pub file: String,
    pub line: usize,
    pub text: String,
}

/// One way of doing something and how often the code does it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Way {
    pub id: String,
    pub statement: String,
    pub count: usize,
}

/// A part of the repository that does it differently from the rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AreaDifference {
    pub area: String,
    pub way: String,
    pub share: f64,
    pub count: usize,
}

/// A convention learned from the code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Convention {
    /// Stable id, e.g. `rust.format-args`.
    pub id: String,
    pub title: String,
    /// What the code does, in plain words.
    pub statement: String,
    /// The id of the most common way.
    pub way: String,
    pub share: f64,
    pub count: usize,
    pub total: usize,
    pub strength: Strength,
    /// Every way seen, most common first.
    pub ways: Vec<Way>,
    pub examples: Vec<Site>,
    pub exceptions: Vec<Site>,
    pub areas: Vec<AreaDifference>,
}

/// What `learn` found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HouseStyle {
    pub files_scanned: usize,
    /// Source files by language, including languages not yet covered.
    pub languages: BTreeMap<String, usize>,
    pub covered: Vec<String>,
    pub conventions: Vec<Convention>,
    pub notes: Vec<String>,
}

impl HouseStyle {
    pub fn strong(&self) -> impl Iterator<Item = &Convention> {
        self.conventions
            .iter()
            .filter(|c| c.strength == Strength::Strong)
    }
    pub fn questions(&self) -> impl Iterator<Item = &Convention> {
        self.conventions
            .iter()
            .filter(|c| c.strength == Strength::Question)
    }
}

/// Options for `learn`.
#[derive(Debug, Clone)]
pub struct Options {
    /// Stop after this many source files.
    pub max_files: usize,
    /// Fewer places than this and a dimension is not reported.
    pub min_evidence: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_files: 20_000,
            min_evidence: 6,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not a directory: {0}")]
    NotADirectory(String),
}

struct Dimension {
    id: &'static str,
    title: &'static str,
    ways: &'static [(&'static str, &'static str)],
}

const DIMENSIONS: &[Dimension] = &[
    Dimension {
        id: "format-args",
        title: "Format strings",
        ways: &[
            (
                "inline",
                "Format strings capture variables inline, like format!(\"{name}\")",
            ),
            (
                "positional",
                "Format strings pass arguments by position, like format!(\"{}\", name)",
            ),
        ],
    },
    Dimension {
        id: "error-types",
        title: "Error types",
        ways: &[
            ("thiserror", "Error types derive Error with thiserror"),
            (
                "hand-written",
                "Error types implement std::error::Error by hand",
            ),
            ("snafu", "Error types derive Snafu"),
        ],
    },
    Dimension {
        id: "fallible",
        title: "Fallible functions",
        ways: &[
            (
                "named",
                "Fallible functions name their error type: Result<T, E>",
            ),
            (
                "alias",
                "Fallible functions return the crate's Result<T> alias",
            ),
            ("anyhow", "Fallible functions return anyhow::Result"),
            (
                "boxed",
                "Fallible functions return Result<T, Box<dyn Error>>",
            ),
        ],
    },
    Dimension {
        id: "logging",
        title: "Logging in library code",
        ways: &[
            ("tracing", "Library code logs with tracing"),
            ("log", "Library code logs with the log crate"),
            (
                "print",
                "Library code prints with println!, eprintln! or dbg!",
            ),
        ],
    },
    Dimension {
        id: "panics",
        title: "Panics in library code",
        ways: &[
            (
                "expect",
                "Library code says why it may panic: .expect(\"why\") rather than .unwrap()",
            ),
            (
                "unwrap",
                "Library code uses .unwrap() rather than .expect()",
            ),
        ],
    },
    Dimension {
        id: "test-placement",
        title: "Where tests live",
        ways: &[
            (
                "inline",
                "Tests live beside the code, in #[cfg(test)] modules",
            ),
            ("tests-dir", "Tests live in tests/ directories"),
        ],
    },
    Dimension {
        id: "test-names",
        title: "Test names",
        ways: &[
            (
                "descriptive",
                "Tests are named for the behaviour, without a test_ prefix",
            ),
            ("prefixed", "Test names start with test_"),
        ],
    },
    Dimension {
        id: "module-files",
        title: "Module files",
        ways: &[
            ("named", "A module with children is foo.rs beside foo/"),
            ("mod-rs", "A module with children is foo/mod.rs"),
        ],
    },
    Dimension {
        id: "error-message-case",
        title: "Error message case",
        ways: &[
            ("lower", "Error and panic messages start in lowercase"),
            (
                "upper",
                "Error and panic messages start with a capital letter",
            ),
        ],
    },
    Dimension {
        id: "error-message-end",
        title: "Error message ending",
        ways: &[
            (
                "no-period",
                "Error and panic messages have no closing period",
            ),
            ("period", "Error and panic messages end with a period"),
        ],
    },
    Dimension {
        id: "pluggable-deps",
        title: "Swappable parts",
        ways: &[
            (
                "generic",
                "Structs take swappable parts as generic parameters with trait bounds",
            ),
            (
                "trait-object",
                "Structs hold swappable parts as trait objects (Arc<dyn Trait>, Box<dyn Trait>)",
            ),
        ],
    },
    Dimension {
        id: "public-docs",
        title: "Public API docs",
        ways: &[
            ("documented", "Public items have doc comments"),
            ("undocumented", "Public items mostly have no doc comments"),
        ],
    },
    Dimension {
        id: "async-runtime",
        title: "Async runtime",
        ways: &[
            ("tokio", "Async code runs on tokio"),
            ("async-std", "Async code runs on async-std"),
        ],
    },
];

const EXTENSIONS: &[(&str, &str)] = &[
    ("rs", "Rust"),
    ("ts", "TypeScript"),
    ("tsx", "TypeScript"),
    ("js", "JavaScript"),
    ("jsx", "JavaScript"),
    ("py", "Python"),
    ("go", "Go"),
    ("java", "Java"),
    ("kt", "Kotlin"),
    ("swift", "Swift"),
    ("rb", "Ruby"),
    ("cs", "C#"),
    ("cpp", "C++"),
    ("cc", "C++"),
    ("c", "C"),
];

/// Learn the house style of the repository at `root`.
pub fn learn(root: &Path, opts: &Options) -> Result<HouseStyle, Error> {
    if !root.is_dir() {
        return Err(Error::NotADirectory(root.display().to_string()));
    }
    let files = scan::source_files(root);
    let mut languages: BTreeMap<String, usize> = BTreeMap::new();
    for f in &files {
        let ext = f.rsplit('.').next().unwrap_or("");
        if let Some((_, lang)) = EXTENSIONS.iter().find(|(e, _)| *e == ext) {
            *languages.entry((*lang).to_string()).or_default() += 1;
        }
    }
    let scan = observe_files(root, &files, &files, opts.max_files);
    let observations = scan.observations;
    let scanned = scan.scanned;
    let skipped_large = scan.skipped_large;
    let mut notes = Vec::new();
    if skipped_large > 0 {
        notes.push(format!(
            "{skipped_large} files over 512 KB were skipped as probably generated."
        ));
    }
    let uncovered: Vec<String> = languages
        .iter()
        .filter(|(l, n)| l.as_str() != "Rust" && **n >= 5)
        .map(|(l, n)| format!("{l} ({n} files)"))
        .collect();
    if !uncovered.is_empty() {
        notes.push(format!(
            "Not yet covered: {}. Only Rust conventions are learned today.",
            uncovered.join(", ")
        ));
    }

    let mut conventions = Vec::new();
    for d in DIMENSIONS {
        let obs: Vec<&rust::Observation> = observations
            .iter()
            .filter(|o| o.dimension == d.id)
            .collect();
        if obs.len() < opts.min_evidence {
            if !obs.is_empty() {
                notes.push(format!(
                    "{}: only {} {}, too few to call a convention.",
                    d.title,
                    obs.len(),
                    if obs.len() == 1 { "place" } else { "places" }
                ));
            }
            continue;
        }
        conventions.push(summarise(d, &obs));
    }
    conventions.sort_by(|a, b| {
        a.strength
            .cmp(&b.strength)
            .then(b.total.cmp(&a.total))
            .then(a.id.cmp(&b.id))
    });
    Ok(HouseStyle {
        files_scanned: scanned,
        languages,
        covered: vec!["Rust".to_string()],
        conventions,
        notes,
    })
}

pub(crate) struct Scan {
    pub observations: Vec<rust::Observation>,
    pub scanned: usize,
    pub skipped_large: usize,
}

/// Observe the Rust files in `targets`; `all` is every file in the repository, used to
/// tell modules with children and program crates apart.
pub(crate) fn observe_files(root: &Path, targets: &[String], all: &[String], max: usize) -> Scan {
    let file_set: BTreeSet<&str> = all.iter().map(String::as_str).collect();
    let mut observations = Vec::new();
    let mut scanned = 0usize;
    let mut skipped_large = 0usize;
    for f in targets {
        if !f.ends_with(".rs") || scanned >= max {
            continue;
        }
        let path = root.join(f);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > scan::MAX_FILE_BYTES) {
            skipped_large += 1;
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text.starts_with("// @generated") || text.contains("DO NOT EDIT") {
            continue;
        }
        scanned += 1;
        let start = observations.len();
        rust::observe(f, &text, &mut observations);
        module_file(f, &file_set, &mut observations);
        if in_binary_crate(f, &file_set) {
            // A crate whose root is main.rs is a program: printing and unwrapping there are
            // not library conventions.
            observations.truncate_matching(start);
        }
    }
    Scan {
        observations,
        scanned,
        skipped_large,
    }
}

/// Whether `f` sits in a crate whose root is `src/main.rs` with no `src/lib.rs`.
fn in_binary_crate(f: &str, files: &BTreeSet<&str>) -> bool {
    let Some(at) = f.find("src/") else {
        return false;
    };
    let base = &f[..at];
    files.contains(format!("{base}src/main.rs").as_str())
        && !files.contains(format!("{base}src/lib.rs").as_str())
}

trait TruncateMatching {
    fn truncate_matching(&mut self, start: usize);
}

impl TruncateMatching for Vec<rust::Observation> {
    /// Drop library-only observations recorded since `start`.
    fn truncate_matching(&mut self, start: usize) {
        let tail = self.split_off(start);
        self.extend(
            tail.into_iter()
                .filter(|o| !LIBRARY_ONLY.contains(&o.dimension)),
        );
    }
}

/// Dimensions that only describe library code.
const LIBRARY_ONLY: &[&str] = &[
    "fallible",
    "logging",
    "panics",
    "public-docs",
    "pluggable-deps",
    "module-files",
];

/// `foo/mod.rs` against `foo.rs` beside a `foo/` directory.
fn module_file(f: &str, files: &BTreeSet<&str>, out: &mut Vec<rust::Observation>) {
    if scan::kind_of(f) != scan::FileKind::Library {
        return;
    }
    let (dir, name) = match f.rsplit_once('/') {
        Some((d, n)) => (d, n),
        None => ("", f),
    };
    if name == "mod.rs" {
        out.push(rust::Observation {
            dimension: "module-files",
            variant: "mod-rs",
            file: f.to_string(),
            line: 1,
            text: f.to_string(),
        });
    } else if let Some(stem) = name.strip_suffix(".rs")
        && stem != "lib"
        && stem != "main"
    {
        let child = if dir.is_empty() {
            format!("{stem}/")
        } else {
            format!("{dir}/{stem}/")
        };
        if files
            .range(child.as_str()..)
            .next()
            .is_some_and(|n| n.starts_with(&child) && n.ends_with(".rs"))
        {
            out.push(rust::Observation {
                dimension: "module-files",
                variant: "named",
                file: f.to_string(),
                line: 1,
                text: f.to_string(),
            });
        }
    }
}

fn summarise(d: &Dimension, obs: &[&rust::Observation]) -> Convention {
    let total = obs.len();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for o in obs {
        *counts.entry(o.variant).or_default() += 1;
    }
    let mut ways: Vec<(&str, usize)> = counts.into_iter().collect();
    ways.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let (top, count) = ways.first().copied().unwrap_or(("", 0));
    let share = count as f64 / total as f64;
    let strength = if share >= 0.85 && total >= 12 {
        Strength::Strong
    } else if share >= 0.7 {
        Strength::Leaning
    } else {
        Strength::Question
    };
    let statement_of = |v: &str| {
        d.ways
            .iter()
            .find(|(id, _)| *id == v)
            .map(|(_, s)| (*s).to_string())
            .unwrap_or_else(|| v.to_string())
    };
    let examples = spread(obs.iter().filter(|o| o.variant == top), 3);
    let exceptions = spread(obs.iter().filter(|o| o.variant != top), 3);

    // Areas that do it differently, with enough evidence to say so.
    let mut by_area: BTreeMap<String, BTreeMap<&str, usize>> = BTreeMap::new();
    for o in obs {
        *by_area
            .entry(area_of(&o.file))
            .or_default()
            .entry(o.variant)
            .or_default() += 1;
    }
    let mut areas = Vec::new();
    for (area, c) in by_area {
        let n: usize = c.values().sum();
        if let Some((v, k)) = c.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            && n >= 8
            && *v != top
            && (*k as f64 / n as f64) >= 0.7
        {
            areas.push(AreaDifference {
                area,
                way: (*v).to_string(),
                share: round2(*k as f64 / n as f64),
                count: n,
            });
        }
    }

    Convention {
        id: format!("rust.{}", d.id),
        title: d.title.to_string(),
        statement: statement_of(top),
        way: top.to_string(),
        share: round2(share),
        count,
        total,
        strength,
        ways: ways
            .iter()
            .map(|(v, c)| Way {
                id: (*v).to_string(),
                statement: statement_of(v),
                count: *c,
            })
            .collect(),
        examples,
        exceptions,
        areas,
    }
}

/// Up to `n` sites from different files, in a stable order.
fn spread<'a>(it: impl Iterator<Item = &'a &'a rust::Observation>, n: usize) -> Vec<Site> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut rest = Vec::new();
    for o in it {
        let site = Site {
            file: o.file.clone(),
            line: o.line,
            text: o.text.clone(),
        };
        if seen.insert(o.file.clone()) {
            out.push(site);
        } else {
            rest.push(site);
        }
        if out.len() >= n {
            break;
        }
    }
    out.extend(rest.into_iter().take(n.saturating_sub(out.len())));
    out
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}
