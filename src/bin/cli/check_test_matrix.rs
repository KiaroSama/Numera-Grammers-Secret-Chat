use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::Map;

use crate::common::{Level, diagnostic, log};

const USAGE: &str = "Usage: Numera-Grammers-Secret-Chat check-test-matrix RECORDS --expect-legs N LEG [LEG ...] [--debug]\n\n[DEPRECATED] Validates archived Python-baseline JUnit evidence and its declared live-test skips.\nThe current Rust CI matrix uses Cargo tests and matrix-evidence; this subcommand is retained only for historical verification.";

pub(super) fn run(args: impl Iterator<Item = OsString>) -> ExitCode {
    let collected: Vec<OsString> = args.collect();
    if collected
        .iter()
        .any(|arg| matches!(arg.to_str(), Some("--help" | "-h")))
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if collected
        .iter()
        .any(|arg| matches!(arg.to_str(), Some("--version" | "-V")))
    {
        println!(
            "Numera-Grammers-Secret-Chat check-test-matrix {}",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    let mut args = collected.into_iter();
    let Some(records_arg) = args.next() else {
        log(Level::Error, USAGE);
        return ExitCode::from(2);
    };
    if records_arg.as_encoded_bytes().starts_with(b"-") {
        log(
            Level::Error,
            "Unrecognized argument; use --help for supported options",
        );
        return ExitCode::from(2);
    }
    let records_dir = PathBuf::from(records_arg);
    let mut expect_legs: Option<i64> = None;
    let mut legs: Vec<String> = Vec::new();
    let mut debug = false;

    while let Some(arg) = args.next() {
        match arg.to_str().unwrap_or_default() {
            "--expect-legs" => {
                if expect_legs.is_some() {
                    log(Level::Error, "--expect-legs must be specified exactly once");
                    return ExitCode::from(2);
                }
                let Some(n_str) = args.next() else {
                    log(Level::Error, "--expect-legs requires a positive integer");
                    return ExitCode::from(2);
                };
                match n_str.to_str().and_then(|value| value.parse::<i64>().ok()) {
                    Some(n) if n > 0 => expect_legs = Some(n),
                    _ => {
                        log(Level::Error, "--expect-legs must be a positive integer");
                        return ExitCode::from(2);
                    }
                }
            }
            "--debug" => debug = true,
            _ if arg.as_encoded_bytes().starts_with(b"-") || arg.to_str().is_none() => {
                log(
                    Level::Error,
                    "Unrecognized argument; use --help for supported options",
                );
                return ExitCode::from(2);
            }
            leg => legs.push(leg.to_owned()),
        }
    }

    let Some(expected_count) = expect_legs else {
        log(Level::Error, "--expect-legs is required");
        return ExitCode::from(2);
    };
    if legs.is_empty() {
        log(Level::Error, "At least one matrix leg name is required");
        return ExitCode::from(2);
    }

    let mut artifacts = Map::new();
    let collected = (|| -> Result<(), std::io::Error> {
        match std::fs::read_dir(&records_dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    let kind = entry.file_type()?;
                    let path = entry.path();
                    if kind.is_symlink() {
                        return Err(std::io::Error::other(
                            "artifact paths must not be symbolic links",
                        ));
                    }
                    if kind.is_dir() {
                        let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
                            std::io::Error::other("artifact name is not valid UTF-8")
                        })?;
                        let xml_path = path.join("junit.xml");
                        if !std::fs::symlink_metadata(&xml_path)?.file_type().is_file() {
                            return Err(std::io::Error::other(
                                "artifact evidence must be a regular file",
                            ));
                        }
                        let xml = std::fs::read_to_string(&xml_path)?;
                        artifacts.insert(name.to_owned(), serde_json::Value::String(xml));
                    }
                }
            }
            Err(err) => {
                return Err(err);
            }
        }
        Ok(())
    })();
    if let Err(err) = collected {
        diagnostic(
            Level::Error,
            format_args!("Matrix evidence could not be read completely: {err}"),
            "Matrix evidence could not be read completely",
        );
        return ExitCode::FAILURE;
    }
    if debug {
        log(
            Level::Debug,
            format_args!("Read {} artifact directories", artifacts.len()),
        );
    }

    match numera_grammers_secret_chat::ported::tool_check_test_matrix::validate(
        serde_json::Value::Object(artifacts),
        legs,
        expected_count,
    ) {
        Ok(result) => {
            if let Some(lines) = result["output"].as_array() {
                for line in lines {
                    if let Some(text) = line.as_str() {
                        if let Some(message) = text.strip_prefix("WARNING: ") {
                            diagnostic(Level::Warning, message, "Matrix evidence warning");
                        } else if let Some(message) = text.strip_prefix("INFO: ") {
                            diagnostic(Level::Info, message, "Checked matrix evidence");
                        } else {
                            diagnostic(
                                Level::Error,
                                text.strip_prefix("ERROR: ").unwrap_or(text),
                                "Matrix evidence rejected",
                            );
                        }
                    }
                }
            }
            let code = result["exit"].as_i64().unwrap_or(1);
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        Err(err) => {
            diagnostic(
                Level::Error,
                format_args!("Matrix evidence rejected: {err}"),
                "Matrix evidence rejected",
            );
            ExitCode::from(1)
        }
    }
}
