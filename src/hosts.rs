//! Host selection for trusted launchers and locally approved destinations.
use crate::{codex, config::Mode, delivery::Failure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    Codex,
    Reader,
}

impl Host {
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
}
