//! MCP Apps discovery and explicit fallback to the local executable.
use crate::{
    access,
    relay::{Error, Result, Spec},
    runtime::Runtime,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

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
        .replace("<!-- brand -->", include_str!("../assets/guild-relay.svg"))
        .replace("/* styles */", include_str!("../ui/styles.css"))
        .replace("/* bridge */", include_str!("../ui/bridges/mcp-apps.js"))
        .replace("/* editor */", "")
        .replace("/* app */", include_str!("../ui/app.js"));
    Some(json!({"contents":[{"uri":URI,"mimeType":MIME,"text":html}]}))
}

struct Approval {
    id: String,
    target: String,
    spec: Option<Spec>,
    expires: Instant,
    outcome: Option<Value>,
}

impl Approval {
    fn expire(&mut self) {
        if self.outcome.is_none() && Instant::now() >= self.expires {
            self.outcome = Some(json!({"status":"expired"}));
        }
    }

    fn decide(&mut self, response: &Value, runtime: &mut Option<Runtime>) -> Result<()> {
        self.expire();
        if response["request_id"] != self.id || self.outcome.is_some() {
            return Ok(());
        }
        // Consume first. A second click, pipe replay or failed write cannot retry a grant.
        self.outcome = Some(json!({"status":"cancelled"}));
        if response["approved"] != true {
            return Ok(());
        }
        if runtime.is_none() {
            *runtime = Some(Runtime::open(access::Account::saved()?, false)?);
        }
        let r = runtime.as_mut().ok_or(Error::Denied)?;
        if !r.current_credentials()?
            || response["bot"] != r.account.bot.to_string()
            || response["user"] != r.account.user.to_string()
        {
            return Err(Error::Denied);
        }
        let saved = r.grant(self.spec.as_ref().ok_or(Error::Denied)?.clone())?;
        self.outcome = Some(json!({"status":"approved","id":saved.id,"version":saved.version}));
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Panel {
    embedded: bool,
    approval: Option<Approval>,
    responses: Option<std::sync::mpsc::Receiver<Value>>,
    #[cfg(all(
        any(windows, target_os = "macos", target_os = "linux"),
        feature = "desktop"
    ))]
    child: Option<std::process::Child>,
}

impl Panel {
    pub(crate) fn propose(&mut self, spec: Spec) -> Result<String> {
        spec.validate()?;
        if serde_json::to_vec(&spec)?.len() > 65536 {
            return Err(Error::Invalid);
        }
        if let Some(old) = &mut self.approval {
            old.expire();
            if old.outcome.is_none() {
                if old.spec.as_ref() == Some(&spec) {
                    return Ok(old.id.clone());
                }
                return Err(Error::Conflict);
            }
        }
        let id = format!(
            "{:032x}",
            u128::from_le_bytes(access::random_key()?[..16].try_into().unwrap())
        );
        self.approval = Some(Approval {
            id: id.clone(),
            target: spec.conversation.clone(),
            spec: Some(spec),
            expires: Instant::now() + Duration::from_secs(600),
            outcome: None,
        });
        Ok(id)
    }

    pub(crate) fn outcome(
        &mut self,
        id: &Value,
        target: Option<&str>,
        cancel: bool,
    ) -> Result<Value> {
        let approval = self
            .approval
            .as_mut()
            .filter(|a| id == a.id.as_str() && Some(a.target.as_str()) == target)
            .ok_or(Error::Denied)?;
        approval.expire();
        if cancel && approval.outcome.is_none() {
            approval.outcome = Some(json!({"status":"cancelled"}));
        }
        let mut value = approval
            .outcome
            .clone()
            .unwrap_or_else(|| json!({"status":"pending"}));
        value["request_id"] = json!(approval.id);
        value["schema_version"] = json!("1.0");
        Ok(value)
    }

    pub(crate) fn receive(&mut self, runtime: &mut Option<Runtime>) {
        if let Some(approval) = &mut self.approval {
            approval.expire();
            if let Some(rx) = &self.responses {
                while let Ok(reply) = rx.try_recv() {
                    if let Err(e) = approval.decide(&reply, runtime) {
                        approval.outcome = Some(json!({"status":"error","reason":e.to_string()}));
                    }
                }
            }
            if approval.outcome.is_some() && approval.spec.take().is_some() {
                #[cfg(all(
                    any(windows, target_os = "macos", target_os = "linux"),
                    feature = "desktop"
                ))]
                if let Some(pipe) = self.child.as_mut().and_then(|c| c.stdin.as_mut()) {
                    use std::io::Write;
                    let _ = writeln!(
                        pipe,
                        "{}",
                        json!({"resolved":approval.outcome,"request_id":approval.id})
                    );
                }
            }
        }
    }

    pub(crate) fn initialize(&mut self, params: &Value) {
        self.embedded =
            params["capabilities"]["extensions"]["io.modelcontextprotocol/ui"]["mimeTypes"]
                .as_array()
                .is_some_and(|types| types.iter().any(|t| t == MIME));
    }

    pub(crate) fn tool(&self) -> Value {
        let mut tool = json!({
            "name":"guild_relay_panel",
            "description":"Open GuildRelay only when the user requests its panel. On a tools-only desktop host this opens a local window. Never start a subscription.",
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{}}
        });
        if self.embedded {
            tool["_meta"] = json!({"ui":{"resourceUri":URI},"openai/ui":{"entrypoints":[{"type":"global"},{"type":"thread"}]}});
        }
        tool
    }

    pub(crate) fn open(&mut self, local: bool, target: Option<&str>) -> Value {
        if self.embedded && !local {
            return json!({"status":"ok","view":"embedded","schema_version":"1.0"});
        }
        if let Some(draft) = &mut self.approval {
            draft.expire();
            if draft.outcome.is_none() && Some(draft.target.as_str()) != target {
                return json!({"schema_version":"1.0","status":"error","reason":Error::Denied.to_string()});
            }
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
        if !headless && let Ok(state) = self.launch(target) {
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
        use std::{
            io::{BufRead, BufReader, Write},
            process::{Command, Stdio},
        };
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
                .args(["panel", "--hosted"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let stdout = child.stdout.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
            let (tx, rx) = std::sync::mpsc::sync_channel(4);
            std::thread::spawn(move || {
                for line in BufReader::new(stdout)
                    .lines()
                    .map_while(std::result::Result::ok)
                {
                    if let Ok(reply) = serde_json::from_str(&line)
                        && tx.send(reply).is_err()
                    {
                        break;
                    }
                }
            });
            self.responses = Some(rx);
            self.child = Some(child);
        }
        let pipe = self
            .child
            .as_mut()
            .and_then(|c| c.stdin.as_mut())
            .ok_or(std::io::ErrorKind::BrokenPipe)?;
        if !existing
            && !self
                .responses
                .as_ref()
                .and_then(|rx| rx.recv_timeout(Duration::from_secs(6)).ok())
                .is_some_and(|msg| msg["ready"] == true)
        {
            return Err(std::io::ErrorKind::NotConnected.into());
        }
        if let Some(a) = &mut self.approval {
            a.expire();
            if a.outcome.is_none() {
                writeln!(pipe, "{}", json!({"request_id":a.id,"spec":a.spec}))?;
            }
        }
        Ok(if existing { "already_open" } else { "opened" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_or_replayed_decisions_cannot_grant_access() {
        let mut panel = Panel::default();
        let spec: Spec = serde_json::from_value(
            json!({"guild":"3","channel":"4","conversation":"a","config":{"version":1}}),
        )
        .unwrap();
        let id = panel.propose(spec.clone()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        panel.responses = Some(rx);
        let mut runtime = Some(Runtime::open(access::Account::synthetic(), true).unwrap());
        tx.send(json!({"request_id":id,"approved":false})).unwrap();
        tx.send(json!({"request_id":id,"approved":true})).unwrap();
        panel.receive(&mut runtime);
        assert_eq!(
            panel.outcome(&json!(id), Some("a"), false).unwrap()["status"],
            "cancelled"
        );
        let next = panel.propose(spec).unwrap();
        panel.approval.as_mut().unwrap().expires = Instant::now();
        tx.send(json!({"request_id":next,"approved":true})).unwrap();
        panel.receive(&mut runtime);
        assert_eq!(
            panel.outcome(&json!(next), Some("a"), false).unwrap()["status"],
            "expired"
        );
        assert!(panel.approval.unwrap().spec.is_none());
        assert!(runtime.unwrap().list(None).unwrap().is_empty());
    }
}
