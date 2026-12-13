//! Discord Gateway v10, with one bounded event stream per running listener.
use crate::access::{Account, Error};
use serde_json::{Value, json};
use std::{
    io::ErrorKind,
    net::{TcpStream, ToSocketAddrs},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};
use url::Url;

const INTENTS: u32 = 1 | 1 << 9 | 1 << 15;
type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

pub enum Event {
    Dispatch { kind: String, data: Value },
    Ready,
    Resumed,
    Reconnecting,
    Gap,
    Stopped(&'static str),
}

pub struct Gateway {
    pub events: Receiver<Event>,
    stop: Arc<AtomicBool>,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl Gateway {
    #[cfg(test)]
    pub(crate) fn synthetic() -> (SyncSender<Event>, Self) {
        let (send, events) = mpsc::sync_channel(8);
        (
            send,
            Self {
                events,
                stop: Arc::new(AtomicBool::new(false)),
            },
        )
    }

    /// Open a stream only after selecting authorized channels. Dropping it requests
    /// cancellation. The owner must still discard queued events after revocation.
    pub fn connect(account: Account) -> Self {
        let (send, events) = mpsc::sync_channel(256);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::spawn(move || run(account, send, flag));
        Self { events, stop }
    }
}

#[derive(Default)]
struct Session {
    resume: Option<(String, String)>,
    seq: Option<u64>,
}

enum Failure {
    Retry,
    Reset,
    Stop(&'static str),
}

fn run(account: Account, send: SyncSender<Event>, stop: Arc<AtomicBool>) {
    let mut state = Session::default();
    let mut delay = 5;
    while !stop.load(Ordering::Acquire) {
        let started = Instant::now();
        let result = match account.bot_get("gateway/bot") {
            Ok(data) => connect(&state, &data)
                .and_then(|mut socket| drive(&mut socket, &account, &mut state, &send, &stop)),
            Err(Error::Unauthorized) => Err(Failure::Stop("invalid_credential")),
            Err(Error::Limited(seconds)) => {
                delay = seconds.max(5);
                Err(Failure::Retry)
            }
            Err(_) => Err(Failure::Retry),
        };
        if stop.load(Ordering::Acquire) {
            break;
        }
        match result {
            Ok(()) => break,
            Err(Failure::Stop(reason)) => {
                let _ = send.send(Event::Stopped(reason));
                break;
            }
            Err(Failure::Reset) => {
                state = Session::default();
                if send.send(Event::Gap).is_err() {
                    break;
                }
            }
            Err(Failure::Retry) => {}
        }
        if send.send(Event::Reconnecting).is_err() {
            break;
        }
        if started.elapsed() > Duration::from_secs(90) {
            delay = 5;
        }
        let since = Instant::now();
        while since.elapsed() < Duration::from_secs(delay) {
            if stop.load(Ordering::Acquire) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        delay = delay.saturating_mul(2).min(120);
    }
}

fn gateway_url(base: &str) -> Option<Url> {
    let mut url = Url::parse(base).ok()?;
    let host = url.host_str()?;
    if url.scheme() != "wss"
        || !(host == "gateway.discord.gg"
            || host.ends_with(".discord.gg")
            || host.ends_with(".discord.com"))
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_query(Some("v=10&encoding=json"));
    Some(url)
}

fn connect(state: &Session, data: &Value) -> Result<Socket, Failure> {
    let base = state
        .resume
        .as_ref()
        .map(|(_, url)| url.as_str())
        .or_else(|| data["url"].as_str())
        .ok_or(Failure::Retry)?;
    let url = gateway_url(base).ok_or(Failure::Stop("invalid_gateway"))?;
    let host = url.host_str().ok_or(Failure::Retry)?;
    let timeout = Duration::from_secs(8);
    let tcp = (host, 443)
        .to_socket_addrs()
        .map_err(|_| Failure::Retry)?
        .find_map(|addr| TcpStream::connect_timeout(&addr, timeout).ok())
        .ok_or(Failure::Retry)?;
    tcp.set_read_timeout(Some(timeout))
        .map_err(|_| Failure::Retry)?;
    tcp.set_write_timeout(Some(timeout))
        .map_err(|_| Failure::Retry)?;
    let control = tcp.try_clone().map_err(|_| Failure::Retry)?;
    let (socket, _) = tungstenite::client_tls(url.as_str(), tcp).map_err(|_| Failure::Retry)?;
    control
        .set_read_timeout(Some(Duration::from_millis(300)))
        .map_err(|_| Failure::Retry)?;
    Ok(socket)
}

fn write(socket: &mut Socket, v: Value) -> Result<(), Failure> {
    socket
        .send(Message::Text(v.to_string().into()))
        .map_err(|_| Failure::Retry)
}

fn on_close(code: u16) -> Failure {
    match code {
        4004 => Failure::Stop("invalid_credential"),
        4013 | 4014 => Failure::Stop("message_content_intent_required"),
        4010..=4012 => Failure::Stop("unsupported_gateway"),
        4007 | 4009 => Failure::Reset,
        _ => Failure::Retry,
    }
}

fn dispatch(
    state: &mut Session,
    send: &SyncSender<Event>,
    mut packet: Value,
) -> Result<(), Failure> {
    let seq = packet["s"].as_u64().ok_or(Failure::Reset)?;
    // READY belongs to a new session even when its first sequence is lower.
    if packet["t"] != "READY" && state.seq.is_some_and(|last| seq <= last) {
        return Ok(());
    }
    let kind = packet["t"].as_str().ok_or(Failure::Reset)?.to_owned();
    let data = packet["d"].take();
    let event = match kind.as_str() {
        "READY" => {
            let id = data["session_id"].as_str().ok_or(Failure::Reset)?;
            let url = data["resume_gateway_url"].as_str().ok_or(Failure::Reset)?;
            state.resume = Some((id.to_owned(), url.to_owned()));
            Event::Ready
        }
        "RESUMED" => Event::Resumed,
        _ => Event::Dispatch { kind, data },
    };
    // Never advance the resume cursor past an event the owner could not accept.
    send.try_send(event).map_err(|e| match e {
        TrySendError::Full(_) => Failure::Retry,
        TrySendError::Disconnected(_) => Failure::Stop("stopped"),
    })?;
    state.seq = Some(seq);
    Ok(())
}

fn drive(
    socket: &mut Socket,
    account: &Account,
    state: &mut Session,
    send: &SyncSender<Event>,
    stop: &AtomicBool,
) -> Result<(), Failure> {
    let mut interval = None;
    let mut due = Instant::now() + Duration::from_secs(15);
    let mut waiting = false;
    while !stop.load(Ordering::Acquire) {
        if Instant::now() >= due {
            let interval = interval.ok_or(Failure::Retry)?;
            if waiting {
                return Err(Failure::Retry);
            }
            write(socket, json!({"op":1,"d":state.seq}))?;
            waiting = true;
            due = Instant::now() + interval;
        }
        let packet: Value = match socket.read() {
            Ok(Message::Text(text)) => serde_json::from_str(&text).map_err(|_| Failure::Reset)?,
            Ok(Message::Close(Some(frame))) => return Err(on_close(frame.code.into())),
            Ok(Message::Close(None)) => return Err(Failure::Retry),
            Ok(_) => continue,
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
            {
                continue;
            }
            Err(_) => return Err(Failure::Retry),
        };
        match packet["op"].as_u64() {
            Some(10) => {
                let ms = packet["d"]["heartbeat_interval"]
                    .as_u64()
                    .filter(|ms| (1000..=300000).contains(ms))
                    .ok_or(Failure::Reset)?;
                interval = Some(Duration::from_millis(ms));
                let jitter = getrandom::u64().map_err(|_| Failure::Retry)? % ms;
                due = Instant::now() + Duration::from_millis(jitter);
                let token = account.token.as_str();
                if let (Some((session, _)), Some(seq)) = (&state.resume, state.seq) {
                    write(
                        socket,
                        json!({"op":6,"d":{"token":token,"session_id":session,"seq":seq}}),
                    )?;
                } else {
                    write(
                        socket,
                        json!({"op":2,"d":{"token":token,"intents":INTENTS,
                        "properties":{"os":std::env::consts::OS,"browser":"GuildRelay","device":"GuildRelay"}}}),
                    )?;
                }
            }
            Some(0) => dispatch(state, send, packet)?,
            Some(1) => write(socket, json!({"op":1,"d":state.seq}))?,
            Some(11) => waiting = false,
            Some(7) => return Err(Failure::Retry),
            Some(9) if packet["d"] == true => return Err(Failure::Retry),
            Some(9) => return Err(Failure::Reset),
            _ => {}
        }
    }
    let _ = socket.close(None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protects_identify_and_resume_destinations() {
        assert!(gateway_url("wss://gateway.discord.gg/").is_some());
        assert!(gateway_url("wss://gateway-us-east1-b.discord.gg/").is_some());
        for url in [
            "ws://gateway.discord.gg",
            "wss://notdiscord.gg",
            "wss://gateway.discord.gg.bad.test",
            "wss://name@gateway.discord.gg",
        ] {
            assert!(gateway_url(url).is_none());
        }
        assert!(matches!(on_close(4014), Failure::Stop(_)));
        assert!(matches!(on_close(4009), Failure::Reset));
    }
    #[test]
    fn a_fresh_session_can_begin_at_a_lower_sequence() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut state = Session {
            resume: None,
            seq: Some(100),
        };
        let packet = json!({"s":1,"t":"READY","d":{"session_id":"new","resume_gateway_url":"wss://gateway.discord.gg"}});
        assert!(dispatch(&mut state, &tx, packet).is_ok());
        assert_eq!(state.seq, Some(1));
        assert!(matches!(rx.recv(), Ok(Event::Ready)));
        assert!(dispatch(&mut state, &tx, json!({"s":2,"t":"RESUMED","d":{}})).is_ok());
        assert!(matches!(rx.recv(), Ok(Event::Resumed)));
    }

    #[test]
    fn full_channel_does_not_skip_the_replayed_event() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut session = Session::default();
        let ready = json!({"s":1,"t":"READY","d":{"session_id":"id","resume_gateway_url":"wss://gateway.discord.gg"}});
        assert!(dispatch(&mut session, &tx, ready).is_ok());
        let next = json!({"s":2,"t":"MESSAGE_DELETE","d":{"id":"42"}});
        assert!(matches!(
            dispatch(&mut session, &tx, next.clone()),
            Err(Failure::Retry)
        ));
        assert_eq!(session.seq, Some(1));
        assert!(matches!(rx.recv(), Ok(Event::Ready)));
        assert!(dispatch(&mut session, &tx, next).is_ok());
        assert_eq!(session.seq, Some(2));
        let _ = rx.recv().unwrap();
        assert!(
            dispatch(
                &mut session,
                &tx,
                json!({"s":1,"t":"MESSAGE_UPDATE","d":{}})
            )
            .is_ok()
        );
        assert!(rx.try_recv().is_err());
        assert_eq!(session.seq, Some(2));
    }
}
