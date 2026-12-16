//! A foreground owner drives authorized subscriptions. File locks are released on crashes.
use crate::{
    access::{self, Accessible, Account},
    config::Mode,
    delivery::{self, Failure},
    gateway::{Event, Gateway},
    hosts::{Adapter, Host},
    message::Id,
    relay::{Catalog, Control, Error, Result, Spec, State, Subscription, lock, now},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

struct Stream {
    gateway: Gateway,
    _guard: File,
    ready: bool,
}

pub struct Runtime {
    pub(crate) catalog: Catalog,
    pub(crate) account: Account,
    pub(crate) temporary: bool,
    owner: String,
    origins: HashMap<String, String>,
    // A process-local hint, without message bodies or author identifiers.
    intake: HashMap<String, &'static str>,
    guard: Option<tempfile::NamedTempFile>,
    stream: Option<Stream>,
    permissions: HashMap<Id, (Instant, Vec<Accessible>)>,
    pub(crate) topics: HashMap<Id, crate::routing::Topic>,
    next_delivery: Instant,
    credential_check: Instant,
}

fn is_alive(owner: &str) -> bool {
    let Ok(dir) = crate::relay::directory() else {
        return false;
    };
    holds_lock(&dir, owner)
}

// A Windows byte-range lock can prevent a second handle from reading the file.
// Put the session nonce in its name and check only lock contention, never the data.
fn holds_lock(dir: &std::path::Path, owner: &str) -> bool {
    if owner.len() != 32 || !owner.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    let Ok(file) = File::options()
        .read(true)
        .write(true)
        .open(dir.join(format!("host-{owner}.lock")))
    else {
        return false;
    };
    matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))
}

impl Runtime {
    pub fn open(account: Account, temporary: bool) -> Result<Self> {
        let catalog = if temporary {
            Catalog::in_memory(&account)?
        } else {
            Catalog::open(&account)?
        };
        Ok(Self {
            account,
            temporary,
            catalog,
            owner: String::new(),
            origins: HashMap::new(),
            intake: HashMap::new(),
            guard: None,
            stream: None,
            permissions: HashMap::new(),
            topics: HashMap::new(),
            next_delivery: Instant::now(),
            credential_check: Instant::now(),
        })
    }

    pub(crate) fn current_credentials(&self) -> access::Result<bool> {
        if self.temporary {
            Ok(true)
        } else {
            self.account.matches_saved()
        }
    }

    /// Corruption hides the account ID, so check all owners before allowing
    /// explicit removal. Never treat a locked store as a corrupt entry.
    pub(crate) fn forget_invalid_credential() -> Result<()> {
        if crate::relay::directory()?.join("state.db").try_exists()? {
            let store = Catalog::open_store()?;
            let mut stmt = store.db.prepare(
                "SELECT json_extract(CAST(data AS TEXT),'$.owner') FROM bindings
                WHERE json_extract(CAST(data AS TEXT),'$.state')='listening'",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let owner: String = row.get(0)?;
                if is_alive(&owner) {
                    return Err(Error::Conflict);
                }
            }
        }
        Account::forget_invalid()?;
        Ok(())
    }

    pub fn owns_listeners(&self) -> Result<bool> {
        Ok(self.guard.is_some()
            && self
                .catalog
                .list(None)?
                .iter()
                .any(|s| s.owner.as_ref() == Some(&self.owner)))
    }

    pub fn list(&self, conversation: Option<&str>) -> Result<Vec<Subscription>> {
        let mut subs = self.catalog.list(conversation)?;
        for sub in &mut subs {
            if sub.collection.as_ref().is_some_and(|c| c.until <= now()) {
                sub.stop("collection_expired");
                self.catalog.save(sub)?;
            } else if sub.state == State::Listening && !sub.owner.as_deref().is_some_and(is_alive) {
                sub.stop("host_closed");
                self.catalog.save(sub)?;
            }
        }
        Ok(subs)
    }

    fn public_topic(
        &mut self,
        guild: Id,
        channel: Id,
        fetch: fn(&Account, &str) -> access::Result<Value>,
    ) -> Result<&crate::routing::Topic> {
        use std::collections::hash_map::Entry;
        let topic = match self.topics.entry(channel) {
            Entry::Occupied(cached) => cached.into_mut(),
            Entry::Vacant(slot) => {
                let t: crate::routing::Topic =
                    serde_json::from_value(fetch(&self.account, &format!("channels/{channel}"))?)?;
                if t.id != channel || !t.public() || t.guild_id != guild {
                    return Err(Error::Denied);
                }
                slot.insert(t)
            }
        };
        if topic.guild_id != guild || !topic.public() {
            return Err(Error::Denied);
        }
        Ok(topic)
    }

    pub(crate) fn allowed(&mut self, guild: Id, channel: Id) -> Result<Accessible> {
        if self
            .permissions
            .get(&guild)
            .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(45))
        {
            let channels = self.account.channels(guild)?;
            self.permissions.insert(guild, (Instant::now(), channels));
        }
        if let Some(c) = self.permissions[&guild].1.iter().find(|c| c.id == channel) {
            return Ok(c.clone());
        }
        let t = self.public_topic(guild, channel, Account::bot_get)?.clone();
        let parent = self.permissions[&guild]
            .1
            .iter()
            .find(|c| c.id == t.parent_id)
            .ok_or(Error::Access(access::Error::Access))?;
        Ok(Accessible {
            id: channel,
            name: t.name.clone(),
            history: parent.history,
            kind: t.kind.into(),
        })
    }

    pub fn grant(&mut self, spec: Spec) -> Result<Subscription> {
        self.apply(spec, None, Account::bot_get)
    }

    /// Project only fields needed by this binding. A REST snapshot often
    /// lacks the member that a Gateway creation includes.
    pub(crate) fn project_message(
        &self,
        spec: &Spec,
        data: &mut Value,
        fetch: fn(&Account, &str) -> access::Result<Value>,
    ) -> Result<()> {
        spec.selection.project(data);
        let member = data["member"].take();
        if spec.config.role_filters().next().is_none() || !data["webhook_id"].is_null() {
            return Ok(());
        }
        let roles = if let Some(roles) = member.get("roles") {
            roles.clone()
        } else if let Some(author) = data["author"].get("id") {
            let author: Id = serde_json::from_value(author.clone())?;
            let mut member = fetch(
                &self.account,
                &format!("guilds/{}/members/{author}", spec.guild),
            )?;
            if member["user"]["id"] != author.to_string() {
                return Err(Error::Denied);
            }
            member["roles"].take()
        } else {
            return Ok(());
        };
        let mut roles: Vec<Id> = serde_json::from_value(roles)?;
        roles.push(spec.guild);
        roles.retain(|r| spec.config.role_filters().any(|wanted| wanted == r));
        roles.sort_unstable_by_key(|role| role.to_string());
        roles.dedup();
        data["member"] = json!({"roles":roles});
        Ok(())
    }

    /// Configuration changes preserve existing records and never re-enroll
    /// an exact message from a fresh snapshot.
    pub(crate) fn apply(
        &mut self,
        spec: Spec,
        edit: Option<Subscription>,
        fetch: fn(&Account, &str) -> access::Result<Value>,
    ) -> Result<Subscription> {
        spec.validate()?;
        let source = self.allowed(spec.guild, spec.channel)?;
        if (spec.selection.allow_history
            || spec.selection.message.is_some()
            || spec.config.attachments.mode == crate::config::AttachmentMode::Automatic)
            && !source.history
        {
            return Err(Error::Denied);
        }
        if !matches!(source.kind, 0 | 5 | 10 | 11 | 15 | 16) {
            return Err(Error::Invalid);
        }
        if let Some(mut old) = edit {
            old.source_name = Some(source.name);
            return self.catalog.edit(old, spec);
        }
        let baseline = if let Some(id) = spec.selection.message {
            let mut message = fetch(
                &self.account,
                &format!("channels/{}/messages/{id}", spec.channel),
            )?;
            if message["id"] != id.to_string()
                || !spec
                    .selection
                    .accepts(self.topics.get(&spec.channel), &message)
            {
                return Err(Error::Denied);
            }
            self.project_message(&spec, &mut message, fetch)?;
            let channel = crate::discord::Channel {
                guild: spec.guild,
                channel: spec.channel,
                bot: self.account.bot,
            };
            let observation = channel
                .observations(
                    "MESSAGE_CREATE",
                    &message,
                    self.catalog.next_position()?,
                    now(),
                )
                .map_err(|_| Error::Invalid)?
                .pop()
                .ok_or(Error::Invalid)?;
            Some(observation)
        } else {
            None
        };
        let sub = self.catalog.create(spec, Some(source.name))?;
        if let Some(observation) = baseline {
            let binding = sub.binding();
            self.catalog.store.ingest_guarded(
                [(&binding, &sub.spec.config, observation)],
                Some((&sub.id, sub.version)),
            )?;
        }
        Ok(sub)
    }

    pub fn control(&mut self, id: &str, version: i64, op: Control) -> Result<Subscription> {
        self.control_with_origin(id, version, op, None)
    }

    // The caller identifies the sending host. The control layer verifies scope or
    // consumes a one-time approval before passing a different destination.
    pub(crate) fn control_with_origin(
        &mut self,
        id: &str,
        version: i64,
        op: Control,
        caller: Option<&str>,
    ) -> Result<Subscription> {
        if matches!(
            op,
            Control::Start | Control::Resume | Control::Collect { .. }
        ) {
            let sub = self.catalog.get(id)?;
            if version != sub.version {
                return Err(Error::Conflict);
            }
            self.allowed(sub.spec.guild, sub.spec.channel)?;
            if self.guard.is_none() {
                let file = tempfile::Builder::new()
                    .prefix("host-")
                    .suffix(".lock")
                    .rand_bytes(32)
                    .tempfile_in(crate::relay::directory()?)?;
                file.as_file().try_lock().map_err(|_| Error::Conflict)?;
                self.owner = file
                    .path()
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.strip_prefix("host-"))
                    .ok_or(Error::Invalid)?
                    .to_owned();
                self.guard = Some(file);
            }
        }
        let sub = self.catalog.control(id, version, op, &self.owner)?;
        if sub.version != version {
            self.origins.remove(id);
            if sub.owner.as_ref() == Some(&self.owner)
                && let Some(caller) = caller
            {
                self.origins.insert(id.to_owned(), caller.to_owned());
            }
        }
        Ok(sub)
    }

    pub fn read(&mut self, sub: &Subscription) -> Result<Value> {
        self.allowed(sub.spec.guild, sub.spec.channel)?;
        self.catalog.read_authorized(sub, is_alive)
    }

    /// Authorize reprocessing only if each retained body still matches Discord.
    pub fn recover(&mut self, sub: &mut Subscription) -> Result<()> {
        if sub.state == State::Listening || sub.in_flight.is_some() {
            return Err(Error::Conflict);
        }
        self.permissions.clear();
        for entry in self.catalog.pending(sub)? {
            let key = entry.key();
            self.validate_source(sub, key.channel_id, key.message_id)?;
            let Some(previous) = entry.message() else {
                continue;
            };
            let mut data = self.account.bot_get(&format!(
                "channels/{}/messages/{}",
                key.channel_id, key.message_id
            ))?;
            if !sub
                .spec
                .selection
                .accepts(self.topics.get(&key.channel_id), &data)
            {
                return Err(Error::Denied);
            }
            self.project_message(&sub.spec, &mut data, Account::bot_get)?;
            let source = crate::discord::Channel {
                channel: key.channel_id,
                ..sub.source()
            };
            let obs = source
                .observations("MESSAGE_CREATE", &data, 1.try_into().unwrap(), now())
                .map_err(|_| Error::Invalid)?
                .pop()
                .ok_or(Error::Denied)?;
            if obs.key != key || obs.change != crate::message::Change::Create(previous.clone()) {
                return Err(Error::Conflict);
            }
        }
        sub.state = State::Stopped;
        sub.reason = None;
        self.catalog.save(sub)
    }

    pub fn stop(&mut self) {
        self.stream = None;
        self.intake.clear();
        self.origins.clear();
        if self.guard.take().is_none() {
            return;
        }
        if let Ok(subs) = self.catalog.list(None) {
            for s in subs
                .iter()
                .filter(|s| s.owner.as_ref() == Some(&self.owner))
            {
                let _ = self.catalog.control(&s.id, s.version, Control::Stop, "");
            }
        }
    }

    /// Poll from the owning foreground process. Only the lock holder consumes Gateway events.
    pub fn tick(&mut self) -> Result<()> {
        if self.guard.is_none() {
            return Ok(());
        }
        // Another window can revoke credentials while this owner is idle.
        // Do not wait for a new control request before dropping its listener.
        if Instant::now() >= self.credential_check {
            if !matches!(self.current_credentials(), Ok(true)) {
                self.stop();
                return Err(Error::Access(access::Error::Credential));
            }
            self.credential_check = Instant::now() + Duration::from_secs(2);
        }
        let mut subscriptions = self.list(None)?;
        if !subscriptions
            .iter()
            .any(|s| s.state == State::Listening && s.owner.as_ref() == Some(&self.owner))
        {
            self.stream = None;
            self.guard = None;
            self.intake.clear();
            self.origins.clear();
            return Ok(());
        }
        if self.stream.is_none() {
            let file = lock(&format!("gateway-{}.lock", self.account.bot))?;
            match file.try_lock() {
                Ok(()) => {
                    self.stream = Some(Stream {
                        _guard: file,
                        gateway: Gateway::connect(self.account.clone()),
                        ready: false,
                    })
                }
                Err(std::fs::TryLockError::WouldBlock) => (),
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        if self.stream.is_some() {
            if self.intake.len() > subscriptions.len() {
                self.intake.retain(|id, _| {
                    subscriptions
                        .iter()
                        .any(|s| &s.id == id && s.state == State::Listening)
                });
            }
            self.drain_gateway(&mut subscriptions)?;
        }
        // A process can own the shared Gateway without owning a subscription's
        // desktop identity. Only its foreground owner may dispatch the inbox.
        if Instant::now() >= self.next_delivery && self.stream.as_ref().is_none_or(|s| s.ready) {
            subscriptions.retain(|s| s.owner.as_ref() == Some(&self.owner));
            self.next_delivery = Instant::now()
                + if self.stream.is_some() {
                    Duration::from_secs(2)
                } else {
                    Duration::from_millis(400)
                };
            self.schedule(&mut subscriptions, Self::flush)?;
        }
        Ok(())
    }

    fn schedule(
        &mut self,
        subscriptions: &mut [Subscription],
        mut deliver: impl FnMut(&mut Self, &mut Subscription) -> Result<()>,
    ) -> Result<()> {
        // A busy source must not take every slot for its conversation. Only
        // confirmed deliveries change the order, so idle bindings cost no slot.
        subscriptions.sort_by_key(|s| s.last_delivery);
        let mut sent = std::collections::HashSet::new();
        for sub in subscriptions {
            if sub.state != State::Listening
                || sub.collection.is_some()
                || sent.contains(&sub.spec.conversation)
            {
                continue;
            }
            let before = sub.last_delivery;
            if let Err(e) = deliver(self, sub) {
                self.suspend(sub, e)?;
            }
            if before != sub.last_delivery {
                sent.insert(sub.spec.conversation.clone());
            }
        }
        Ok(())
    }

    /// Apply a bounded group of dispatches before scheduling any delivery.
    fn drain_gateway(&mut self, subscriptions: &mut [Subscription]) -> Result<()> {
        for _ in 0..64 {
            let stream = self.stream.as_mut().unwrap();
            match stream.gateway.events.try_recv() {
                Ok(Event::Ready) => {
                    stream.ready = true;
                    self.permissions.clear();
                    self.topics.clear();
                }
                Ok(Event::Resumed) => {
                    // A resumed session replays missed events without another guild snapshot.
                    stream.ready = true;
                    self.permissions.clear();
                }
                Ok(Event::Reconnecting) => {
                    stream.ready = false;
                }
                Ok(Event::Gap) => {
                    for s in subscriptions
                        .iter_mut()
                        .filter(|s| s.state == State::Listening)
                    {
                        s.gap = true;
                        self.catalog.save(s)?;
                    }
                }
                Ok(Event::Stopped(reason)) => {
                    for sub in subscriptions
                        .iter_mut()
                        .filter(|s| s.state == State::Listening)
                    {
                        sub.block(reason);
                        self.catalog.save(sub)?;
                    }
                    self.stream = None;
                    return Ok(());
                }
                Ok(Event::Dispatch { kind, data }) => {
                    if matches!(kind.as_str(), "GUILD_CREATE" | "THREAD_LIST_SYNC")
                        && let Some(threads) = data["threads"].as_array()
                    {
                        for thread in threads {
                            if let Ok(t) =
                                serde_json::from_value::<crate::routing::Topic>(thread.clone())
                                && t.public()
                            {
                                self.topics.insert(t.id, t);
                            }
                        }
                    }
                    if matches!(kind.as_str(), "THREAD_CREATE" | "THREAD_UPDATE")
                        && let Ok(t) = serde_json::from_value::<crate::routing::Topic>(data.clone())
                        && t.public()
                    {
                        self.topics.insert(t.id, t);
                    }
                    if matches!(kind.as_str(), "THREAD_DELETE" | "CHANNEL_DELETE")
                        && let Ok(id) = serde_json::from_value::<Id>(data["id"].clone())
                    {
                        self.topics.remove(&id);
                        for sub in subscriptions.iter_mut() {
                            if sub.spec.channel == id {
                                self.suspend(sub, Error::Access(access::Error::Access))?;
                            } else {
                                self.catalog.store.forget(&sub.at(id))?;
                            }
                        }
                    }
                    if matches!(
                        kind.as_str(),
                        "CHANNEL_UPDATE"
                            | "CHANNEL_DELETE"
                            | "GUILD_ROLE_UPDATE"
                            | "GUILD_ROLE_DELETE"
                            | "GUILD_MEMBER_UPDATE"
                            | "GUILD_DELETE"
                    ) {
                        self.permissions.clear();
                    }
                    if !kind.starts_with("MESSAGE_") {
                        continue;
                    }
                    let key = |name: &str| serde_json::from_value::<Id>(data[name].clone()).ok();
                    let (Some(guild), Some(channel)) = (key("guild_id"), key("channel_id")) else {
                        continue;
                    };
                    let ids: Vec<Id> = if kind == "MESSAGE_DELETE_BULK" {
                        serde_json::from_value(data["ids"].clone())?
                    } else if let Some(id) = key("id") {
                        vec![id]
                    } else {
                        continue;
                    };
                    let mut selected = std::collections::BTreeMap::<usize, Vec<Id>>::new();
                    for id in ids {
                        // A forum starter and its thread have the same ID, even when
                        // MESSAGE_CREATE is the first event the bot receives.
                        if kind == "MESSAGE_CREATE"
                            && channel == id
                            && !self.resolve_starter(
                                subscriptions,
                                guild,
                                channel,
                                Account::bot_get,
                            )?
                        {
                            continue;
                        }
                        for i in crate::routing::targets(
                            subscriptions,
                            guild,
                            channel,
                            id,
                            self.topics.get(&channel),
                        ) {
                            selected.entry(i).or_default().push(id);
                        }
                    }
                    for (i, ids) in selected {
                        let mut raw = data.clone();
                        if kind == "MESSAGE_DELETE_BULK" {
                            raw["ids"] = json!(ids);
                        }
                        self.route_dispatch(&mut subscriptions[i], &kind, &raw)?;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.stream = None;
                    return Err(Error::Invalid);
                }
            }
        }
        Ok(())
    }

    fn route_dispatch(&mut self, sub: &mut Subscription, kind: &str, data: &Value) -> Result<()> {
        // The foreground owner may claim and then acknowledge a batch while
        // another process drains the Gateway. Retry only the same live grant.
        for _ in 0..3 {
            match self.accept(sub, kind, data, Account::bot_get) {
                Ok(()) => return self.catalog.enforce_capacity(sub),
                Err(Error::Conflict | Error::Storage(crate::storage::Error::StaleBinding)) => {
                    let fresh = match self.catalog.get(&sub.id) {
                        Err(Error::Denied) => return Ok(()),
                        other => other?,
                    };
                    if fresh.version == sub.version
                        || fresh.state != State::Listening
                        || fresh.owner != sub.owner
                        || fresh.spec != sub.spec
                        || fresh.collection.is_some()
                        || sub.collection.is_some()
                    {
                        return Ok(());
                    }
                    *sub = fresh;
                }
                Err(e) => return self.suspend(sub, e),
            }
        }
        sub.gap = true;
        self.catalog.save(sub)
    }

    /// Resolve metadata without fetching or replaying the first message body.
    fn resolve_starter(
        &mut self,
        subscriptions: &mut [Subscription],
        guild: Id,
        channel: Id,
        fetch: fn(&Account, &str) -> access::Result<Value>,
    ) -> Result<bool> {
        let interested = |s: &Subscription| {
            s.state == State::Listening
                && s.spec.guild == guild
                && (s.spec.channel == channel || s.spec.config.scope.include_public_threads)
        };
        if !subscriptions.iter().any(interested) {
            return Ok(false);
        }
        match self.public_topic(guild, channel, fetch) {
            Ok(_) => Ok(true),
            Err(Error::Denied | Error::Access(access::Error::Access)) => Ok(false),
            Err(_) => {
                // The parent is unknown on lookup failure. Keep sibling listeners
                // alive and report the potential gap instead of guessing a route.
                for sub in subscriptions.iter_mut().filter(|s| interested(s) && !s.gap) {
                    sub.gap = true;
                    match self.catalog.save(sub) {
                        Ok(()) | Err(Error::Conflict) => {}
                        Err(e) => return Err(e),
                    }
                }
                Ok(false)
            }
        }
    }

    fn suspend(&mut self, sub: &mut Subscription, error: Error) -> Result<()> {
        if matches!(
            error,
            Error::Conflict | Error::Storage(crate::storage::Error::StaleBinding)
        ) {
            return Ok(());
        }
        let revoke = matches!(
            error,
            Error::Access(access::Error::Access | access::Error::Unauthorized)
        );
        sub.block(&error.to_string());
        self.catalog.save(sub)?;
        if revoke {
            self.catalog.clear(sub)?;
        }
        Ok(())
    }

    fn retract_member_message(
        &mut self,
        sub: &Subscription,
        channel: Id,
        message_id: Id,
    ) -> Result<()> {
        let binding = sub.at(channel);
        let key = crate::message::MessageKey {
            bot_id: sub.bot,
            guild_id: sub.spec.guild,
            channel_id: channel,
            message_id,
        };
        if self.catalog.store.lookup(&binding, key)?.is_none() {
            return Ok(());
        }
        let event = crate::message::Observation {
            key,
            position: self.catalog.next_position()?,
            received_at: now(),
            change: crate::message::Change::MembershipLost,
        };
        self.catalog.store.ingest_guarded(
            [(&binding, &sub.spec.config, event)],
            Some((&sub.id, sub.version)),
        )?;
        Ok(())
    }

    fn accept(
        &mut self,
        sub: &Subscription,
        kind: &str,
        data: &Value,
        fetch: fn(&Account, &str) -> access::Result<Value>,
    ) -> Result<()> {
        self.allowed(sub.spec.guild, sub.spec.channel)?;
        let channel = serde_json::from_value(data["channel_id"].clone())?;
        let topic = self.topics.get(&channel);
        if channel != sub.spec.channel
            && !topic.is_some_and(|t| {
                t.public() && t.parent_id == sub.spec.channel && t.guild_id == sub.spec.guild
            })
        {
            return Err(Error::Denied);
        }
        if kind == "MESSAGE_CREATE" && !sub.spec.selection.accepts(topic, data) {
            self.intake.insert(sub.id.clone(), "outside_selection");
            return Ok(());
        }
        let mut raw = data.clone();
        if matches!(kind, "MESSAGE_CREATE" | "MESSAGE_UPDATE") {
            if kind == "MESSAGE_UPDATE" && sub.spec.config.role_filters().next().is_some() {
                // An edit can omit its author. Resolve only a previously enrolled
                // message, never a member from an unrelated or pre-start edit.
                let key = crate::message::MessageKey {
                    bot_id: sub.bot,
                    guild_id: sub.spec.guild,
                    channel_id: channel,
                    message_id: serde_json::from_value(raw["id"].clone())?,
                };
                let Some(prior) = self.catalog.store.lookup(&sub.at(channel), key)? else {
                    return Ok(());
                };
                if let Some(message) = prior.message() {
                    match message.author {
                        crate::message::Author::User { id }
                        | crate::message::Author::Bot { id } => raw["author"] = json!({"id":id}),
                        crate::message::Author::Webhook { webhook_id } => {
                            raw["webhook_id"] = json!(webhook_id)
                        }
                    }
                } else {
                    raw["author"] = Value::Null;
                }
            }
            match self.project_message(&sub.spec, &mut raw, fetch) {
                Err(Error::Access(access::Error::MemberGone)) => {
                    return self.retract_member_message(
                        sub,
                        channel,
                        serde_json::from_value(raw["id"].clone())?,
                    );
                }
                other => other?,
            }
        }
        let mut events = crate::discord::Channel {
            channel,
            ..sub.source()
        }
        .observations(kind, &raw, self.catalog.next_position()?, now())
        .map_err(|_| Error::Invalid)?;
        if self.catalog.get(&sub.id)?.version != sub.version || sub.state != State::Listening {
            return Err(Error::Conflict);
        }
        let binding = sub.at(channel);
        if let Some(collection) = &sub.collection {
            if now() >= collection.until || !sub.owner.as_deref().is_some_and(is_alive) {
                return Err(Error::Conflict);
            }
            // Unknown deletes would allocate tombstones outside the approved
            // budget. Only enrolled messages need a withdrawal in this mode.
            if matches!(kind, "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK") {
                let mut known = Vec::new();
                for event in events {
                    if self.catalog.store.lookup(&binding, event.key)?.is_some() {
                        known.push(event);
                    }
                }
                events = known;
            }
        }
        let decisions = self.catalog.store.ingest_guarded(
            events.into_iter().map(|e| (&binding, &sub.spec.config, e)),
            Some((&sub.id, sub.version)),
        )?;
        use crate::inbox::Decision;
        let outcome = if decisions.contains(&Decision::Pending) {
            "queued"
        } else if decisions.contains(&Decision::Cancel) {
            "withdrawn"
        } else if kind == "MESSAGE_CREATE" {
            "filtered_or_unchanged"
        } else {
            "ignored"
        };
        self.intake.insert(sub.id.clone(), outcome);
        if sub.spec.config.delivery.mode != Mode::OnDemand
            && decisions.contains(&crate::inbox::Decision::Pending)
        {
            self.next_delivery = Instant::now();
        }
        if decisions.contains(&crate::inbox::Decision::NeedSnapshot) {
            let id: Id = serde_json::from_value(data["id"].clone())?;
            self.validate_source(sub, channel, id)?;
            let fresh = match fetch(&self.account, &format!("channels/{channel}/messages/{id}")) {
                Ok(fresh) => fresh,
                Err(access::Error::MessageGone) => {
                    return self.accept(sub, "MESSAGE_DELETE", data, fetch);
                }
                Err(e) => return Err(e.into()),
            };
            if fresh["id"] != id.to_string() {
                return Err(Error::Invalid);
            }
            return self.accept(sub, "MESSAGE_CREATE", &fresh, fetch);
        }
        Ok(())
    }

    fn flush(&mut self, sub: &mut Subscription) -> Result<()> {
        self.allowed(sub.spec.guild, sub.spec.channel)?;
        if sub.spec.config.delivery.mode == Mode::OnDemand {
            return Ok(());
        }
        let host = Host::resolve(&sub.spec.conversation)?;
        let capabilities = host.capabilities();
        if !capabilities.automatic || !capabilities.receipts {
            return Err(Failure::InvalidTarget.into());
        }
        let adapter = host.adapter().ok_or(Failure::InvalidTarget)?;
        self.send_pending(sub, adapter, is_alive)
    }

    fn send_pending(
        &mut self,
        sub: &mut Subscription,
        adapter: &dyn Adapter,
        mut alive: impl FnMut(&str) -> bool,
    ) -> Result<()> {
        if sub.state != State::Listening || !sub.owner.as_deref().is_some_and(&mut alive) {
            return Err(Error::Denied);
        }
        if sub.in_flight.is_some() {
            return Err(Error::Uncertain);
        }
        let entries = self.catalog.pending(sub)?;
        if entries.is_empty() {
            return Ok(());
        }
        // Do not open desktop tools while a batch waits for its deadline.
        let prepare = |state| {
            delivery::prepare(
                &sub.id,
                &entries,
                &sub.spec.config,
                state,
                now(),
                &sub.spec.task,
                false,
            )
        };
        let Some(mut batch) = prepare(crate::inbox::HostState::Idle)? else {
            return Ok(());
        };
        let mut session = adapter.attach(
            &sub.spec.conversation,
            sub.last_turn.as_deref(),
            self.origins.get(&sub.id).map(String::as_str),
        )?;
        if session.state != crate::inbox::HostState::Idle {
            let Some(ready) = prepare(session.state)? else {
                return Ok(());
            };
            batch = ready;
        }
        if sub.spec.config.attachments.mode == crate::config::AttachmentMode::Automatic {
            batch.include_files(&sub.spec, |file, revision, size, mime| {
                if !sub.owner.as_deref().is_some_and(&mut alive) {
                    return Err(Error::Denied);
                }
                let (channel, message) = (file.channel, file.message);
                match self.fetch_attachment(sub, file, Some((revision, size, mime))) {
                    Err(Error::Access(access::Error::MemberGone)) => {
                        self.retract_member_message(sub, channel, message)?;
                        Err(Error::Conflict)
                    }
                    Err(Error::Access(access::Error::MessageGone)) => {
                        self.accept(
                            sub,
                            "MESSAGE_DELETE",
                            &json!({"channel_id":channel,"id":message}),
                            Account::bot_get,
                        )?;
                        Err(Error::Conflict)
                    }
                    result => result,
                }
            })?;
        }
        if !sub.owner.as_deref().is_some_and(alive) {
            return Err(Error::Denied);
        }
        sub.in_flight = Some(batch.receipt.clone());
        self.catalog.save(sub)?;
        match batch.send(session.receiver.as_mut(), &sub.spec.task) {
            Ok(turn) => {
                self.catalog.acknowledge(sub, &batch.receipt)?;
                sub.in_flight = None;
                sub.last_turn = Some(turn);
                sub.last_delivery = Some(now());
                self.catalog.save(sub)
            }
            Err(Failure::Busy) => {
                sub.in_flight = None;
                self.catalog.save(sub)
            }
            Err(failure) => {
                if failure != Failure::Uncertain {
                    sub.in_flight = None;
                }
                Err(failure.into())
            }
        }
    }

    pub(crate) fn listener_status(&self, sub: &Subscription) -> &'static str {
        if sub.state != State::Listening {
            return "inactive";
        }
        if sub.owner.as_ref() != Some(&self.owner) {
            return "other_process";
        }
        match &self.stream {
            Some(stream) if stream.ready => "ready",
            Some(_) => "connecting",
            None => "awaiting_gateway",
        }
    }

    /// Check the approved route without sending a test message. Discard any
    /// desktop history inspected by the adapter before returning the result.
    pub(crate) fn diagnose(&mut self, sub: &Subscription, caller: &str) -> Result<Value> {
        use crate::inbox::HostState;
        self.permissions.remove(&sub.spec.guild);
        self.topics.remove(&sub.spec.channel);
        let source = match self.allowed(sub.spec.guild, sub.spec.channel) {
            Ok(source) => json!({"visible":true,"history":source.history}),
            Err(e) => json!({"visible":false,"reason":e.to_string()}),
        };
        let target = if sub.spec.config.delivery.mode == Mode::OnDemand || sub.collection.is_some()
        {
            "not_required".to_string()
        } else {
            let host = Host::resolve(&sub.spec.conversation)?;
            let adapter = host.adapter().ok_or(Failure::InvalidTarget)?;
            match adapter.attach(
                &sub.spec.conversation,
                sub.last_turn.as_deref(),
                Some(caller),
            ) {
                Ok(session) => match session.state {
                    HostState::Idle => "idle",
                    HostState::EligibleTurn => "eligible_turn",
                    HostState::UnrelatedTurn => "busy",
                    HostState::Blocked => "blocked",
                }
                .to_string(),
                Err(error) => error.to_string(),
            }
        };
        Ok(
            json!({"status":"ok","source":source,"target":target,"listener":self.listener_status(sub),
            "state":sub.state,"reason":sub.reason,"gap":sub.gap,"last_delivery":sub.last_delivery,
            "uncertain":sub.in_flight.is_some(),"pending":self.catalog.count(sub)?,
            "pending_range":self.catalog.pending_range(sub)?,"last_intake":self.intake.get(&sub.id)}),
        )
    }

    pub fn status(&self, conversation: Option<&str>) -> Result<Value> {
        let mut rows = Vec::new();
        for sub in self.list(conversation)? {
            let pending = self.catalog.count(&sub)?;
            let (used, capacity) = if let Some(c) = &sub.collection {
                (self.catalog.retained(&sub)?, c.max_records)
            } else {
                (pending, sub.spec.config.delivery.max_pending_messages.get())
            };
            let warning = used >= capacity - capacity / 5;
            let owned_here = sub.owner.as_ref() == Some(&self.owner);
            let host = Host::resolve(&sub.spec.conversation).ok().map(Host::key);
            let pending_range = if pending > 0 && sub.reason.is_some() {
                self.catalog.pending_range(&sub)?
            } else {
                None
            };
            rows.push(json!({"subscription":sub,"host":host,"pending":pending,"pending_range":pending_range,
                "capacity_warning":warning,"listener":self.listener_status(&sub),"owned_here":owned_here}));
        }
        Ok(
            json!({"bot":self.account.name,"bot_id":self.account.bot,"subscriptions":rows,
            "temporary":self.temporary,"hosts":Host::ALL.map(Host::capabilities),
            "connection":match &self.stream {Some(s) if s.ready=>"ready",Some(_)=>"connecting",None=>"configured"}}),
        )
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn changing_a_later_attachment_discards_the_batch_without_stopping_the_listener() {
        let mut rt = Runtime::open(Account::synthetic(), true).unwrap();
        let spec: Spec =
            serde_json::from_value(json!({"guild":"1","channel":"2","conversation":"feed",
            "config":{"version":1,"delivery":{"mode":"immediate"},
              "attachments":{"mode":"automatic","automatic_types":["text/plain"]}}}))
            .unwrap();
        rt.permissions.insert(
            spec.guild,
            (
                Instant::now(),
                vec![Accessible {
                    id: spec.channel,
                    name: "Posts".into(),
                    kind: 0,
                    history: true,
                }],
            ),
        );
        let saved = rt.catalog.grant(spec).unwrap();
        let mut live = [rt
            .catalog
            .control(&saved.id, 1, Control::Start, "test")
            .unwrap()];
        for id in ["10", "11"] {
            rt.accept(&live[0],"MESSAGE_CREATE",&json!({"id":id,"channel_id":"2","author":{"id":"4"},
                "content":"example","timestamp":"2026-01-01T00:00:00Z","mentions":[],"embeds":[],
                "attachments":[{"id":id,"filename":"note.txt","size":3,"content_type":"text/plain"}]}),
                |_,_|panic!("no lookup needed")).unwrap();
        }
        let mut attempts = 0;
        rt.schedule(&mut live, |r, sub| {
            let entries = r.catalog.pending(sub)?;
            let mut batch = delivery::prepare(
                &sub.id,
                &entries,
                &sub.spec.config,
                crate::inbox::HostState::Idle,
                now(),
                "",
                false,
            )?
            .unwrap();
            batch.include_files(&sub.spec, |file, _, _, _| {
                attempts += 1;
                if attempts == 1 {
                    return Ok(json!({"data":"YWJj"}));
                }
                r.accept(
                    sub,
                    "MESSAGE_DELETE",
                    &json!({"channel_id":file.channel,"id":file.message}),
                    Account::bot_get,
                )?;
                Err(Error::Conflict)
            })?;
            panic!("a conflicting batch must never be submitted")
        })
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(live[0].state, State::Listening);
        assert!(live[0].in_flight.is_none());
        let remaining = rt.catalog.pending(&live[0]).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].key().message_id.to_string(), "10");
    }

    #[test]
    fn timed_collection_cannot_deliver_or_be_extended_by_an_agent() {
        use crate::control::{Caller, invoke};
        let r = Runtime::open(Account::synthetic(), true).unwrap();
        let spec: Spec = serde_json::from_value(
            json!({"guild":"1","channel":"2","conversation":"feed","config":{"version":1}}),
        )
        .unwrap();
        let saved = r.catalog.grant(spec).unwrap();
        let mut runtime = Some(r);
        let caller = Caller::Agent(Some("feed".into()));
        let denied = invoke(
            &mut runtime,
            &caller,
            json!({"op":"collect","id":saved.id,"version":1,"minutes":30,"max_records":10}),
        );
        assert_eq!(denied["status"], "error");
        let mut r = runtime.unwrap();
        for (minutes, max_records) in [(0, 1), (1441, 1), (20, 0), (20, 5001)] {
            assert!(
                r.catalog
                    .control(
                        &saved.id,
                        1,
                        Control::Collect {
                            minutes,
                            max_records
                        },
                        "window"
                    )
                    .is_err()
            );
        }
        let mut sub = r
            .catalog
            .control(
                &saved.id,
                1,
                Control::Collect {
                    minutes: 30,
                    max_records: 1,
                },
                "window",
            )
            .unwrap();
        assert!(
            r.catalog
                .control(&sub.id, sub.version, Control::Resume, "agent")
                .is_err()
        );
        r.schedule(std::slice::from_mut(&mut sub), |_, _| {
            panic!("collection must never submit")
        })
        .unwrap();
        let event = sub
            .source()
            .observations(
                "MESSAGE_CREATE",
                &json!({"id":"4","channel_id":"2","author":{"id":"9"},"content":"pending",
            "timestamp":"2026-01-01T00:00:00Z","attachments":[],"embeds":[],"mentions":[]}),
                1.try_into().unwrap(),
                now(),
            )
            .unwrap()
            .pop()
            .unwrap();
        r.catalog
            .store
            .ingest([(&sub.binding(), &sub.spec.config, event)])
            .unwrap();
        r.catalog.enforce_capacity(&mut sub).unwrap();
        assert_eq!(sub.reason.as_deref(), Some("collection_full"));
        assert!(
            r.catalog
                .control(&sub.id, sub.version, Control::Start, "agent")
                .is_err()
        );
        assert!(r.catalog.pending_range(&sub).unwrap().is_some());
        r.catalog.discard(&sub, false).unwrap();
        let mut expiring = r
            .catalog
            .control(
                &sub.id,
                sub.version + 1,
                Control::Collect {
                    minutes: 30,
                    max_records: 1,
                },
                "window",
            )
            .unwrap();
        expiring.collection.as_mut().unwrap().until = now();
        r.catalog.save(&mut expiring).unwrap();
        let ended = r.list(None).unwrap().pop().unwrap();
        assert_eq!(ended.reason.as_deref(), Some("collection_expired"));
        assert_eq!(ended.state, State::Stopped);
        assert!(ended.collection.is_none() && ended.owner.is_none());
    }

    #[test]
    fn host_exit_and_uncertain_submissions_do_not_consume_pending_work() {
        use crate::hosts::{Conversation, Session};
        use crate::inbox::{Action, HostState};
        struct Probe(bool);
        impl Adapter for Probe {
            fn conversations(
                &self,
                _: Option<&str>,
            ) -> std::result::Result<Vec<Conversation>, Failure> {
                panic!("Sending must not enumerate unrelated destinations")
            }
            fn attach(
                &self,
                address: &str,
                owned: Option<&str>,
                _caller: Option<&str>,
            ) -> std::result::Result<Session, Failure> {
                assert_eq!(address, "analysis");
                assert_eq!(owned, None);
                Ok(Session {
                    state: HostState::Idle,
                    receiver: Box::new(Probe(self.0)),
                })
            }
        }
        impl delivery::Receiver for Probe {
            fn submit(
                &mut self,
                text: &str,
                id: &str,
                action: Action,
            ) -> std::result::Result<String, Failure> {
                assert!(text.contains(id));
                assert_eq!(action, Action::Start);
                if self.0 {
                    Ok("confirmed".into())
                } else {
                    Err(Failure::Uncertain)
                }
            }
        }
        let mut rt = Runtime::open(Account::synthetic(), true).unwrap();
        let spec: Spec =
            serde_json::from_value(json!({"guild":"2","channel":"3","conversation":"analysis",
            "config":{"version":1,"delivery":{"mode":"immediate"}}}))
            .unwrap();
        let grant = rt.catalog.grant(spec).unwrap();
        let mut sub = rt
            .catalog
            .control(&grant.id, grant.version, Control::Start, "owner")
            .unwrap();
        let mut events = sub
            .source()
            .observations(
                "MESSAGE_CREATE",
                &json!({"id":"4","channel_id":"3",
            "author":{"id":"9"},"content":"notice","timestamp":"2026-01-01T00:00:00Z",
            "attachments":[],"embeds":[],"mentions":[]}),
                1.try_into().unwrap(),
                now(),
            )
            .unwrap();
        rt.catalog
            .store
            .ingest([(&sub.binding(), &sub.spec.config, events.pop().unwrap())])
            .unwrap();
        let mut live = [true, false].into_iter();
        assert!(matches!(
            rt.send_pending(&mut sub, &Probe(true), |_| live.next().unwrap()),
            Err(Error::Denied)
        ));
        assert!(sub.in_flight.is_none());
        assert!(matches!(
            rt.send_pending(&mut sub, &Probe(false), |_| true),
            Err(Error::Delivery(Failure::Uncertain))
        ));
        let saved = rt.catalog.get(&sub.id).unwrap();
        assert!(saved.in_flight.is_some());
        assert_eq!(rt.catalog.count(&saved).unwrap(), 1);
        assert!(matches!(
            rt.send_pending(&mut sub, &Probe(true), |_| true),
            Err(Error::Uncertain)
        ));
        // A manager cannot reconcile a receipt still owned by the sender.
        assert!(matches!(
            rt.catalog.resolve_delivery(&mut sub, None),
            Err(Error::Conflict)
        ));
        rt.suspend(&mut sub, Error::Delivery(Failure::Uncertain))
            .unwrap();
        let mut stale = sub.clone();
        let mut runtime = Some(rt);
        let result = crate::control::invoke(
            &mut runtime,
            &crate::control::Caller::Local,
            json!({"op":"resolve","id":sub.id,"version":sub.version}),
        );
        assert_eq!(result["subscription"]["state"], "stopped");
        let mut rt = runtime.unwrap();
        let stopped = rt.catalog.get(&sub.id).unwrap();
        let receipt = stale.in_flight.clone();
        assert!(matches!(
            rt.catalog.resolve_delivery(&mut stale, receipt.as_ref()),
            Err(Error::Conflict)
        ));
        assert_eq!(rt.catalog.count(&stopped).unwrap(), 1);
        let mut active = rt
            .catalog
            .control(&sub.id, stopped.version, Control::Start, "owner")
            .unwrap();
        rt.send_pending(&mut active, &Probe(true), |_| true)
            .unwrap();
        assert_eq!(active.last_turn.as_deref(), Some("confirmed"));
        assert_eq!(rt.catalog.count(&active).unwrap(), 0);
    }
    #[test]
    fn owner_liveness_ends_when_the_lock_handle_closes() {
        let dir = tempfile::tempdir().unwrap();
        let id = "11223344556677881122334455667788";
        let file = File::create(dir.path().join(format!("host-{id}.lock"))).unwrap();
        file.try_lock().unwrap();
        assert!(holds_lock(dir.path(), id));
        assert!(!holds_lock(dir.path(), "../different"));
        drop(file);
        assert!(!holds_lock(dir.path(), id));
    }
    #[test]
    fn a_busy_source_cannot_monopolize_one_conversation() {
        let mut runtime = Runtime::open(Account::synthetic(), true).unwrap();
        for (channel, conversation) in [("3", "a"), ("4", "a"), ("5", "b"), ("6", "a")] {
            let spec = serde_json::from_value(
                json!({"guild":"1","channel":channel,"conversation":conversation,
                "config":{"version":1,"delivery":{"mode":"immediate"}}}),
            )
            .unwrap();
            let s = runtime.catalog.grant(spec).unwrap();
            runtime
                .catalog
                .control(&s.id, s.version, Control::Start, "synthetic")
                .unwrap();
        }
        let mut sent = Vec::new();
        for tick in 1..=4 {
            let mut subs = runtime.catalog.list(None).unwrap();
            runtime
                .schedule(&mut subs, |rt, sub| {
                    let channel = sub.spec.channel.to_string();
                    if channel == "6" {
                        return Ok(());
                    }
                    sent.push((tick, channel));
                    sub.last_delivery = chrono::DateTime::from_timestamp(tick, 0);
                    rt.catalog.save(sub)
                })
                .unwrap();
        }
        let channels = |other: bool| {
            sent.iter()
                .filter(|(_, id)| (id == "5") == other)
                .map(|(_, id)| id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(channels(false), ["3", "4", "3", "4"]);
        assert_eq!(channels(true), ["5", "5", "5", "5"]);
    }

    #[test]
    fn role_restrictions_recheck_edits_and_do_not_forward_roles() {
        let mut rt = Runtime::open(Account::synthetic(), true).unwrap();
        let spec: Spec =
            serde_json::from_value(json!({"guild":"2","channel":"3","conversation":"feed",
            "config":{"version":1,"filter":{"include_role_ids":["17"],"exclude_role_ids":["18"]}}}))
            .unwrap();
        rt.permissions.insert(
            spec.guild,
            (
                Instant::now(),
                vec![Accessible {
                    id: spec.channel,
                    name: "News".into(),
                    kind: 0,
                    history: false,
                }],
            ),
        );
        let saved = rt.catalog.grant(spec).unwrap();
        let live = rt
            .catalog
            .control(&saved.id, 1, Control::Start, "fake")
            .unwrap();
        let message = json!({"id":"4","channel_id":"3","author":{"id":"8"},"content":"old","type":0,
            "member":{"roles":["17","999"]},"timestamp":"2026-01-01T00:00:00Z","attachments":[],"embeds":[],"mentions":[]});
        rt.accept(&live, "MESSAGE_CREATE", &message, |_, _| {
            panic!("membership already supplied")
        })
        .unwrap();
        let page = rt.catalog.read(&live).unwrap();
        assert!(
            page["batch"]["events"][0]["message"]
                .get("role_ids")
                .is_none()
        );
        assert_eq!(
            rt.catalog.pending(&live).unwrap()[0]
                .message()
                .unwrap()
                .role_ids
                .as_ref()
                .unwrap()
                .len(),
            1
        );
        rt.catalog
            .acknowledge(
                &live,
                &serde_json::from_value(page["receipt"].clone()).unwrap(),
            )
            .unwrap();
        let edit = json!({"id":"4","channel_id":"3","content":"new"});
        rt.accept(&live, "MESSAGE_UPDATE", &edit, |_, path| {
            assert_eq!(path, "guilds/2/members/8");
            Ok(json!({"user":{"id":"8"},"roles":["17","18"]}))
        })
        .unwrap();
        let page = rt.catalog.read(&live).unwrap();
        assert_eq!(page["batch"]["events"][0]["type"], "subscription.retract");
        let mut rest = message.clone();
        rest["id"] = json!("5");
        rest.as_object_mut().unwrap().remove("member");
        rt.accept(&live, "MESSAGE_CREATE", &rest, |_, _| {
            Ok(json!({"user":{"id":"8"},"roles":["17"]}))
        })
        .unwrap();
        assert_eq!(rt.catalog.count(&live).unwrap(), 2);
        let lost = json!({"id":"5","channel_id":"3","content":"unavailable"});
        rt.accept(&live, "MESSAGE_UPDATE", &lost, |_, _| {
            Err(access::Error::MemberGone)
        })
        .unwrap();
        assert_eq!(rt.catalog.count(&live).unwrap(), 1);
        assert_eq!(rt.catalog.get(&live.id).unwrap().state, State::Listening);
        assert!(
            page["batch"]["events"][0]["message"]
                .get("content")
                .is_none()
        );
    }

    #[test]
    fn stopping_discards_queued_gateway_events() {
        let mut runtime = Runtime::open(Account::synthetic(), true).unwrap();
        let (tx, gateway) = Gateway::synthetic();
        runtime.stream = Some(Stream {
            gateway,
            _guard: tempfile::tempfile().unwrap(),
            ready: true,
        });
        tx.send(Event::Gap).unwrap();
        runtime.stop();
        assert!(runtime.stream.is_none());
        assert!(tx.send(Event::Ready).is_err());
    }

    #[test]
    fn resumed_stream_retains_thread_routes_and_both_sides_of_replay() {
        let mut runtime = Runtime::open(Account::synthetic(), true).unwrap();
        let spec: Spec = serde_json::from_value(
            json!({"guild":"1","channel":"2","conversation":"reader:feed",
            "config":{"version":1,"delivery":{"mode":"on_demand"}}}),
        )
        .unwrap();
        let parent = Accessible {
            id: spec.channel,
            name: "News".into(),
            kind: 0,
            history: true,
        };
        let guild = spec.guild;
        runtime
            .permissions
            .insert(guild, (Instant::now(), vec![parent.clone()]));
        let saved = runtime.grant(spec).unwrap();
        let mut live = [runtime
            .catalog
            .control(&saved.id, 1, Control::Start, "synthetic")
            .unwrap()];
        let (tx, gateway) = Gateway::synthetic();
        runtime.stream = Some(Stream {
            gateway,
            _guard: tempfile::tempfile().unwrap(),
            ready: true,
        });
        let message = |id: &str| Event::Dispatch {
            kind: "MESSAGE_CREATE".into(),
            data: json!({
                "id":id,"channel_id":"3","guild_id":"1","author":{"id":"9"},"content":id,
                "timestamp":"2026-01-01T00:00:00Z","attachments":[],"mentions":[],"embeds":[]
            }),
        };
        tx.send(Event::Dispatch {
            kind: "THREAD_CREATE".into(),
            data: json!({
                "id":"3","parent_id":"2","guild_id":"1","name":"Updates","type":11
            }),
        })
        .unwrap();
        tx.send(Event::Reconnecting).unwrap();
        tx.send(message("4")).unwrap();
        runtime.drain_gateway(&mut live).unwrap();
        assert!(!runtime.stream.as_ref().unwrap().ready);
        tx.send(Event::Resumed).unwrap();
        runtime.drain_gateway(&mut live).unwrap();
        assert!(runtime.stream.as_ref().unwrap().ready);
        assert!(runtime.permissions.is_empty());
        runtime
            .permissions
            .insert(guild, (Instant::now(), vec![parent]));
        tx.send(message("5")).unwrap();
        runtime.drain_gateway(&mut live).unwrap();
        let page = runtime.catalog.read(&live[0]).unwrap();
        let events = page["batch"]["events"].as_array().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["message"]["id"], "4");
        assert_eq!(events[1]["message"]["id"], "5");
    }

    #[test]
    fn a_forum_starter_can_precede_thread_creation() {
        let mut runtime = Runtime::open(Account::synthetic(), true).unwrap();
        let spec: Spec = serde_json::from_value(json!({
            "guild":"7","channel":"8","conversation":"a","selection":{"posts":"first","post_owner":"9","tags":["10"]},
            "config":{"version":1}
        })).unwrap();
        let guild = spec.guild;
        let channel = "11".to_owned().try_into().unwrap();
        runtime.permissions.insert(
            guild,
            (
                Instant::now(),
                vec![Accessible {
                    id: spec.channel,
                    name: "Forum".into(),
                    kind: 15,
                    history: false,
                }],
            ),
        );
        let saved = runtime.grant(spec).unwrap();
        let mut subs = [runtime
            .catalog
            .control(&saved.id, 1, Control::Start, "synthetic")
            .unwrap()];
        assert!(
            !runtime
                .resolve_starter(&mut subs, guild, channel, |_, _| Ok(json!({
                    "id":"11","guild_id":"7","parent_id":"8","name":"Private","type":12
                })))
                .unwrap()
        );
        assert!(!runtime.topics.contains_key(&channel));
        assert!(
            runtime
                .resolve_starter(&mut subs, guild, channel, |_, path| {
                    assert_eq!(path, "channels/11");
                    Ok(
                        json!({"id":"11","guild_id":"7","parent_id":"8","name":"Post","type":11,
                "owner_id":"9","applied_tags":["10"]}),
                    )
                })
                .unwrap()
        );
        assert_eq!(
            crate::routing::targets(&subs, guild, channel, channel, runtime.topics.get(&channel)),
            [0]
        );
        let raw = json!({"id":"11","channel_id":"11","guild_id":"7","content":"first","author":{"id":"9"},
            "timestamp":"2026-01-01T00:00:00Z","attachments":[],"mentions":[],"embeds":[]});
        for _ in 0..2 {
            assert!(
                runtime
                    .resolve_starter(&mut subs, guild, channel, |_, _| panic!("cached metadata"))
                    .unwrap()
            );
            runtime
                .accept(&subs[0], "MESSAGE_CREATE", &raw, |_, _| {
                    panic!("no backfill")
                })
                .unwrap();
        }
        assert_eq!(runtime.catalog.count(&subs[0]).unwrap(), 1);
        let other = "12".to_string().try_into().unwrap();
        assert!(
            !runtime
                .resolve_starter(&mut subs, guild, other, |_, _| Err(access::Error::Network))
                .unwrap()
        );
        assert!(subs[0].gap);
        assert_eq!(subs[0].state, State::Listening);
    }

    #[test]
    fn a_reader_can_retrieve_its_enrolled_message_without_channel_history() {
        let mut runtime = Runtime::open(Account::synthetic(), true).unwrap();
        let spec: Spec = serde_json::from_value(
            json!({"guild":"1","channel":"2","conversation":"reader:news",
            "selection":{"message":"3"},"config":{"version":1,"delivery":{"mode":"on_demand"}}}),
        )
        .unwrap();
        runtime.permissions.insert(
            spec.guild,
            (
                Instant::now(),
                vec![Accessible {
                    id: spec.channel,
                    name: "News".into(),
                    kind: 0,
                    history: true,
                }],
            ),
        );
        let broken = runtime.apply(spec.clone(), None, |_, _| Ok(json!({"id":"3"})));
        assert!(broken.is_err());
        assert!(runtime.catalog.list(None).unwrap().is_empty());
        let grant=runtime.apply(spec,None,|_,path| {
            assert_eq!(path,"channels/2/messages/3");
            Ok(json!({"id":"3","channel_id":"2","guild_id":"1","content":"enrolled","author":{"id":"9"},
                "timestamp":"2026-01-01T00:00:00Z","attachments":[],"mentions":[],"embeds":[]}))
        }).unwrap();
        assert_eq!(grant.state, State::Stopped);
        assert_eq!(
            runtime.catalog.get(&grant.id).unwrap().version,
            grant.version
        );
        let active = runtime
            .catalog
            .control(&grant.id, grant.version, Control::Start, "synthetic")
            .unwrap();
        let page = runtime.catalog.read(&active).unwrap();
        assert_eq!(page["batch"]["events"][0]["message"]["id"], "3");
        assert_eq!(page["batch"]["events"][0]["message"]["content"], "enrolled");
        assert!(matches!(
            runtime.history(&active, Default::default()),
            Err(Error::Denied)
        ));
    }

    #[test]
    fn edits_cannot_redirect_or_overwrite_live_grants() {
        let mut r = Runtime::open(Account::synthetic(), true).unwrap();
        let spec: Spec = serde_json::from_value(
            json!({"guild":"7","channel":"8","conversation":"a","config":{"version":1}}),
        )
        .unwrap();
        r.permissions.insert(
            spec.guild,
            (
                Instant::now(),
                vec![Accessible {
                    id: spec.channel,
                    name: "News".into(),
                    kind: 5,
                    history: false,
                }],
            ),
        );
        let original = r.grant(spec.clone()).unwrap();
        let mut changed = spec.clone();
        changed.conversation = "b".into();
        assert!(
            r.apply(changed, Some(original.clone()), Account::bot_get)
                .is_err()
        );
        let mut updated = spec.clone();
        updated.config.filter.exclude_keywords.push("draft".into());
        let saved = r
            .apply(updated, Some(original.clone()), Account::bot_get)
            .unwrap();
        assert_eq!(saved.source_name.as_deref(), Some("News"));
        assert_eq!(saved.version, 2);
        assert!(
            r.apply(spec.clone(), Some(original), Account::bot_get)
                .is_err()
        );
        let live = r
            .catalog
            .control(&saved.id, 2, Control::Start, "synthetic")
            .unwrap();
        assert!(r.apply(spec, Some(live), Account::bot_get).is_err());
    }

    #[test]
    fn ingest_is_scoped_to_the_current_binding_version() {
        let mut runtime = Runtime::open(Account::synthetic(), true).unwrap();
        let guild = "7".to_owned().try_into().unwrap();
        let channel = "8".to_owned().try_into().unwrap();
        runtime.permissions.insert(
            guild,
            (
                Instant::now(),
                vec![Accessible {
                    id: channel,
                    name: "Test".into(),
                    kind: 0,
                    history: true,
                }],
            ),
        );
        let sub = runtime
            .grant(Spec {
                selection: Default::default(),
                guild,
                channel,
                conversation: "a".into(),
                task: String::new(),
                config: Config::parse("version=1").unwrap(),
            })
            .unwrap();
        let live = runtime
            .catalog
            .control(&sub.id, sub.version, Control::Start, "synthetic")
            .unwrap();
        let event = json!({"id":"10","guild_id":"7","channel_id":"8","content":"Test","author":{"id":"11"},"timestamp":"2026-01-01T00:00:00Z","attachments":[],"mentions":[],"embeds":[]});
        runtime
            .accept(&live, "MESSAGE_CREATE", &event, Account::bot_get)
            .unwrap();
        let mut old = live.clone();
        let mut live = live;
        live.last_turn = Some("confirmed-turn".into());
        runtime.catalog.save(&mut live).unwrap();
        runtime.next_delivery = Instant::now() + Duration::from_secs(10);
        let mut edited = event.clone();
        edited["content"] = json!("corrected");
        edited["edited_timestamp"] = json!("2026-01-01T00:00:01Z");
        runtime
            .route_dispatch(&mut old, "MESSAGE_UPDATE", &edited)
            .unwrap();
        assert_eq!(old.version, live.version);
        assert!(runtime.next_delivery <= Instant::now());
        assert_eq!(
            runtime.catalog.pending(&sub).unwrap()[0]
                .pending()
                .unwrap()
                .revision,
            2
        );
        let mut filtered = live.clone();
        filtered.spec.config.filter.include_keywords = vec!["visible".into()];
        let mut excluded = event.clone();
        excluded["id"] = json!("19");
        runtime
            .accept(&filtered, "MESSAGE_CREATE", &excluded, Account::bot_get)
            .unwrap();
        runtime
            .accept(&filtered, "MESSAGE_UPDATE", &excluded, |_, _| {
                Err(access::Error::MessageGone)
            })
            .unwrap();
        assert_eq!(
            runtime.catalog.get(&sub.id).unwrap().state,
            State::Listening
        );
        assert_eq!(runtime.catalog.pending(&sub).unwrap().len(), 1);
        let mut selected = live.spec.clone();
        selected.selection.message = Some("10".to_owned().try_into().unwrap());
        runtime.catalog.grant(selected).unwrap();
        assert!(runtime.catalog.pending(&sub).unwrap().is_empty());
        assert_eq!(
            runtime
                .catalog
                .store
                .pending(&sub.binding(), 10)
                .unwrap()
                .len(),
            1
        );
        runtime
            .catalog
            .control(&sub.id, live.version, Control::Pause, "synthetic")
            .unwrap();
        assert!(matches!(
            runtime.accept(&live, "MESSAGE_DELETE", &event, Account::bot_get),
            Err(Error::Conflict)
        ));
        let mut paused = live.clone();
        runtime
            .route_dispatch(&mut paused, "MESSAGE_DELETE", &event)
            .unwrap();
        assert_eq!(
            runtime
                .catalog
                .store
                .pending(&sub.binding(), 10)
                .unwrap()
                .len(),
            1
        );
        let deletion = live
            .source()
            .observations(
                "MESSAGE_DELETE",
                &event,
                runtime.catalog.next_position().unwrap(),
                now(),
            )
            .unwrap()
            .pop()
            .unwrap();
        assert!(matches!(
            runtime.catalog.store.ingest_guarded(
                [(&live.binding(), &live.spec.config, deletion)],
                Some((&live.id, live.version))
            ),
            Err(crate::storage::Error::StaleBinding)
        ));
        assert_eq!(
            runtime
                .catalog
                .store
                .pending(&sub.binding(), 10)
                .unwrap()
                .len(),
            1
        );
    }
}
