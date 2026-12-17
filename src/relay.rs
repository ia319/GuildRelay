//! Local subscription catalog. Only protected user actions can commit a new grant.
use crate::{
    access::{self, Account},
    config::Config,
    delivery::{self, Receipt},
    discord::Channel,
    hosts::Host,
    inbox::HostState,
    message::Id,
    storage::{self, Binding, Store},
};
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::PathBuf,
    time::SystemTime,
};

pub fn now() -> DateTime<Utc> {
    SystemTime::now().into()
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Access(#[from] access::Error),
    #[error(transparent)]
    Storage(#[from] storage::Error),
    #[error("local database unavailable")]
    Database(#[from] rusqlite::Error),
    #[error("invalid request or subscription data")]
    Record(#[from] serde_json::Error),
    #[error("invalid configuration or data directory")]
    File(#[from] std::io::Error),
    #[error("unknown or unauthorized subscription")]
    Denied,
    #[error("subscription changed, reload before retrying")]
    Conflict,
    #[error("review retained work before changing the subscription scope or filters")]
    RetainedWork,
    #[error("resolve the uncertain delivery before continuing")]
    Uncertain,
    #[error(transparent)]
    Delivery(#[from] delivery::Failure),
    #[error("invalid request")]
    Invalid,
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub guild: Id,
    pub channel: Id,
    #[serde(default)]
    pub selection: crate::routing::Selection,
    pub conversation: String,
    #[serde(default)]
    pub task: String,
    pub config: Config,
}

impl Spec {
    pub fn validate(&self) -> Result<()> {
        self.selection.validate()?;
        self.config.validate()?;
        if !Host::resolve(&self.conversation)?.capabilities().automatic
            && self.config.delivery.mode != crate::config::Mode::OnDemand
        {
            return Err(Error::Invalid);
        }
        if self.task.len() > 4096 {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Stopped,
    Listening,
    Paused,
    Blocked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Collection {
    pub until: DateTime<Utc>,
    pub max_records: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    #[serde(default)]
    pub source_name: Option<String>,
    pub version: i64,
    pub spec: Spec,
    pub account: Id,
    pub bot: Id,
    pub state: State,
    /// A local, expiring intake-only grant. Never infer this from configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<Collection>,
    pub owner: Option<String>,
    pub reason: Option<String>,
    pub last_turn: Option<String>,
    pub in_flight: Option<Receipt>,
    pub last_delivery: Option<DateTime<Utc>>,
    pub gap: bool,
}

impl Subscription {
    /// A settings edit keeps the original inbox and cannot redirect its messages.
    pub(crate) fn check_edit(&self, spec: &Spec) -> Result<()> {
        if self.state != State::Stopped
            || self.in_flight.is_some()
            || self.collection.is_some()
            || self.spec.guild != spec.guild
            || self.spec.channel != spec.channel
            || self.spec.conversation != spec.conversation
            || self.spec.selection.message != spec.selection.message
        {
            return Err(Error::Conflict);
        }
        spec.validate()
    }

    pub fn source(&self) -> Channel {
        Channel {
            guild: self.spec.guild,
            bot: self.bot,
            channel: self.spec.channel,
        }
    }
    pub fn binding(&self) -> Binding<'_> {
        Binding {
            host: Host::resolve(&self.spec.conversation).map_or("invalid", Host::key),
            conversation: &self.spec.conversation,
            subscription: &self.id,
            bot_id: self.bot,
            guild_id: self.spec.guild,
            channel_id: self.spec.channel,
        }
    }
    pub fn at(&self, channel_id: Id) -> Binding<'_> {
        Binding {
            channel_id,
            ..self.binding()
        }
    }
    pub fn block(&mut self, reason: &str) {
        self.state = State::Blocked;
        self.reason = Some(reason.into());
        self.owner = None;
        self.collection = None;
    }
    pub(crate) fn stop(&mut self, reason: &str) {
        self.state = State::Stopped;
        self.collection = None;
        self.owner = None;
        self.last_turn = None;
        self.reason = Some(reason.into());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Start,
    Pause,
    Resume,
    Stop,
    Collect { minutes: u16, max_records: u32 },
}

/// Private per-user database. All mutations check the version read by the caller.
pub struct Catalog {
    pub store: Store,
    pub user: Id,
    pub bot: Id,
}

pub fn directory() -> Result<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    #[cfg(target_os = "macos")]
    let base = absolute("HOME").map(|p| p.join("Library/Application Support"));
    #[cfg(target_os = "linux")]
    let base =
        absolute("XDG_DATA_HOME").or_else(|| absolute("HOME").map(|p| p.join(".local/share")));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let base = absolute("LOCALAPPDATA");
    let path = base.ok_or(access::Error::Credential)?.join("guild-relay");
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)?;
        let meta = fs::symlink_metadata(&path)?;
        use std::os::unix::fs::PermissionsExt;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            return Err(access::Error::Credential.into());
        }
    }
    #[cfg(not(unix))]
    fs::create_dir_all(&path)?;
    Ok(path)
}

pub(crate) fn lock(name: &str) -> Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(directory()?.join(name))?;
    Ok(file)
}

impl Catalog {
    pub fn open(account: &Account) -> Result<Self> {
        Self::new(Self::open_store()?, account.user, account.bot)
    }

    pub(crate) fn open_store() -> Result<Store> {
        let guard = lock("database.lock")?;
        guard.lock()?;
        let key = access::database_key()?;
        Ok(Store::open(&directory()?.join("state.db"), &key)?)
    }

    pub fn in_memory(account: &Account) -> Result<Self> {
        let key = access::random_key()?;
        Self::new(
            Store::open(std::path::Path::new(":memory:"), &key)?,
            account.user,
            account.bot,
        )
    }

    fn new(store: Store, user: Id, bot: Id) -> Result<Self> {
        store.db.execute_batch("CREATE TABLE IF NOT EXISTS bindings (
            id TEXT PRIMARY KEY, user_id TEXT NOT NULL, bot TEXT NOT NULL, version INTEGER NOT NULL,
            routing TEXT UNIQUE NOT NULL, data BLOB NOT NULL
        ) STRICT;
        CREATE TABLE IF NOT EXISTS read_pages (id TEXT PRIMARY KEY, receipt BLOB NOT NULL) STRICT;
        CREATE TABLE IF NOT EXISTS source_position (id INTEGER PRIMARY KEY CHECK(id=1), n INTEGER NOT NULL) STRICT;
        INSERT OR IGNORE INTO source_position VALUES(1,0);")?;
        Ok(Self { store, user, bot })
    }

    pub fn next_position(&self) -> Result<std::num::NonZeroU64> {
        let n: i64 = self.store.db.query_row(
            "UPDATE source_position SET n=n+1 WHERE id=1 RETURNING n",
            [],
            |r| r.get(0),
        )?;
        u64::try_from(n)
            .ok()
            .and_then(std::num::NonZeroU64::new)
            .ok_or(Error::Invalid)
    }

    pub fn list(&self, conversation: Option<&str>) -> Result<Vec<Subscription>> {
        let mut stmt = self
            .store
            .db
            .prepare("SELECT data FROM bindings WHERE user_id=?1 AND bot=?2 ORDER BY rowid")?;
        let mut rows = stmt.query(params![self.user.to_string(), self.bot.to_string()])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            let sub: Subscription = serde_json::from_slice(&row.get::<_, Vec<u8>>(0)?)?;
            if conversation.is_none_or(|id| sub.spec.conversation == id) {
                result.push(sub);
            }
        }
        Ok(result)
    }

    pub fn get(&self, id: &str) -> Result<Subscription> {
        let bytes: Vec<u8> = self
            .store
            .db
            .query_row(
                "SELECT data FROM bindings WHERE id=?1 AND user_id=?2 AND bot=?3",
                params![id, self.user.to_string(), self.bot.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Denied)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// The caller must obtain local approval and validate the authorized source first.
    pub fn grant(&self, spec: Spec) -> Result<Subscription> {
        self.create(spec, None)
    }

    fn route(
        &self,
        guild: Id,
        channel: Id,
        destination: &str,
        message: Option<Id>,
    ) -> Result<String> {
        Ok(serde_json::to_string(&(
            self.user,
            self.bot,
            guild,
            channel,
            destination,
            message,
        ))?)
    }

    /// Pin the matching version for confirmation without loading unrelated subscriptions.
    pub(crate) fn route_version(
        &self,
        guild: Id,
        channel: Id,
        destination: &str,
        message: Option<Id>,
    ) -> Result<Option<(String, i64)>> {
        let route = self.route(guild, channel, destination, message)?;
        Ok(self
            .store
            .db
            .query_row(
                "SELECT id, version FROM bindings WHERE routing=?1",
                [route],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub(crate) fn create(&self, spec: Spec, source_name: Option<String>) -> Result<Subscription> {
        spec.validate()?;
        let routing = self.route(
            spec.guild,
            spec.channel,
            &spec.conversation,
            spec.selection.message,
        )?;
        let id = format!(
            "{:032x}",
            u128::from_le_bytes(access::random_key()?[..16].try_into().unwrap())
        );
        let sub = Subscription {
            id,
            source_name,
            version: 1,
            spec,
            account: self.user,
            bot: self.bot,
            state: State::Stopped,
            collection: None,
            owner: None,
            reason: None,
            last_turn: None,
            in_flight: None,
            last_delivery: None,
            gap: false,
        };
        let created = self.store.db.execute(
            "INSERT INTO bindings VALUES(?1,?2,?3,1,?4,?5) ON CONFLICT(routing) DO NOTHING",
            params![
                sub.id,
                self.user.to_string(),
                self.bot.to_string(),
                routing,
                serde_json::to_vec(&sub)?
            ],
        )?;
        if created == 0 {
            return Err(Error::Conflict);
        }
        Ok(sub)
    }

    pub(crate) fn save(&self, sub: &mut Subscription) -> Result<()> {
        let old = sub.version;
        sub.version += 1;
        if self.store.db.execute("UPDATE bindings SET data=?1,version=?2 WHERE id=?3 AND user_id=?4 AND bot=?5 AND version=?6",
            params![serde_json::to_vec(sub)?,sub.version,sub.id,self.user.to_string(),self.bot.to_string(),old])?==0 {
            sub.version=old;
            return Err(Error::Conflict);
        }
        Ok(())
    }

    /// Reconfigure a stopped binding and its complete pending set atomically.
    /// Include shadowed routes: removing a narrower grant can reveal them later.
    pub(crate) fn edit(&mut self, mut sub: Subscription, spec: Spec) -> Result<Subscription> {
        sub.check_edit(&spec)?;
        let tx = rusqlite::Transaction::new_unchecked(
            &self.store.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let old = std::mem::replace(&mut sub.spec, spec);
        self.save(&mut sub)?;
        // Old role projections and selected embed fields cannot be reconstructed
        // from a cached message. Keep the entire grant unchanged if in doubt.
        let incompatible = old.selection != sub.spec.selection
            || old.config.scope.include_public_threads
                != sub.spec.config.scope.include_public_threads
            || old.config.role_filters().ne(sub.spec.config.role_filters());
        let mut count = 0;
        {
            // A late receipt can activate a deferred withdrawal. It has no
            // pending timestamp yet but must follow a change of delivery mode.
            let mut stmt = tx.prepare(
                "SELECT rowid,state FROM inbox WHERE json_extract(binding,'$.subscription')=?1
                 AND (pending_since IS NOT NULL OR
                    (?2 AND json_type(CAST(state AS TEXT), '$.deferred_withdrawal')='object'))",
            )?;
            let mut rows = stmt.query(params![
                sub.id,
                old.config.delivery.mode != sub.spec.config.delivery.mode
            ])?;
            while let Some(row) = rows.next()? {
                let mut entry: crate::inbox::Entry =
                    serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?)?;
                if entry.pending().is_some() {
                    count += 1;
                }
                if (incompatible && entry.message().is_some())
                    || count > sub.spec.config.delivery.max_pending_messages.get()
                    || !entry.reschedule(&sub.spec.config)
                {
                    return Err(Error::RetainedWork);
                }
                tx.execute(
                    "UPDATE inbox SET state=?1 WHERE rowid=?2",
                    params![serde_json::to_vec(&entry)?, row.get::<_, i64>(0)?],
                )?;
            }
        }
        tx.commit()?;
        Ok(sub)
    }

    pub fn control(
        &self,
        id: &str,
        version: i64,
        operation: Control,
        owner: &str,
    ) -> Result<Subscription> {
        let mut sub = self.get(id)?;
        if version != sub.version {
            return Err(Error::Conflict);
        }
        match operation {
            Control::Start | Control::Resume | Control::Collect { .. } => {
                sub.spec.validate()?;
                if sub.in_flight.is_some() {
                    return Err(Error::Uncertain);
                }
                if sub.collection.is_some() {
                    return Err(Error::Conflict);
                }
                if let Control::Collect {
                    minutes,
                    max_records,
                } = operation
                {
                    if !(1..=1440).contains(&minutes)
                        || max_records == 0
                        || max_records > sub.spec.config.delivery.max_pending_messages.get()
                    {
                        return Err(Error::Invalid);
                    }
                    if self.retained(&sub)? >= max_records {
                        return Err(Error::Conflict);
                    }
                    sub.last_turn = None;
                    sub.collection = Some(Collection {
                        until: now() + chrono::Duration::minutes(minutes.into()),
                        max_records,
                    });
                } else if sub.state == State::Listening {
                    return Ok(sub);
                }
                if sub.owner.is_none() && sub.reason.is_some() && self.count(&sub)? > 0 {
                    return Err(Error::Conflict);
                }
                if owner.is_empty() {
                    return Err(Error::Invalid);
                }
                sub.state = State::Listening;
                sub.owner = Some(owner.into());
                sub.reason = None;
            }
            Control::Pause if sub.collection.is_none() => {
                sub.state = State::Paused;
                sub.owner = None;
                sub.last_turn = None;
            }
            Control::Pause | Control::Stop => sub.stop("stopped"),
        }
        self.save(&mut sub)?;
        Ok(sub)
    }

    pub fn count(&self, sub: &Subscription) -> Result<u32> {
        Ok(self.store.db.query_row("SELECT count(*) FROM inbox WHERE json_extract(binding,'$.subscription')=?1 AND pending_since IS NOT NULL",[&sub.id],|r|r.get(0))?)
    }

    pub(crate) fn retained(&self, sub: &Subscription) -> Result<u32> {
        Ok(self.store.db.query_row(
            "SELECT count(*) FROM inbox WHERE json_extract(binding,'$.subscription')=?1",
            [&sub.id],
            |r| r.get(0),
        )?)
    }

    pub(crate) fn pending_range(&self, sub: &Subscription) -> Result<Option<[DateTime<Utc>; 2]>> {
        let (start,end):(Option<i64>,Option<i64>)=self.store.db.query_row(
            "SELECT min(pending_since),max(pending_since) FROM inbox WHERE json_extract(binding,'$.subscription')=?1",
            [&sub.id],|row| Ok((row.get(0)?,row.get(1)?)))?;
        Ok(start
            .and_then(DateTime::from_timestamp_micros)
            .zip(end.and_then(DateTime::from_timestamp_micros))
            .map(|(a, b)| [a, b]))
    }

    pub fn enforce_capacity(&self, sub: &mut Subscription) -> Result<()> {
        if let Some(collection) = &sub.collection {
            if self.retained(sub)? >= collection.max_records {
                sub.stop("collection_full");
                sub.gap = true;
                self.save(sub)?;
            }
            return Ok(());
        }
        let used = self.count(sub)?;
        let limit = sub.spec.config.delivery.max_pending_messages.get();
        if used < limit {
            return Ok(());
        }
        match sub.spec.config.delivery.overflow {
            crate::config::Overflow::Latest => {
                if used == limit {
                    return Ok(());
                }
                self.store.db.execute("DELETE FROM inbox WHERE rowid IN (
                    SELECT rowid FROM inbox WHERE json_extract(binding,'$.subscription')=?1 AND pending_since IS NOT NULL
                    ORDER BY pending_since,rowid LIMIT ?2)",params![sub.id,used-limit])?;
                sub.gap = true;
            }
            _ => {
                sub.block("backlog_full");
                sub.gap = true;
            }
        }
        self.save(sub)
    }

    pub fn channels(&self, sub: &Subscription) -> Result<Vec<Id>> {
        let mut stmt=self.store.db.prepare("SELECT DISTINCT json_extract(binding,'$.channel_id') FROM inbox WHERE json_extract(binding,'$.subscription')=?1")?;
        let rows = stmt.query_map([&sub.id], |r| r.get::<_, String>(0))?;
        rows.map(|r| Id::try_from(r?).map_err(|_| Error::Invalid))
            .collect()
    }

    pub fn pending(&self, sub: &Subscription) -> Result<Vec<crate::inbox::Entry>> {
        let mut result = Vec::new();
        for channel in self.channels(sub)? {
            result.extend(self.store.pending(&sub.at(channel), u32::MAX)?);
        }
        // A more specific grant may have been created after the parent queued work.
        let bindings = self.list(Some(&sub.spec.conversation))?;
        result.retain(|entry| {
            let key = entry.key();
            !bindings.iter().any(|other| {
                other.id != sub.id
                    && other.spec.guild == key.guild_id
                    && other.spec.channel == key.channel_id
                    && sub.spec.selection.message.is_none()
                    && (other.spec.selection.message == Some(key.message_id)
                        || (key.channel_id != sub.spec.channel
                            && other.spec.selection.message.is_none()))
            })
        });
        result.sort_by_key(|e| e.pending().map(|p| p.received_at));
        Ok(result)
    }

    pub fn clear(&mut self, sub: &Subscription) -> Result<()> {
        for channel in self.channels(sub)? {
            self.store.forget(&sub.at(channel))?;
        }
        Ok(())
    }

    /// Discard work only for the stopped version the user saw. In particular,
    /// concurrent starts must not lose newly ingested messages.
    pub fn discard(&mut self, sub: &Subscription, remove: bool) -> Result<()> {
        if sub.state == State::Listening || sub.in_flight.is_some() {
            return Err(Error::Conflict);
        }
        let tx = self
            .store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut stopped = sub.clone();
        stopped.version += 1;
        stopped.reason = None;
        let changed = if remove {
            tx.execute(
                "DELETE FROM bindings WHERE id=?1 AND version=?2",
                params![sub.id, sub.version],
            )?
        } else {
            tx.execute(
                "UPDATE bindings SET version=?3,data=?4 WHERE id=?1 AND version=?2",
                params![
                    sub.id,
                    sub.version,
                    stopped.version,
                    serde_json::to_vec(&stopped)?
                ],
            )?
        };
        if changed != 1 {
            return Err(Error::Conflict);
        }
        tx.execute(
            "DELETE FROM inbox WHERE json_extract(binding,'$.subscription')=?1",
            [&sub.id],
        )?;
        tx.execute("DELETE FROM read_pages WHERE id=?1", [&sub.id])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn read_authorized(
        &self,
        expected: &Subscription,
        alive: fn(&str) -> bool,
    ) -> Result<Value> {
        // The grant and its selected page must share the same write lock.
        // Otherwise a concurrent transfer to collection can leak new messages.
        let tx = rusqlite::Transaction::new_unchecked(
            &self.store.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let current = self.get(&expected.id)?;
        if current.version != expected.version
            || current.owner != expected.owner
            || current.spec != expected.spec
        {
            return Err(Error::Conflict);
        }
        if current.collection.is_some()
            || current.state != State::Listening
            || !current.owner.as_deref().is_some_and(alive)
        {
            return Err(Error::Denied);
        }
        let page = self.read(&current)?;
        tx.commit()?;
        Ok(page)
    }

    pub fn read(&self, sub: &Subscription) -> Result<Value> {
        let mut entries = self.pending(sub)?;
        let saved: Option<Vec<u8>> = self
            .store
            .db
            .query_row(
                "SELECT receipt FROM read_pages WHERE id=?1",
                [&sub.id],
                |r| r.get(0),
            )
            .optional()?;
        // Hold a stable page across new arrivals, but never replay a superseded body.
        if let Some(data) = saved {
            let page: Receipt = serde_json::from_slice(&data)?;
            let revisions: std::collections::HashSet<_> = page.revisions.iter().copied().collect();
            let selected: Vec<_> = entries
                .iter()
                .filter(|e| {
                    e.pending()
                        .is_some_and(|p| revisions.contains(&(e.key(), p.revision)))
                })
                .cloned()
                .collect();
            if selected.len() == revisions.len() && !selected.is_empty() {
                entries = selected;
            }
        }
        Ok(
            match delivery::prepare(
                &sub.id,
                &entries,
                &sub.spec.config,
                HostState::Idle,
                now(),
                "",
                true,
            )? {
                Some(batch) => {
                    self.store.db.execute(
                        "INSERT OR REPLACE INTO read_pages VALUES (?1,?2)",
                        params![&sub.id, serde_json::to_vec(&batch.receipt)?],
                    )?;
                    json!({"batch":batch.payload,"receipt":batch.receipt})
                }
                None => json!({"batch":null}),
            },
        )
    }

    pub fn acknowledge(&mut self, sub: &Subscription, receipt: &Receipt) -> Result<()> {
        let tx = self
            .store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::acknowledge_in(&tx, sub, receipt)?;
        tx.commit()?;
        Ok(())
    }

    /// Commit a user's receipt decision and release its exact version together.
    /// A concurrent retry must never consume the original pending page.
    pub(crate) fn resolve_delivery(
        &self,
        sub: &mut Subscription,
        receipt: Option<&Receipt>,
    ) -> Result<()> {
        if sub.state == State::Listening || sub.in_flight.is_none() {
            return Err(Error::Conflict);
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.store.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let mut reset = sub.clone();
        reset.in_flight = None;
        reset.state = State::Stopped;
        reset.owner = None;
        reset.reason = None;
        self.save(&mut reset)?;
        if let Some(confirmed) = receipt {
            if Some(confirmed) != sub.in_flight.as_ref() {
                return Err(Error::Conflict);
            }
            Self::acknowledge_in(&tx, sub, confirmed)?;
        }
        tx.commit()?;
        *sub = reset;
        Ok(())
    }

    fn acknowledge_in(
        tx: &rusqlite::Transaction<'_>,
        sub: &Subscription,
        receipt: &Receipt,
    ) -> Result<()> {
        let expected = delivery::receipt_id(&sub.id, &receipt.revisions);
        if expected != receipt.id {
            return Err(Error::Denied);
        }
        for (key, revision) in &receipt.revisions {
            Store::acknowledge_in(tx, &sub.at(key.channel_id), *key, *revision)?;
        }
        tx.execute(
            "DELETE FROM read_pages WHERE id=?1 AND receipt=?2",
            params![sub.id, serde_json::to_vec(receipt)?],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Observation;
    #[test]
    fn controllers_share_a_catalog_without_stealing_a_live_listener() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("listeners.db");
        let account = Account::synthetic();
        let open = || {
            Catalog::new(
                Store::open(&path, &[9; 32]).unwrap(),
                account.user,
                account.bot,
            )
            .unwrap()
        };
        let first = open();
        let second = open();
        let spec: Spec = serde_json::from_value(
            json!({"guild":"3","channel":"4","conversation":"b","config":{"version":1}}),
        )
        .unwrap();
        let saved = first.grant(spec).unwrap();
        let old = second.get(&saved.id).unwrap();
        let active = first
            .control(&saved.id, saved.version, Control::Start, "owner-a")
            .unwrap();
        assert!(matches!(
            second.control(&old.id, old.version, Control::Start, "owner-b"),
            Err(Error::Conflict)
        ));
        let duplicate = second
            .control(&active.id, active.version, Control::Start, "owner-b")
            .unwrap();
        assert_eq!(duplicate.owner.as_deref(), Some("owner-a"));
        let paused = second
            .control(&active.id, active.version, Control::Pause, "")
            .unwrap();
        assert!(first.get(&active.id).unwrap().owner.is_none());
        let resumed = second
            .control(&paused.id, paused.version, Control::Resume, "owner-b")
            .unwrap();
        assert!(matches!(
            first.control(&active.id, active.version, Control::Stop, ""),
            Err(Error::Conflict)
        ));
        assert_eq!(
            first.get(&resumed.id).unwrap().owner.as_deref(),
            Some("owner-b")
        );
        drop(first);
        assert_eq!(open().get(&resumed.id).unwrap().version, resumed.version);
    }

    #[test]
    fn deferred_withdrawals_follow_the_approved_mode_even_after_a_late_receipt() {
        let mut db = Catalog::in_memory(&Account::synthetic()).unwrap();
        let mut spec: Spec =
            serde_json::from_value(json!({"guild":"2","channel":"3","conversation":"a",
            "config":{"version":1,"delivery":{"mode":"immediate"}}}))
            .unwrap();
        let grant = db.grant(spec.clone()).unwrap();
        let create:Observation=serde_json::from_value(json!({"key":{"bot_id":"1","guild_id":"2","channel_id":"3","message_id":"4"},
            "position":1,"received_at":"2026-01-01T00:00:00Z","change":{"type":"message.create","data":{
            "author":{"type":"user","id":"9"},"content":"first","created_at":"2026-01-01T00:00:00Z",
            "mentions":[],"embeds":[],"attachments":[]}}})).unwrap();
        db.store
            .ingest([(&grant.binding(), &spec.config, create.clone())])
            .unwrap();
        let receipt: Receipt =
            serde_json::from_value(db.read(&grant).unwrap()["receipt"].clone()).unwrap();
        let deletion = Observation {
            change: crate::message::Change::Delete,
            position: 2.try_into().unwrap(),
            ..create
        };
        db.store
            .ingest([(&grant.binding(), &spec.config, deletion)])
            .unwrap();
        assert_eq!(db.count(&grant).unwrap(), 0);
        spec.config.delivery.mode = crate::config::Mode::OnDemand;
        let edited = db.edit(grant, spec).unwrap();
        db.acknowledge(&edited, &receipt).unwrap();
        let pending = db.pending(&edited).unwrap();
        assert_eq!(
            pending[0].pending().unwrap().mode,
            crate::config::Mode::OnDemand
        );
        assert!(pending[0].message().is_none());
    }

    #[test]
    fn stopped_edits_reschedule_compatible_work_and_roll_back_exclusions() {
        let mut catalog = Catalog::in_memory(&Account::synthetic()).unwrap();
        let spec: Spec =
            serde_json::from_value(json!({"guild":"2","channel":"3","conversation":"target",
            "config":{"version":1,"delivery":{"mode":"on_demand"}}}))
            .unwrap();
        let sub = catalog.grant(spec.clone()).unwrap();
        for id in ["4", "5"] {
            let obs:Observation=serde_json::from_value(json!({"key":{"bot_id":"1","guild_id":"2","channel_id":"3","message_id":id},
                "position":1,"received_at":"2026-01-01T00:00:00Z","change":{"type":"message.create","data":{
                "author":{"type":"user","id":"9"},"content":id,"created_at":"2026-01-01T00:00:00Z",
                "mentions":[],"embeds":[],"attachments":[]}}})).unwrap();
            catalog
                .store
                .ingest([(&sub.binding(), &spec.config, obs)])
                .unwrap();
        }
        let mut next = spec.clone();
        next.config.delivery.mode = crate::config::Mode::Immediate;
        next.config.filter.exclude_keywords.push("5".into());
        assert!(matches!(
            catalog.edit(sub.clone(), next.clone()),
            Err(Error::RetainedWork)
        ));
        assert_eq!(catalog.get(&sub.id).unwrap().spec, spec);
        assert!(
            catalog
                .pending(&sub)
                .unwrap()
                .iter()
                .all(|e| e.pending().unwrap().mode == crate::config::Mode::OnDemand)
        );
        next.config.filter.exclude_keywords.clear();
        let saved = catalog.edit(sub, next).unwrap();
        let rows = catalog.pending(&saved).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|e| e.pending().unwrap().mode == crate::config::Mode::Immediate)
        );
    }

    #[test]
    fn reopening_the_catalog_keeps_pending_messages_and_exact_read_receipts() {
        let account = Account::synthetic();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("inbox.db");
        let mut catalog = Catalog::new(
            Store::open(&path, &[7; 32]).unwrap(),
            account.user,
            account.bot,
        )
        .unwrap();
        let mut grants = Vec::new();
        for target in ["notes", "reader:notes"] {
            let spec: Spec =
                serde_json::from_value(json!({"guild":"2","channel":"3","conversation":target,
                "config":{"version":1,"delivery":{"mode":"on_demand"}}}))
                .unwrap();
            let sub = catalog.grant(spec).unwrap();
            let item:Observation=serde_json::from_value(json!({"key":{"bot_id":"1","guild_id":"2","channel_id":"3","message_id":"4"},
                "position":1,"received_at":"2026-01-01T00:00:00Z","change":{"type":"message.create","data":{
                "author":{"type":"user","id":"9"},"content":target,"created_at":"2026-01-01T00:00:00Z",
                "mentions":[],"embeds":[],"attachments":[]}}})).unwrap();
            catalog
                .store
                .ingest([(&sub.binding(), &sub.spec.config, item)])
                .unwrap();
            let receipt = catalog.read(&sub).unwrap()["receipt"].clone();
            grants.push((sub, receipt));
        }
        catalog
            .store
            .db
            .execute_batch(
                "ALTER TABLE inbox ADD COLUMN expires_at INTEGER NOT NULL DEFAULT 1;
            CREATE INDEX inbox_expiration ON inbox(expires_at); PRAGMA user_version=3;",
            )
            .unwrap();
        drop(catalog);
        let mut catalog = Catalog::new(
            Store::open(&path, &[7; 32]).unwrap(),
            account.user,
            account.bot,
        )
        .unwrap();
        for (sub, receipt) in grants {
            let page = catalog.read(&sub).unwrap();
            assert_eq!(page["receipt"], receipt);
            assert_eq!(
                page["batch"]["events"][0]["message"]["content"],
                sub.spec.conversation
            );
            catalog
                .acknowledge(&sub, &serde_json::from_value(receipt).unwrap())
                .unwrap();
            assert_eq!(catalog.count(&sub).unwrap(), 0);
        }
        drop(catalog);
        let reopened = Catalog::new(
            Store::open(&path, &[7; 32]).unwrap(),
            account.user,
            account.bot,
        )
        .unwrap();
        assert_eq!(reopened.list(None).unwrap().len(), 2);
        assert!(
            reopened
                .store
                .db
                .prepare("SELECT expires_at FROM inbox")
                .is_err()
        );
    }

    #[test]
    fn a_page_cannot_cross_a_transfer_to_collection() {
        let account = Account::synthetic();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("read.db");
        let open = || {
            Catalog::new(
                Store::open(&path, &[8; 32]).unwrap(),
                account.user,
                account.bot,
            )
            .unwrap()
        };
        let a = open();
        let b = open();
        let saved = a
            .grant(
                serde_json::from_value(json!({"guild":"2","channel":"3","conversation":"notes",
            "config":{"version":1}}))
                .unwrap(),
            )
            .unwrap();
        let ordinary = a.control(&saved.id, 1, Control::Start, "agent").unwrap();
        assert!(a.read_authorized(&ordinary, |_| false).is_err());
        assert!(a.read_authorized(&ordinary, |_| true).is_ok());
        let collection = b
            .control(
                &saved.id,
                ordinary.version,
                Control::Collect {
                    minutes: 30,
                    max_records: 10,
                },
                "window",
            )
            .unwrap();
        assert!(matches!(
            a.read_authorized(&ordinary, |_| true),
            Err(Error::Conflict)
        ));
        assert!(matches!(
            a.read_authorized(&collection, |_| true),
            Err(Error::Denied)
        ));
    }
    #[test]
    fn reader_pages_survive_new_arrivals_but_never_restore_a_deleted_body() {
        let mut catalog = Catalog::in_memory(&Account::synthetic()).unwrap();
        let mut spec: Spec = serde_json::from_value(
            json!({"guild":"2","channel":"3","conversation":"reader:local","config":{"version":1}}),
        )
        .unwrap();
        assert!(spec.validate().is_err());
        spec.config.delivery.mode = crate::config::Mode::OnDemand;
        let sub = catalog.grant(spec).unwrap();
        let input:Observation=serde_json::from_value(json!({"key":{"bot_id":"1","guild_id":"2","channel_id":"3","message_id":"4"},"position":1,
        "received_at":"2026-01-01T00:00:00Z","change":{"type":"message.create","data":{
        "author":{"type":"user","id":"9"},"content":"first","created_at":"2026-01-01T00:00:00Z","mentions":[],"embeds":[],"attachments":[]}}})).unwrap();
        let mut other = input.clone();
        other.key.message_id = "5".to_string().try_into().unwrap();
        let mut third = other.clone();
        third.key.message_id = "6".to_string().try_into().unwrap();
        let binding = sub.binding();
        catalog
            .store
            .ingest([(&binding, &sub.spec.config, input.clone())])
            .unwrap();
        let page = catalog.read(&sub).unwrap();
        catalog
            .store
            .ingest([(&binding, &sub.spec.config, other)])
            .unwrap();
        assert_eq!(catalog.read(&sub).unwrap()["receipt"], page["receipt"]);
        let remove = Observation {
            position: 2.try_into().unwrap(),
            change: crate::message::Change::Delete,
            ..input
        };
        catalog
            .store
            .ingest([(&binding, &sub.spec.config, remove)])
            .unwrap();
        let next = catalog.read(&sub).unwrap();
        assert_ne!(page["receipt"], next["receipt"]);
        assert_eq!(next["batch"]["events"][0]["message"]["id"], "5");
        let old: Receipt = serde_json::from_value(page["receipt"].clone()).unwrap();
        catalog.acknowledge(&sub, &old).unwrap();
        catalog
            .store
            .ingest([(&binding, &sub.spec.config, third)])
            .unwrap();
        assert_eq!(catalog.read(&sub).unwrap()["receipt"], next["receipt"]);
    }
    #[test]
    fn full_inbox_stays_frozen_until_a_versioned_local_decision() {
        let raw = serde_json::json!({"key":{"bot_id":"1","guild_id":"2","channel_id":"3","message_id":"4"},"position":1,
        "received_at":"2026-01-01T00:00:00Z","change":{"type":"message.create","data":{
        "author":{"type":"user","id":"9"},"content":"Example","created_at":"2026-01-01T00:00:00Z","mentions":[],"embeds":[],"attachments":[]}}});
        let event: Observation = serde_json::from_value(raw).unwrap();
        let mut catalog = Catalog::in_memory(&Account::synthetic()).unwrap();
        let spec = Spec {
            guild: event.key.guild_id,
            channel: event.key.channel_id,
            conversation: "alpha".into(),
            task: String::new(),
            selection: Default::default(),
            config: Config::parse("version=1\n[delivery]\nmax_pending_messages=1").unwrap(),
        };
        let mut sub = catalog.grant(spec).unwrap();
        catalog
            .store
            .ingest([(&sub.binding(), &sub.spec.config, event.clone())])
            .unwrap();
        let stale = sub.clone();
        catalog.enforce_capacity(&mut sub).unwrap();
        assert_eq!(sub.state, State::Blocked);
        assert!(
            catalog
                .control(&sub.id, sub.version, Control::Start, "another")
                .is_err()
        );
        assert!(catalog.discard(&stale, true).is_err());
        assert_eq!(catalog.count(&sub).unwrap(), 1);
        assert_eq!(catalog.pending(&sub).unwrap().len(), 1);
        assert_eq!(catalog.count(&sub).unwrap(), 1);
        assert_eq!(catalog.retained(&sub).unwrap(), 1);
        assert!(catalog.pending_range(&sub).unwrap().is_some());
        assert!(
            catalog
                .store
                .lookup(&sub.binding(), event.key)
                .unwrap()
                .is_some()
        );
        catalog.discard(&sub, false).unwrap();
        assert_eq!(catalog.retained(&sub).unwrap(), 0);
        assert!(catalog.get(&sub.id).unwrap().reason.is_none());
    }
    #[test]
    fn a_stale_request_cannot_restart_a_stopped_binding() {
        let obs:Observation=serde_json::from_value(json!({"key":{"bot_id":"1","guild_id":"2","channel_id":"3","message_id":"4"},"position":1,"received_at":"2026-01-01T00:00:00Z","change":{"type":"message.delete"}})).unwrap();
        let store = Store::open(std::path::Path::new(":memory:"), &[42; 32]).unwrap();
        let catalog = Catalog::new(store, obs.key.bot_id, obs.key.bot_id).unwrap();
        let spec = Spec {
            selection: Default::default(),
            guild: obs.key.guild_id,
            channel: obs.key.channel_id,
            conversation: "a".into(),
            task: String::new(),
            config: Config::parse("version=1").unwrap(),
        };
        let sub = catalog.grant(spec.clone()).unwrap();
        assert!(matches!(catalog.grant(spec), Err(Error::Conflict)));
        let live = catalog
            .control(&sub.id, 1, Control::Start, "owner")
            .unwrap();
        let again = catalog
            .control(&sub.id, live.version, Control::Start, "other")
            .unwrap();
        assert_eq!(again.owner, live.owner);
        catalog
            .control(&sub.id, live.version, Control::Stop, "owner")
            .unwrap();
        assert!(matches!(
            catalog.control(&sub.id, live.version, Control::Resume, "owner"),
            Err(Error::Conflict)
        ));
        assert!(catalog.list(Some("b")).unwrap().is_empty());
    }
}
