//! The first bot keeps the original key. Additional entries are addressed
//! exclusively by validated bot IDs. A launcher cannot specify a vault key.
use crate::{
    access::{Account, Error, Result, credential, credential_guard},
    message::Id,
};
use keyring_core::Entry;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Profile {
    id: Id,
    name: String,
}

struct Slots {
    bot: Id,
    primary: Entry,
    named: Entry,
    index: Entry,
}

fn secondary_profiles(index: &Entry) -> Result<Vec<Profile>> {
    match index.get_secret() {
        Ok(data) => serde_json::from_slice(&data).map_err(|_| Error::InvalidCredential),
        Err(keyring_core::Error::NoEntry) => Ok(Vec::new()),
        Err(_) => Err(Error::Credential),
    }
}

impl Slots {
    fn open(bot: Id) -> Result<Self> {
        Ok(Self {
            bot,
            primary: credential("discord")?,
            named: credential(&format!("discord-{bot}"))?,
            index: credential("discord-profiles")?,
        })
    }

    fn read(&self) -> Result<Account> {
        let account = match Account::read_from(&self.named) {
            Err(Error::NotConnected) => match Account::read_from(&self.primary) {
                Err(Error::InvalidCredential) => return Err(Error::UnverifiedPrimary),
                result => result?,
            },
            other => other?,
        };
        if account.bot != self.bot {
            return Err(Error::NotConnected);
        }
        Ok(account)
    }

    fn index(&self, profiles: &[Profile]) -> Result<()> {
        self.index
            .set_secret(&serde_json::to_vec(profiles).map_err(|_| Error::Credential)?)
            .map_err(|_| Error::Credential)
    }

    fn save(&self, account: &Account) -> Result<()> {
        if self.bot != account.bot {
            return Err(Error::Identity);
        }
        let named = match Account::read_from(&self.named) {
            Ok(old) if old.user != account.user || old.bot != self.bot => {
                return Err(Error::Identity);
            }
            Ok(_) => true,
            Err(Error::NotConnected) => false,
            Err(e) => return Err(e),
        };
        if !named {
            match Account::read_from(&self.primary) {
                Ok(old) if old.bot != account.bot => {}
                Ok(old) if old.user != account.user => return Err(Error::Identity),
                Ok(_) | Err(Error::NotConnected) => return account.write_to(&self.primary),
                Err(e) => return Err(e),
            }
        }
        let mut profiles = secondary_profiles(&self.index)?;
        let original = profiles.clone();
        profiles.retain(|p| p.id != account.bot);
        profiles.push(Profile {
            id: account.bot,
            name: account.name.clone(),
        });
        // Do not create an invisible secret if the platform's index is full.
        self.index(&profiles)?;
        if let Err(error) = account.write_to(&self.named) {
            self.index(&original)?;
            return Err(error);
        }
        Ok(())
    }

    fn forget(&self) -> Result<()> {
        match Account::read_from(&self.named) {
            Err(Error::NotConnected) => {
                // A previous deletion may have removed the secret but failed
                // to persist its index change. Never delete a different bot.
                let mut profiles = secondary_profiles(&self.index)?;
                let count = profiles.len();
                profiles.retain(|p| p.id != self.bot);
                if profiles.len() != count {
                    return self.index(&profiles);
                }
                self.read()?;
                self.primary
                    .delete_credential()
                    .map_err(|_| Error::Credential)
            }
            Ok(named) if named.bot != self.bot => Err(Error::Identity),
            Ok(_) | Err(Error::InvalidCredential) => {
                let mut profiles = secondary_profiles(&self.index)?;
                let original = profiles.clone();
                profiles.retain(|p| p.id != self.bot);
                self.index(&profiles)?;
                if self.named.delete_credential().is_err() {
                    self.index(&original)?;
                    return Err(Error::Credential);
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}

pub(crate) fn launcher_bot() -> Result<Option<Id>> {
    std::env::var_os("GUILD_RELAY_BOT_ID")
        .map(|s| {
            s.into_string()
                .ok()
                .and_then(|v| Id::try_from(v).ok())
                .ok_or(Error::Identity)
        })
        .transpose()
}

impl Account {
    /// The first saved bot remains the default. Saving another bot never
    /// changes the destination of an unpinned process.
    pub fn save(&self) -> Result<()> {
        let _guard = credential_guard()?;
        Slots::open(self.bot)?.save(self)
    }

    pub fn saved() -> Result<Self> {
        match launcher_bot()? {
            Some(id) => Self::saved_for(id),
            None => Self::read_from(&credential("discord")?),
        }
    }

    pub(crate) fn saved_for(id: Id) -> Result<Self> {
        Slots::open(id)?.read()
    }

    pub(crate) fn profiles() -> Result<Vec<Profile>> {
        if let Some(id) = launcher_bot()? {
            let selected = Self::saved_for(id)?;
            return Ok(vec![Profile {
                id,
                name: selected.name,
            }]);
        }
        let mut profiles = secondary_profiles(&credential("discord-profiles")?)?;
        match Self::read_from(&credential("discord")?) {
            Ok(first) => profiles.insert(
                0,
                Profile {
                    id: first.bot,
                    name: first.name,
                },
            ),
            Err(Error::NotConnected | Error::InvalidCredential) => {}
            Err(e) => return Err(e),
        }
        Ok(profiles)
    }

    pub(crate) fn forget_selected(&self) -> Result<()> {
        let _guard = credential_guard()?;
        if !self.matches_saved()? {
            return Err(Error::Identity);
        }
        Slots::open(self.bot)?.forget()
    }

    pub fn forget() -> Result<()> {
        let _guard = credential_guard()?;
        Self::remove_launcher_profile()
    }

    pub(crate) fn forget_invalid() -> Result<()> {
        let _guard = credential_guard()?;
        if !matches!(Self::saved(), Err(Error::InvalidCredential)) {
            return Err(Error::Identity);
        }
        Self::remove_launcher_profile()
    }

    fn remove_launcher_profile() -> Result<()> {
        match launcher_bot()? {
            Some(id) => Slots::open(id)?.forget(),
            None => credential("discord")?
                .delete_credential()
                .map_err(|_| Error::Credential),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adding_and_forgetting_a_bot_preserves_the_original_identity() {
        let store: std::sync::Arc<keyring_core::CredentialStore> =
            keyring_core::mock::Store::new().unwrap();
        let slot = |name| Entry::new_in_store(&store, "GuildRelay", name).unwrap();
        let first = Account::synthetic();
        let mut other = first.clone();
        other.bot = "456".to_owned().try_into().unwrap();
        other.name = "Second".into();
        let slots = Slots {
            bot: other.bot,
            primary: slot("primary"),
            named: slot("other"),
            index: slot("profiles"),
        };
        first.write_to(&slots.primary).unwrap();
        assert!(matches!(slots.read(), Err(Error::NotConnected)));
        slots.save(&other).unwrap();
        assert_eq!(slots.read().unwrap().bot, other.bot);
        let index = secondary_profiles(&slots.index).unwrap();
        assert_eq!(index.len(), 1);
        assert!(!serde_json::to_string(&index).unwrap().contains("synthetic"));
        other.user = "789".to_owned().try_into().unwrap();
        assert!(matches!(slots.save(&other), Err(Error::Identity)));
        slots.forget().unwrap();
        assert!(secondary_profiles(&slots.index).unwrap().is_empty());
        slots.index(&index).unwrap();
        slots.forget().unwrap();
        assert!(secondary_profiles(&slots.index).unwrap().is_empty());
        assert_eq!(Account::read_from(&slots.primary).unwrap().bot, first.bot);
        assert!(matches!(slots.read(), Err(Error::NotConnected)));
        slots.primary.set_secret(b"corrupt").unwrap();
        assert!(matches!(slots.read(), Err(Error::UnverifiedPrimary)));
        assert!(matches!(slots.forget(), Err(Error::UnverifiedPrimary)));
        assert_eq!(slots.primary.get_secret().unwrap(), b"corrupt");
    }
}
