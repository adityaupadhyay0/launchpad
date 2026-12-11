//! `launchpad connect`: put Launchpad's MCP server into an agent's configuration (WI-086).
//! Only files inside the repository are ever written; configurations that live in the home
//! directory are printed for the user to add.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Map, Value, json};

/// The agents `connect` knows how to configure.
pub const TOOLS: [&str; 6] = [
    "claude-code",
    "antigravity",
    "opencode",
    "cursor",
    "codex",
    "vscode",
];

/// What to tell the agent once it is connected.
pub const PROMPT: &str = "Use the launchpad MCP tools: call work.begin, edit files in the returned workdir, call work.check after each stage until done.";

/// Where a tool keeps its MCP servers.
enum Target {
    /// A JSON file in the repository: path relative to the repo, the section holding servers,
    /// and the shape of the entry.
    Repo {
        file: &'static str,
        section: &'static str,
        shape: Shape,
    },
    /// A file in the home directory, which `connect` never writes.
    Home { file: &'static str, toml: bool },
}

#[derive(Clone, Copy)]
enum Shape {
    /// `{"command": exe, "args": [...]}`.
    CommandArgs,
    /// VS Code: `{"type": "stdio", "command": exe, "args": [...]}`.
    Stdio,
    /// OpenCode: `{"type": "local", "command": [exe, ...args], "enabled": true}`.
    Local,
}

fn target(tool: &str) -> Target {
    match tool {
        "claude-code" => Target::Repo {
            file: ".mcp.json",
            section: "mcpServers",
            shape: Shape::CommandArgs,
        },
        "cursor" => Target::Repo {
            file: ".cursor/mcp.json",
            section: "mcpServers",
            shape: Shape::CommandArgs,
        },
        "vscode" => Target::Repo {
            file: ".vscode/mcp.json",
            section: "servers",
            shape: Shape::Stdio,
        },
        "opencode" => Target::Repo {
            file: "opencode.json",
            section: "mcp",
            shape: Shape::Local,
        },
        "codex" => Target::Home {
            file: "~/.codex/config.toml",
            toml: true,
        },
        _ => Target::Home {
            file: "~/.gemini/antigravity/mcp_config.json",
            toml: false,
        },
    }
}

fn entry(shape: Shape, exe: &str, args: &[String]) -> Value {
    match shape {
        Shape::CommandArgs => json!({"command": exe, "args": args}),
        Shape::Stdio => json!({"type": "stdio", "command": exe, "args": args}),
        Shape::Local => {
            let mut command = vec![exe.to_string()];
            command.extend(args.iter().cloned());
            json!({"type": "local", "command": command, "enabled": true})
        }
    }
}

fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Merge the launchpad entry into `existing` (the file's text, if any). Errors when the file
/// is not a JSON object or its section is not an object, so nothing the user wrote is lost.
fn merged(
    existing: Option<&str>,
    section: &str,
    value: Value,
    file: &Path,
) -> Result<String, String> {
    let mut root: Map<String, Value> = match existing {
        None => Map::new(),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(m)) => m,
            Ok(_) => {
                return Err(format!(
                    "{} is not a JSON object; fix it or add the entry by hand (nothing was changed)",
                    file.display()
                ));
            }
            Err(e) => {
                return Err(format!(
                    "{} is not valid JSON ({e}); fix it or add the entry by hand (nothing was changed)",
                    file.display()
                ));
            }
        },
    };
    let servers = root
        .entry(section.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers) = servers.as_object_mut() else {
        return Err(format!(
            "{}: \"{section}\" is not an object; fix it or add the entry by hand (nothing was changed)",
            file.display()
        ));
    };
    servers.insert("launchpad".to_string(), value);
    let mut text = serde_json::to_string_pretty(&Value::Object(root)).map_err(|e| e.to_string())?;
    text.push('\n');
    Ok(text)
}

/// Run `launchpad connect <tool> [--write]` for the repository at `repo`.
pub fn run(tool: &str, repo: &Path, write: bool) -> Result<ExitCode, String> {
    let repo: PathBuf = std::path::absolute(repo).map_err(|e| e.to_string())?;
    if !repo.is_dir() {
        return Err(format!("{} is not a directory", repo.display()));
    }
    let exe = std::env::current_exe()
        .map_err(|e| format!("cannot find the launchpad executable: {e}"))?
        .to_string_lossy()
        .into_owned();
    let args = vec![
        "mcp".to_string(),
        "--root".to_string(),
        repo.to_string_lossy().into_owned(),
        "--allow-side-effects".to_string(),
    ];

    let mut out = String::new();
    match target(tool) {
        Target::Repo {
            file,
            section,
            shape,
        } => {
            let value = entry(shape, &exe, &args);
            let path = repo.join(file);
            if tool == "claude-code" {
                out.push_str(&format!(
                    "Run:\n  claude mcp add launchpad -- {exe} {}\n\nor put this in {file} (in the repository, shared with the team):\n",
                    args.join(" ")
                ));
            } else {
                out.push_str(&format!("Put this in {file} (in the repository):\n"));
            }
            let mut snippet = Map::new();
            snippet.insert(section.to_string(), json!({ "launchpad": value.clone() }));
            out.push_str(
                &serde_json::to_string_pretty(&Value::Object(snippet))
                    .map_err(|e| e.to_string())?,
            );
            out.push('\n');
            if write {
                let existing = match std::fs::read_to_string(&path) {
                    Ok(t) => Some(t),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
                };
                let text = merged(existing.as_deref(), section, value, &path)?;
                if existing.as_deref() != Some(text.as_str()) {
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    std::fs::write(&path, text)
                        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                    out.push_str(&format!("\nWrote {}.\n", path.display()));
                } else {
                    out.push_str(&format!("\n{} already has this entry.\n", path.display()));
                }
            }
        }
        Target::Home { file, toml } => {
            out.push_str(&format!(
                "This agent reads its MCP servers from {file}, outside the repository, so Launchpad does not write it. Add this:\n"
            ));
            if toml {
                let list: Vec<String> = args.iter().map(|a| toml_string(a)).collect();
                out.push_str(&format!(
                    "[mcp_servers.launchpad]\ncommand = {}\nargs = [{}]\n",
                    toml_string(&exe),
                    list.join(", ")
                ));
            } else {
                let snippet =
                    json!({"mcpServers": {"launchpad": entry(Shape::CommandArgs, &exe, &args)}});
                out.push_str(&serde_json::to_string_pretty(&snippet).map_err(|e| e.to_string())?);
                out.push('\n');
            }
            if write {
                out.push_str(
                    "\n(--write changes files in the repository only; nothing was written.)\n",
                );
            }
        }
    }
    out.push_str(&format!(
        "\nThen tell the agent:\n  {PROMPT}\nApproval stays with people: an agent can never approve its own stage (launchpad approve).\n"
    ));
    print!("{out}");
    Ok(ExitCode::SUCCESS)
}
