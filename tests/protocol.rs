use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn send(mode: &str, messages: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_guild-relay"))
        .arg(mode)
        .env_remove("CODEX_THREAD_ID")
        .env_remove("GUILD_RELAY_READER")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    for m in messages {
        writeln!(child.stdin.as_mut().unwrap(), "{m}").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn mcp_handshake_is_quiet_and_identity_cannot_be_forged() {
    let replies = send(
        "mcp",
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"guild_relay","arguments":{"op":"status"}}}),
        ],
    );
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(replies[1]["result"]["tools"][0]["name"], "guild_relay");
    let cli = send("stdio", &[json!({"op":"status"})]);
    assert_eq!(replies[2]["result"]["structuredContent"], cli[0]);
    assert_eq!(cli[0]["reason"], "missing_host_identity");
}
