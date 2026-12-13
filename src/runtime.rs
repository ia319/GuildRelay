//! A foreground owner drives authorized subscriptions. File locks are released on crashes.
use crate::{
    access::{self, Accessible, Account},
    codex::Codex,
    config::Mode,
    delivery::{self, Failure},
    gateway::{Event, Gateway},
    message::Id,
    relay::{Catalog, Control, Error, Result, Spec, State, Subscription, lock, now},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    io::Write,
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
    owner: String,
    guard: Option<File>,
    stream: Option<Stream>,
    permissions: HashMap<Id, (Instant, Vec<Accessible>)>,
    next_delivery: Instant,
}

fn is_alive(owner: &str) -> bool {
    let Some((pid, _)) = owner.split_once('-') else {
        return false;
    };
    if pid.parse::<u32>().is_err() {
        return false;
    }
    let Ok(file) = lock(&format!("host-{pid}.lock")) else {
        return false;
    };
    if !matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
        return false;
    }
    let Ok(dir) = crate::relay::directory() else {
        return false;
    };
    std::fs::read_to_string(dir.join(format!("host-{pid}.lock"))).is_ok_and(|s| s == owner)
}

impl Runtime {
    pub fn open(account: Account, temporary: bool) -> Result<Self> {
        let catalog = if temporary {
            Catalog::in_memory(&account)?
        } else {
            Catalog::open(&account)?
        };
        let owner = format!(
            "{}-{:032x}",
            std::process::id(),
            u128::from_le_bytes(access::random_key()?[..16].try_into().unwrap())
        );
        Ok(Self {
            account,
            catalog,
            owner,
            guard: None,
            stream: None,
            permissions: HashMap::new(),
            next_delivery: Instant::now(),
        })
    }

    pub fn list(&self, conversation: Option<&str>) -> Result<Vec<Subscription>> {
        let mut subs = self.catalog.list(conversation)?;
        for sub in &mut subs {
            if sub.state == State::Listening && !sub.owner.as_deref().is_some_and(is_alive) {
                sub.state = State::Stopped;
                sub.owner = None;
                sub.last_turn = None;
                sub.reason = Some("host_closed".into());
                self.catalog.save(sub)?;
            }
        }
        Ok(subs)
    }

    fn allowed(&mut self, guild: Id, channel: Id) -> Result<Accessible> {
        if self
            .permissions
            .get(&guild)
            .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(45))
        {
            let channels = self.account.channels(guild)?;
            self.permissions.insert(guild, (Instant::now(), channels));
        }
        self.permissions[&guild]
            .1
            .iter()
            .find(|c| c.id == channel)
            .cloned()
            .ok_or(Error::Access(access::Error::Access))
    }

    pub fn grant(&mut self, spec: Spec) -> Result<Subscription> {
        spec.validate()?;
        let source = self.allowed(spec.guild, spec.channel)?;
        if !matches!(source.kind, 0 | 5) {
            return Err(Error::Invalid);
        }
        self.catalog.grant(spec)
    }

    pub fn control(&mut self, id: &str, version: i64, op: Control) -> Result<Subscription> {
        if matches!(op, Control::Start | Control::Resume) {
            let sub = self.catalog.get(id)?;
            self.allowed(sub.spec.guild, sub.spec.channel)?;
            if self.guard.is_none() {
                let mut file = lock(&format!("host-{}.lock", std::process::id()))?;
                file.try_lock().map_err(|_| Error::Conflict)?;
                file.set_len(0)?;
                file.write_all(self.owner.as_bytes())?;
                file.flush()?;
                self.guard = Some(file);
            }
        }
        self.catalog.control(id, version, op, &self.owner)
    }

    pub fn read(&mut self, sub: &Subscription) -> Result<Value> {
        self.allowed(sub.spec.guild, sub.spec.channel)?;
        if sub.state != State::Listening || !sub.owner.as_deref().is_some_and(is_alive) {
            return Err(Error::Denied);
        }
        self.catalog.read(sub)
    }

    pub fn stop(&mut self) {
        self.stream = None;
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
        let mut subscriptions = self.list(None)?;
        subscriptions.retain(|s| s.state == State::Listening);
        if !subscriptions
            .iter()
            .any(|s| s.owner.as_ref() == Some(&self.owner))
        {
            self.stream = None;
            self.guard = None;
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
                Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        for _ in 0..64 {
            let stream = self.stream.as_mut().unwrap();
            match stream.gateway.events.try_recv() {
                Ok(Event::Ready) => {
                    stream.ready = true;
                    self.permissions.clear();
                }
                Ok(Event::Reconnecting) => {
                    stream.ready = false;
                }
                Ok(Event::Gap) => {
                    for s in &mut subscriptions {
                        s.gap = true;
                        self.catalog.save(s)?;
                    }
                }
                Ok(Event::Stopped(reason)) => {
                    for sub in &mut subscriptions {
                        sub.block(reason);
                        self.catalog.save(sub)?;
                    }
                    self.stream = None;
                    return Ok(());
                }
                Ok(Event::Dispatch { kind, data }) => {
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
                    for sub in &mut subscriptions {
                        if sub.spec.guild != guild || sub.spec.channel != channel {
                            continue;
                        }
                        if let Err(e) = self.accept(sub, &kind, &data) {
                            self.suspend(sub, e)?;
                        }
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.stream = None;
                    return Err(Error::Invalid);
                }
            }
        }
        if Instant::now() >= self.next_delivery && self.stream.as_ref().is_some_and(|s| s.ready) {
            self.next_delivery = Instant::now() + Duration::from_secs(2);
            for sub in &mut subscriptions {
                if sub.state != State::Listening {
                    continue;
                }
                if let Err(e) = self.flush(sub) {
                    self.suspend(sub, e)?;
                }
            }
        }
        Ok(())
    }

    fn suspend(&mut self, sub: &mut Subscription, error: Error) -> Result<()> {
        if matches!(error, Error::Conflict) {
            return Ok(());
        }
        let revoke = matches!(
            error,
            Error::Access(access::Error::Access | access::Error::Unauthorized)
        );
        sub.block(&error.to_string());
        self.catalog.save(sub)?;
        if revoke {
            self.catalog.store.forget(&sub.binding())?;
        }
        Ok(())
    }

    fn accept(&mut self, sub: &Subscription, kind: &str, data: &Value) -> Result<()> {
        self.allowed(sub.spec.guild, sub.spec.channel)?;
        let events = sub
            .source()
            .observations(kind, data, self.catalog.next_position()?, now())
            .map_err(|_| Error::Invalid)?;
        if self.catalog.get(&sub.id)?.version != sub.version || sub.state != State::Listening {
            return Err(Error::Conflict);
        }
        let binding = sub.binding();
        self.catalog
            .store
            .ingest(events.into_iter().map(|e| (&binding, &sub.spec.config, e)))?;
        Ok(())
    }

    fn flush(&mut self, sub: &mut Subscription) -> Result<()> {
        self.allowed(sub.spec.guild, sub.spec.channel)?;
        if sub.spec.config.delivery.mode == Mode::OnDemand {
            return Ok(());
        }
        if sub.in_flight.is_some() {
            return Err(Error::Uncertain);
        }
        let entries = self.catalog.store.pending(&sub.binding(), u32::MAX)?;
        if entries.is_empty() {
            return Ok(());
        }
        let (mut host, state) = Codex::attach(&sub.spec.conversation, sub.last_turn.as_deref())?;
        let Some(batch) = delivery::prepare(
            &sub.id,
            &entries,
            &sub.spec.config,
            state,
            now(),
            &sub.spec.task,
            false,
        )?
        else {
            return Ok(());
        };
        if !sub.owner.as_deref().is_some_and(is_alive) {
            return Err(Error::Denied);
        }
        sub.in_flight = Some(batch.receipt.clone());
        self.catalog.save(sub)?;
        match batch.send(&mut host, &sub.spec.task) {
            Ok(turn) => {
                self.catalog.acknowledge(sub, &batch.receipt)?;
                sub.in_flight = None;
                sub.last_turn = Some(turn);
                sub.last_delivery = Some(now());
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

    pub fn status(&self, conversation: Option<&str>) -> Result<Value> {
        let mut rows = Vec::new();
        for sub in self.list(conversation)? {
            let pending = self.catalog.store.pending(&sub.binding(), u32::MAX)?.len();
            rows.push(json!({"subscription":sub,"pending":pending}));
        }
        Ok(
            json!({"bot":self.account.name,"bot_id":self.account.bot,"subscriptions":rows,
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
        runtime.accept(&live, "MESSAGE_CREATE", &event).unwrap();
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
            runtime.accept(&live, "MESSAGE_DELETE", &event),
            Err(Error::Conflict)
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
