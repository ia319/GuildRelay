use guild_relay::access::Account;
use std::env;
use std::io::IsTerminal;
use std::process::ExitCode;

const HELP: &str = "GuildRelay

Usage: guild-relay [OPTIONS] [connect]

  connect        Link a Discord bot and subscriber on this computer

Options:
  -h, --help     Show this help
  -V, --version  Show the version";

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();

    if args.is_empty() || args == ["--help"] || args == ["-h"] {
        println!("{HELP}");
    } else if args == ["--version"] || args == ["-V"] {
        println!("GuildRelay {}", env!("CARGO_PKG_VERSION"));
    } else if args == ["connect"] && std::io::stdin().is_terminal() {
        match rpassword::prompt_password("Discord bot token (hidden): ")
            .map_err(|_| guild_relay::access::Error::Credential)
            .and_then(|token| {
                Account::connect(token, |link| eprintln!("Authorize in your browser: {link}"))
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
