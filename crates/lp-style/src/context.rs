//! The house style in the files agents read: a marked section in AGENTS.md (and CLAUDE.md
//! when the repository has one), written from the confirmed rules.
//!
//! These are the team's files. Launchpad only writes between its markers, and the start
//! marker carries a fingerprint of what Launchpad wrote. When someone edits inside the
//! section by hand, the fingerprint no longer matches: Launchpad keeps their edit, says so,
//! and only replaces it when asked (`force`).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::confirmed::Conventions;

const START_PREFIX: &str = "<!-- launchpad:house-style:start";
pub const END: &str = "<!-- launchpad:house-style:end -->";

/// Folders whose `<skill>/SKILL.md` files get the section when they already exist.
pub const SKILL_DIRS: &[&str] = &[".claude/skills", ".agents/skills", "skills"];

/// The context files Launchpad maintains: AGENTS.md always, CLAUDE.md if it exists, and every
/// skill file that already exists. Launchpad never creates a skill.
pub fn targets(root: &Path) -> Vec<String> {
    let mut t = vec!["AGENTS.md".to_string()];
    if root.join("CLAUDE.md").exists() {
        t.push("CLAUDE.md".to_string());
    }
    for dir in SKILL_DIRS {
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        let mut found: Vec<String> = entries
            .flatten()
            .filter(|e| e.path().join("SKILL.md").is_file())
            .map(|e| format!("{dir}/{}/SKILL.md", e.file_name().to_string_lossy()))
            .collect();
        found.sort();
        t.extend(found);
    }
    t
}

/// Lines someone wrote by hand inside a section, which the confirmed rules do not produce.
/// Each comes with the correction it states, when it names code to avoid, so it can become a
/// checked rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandLine {
    pub file: String,
    pub line: String,
    /// (avoid, prefer) when the line names code to avoid.
    pub correction: Option<(String, Option<String>)>,
}

pub fn hand_lines(root: &Path, conv: &Conventions) -> Vec<HandLine> {
    let generated = body(conv);
    let mut out = Vec::new();
    for f in targets(root) {
        let Ok(text) = std::fs::read_to_string(root.join(&f)) else {
            continue;
        };
        let Some((_, _, fp, b)) = find(&text) else {
            continue;
        };
        if fingerprint(&b) == fp {
            continue;
        }
        for l in b.lines() {
            let t = l.trim();
            if t.is_empty() || t.starts_with('#') || generated.lines().any(|g| g.trim() == t) {
                continue;
            }
            out.push(HandLine {
                file: f.clone(),
                line: t.trim_start_matches("- ").to_string(),
                correction: crate::reviews::correction_in(t),
            });
        }
    }
    out
}

/// What happened to one context file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The section matches the confirmed rules.
    Current,
    /// Launchpad wrote it, and the rules have changed since.
    Stale,
    /// Someone edited inside the section; their text is kept.
    EditedByHand,
    /// The file has no section.
    Absent,
}

fn body(conv: &Conventions) -> String {
    let mut s = String::from("## House style\n\n");
    s.push_str(
        "Written by Launchpad from the conventions this team confirmed in \
         `.launchpad/conventions.toml`. Edit freely: a hand edit here is kept, not overwritten.\n\n",
    );
    let rules: Vec<_> = conv.confirmed().collect();
    if rules.is_empty() && conv.confirmed_custom().next().is_none() {
        s.push_str("No conventions confirmed yet. Run `launchpad conventions`.\n");
    }
    for r in rules {
        s.push_str(&format!("- {}.", r.statement));
        if let Some(e) = &r.example {
            s.push_str(&format!(" See `{e}`."));
        }
        if !r.except_areas.is_empty() {
            s.push_str(&format!(" Not in: {}.", r.except_areas.join(", ")));
        }
        s.push('\n');
    }
    for r in conv.confirmed_custom() {
        s.push_str(&format!("- {}.\n", r.message.trim_end_matches('.')));
    }
    s.push_str("\nBefore finishing a change, run `launchpad conventions --check`.\n");
    s
}

/// FNV-1a over the section body, as 16 hex digits.
fn fingerprint(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The generated section, markers included.
pub fn section(conv: &Conventions) -> String {
    let b = body(conv);
    format!("{START_PREFIX} {} -->\n{b}{END}\n", fingerprint(&b))
}

/// Where the section sits in `text`: start, end (past the end marker and its newline), the
/// fingerprint in the marker and the body between the markers.
fn find(text: &str) -> Option<(usize, usize, String, String)> {
    let a = text.find(START_PREFIX)?;
    let marker_end = a + text[a..].find("-->")? + 3;
    let fp = text[a + START_PREFIX.len()..marker_end - 3]
        .trim()
        .to_string();
    let body_start = if text[marker_end..].starts_with('\n') {
        marker_end + 1
    } else {
        marker_end
    };
    let b = body_start + text[body_start..].find(END)?;
    let mut end = b + END.len();
    if text[end..].starts_with('\n') {
        end += 1;
    }
    Some((a, end, fp, text[body_start..b].to_string()))
}

/// The state of one file's section against the confirmed rules.
pub fn state_of(text: &str, conv: &Conventions) -> State {
    match find(text) {
        None => State::Absent,
        Some((_, _, fp, b)) if fingerprint(&b) != fp => State::EditedByHand,
        Some((_, _, _, b)) if b == body(conv) => State::Current,
        Some(_) => State::Stale,
    }
}

/// The file's text with the section written, or None when a hand edit would be lost and
/// `force` is not set.
pub fn render_into(existing: &str, conv: &Conventions, force: bool) -> Option<String> {
    let new = section(conv);
    if let Some((a, end, _, _)) = find(existing) {
        if state_of(existing, conv) == State::EditedByHand && !force {
            return None;
        }
        return Some(format!("{}{}{}", &existing[..a], new, &existing[end..]));
    }
    if existing.is_empty() {
        return Some(new);
    }
    let sep = if existing.ends_with("\n\n") {
        ""
    } else if existing.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    Some(format!("{existing}{sep}{new}"))
}

/// What `write` did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Written {
    pub written: Vec<String>,
    /// Files whose section was edited by hand and therefore left alone.
    pub kept: Vec<String>,
}

/// Write the section into every target, keeping hand edits unless `force`.
pub fn write(root: &Path, conv: &Conventions, force: bool) -> std::io::Result<Written> {
    let mut out = Written::default();
    for f in targets(root) {
        let path = root.join(&f);
        let existing = std::fs::read_to_string(&path).unwrap_or_default();
        match render_into(&existing, conv, force) {
            Some(next) if next != existing => {
                std::fs::write(&path, next)?;
                out.written.push(f);
            }
            Some(_) => {}
            None => out.kept.push(f),
        }
    }
    Ok(out)
}

/// Each context file that has a section, with its state.
pub fn states(root: &Path, conv: &Conventions) -> Vec<(String, State)> {
    targets(root)
        .into_iter()
        .filter_map(|f| {
            let text = std::fs::read_to_string(root.join(&f)).ok()?;
            match state_of(&text, conv) {
                State::Absent => None,
                s => Some((f, s)),
            }
        })
        .collect()
}

/// Files whose Launchpad-written section no longer matches the confirmed rules. Sections
/// edited by hand are not stale: they are the team's words.
pub fn stale(root: &Path, conv: &Conventions) -> Vec<String> {
    states(root, conv)
        .into_iter()
        .filter(|(_, s)| *s == State::Stale)
        .map(|(f, _)| f)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confirmed::{Rule, Status};

    fn conv(statement: &str) -> Conventions {
        Conventions {
            rules: vec![Rule {
                id: "rust.public-docs".into(),
                way: "documented".into(),
                statement: statement.into(),
                status: Status::Confirmed,
                share: 0.9,
                except_areas: vec![],
                example: None,
            }],
            custom: vec![],
        }
    }

    #[test]
    fn text_outside_the_section_is_never_touched() {
        let mine = "# Our agents\n\nAlways run the linter.\n";
        let once = render_into(mine, &conv("Public items have doc comments"), false).unwrap();
        assert!(once.starts_with(mine));
        let again = render_into(&once, &conv("Public items are documented"), false).unwrap();
        assert!(again.starts_with(mine));
        assert!(again.contains("Public items are documented"));
        assert!(!again.contains("have doc comments"));
    }

    #[test]
    fn a_hand_edit_is_kept_and_not_called_stale() {
        let c = conv("Public items have doc comments");
        let text = render_into("", &c, false).unwrap();
        assert_eq!(state_of(&text, &c), State::Current);
        let edited = text.replace("have doc comments.", "have doc comments, with an example.");
        assert_eq!(state_of(&edited, &c), State::EditedByHand);
        assert!(render_into(&edited, &conv("Other"), false).is_none());
        assert!(render_into(&edited, &conv("Other"), true).is_some());
        let changed = conv("Public items are documented");
        assert_eq!(state_of(&text, &changed), State::Stale);
    }
}
