//! Local defaults and deterministic filtering of normalized messages.

use crate::message::{Author, Field, Id, Message};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    num::NonZeroU32,
    path::Path,
};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Sender {
    User,
    Bot,
    Webhook,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    pub include_author_ids: Vec<Id>,
    pub exclude_author_ids: Vec<Id>,
    pub include_sources: Vec<Sender>,
    pub exclude_sources: Vec<Sender>,
    pub include_keywords: Vec<String>,
    pub exclude_keywords: Vec<String>,
    pub include_attachment_types: Vec<String>,
}

impl Filter {
    /// Match literal, case-sensitive substrings in the message body. Empty lists
    /// impose no restriction. Webhook filters address the webhook's own ID.
    pub fn matches(&self, message: &Message) -> bool {
        let (source, id) = match message.author {
            Author::User { id } => (Sender::User, id),
            Author::Bot { id } => (Sender::Bot, id),
            Author::Webhook { webhook_id } => (Sender::Webhook, webhook_id),
        };
        let contains = |keyword: &String| message.content.contains(keyword);
        let file_matches = self.include_attachment_types.is_empty()
            || message.attachments.iter().any(|a| {
                a.content_type.as_ref().is_some_and(|mime| {
                    self.include_attachment_types.iter().any(|pattern| {
                        pattern.strip_suffix("/*").map_or(mime == pattern, |group| {
                            mime.split_once('/')
                                .is_some_and(|(prefix, _)| prefix == group)
                        })
                    })
                })
            });
        !self.exclude_author_ids.contains(&id)
            && file_matches
            && !self.exclude_sources.contains(&source)
            && !self.exclude_keywords.iter().any(contains)
            && (self.include_author_ids.is_empty() || self.include_author_ids.contains(&id))
            && (self.include_sources.is_empty() || self.include_sources.contains(&source))
            && (self.include_keywords.is_empty() || self.include_keywords.iter().any(contains))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Immediate,
    Batch,
    OnDemand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BusyPolicy {
    Merge,
    Steer,
    Queue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Overflow {
    Preserve,
    Latest,
    Pause,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Delivery {
    pub mode: Mode,
    pub busy_policy: BusyPolicy,
    pub interval_seconds: NonZeroU32,
    pub max_messages_per_batch: NonZeroU32,
    pub max_input_tokens: NonZeroU32,
    pub overflow: Overflow,
    pub max_pending_messages: NonZeroU32,
}

impl Default for Delivery {
    fn default() -> Self {
        Self {
            mode: Mode::Batch,
            busy_policy: BusyPolicy::Merge,
            interval_seconds: NonZeroU32::new(30).unwrap(),
            max_messages_per_batch: NonZeroU32::new(100).unwrap(),
            max_input_tokens: NonZeroU32::new(8000).unwrap(),
            overflow: Overflow::Preserve,
            max_pending_messages: NonZeroU32::new(5000).unwrap(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Scope {
    pub include_public_threads: bool,
    pub include_private_threads: bool,
    pub ignore_self: bool,
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            include_public_threads: true,
            include_private_threads: false,
            ignore_self: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum Trigger {
    #[serde(rename = "message.create")]
    Create,
    #[serde(rename = "message.update")]
    Update,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub event: Trigger,
    #[serde(default)]
    pub changed_fields_any: Vec<Field>,
    #[serde(default)]
    pub filter: Filter,
    pub mode: Mode,
    pub busy_policy: BusyPolicy,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Lifecycle {
    pub mode: Lifetime,
    pub auto_resume: bool,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Lifetime {
    #[default]
    FollowHost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Attachments {
    pub mode: AttachmentMode,
    pub automatic_types: Vec<String>,
    pub max_bytes: u32,
}

impl Default for Attachments {
    fn default() -> Self {
        Self {
            mode: AttachmentMode::OnDemand,
            automatic_types: Vec::new(),
            max_bytes: 65536,
        }
    }
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentMode {
    #[default]
    OnDemand,
    MetadataOnly,
    Automatic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    #[serde(default)]
    pub lifecycle: Lifecycle,
    #[serde(default)]
    pub delivery: Delivery,
    #[serde(default)]
    pub scope: Scope,
    #[serde(default)]
    pub filter: Filter,
    #[serde(default)]
    pub attachments: Attachments,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

impl Config {
    pub fn parse(text: &str) -> io::Result<Self> {
        // The original TOML may contain a misplaced credential. Avoid echoing input lines.
        let settings: Self = toml::from_str(text).map_err(|error: toml::de::Error| {
            let offset = error.span().map_or(0, |s| s.start);
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid configuration at byte {offset}"),
            )
        })?;
        settings.validate()?;
        Ok(settings)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        Self::parse(&fs::read_to_string(path)?)
    }

    /// Replace a validated file atomically within an existing private user directory.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        self.validate()?;
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        let mut output = NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        output.write_all(text.as_bytes())?;
        output.as_file().sync_all()?;
        output.persist(path)?;
        Ok(())
    }

    pub fn validate(&self) -> io::Result<()> {
        let invalid = |reason| io::Error::new(io::ErrorKind::InvalidData, reason);
        if self.version != 1 {
            return Err(invalid("expected configuration version 1"));
        }
        if self.lifecycle.auto_resume || self.scope.include_private_threads {
            return Err(invalid(
                "automatic resume and inherited private threads are disabled",
            ));
        }
        let files = &self.attachments;
        if !(1..=crate::attachment::MAX_BYTES).contains(&u64::from(files.max_bytes))
            || files
                .automatic_types
                .iter()
                .any(|t| !crate::attachment::SUPPORTED.contains(&t.as_str()))
            || (files.mode == AttachmentMode::Automatic
                && (files.automatic_types.is_empty() || self.delivery.mode == Mode::OnDemand))
        {
            return Err(invalid(
                "automatic downloads require automatic delivery, supported MIME types and a 1 to 4194304 byte limit",
            ));
        }
        for filter in std::iter::once(&self.filter).chain(self.rules.iter().map(|r| &r.filter)) {
            if filter
                .include_keywords
                .iter()
                .chain(&filter.exclude_keywords)
                .chain(&filter.include_attachment_types)
                .any(|word| word.trim().is_empty())
            {
                return Err(invalid("filter keywords cannot be blank"));
            }
        }
        for rule in &self.rules {
            if rule.event == Trigger::Create && !rule.changed_fields_any.is_empty() {
                return Err(invalid("changed_fields_any requires message.update"));
            }
        }
        Ok(())
    }

    /// Resolve delivery for an already authorized, matching message.
    /// Explicit on-demand subscriptions never start a model turn.
    pub fn strategy(
        &self,
        message: &Message,
        event: Trigger,
        fields: &[Field],
    ) -> (Mode, BusyPolicy) {
        if self.delivery.mode == Mode::OnDemand {
            return (Mode::OnDemand, self.delivery.busy_policy);
        }
        for rule in &self.rules {
            if event == rule.event
                && rule.filter.matches(message)
                && (rule.changed_fields_any.is_empty()
                    || rule.changed_fields_any.iter().any(|f| fields.contains(f)))
            {
                return (rule.mode, rule.busy_policy);
            }
        }
        match event {
            Trigger::Update => (Mode::Immediate, BusyPolicy::Steer),
            Trigger::Create => (self.delivery.mode, self.delivery.busy_policy),
        }
    }
}
