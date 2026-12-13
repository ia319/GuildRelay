//! The window owns one foreground runtime. Credentials use a different document
//! and IPC handler, never the shared panel or the agent transport.
use guild_relay::{
    access::Account,
    control::{self, Caller},
    relay::{self, State},
    runtime::Runtime,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{process::Command, sync::mpsc, time::Duration};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    platform::run_return::EventLoopExtRunReturn,
    window::WindowBuilder,
};
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};
use zeroize::Zeroizing;

#[derive(Deserialize)]
struct Request {
    id: u32,
    input: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    token: String,
    save: bool,
}
enum EventData {
    Prompt(u32),
    Submit(u32, Zeroizing<String>),
    Answer(u32, Value),
}
enum Work {
    Call(Request),
    Connect(u32, Zeroizing<String>),
}

fn open_link(link: &str) -> std::io::Result<()> {
    // Only static help URLs and the locally constructed authorization URL reach here.
    let system = std::path::PathBuf::from(
        std::env::var_os("SystemRoot").ok_or(std::io::ErrorKind::NotFound)?,
    )
    .join("System32");
    Command::new(system.join("rundll32.exe"))
        .arg("url.dll,FileProtocolHandler")
        .arg(link)
        .current_dir(system)
        .spawn()?;
    Ok(())
}

fn connect(runtime: &mut Option<Runtime>, input: &str) -> relay::Result<()> {
    if let Some(r) = runtime
        && r.list(None)?.iter().any(|s| s.state == State::Listening)
    {
        return Err(relay::Error::Conflict);
    }
    let Credentials { token, save } = serde_json::from_str(input)?;
    let account = Account::connect(token, |link| {
        let _ = open_link(link);
    })?;
    let session = Runtime::open(account.clone(), !save)?;
    if save {
        account.save()?;
    }
    *runtime = Some(session);
    Ok(())
}

fn worker(rx: mpsc::Receiver<Work>, proxy: EventLoopProxy<EventData>) {
    let mut runtime = None;
    loop {
        let reply = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Work::Call(request)) => {
                let result = if request.input["op"] == "help" {
                    let link = match request.input["page"].as_str() {
                        Some("guide") => {
                            Some("https://docs.discord.com/developers/quick-start/getting-started")
                        }
                        Some("portal") => Some("https://discord.com/developers/applications"),
                        Some("token") => Some(
                            "https://support-dev.discord.com/hc/en-us/articles/6470840524311-Why-can-t-I-copy-my-bot-s-token",
                        ),
                        _ => None,
                    };
                    if link.is_some_and(|link| open_link(link).is_ok()) {
                        json!({"status":"ok"})
                    } else {
                        json!({"status":"error","reason":"Could not open Discord help."})
                    }
                } else {
                    control::invoke(&mut runtime, &Caller::Local, request.input)
                };
                Some(EventData::Answer(request.id, result))
            }
            Ok(Work::Connect(id, raw)) => {
                let result = match connect(&mut runtime, &raw) {
                    Ok(()) => json!({"status":"ok"}),
                    Err(e) => json!({"status":"error", "reason":e.to_string()}),
                };
                Some(EventData::Answer(id, result))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if let Some(reply) = reply
            && proxy.send_event(reply).is_err()
        {
            break;
        }
        if let Some(r) = &mut runtime
            && r.tick().is_err()
        {
            r.stop();
        }
    }
}

fn isolated<'a>(context: &'a mut WebContext, html: &str) -> WebViewBuilder<'a> {
    WebViewBuilder::new_with_web_context(context)
        .with_html(html.replace("/* styles */", include_str!("../ui/styles.css")))
        .with_devtools(false)
        .with_incognito(true)
        .with_navigation_handler(|url| url == "about:blank")
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
}

fn reply(view: &WebView, id: u32, result: &Value) {
    // Encode as data, including keys that would have special meaning in a JS literal.
    let encoded = json!(result.to_string());
    let _ = view.evaluate_script(&format!("bridge.receive({id},JSON.parse({encoded}))"));
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut events = EventLoopBuilder::<EventData>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("GuildRelay")
        .with_inner_size(LogicalSize::new(940, 720))
        .with_min_inner_size(LogicalSize::new(320, 400))
        .build(&events)?;
    let (tx, rx) = mpsc::channel();
    let calls = tx.clone();
    let proxy = events.create_proxy();
    let page = include_str!("../ui/index.html")
        .replace("/* bridge */", include_str!("../ui/bridges/webview.js"))
        .replace("/* editor */", include_str!("../ui/editor.js"))
        .replace("/* app */", include_str!("../ui/app.js"));
    let mut context = WebContext::new(Some(relay::directory()?.join("webview")));
    let view = isolated(&mut context, &page)
        .with_ipc_handler(move |req| {
            if let Ok(request) = serde_json::from_str::<Request>(req.body()) {
                if request.input["op"] == "connect" {
                    let _ = proxy.send_event(EventData::Prompt(request.id));
                } else {
                    let _ = calls.send(Work::Call(request));
                }
            }
        })
        .build(&window)?;
    let proxy = events.create_proxy();
    std::thread::spawn(move || worker(rx, proxy));
    let events_proxy = events.create_proxy();
    let mut prompt = None;
    let failed = json!({"status":"error","reason":"Could not open credential entry. Check the local window."});
    events.run_return(|event, target, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                window_id,
                ..
            } => {
                if window_id == window.id() {
                    *flow = ControlFlow::Exit;
                } else if let Some((id, _, _)) = prompt.take() {
                    reply(&view, id, &json!({"status":"cancelled"}));
                }
            }
            Event::UserEvent(EventData::Prompt(id)) => {
                let mut create = || -> Result<_, Box<dyn std::error::Error>> {
                    let dialog = WindowBuilder::new()
                        .with_title("GuildRelay · Local credentials")
                        .with_inner_size(LogicalSize::new(440, 400))
                        .build(target)?;
                    let sender = events_proxy.clone();
                    let form = isolated(&mut context, include_str!("../ui/credentials.html"))
                        .with_ipc_handler(move |req| {
                            let _ = sender
                                .send_event(EventData::Submit(id, Zeroizing::new(req.into_body())));
                        })
                        .build(&dialog)?;
                    Ok((id, form, dialog))
                };
                if prompt.is_none()
                    && let Ok(created) = create()
                {
                    prompt = Some(created);
                } else {
                    reply(&view, id, &failed);
                }
            }
            Event::UserEvent(EventData::Submit(id, raw))
                if prompt.as_ref().is_some_and(|(open, _, _)| *open == id) =>
            {
                prompt = None;
                let _ = tx.send(Work::Connect(id, raw));
            }
            Event::UserEvent(EventData::Answer(id, data)) => reply(&view, id, &data),
            _ => {}
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_credentials_cannot_establish_a_session() {
        let mut r = None;
        assert!(connect(&mut r, r#"{"token":"","save":false}"#).is_err());
        assert!(r.is_none());
    }
}
