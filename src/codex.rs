//! A short-lived connection to the existing Codex daemon. Never launch a second writer.
use crate::{
    delivery::{Failure, Receiver},
    hosts::{self, Conversation, Session},
    inbox::{Action, HostState},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub(crate) fn current_thread() -> Option<String> {
    std::env::var("CODEX_THREAD_ID").ok()
}

pub(crate) fn request_thread(params: &Value) -> Option<&str> {
    params["_meta"]["threadId"]
        .as_str()
        .filter(|id| hosts::Host::resolve(id) == Ok(hosts::Host::Codex))
}

pub(crate) struct Adapter;
impl hosts::Adapter for Adapter {
    fn conversations(&self) -> Result<Vec<Conversation>, Failure> {
        Codex::conversations()?
            .into_iter()
            .map(|value| serde_json::from_value(value).map_err(|_| Failure::Unavailable))
            .collect()
    }

    fn attach(&self, address: &str, owned_turn: Option<&str>) -> Result<Session, Failure> {
        if hosts::Host::resolve(address)? != hosts::Host::Codex {
            return Err(Failure::InvalidTarget);
        }
        let (client, state) = Codex::attach(address, owned_turn)?;
        Ok(Session {
            state,
            receiver: Box::new(client),
        })
    }
}

pub struct Codex {
    child: Child,
    incoming: mpsc::Receiver<Value>,
    id: u32,
    thread: String,
    turn: Option<String>,
}

impl Drop for Codex {
    fn drop(&mut self) {
        // Only the stdio proxy belongs to this client. Leave the daemon running.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Codex {
    fn connect(thread: &str) -> Result<Self, Failure> {
        let mut command = Command::new("codex");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .args(["app-server", "proxy"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Failure::Unavailable)?;
        let stdout = child.stdout.take().ok_or(Failure::Unavailable)?;
        let (tx, incoming) = mpsc::sync_channel(128);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(value) = serde_json::from_str(&line)
                    && tx.send(value).is_err()
                {
                    break;
                }
            }
        });
        let mut client = Self {
            child,
            incoming,
            id: 0,
            thread: thread.to_owned(),
            turn: None,
        };
        client.call("initialize",json!({"clientInfo":{"name":"guild_relay","title":"GuildRelay","version":env!("CARGO_PKG_VERSION")}}),None)?;
        client.write(&json!({"method":"initialized","params":{}}))?;
        Ok(client)
    }

    pub fn conversations() -> Result<Vec<Value>, Failure> {
        let mut client = Self::connect("")?;
        let mut results = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let list = client.call(
                "thread/loaded/list",
                json!({"cursor":cursor,"limit":100}),
                None,
            )?;
            for thread in list["data"].as_array().ok_or(Failure::Unavailable)? {
                if let Ok(info) = client.call(
                    "thread/read",
                    json!({"threadId":thread,"includeTurns":false}),
                    None,
                ) {
                    let t = &info["thread"];
                    if t["id"] == *thread {
                        results.push(json!({"id":thread,"name":t["name"],"cwd":t["cwd"]}));
                    }
                }
            }
            cursor = list["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        Ok(results)
    }

    /// Attach only to an already loaded, read-only, network-disabled conversation.
    /// The user must separately restrict tools and authorize this destination.
    pub fn attach(thread: &str, owned: Option<&str>) -> Result<(Self, HostState), Failure> {
        let mut client = Self::connect(thread)?;
        let info = client.call(
            "thread/read",
            json!({"threadId":thread,"includeTurns":false}),
            None,
        )?;
        if info["thread"]["id"] != thread
            || !matches!(
                info["thread"]["status"]["type"].as_str(),
                Some("idle" | "active")
            )
        {
            return Err(Failure::Unavailable);
        }
        let current = client.call(
            "thread/resume",
            json!({"threadId":thread,"excludeTurns":true}),
            None,
        )?;
        if current["thread"]["id"] != thread
            || current["sandbox"]["type"] != "readOnly"
            || current["sandbox"]["networkAccess"] != false
        {
            return Err(Failure::UnsafeTarget);
        }
        let last = client.call(
            "thread/turns/list",
            json!({"threadId":thread,"limit":1}),
            None,
        )?;
        let latest = &last["data"][0];
        let status = &current["thread"]["status"];
        let state = classify(status, latest, owned);
        if state == HostState::EligibleTurn {
            client.turn = owned.map(str::to_owned);
        }
        Ok((client, state))
    }

    fn write(&mut self, value: &Value) -> Result<(), Failure> {
        let input = self.child.stdin.as_mut().ok_or(Failure::Unavailable)?;
        writeln!(input, "{value}")
            .and_then(|_| input.flush())
            .map_err(|_| Failure::Unavailable)
    }

    fn call(
        &mut self,
        method: &str,
        params: Value,
        receipt: Option<&str>,
    ) -> Result<Value, Failure> {
        self.id += 1;
        let failure = if receipt.is_some() {
            Failure::Uncertain
        } else {
            Failure::Unavailable
        };
        self.write(&json!({"id":self.id,"method":method,"params":params}))
            .map_err(|_| failure)?;
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut result = None;
        let mut observed = None;
        loop {
            let timeout = deadline
                .checked_duration_since(Instant::now())
                .ok_or(failure)?;
            let packet = self.incoming.recv_timeout(timeout).map_err(|_| failure)?;
            if packet["id"] == self.id && packet.get("method").is_none() {
                if packet.get("error").is_some() {
                    return Err(Failure::Rejected);
                }
                if receipt.is_none() {
                    return Ok(packet["result"].clone());
                }
                result = Some(packet["result"].clone());
            }
            let data = &packet["params"];
            if packet["method"] == "item/started"
                && data["threadId"] == self.thread
                && data["item"]["type"] == "userMessage"
                && data["item"]["clientId"].as_str() == receipt
            {
                observed = data["turnId"].as_str().map(str::to_owned);
            }
            if let (Some(response), Some(turn)) = (&result, &observed) {
                let expected = response["turn"]["id"]
                    .as_str()
                    .or_else(|| response["turnId"].as_str());
                if expected == Some(turn.as_str()) {
                    return Ok(response.clone());
                }
                return Err(Failure::Uncertain);
            }
        }
    }
}

fn classify(status: &Value, latest: &Value, owned: Option<&str>) -> HostState {
    match status["type"].as_str() {
        Some("idle")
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

impl Receiver for Codex {
    fn submit(&mut self, text: &str, id: &str, action: Action) -> Result<String, Failure> {
        let mut params = json!({"threadId":self.thread,"clientUserMessageId":id,"input":[{"type":"text","text":text,"text_elements":[]}]});
        let method = match action {
            Action::Steer => {
                params["expectedTurnId"] = json!(self.turn.as_ref().ok_or(Failure::UnsafeTarget)?);
                "turn/steer"
            }
            Action::Start | Action::Batch if self.turn.is_none() => "turn/start",
            _ => return Err(Failure::Rejected),
        };
        let response = self.call(method, params, Some(id))?;
        let turn = response["turn"]["id"]
            .as_str()
            .or_else(|| response["turnId"].as_str())
            .map(str::to_owned)
            .ok_or(Failure::Uncertain)?;
        self.turn = Some(turn.clone());
        Ok(turn)
    }
}

#[test]
fn only_a_known_unblocked_turn_is_eligible() {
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
