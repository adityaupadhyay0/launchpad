//! Repository model (DISC-04): what a codebase contains, how it is built and
//! tested, how it is divided into modules, and who owns which paths.
//! Scanning is read-only (DISC-13).

use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

/// Directory names never descended into.
pub const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    "dist",
    "build",
    ".agents",
    ".idea",
    ".vscode",
];

/// One file in the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    /// Path relative to the root, with `/` separators.
    pub path: String,
    /// Size in bytes.
    pub bytes: u64,
    /// Language, from [`language_of`].
    pub language: Option<String>,
    /// Whether [`is_test_path`] holds.
    pub is_test: bool,
}

/// Totals for one language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageStat {
    /// Language name.
    pub language: String,
    /// Number of files.
    pub files: usize,
    /// Total bytes.
    pub bytes: u64,
}

/// Kind of build module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleKind {
    /// `Cargo.toml` with a `[package]` table.
    Cargo,
    /// `package.json`.
    Npm,
    /// `pyproject.toml` with a `[project]` table.
    Python,
    /// `go.mod`.
    Go,
    /// `pom.xml`.
    Maven,
    /// `build.gradle` or `build.gradle.kts`.
    Gradle,
}

/// A build module (package) found in the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Module {
    /// Package name from the manifest; the directory name when the manifest has none.
    pub name: String,
    /// Directory relative to the root (`.` for the root), `/` separators.
    pub path: String,
    /// Manifest kind.
    pub kind: ModuleKind,
}

/// Build and test commands inferred from manifests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commands {
    /// Build commands, deduplicated, in detection order.
    pub build: Vec<String>,
    /// Test commands, deduplicated, in detection order.
    pub test: Vec<String>,
}

/// One CODEOWNERS rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerRule {
    /// The pattern as written.
    pub pattern: String,
    /// Owners as written (e.g. `@team`, `user@example.com`).
    pub owners: Vec<String>,
}

/// The model of one repository.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoModel {
    /// Files, sorted by path.
    pub files: Vec<FileInfo>,
    /// Languages, sorted by bytes descending, then name ascending.
    pub languages: Vec<LanguageStat>,
    /// Modules, sorted by path, then kind order as declared.
    pub modules: Vec<Module>,
    /// Inferred commands.
    pub commands: Commands,
    /// CODEOWNERS rules in file order.
    pub owners: Vec<OwnerRule>,
    /// Relative path of the CODEOWNERS file used, if any.
    pub owners_file: Option<String>,
}

/// Scan errors.
#[derive(Debug, Error)]
pub enum RepoError {
    /// The root is not a directory.
    #[error("not a directory: {0}")]
    NotADirectory(String),
    /// File system error.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Language of a path by extension (case-insensitive). Table:
/// rs Rust; py Python; ts, tsx TypeScript; js, jsx, mjs, cjs JavaScript; go Go;
/// java Java; kt, kts Kotlin; c, h C; cc, cpp, cxx, hpp C++; cs C#; rb Ruby; php PHP;
/// swift Swift; md Markdown; toml TOML; yaml, yml YAML; json JSON; sh Shell;
/// ps1 PowerShell; html HTML; css CSS; sql SQL. Anything else: `None`.
pub fn language_of(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?;
    match ext.to_ascii_lowercase().as_str() {
        "rs" => Some("Rust"),
        "py" => Some("Python"),
        "ts" | "tsx" => Some("TypeScript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("JavaScript"),
        "go" => Some("Go"),
        "java" => Some("Java"),
        "kt" | "kts" => Some("Kotlin"),
        "c" | "h" => Some("C"),
        "cc" | "cpp" | "cxx" | "hpp" => Some("C++"),
        "cs" => Some("C#"),
        "rb" => Some("Ruby"),
        "php" => Some("PHP"),
        "swift" => Some("Swift"),
        "md" => Some("Markdown"),
        "toml" => Some("TOML"),
        "yaml" | "yml" => Some("YAML"),
        "json" => Some("JSON"),
        "sh" => Some("Shell"),
        "ps1" => Some("PowerShell"),
        "html" => Some("HTML"),
        "css" => Some("CSS"),
        "sql" => Some("SQL"),
        _ => None,
    }
}

/// True when the path looks like test code: any directory segment is `tests`, `test`,
/// `__tests__` or `spec`; or the file name matches `*_test.*`, `test_*.py`, `*.test.*`
/// or `*.spec.*`. Paths use `/` separators.
pub fn is_test_path(path: &str) -> bool {
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() > 1
        && segments[..segments.len() - 1]
            .iter()
            .any(|s| matches!(*s, "tests" | "test" | "__tests__" | "spec"))
    {
        return true;
    }
    let Some(file_name) = segments.last() else {
        return false;
    };
    file_name.contains("_test.")
        || (file_name.starts_with("test_") && file_name.ends_with(".py"))
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
}

/// Scan a repository. Never writes anything. Skips [`SKIP_DIRS`] at any depth and
/// does not follow symbolic links.
///
/// Modules: a manifest at directory `d` yields one module at `d`:
/// - `Cargo.toml` with `[package]` → `name` from `[package]` (Cargo); a workspace-only
///   `Cargo.toml` yields no module.
/// - `package.json` → its `"name"`, else the directory name (Npm).
/// - `pyproject.toml` with `[project]` → `name` from it (Python).
/// - `go.mod` → the path after `module ` on its module line (Go).
/// - `pom.xml` → directory name (Maven); `build.gradle(.kts)` → directory name (Gradle).
///
/// The directory name of the root is the last component of `root` (canonicalized).
///
/// Commands, detected at the root only, in this order:
/// 1. `Cargo.toml` → build `cargo build --workspace`, test `cargo test --workspace`
/// 2. `package.json` with `scripts.build` → build `npm run build`; with `scripts.test` → test `npm test`
/// 3. `pyproject.toml`, `pytest.ini` or `setup.py` → test `pytest`
/// 4. `go.mod` → build `go build ./...`, test `go test ./...`
/// 5. `Makefile` with a line starting `build:` → build `make build`; `test:` → test `make test`
///
/// Owners: the first of `.github/CODEOWNERS`, `CODEOWNERS`, `docs/CODEOWNERS` that exists.
/// Each non-blank line not starting with `#` is `pattern owner...`; lines with no owner are skipped.
pub fn scan(root: &Path) -> Result<RepoModel, RepoError> {
    if !root.is_dir() {
        return Err(RepoError::NotADirectory(root.display().to_string()));
    }

    let root_canon = root.canonicalize()?;
    let root_name = root_canon
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();

    let mut files = Vec::new();
    let mut modules = Vec::new();

    // Iterative DFS over directories; never follows symlinks (DISC-13).
    let mut stack: Vec<(std::path::PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel_dir)) = stack.pop() {
        let dir_name = if rel_dir.is_empty() {
            root_name.as_str()
        } else {
            rel_dir.rsplit('/').next().unwrap_or(rel_dir.as_str())
        };
        let mod_path = if rel_dir.is_empty() {
            ".".to_string()
        } else {
            rel_dir.clone()
        };

        let mut dir_entries = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    let sub_rel = if rel_dir.is_empty() {
                        name
                    } else {
                        format!("{rel_dir}/{name}")
                    };
                    stack.push((entry.path(), sub_rel));
                }
            } else if ft.is_file() {
                let bytes = entry.metadata()?.len();
                let rel_path = if rel_dir.is_empty() {
                    name.clone()
                } else {
                    format!("{rel_dir}/{name}")
                };
                let language = language_of(&rel_path).map(str::to_string);
                let is_test = is_test_path(&rel_path);
                files.push(FileInfo {
                    path: rel_path,
                    bytes,
                    language,
                    is_test,
                });
                dir_entries.push((name, entry.path()));
            }
        }

        collect_dir_modules(&dir_entries, &mod_path, dir_name, &mut modules);
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));

    let mut lang_map: std::collections::HashMap<String, (usize, u64)> =
        std::collections::HashMap::new();
    for f in &files {
        if let Some(lang) = &f.language {
            let entry = lang_map.entry(lang.clone()).or_insert((0, 0));
            entry.0 += 1;
            entry.1 += f.bytes;
        }
    }
    let mut languages: Vec<LanguageStat> = lang_map
        .into_iter()
        .map(|(language, (files, bytes))| LanguageStat {
            language,
            files,
            bytes,
        })
        .collect();
    languages.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.language.cmp(&b.language))
    });

    modules.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| kind_order(a.kind).cmp(&kind_order(b.kind)))
    });

    let commands = detect_root_commands(root, &files);
    let (owners_file, owners) = load_codeowners(root, &files);

    Ok(RepoModel {
        files,
        languages,
        modules,
        commands,
        owners,
        owners_file,
    })
}

impl RepoModel {
    /// Owners of `path` under CODEOWNERS semantics: the last matching rule wins.
    /// Supported patterns: `*` (everything); `*.ext` (file name ends with `.ext`);
    /// a pattern ending in `/` (directory prefix; a leading `/` anchors it at the root,
    /// otherwise it matches that directory at any depth); anything else matches the exact
    /// path (leading `/` ignored). No match: empty.
    pub fn owners_for(&self, path: &str) -> Vec<String> {
        self.owners
            .iter()
            .rev()
            .find(|rule| pattern_matches(&rule.pattern, path))
            .map(|rule| rule.owners.clone())
            .unwrap_or_default()
    }

    /// Number of files for which [`is_test_path`] holds.
    pub fn test_file_count(&self) -> usize {
        self.files.iter().filter(|f| f.is_test).count()
    }
}

fn kind_order(kind: ModuleKind) -> u8 {
    match kind {
        ModuleKind::Cargo => 0,
        ModuleKind::Npm => 1,
        ModuleKind::Python => 2,
        ModuleKind::Go => 3,
        ModuleKind::Maven => 4,
        ModuleKind::Gradle => 5,
    }
}

fn collect_dir_modules(
    entries: &[(String, std::path::PathBuf)],
    mod_path: &str,
    dir_name: &str,
    modules: &mut Vec<Module>,
) {
    let mut saw_gradle = false;
    for (name, path) in entries {
        match name.as_str() {
            "Cargo.toml" => {
                if let Ok(text) = std::fs::read_to_string(path)
                    && let Ok(val) = toml::from_str::<toml::Value>(&text)
                    && let Some(pkg) = val.get("package").and_then(|v| v.as_table())
                {
                    let mod_name = pkg
                        .get("name")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(dir_name)
                        .to_string();
                    modules.push(Module {
                        name: mod_name,
                        path: mod_path.to_string(),
                        kind: ModuleKind::Cargo,
                    });
                }
            }
            "package.json" => {
                let mod_name = std::fs::read_to_string(path)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                    .and_then(|val| {
                        val.get("name")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| dir_name.to_string());
                modules.push(Module {
                    name: mod_name,
                    path: mod_path.to_string(),
                    kind: ModuleKind::Npm,
                });
            }
            "pyproject.toml" => {
                if let Ok(text) = std::fs::read_to_string(path)
                    && let Ok(val) = toml::from_str::<toml::Value>(&text)
                    && let Some(proj) = val.get("project").and_then(|v| v.as_table())
                {
                    let mod_name = proj
                        .get("name")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(dir_name)
                        .to_string();
                    modules.push(Module {
                        name: mod_name,
                        path: mod_path.to_string(),
                        kind: ModuleKind::Python,
                    });
                }
            }
            "go.mod" => {
                let mod_name = std::fs::read_to_string(path)
                    .ok()
                    .and_then(|text| {
                        text.lines().find_map(|line| {
                            line.trim()
                                .strip_prefix("module ")
                                .and_then(|rest| rest.split_whitespace().next())
                                .map(|s| s.trim_matches('"').to_string())
                                .filter(|s| !s.is_empty())
                        })
                    })
                    .unwrap_or_else(|| dir_name.to_string());
                modules.push(Module {
                    name: mod_name,
                    path: mod_path.to_string(),
                    kind: ModuleKind::Go,
                });
            }
            "pom.xml" => {
                modules.push(Module {
                    name: dir_name.to_string(),
                    path: mod_path.to_string(),
                    kind: ModuleKind::Maven,
                });
            }
            "build.gradle" | "build.gradle.kts" if !saw_gradle => {
                saw_gradle = true;
                modules.push(Module {
                    name: dir_name.to_string(),
                    path: mod_path.to_string(),
                    kind: ModuleKind::Gradle,
                });
            }
            _ => {}
        }
    }
}

fn has_file(files: &[FileInfo], rel: &str) -> bool {
    files.binary_search_by(|f| f.path.as_str().cmp(rel)).is_ok()
}

fn push_unique(list: &mut Vec<String>, cmd: &str) {
    if !list.iter().any(|c| c == cmd) {
        list.push(cmd.to_string());
    }
}

fn detect_root_commands(root: &Path, files: &[FileInfo]) -> Commands {
    let mut cmds = Commands::default();

    if has_file(files, "Cargo.toml") {
        push_unique(&mut cmds.build, "cargo build --workspace");
        push_unique(&mut cmds.test, "cargo test --workspace");
    }

    if has_file(files, "package.json")
        && let Ok(text) = std::fs::read_to_string(root.join("package.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(scripts) = val.get("scripts").and_then(|v| v.as_object())
    {
        if scripts.contains_key("build") {
            push_unique(&mut cmds.build, "npm run build");
        }
        if scripts.contains_key("test") {
            push_unique(&mut cmds.test, "npm test");
        }
    }

    if has_file(files, "pyproject.toml")
        || has_file(files, "pytest.ini")
        || has_file(files, "setup.py")
    {
        push_unique(&mut cmds.test, "pytest");
    }

    if has_file(files, "go.mod") {
        push_unique(&mut cmds.build, "go build ./...");
        push_unique(&mut cmds.test, "go test ./...");
    }

    if has_file(files, "Makefile")
        && let Ok(text) = std::fs::read_to_string(root.join("Makefile"))
    {
        if text.lines().any(|l| l.starts_with("build:")) {
            push_unique(&mut cmds.build, "make build");
        }
        if text.lines().any(|l| l.starts_with("test:")) {
            push_unique(&mut cmds.test, "make test");
        }
    }

    if cmds.test.is_empty() {
        if has_file(files, "pom.xml") {
            push_unique(&mut cmds.test, "mvn -q test");
        } else if has_file(files, "build.gradle") || has_file(files, "build.gradle.kts") {
            push_unique(&mut cmds.test, "gradle test");
        }
    }

    cmds
}

fn load_codeowners(root: &Path, files: &[FileInfo]) -> (Option<String>, Vec<OwnerRule>) {
    let candidates = [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"];
    for rel in candidates {
        if has_file(files, rel)
            && let Ok(text) = std::fs::read_to_string(root.join(rel))
        {
            let mut rules = Vec::new();
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let Some(pattern) = parts.next() else {
                    continue;
                };
                let owners: Vec<String> = parts.map(str::to_string).collect();
                if owners.is_empty() {
                    continue;
                }
                rules.push(OwnerRule {
                    pattern: pattern.to_string(),
                    owners,
                });
            }
            return (Some(rel.to_string()), rules);
        }
    }
    (None, Vec::new())
}

fn pattern_matches(pattern: &str, path: &str) -> bool {
    let p = path.strip_prefix('/').unwrap_or(path);
    if pattern == "*" {
        return true;
    }
    if let Some(ext) = pattern.strip_prefix('*')
        && ext.starts_with('.')
    {
        let file_name = p.rsplit('/').next().unwrap_or(p);
        return file_name.ends_with(ext);
    }
    if pattern.ends_with('/') {
        if let Some(anchored) = pattern.strip_prefix('/') {
            return p.starts_with(anchored);
        }
        return p.starts_with(pattern) || p.contains(&format!("/{pattern}"));
    }
    let pat = pattern.strip_prefix('/').unwrap_or(pattern);
    p == pat
}
