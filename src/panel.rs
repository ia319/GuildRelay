//! MCP Apps discovery and explicit fallback to the local executable.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

// Hosts cache HTML by resource URI and can mount it before resources/read
// finishes. Keep both entrypoints paired with their packaged command schema.
const URI: &str = concat!(
    "ui://guild-relay/",
    env!("CARGO_PKG_VERSION"),
    "/panel.html"
);
pub(crate) const MANAGER: &str = concat!(
    "ui://guild-relay/",
    env!("CARGO_PKG_VERSION"),
    "/manager.html"
);
const MIME: &str = "text/html;profile=mcp-app";

pub(crate) fn tool() -> Value {
    let icon = STANDARD.encode(include_bytes!("../assets/guild-relay.svg"));
    json!({
        "name":"guild_relay_panel",
        "title":"GuildRelay",
        "icons":[{"src":format!("data:image/svg+xml;base64,{icon}"),"mimeType":"image/svg+xml"}],
        "description":"Open GuildRelay only when the user requests its panel. On a tools-only desktop host this opens a local window. Never start a subscription.",
        "inputSchema":{"type":"object","additionalProperties":false,"properties":{}},
        "_meta":{"ui":{"resourceUri":URI}}
    })
}

pub(crate) fn resources() -> Value {
    json!({"resources":[{"uri":URI,"name":"GuildRelay","mimeType":MIME},
        {"uri":MANAGER,"name":"GuildRelay subscriptions","mimeType":MIME}]})
}

pub(crate) fn read(uri: &Value) -> Option<Value> {
    if uri != URI && uri != MANAGER {
        return None;
    }
    let html = include_str!("../ui/index.html")
        .replace("<!-- brand -->", include_str!("../assets/guild-relay.svg"))
        .replace("/* styles */", include_str!("../ui/styles.css"))
        .replace("/* bridge */", include_str!("../ui/bridges/mcp-apps.js"))
        .replace("__GUILD_RELAY_VERSION__", env!("CARGO_PKG_VERSION"))
        .replace(
            "__GUILD_RELAY_VIEW__",
            if uri == MANAGER { "global" } else { "thread" },
        )
        .replace("/* conditions */", include_str!("../ui/conditions.js"))
        .replace("/* review */", include_str!("../ui/review.js"))
        .replace("/* editor */", include_str!("../ui/editor.js"))
        .replace("/* app */", include_str!("../ui/app.js"));
    Some(json!({"contents":[{"uri":uri,"mimeType":MIME,"text":html}]}))
}

#[derive(Default)]
pub(crate) struct Panel {
    embedded: bool,
    #[cfg(all(
        any(windows, target_os = "macos", target_os = "linux"),
        feature = "desktop"
    ))]
    child: Option<std::process::Child>,
}

impl Panel {
    pub(crate) fn initialize(&mut self, params: &Value) {
        self.embedded =
            params["capabilities"]["extensions"]["io.modelcontextprotocol/ui"]["mimeTypes"]
                .as_array()
                .is_some_and(|types| types.iter().any(|t| t == MIME));
    }

    pub(crate) fn open(&mut self, local: bool, _target: Option<&str>) -> Value {
        if self.embedded && !local {
            return json!({"status":"ok","view":"embedded","schema_version":"1.0"});
        }
        let headless = (cfg!(target_os = "linux")
            && std::env::var_os("DISPLAY").is_none()
            && std::env::var_os("WAYLAND_DISPLAY").is_none())
            || ["GUILD_RELAY_HEADLESS", "SSH_CONNECTION", "SSH_CLIENT"]
                .iter()
                .any(|key| std::env::var_os(key).is_some())
            || std::env::var("SESSIONNAME").is_ok_and(|s| s.eq_ignore_ascii_case("services"));
        #[cfg(all(
            any(windows, target_os = "macos", target_os = "linux"),
            feature = "desktop"
        ))]
        if !headless && let Ok(state) = self.launch(_target) {
            return json!({"status":"ok","view":"local","window":state,"schema_version":"1.0"});
        }
        json!({"status":"needs_user_action","schema_version":"1.0",
            "reason":if headless {"headless_host"}else{"desktop_unavailable"},
            "next_action":"Open guild-relay panel on a local desktop or use the CLI."})
    }

    #[cfg(all(
        any(windows, target_os = "macos", target_os = "linux"),
        feature = "desktop"
    ))]
    fn launch(&mut self, caller: Option<&str>) -> std::io::Result<&'static str> {
        use std::process::{Command, Stdio};
        let existing = self
            .child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if !existing {
            let mut command = Command::new(std::env::current_exe()?);
            crate::hosts::configure_child(&mut command, caller);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x08000000);
            }
            let mut child = command
                .args(["panel", "--notify-ready"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let mut stdout = child.stdout.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            std::thread::spawn(move || {
                use std::io::Read;
                let mut ready = [0; 5];
                let _ = tx.send(stdout.read_exact(&mut ready).is_ok() && &ready == b"ready");
            });
            if rx.recv_timeout(std::time::Duration::from_secs(8)) != Ok(true) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::ErrorKind::NotConnected.into());
            }
            self.child = Some(child);
        }
        Ok(if existing { "already_open" } else { "opened" })
    }
}
