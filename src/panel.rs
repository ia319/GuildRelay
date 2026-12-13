//! MCP Apps discovery and explicit fallback to the local executable.
use serde_json::{Value, json};

const URI: &str = "ui://guild-relay/panel.html";
const MIME: &str = "text/html;profile=mcp-app";

pub(crate) fn resource() -> Value {
    json!({"uri":URI,"name":"GuildRelay","mimeType":MIME})
}

pub(crate) fn read(uri: &Value) -> Option<Value> {
    if uri != URI {
        return None;
    }
    let html = include_str!("../ui/index.html")
        .replace("/* styles */", include_str!("../ui/styles.css"))
        .replace("/* bridge */", include_str!("../ui/bridges/mcp-apps.js"))
        .replace("/* editor */", "")
        .replace("/* app */", include_str!("../ui/app.js"));
    Some(json!({"contents":[{"uri":URI,"mimeType":MIME,"text":html}]}))
}

#[derive(Default)]
pub(crate) struct Panel {
    embedded: bool,
    #[cfg(all(windows, feature = "desktop"))]
    child: Option<std::process::Child>,
}

impl Panel {
    pub(crate) fn initialize(&mut self, params: &Value) {
        self.embedded =
            params["capabilities"]["extensions"]["io.modelcontextprotocol/ui"]["mimeTypes"]
                .as_array()
                .is_some_and(|types| types.iter().any(|t| t == MIME));
    }

    pub(crate) fn tool(&self) -> Value {
        let mut tool = json!({
            "name":"guild_relay_panel",
            "description":"Open GuildRelay only when the user requests its panel. On a tools-only Windows host this opens a local window. Never start a subscription.",
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{}}
        });
        if self.embedded {
            tool["_meta"] = json!({"ui":{"resourceUri":URI},"openai/ui":{"entrypoints":[{"type":"global"},{"type":"thread"}]}});
        }
        tool
    }

    pub(crate) fn open(&mut self, local: bool) -> Value {
        if self.embedded && !local {
            return json!({"status":"ok","view":"embedded","schema_version":"1.0"});
        }
        let headless = ["GUILD_RELAY_HEADLESS", "SSH_CONNECTION", "SSH_CLIENT"]
            .iter()
            .any(|key| std::env::var_os(key).is_some())
            || std::env::var("SESSIONNAME").is_ok_and(|s| s.eq_ignore_ascii_case("services"));
        #[cfg(all(windows, feature = "desktop"))]
        if !headless && let Ok(state) = self.launch() {
            return json!({"status":"ok","view":"local","window":state,"schema_version":"1.0"});
        }
        json!({"status":"needs_user_action","schema_version":"1.0",
            "reason":if headless {"headless_host"}else{"desktop_unavailable"},
            "next_action":"Open guild-relay panel on a Windows desktop with WebView2 or use the CLI."})
    }

    #[cfg(all(windows, feature = "desktop"))]
    fn launch(&mut self) -> std::io::Result<&'static str> {
        use std::{
            os::windows::process::CommandExt,
            process::{Command, Stdio},
        };
        if let Some(child) = &mut self.child
            && child.try_wait()?.is_none()
        {
            return Ok("already_open");
        }
        let mut child = Command::new(std::env::current_exe()?)
            .arg("panel")
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        std::thread::sleep(std::time::Duration::from_millis(200));
        if child.try_wait()?.is_some() {
            return Err(std::io::ErrorKind::NotConnected.into());
        }
        self.child = Some(child);
        Ok("opening")
    }
}
