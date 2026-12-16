use guild_relay::access::Account;
use std::env;
use std::io::IsTerminal;
use std::process::ExitCode;

#[cfg(all(
    any(windows, target_os = "macos", target_os = "linux"),
    feature = "desktop"
))]
mod desktop;

const HELP: &str = "GuildRelay

Usage: guild-relay [OPTIONS] [connect|bind|panel|stdio|mcp|schema]

  connect        Link a Discord bot and subscriber on this computer
  bind           Approve an exact source and conversation interactively
  panel          Open the local management window
  schema TYPE    Print the observation or subscription JSON Schema
  stdio          Read one JSON request per line until EOF
  mcp            Serve the GuildRelay MCP tools over stdio

Options:
  -h, --help     Show this help
  -V, --version  Show the version";

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();

    if args.is_empty() || args == ["--help"] || args == ["-h"] {
        println!("{HELP}");
    } else if args == ["--version"] || args == ["-V"] {
        println!("GuildRelay {}", env!("CARGO_PKG_VERSION"));
    } else if args == ["schema", "observation"] || args == ["schema", "subscription"] {
        let schema = if args[1] == "observation" {
            schemars::schema_for!(guild_relay::message::Observation)
        } else {
            schemars::schema_for!(guild_relay::relay::Spec)
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&schema).expect("schema is JSON")
        );
    } else if args == ["panel"] || args == ["panel", "--hosted"] && !std::io::stdin().is_terminal()
    {
        #[cfg(all(
            any(windows, target_os = "macos", target_os = "linux"),
            feature = "desktop"
        ))]
        match desktop::run(args.len() == 2) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Could not open the panel. Check the system web view or use the CLI. {e}")
            }
        }
        #[cfg(not(all(
            any(windows, target_os = "macos", target_os = "linux"),
            feature = "desktop"
        )))]
        eprintln!("The local panel needs a desktop build and a system web view. Use the CLI.");
        return ExitCode::FAILURE;
    } else if args == ["bind"] && std::io::stdin().is_terminal() {
        if let Err(e) = bind() {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    } else if args == ["mcp"] || args == ["stdio"] {
        if guild_relay::control::serve(args == ["mcp"]).is_err() {
            return ExitCode::FAILURE;
        }
    } else if args == ["connect"] && std::io::stdin().is_terminal() {
        match rpassword::prompt_password("Discord bot token (hidden): ")
            .map_err(|_| guild_relay::access::Error::Credential)
            .and_then(|token| {
                use std::io::Write;
                Account::connect(token, |link| {
                    writeln!(
                        std::io::stderr().lock(),
                        "Authorize in your browser: {link}"
                    )
                })
            })
            .and_then(|account| account.save())
        {
            Ok(()) => println!("Connected. No subscriptions started."),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        eprintln!("Invalid arguments. Run 'guild-relay --help' for usage.");
        return ExitCode::from(2);
    }

    ExitCode::SUCCESS
}

fn bind() -> Result<(), Box<dyn std::error::Error>> {
    use guild_relay::{config::Config, relay::Spec, runtime::Runtime};
    let account = Account::saved()?;
    let ask = |question: &str| -> std::io::Result<String> {
        eprintln!("{question}");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok(line.trim().to_owned())
    };
    let guilds = account.guilds()?;
    for (i, (_, name)) in guilds.iter().enumerate() {
        eprintln!("{}: {:?}", i + 1, name);
    }
    let index = ask("Choose a server by number")?.parse::<usize>()?;
    let guild = guilds.get(index.wrapping_sub(1)).ok_or("Unknown server")?.0;
    let channels = account.channels(guild)?;
    for (i, c) in channels.iter().enumerate() {
        eprintln!("{}: {:?}", i + 1, c.name);
    }
    let index = ask("Choose a channel by number")?.parse::<usize>()?;
    let channel = channels
        .get(index.wrapping_sub(1))
        .ok_or("Unknown channel")?;
    let conversation = match guild_relay::hosts::current_target() {
        Some(id) => id,
        None => ask("Destination conversation ID or reader:alias")?,
    };
    let file = ask("Path to a private TOML configuration, or Enter for defaults")?;
    let config = if file.is_empty() {
        let mut config = Config::parse("version = 1")?;
        config.delivery.mode = guild_relay::hosts::Host::resolve(&conversation)?.default_mode();
        config
    } else {
        Config::load(std::path::Path::new(&file))?
    };
    eprintln!(
        "Discord {guild} / {:?} ({}) to conversation {conversation:?} using {:?}.",
        channel.name, channel.id, config.delivery.mode
    );
    if config.delivery.mode != guild_relay::config::Mode::OnDemand {
        eprintln!(
            "Desktop delivery can wake this conversation and insert corrections. Verify read-only access, disabled networking and tool restrictions yourself. Desktop tools cannot check these settings."
        );
    }
    if ask(
        "Only share authorized data with a restricted analysis conversation. Type APPROVE to save.",
    )? != "APPROVE"
    {
        return Err("Cancelled".into());
    }
    let sub = Runtime::open(account, false)?.grant(Spec {
        selection: Default::default(),
        guild,
        channel: channel.id,
        conversation,
        task: String::new(),
        config,
    })?;
    println!("Saved subscription {}. Monitoring is stopped.", sub.id);
    Ok(())
}
