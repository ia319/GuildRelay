//! Bounded, explicitly authorized history reads. No Gateway or target side effects.
use crate::{
    delivery,
    discord::Channel,
    inbox::{Decision, Entry},
    message::Id,
    relay::{Error, Result, State, Subscription, now},
    routing::{self, Topic},
    runtime::Runtime,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use url::Url;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub limit: Option<usize>,
    pub before: Option<Id>,
    pub after: Option<Id>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    pub link: Option<String>,
    pub channel: Option<Id>,
}

/// Accept canonical server/channel and message links without following redirects.
pub fn discord_link(input: &str) -> Result<(Id, Id, Option<Id>)> {
    let url = Url::parse(input).map_err(|_| Error::Invalid)?;
    if url.scheme() != "https"
        || !matches!(
            url.host_str(),
            Some("discord.com" | "www.discord.com" | "canary.discord.com" | "ptb.discord.com")
        )
    {
        return Err(Error::Invalid);
    }
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    if !matches!(parts.as_slice(), ["channels", _, _] | ["channels", _, _, _]) {
        return Err(Error::Invalid);
    }
    let id = |s: &str| Id::try_from(s.to_string()).map_err(|_| Error::Invalid);
    Ok((
        id(parts[1])?,
        id(parts[2])?,
        parts.get(3).map(|s| id(s)).transpose()?,
    ))
}

fn number(id: Id) -> u64 {
    id.to_string().parse().expect("validated decimal ID")
}

impl Runtime {
    pub(crate) fn validate_source(
        &mut self,
        sub: &Subscription,
        channel: Id,
        message: Id,
    ) -> Result<()> {
        let info = self.allowed(sub.spec.guild, channel)?;
        if !info.history {
            return Err(Error::Denied);
        }
        let all = self.catalog.list(Some(&sub.spec.conversation))?;
        if !matches_scope(&all, sub, channel, message, self.topics.get(&channel)) {
            return Err(Error::Denied);
        }
        Ok(())
    }

    /// Use the parent as the authorization boundary for public forum posts.
    fn history_sources(&mut self, sub: &Subscription) -> Result<(Vec<Id>, bool)> {
        let s = &sub.spec;
        let info = self.allowed(s.guild, s.channel)?;
        if !info.history {
            return Err(Error::Denied);
        }
        let mut ids = Vec::new();
        if !matches!(info.kind, 15 | 16) {
            ids.push(s.channel);
        }
        if !s.config.scope.include_public_threads
            || matches!(info.kind, 10 | 11)
            || s.selection.message.is_some()
            || s.selection.replies_to.is_some()
        {
            return Ok((ids, false));
        }
        let active = self
            .account
            .bot_get(&format!("guilds/{}/threads/active", s.guild))?;
        let archived = self.account.bot_get(&format!(
            "channels/{}/threads/archived/public?limit=100",
            s.channel
        ))?;
        let mut partial = archived["has_more"] == true;
        for page in [active, archived] {
            for raw in page["threads"].as_array().ok_or(Error::Invalid)? {
                let Ok(t) = serde_json::from_value::<Topic>(raw.clone()) else {
                    partial = true;
                    continue;
                };
                if t.public()
                    && t.guild_id == s.guild
                    && t.parent_id == s.channel
                    && !ids.contains(&t.id)
                {
                    if ids.len() >= 20 {
                        partial = true;
                        continue;
                    }
                    ids.push(t.id);
                    self.topics.insert(t.id, t);
                }
            }
        }
        Ok((ids, partial))
    }

    pub fn history(&mut self, sub: &Subscription, query: Query) -> Result<Value> {
        if !sub.spec.selection.allow_history || sub.state == State::Blocked {
            return Err(Error::Denied);
        }
        let limit = query.limit.unwrap_or(20);
        let cutoff = query.until.unwrap_or_else(now).min(now());
        if !(1..=100).contains(&limit)
            || query.since.is_some_and(|t| t >= cutoff)
            || query
                .before
                .zip(query.after)
                .is_some_and(|(b, a)| number(b) <= number(a))
        {
            return Err(Error::Invalid);
        }
        let mut partial = false;
        let mut exact = sub.spec.selection.message;
        let mut sources = if let Some(link) = &query.link {
            let (g, c, id) = discord_link(link)?;
            if g != sub.spec.guild || id.is_none() {
                return Err(Error::Denied);
            }
            exact = id;
            vec![c]
        } else if let Some(c) = query.channel {
            vec![c]
        } else {
            let (ids, gap) = self.history_sources(sub)?;
            partial = gap;
            ids
        };
        let all = self.catalog.list(Some(&sub.spec.conversation))?;
        let mut matches = BTreeMap::new();
        let mut scanned = 0;
        for channel in sources.drain(..) {
            let info = self.allowed(sub.spec.guild, channel)?;
            let topic = self.topics.get(&channel).cloned();
            if !info.history
                || (channel != sub.spec.channel
                    && (!topic
                        .as_ref()
                        .is_some_and(|t| t.parent_id == sub.spec.channel)
                        || !sub.spec.config.scope.include_public_threads))
            {
                return Err(Error::Denied);
            }
            if let Some(id) = exact {
                self.validate_source(sub, channel, id)?;
            }
            let mut before = query.before;
            let mut accepted = 0;
            for page in 0..3 {
                let items = if let Some(id) = exact {
                    vec![
                        self.account
                            .bot_get(&format!("channels/{channel}/messages/{id}"))?,
                    ]
                } else {
                    let suffix = before.map(|id| format!("&before={id}")).unwrap_or_default();
                    let value = self
                        .account
                        .bot_get(&format!("channels/{channel}/messages?limit=100{suffix}"))?;
                    value.as_array().cloned().ok_or(Error::Invalid)?
                };
                let count = items.len();
                let mut finished = false;
                for (index, mut item) in items.into_iter().enumerate() {
                    scanned += 1;
                    let id: Id = serde_json::from_value(item["id"].clone())?;
                    let ts: DateTime<Utc> = serde_json::from_value(item["timestamp"].clone())?;
                    if query.since.is_some_and(|from| ts < from)
                        || query.after.is_some_and(|a| number(id) <= number(a))
                    {
                        finished = true;
                        break;
                    }
                    if before.is_some_and(|b| number(id) >= number(b)) {
                        continue;
                    }
                    before = Some(id);
                    if ts > cutoff || !sub.spec.selection.accepts(topic.as_ref(), &item) {
                        continue;
                    }
                    if !matches_scope(&all, sub, channel, id, topic.as_ref()) {
                        continue;
                    }
                    match self.project_message(
                        &sub.spec,
                        &mut item,
                        crate::access::Account::bot_get,
                    ) {
                        Err(Error::Access(crate::access::Error::MemberGone)) => continue,
                        other => other?,
                    }
                    let source = Channel {
                        channel,
                        ..sub.source()
                    };
                    let Some(obs) = source
                        .observations("MESSAGE_CREATE", &item, 1.try_into().unwrap(), now())
                        .map_err(|_| Error::Invalid)?
                        .pop()
                    else {
                        continue;
                    };
                    // Never replace a live record, including a tombstone, with a REST snapshot.
                    if let Some(known) = self.catalog.store.lookup(&sub.at(channel), obs.key)?
                        && (known.message().is_none() || sub.state == State::Listening)
                    {
                        continue;
                    }
                    let mut e = Entry::new(obs.key);
                    if e.observe(&sub.spec.config, obs) == Decision::Pending {
                        matches.insert(number(id), delivery::render(&e).unwrap());
                        accepted += 1;
                    }
                    if accepted >= limit {
                        partial |= count == 100 || index + 1 < count;
                        break;
                    }
                }
                if finished || count < 100 || accepted >= limit || exact.is_some() {
                    break;
                }
                if page == 2 {
                    partial = true;
                }
            }
        }
        if self.catalog.get(&sub.id)?.version != sub.version {
            return Err(Error::Conflict);
        }
        let more = matches.len() > limit || partial;
        let events = matches
            .into_values()
            .rev()
            .take(limit)
            .rev()
            .collect::<Vec<_>>();
        let cursor = if more {
            events.first().map(|e| e["message"]["id"].clone())
        } else {
            None
        };
        Ok(
            json!({"source":"discord","delivery":{"subscription_id":sub.id,"origin":"history","strategy":"read"},
            "events":events,"cutoff":cutoff,"scanned":scanned,"partial":more,"before":cursor}),
        )
    }
}
fn matches_scope(
    all: &[Subscription],
    sub: &Subscription,
    channel: Id,
    id: Id,
    topic: Option<&Topic>,
) -> bool {
    let Some(rank) = routing::rank(&sub.spec, sub.spec.guild, channel, id, topic) else {
        return false;
    };
    !all.iter().any(|s| {
        s.id != sub.id
            && routing::rank(&s.spec, sub.spec.guild, channel, id, topic).is_some_and(|r| r > rank)
    })
}

#[test]
fn links_do_not_expand_authority() {
    let (g, c, m) = discord_link("https://discord.com/channels/1/2/3").unwrap();
    assert_eq!((number(g), number(c), m.map(number)), (1, 2, Some(3)));
    for link in [
        "https://discord.com/channels/@me/2/3",
        "https://discord.com.invalid/channels/1/2",
        "file:///channels/1/2",
        "https://discord.com/channels/1/2/3/4",
    ] {
        assert!(discord_link(link).is_err());
    }
}
