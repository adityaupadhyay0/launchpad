//! Terminal styling. Everything here is a no-op (plain text) unless the
//! stream is a terminal (or `LAUNCHPAD_COLOR=always`), so pipes and tests
//! see exactly the old output.

use std::io::IsTerminal;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Out,
    Err,
}

#[derive(Clone, Copy)]
pub enum Color {
    Lavender,
    Gold,
    Mint,
    Coral,
    Slate,
}

/// Whether styling is on for the stream.
pub fn enabled(stream: Stream) -> bool {
    match std::env::var("LAUNCHPAD_COLOR").as_deref() {
        Ok("always") => return true,
        Ok("never") => return false,
        _ => {}
    }
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    if std::env::var("TERM").as_deref() == Ok("dumb") {
        return false;
    }
    match stream {
        Stream::Out => std::io::stdout().is_terminal(),
        Stream::Err => std::io::stderr().is_terminal(),
    }
}

/// 24-bit colour when the terminal says so, inside Windows Terminal, or when colour is forced
/// with `LAUNCHPAD_COLOR=always`; `COLORTERM` set to anything else asks for the 16-colour palette.
fn truecolor() -> bool {
    match std::env::var("COLORTERM").as_deref() {
        Ok("truecolor") | Ok("24bit") => true,
        Ok(_) => false,
        Err(_) => {
            std::env::var_os("WT_SESSION").is_some()
                || std::env::var("LAUNCHPAD_COLOR").as_deref() == Ok("always")
        }
    }
}

fn ascii() -> bool {
    std::env::var("LAUNCHPAD_ASCII").as_deref() == Ok("1")
}

fn code(color: Color) -> &'static str {
    if truecolor() {
        match color {
            Color::Lavender => "\x1b[38;2;185;166;255m",
            Color::Gold => "\x1b[38;2;232;196;104m",
            Color::Mint => "\x1b[38;2;126;226;184m",
            Color::Coral => "\x1b[38;2;255;122;122m",
            Color::Slate => "\x1b[38;2;138;143;163m",
        }
    } else {
        match color {
            Color::Lavender => "\x1b[95m",
            Color::Gold => "\x1b[33m",
            Color::Mint => "\x1b[92m",
            Color::Coral => "\x1b[91m",
            Color::Slate => "\x1b[90m",
        }
    }
}

/// Colour `text` when styling is on for the stream; otherwise return it unchanged.
pub fn paint(stream: Stream, color: Color, text: &str) -> String {
    if enabled(stream) {
        format!("{}{text}\x1b[0m", code(color))
    } else {
        text.to_string()
    }
}

fn sym(uni: &'static str, plain: &'static str) -> &'static str {
    if ascii() { plain } else { uni }
}

pub fn check() -> &'static str {
    sym("✓", "+")
}
pub fn cross() -> &'static str {
    sym("✗", "x")
}
pub fn dot() -> &'static str {
    sym("●", "*")
}
pub fn ring() -> &'static str {
    sym("○", "o")
}
pub fn chevron() -> &'static str {
    sym("›", ">")
}
pub fn diamond() -> &'static str {
    sym("◆", "*")
}

pub fn term_width() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|c| c.parse().ok())
        .filter(|w| *w >= 20)
        .unwrap_or(100)
}

/// Visible width of a string, ignoring ANSI escape sequences.
pub fn visible_len(s: &str) -> usize {
    let mut n = 0;
    let mut in_esc = false;
    for c in s.chars() {
        if in_esc {
            if c.is_ascii_alphabetic() {
                in_esc = false;
            }
        } else if c == '\x1b' {
            in_esc = true;
        } else {
            n += 1;
        }
    }
    n
}

/// Pad a (possibly styled) string with spaces to a visible width.
pub fn pad(s: &str, width: usize) -> String {
    let len = visible_len(s);
    format!("{s}{}", " ".repeat(width.saturating_sub(len)))
}

/// Truncate plain text to `max` characters (never applied to styled text).
fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

/// A rounded box titled with `title`; rows are `(key, value)` with values already styled.
pub fn card(stream: Stream, title: &str, rows: &[(String, String)]) -> Vec<String> {
    let kw = rows
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    let max_inner = term_width().saturating_sub(4);
    let lines: Vec<String> = rows
        .iter()
        .map(|(k, v)| {
            let key = pad(&paint(stream, Color::Slate, k), kw);
            format!("{key}  {v}")
        })
        .collect();
    let inner = lines
        .iter()
        .map(|l| visible_len(l))
        .chain(std::iter::once(visible_len(title) + 2))
        .max()
        .unwrap_or(0)
        .min(max_inner.max(10));
    let mut out = Vec::new();
    let head = format!(" {title} ");
    let fill = (inner + 2).saturating_sub(visible_len(&head) + 1);
    out.push(format!("╭─{head}{}╮", "─".repeat(fill)));
    for l in &lines {
        let l = if visible_len(l) > inner && !enabled(stream) {
            clip(l, inner)
        } else {
            l.clone()
        };
        out.push(format!("│ {} │", pad(&l, inner)));
    }
    out.push(format!("╰{}╯", "─".repeat(inner + 2)));
    out
}
