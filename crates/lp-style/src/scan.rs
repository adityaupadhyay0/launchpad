//! Reading a repository's source files and cleaning Rust lines so that string contents,
//! character literals and comments do not confuse the detectors.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Directories never scanned, whatever the repository says.
const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "vendor",
    "third_party",
    "third-party",
    ".launchpad",
    "dist",
    "build",
];

/// Largest file read, in bytes. Generated files are usually larger.
pub(crate) const MAX_FILE_BYTES: u64 = 512 * 1024;

/// Source files in the repository: tracked files when it is a git repository, otherwise a
/// walk of the directory. Paths are relative to `root`, with `/` separators.
pub(crate) fn source_files(root: &Path) -> Vec<String> {
    let tracked = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split('\0')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        });
    let mut files = match tracked {
        Some(list) if !list.is_empty() => list,
        _ => {
            let mut out = Vec::new();
            walk(root, root, &mut out);
            out
        }
    };
    files.retain(|f| !f.split('/').any(|c| SKIP_DIRS.contains(&c)));
    files.sort();
    files
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if path.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) {
                walk(root, &path, out);
            }
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// What kind of code a file holds, from its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileKind {
    Library,
    Test,
    Binary,
    Example,
    Other,
}

pub(crate) fn kind_of(path: &str) -> FileKind {
    let comps: Vec<&str> = path.split('/').collect();
    let name = comps.last().copied().unwrap_or("");
    let dirs = &comps[..comps.len().saturating_sub(1)];
    if dirs.iter().any(|c| *c == "tests" || *c == "benches")
        || name.ends_with("_test.rs")
        || name.ends_with("_tests.rs")
        || name == "tests.rs"
    {
        FileKind::Test
    } else if dirs.contains(&"examples") {
        FileKind::Example
    } else if name == "build.rs" || dirs.iter().any(|c| *c == "fuzz" || *c == "xtask") {
        FileKind::Other
    } else if name == "main.rs" || dirs.contains(&"bin") {
        FileKind::Binary
    } else {
        FileKind::Library
    }
}

/// The part of the repository a file belongs to: `crates/foo` style workspaces use two
/// components, everything else the first directory.
pub(crate) fn area_of(path: &str) -> String {
    let comps: Vec<&str> = path.split('/').collect();
    const GROUPS: &[&str] = &[
        "crates",
        "packages",
        "libs",
        "components",
        "modules",
        "apps",
        "services",
    ];
    if comps.len() >= 3 && GROUPS.contains(&comps[0]) {
        format!("{}/{}", comps[0], comps[1])
    } else if comps.len() >= 2 {
        comps[0].to_string()
    } else {
        ".".to_string()
    }
}

/// State carried between lines while cleaning a Rust file.
#[derive(Debug, Default)]
pub(crate) struct Cleaner {
    block_comment: usize,
    in_string: bool,
    raw_hashes: Option<usize>,
}

impl Cleaner {
    /// The line with comments removed and the contents of string and character literals
    /// blanked out, so braces and keywords inside them are not counted.
    pub(crate) fn clean(&mut self, line: &str) -> String {
        let chars: Vec<char> = line.chars().collect();
        let mut out = String::with_capacity(line.len());
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            if self.block_comment > 0 {
                if c == '*' && next == Some('/') {
                    self.block_comment -= 1;
                    i += 2;
                } else if c == '/' && next == Some('*') {
                    self.block_comment += 1;
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if let Some(hashes) = self.raw_hashes {
                if c == '"' && chars[i + 1..].iter().take_while(|h| **h == '#').count() >= hashes {
                    out.push('"');
                    self.raw_hashes = None;
                    i += 1 + hashes;
                } else {
                    i += 1;
                }
                continue;
            }
            if self.in_string {
                if c == '\\' {
                    i += 2;
                } else if c == '"' {
                    out.push('"');
                    self.in_string = false;
                    i += 1;
                } else {
                    i += 1;
                }
                continue;
            }
            match c {
                '/' if next == Some('/') => break,
                '/' if next == Some('*') => {
                    self.block_comment = 1;
                    i += 2;
                }
                '"' => {
                    out.push('"');
                    self.in_string = true;
                    i += 1;
                }
                'r' if is_raw_start(&chars, i) => {
                    let hashes = chars[i + 1..].iter().take_while(|h| **h == '#').count();
                    out.push('"');
                    self.raw_hashes = Some(hashes);
                    i += 2 + hashes;
                }
                '\'' => {
                    // A character literal is 'x' or '\x..'; anything else is a lifetime.
                    if let Some(len) = char_literal_len(&chars, i) {
                        out.push_str("' '");
                        i += len;
                    } else {
                        out.push(c);
                        i += 1;
                    }
                }
                _ => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        out
    }

    /// Whether the next line starts inside a string or comment.
    pub(crate) fn inside_literal(&self) -> bool {
        self.in_string || self.raw_hashes.is_some() || self.block_comment > 0
    }
}

fn is_raw_start(chars: &[char], i: usize) -> bool {
    if i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_') {
        return false;
    }
    let mut j = i + 1;
    while chars.get(j) == Some(&'#') {
        j += 1;
    }
    chars.get(j) == Some(&'"')
}

fn char_literal_len(chars: &[char], i: usize) -> Option<usize> {
    match chars.get(i + 1)? {
        '\\' => {
            let end = chars[i + 2..].iter().take(10).position(|c| *c == '\'')?;
            Some(end + 3)
        }
        _ if chars.get(i + 2) == Some(&'\'') => Some(3),
        _ => None,
    }
}

/// The first string literal in `raw` at or after byte `from`, unescaped only as far as
/// needed to read its words.
pub(crate) fn literal_after(raw: &str, from: usize) -> Option<String> {
    let rest = raw.get(from..)?;
    let start = rest.find('"')?;
    let mut out = String::new();
    let mut chars = rest[start + 1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            '"' => return Some(out),
            _ => out.push(c),
        }
    }
    // An unterminated literal continues on the next line; what we have is enough.
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_and_comments_are_blanked() {
        let mut c = Cleaner::default();
        assert_eq!(
            c.clean(r#"let s = "{ } x"; // { comment"#),
            r#"let s = ""; "#
        );
        assert_eq!(
            c.clean("let c = '{'; fn f<'a>() {}"),
            "let c = ' '; fn f<'a>() {}"
        );
        assert_eq!(c.clean(r###"let r = r#"a"b{"#;"###), r#"let r = "";"#);
        assert_eq!(c.clean("/* open { "), "");
        assert!(c.inside_literal());
        assert_eq!(c.clean("still */ x {"), " x {");
    }

    #[test]
    fn kinds_and_areas_come_from_paths() {
        assert_eq!(kind_of("crates/a/src/lib.rs"), FileKind::Library);
        assert_eq!(kind_of("crates/a/tests/it.rs"), FileKind::Test);
        assert_eq!(kind_of("src/main.rs"), FileKind::Binary);
        assert_eq!(kind_of("examples/x.rs"), FileKind::Example);
        assert_eq!(area_of("crates/a/src/lib.rs"), "crates/a");
        assert_eq!(area_of("tokio/src/lib.rs"), "tokio");
        assert_eq!(area_of("lib.rs"), ".");
    }

    #[test]
    fn literal_after_reads_escaped_text() {
        let raw = r#"x.expect("bad \"value\"")"#;
        assert_eq!(literal_after(raw, 0).as_deref(), Some(r#"bad "value""#));
    }
}
