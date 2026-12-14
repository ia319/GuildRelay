//! Convert Discord dispatches and REST snapshots into authorized, per-message inputs.
use crate::message::{
    Attachment, Author, Change, Edit, Embed, EmbedField, Id, Message, MessageKey, Observation,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::num::NonZeroU64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub bot: Id,
    pub guild: Id,
    pub channel: Id,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("missing or malformed Discord field: {0}")]
    Invalid(&'static str),
    #[error("message does not belong to the selected channel")]
    WrongChannel,
}

fn field<T: serde::de::DeserializeOwned>(v: &Value, name: &'static str) -> Result<T, Error> {
    T::deserialize(&v[name]).map_err(|_| Error::Invalid(name))
}

fn list<'a>(data: &'a Value, name: &'static str) -> Result<&'a [Value], Error> {
    data[name]
        .as_array()
        .map(Vec::as_slice)
        .ok_or(Error::Invalid(name))
}

fn edits(data: &Value) -> Result<Edit, Error> {
    let mut patch = Edit::default();
    if let Some(roles) = data["member"].get("roles") {
        patch.role_ids =
            Some(serde_json::from_value(roles.clone()).map_err(|_| Error::Invalid("roles"))?);
    }
    if data.get("content").is_some() {
        patch.content = Some(field(data, "content")?);
    }
    if !data["edited_timestamp"].is_null() {
        patch.edited_at = Some(field(data, "edited_timestamp")?);
    }
    if data.get("mentions").is_some() {
        patch.mentions = Some(
            list(data, "mentions")?
                .iter()
                .map(|v| field(v, "id"))
                .collect::<Result<_, _>>()?,
        );
    }
    if data.get("attachments").is_some() {
        patch.attachments = Some(
            list(data, "attachments")?
                .iter()
                .map(|a| {
                    Ok(Attachment {
                        id: field(a, "id")?,
                        filename: field(a, "filename")?,
                        size: field(a, "size")?,
                        content_type: field(a, "content_type")?,
                    })
                })
                .collect::<Result<_, Error>>()?,
        );
    }
    if data.get("embeds").is_some() {
        let mut embeds = Vec::new();
        for item in list(data, "embeds")? {
            // Discord expands links after sending. Only rich embeds represent authored cards.
            if item["type"].as_str().is_some_and(|kind| kind != "rich") {
                continue;
            }
            let mut fields = Vec::new();
            if item.get("fields").is_some() {
                for f in list(item, "fields")? {
                    fields.push(EmbedField {
                        name: field(f, "name")?,
                        value: field(f, "value")?,
                    });
                }
            }
            embeds.push(Embed {
                title: field(item, "title")?,
                description: field(item, "description")?,
                fields,
            });
        }
        patch.embeds = Some(embeds);
    }
    Ok(patch)
}

impl Channel {
    /// Normalize one dispatch. The caller supplies a durable position, checks message
    /// content access, and provides the authoritative guild for REST snapshots.
    pub fn observations(
        &self,
        kind: &str,
        data: &Value,
        position: NonZeroU64,
        received_at: DateTime<Utc>,
    ) -> Result<Vec<Observation>, Error> {
        if !matches!(
            kind,
            "MESSAGE_CREATE" | "MESSAGE_UPDATE" | "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK"
        ) {
            return Ok(vec![]);
        }
        if field::<Id>(data, "channel_id")? != self.channel
            || (data.get("guild_id").is_some() && field::<Id>(data, "guild_id")? != self.guild)
        {
            return Err(Error::WrongChannel);
        }
        let make = |message_id, change| Observation {
            key: MessageKey {
                bot_id: self.bot,
                guild_id: self.guild,
                channel_id: self.channel,
                message_id,
            },
            position,
            received_at,
            change,
        };
        if kind == "MESSAGE_DELETE_BULK" {
            return Ok(field::<Vec<Id>>(data, "ids")?
                .into_iter()
                .map(|id| make(id, Change::Delete))
                .collect());
        }
        let id = field(data, "id")?;
        let change = match kind {
            "MESSAGE_DELETE" => Change::Delete,
            "MESSAGE_UPDATE" => Change::Update(edits(data)?),
            _ => {
                // A thread starter is only a reference to the original post.
                if data["type"] == 21 {
                    return Ok(vec![]);
                }
                let author = if !data["webhook_id"].is_null() {
                    Author::Webhook {
                        webhook_id: field(data, "webhook_id")?,
                    }
                } else {
                    let id = field(&data["author"], "id")?;
                    if data["author"]["bot"] == true {
                        Author::Bot { id }
                    } else {
                        Author::User { id }
                    }
                };
                let patch = edits(data)?;
                Change::Create(Message {
                    author,
                    message_type: field(data, "type")?,
                    role_ids: patch.role_ids,
                    created_at: field(data, "timestamp")?,
                    edited_at: patch.edited_at,
                    content: patch.content.ok_or(Error::Invalid("content"))?,
                    attachments: patch.attachments.ok_or(Error::Invalid("attachments"))?,
                    embeds: patch.embeds.ok_or(Error::Invalid("embeds"))?,
                    mentions: patch.mentions.ok_or(Error::Invalid("mentions"))?,
                    reply_to: if data["type"] == 19 {
                        field(&data["message_reference"], "message_id")?
                    } else {
                        None
                    },
                })
            }
        };
        Ok(vec![make(id, change)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn read(kind: &str, data: Value) -> Result<Vec<Observation>, Error> {
        let source: Channel =
            serde_json::from_value(json!({"bot":"1","guild":"2","channel":"3"})).unwrap();
        source.observations(
            kind,
            &data,
            1.try_into().unwrap(),
            "2026-01-01T00:00:01Z".parse().unwrap(),
        )
    }
    #[test]
    fn strips_nested_content_and_urls_from_webhook_replies() {
        let raw = json!({"type":19,"guild_id":"2","channel_id":"3","id":"4","webhook_id":"5",
          "author":{"id":"6","bot":true},"content":"","timestamp":"2026-01-01T00:00:00Z",
          "message_reference":{"message_id":"7"},"referenced_message":{"content":"private"},
          "mentions":[{"id":"8","username":"private"}],"attachments":[{"id":"9","filename":"a.png","size":3,"url":"private"}],
          "embeds":[{"type":"rich","fields":[{"name":"State","value":"OK","inline":true}]}]});
        let obs = read("MESSAGE_CREATE", raw).unwrap();
        assert!(!serde_json::to_string(&obs).unwrap().contains("private"));
        let Change::Create(m) = &obs[0].change else {
            panic!()
        };
        assert!(matches!(m.author, Author::Webhook { .. }));
        assert_eq!(m.reply_to.unwrap().to_string(), "7");
        assert_eq!(m.embeds[0].fields[0].value, "OK");
    }
    #[test]
    fn ignores_preview_metadata_and_preserves_omissions() {
        let obs=read("MESSAGE_UPDATE",json!({"id":"5","channel_id":"3","embeds":[{"type":"link","title":"Auto"}],"edited_timestamp":null})).unwrap();
        let Change::Update(e) = &obs[0].change else {
            panic!()
        };
        assert_eq!(e.content, None);
        assert_eq!(e.embeds, Some(vec![]));
        assert!(
            read(
                "MESSAGE_UPDATE",
                json!({"id":"5","channel_id":"3","content":null})
            )
            .is_err()
        );
    }
    #[test]
    fn respects_message_scope_and_validates_whole_delete_sets() {
        assert_eq!(
            read(
                "MESSAGE_DELETE",
                json!({"id":"4","channel_id":"3","guild_id":"22"})
            ),
            Err(Error::WrongChannel)
        );
        assert!(
            read(
                "MESSAGE_DELETE_BULK",
                json!({"channel_id":"3","ids":["4",0]})
            )
            .is_err()
        );
        assert_eq!(
            read(
                "MESSAGE_DELETE_BULK",
                json!({"channel_id":"3","ids":["4","5"]})
            )
            .unwrap()
            .len(),
            2
        );
    }
}
