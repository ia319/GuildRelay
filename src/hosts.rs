//! Host selection for trusted launchers and locally approved destinations.
use crate::{
    codex,
    config::Mode,
    delivery::{Failure, Receiver},
    inbox::HostState,
};
use serde::{Deserialize, Serialize};

pub(crate) use crate::codex::{Sidebar, manager_tool, panel_tool};

/// A conversation returned by the host. Only the ID can address a delivery.
#[derive(Debug, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub name: Option<String>,
    pub cwd: Option<String>,
}

/// The receiver and state belong to the same validated connection. Dropping
/// the session releases that connection without closing the user's conversation.
pub struct Session {
    pub state: HostState,
    pub receiver: Box<dyn Receiver>,
}

/// Host protocol boundary. Attach only after local approval. Supply the
/// request's host identity, or None for a locally launched session.
pub trait Adapter {
    fn conversations(&self, caller: Option<&str>) -> Result<Vec<Conversation>, Failure>;
    fn attach(
        &self,
        address: &str,
        owned_turn: Option<&str>,
        caller: Option<&str>,
    ) -> Result<Session, Failure>;
}

/// Advertise supported operations without probing a daemon or starting a model.
#[derive(Debug, Serialize)]
pub struct Capabilities {
    pub key: &'static str,
    pub name: &'static str,
    pub prefix: &'static str,
    pub discovery: bool,
    pub automatic: bool,
    pub steering: bool,
    pub receipts: bool,
    pub native_queue: bool,
    pub wake_up: bool,
    pub approval: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    Codex,
    Reader,
}

impl Host {
    pub const ALL: [Self; 2] = [Self::Codex, Self::Reader];

    pub fn capabilities(self) -> Capabilities {
        match self {
            Self::Codex => Capabilities {
                key: self.key(),
                name: "Codex",
                prefix: "",
                discovery: true,
                automatic: true,
                steering: true,
                receipts: true,
                native_queue: false,
                wake_up: true,
                approval: true,
            },
            Self::Reader => Capabilities {
                key: self.key(),
                name: "Reader",
                prefix: "reader:",
                discovery: false,
                automatic: false,
                steering: false,
                receipts: false,
                native_queue: false,
                wake_up: false,
                approval: false,
            },
        }
    }

    /// Readers use the inbox directly and have no automatic sender.
    pub fn adapter(self) -> Option<&'static dyn Adapter> {
        match self {
            Self::Codex => Some(&codex::Adapter),
            Self::Reader => None,
        }
    }

    /// Bare IDs retain the original Codex wire format. A namespaced address
    /// must resolve to its own host, even when that host is unavailable.
    pub fn resolve(address: &str) -> Result<Self, Failure> {
        if address.is_empty()
            || address.len() > 200
            || address.trim() != address
            || address.chars().any(char::is_control)
        {
            return Err(Failure::InvalidTarget);
        }
        match address.split_once(':') {
            None => Ok(Self::Codex),
            Some(("reader", alias)) if !alias.is_empty() && alias.trim() == alias => {
                Ok(Self::Reader)
            }
            _ => Err(Failure::InvalidTarget),
        }
    }

    /// Resolve an explicit destination separately from the trusted requester.
    /// A named reader cannot delegate to any other conversation.
    pub(crate) fn destination(caller: &str, requested: &str) -> Result<String, Failure> {
        let host = Self::resolve(caller)?;
        if requested == "current" || requested == caller {
            return Ok(caller.to_owned());
        }
        match host {
            Self::Codex => Ok(codex::destination(requested)?.to_owned()),
            Self::Reader => Err(Failure::InvalidTarget),
        }
    }

    pub fn default_mode(self) -> Mode {
        match self {
            Self::Codex => Mode::Batch,
            Self::Reader => Mode::OnDemand,
        }
    }

    /// Stable names for durable keys and host metadata, independent of display labels.
    pub fn key(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Reader => "reader",
        }
    }
}

/// List recent conversations for the local desktop.
pub fn conversations() -> Result<Vec<Conversation>, Failure> {
    discover(None)
}

/// An approved agent may search only within its own host.
pub(crate) fn discover(caller: Option<&str>) -> Result<Vec<Conversation>, Failure> {
    let requester = caller.map(Host::resolve).transpose()?;
    let mut targets = Vec::new();
    for host in Host::ALL {
        if requester.is_none_or(|source| source == host)
            && host.capabilities().discovery
            && let Some(adapter) = host.adapter()
        {
            for target in adapter.conversations(caller)? {
                if Host::resolve(&target.id)? != host {
                    return Err(Failure::InvalidTarget);
                }
                targets.push(target);
            }
        }
    }
    Ok(targets)
}

/// Resolve each MCP request independently. A configured reader stays pinned
/// to its launcher even if its alias was rejected.
pub(crate) fn request_target(params: &serde_json::Value, launcher: Option<&str>) -> Option<String> {
    if std::env::var_os("GUILD_RELAY_READER").is_some() {
        return launcher
            .filter(|id| Host::resolve(id) == Ok(Host::Reader))
            .map(str::to_owned);
    }
    codex::request_thread(params).map(str::to_owned)
}

#[cfg(all(
    feature = "desktop",
    any(windows, target_os = "macos", target_os = "linux")
))]
pub(crate) fn configure_child(command: &mut std::process::Command, caller: Option<&str>) {
    codex::configure_child(
        command,
        caller.filter(|id| Host::resolve(id) == Ok(Host::Codex)),
    );
}

/// Only the launcher supplies this identity. A configured reader takes
/// precedence even if its alias is invalid, to prevent a privilege fallback.
pub fn current_target() -> Option<String> {
    let (host, address) = match std::env::var_os("GUILD_RELAY_READER") {
        Some(alias) => (Host::Reader, format!("reader:{}", alias.to_str()?)),
        None => (Host::Codex, codex::current_thread()?),
    };
    (Host::resolve(&address).ok() == Some(host)).then_some(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_one_host_and_no_implicit_fallback() {
        assert_eq!(Host::resolve("notes"), Ok(Host::Codex));
        assert_eq!(Host::resolve("reader:notes"), Ok(Host::Reader));
        assert!(Host::Reader.adapter().is_none());
        assert!(matches!(
            Host::Codex
                .adapter()
                .unwrap()
                .attach("reader:notes", None, None),
            Err(Failure::InvalidTarget)
        ));
        for invalid in [
            "",
            " reader:notes",
            "reader:",
            "reader: ",
            "other:notes",
            "a\nb",
        ] {
            assert_eq!(Host::resolve(invalid), Err(Failure::InvalidTarget));
        }
    }

    #[test]
    fn a_loaded_conversation_needs_only_its_id() {
        let thread: Conversation =
            serde_json::from_value(serde_json::json!({"id":"t","name":null,"cwd":null})).unwrap();
        assert_eq!(thread.id, "t");
        assert!(thread.name.is_none() && thread.cwd.is_none());
    }
}
