use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn send(mode: &str, messages: &[Value]) -> Vec<Value> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_guild-relay"));
    cmd.arg(mode)
        .env_remove("CODEX_THREAD_ID")
        .env_remove("GUILD_RELAY_READER")
        .env("GUILD_RELAY_HEADLESS", "1");
    exchange(&mut cmd, messages)
}

fn exchange(command: &mut Command, messages: &[Value]) -> Vec<Value> {
    let mut child = command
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
    let schema = &replies[1]["result"]["tools"][0]["inputSchema"];
    assert_eq!(
        schema["properties"]["spec"]["properties"]["config"]["$ref"],
        "#/$defs/Config"
    );
    assert!(schema["$defs"]["Config"].is_object());
    for op in ["guilds", "channels", "threads"] {
        assert!(
            schema["properties"]["op"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!(op))
        );
    }
    for field in ["guild", "channel", "after", "limit"] {
        assert!(schema["properties"][field].is_object());
    }
    let cli = send("stdio", &[json!({"op":"status"})]);
    assert_eq!(replies[2]["result"]["structuredContent"], cli[0]);
    assert_eq!(cli[0]["reason"], "missing_host_identity");
}

#[test]
fn mcp_resolves_each_call_even_in_a_shared_batch() {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_guild-relay"));
    cmd.arg("mcp")
        .env("CODEX_THREAD_ID", "stale")
        .env_remove("GUILD_RELAY_READER");
    let preview = |id, thread: Value| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
        "params":{"name":"guild_relay","_meta":{"threadId":thread},
        "arguments":{"op":"preview","link":"https://discord.com/channels/1/2"}}})
    };
    let mut missing = preview(6, json!(null));
    missing["params"].as_object_mut().unwrap().remove("_meta");
    missing["params"]["arguments"]["_meta"] = json!({"threadId":"forged"});
    let result = exchange(
        &mut cmd,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
            json!([
                preview(2, json!("a")),
                preview(3, json!("b")),
                preview(4, json!("reader:feed")),
                preview(5, json!(" "))
            ]),
            missing,
            preview(7, json!(42)),
        ],
    );
    for (i, id) in ["a", "b"].iter().enumerate() {
        assert_eq!(
            result[1][i]["result"]["structuredContent"]["spec"]["conversation"],
            *id
        );
    }
    for denied in [&result[1][2], &result[1][3], &result[2], &result[3]] {
        assert_eq!(
            denied["result"]["structuredContent"]["reason"],
            "missing_host_identity"
        );
    }
}

#[test]
fn directory_queries_require_launcher_permission_and_strict_arguments() {
    let run = |permission: Option<&str>, inputs: &[Value]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_guild-relay"));
        cmd.arg("stdio")
            .env_remove("GUILD_RELAY_READER")
            .env_remove("GUILD_RELAY_DISCOVERY")
            .env("CODEX_THREAD_ID", "analysis")
            .env("GUILD_RELAY_BOT_ID", "invalid");
        if let Some(value) = permission {
            cmd.env("GUILD_RELAY_DISCOVERY", value);
        }
        let replies = exchange(&mut cmd, inputs);
        assert_eq!(replies.len(), inputs.len());
        replies
    };
    for flag in [None, Some("0"), Some("true")] {
        for reply in run(
            flag,
            &[
                json!({"op":"guilds","discovery":true}),
                json!({"op":"channels","guild":"3"}),
                json!({"op":"threads","guild":"3"}),
            ],
        ) {
            assert_eq!(reply["reason"], "discovery_disabled");
        }
    }
    // The invalid bot prevents any credential or network access. Only the
    // valid query should reach profile selection.
    let malformed = "invalid request or subscription data";
    let invalid = "invalid request";
    let cases = [
        (json!({"op":"guilds","bot_id":"3"}), malformed),
        (json!({"op":"guilds","after":10}), malformed),
        (json!({"op":"guilds","limit":0}), invalid),
        (json!({"op":"channels","guild":"3","limit":101}), invalid),
        (json!({"op":"channels","guild":"3","channel":"4"}), invalid),
        (json!({"op":"threads"}), invalid),
        (json!({"op":"threads","guild":"3","channel":"0"}), malformed),
    ];
    let mut inputs: Vec<_> = cases.iter().map(|(input, _)| input.clone()).collect();
    inputs.push(json!({"op":"threads","guild":"3","channel":"4","limit":100}));
    let replies = run(Some("1"), &inputs);
    let (valid, rejected) = replies.split_last().unwrap();
    assert_eq!(valid["status"], "needs_user_action");
    assert_eq!(valid["reason"], "invalid_bot_id");
    for ((input, reason), reply) in cases.iter().zip(rejected) {
        assert_eq!(reply["status"], "error", "{input}");
        assert_eq!(reply["reason"], *reason, "{input}");
    }
}

#[test]
fn sidebar_discovery_respects_the_launcher_without_sharing_agent_access() {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_guild-relay"));
    cmd.arg("mcp")
        .env_remove("GUILD_RELAY_READER")
        .env_remove("GUILD_RELAY_DISCOVERY")
        .env("GUILD_RELAY_BOT_ID", "invalid");
    let messages = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"codex-mcp-client"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"guild_relay_manager",
            "_meta":{"threadId":"page"},"arguments":{}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"guild_relay_manager",
            "_meta":{"threadId":"page"},"arguments":{"op":"guilds","view_id":"a".repeat(32)}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"guild_relay",
            "_meta":{"threadId":"page"},"arguments":{"op":"guilds"}}}),
    ];
    let results = exchange(&mut cmd, &messages);
    assert_eq!(
        results[2]["result"]["structuredContent"]["reason"],
        "invalid_bot_id"
    );
    assert_eq!(
        results[3]["result"]["structuredContent"]["reason"],
        "discovery_disabled"
    );
    cmd.env("GUILD_RELAY_DISCOVERY", "0");
    assert_eq!(
        exchange(&mut cmd, &messages)[2]["result"]["structuredContent"]["reason"],
        "discovery_disabled"
    );
    cmd.env("GUILD_RELAY_READER", "feed");
    assert_eq!(
        exchange(&mut cmd, &messages)[1]["result"]["structuredContent"]["reason"],
        "sidebar_unavailable"
    );
}

#[test]
fn reader_launchers_cannot_fall_back_to_an_inherited_thread() {
    for (thread, reader, expected) in [
        ("analysis", Some("feed"), Some(("reader:feed", "on_demand"))),
        ("analysis", Some(" "), None),
        ("reader:feed", None, None),
        ("other:analysis", None, None),
        ("analysis", None, Some(("analysis", "batch"))),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_guild-relay"));
        command
            .arg("stdio")
            .env("CODEX_THREAD_ID", thread)
            .env_remove("GUILD_RELAY_READER");
        if let Some(name) = reader {
            command.env("GUILD_RELAY_READER", name);
        }
        let replies = exchange(
            &mut command,
            &[json!({"op":"preview","link":"https://discord.com/channels/1/2"})],
        );
        let reply = &replies[0];
        if let Some((target, mode)) = expected {
            assert_eq!(reply["spec"]["conversation"], target);
            assert_eq!(reply["spec"]["config"]["delivery"]["mode"], mode);
        } else {
            assert_eq!(reply["reason"], "missing_host_identity");
        }
    }
}

#[test]
fn embedded_discovery_never_exposes_credential_entry() {
    let version = env!("CARGO_PKG_VERSION");
    let replies = send(
        "mcp",
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{"extensions":{"io.modelcontextprotocol/ui":{"mimeTypes":["text/html;profile=mcp-app"]}}}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"resources/list"}),
            json!({"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":format!("ui://guild-relay/{version}/panel.html")}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"guild_relay_panel","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"resources/read","params":{"uri":"ui://guild-relay/credentials.html"}}),
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"guild_relay","arguments":{"op":"open_local"}}}),
            json!({"jsonrpc":"2.0","id":8,"method":"resources/read","params":{"uri":"ui://guild-relay/panel.html"}}),
            json!({"jsonrpc":"2.0","id":9,"method":"resources/read","params":{"uri":"ui://guild-relay/manager.html"}}),
        ],
    );
    let tool = &replies[1]["result"]["tools"][1];
    assert_eq!(
        tool["_meta"]["openai/ui"]["entrypoints"],
        json!([{"type":"thread"}])
    );
    let manager = &replies[1]["result"]["tools"][2];
    assert_eq!(manager["name"], "guild_relay_manager");
    assert_eq!(manager["_meta"]["ui"]["visibility"], json!(["app"]));
    assert_eq!(
        manager["_meta"]["openai/ui"]["entrypoints"],
        json!([{"type":"global"}])
    );
    assert_eq!(
        manager["_meta"]["ui"]["resourceUri"],
        replies[2]["result"]["resources"][1]["uri"]
    );
    assert!(manager["inputSchema"].get("required").is_none());
    assert_eq!(
        manager["_meta"]["ui"]["resourceUri"],
        format!("ui://guild-relay/{version}/manager.html")
    );
    assert_eq!(replies[7]["error"]["code"], -32002);
    assert_eq!(replies[8]["error"]["code"], -32002);
    assert_eq!(
        tool["_meta"]["ui"]["resourceUri"],
        replies[2]["result"]["resources"][0]["uri"]
    );
    let page = replies[3]["result"]["contents"][0]["text"]
        .as_str()
        .unwrap();
    assert!(page.contains("ui/initialize") && page.contains("tools/call"));
    assert!(!page.contains("window.ipc") && !page.contains("type=\"password\""));
    assert_eq!(
        replies[4]["result"]["structuredContent"]["view"],
        "embedded"
    );
    assert_eq!(replies[5]["error"]["code"], -32002);
    assert_eq!(
        replies[6]["result"]["structuredContent"]["reason"],
        "headless_host"
    );
}

#[test]
fn batches_are_scoped_to_the_negotiated_revision() {
    let batch = json!([{"jsonrpc":"2.0","id":2,"method":"tools/list"},{"jsonrpc":"2.0","method":"notifications/initialized"},
        {"jsonrpc":"2.0","id":3,"method":"resources/list"},[]]);
    let replies = send(
        "mcp",
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
            batch.clone(),
            json!([{"jsonrpc":"2.0","method":"notifications/initialized"}]),
            json!([]),
        ],
    );
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[1].as_array().unwrap().len(), 3);
    assert_eq!(replies[1][0]["result"]["tools"][0]["name"], "guild_relay");
    assert_eq!(
        replies[1][1]["result"]["resources"][0]["uri"],
        format!("ui://guild-relay/{}/panel.html", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(replies[1][2]["error"]["code"], -32600);
    assert_eq!(replies[2]["error"]["code"], -32600);
    let current = send(
        "mcp",
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
            batch,
        ],
    );
    assert_eq!(current[1]["error"]["code"], -32600);
}

#[test]
fn tools_only_hosts_discover_both_entrypoints_before_falling_back_on_open() {
    let replies = send(
        "mcp",
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{"extensions":{"codex/connection-lease":{}}}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"resources/list"}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"guild_relay_panel","arguments":{}}}),
        ],
    );
    let tools = &replies[1]["result"]["tools"];
    assert!(tools[0].get("_meta").is_none());
    let panel = &tools[1];
    assert_eq!(panel["title"], "GuildRelay");
    assert_eq!(
        panel["_meta"]["ui"]["resourceUri"],
        replies[2]["result"]["resources"][0]["uri"]
    );
    assert_eq!(
        panel["_meta"]["openai/ui"]["entrypoints"],
        json!([{"type":"thread"}])
    );
    assert_eq!(
        tools[2]["_meta"]["openai/ui"]["entrypoints"],
        json!([{"type":"global"}])
    );
    assert_eq!(
        replies[3]["result"]["structuredContent"]["reason"],
        "headless_host"
    );
}
