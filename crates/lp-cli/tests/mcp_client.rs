#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;

/// Launchpad calls an MCP server: here, Launchpad's own MCP server as the peer.
#[test]
fn launchpad_talks_to_mcp_servers_too() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let exe = env!("CARGO_BIN_EXE_launchpad").replace('\\', "/");
    let root = r.to_string_lossy().replace('\\', "/");
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    std::fs::write(
        r.join(".launchpad/config.toml"),
        format!("[[mcp_servers]]\nname = \"self\"\ncommand = \"{exe}\"\nargs = [\"mcp\", \"--root\", \"{root}\"]\n"),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_launchpad"))
            .args(args)
            .args(["--repo", r.to_str().unwrap()])
            .output()
            .unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr),
        )
    };
    let (ok, servers) = run(&["mcp-client", "servers"]);
    assert!(ok && servers.contains("self"), "{servers}");
    let (ok, tools) = run(&["mcp-client", "tools", "self"]);
    assert!(ok, "{tools}");
    assert!(tools.contains("workflows_list"), "{tools}");
    let (ok, called) = run(&["mcp-client", "call", "self", "workflows_list"]);
    assert!(ok, "{called}");
    assert!(called.contains("tdd"), "{called}");
    let (ok, missing) = run(&["mcp-client", "tools", "nope"]);
    assert!(
        !ok && missing.contains("next: launchpad mcp-client servers"),
        "{missing}"
    );
}
