mod check_test_matrix;
mod generate_schema;
mod matrix_evidence;
mod migration_audit;
mod prepare_sdk;

use crate::common::{Level, diagnostic, with_log};
use std::{
    ffi::{OsStr, OsString},
    process::ExitCode,
};

pub(super) const EMBEDDED_LOGO_PNG: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/logo.png"));

const USAGE: &str = "Usage: Numera-Grammers-Secret-Chat <SUBCOMMAND> [ARGS]
       Numera-Grammers-Secret-Chat --help | -h | help
       Numera-Grammers-Secret-Chat --version | -V
       Numera-Grammers-Secret-Chat --logo

Subcommands:
  prepare-sdk        Prepare the SDK from a verified source checkout
  generate-schema    Generate or check schema output
  migration-audit    Inspect the archived migration ledger
  check-test-matrix  Check archived Python JUnit evidence
  matrix-evidence    Check Rust test, coverage, or doctest evidence

Run Numera-Grammers-Secret-Chat <SUBCOMMAND> --help for command options.";

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> ExitCode {
    let command = args.next();
    match command.as_deref().and_then(OsStr::to_str) {
        Some("prepare-sdk") => with_log("prepare-sdk", || prepare_sdk::run(args)),
        Some("generate-schema") => with_log("generate-schema", || generate_schema::run(args)),
        Some("migration-audit") => with_log("migration-audit", || migration_audit::run(args)),
        Some("check-test-matrix") => with_log("check-test-matrix", || check_test_matrix::run(args)),
        Some("matrix-evidence") => with_log("matrix-evidence", || run_matrix_evidence(args)),
        Some("--help" | "-h" | "help") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("--version" | "-V") => {
            println!("Numera-Grammers-Secret-Chat {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--logo") => {
            println!(
                "Numera-Grammers-Secret-Chat logo-png {} bytes",
                EMBEDDED_LOGO_PNG.len()
            );
            ExitCode::SUCCESS
        }
        _ => {
            let error = if command.is_none() {
                "Missing subcommand"
            } else {
                "Unknown subcommand"
            };
            eprintln!(
                "{error}. Usage: Numera-Grammers-Secret-Chat <SUBCOMMAND> [ARGS]. See --help."
            );
            ExitCode::from(2)
        }
    }
}

fn run_matrix_evidence(args: impl Iterator<Item = OsString>) -> ExitCode {
    let args = args.collect::<Vec<_>>();
    if args
        .iter()
        .any(|arg| matches!(arg.to_str(), Some("--help" | "-h")))
    {
        println!("{}", matrix_evidence::USAGE);
        return ExitCode::SUCCESS;
    }
    if args
        .iter()
        .any(|arg| matches!(arg.to_str(), Some("--version" | "-V")))
    {
        println!(
            "Numera-Grammers-Secret-Chat matrix-evidence {}",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    match matrix_evidence::run(args) {
        Ok(summary) => {
            diagnostic(Level::Info, summary, "Rust evidence checks passed");
            ExitCode::SUCCESS
        }
        Err(matrix_evidence::CliError::Usage(error)) => {
            diagnostic(
                Level::Error,
                format_args!("{error}"),
                "Invalid matrix-evidence arguments",
            );
            ExitCode::from(2)
        }
        Err(matrix_evidence::CliError::Runtime(error)) => {
            diagnostic(
                Level::Error,
                format_args!("Rust matrix evidence rejected: {error}"),
                "Rust matrix evidence rejected",
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::run;
    use std::{ffi::OsString, process::ExitCode};

    #[test]
    fn embedded_logo_png_has_valid_signature() {
        assert!(super::EMBEDDED_LOGO_PNG.len() > 1024);
        assert_eq!(
            &super::EMBEDDED_LOGO_PNG[..8],
            b"\x89PNG\r\n\x1a\n",
            "embedded logo must be a valid PNG image"
        );
    }

    #[test]
    fn top_level_options_and_usage_errors_have_distinct_exit_codes() {
        for option in ["--help", "-h", "help", "--version", "-V", "--logo"] {
            assert_eq!(
                run(std::iter::once(OsString::from(option))),
                ExitCode::SUCCESS
            );
        }
        let usage_error = ExitCode::from(2);
        assert_eq!(run(std::iter::empty()), usage_error);
        assert_eq!(run(std::iter::once(OsString::from("unknown"))), usage_error);
    }
}
