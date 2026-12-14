//! The window owns one foreground runtime. Credentials use a different document
//! and IPC handler, never the shared panel or the agent transport.
use guild_relay::{
    access::Account,
    control::{self, Caller},
    relay,
    runtime::Runtime,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    process::Command,
    sync::mpsc,
    time::Duration,
};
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
    Draft(Value),
    Connect(u32, Zeroizing<String>),
}

fn open_link(link: &str) -> std::io::Result<()> {
    // Only static help URLs and the locally constructed authorization URL reach here.
    #[cfg(windows)]
    {
        let system = std::path::PathBuf::from(
            std::env::var_os("SystemRoot").ok_or(std::io::ErrorKind::NotFound)?,
        )
        .join("System32");
        Command::new(system.join("rundll32.exe"))
            .arg("url.dll,FileProtocolHandler")
            .arg(link)
            .current_dir(system)
            .spawn()?;
    }
    #[cfg(unix)]
    {
        #[cfg(target_os = "macos")]
        let opener = "/usr/bin/open";
        #[cfg(target_os = "linux")]
        let opener = "xdg-open";
        // Launchers may stay open during OAuth. Wait off the UI worker
        // and never feed their output into the host's approval pipe.
        let mut child = Command::new(opener)
            .arg(link)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    Ok(())
}

fn connect(runtime: &mut Option<Runtime>, input: &str) -> relay::Result<()> {
    if let Some(r) = runtime
        && r.owns_listeners()?
    {
        return Err(relay::Error::Conflict);
    }
    let Credentials { token, save } = serde_json::from_str(input)?;
    let account = Account::connect(token, open_link)?;
    let session = Runtime::open(account.clone(), !save)?;
    if save {
        if session
            .list(None)?
            .iter()
            .any(|s| s.state == relay::State::Listening)
        {
            return Err(relay::Error::Conflict);
        }
        account.save()?;
    }
    *runtime = Some(session);
    Ok(())
}

fn worker(rx: mpsc::Receiver<Work>, proxy: EventLoopProxy<EventData>, hosted: bool) {
    let mut runtime = None;
    let mut draft = Value::Null;
    let mut resolution = Value::Null;
    loop {
        let reply = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Work::Draft(value)) => {
                if value.get("resolved").is_some() {
                    resolution = value;
                    draft = Value::Null;
                } else {
                    draft = value;
                    resolution = Value::Null;
                }
                None
            }
            Ok(Work::Call(request)) => {
                let op = request.input["op"].as_str().unwrap_or_default();
                let result = if hosted && op == "decide" {
                    let current =
                        control::invoke(&mut runtime, &Caller::Local, json!({"op":"status"}));
                    let approved = request.input["approved"] == true;
                    if !draft["request_id"].is_string()
                        || request.input["request_id"] != draft["request_id"]
                    {
                        json!({"status":"error","reason":"Request changed. Reopen the review."})
                    } else if approved
                        && (current["temporary"] != false
                            || current["bot_id"] != request.input["bot"]
                            || current["user_id"] != request.input["user"])
                    {
                        json!({"status":"error","reason":"Check the saved connection and try again."})
                    } else {
                        let response = json!({"request_id":draft["request_id"],"approved":approved,
                            "bot":current["bot_id"],"user":current["user_id"]});
                        draft = Value::Null;
                        if writeln!(std::io::stdout().lock(), "{response}").is_ok() {
                            json!({"status":"ok"})
                        } else {
                            json!({"status":"error","reason":"Host disconnected."})
                        }
                    }
                } else if hosted && op == "status" {
                    let mut status = control::invoke(&mut runtime, &Caller::Local, request.input);
                    status["draft"] = draft.clone();
                    status["resolution"] = resolution.clone();
                    status
                } else if request.input["op"] == "help" {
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
    // WebView2 reports NavigateToString as a data URL. Allow exactly the
    // initial bundled document, then reject every further navigation.
    let initial = std::cell::Cell::new(true);
    WebViewBuilder::new_with_web_context(context)
        .with_html(html.replace("/* styles */", include_str!("../ui/styles.css")))
        .with_devtools(false)
        .with_incognito(true)
        .with_navigation_handler(move |url| {
            initial.replace(false) && (url == "about:blank" || url.starts_with("data:text/html"))
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
}

fn local_page() -> String {
    include_str!("../ui/index.html")
        .replace("<!-- brand -->", include_str!("../assets/guild-relay.svg"))
        .replace("/* bridge */", include_str!("../ui/bridges/webview.js"))
        .replace("/* editor */", include_str!("../ui/editor.js"))
        .replace("/* app */", include_str!("../ui/app.js"))
}

fn build_view(
    builder: WebViewBuilder<'_>,
    window: &tao::window::Window,
) -> Result<WebView, Box<dyn std::error::Error>> {
    #[cfg(target_os = "linux")]
    {
        use gtk::{gdk_pixbuf::Pixbuf, prelude::GtkWindowExt};
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let icon = Pixbuf::from_read(std::io::Cursor::new(
            include_bytes!("../assets/guild-relay.png").as_slice(),
        ))?;
        window.gtk_window().set_icon(Some(&icon));
        let container = window.default_vbox().ok_or("Missing GTK container")?;
        Ok(builder.build_gtk(container)?)
    }
    #[cfg(windows)]
    {
        use tao::{
            dpi::PhysicalSize,
            platform::windows::{IconExtWindows, WindowExtWindows},
            window::Icon,
        };
        window.set_window_icon(Some(Icon::from_resource(
            1,
            Some(PhysicalSize::new(32, 32)),
        )?));
        window.set_taskbar_icon(Some(Icon::from_resource(
            1,
            Some(PhysicalSize::new(64, 64)),
        )?));
    }
    #[cfg(not(target_os = "linux"))]
    Ok(builder.build(window)?)
}

fn reply(view: &WebView, id: u32, result: &Value) {
    // Encode as data, including keys that would have special meaning in a JS literal.
    let encoded = json!(result.to_string());
    let _ = view.evaluate_script(&format!("bridge.receive({id},JSON.parse({encoded}))"));
}

pub fn run(hosted: bool) -> Result<(), Box<dyn std::error::Error>> {
    let mut events = EventLoopBuilder::<EventData>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("GuildRelay")
        .with_inner_size(LogicalSize::new(940, 720))
        .with_min_inner_size(LogicalSize::new(320, 400))
        .build(&events)?;
    let (tx, rx) = mpsc::channel();
    let calls = tx.clone();
    let proxy = events.create_proxy();
    let page = local_page();
    let mut context = WebContext::new(Some(relay::directory()?.join("webview")));
    let builder = isolated(&mut context, &page).with_ipc_handler(move |req| {
        if let Ok(request) = serde_json::from_str::<Request>(req.body()) {
            if request.input["op"] == "connect" {
                let _ = proxy.send_event(EventData::Prompt(request.id));
            } else {
                let _ = calls.send(Work::Call(request));
            }
        }
    });
    let view = build_view(builder, &window)?;
    let proxy = events.create_proxy();
    if hosted {
        writeln!(std::io::stdout().lock(), "{}", json!({"ready":true}))?;
        let draft_tx = tx.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if let Ok(value) = serde_json::from_str(&line)
                    && draft_tx.send(Work::Draft(value)).is_err()
                {
                    return;
                }
            }
            let _ = draft_tx.send(Work::Draft(Value::Null));
        });
    }
    std::thread::spawn(move || worker(rx, proxy, hosted));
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
                    let builder = isolated(&mut context, include_str!("../ui/credentials.html"))
                        .with_ipc_handler(move |req| {
                            let _ = sender
                                .send_event(EventData::Submit(id, Zeroizing::new(req.into_body())));
                        });
                    let form = build_view(builder, &dialog)?;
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
    #[cfg(windows)]
    #[ignore = "Requires a Windows desktop and the WebView2 Runtime"]
    fn local_panel_completes_a_webview_round_trip() {
        use std::time::Instant;
        use tao::platform::windows::EventLoopBuilderExtWindows;

        let mut events = EventLoopBuilder::<String>::with_user_event()
            .with_any_thread(true)
            .build();
        let window = WindowBuilder::new()
            .with_visible(false)
            .build(&events)
            .unwrap();
        let proxy = events.create_proxy();
        let profile = tempfile::tempdir().unwrap();
        let mut context = WebContext::new(Some(profile.path().to_owned()));
        let view = isolated(&mut context, &local_page())
            .with_ipc_handler(move |req| {
                let _ = proxy.send_event(req.into_body());
            })
            .build(&window)
            .unwrap();
        let credentials = WindowBuilder::new()
            .with_visible(false)
            .build(&events)
            .unwrap();
        let proxy = events.create_proxy();
        let entry = isolated(&mut context, include_str!("../ui/credentials.html"))
            .with_initialization_script(
                "window.addEventListener('DOMContentLoaded',()=>window.ipc.postMessage('ready'))",
            )
            .with_ipc_handler(move |req| {
                let _ = proxy.send_event(req.into_body());
            })
            .build(&credentials)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut connected = false;
        let mut submitted = false;
        events.run_return(|event, _, flow| {
            *flow = ControlFlow::WaitUntil(deadline);
            if let Event::UserEvent(value) = event {
                match value.as_str() {
                    "visible" => connected = true,
                    "ready" => {
                        let synthetic = "document.querySelector('input').value='synthetic'; document.querySelector('button').click()";
                        entry.evaluate_script(synthetic).unwrap();
                    }
                    _ => {
                        if let Ok(request) = serde_json::from_str::<Request>(&value) {
                            assert_eq!(request.input,json!({"op":"status"}));
                            let missing = json!({"status":"needs_user_action","reason":"bot_not_connected"});
                            reply(&view, request.id, &missing);
                            let check = "if (!document.querySelector('#setup').hidden) window.ipc.postMessage('visible')";
                            view.evaluate_script(check).unwrap();
                        } else if let Ok(input) = serde_json::from_str::<Credentials>(&value) {
                            submitted = !input.save && input.token == "synthetic";
                        }
                    }
                }
            }
            if Instant::now() >= deadline || (connected && submitted) {
                *flow = ControlFlow::Exit;
            }
        });
        assert!(connected, "WebView2 did not render the local setup page");
        assert!(submitted, "The isolated credential form did not submit");
    }

    #[test]
    fn invalid_credentials_cannot_establish_a_session() {
        let mut r = None;
        assert!(connect(&mut r, r#"{"token":"","save":false}"#).is_err());
        assert!(r.is_none());
    }
}
