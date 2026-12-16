//! The Codex desktop bridge lives only for a discovery or delivery attempt.
use crate::{delivery::Failure, hosts};
use serde_json::{Value, json};
use std::{
    env,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

fn desktop_tools() -> Option<(PathBuf, PathBuf)> {
    // The launcher supplies the connection. Never discover pipes or execute a
    // project-local Node installation when running from an untrusted checkout.
    if env::var_os("CODEX_APP_TOOLS_PIPE_PATH")?.is_empty() {
        return None;
    }
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let home = absolute(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let root = absolute("CODEX_HOME")
        .or_else(|| Some(home.as_ref()?.join(".codex")))?
        .join("plugins/cache/openai-bundled/codex-app-tools");
    let script = root
        .read_dir()
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let version = entry
                .file_name()
                .to_str()?
                .split('.')
                .map(str::parse::<u64>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            let path = entry.path().join("server.mjs");
            path.is_file().then_some((version, path))
        })
        .max_by_key(|(version, _)| version.clone())?
        .1;
    let bin = if cfg!(windows) {
        "bin/node.exe"
    } else {
        "bin/node"
    };
    let node = [
        absolute("CODEX_MCP_NODE_PATH"),
        absolute("CODEX_BROWSER_USE_NODE_PATH"),
        absolute("CODEX_ELECTRON_RESOURCES_PATH").map(|p| p.join("cua_node").join(bin)),
        home.map(|p| {
            p.join(".cache/codex-runtimes/codex-primary-runtime/dependencies/node")
                .join(bin)
        }),
    ]
    .into_iter()
    .flatten()
    .find(|p| p.is_file())?;
    Some((node, script))
}

pub(super) struct Bridge {
    child: Child,
    outgoing: mpsc::SyncSender<Value>,
    incoming: mpsc::Receiver<Value>,
    id: u32,
    pub(super) caller: String,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        // Only the tool bridge belongs to this delivery, never the desktop app.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Bridge {
    pub(super) fn connect(caller: Option<&str>) -> Result<Self, Failure> {
        let caller = caller
            .map(str::to_owned)
            .or_else(hosts::current_target)
            .filter(|id| hosts::Host::resolve(id) == Ok(hosts::Host::Codex))
            .ok_or(Failure::Unavailable)?;
        let (node, script) = desktop_tools().ok_or(Failure::Unavailable)?;
        let mut command = Command::new(node);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .arg(&script)
            .current_dir(script.parent().ok_or(Failure::Unavailable)?)
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Failure::Unavailable)?;
        let stdout = child.stdout.take().ok_or(Failure::Unavailable)?;
        let mut stdin = child.stdin.take().ok_or(Failure::Unavailable)?;
        // A stalled bridge must not block the owner on a large pipe write.
        let (outgoing, requests) = mpsc::sync_channel(2);
        std::thread::spawn(move || {
            for packet in requests {
                if writeln!(stdin, "{packet}")
                    .and_then(|_| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        let (tx, incoming) = mpsc::sync_channel(4);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(value) = serde_json::from_str(&line)
                    && tx.send(value).is_err()
                {
                    break;
                }
            }
        });
        let mut client = Self {
            child,
            outgoing,
            incoming,
            id: 0,
            caller,
        };
        client.call(
            "initialize",
            json!({"protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"GuildRelay","version":env!("CARGO_PKG_VERSION")}}),
        )?;
        client
            .outgoing
            .try_send(json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}))
            .map_err(|_| Failure::Unavailable)?;
        Ok(client)
    }
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        self.id += 1;
        self.outgoing
            .try_send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))
            .map_err(|_| Failure::Unavailable)?;
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let timeout = deadline
                .checked_duration_since(Instant::now())
                .ok_or(Failure::Unavailable)?;
            let packet = self
                .incoming
                .recv_timeout(timeout)
                .map_err(|_| Failure::Unavailable)?;
            if packet["id"] == self.id && packet.get("method").is_none() {
                if packet.get("error").is_some() {
                    return Err(Failure::Rejected);
                }
                return Ok(packet["result"].clone());
            }
        }
    }

    pub(super) fn tool(&mut self, name: &str, args: Value) -> Result<Value, Failure> {
        let result = self.call(
            "tools/call",
            json!({"name":name,"arguments":args,"_meta":{"threadId":self.caller}}),
        )?;
        if result["isError"] == true {
            return Err(Failure::Rejected);
        }
        if result["structuredContent"].is_object() {
            return Ok(result["structuredContent"].clone());
        }
        serde_json::from_str(
            result["content"][0]["text"]
                .as_str()
                .ok_or(Failure::Unavailable)?,
        )
        .map_err(|_| Failure::Unavailable)
    }
}
