use std::process::Command;

const CLI: &str = env!("CARGO_BIN_EXE_guild-relay");

#[test]
fn no_arguments_and_help_flags_show_usage() {
    for args in [&[][..], &["--help"], &["-h"]] {
        let output = Command::new(CLI).args(args).output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains("Usage: guild-relay"));
        assert!(help.contains("--version"));
    }
}

#[test]
fn version_matches_package_metadata() {
    for flag in ["--version", "-V"] {
        let output = Command::new(CLI).arg(flag).output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            concat!("GuildRelay ", env!("CARGO_PKG_VERSION"))
        );
    }
}

#[test]
fn invalid_arguments_are_rejected_without_echoing_their_values() {
    for args in [&["private-input"][..], &["--version", "private-input"]] {
        let output = Command::new(CLI).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("--help"));
        assert!(!error.contains("private-input"));
    }
}
