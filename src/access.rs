//! Local credentials and Discord OAuth. The computer owner initiates authorization.
use crate::message::Id;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::TcpListener,
    time::{Duration, Instant},
};
use url::Url;
use zeroize::Zeroizing;

const API: &str = "https://discord.com/api/v10";
const REDIRECT: &str = "http://127.0.0.1:48487/discord";
const SCOPES: &str = "identify guilds guilds.members.read";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Discord could not find this server member.")]
    MemberGone,
    #[error("The Discord message is no longer available.")]
    MessageGone,
    #[error("No saved bot. Use the protected local connection window.")]
    NotConnected,
    #[error(
        "The credential store is unavailable. Restore access or use a session-only connection."
    )]
    Credential,
    #[error("The saved connection is invalid. Remove it locally before reconnecting.")]
    InvalidCredential,
    #[error("Open an unpinned local panel to review the unreadable default credential.")]
    UnverifiedPrimary,
    #[error(
        "The operating system could not supply secure randomness. Retry after restoring system access."
    )]
    Randomness,
    #[error(
        "Could not open Discord authorization. Check the default browser or use the connect command."
    )]
    Browser,
    #[error(
        "Discord authorization failed. Check the bot token, user grant and registered redirect URI."
    )]
    Unauthorized,
    #[error("The channel is unavailable or access was denied.")]
    Access,
    #[error("Discord rate limit. Retry after {0} seconds.")]
    Limited(u64),
    #[error("Discord connection unavailable.")]
    Network,
    #[error("Discord returned incomplete data.")]
    Invalid,
    #[error("Could not start or complete local OAuth. Check port 48487 and try again.")]
    Callback,
    #[error("The saved account differs. Disconnect it before changing identities.")]
    Identity,
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn random_key() -> Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *key).map_err(|_| Error::Randomness)?;
    Ok(key)
}

#[cfg(windows)]
pub(crate) fn credential(name: &str) -> Result<keyring_core::Entry> {
    use std::sync::Arc;
    let store: Arc<keyring_core::CredentialStore> =
        windows_native_keyring_store::Store::new().map_err(|_| Error::Credential)?;
    keyring_core::Entry::new_in_store_with_modifiers(
        &store,
        "GuildRelay",
        name,
        &std::collections::HashMap::from([("persistence", "Local")]),
    )
    .map_err(|_| Error::Credential)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn credential(name: &str) -> Result<keyring_core::Entry> {
    #[cfg(target_os = "macos")]
    use apple_native_keyring_store::keychain::Store;
    #[cfg(target_os = "linux")]
    use dbus_secret_service_keyring_store::Store;
    let store: std::sync::Arc<keyring_core::CredentialStore> =
        Store::new().map_err(|_| Error::Credential)?;
    keyring_core::Entry::new_in_store(&store, "GuildRelay", name).map_err(|_| Error::Credential)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn credential(_: &str) -> Result<keyring_core::Entry> {
    Err(Error::Credential)
}

// System credential stores lack a shared compare-and-delete operation. Serialize
// GuildRelay writers across processes so repair cannot race a stale removal.
pub(crate) fn credential_guard() -> Result<std::fs::File> {
    let file = crate::relay::lock("credential.lock").map_err(|_| Error::Credential)?;
    file.lock().map_err(|_| Error::Credential)?;
    Ok(file)
}

pub(crate) fn database_key() -> Result<Zeroizing<[u8; 32]>> {
    let entry = credential("inbox-key")?;
    match entry.get_secret() {
        Ok(raw) => {
            let raw = Zeroizing::new(raw);
            #[cfg(target_os = "linux")]
            let raw = Zeroizing::new(
                URL_SAFE_NO_PAD
                    .decode(raw.as_slice())
                    .map_err(|_| Error::Credential)?,
            );
            Ok(Zeroizing::new(
                raw.as_slice().try_into().map_err(|_| Error::Credential)?,
            ))
        }
        Err(keyring_core::Error::NoEntry) => {
            let key = random_key()?;
            // Some Linux Secret Service providers accept only UTF-8 values.
            #[cfg(target_os = "linux")]
            entry
                .set_secret(Zeroizing::new(URL_SAFE_NO_PAD.encode(*key)).as_bytes())
                .map_err(|_| Error::Credential)?;
            #[cfg(not(target_os = "linux"))]
            entry.set_secret(&*key).map_err(|_| Error::Credential)?;
            Ok(key)
        }
        Err(_) => Err(Error::Credential),
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into()
}

fn json_response(
    response: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Value> {
    let mut response = response.map_err(|_| Error::Network)?;
    match response.status().as_u16() {
        200..=299 => response
            .body_mut()
            .with_config()
            .limit(8 * 1024 * 1024)
            .read_json()
            .map_err(|_| Error::Invalid),
        401 => Err(Error::Unauthorized),
        404 => {
            let body = response
                .body_mut()
                .with_config()
                .limit(4096)
                .read_json::<Value>();
            match body.ok().and_then(|v| v["code"].as_u64()) {
                Some(10007) => Err(Error::MemberGone),
                Some(10008) => Err(Error::MessageGone),
                _ => Err(Error::Access),
            }
        }
        403 => Err(Error::Access),
        429 => Err(Error::Limited(
            response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok())
                .unwrap_or(60),
        )),
        500..=599 => Err(Error::Network),
        _ => Err(Error::Invalid),
    }
}

fn parse_id(value: &Value) -> Result<Id> {
    serde_json::from_value(value.clone()).map_err(|_| Error::Invalid)
}

/// Only public identity fields may be returned to the calling agent.
#[derive(Clone)]
pub struct Account {
    pub bot: Id,
    pub user: Id,
    pub name: String,
    pub(crate) token: Zeroizing<String>,
    bearer: Zeroizing<String>,
    http: ureq::Agent,
    #[cfg(test)]
    pub(crate) fixture: Option<fn(Id, &str) -> Result<Value>>,
}

impl Account {
    pub(crate) fn matches_saved(&self) -> Result<bool> {
        Self::saved_for(self.bot).map(|saved| {
            self.bot == saved.bot
                && self.user == saved.user
                && self.token == saved.token
                && self.bearer == saved.bearer
        })
    }

    #[cfg(test)]
    pub(crate) fn synthetic() -> Self {
        Self {
            bot: "1".to_owned().try_into().unwrap(),
            user: "2".to_owned().try_into().unwrap(),
            name: "Test bot".into(),
            token: Zeroizing::new("synthetic".into()),
            bearer: Zeroizing::new("offline".into()),
            http: agent(),
            fixture: Some(|_, path| panic!("unexpected Discord request: {path}")),
        }
    }
    /// Return accessible text, announcement, forum, and media channels with the
    /// intersection of the bot's and subscriber's effective history permission.
    pub fn channels(&self, guild: Id) -> Result<Vec<Accessible>> {
        let server = self.bot_get(&format!("guilds/{guild}"))?;
        if parse_id(&server["id"])? != guild {
            return Err(Error::Invalid);
        }
        // Losing either principal revokes access. An unavailable message
        // author during filter evaluation has a message-only effect.
        let principal = |e| {
            if matches!(e, Error::MemberGone) {
                Error::Access
            } else {
                e
            }
        };
        let me = self
            .user_get(&format!("users/@me/guilds/{guild}/member"))
            .map_err(principal)?;
        let bot = self
            .bot_get(&format!("guilds/{guild}/members/{}", self.bot))
            .map_err(principal)?;
        let member = Member::resolve(&server, &me, self.user)?;
        let bot = Member::resolve(&server, &bot, self.bot)?;
        drop(server);
        let channels = self.bot_get(&format!("guilds/{guild}/channels"))?;
        let mut result = Vec::new();
        for channel in channels.as_array().ok_or(Error::Invalid)? {
            let kind = channel["type"].as_u64().ok_or(Error::Invalid)?;
            if !matches!(kind, 0 | 5 | 15 | 16) {
                continue;
            }
            if let Some(id) = channel.get("guild_id")
                && parse_id(id)? != guild
            {
                return Err(Error::Invalid);
            }
            let granted = member.effective(channel)? & bot.effective(channel)?;
            if granted & VIEW == 0 {
                continue;
            }
            result.push(Accessible {
                id: parse_id(&channel["id"])?,
                name: channel["name"].as_str().ok_or(Error::Invalid)?.to_owned(),
                kind,
                history: granted & HISTORY != 0,
            });
        }
        Ok(result)
    }

    pub fn guilds(&self) -> Result<Vec<(Id, String)>> {
        Ok(self.shared_guilds()?.0)
    }

    /// A full upstream page can omit shared servers. Never expose a cursor
    /// derived from a server that only one of the two principals can see.
    pub(crate) fn shared_guilds(&self) -> Result<(Vec<(Id, String)>, bool)> {
        let mine = self.user_get("users/@me/guilds?limit=200")?;
        let installed = self.bot_get("users/@me/guilds?limit=200")?;
        let bots = installed.as_array().ok_or(Error::Invalid)?;
        let mine = mine.as_array().ok_or(Error::Invalid)?;
        let shared = mine
            .iter()
            .filter(|g| bots.iter().any(|b| b["id"] == g["id"]))
            .map(|g| {
                Ok((
                    parse_id(&g["id"])?,
                    g["name"].as_str().ok_or(Error::Invalid)?.to_owned(),
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((shared, bots.len() >= 200 || mine.len() >= 200))
    }

    /// Pass only parents visible to both identities. Discord's response also
    /// contains private threads and membership records.
    pub(crate) fn active_threads(
        &self,
        guild: Id,
        parents: &[Accessible],
    ) -> Result<(Vec<crate::routing::Topic>, bool)> {
        use crate::routing::Topic;
        use serde::Deserialize;
        if parents.is_empty() {
            return Ok((Vec::new(), false));
        }
        let data = self.bot_get(&format!("guilds/{guild}/threads/active"))?;
        let mut visible = Vec::new();
        let mut partial = false;
        for raw in data["threads"].as_array().ok_or(Error::Invalid)? {
            let Ok(topic) = Topic::deserialize(raw) else {
                partial = true;
                continue;
            };
            if topic.public()
                && topic.guild_id == guild
                && parents.iter().any(|c| c.id == topic.parent_id)
            {
                visible.push(topic);
            }
        }
        Ok((visible, partial))
    }
    /// The callback receives a user-facing authorization URL. Call from an explicit
    /// local setup action. The one-time listener accepts loopback requests only.
    pub fn connect(token: String, show: impl FnOnce(&str) -> std::io::Result<()>) -> Result<Self> {
        let token = Zeroizing::new(token);
        if token.is_empty() || token.chars().any(char::is_whitespace) {
            return Err(Error::Unauthorized);
        }
        let http = agent();
        let bot = json_response(
            http.get(format!("{API}/users/@me"))
                .header("Authorization", format!("Bot {}", token.as_str()))
                .call(),
        )?;
        let bot_id = parse_id(&bot["id"])?;
        if crate::profiles::launcher_bot()?.is_some_and(|id| id != bot_id) {
            return Err(Error::Identity);
        }
        if bot["bot"] != true {
            return Err(Error::Unauthorized);
        }
        let app = json_response(
            http.get(format!("{API}/applications/@me"))
                .header("Authorization", format!("Bot {}", token.as_str()))
                .call(),
        )?;
        let client = parse_id(&app["id"])?.to_string();
        let verifier = Zeroizing::new(URL_SAFE_NO_PAD.encode(*random_key()?));
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = URL_SAFE_NO_PAD.encode(*random_key()?);
        let link = Url::parse_with_params(
            "https://discord.com/oauth2/authorize",
            [
                ("response_type", "code"),
                ("client_id", &client),
                ("redirect_uri", REDIRECT),
                ("scope", SCOPES),
                ("state", &state),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
            ],
        )
        .map_err(|_| Error::Invalid)?;
        let listener = TcpListener::bind("127.0.0.1:48487").map_err(|_| Error::Callback)?;
        listener
            .set_nonblocking(true)
            .map_err(|_| Error::Callback)?;
        show(link.as_str()).map_err(|_| Error::Browser)?;
        let deadline = Instant::now() + Duration::from_secs(180);
        let code = loop {
            if Instant::now() >= deadline {
                return Err(Error::Callback);
            }
            match listener.accept() {
                Ok((mut client, _)) => {
                    client
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .map_err(|_| Error::Callback)?;
                    let mut header = Zeroizing::new([0u8; 4096]);
                    let Ok(count) = client.read(&mut *header) else {
                        continue;
                    };
                    let Ok(request) = std::str::from_utf8(&header[..count]) else {
                        continue;
                    };
                    let Some(code) = callback_code(request, &state) else {
                        let _ = client
                            .write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
                        continue;
                    };
                    let _=client.write_all(b"HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nReturn to GuildRelay to check authorization.");
                    break Zeroizing::new(code?);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(_) => return Err(Error::Callback),
            }
        };
        drop(listener);
        let mut response = json_response(http.post(format!("{API}/oauth2/token")).send_form([
            ("client_id", client.as_str()),
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", REDIRECT),
            ("code_verifier", verifier.as_str()),
        ]))?;
        let Value::String(secret) = response["access_token"].take() else {
            return Err(Error::Unauthorized);
        };
        let bearer = Zeroizing::new(secret);
        let me = json_response(
            http.get(format!("{API}/users/@me"))
                .header("Authorization", format!("Bearer {}", bearer.as_str()))
                .call(),
        )?;
        let user = parse_id(&me["id"])?;
        let name = bot["username"].as_str().ok_or(Error::Invalid)?.to_owned();
        Ok(Self {
            bot: bot_id,
            user,
            name,
            token,
            bearer,
            http,
            #[cfg(test)]
            fixture: None,
        })
    }

    pub(crate) fn bot_get(&self, path: &str) -> Result<Value> {
        #[cfg(test)]
        if let Some(get) = self.fixture {
            return get(self.bot, path);
        }
        json_response(
            self.http
                .get(format!("{API}/{path}"))
                .header("Authorization", format!("Bot {}", self.token.as_str()))
                .call(),
        )
    }
    pub(crate) fn download(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        // Never send bot or subscriber credentials to an attachment host.
        let mut response = self.http.get(url).call().map_err(|_| Error::Network)?;
        if response.status().as_u16() != 200 {
            return Err(Error::Access);
        }
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|_| Error::Invalid)
    }
    pub(crate) fn user_get(&self, path: &str) -> Result<Value> {
        #[cfg(test)]
        if let Some(get) = self.fixture {
            return get(self.user, path);
        }
        json_response(
            self.http
                .get(format!("{API}/{path}"))
                .header("Authorization", format!("Bearer {}", self.bearer.as_str()))
                .call(),
        )
    }

    pub(crate) fn write_to(&self, entry: &keyring_core::Entry) -> Result<()> {
        let secret = Zeroizing::new(
            serde_json::to_vec(&(
                self.bot,
                self.user,
                &self.name,
                self.token.as_str(),
                self.bearer.as_str(),
            ))
            .map_err(|_| Error::Credential)?,
        );
        entry.set_secret(&secret).map_err(|_| Error::Credential)
    }
    pub(crate) fn read_from(entry: &keyring_core::Entry) -> Result<Self> {
        let stored = Zeroizing::new(entry.get_secret().map_err(|error| match error {
            keyring_core::Error::NoEntry => Error::NotConnected,
            _ => Error::Credential,
        })?);
        Self::decode(&stored)
    }

    fn decode(stored: &[u8]) -> Result<Self> {
        let (bot, user, name, token, bearer): (Id, Id, String, String, String) =
            serde_json::from_slice(stored).map_err(|_| Error::InvalidCredential)?;
        if token.is_empty() || bearer.is_empty() {
            return Err(Error::InvalidCredential);
        }
        Ok(Self {
            bot,
            user,
            name,
            token: Zeroizing::new(token),
            bearer: Zeroizing::new(bearer),
            http: agent(),
            #[cfg(test)]
            fixture: None,
        })
    }
}

const VIEW: u64 = 1 << 10;
const HISTORY: u64 = 1 << 16;

#[derive(Clone, serde::Serialize, serde::Deserialize, Debug)]
pub struct Accessible {
    pub id: Id,
    pub name: String,
    pub kind: u64,
    pub history: bool,
}

struct Member {
    guild: Id,
    id: Id,
    roles: Vec<Id>,
    base: u64,
}

fn bits(value: &Value) -> Result<u64> {
    value
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or(Error::Invalid)
}

impl Member {
    fn resolve(server: &Value, member: &Value, id: Id) -> Result<Self> {
        let guild = parse_id(&server["id"])?;
        let roles: Vec<Id> =
            serde_json::from_value(member["roles"].clone()).map_err(|_| Error::Access)?;
        let mut base = 0;
        for role in server["roles"].as_array().ok_or(Error::Invalid)? {
            let role_id = parse_id(&role["id"])?;
            if role_id == guild || roles.contains(&role_id) {
                base |= bits(&role["permissions"])?;
            }
        }
        if parse_id(&server["owner_id"])? == id || base & 8 != 0 {
            base = u64::MAX;
        }
        Ok(Self {
            guild,
            id,
            roles,
            base,
        })
    }

    fn effective(&self, channel: &Value) -> Result<u64> {
        if self.base == u64::MAX {
            return Ok(self.base);
        }
        // Discord applies everyone first, then the union of matching roles, then the member.
        let mut layers = [(0, 0); 3];
        for overwrite in channel["permission_overwrites"]
            .as_array()
            .ok_or(Error::Access)?
        {
            let id = parse_id(&overwrite["id"])?;
            let layer = match overwrite["type"].as_u64() {
                Some(0) if id == self.guild => 0,
                Some(0) if self.roles.contains(&id) => 1,
                Some(1) if id == self.id => 2,
                Some(0 | 1) => continue,
                _ => return Err(Error::Invalid),
            };
            layers[layer].0 |= bits(&overwrite["deny"])?;
            layers[layer].1 |= bits(&overwrite["allow"])?;
        }
        Ok(layers
            .into_iter()
            .fold(self.base, |current, (deny, allow)| current & !deny | allow))
    }
}

fn callback_code(request: &str, state: &str) -> Option<Result<String>> {
    let mut parts = request.lines().next()?.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    let query = parts.next()?.strip_prefix("/discord?")?;
    let pairs: std::collections::HashMap<_, _> =
        url::form_urlencoded::parse(query.as_bytes()).collect();
    if pairs.get("state")?.as_ref() != state {
        return None;
    }
    Some(
        pairs
            .get("code")
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or(Error::Unauthorized),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_secrets_are_distinct_from_unavailable_storage() {
        for raw in ["broken", r#"["1","2","name","","invalid"]"#] {
            assert!(matches!(
                Account::decode(raw.as_bytes()),
                Err(Error::InvalidCredential)
            ));
        }
        assert!(Account::decode(br#"["1","2","name","test","synthetic"]"#).is_ok());
    }
    #[test]
    fn member_denials_override_role_grants() {
        use serde_json::json;
        let server = json!({"id":"1","owner_id":"99","roles":[{"id":"1","permissions":"66560"},{"id":"3","permissions":"0"}]});
        let user = Member::resolve(
            &server,
            &json!({"roles":["3"]}),
            "2".to_owned().try_into().unwrap(),
        )
        .unwrap();
        let channel = json!({"permission_overwrites":[
            {"id":"2","type":1,"allow":"0","deny":"1024"},
            {"id":"3","type":0,"allow":"1024","deny":"0"},
            {"id":"1","type":0,"allow":"0","deny":"66560"}
        ]});
        assert_eq!(user.effective(&channel).unwrap(), 0);
        assert!(user.effective(&json!({})).is_err());
    }
    #[test]
    fn accepts_only_the_bound_oauth_callback() {
        assert!(
            callback_code("GET /discord?code=hello&state=wrong HTTP/1.1", "expected").is_none()
        );
        assert!(callback_code("GET /else?state=expected&code=abc HTTP/1.1", "expected").is_none());
        assert_eq!(
            callback_code("GET /discord?code=hello&state=s HTTP/1.1", "s")
                .unwrap()
                .unwrap(),
            "hello"
        );
        assert!(matches!(
            callback_code("GET /discord?error=access_denied&state=s HTTP/1.1", "s"),
            Some(Err(Error::Unauthorized))
        ));
    }
}
