use std::env;
use std::process::ExitCode;

const HELP: &str = "GuildRelay

Usage: guild-relay [OPTIONS]

Options:
  -h, --help     Show this help
  -V, --version  Show the version";

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();

    if args.is_empty() || args == ["--help"] || args == ["-h"] {
        println!("{HELP}");
    } else if args == ["--version"] || args == ["-V"] {
        println!("GuildRelay {}", env!("CARGO_PKG_VERSION"));
    } else {
        eprintln!("Invalid arguments. Run 'guild-relay --help' for usage.");
        return ExitCode::from(2);
    }

    ExitCode::SUCCESS
}
