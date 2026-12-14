//! Choose the narrowest local grant per conversation, before applying content filters.
use crate::{
    message::Id,
    relay::{Error, Result, Spec, State, Subscription},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(
    Debug, Copy, Clone, Default, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Posts {
    #[default]
    All,
    First,
    Replies,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Selection {
    pub allow_history: bool,
    pub message: Option<Id>,
    pub replies_to: Option<Id>,
    pub post_owner: Option<Id>,
    pub tags: Vec<Id>,
    pub posts: Posts,
    pub announcement_source: Option<Id>,
    pub embed_fields: Vec<String>,
}

impl Selection {
    pub fn validate(&self) -> Result<()> {
        if (self.message.is_some() && self.replies_to.is_some())
            || self.embed_fields.iter().any(|s| s.trim().is_empty())
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    /// Apply immutable origin constraints on the initial snapshot only. A partial
    /// edit need not repeat the reference, author or announcement flags.
    pub fn accepts(&self, topic: Option<&Topic>, data: &Value) -> bool {
        if self.post_owner.is_some() || !self.tags.is_empty() || self.posts != Posts::All {
            let Some(thread) = topic else {
                return false;
            };
            if self
                .post_owner
                .is_some_and(|id| Some(id) != thread.owner_id)
                || (!self.tags.is_empty()
                    && !self
                        .tags
                        .iter()
                        .any(|tag| thread.applied_tags.contains(tag)))
            {
                return false;
            }
            let first = data["id"] == thread.id.to_string();
            if (first && self.posts == Posts::Replies) || (!first && self.posts == Posts::First) {
                return false;
            }
        }
        if let Some(reply) = self.replies_to
            && (data["type"] != 19 || data["message_reference"]["message_id"] != reply.to_string())
        {
            return false;
        }
        if let Some(channel) = self.announcement_source
            && (data["flags"].as_u64().unwrap_or(0) & 2 == 0
                || data["message_reference"]["channel_id"] != channel.to_string())
        {
            return false;
        }
        true
    }

    pub fn project(&self, data: &mut Value) {
        if self.embed_fields.is_empty() {
            return;
        }
        if let Some(embeds) = data.get_mut("embeds").and_then(Value::as_array_mut) {
            for card in embeds {
                if let Some(fields) = card.get_mut("fields").and_then(Value::as_array_mut) {
                    fields.retain(|f| self.embed_fields.iter().any(|name| f["name"] == *name));
                }
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Topic {
    pub id: Id,
    pub guild_id: Id,
    pub parent_id: Id,
    pub owner_id: Option<Id>,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub applied_tags: Vec<Id>,
}
impl Topic {
    pub fn public(&self) -> bool {
        matches!(self.kind, 10 | 11)
    }
}

pub fn rank(spec: &Spec, guild: Id, channel: Id, message: Id, topic: Option<&Topic>) -> Option<u8> {
    if spec.guild != guild
        || topic.is_some_and(|t| !t.public() || t.guild_id != guild || t.id != channel)
    {
        return None;
    }
    if spec.channel == channel {
        return match spec.selection.message {
            Some(id) if id == message => Some(3),
            Some(_) => None,
            None => Some(2),
        };
    }
    (spec.selection.message.is_none()
        && spec.selection.replies_to.is_none()
        && spec.config.scope.include_public_threads
        && topic.is_some_and(|t| t.parent_id == spec.channel))
    .then_some(1)
}

/// Paused and stopped narrow bindings suppress broader routes to the same target.
pub fn targets(
    subs: &[Subscription],
    guild: Id,
    channel: Id,
    message: Id,
    topic: Option<&Topic>,
) -> Vec<usize> {
    let mut best = HashMap::new();
    for (i, s) in subs.iter().enumerate() {
        let Some(r) = rank(&s.spec, guild, channel, message, topic) else {
            continue;
        };
        let choice = best.entry(&s.spec.conversation).or_insert((r, i));
        if choice.0 < r {
            *choice = (r, i);
        }
    }
    let mut selected: Vec<_> = best
        .into_values()
        .map(|(_, i)| i)
        .filter(|i| subs[*i].state == State::Listening)
        .collect();
    selected.sort_unstable();
    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn id(n: u64) -> Id {
        n.to_string().try_into().unwrap()
    }
    fn topic() -> Topic {
        serde_json::from_value(json!({"id":"20","parent_id":"10","owner_id":"41","type":11,"name":"Issue","guild_id":"1","applied_tags":["9"]})).unwrap()
    }
    fn sub(channel: u64, conversation: &str) -> Subscription {
        let spec = Spec {
            guild: id(1),
            channel: id(channel),
            conversation: conversation.into(),
            selection: Selection::default(),
            task: String::new(),
            config: crate::config::Config::parse("version=1").unwrap(),
        };
        Subscription {
            source_name: None,
            id: channel.to_string(),
            version: 1,
            spec,
            account: id(5),
            bot: id(6),
            state: State::Listening,
            collection: None,
            owner: None,
            reason: None,
            last_turn: None,
            in_flight: None,
            last_delivery: None,
            gap: false,
        }
    }
    #[test]
    fn a_narrow_pause_does_not_leak_through_the_parent() {
        let mut t = topic();
        let mut subs = [sub(10, "a"), sub(20, "a"), sub(10, "b")];
        assert_eq!(targets(&subs, id(1), id(20), id(31), Some(&t)), vec![1, 2]);
        subs[1].state = State::Paused;
        assert_eq!(targets(&subs, id(1), id(20), id(31), Some(&t)), vec![2]);
        t.kind = 12;
        assert!(targets(&subs, id(1), id(20), id(31), Some(&t)).is_empty());
    }
    #[test]
    fn post_ownership_is_distinct_from_reply_authorship() {
        let mut filter = Selection {
            post_owner: Some(id(41)),
            tags: vec![id(9)],
            posts: Posts::Replies,
            ..Selection::default()
        };
        let reply = json!({"id":"21","author":{"id":"72"}});
        assert!(filter.accepts(Some(&topic()), &reply));
        assert!(!filter.accepts(Some(&topic()), &json!({"id":"20"})));
        filter.tags = vec![id(99)];
        assert!(!filter.accepts(Some(&topic()), &reply));
    }
    #[test]
    fn announcements_and_manual_forwards_do_not_match_the_same_rule() {
        let filter = Selection {
            announcement_source: Some(id(3)),
            ..Selection::default()
        };
        let mut data = json!({"flags":2,"message_reference":{"channel_id":"3"}});
        assert!(filter.accepts(None, &data));
        data["flags"] = json!(0);
        assert!(!filter.accepts(None, &data));
    }
    #[test]
    fn an_exact_message_wins_over_its_channel() {
        let mut subs = [sub(20, "a"), sub(20, "a")];
        subs[1].spec.selection.message = Some(id(51));
        assert_eq!(targets(&subs, id(1), id(20), id(51), None), vec![1]);
        assert_eq!(targets(&subs, id(1), id(20), id(52), None), vec![0]);
    }
}
