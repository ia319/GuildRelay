//! Normalized Discord observations. Only the trusted adapter supplies the source and ordering.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use std::num::NonZeroU64;

/// A canonical positive Discord snowflake. JSON numbers could lose precision in a web view.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "String", into = "String")]
pub struct Id(NonZeroU64);

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl TryFrom<String> for Id {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.starts_with(['0', '+']) {
            return Err("expected a canonical Discord ID");
        }
        value.parse().map(Self).map_err(|_| "invalid Discord ID")
    }
}

impl From<Id> for String {
    fn from(id: Id) -> Self {
        id.0.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageKey {
    pub bot_id: Id,
    pub guild_id: Id,
    /// The actual message location, including a thread ID when applicable.
    pub channel_id: Id,
    pub message_id: Id,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Author {
    User { id: Id },
    Bot { id: Id },
    Webhook { webhook_id: Id },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub id: Id,
    pub filename: String,
    pub size: u64,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbedField {
    pub name: String,
    pub value: String,
}

/// Only include fields selected for this feed. Omit volatile preview and fetch metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Embed {
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub fields: Vec<EmbedField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub author: Author,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_type: Option<u16>,
    /// Only roles needed by the local filter. None means membership is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_ids: Option<Vec<Id>>,
    pub created_at: DateTime<Utc>,
    pub edited_at: Option<DateTime<Utc>>,
    /// Empty text is valid for attachment-only messages. Missing content is not empty text.
    pub content: String,
    pub attachments: Vec<Attachment>,
    pub embeds: Vec<Embed>,
    pub mentions: Vec<Id>,
    pub reply_to: Option<Id>,
}

// Serde's default Option conflates a missing field with an explicit null. Only omission
// preserves a value. Present fields must deserialize as their actual type.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// Supplied lists replace the entire corresponding list, including when empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<Id>")]
    pub role_ids: Option<Vec<Id>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub content: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<Attachment>")]
    pub attachments: Option<Vec<Attachment>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<Embed>")]
    pub embeds: Option<Vec<Embed>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<Id>")]
    pub mentions: Option<Vec<Id>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "DateTime<Utc>")]
    pub edited_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "data", deny_unknown_fields)]
pub enum Change {
    #[serde(rename = "message.create")]
    Create(Message),
    #[serde(rename = "message.update")]
    Update(Edit),
    #[serde(rename = "message.delete")]
    Delete,
    /// Local evidence of lost filter eligibility. Never accept it from the wire.
    #[serde(skip)]
    MembershipLost,
}

/// A per-message input. Expand bulk deletions into one observation per affected ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub key: MessageKey,
    /// Monotonic source order across reconnects, not the local receipt time.
    pub position: NonZeroU64,
    pub received_at: DateTime<Utc>,
    pub change: Change,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Content,
    Attachments,
    Embeds,
    Mentions,
    Roles,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Created,
    Updated(Vec<Field>),
    Deleted,
    Unchanged,
    Stale,
    NeedsSnapshot,
    Retracted,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Current {
    #[default]
    Unknown,
    Live(Message),
    Deleted,
}

/// State for one message key. A deletion marker prevents late events from restoring content.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageState {
    position: u64,
    revision: u64,
    current: Current,
}

impl MessageState {
    /// Retain ordering information for a filtered message, but no text or attachments.
    pub(crate) fn discard_content(&mut self) {
        if matches!(self.current, Current::Live(_)) {
            self.current = Current::Unknown;
        }
    }

    pub fn message(&self) -> Option<&Message> {
        match &self.current {
            Current::Live(message) => Some(message),
            _ => None,
        }
    }

    /// Zero before the first accepted observation. Metadata-only changes preserve this value.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Apply an observation for this key. Confirmed deletions take precedence over ordering.
    /// A caller must supply a full baseline before retrying a patch that needs a snapshot.
    pub fn apply(&mut self, position: NonZeroU64, change: Change) -> Effect {
        if matches!(self.current, Current::Deleted) {
            return Effect::Stale;
        }
        if matches!(change, Change::Delete) {
            self.current = Current::Deleted;
            self.position = self.position.max(position.get());
            self.revision += 1;
            return Effect::Deleted;
        }
        if position.get() <= self.position {
            return Effect::Stale;
        }

        let effect = match (&mut self.current, change) {
            (Current::Live(_), Change::MembershipLost) => {
                self.current = Current::Unknown;
                Effect::Retracted
            }
            (Current::Unknown, Change::MembershipLost) => Effect::Unchanged,
            (Current::Unknown, Change::Create(message)) => {
                self.current = Current::Live(message);
                Effect::Created
            }
            (Current::Unknown, Change::Update(_)) => return Effect::NeedsSnapshot,
            (Current::Live(_), Change::Create(_)) => Effect::Unchanged,
            (Current::Live(message), Change::Update(edit)) => {
                // A freshly assigned local position may contain a delayed Discord edit.
                if edit
                    .edited_at
                    .zip(message.edited_at)
                    .is_some_and(|(next, old)| next < old)
                {
                    return Effect::Stale;
                }
                let mut fields = Vec::new();
                if let Some(roles) = edit.role_ids
                    && message.role_ids.as_ref() != Some(&roles)
                {
                    message.role_ids = Some(roles);
                    fields.push(Field::Roles);
                }
                if let Some(text) = edit.content
                    && message.content != text
                {
                    message.content = text;
                    fields.push(Field::Content);
                }
                if let Some(attachments) = edit.attachments {
                    if !message
                        .attachments
                        .iter()
                        .map(|a| a.id)
                        .eq(attachments.iter().map(|a| a.id))
                    {
                        fields.push(Field::Attachments);
                    }
                    message.attachments = attachments;
                }
                if let Some(embeds) = edit.embeds
                    && message.embeds != embeds
                {
                    message.embeds = embeds;
                    fields.push(Field::Embeds);
                }
                if let Some(mentions) = edit.mentions
                    && message.mentions != mentions
                {
                    message.mentions = mentions;
                    fields.push(Field::Mentions);
                }
                if edit.edited_at.is_some() {
                    message.edited_at = edit.edited_at;
                }
                if fields.is_empty() {
                    Effect::Unchanged
                } else {
                    Effect::Updated(fields)
                }
            }
            _ => unreachable!("deletions were handled above"),
        };
        // Remember metadata-only observations too, so an older edit cannot win a replay.
        self.position = position.get();
        if effect != Effect::Unchanged {
            self.revision += 1;
        }
        effect
    }
}
