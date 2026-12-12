//! Convention detectors for Rust. Each detector records an observation: one place in the
//! code that follows one way of doing something. Counting observations per way gives the
//! house style.

use crate::scan::{Cleaner, FileKind, kind_of, literal_after};

/// One place in the code that follows one way of doing something.
#[derive(Debug, Clone)]
pub(crate) struct Observation {
    pub dimension: &'static str,
    pub variant: &'static str,
    pub file: String,
    pub line: usize,
    pub text: String,
}

/// Macros whose first argument is a format string.
const FORMAT_MACROS: &[&str] = &[
    "format!(",
    "println!(",
    "eprintln!(",
    "print!(",
    "eprint!(",
    "write!(",
    "writeln!(",
    "panic!(",
    "format_args!(",
    "unreachable!(",
    "info!(",
    "debug!(",
    "warn!(",
    "error!(",
    "trace!(",
    "bail!(",
    "anyhow!(",
];

const LOG_MACROS: &[&str] = &[
    "info!(", "debug!(", "warn!(", "error!(", "trace!(", "event!(",
];

/// Where a message string starts: an error attribute, an expect call or an error macro.
const MESSAGE_SITES: &[&str] = &[
    "#[error(\"",
    ".expect(\"",
    "anyhow!(\"",
    "bail!(\"",
    "panic!(\"",
];

pub(crate) fn observe(path: &str, text: &str, out: &mut Vec<Observation>) {
    let kind = kind_of(path);
    let logger = if text.contains("tracing::") || text.contains("use tracing") {
        Some("tracing")
    } else if text.contains("log::") || text.contains("use log") {
        Some("log")
    } else {
        None
    };
    let mut cleaner = Cleaner::default();
    let mut depth: i64 = 0;
    let mut pending_cfg_test = false;
    let mut test_region: Option<i64> = None;
    let mut pending_test_attr = false;
    let mut struct_region: Option<i64> = None;
    let mut struct_has_dyn = false;
    let mut struct_header_line = 0;
    let mut struct_header_text = String::new();
    let mut last_was_doc = false;

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let started_in_literal = cleaner.inside_literal();
        let code = cleaner.clean(raw);
        let trimmed = code.trim();
        let raw_trim = raw.trim();
        let depth_before = depth;
        let in_test = test_region.is_some() || kind == FileKind::Test;
        let library = kind == FileKind::Library && !in_test;
        let mut push = |dimension: &'static str, variant: &'static str| {
            out.push(Observation {
                dimension,
                variant,
                file: path.to_string(),
                line: line_no,
                text: shorten(raw_trim),
            });
        };

        if started_in_literal && trimmed.is_empty() {
            for ch in code.chars() {
                depth += brace(ch);
            }
            continue;
        }

        // Test modules: #[cfg(test)] followed by `mod name {`.
        if trimmed.starts_with("#[cfg(test)]") || trimmed.starts_with("#[cfg(all(test") {
            pending_cfg_test = true;
        } else if pending_cfg_test && !trimmed.starts_with("#[") && !trimmed.is_empty() {
            if (trimmed.starts_with("mod ") || trimmed.starts_with("pub mod "))
                && trimmed.contains('{')
                && test_region.is_none()
            {
                test_region = Some(depth_before);
            }
            pending_cfg_test = false;
        }

        // Tests: where they live and how they are named.
        if is_test_attr(trimmed) {
            pending_test_attr = true;
            let variant = if kind == FileKind::Test {
                "tests-dir"
            } else {
                "inline"
            };
            if kind == FileKind::Test || kind == FileKind::Library {
                push("test-placement", variant);
            }
        } else if pending_test_attr && trimmed.contains("fn ") {
            if let Some(name) = fn_name(trimmed) {
                push(
                    "test-names",
                    if name.starts_with("test_") {
                        "prefixed"
                    } else {
                        "descriptive"
                    },
                );
            }
            pending_test_attr = false;
        }

        // Format strings: inline capture or positional arguments.
        for mac in FORMAT_MACROS {
            if find_macro(&code, mac).is_some()
                && let Some(lit) = raw.find(mac).and_then(|p| literal_after(raw, p))
            {
                if let Some(v) = placeholder_style(&lit) {
                    push("format-args", v);
                }
                break;
            }
        }

        // Error and panic messages: case and ending.
        for site in MESSAGE_SITES {
            if let Some(p) = raw.find(site)
                && !started_in_literal
                && let Some(lit) = literal_after(raw, p + site.len() - 1)
            {
                if let Some(v) = message_case(&lit) {
                    push("error-message-case", v);
                }
                if let Some(v) = message_end(&lit) {
                    push("error-message-end", v);
                }
                break;
            }
        }

        // Error types.
        if trimmed.starts_with("#[derive(") {
            let inner = trimmed.trim_start_matches("#[derive(");
            let names: Vec<&str> = inner
                .trim_end_matches(")]")
                .split(',')
                .map(str::trim)
                .collect();
            if names
                .iter()
                .any(|n| *n == "Error" || n.ends_with("::Error"))
            {
                push("error-types", "thiserror");
            } else if names.contains(&"Snafu") {
                push("error-types", "snafu");
            }
        }
        if trimmed.starts_with("impl")
            && (trimmed.contains(" std::error::Error for ")
                || trimmed.contains(" error::Error for ")
                || trimmed.contains(" Error for ")
                || trimmed.contains(" StdError for "))
            && !trimmed.contains("Display")
            && !trimmed.contains("From<")
        {
            push("error-types", "hand-written");
        }

        if library {
            // Fallible functions.
            if let Some(v) = fallible_style(trimmed) {
                push("fallible", v);
            }
            // Logging.
            if ["println!(", "eprintln!(", "print!(", "eprint!(", "dbg!("]
                .iter()
                .any(|m| find_macro(&code, m).is_some())
            {
                push("logging", "print");
            } else if code.contains("tracing::") && LOG_MACROS.iter().any(|m| code.contains(m)) {
                push("logging", "tracing");
            } else if code.contains("log::") && LOG_MACROS.iter().any(|m| code.contains(m)) {
                push("logging", "log");
            } else if let Some(l) = logger
                && LOG_MACROS.iter().any(|m| find_macro(&code, m).is_some())
            {
                push("logging", l);
            }
            // Panics.
            if code.contains(".unwrap()") {
                push("panics", "unwrap");
            }
            if code.contains(".expect(") {
                push("panics", "expect");
            }
            // Public API docs.
            if is_public_item(trimmed) {
                push(
                    "public-docs",
                    if last_was_doc {
                        "documented"
                    } else {
                        "undocumented"
                    },
                );
            }
            // Pluggable dependencies held by structs.
            if struct_region.is_none()
                && (trimmed.starts_with("pub struct ")
                    || trimmed.starts_with("struct ")
                    || trimmed.starts_with("pub(crate) struct "))
            {
                let header = trimmed.split('{').next().unwrap_or("");
                if has_bounded_generic(header) || header.contains(" where ") {
                    push("pluggable-deps", "generic");
                }
                if trimmed.ends_with('{') {
                    struct_region = Some(depth_before);
                    struct_has_dyn = false;
                    struct_header_line = line_no;
                    struct_header_text = shorten(raw_trim);
                }
            } else if struct_region.is_some()
                && !struct_has_dyn
                && ["Arc<dyn ", "Box<dyn ", "Rc<dyn "]
                    .iter()
                    .any(|t| code.contains(t))
            {
                struct_has_dyn = true;
                out.push(Observation {
                    dimension: "pluggable-deps",
                    variant: "trait-object",
                    file: path.to_string(),
                    line: struct_header_line,
                    text: struct_header_text.clone(),
                });
            }
        }

        // Async runtime, anywhere.
        if trimmed.starts_with("#[tokio::main") || trimmed.starts_with("#[tokio::test") {
            out.push(obs(path, line_no, raw_trim, "async-runtime", "tokio"));
        } else if trimmed.starts_with("#[async_std::") {
            out.push(obs(path, line_no, raw_trim, "async-runtime", "async-std"));
        }

        // Track doc comments on the raw line: attributes between a doc and its item are fine.
        if raw_trim.starts_with("///") || raw_trim.starts_with("#[doc") {
            last_was_doc = true;
        } else if !(raw_trim.starts_with("#[") || raw_trim.is_empty()) {
            last_was_doc = false;
        }

        for ch in code.chars() {
            depth += brace(ch);
        }
        if let Some(start) = test_region
            && depth <= start
            && line_no > 0
            && code.contains('}')
        {
            test_region = None;
        }
        if let Some(start) = struct_region
            && depth <= start
        {
            struct_region = None;
        }
    }
}

fn obs(path: &str, line: usize, text: &str, d: &'static str, v: &'static str) -> Observation {
    Observation {
        dimension: d,
        variant: v,
        file: path.to_string(),
        line,
        text: shorten(text),
    }
}

fn brace(c: char) -> i64 {
    match c {
        '{' => 1,
        '}' => -1,
        _ => 0,
    }
}

fn shorten(s: &str) -> String {
    if s.chars().count() > 110 {
        let cut: String = s.chars().take(107).collect();
        format!("{cut}...")
    } else {
        s.to_string()
    }
}

fn is_test_attr(t: &str) -> bool {
    t == "#[test]"
        || t.starts_with("#[tokio::test")
        || t.starts_with("#[async_std::test")
        || t.starts_with("#[rstest")
        || t.starts_with("#[test_case")
}

/// A macro call at a word boundary, so `eprintln!(` is not counted as `println!(`.
fn find_macro(code: &str, mac: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(p) = code[from..].find(mac) {
        let at = from + p;
        let before = code[..at].chars().last();
        if !before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            return Some(at);
        }
        from = at + mac.len();
    }
    None
}

fn fn_name(t: &str) -> Option<&str> {
    let after = &t[t.find("fn ")? + 3..];
    let end = after.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
    Some(&after[..end])
}

/// "inline" when a placeholder names a variable, "positional" when placeholders are empty
/// or numbered, None when the string has no placeholders.
fn placeholder_style(lit: &str) -> Option<&'static str> {
    let chars: Vec<char> = lit.chars().collect();
    let mut inline = false;
    let mut positional = false;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            if chars.get(i + 1) == Some(&'{') {
                i += 2;
                continue;
            }
            let rest: String = chars[i + 1..]
                .iter()
                .take_while(|c| **c != '}' && **c != ':')
                .collect();
            if rest.is_empty() || rest.chars().all(|c| c.is_ascii_digit()) {
                positional = true;
            } else if rest
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
                && rest.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                inline = true;
            }
        }
        i += 1;
    }
    match (inline, positional) {
        (true, false) => Some("inline"),
        (false, true) => Some("positional"),
        _ => None,
    }
}

fn message_case(lit: &str) -> Option<&'static str> {
    let first_word: String = lit.chars().take_while(|c| c.is_alphabetic()).collect();
    let first = first_word.chars().next()?;
    // Acronyms ("HTTP", "IO") and single letters say nothing about the convention.
    if first_word.chars().count() < 2 || first_word.chars().all(|c| c.is_uppercase()) {
        return None;
    }
    Some(if first.is_lowercase() {
        "lower"
    } else {
        "upper"
    })
}

fn message_end(lit: &str) -> Option<&'static str> {
    let t = lit.trim_end();
    if t.len() < 8 || t.ends_with("...") {
        return None;
    }
    Some(if t.ends_with('.') {
        "period"
    } else {
        "no-period"
    })
}

fn fallible_style(t: &str) -> Option<&'static str> {
    if !(t.starts_with("fn ")
        || t.starts_with("pub fn ")
        || t.starts_with("pub(crate) fn ")
        || t.starts_with("async fn ")
        || t.starts_with("pub async fn "))
    {
        return None;
    }
    let ret = &t[t.find("-> ")? + 3..];
    let ret = ret
        .split(" where")
        .next()
        .unwrap_or(ret)
        .trim_end_matches('{')
        .trim();
    for skip in [
        "io::Result",
        "std::io::Result",
        "fmt::Result",
        "std::fmt::Result",
    ] {
        if ret.starts_with(skip) {
            return None;
        }
    }
    if ret.starts_with("anyhow::Result") {
        return Some("anyhow");
    }
    let generics = ret
        .strip_prefix("Result<")
        .or_else(|| ret.strip_prefix("crate::Result<"))
        .or_else(|| ret.strip_prefix("super::Result<"))?;
    if generics.contains("Box<dyn") && generics.contains("Error") {
        return Some("boxed");
    }
    let mut level = 0i32;
    let mut commas = 0;
    for c in generics.chars() {
        match c {
            '<' | '(' | '[' => level += 1,
            '>' | ')' | ']' if level == 0 => break,
            '>' | ')' | ']' => level -= 1,
            ',' if level == 0 => commas += 1,
            _ => {}
        }
    }
    Some(if commas == 0 { "alias" } else { "named" })
}

fn is_public_item(t: &str) -> bool {
    [
        "pub fn ",
        "pub async fn ",
        "pub struct ",
        "pub enum ",
        "pub trait ",
        "pub type ",
    ]
    .iter()
    .any(|p| t.starts_with(p))
}

fn has_bounded_generic(header: &str) -> bool {
    let Some(open) = header.find('<') else {
        return false;
    };
    let generics = &header[open + 1..];
    // A bound looks like `T: Trait`; lifetimes alone (`'a`) do not count.
    generics
        .split(',')
        .any(|g| g.contains(':') && !g.trim_start().starts_with('\''))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_classified() {
        assert_eq!(placeholder_style("{name} is {age:>3}"), Some("inline"));
        assert_eq!(placeholder_style("{} and {0}"), Some("positional"));
        assert_eq!(placeholder_style("{{literal}}"), None);
        assert_eq!(placeholder_style("{a} and {}"), None);
    }

    #[test]
    fn fallible_returns_are_classified() {
        assert_eq!(fallible_style("pub fn a() -> Result<u8> {"), Some("alias"));
        assert_eq!(
            fallible_style("pub fn a() -> Result<Vec<u8>, MyError> {"),
            Some("named")
        );
        assert_eq!(
            fallible_style("fn a() -> anyhow::Result<()> {"),
            Some("anyhow")
        );
        assert_eq!(
            fallible_style("fn a() -> Result<(), Box<dyn std::error::Error>> {"),
            Some("boxed")
        );
        assert_eq!(fallible_style("fn fmt(&self) -> fmt::Result {"), None);
    }

    #[test]
    fn messages_are_classified() {
        assert_eq!(message_case("failed to open"), Some("lower"));
        assert_eq!(message_case("Failed to open"), Some("upper"));
        assert_eq!(message_case("HTTP failed"), None);
        assert_eq!(message_end("failed to open file."), Some("period"));
        assert_eq!(message_end("failed to open file"), Some("no-period"));
    }

    #[test]
    fn a_small_file_yields_observations() {
        let src = r#"
use tracing::info;
/// A thing.
pub struct Thing<S: Store> { store: S }
pub fn load() -> Result<u8, LoadError> {
    info!("loading {path}");
    let x = y.expect("value present");
    Ok(1)
}
#[cfg(test)]
mod tests {
    #[test]
    fn loads_things() { let a = b.unwrap(); }
}
"#;
        let mut out = Vec::new();
        observe("src/lib.rs", src, &mut out);
        let has = |d: &str, v: &str| out.iter().any(|o| o.dimension == d && o.variant == v);
        assert!(has("public-docs", "documented"));
        assert!(has("pluggable-deps", "generic"));
        assert!(has("fallible", "named"));
        assert!(has("logging", "tracing"));
        assert!(has("format-args", "inline"));
        assert!(has("panics", "expect"));
        assert!(has("test-placement", "inline"));
        assert!(has("test-names", "descriptive"));
        // The unwrap inside the test module is not library code.
        assert!(!has("panics", "unwrap"));
    }
}
