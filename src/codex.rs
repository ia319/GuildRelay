//! Codex request identity, panel entrypoints, conversation state and delivery receipts.
mod bridge;
use crate::{
    delivery::{Failure, Receiver},
    hosts::{self, Conversation, Session},
    inbox::{Action, HostState},
};
use bridge::Bridge;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub(crate) fn current_thread() -> Option<String> {
    std::env::var("CODEX_THREAD_ID").ok()
}

pub(crate) fn request_thread(params: &Value) -> Option<&str> {
    params["_meta"]["threadId"]
        .as_str()
        .filter(|id| hosts::Host::resolve(id) == Ok(hosts::Host::Codex))
}

/// Normalize a desktop deep link without accepting a different host, extra
/// path components or URL options as part of a conversation ID.
pub(crate) fn destination(input: &str) -> Result<&str, Failure> {
    let id = input.strip_prefix("codex://threads/").unwrap_or(input);
    if id.is_empty()
        || id.len() > 200
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Failure::InvalidTarget);
    }
    Ok(id)
}

pub(crate) fn panel_tool() -> Value {
    let mut tool = crate::panel::tool();
    tool["_meta"]["openai/ui"] = json!({"entrypoints":[{"type":"thread"}]});
    tool
}

/// A global app opens with empty arguments on its own host thread. The
/// app-only tool must never turn an ordinary model call into a page launch.
#[derive(Default)]
pub(crate) struct Sidebar {
    codex: bool,
    launched: std::collections::HashSet<String>,
}

impl Sidebar {
    pub fn initialize(&mut self, params: &Value) {
        self.launched.clear();
        self.codex = params["clientInfo"]["name"] == "codex-mcp-client"
            && std::env::var_os("GUILD_RELAY_READER").is_none();
    }

    /// Codex enforces app-only visibility. Reject model turn metadata even
    /// after a launch, and never infer a launch from a page-supplied ID.
    pub fn request(&mut self, params: &mut Value) -> Result<Option<(String, u128)>, &'static str> {
        let meta = &params["_meta"];
        if !self.codex
            || ["callId", "sessionId", "x-codex-turn-metadata"]
                .iter()
                .any(|key| meta.get(*key).is_some())
        {
            return Err("sidebar_unavailable");
        }
        let thread = request_thread(params)
            .ok_or("missing_host_identity")?
            .to_owned();
        let args = &mut params["arguments"];
        if args.is_null() || *args == json!({}) {
            self.launched.insert(thread);
            return Ok(None);
        }
        if !self.launched.contains(&thread) {
            return Err("sidebar_not_open");
        }
        let view = args
            .as_object_mut()
            .and_then(|a| a.remove("view_id"))
            .and_then(|v| {
                v.as_str()
                    .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .and_then(|s| u128::from_str_radix(s, 16).ok())
            })
            .ok_or("missing_view_identity")?;
        Ok(Some((thread, view)))
    }
}

pub(crate) fn manager_tool(mut schema: Value) -> Value {
    let mut tool = crate::panel::tool();
    tool["name"] = json!("guild_relay_manager");
    tool["description"] = json!("Manage subscriptions from the GuildRelay sidebar.");
    schema
        .as_object_mut()
        .expect("tool schema")
        .remove("required");
    schema["properties"]["view_id"] = json!({"type":"string","pattern":"^[a-f0-9]{32}$"});
    tool["inputSchema"] = schema;
    tool["_meta"] = json!({"ui":{"resourceUri":crate::panel::MANAGER,"visibility":["app"]},
        "openai/ui":{"entrypoints":[{"type":"global"}]}});
    tool
}

#[cfg(all(
    feature = "desktop",
    any(windows, target_os = "macos", target_os = "linux")
))]
pub(crate) fn configure_child(command: &mut std::process::Command, caller: Option<&str>) {
    command.env_remove("CODEX_THREAD_ID");
    if let Some(id) = caller {
        command.env("CODEX_THREAD_ID", id);
    }
}

pub(crate) struct Adapter;
impl hosts::Adapter for Adapter {
    fn conversations(&self, caller: Option<&str>) -> Result<Vec<Conversation>, Failure> {
        Codex::recent(caller)?
            .into_iter()
            .map(|value| serde_json::from_value(value).map_err(|_| Failure::Unavailable))
            .collect()
    }

    fn attach(
        &self,
        address: &str,
        owned_turn: Option<&str>,
        caller: Option<&str>,
    ) -> Result<Session, Failure> {
        let (client, state) = Codex::attach_from(address, owned_turn, caller)?;
        Ok(Session {
            state,
            receiver: Box::new(client),
        })
    }
}

pub struct Codex {
    bridge: Bridge,
    thread: String,
    turn: Option<String>,
}

impl Codex {
    /// List at most 50 recent local threads on an explicit discovery request.
    pub fn conversations() -> Result<Vec<Value>, Failure> {
        Self::recent(None)
    }

    fn recent(caller: Option<&str>) -> Result<Vec<Value>, Failure> {
        let mut client = Bridge::connect(caller)?;
        let result = client.tool(
            "list_threads",
            json!({"mode":"history","hostId":"local","source":"codex","limit":50}),
        )?;
        Ok(result["threads"]
            .as_array()
            .ok_or(Failure::Unavailable)?
            .iter()
            .filter(|t| t["hostId"] == "local")
            .map(|t| json!({"id":t["id"],"name":t["title"],"cwd":t["cwd"]}))
            .collect())
    }

    /// Inspect a locally approved destination. The desktop tools do not expose
    /// sandbox restrictions, so the operator must verify them before approval.
    pub fn attach(thread: &str, owned: Option<&str>) -> Result<(Self, HostState), Failure> {
        Self::attach_from(thread, owned, None)
    }

    fn attach_from(
        thread: &str,
        owned: Option<&str>,
        caller: Option<&str>,
    ) -> Result<(Self, HostState), Failure> {
        if hosts::Host::resolve(thread)? != hosts::Host::Codex {
            return Err(Failure::InvalidTarget);
        }
        let mut client = Self {
            bridge: Bridge::connect(caller)?,
            thread: thread.to_owned(),
            turn: None,
        };
        let info = client.inspect(false)?;
        let state = classify(&info["thread"]["status"], &info["turns"][0], owned);
        if state == HostState::EligibleTurn {
            client.turn = owned.map(str::to_owned);
        }
        Ok((client, state))
    }

    fn inspect(&mut self, receipt: bool) -> Result<Value, Failure> {
        let result = self.bridge.tool(
            "read_thread",
            json!({"threadId":self.thread,"hostId":"local",
            "includeTurns":true,"turnLimit":if receipt {2} else {1},"itemLimit":if receipt {16} else {1},
            "includeOutputs":receipt,"maxOutputCharsPerItem":if receipt {384} else {0}}),
        )?;
        if result["thread"]["id"] != self.thread || result["thread"]["hostId"] != "local" {
            return Err(Failure::InvalidTarget);
        }
        Ok(result)
    }
}

fn classify(status: &Value, latest: &Value, owned: Option<&str>) -> HostState {
    match status["type"].as_str() {
        Some("idle" | "notLoaded")
            if !matches!(
                latest["status"].as_str(),
                Some("interrupted" | "inProgress")
            ) =>
        {
            HostState::Idle
        }
        Some("active") if status["activeFlags"].as_array().is_some_and(Vec::is_empty) => {
            if owned.is_some() && latest["id"].as_str() == owned && latest["status"] == "inProgress"
            {
                HostState::EligibleTurn
            } else {
                HostState::UnrelatedTurn
            }
        }
        _ => HostState::Blocked,
    }
}

// The send result acknowledges only a destination. Correlate the desktop's
// delegation item with a fresh nonce, including after a manually retried send.
fn accepted_turn<'a>(
    turn: &'a Value,
    caller: &str,
    marker: &str,
    expected: Option<&str>,
) -> Option<&'a str> {
    let id = turn["id"].as_str().filter(|id| !id.is_empty())?;
    if expected.is_some_and(|owned| owned != id) {
        return None;
    }
    let prefix = format!(
        "<codex_delegation>\n  <source_thread_id>{caller}</source_thread_id>\n  <input>{marker}\n"
    );
    // Never claim an already running conversation as ours if another input
    // won the race between inspecting an idle thread and sending.
    if expected.is_none() && turn["nextItemCursor"].is_string() {
        return None;
    }
    for item in turn["items"].as_array()? {
        let delegation =
            item["type"] == "functionCallOutput" && item["name"] == "send_message_to_thread";
        if delegation
            && item["output"]["text"]
                .as_str()
                .is_some_and(|text| text.starts_with(&prefix))
        {
            return Some(id);
        }
        if expected.is_none() && (delegation || item["type"] == "userMessage") {
            return None;
        }
    }
    None
}

impl Receiver for Codex {
    fn submit(&mut self, text: &str, _id: &str, action: Action) -> Result<String, Failure> {
        // Attachments may have taken time to fetch. Recheck immediately before
        // sending because this desktop method has no expected-turn argument.
        let info = self.inspect(false)?;
        let previous = &info["turns"][0];
        let state = classify(&info["thread"]["status"], previous, self.turn.as_deref());
        match (action, state) {
            (Action::Steer, HostState::EligibleTurn)
            | (Action::Start | Action::Batch, HostState::Idle) => (),
            _ => return Err(Failure::Busy),
        }
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| Failure::Unavailable)?;
        let nonce = u128::from_ne_bytes(bytes);
        let marker = format!("GuildRelay {nonce:032x}");
        let reply = self
            .bridge
            .tool(
                "send_message_to_thread",
                json!({"hostId":"local","threadId":self.thread,
            "prompt":format!("{marker}\n{text}")}),
            )
            .map_err(|_| Failure::Uncertain)?;
        if reply["threadId"] != self.thread {
            return Err(Failure::Uncertain);
        }
        let caller = self.bridge.caller.clone();
        let owned = self.turn.clone();
        let turn = confirm_insertion(
            &caller,
            &marker,
            owned.as_deref(),
            || self.inspect(true),
            std::thread::sleep,
        )?;
        if action != Action::Steer && previous["id"] == turn {
            return Err(Failure::Uncertain);
        }
        self.turn = Some(turn.clone());
        Ok(turn)
    }
}

// During a burst the app can expose a steering item only after the model
// finishes that turn. Recheck the receipt, never repeat the send. Also cover
// one subsequent turn so a newly active conversation cannot hide acceptance.
fn confirm_insertion(
    caller: &str,
    marker: &str,
    owned: Option<&str>,
    mut inspect: impl FnMut() -> Result<Value, Failure>,
    mut wait: impl FnMut(Duration),
) -> Result<String, Failure> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut delay = Duration::from_millis(100);
    while Instant::now() < deadline {
        match inspect() {
            Ok(info) => {
                if let Some(id) = info["turns"].as_array().and_then(|turns| {
                    turns
                        .iter()
                        .find_map(|turn| accepted_turn(turn, caller, marker, owned))
                }) {
                    return Ok(id.to_owned());
                }
            }
            Err(Failure::Unavailable) => (),
            Err(_) => return Err(Failure::Uncertain),
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        wait(delay.min(remaining));
        delay = (delay * 2).min(Duration::from_millis(500));
    }
    Err(Failure::Uncertain)
}

#[test]
fn delayed_steering_confirmation_can_arrive_after_the_next_turn_starts() {
    let mut reads = 0;
    let mut waited = Duration::ZERO;
    let id=confirm_insertion("source","attempt",Some("ours"),||{
        reads+=1;
        if reads==1{return Err(Failure::Unavailable);}
        if reads<10{return Ok(json!({"turns":[{"id":"ours","items":[]}]}));}
        Ok(json!({"turns":[{"id":"ours","items":[{"type":"functionCallOutput","name":"send_message_to_thread",
            "output":{"text":"<codex_delegation>\n  <source_thread_id>source</source_thread_id>\n  <input>attempt\nbody"}}]},
            {"id":"next","items":[]}]}))
    },|t|waited+=t).unwrap();
    assert_eq!(id, "ours");
    assert!(waited > Duration::from_secs(2));
    assert_eq!(
        confirm_insertion(
            "source",
            "not delivered",
            None,
            || Err(Failure::Rejected),
            |_| {}
        ),
        Err(Failure::Uncertain)
    );
}

#[test]
fn receipt_requires_the_desktop_item_source_nonce_and_owned_turn() {
    let mut turn = json!({"id":"turn","items":[{"type":"functionCallOutput","name":"send_message_to_thread",
        "output":{"text":"<codex_delegation>\n  <source_thread_id>origin</source_thread_id>\n  <input>GuildRelay nonce\nbody"}}]});
    let marker = "GuildRelay nonce";
    assert_eq!(accepted_turn(&turn, "origin", marker, None), Some("turn"));
    assert_eq!(
        accepted_turn(&turn, "origin", marker, Some("turn")),
        Some("turn")
    );
    assert_eq!(accepted_turn(&turn, "another", marker, None), None);
    assert_eq!(accepted_turn(&turn, "origin", marker, Some("other")), None);
    assert_eq!(accepted_turn(&turn, "origin", "GuildRelay non", None), None);
    let mut raced = turn.clone();
    raced["items"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"type":"userMessage"}));
    assert_eq!(accepted_turn(&raced, "origin", marker, None), None);
    assert_eq!(
        accepted_turn(&raced, "origin", marker, Some("turn")),
        Some("turn")
    );
    turn["items"][0]["type"] = json!("agentMessage");
    assert_eq!(accepted_turn(&turn, "origin", marker, None), None);
}

#[test]
fn only_a_known_unblocked_turn_is_eligible() {
    assert_eq!(
        classify(&json!({"type":"notLoaded"}), &Value::Null, None),
        HostState::Idle
    );
    let mut s = json!({"type":"active","activeFlags":[]});
    let t = json!({"id":"a","status":"inProgress"});
    assert_eq!(classify(&s, &t, Some("b")), HostState::UnrelatedTurn);
    assert_eq!(classify(&s, &t, Some("a")), HostState::EligibleTurn);
    s["activeFlags"] = json!(["waitingOnApproval"]);
    assert_eq!(classify(&s, &t, Some("a")), HostState::Blocked);
    assert_eq!(
        classify(
            &json!({"type":"idle"}),
            &json!({"status":"interrupted"}),
            None
        ),
        HostState::Blocked
    );
}
