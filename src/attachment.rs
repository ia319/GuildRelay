//! Fetch still-visible attachments by ID. The caller never supplies a URL or file path.
use crate::{
    config::AttachmentMode,
    discord::Channel,
    inbox::{Decision, Entry},
    message::Id,
    relay::{Error, Result, State, Subscription, now},
    runtime::Runtime,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRequest {
    pub channel: Id,
    pub message: Id,
    pub attachment: Id,
}

pub(crate) const MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const SUPPORTED: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
    "application/pdf",
    "text/plain",
];

fn checked_url(raw: &str, file: &FileRequest) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| Error::Denied)?;
    let prefix = format!("/attachments/{}/{}/", file.channel, file.attachment);
    if url.scheme() != "https"
        || url.host_str() != Some("cdn.discordapp.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url.path().starts_with(&prefix)
        || url.path()[prefix.len()..].contains('/')
    {
        return Err(Error::Denied);
    }
    Ok(url)
}

impl Runtime {
    /// Return bounded bytes to an explicit caller. No execution, extraction or local file cache.
    pub fn attachment(&mut self, sub: &Subscription, file: FileRequest) -> Result<Value> {
        self.fetch_attachment(sub, file, None)
    }

    pub(crate) fn fetch_attachment(
        &mut self,
        sub: &Subscription,
        file: FileRequest,
        expected: Option<(u64, u64, &str)>,
    ) -> Result<Value> {
        if sub.spec.config.attachments.mode == AttachmentMode::MetadataOnly
            || sub.state == State::Blocked
            || sub.collection.is_some()
            || self.catalog.get(&sub.id)?.version != sub.version
        {
            return Err(Error::Denied);
        }
        self.validate_source(sub, file.channel, file.message)?;
        let mut raw = self.account.bot_get(&format!(
            "channels/{}/messages/{}",
            file.channel, file.message
        ))?;
        let select = &sub.spec.selection;
        if raw["id"] != file.message.to_string()
            || !select.accepts(self.topics.get(&file.channel), &raw)
        {
            return Err(Error::Denied);
        }
        self.project_message(&sub.spec, &mut raw, crate::access::Account::bot_get)?;
        let source = Channel {
            channel: file.channel,
            ..sub.source()
        };
        let observation = source
            .observations("MESSAGE_CREATE", &raw, 1.try_into().unwrap(), now())
            .map_err(|_| Error::Invalid)?
            .pop()
            .ok_or(Error::Denied)?;
        let key = observation.key;
        let known = self.catalog.store.lookup(&sub.at(file.channel), key)?;
        match &known {
            Some(entry)
                if !entry
                    .message()
                    .is_some_and(|m| m.attachments.iter().any(|a| a.id == file.attachment)) =>
            {
                return Err(Error::Denied);
            }
            None if !select.allow_history => return Err(Error::Denied),
            _ => {}
        }
        let mut current = Entry::new(key);
        if current.observe(&sub.spec.config, observation) != Decision::Pending {
            return Err(Error::Denied);
        }
        let part = raw["attachments"]
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .find(|v| v["id"] == file.attachment.to_string())
            })
            .ok_or(Error::Denied)?;
        let kind = part["content_type"]
            .as_str()
            .and_then(|m| m.split(';').next())
            .ok_or(Error::Denied)?;
        if !SUPPORTED.contains(&kind) {
            return Err(Error::Denied);
        }
        let size = part["size"]
            .as_u64()
            .filter(|n| *n <= MAX_BYTES)
            .ok_or(Error::Denied)?;
        if let Some((revision, bytes, mime)) = expected {
            let prior = known.as_ref().ok_or(Error::Conflict)?;
            if size != bytes
                || kind != mime
                || prior.pending().map(|p| p.revision) != Some(revision)
                || current.message() != prior.message()
            {
                return Err(Error::Conflict);
            }
        }
        let url = checked_url(part["url"].as_str().ok_or(Error::Invalid)?, &file)?;
        let bytes = self.account.download(url.as_str(), size)?;
        if bytes.len() as u64 != size
            || self.catalog.get(&sub.id)?.version != sub.version
            || self.catalog.store.lookup(&sub.at(file.channel), key)? != known
        {
            return Err(Error::Conflict);
        }
        Ok(
            json!({"attachment_id":file.attachment,"mime_type":kind,"size":size,
            "encoding":"base64","data":STANDARD.encode(bytes)}),
        )
    }
}

#[test]
fn attachment_urls_cannot_address_other_destinations_or_files() {
    let request: FileRequest =
        serde_json::from_value(json!({"channel":"12","message":"13","attachment":"14"})).unwrap();
    assert!(
        checked_url(
            "https://cdn.discordapp.com/attachments/12/14/log.txt?ex=abc",
            &request
        )
        .is_ok()
    );
    for value in [
        "http://cdn.discordapp.com/attachments/12/14/log.txt",
        "https://cdn.discordapp.com.invalid/attachments/12/14/log.txt",
        "https://cdn.discordapp.com/attachments/12/15/log.txt",
        "https://cdn.discordapp.com/attachments/12/14/../secret",
    ] {
        assert!(checked_url(value, &request).is_err());
    }
}
