use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::common::{Level, atomic, diagnostic, log};

const USAGE: &str = "Usage: Numera-Grammers-Secret-Chat generate-schema [--schema PATH] [--out JSON_PATH | --output RUST_PATH] [--check] [--debug]\n\nGenerates a deterministic constructor manifest (--out, the default) or a standalone Rust schema module (--output). Rust generation uses the bundled schema unless --schema is supplied and requires rustfmt on PATH. --check validates existing output without changing it.";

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
            "Numera-Grammers-Secret-Chat generate-schema {}",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    let mut args = collected.into_iter();
    let mut schema_path = PathBuf::from("schema/end-to-end.tl");
    let mut out_path = PathBuf::from("schema/secret_tl.generated.json");
    let mut check_only = false;
    let mut debug = false;
    let mut schema_explicit = false;
    let mut manifest_explicit = false;
    let mut rust_output = None;

    while let Some(arg) = args.next() {
        match arg.to_str().unwrap_or_default() {
            "--debug" => debug = true,
            "--check" => check_only = true,
            "--schema" if !schema_explicit => {
                if let Some(p) = args.next() {
                    schema_path = PathBuf::from(p);
                    schema_explicit = true;
                } else {
                    log(Level::Error, "--schema requires a path");
                    return ExitCode::from(2);
                }
            }
            "--out" if !manifest_explicit => {
                if let Some(p) = args.next() {
                    out_path = PathBuf::from(p);
                    manifest_explicit = true;
                } else {
                    log(Level::Error, "--out requires a path");
                    return ExitCode::from(2);
                }
            }
            "--output" if rust_output.is_none() => {
                if let Some(p) = args.next() {
                    rust_output = Some(PathBuf::from(p));
                } else {
                    log(Level::Error, "--output requires a path");
                    return ExitCode::from(2);
                }
            }
            _ => {
                log(
                    Level::Error,
                    "Unrecognized argument; use --help for supported options",
                );
                return ExitCode::from(2);
            }
        }
    }

    if manifest_explicit && rust_output.is_some() {
        log(
            Level::Error,
            "Choose either --out for JSON or --output for Rust",
        );
        return ExitCode::from(2);
    }
    let on_disk = rust_output.is_none() || schema_explicit;
    if !check_only && on_disk {
        let target = rust_output.as_deref().unwrap_or(&out_path);
        if let Err(reason) = verify_distinct_output(&schema_path, target) {
            log(Level::Error, reason);
            return ExitCode::FAILURE;
        }
    }
    let loaded = if on_disk {
        std::fs::read_to_string(&schema_path)
    } else {
        Ok(include_str!("../../../schema/end-to-end.tl").to_owned())
    };
    let source = match loaded {
        Ok(s) => s,
        Err(err) => {
            diagnostic(
                Level::Error,
                format_args!("Cannot read schema: {err}"),
                "Cannot read schema",
            );
            return ExitCode::from(1);
        }
    };

    if debug {
        log(
            Level::Debug,
            "Loaded schema input; constructor bodies are not logged",
        );
    }
    let inspected =
        match numera_grammers_secret_chat::ported::tool_generate_schema::inspect_checked_schema(
            source.clone(),
        ) {
            Ok(v) => v,
            Err(err) => {
                diagnostic(
                    Level::Error,
                    format_args!("Schema parse failed: {err}"),
                    "Schema parse failed",
                );
                return ExitCode::from(1);
            }
        };

    let ctor_count = inspected["count"].as_u64().unwrap_or(0);
    if ctor_count == 0 {
        log(
            Level::Error,
            "No constructors parsed; the schema may be incomplete",
        );
        return ExitCode::from(1);
    }

    if let Some(target) = rust_output {
        return generate_rust(&source, &target, check_only);
    }

    let mut rendered = match serde_json::to_string_pretty(&inspected) {
        Ok(s) => s,
        Err(err) => {
            diagnostic(
                Level::Error,
                format_args!("Failed to serialize schema output: {err}"),
                "Failed to serialize schema output",
            );
            return ExitCode::from(1);
        }
    };
    rendered.push('\n');

    if check_only {
        let existing = match std::fs::read_to_string(&out_path) {
            Ok(existing) => existing,
            Err(err) => {
                diagnostic(
                    Level::Error,
                    format_args!("Cannot read the existing manifest: {err}"),
                    "Cannot read the existing manifest",
                );
                return ExitCode::FAILURE;
            }
        };
        if existing == rendered {
            log(
                Level::Info,
                format_args!("Schema manifest is up to date ({ctor_count} constructors)"),
            );
            return ExitCode::SUCCESS;
        }
        log(
            Level::Error,
            "The manifest differs from the schema output; regenerate it",
        );
        return ExitCode::from(1);
    }

    if out_path.exists() {
        log(
            Level::Warning,
            "Replacing an existing schema manifest after successful validation",
        );
    }
    if let Err(err) = atomic::write(&out_path, rendered.as_bytes()) {
        diagnostic(
            Level::Error,
            format_args!("Failed to atomically replace the schema manifest: {err}"),
            "Failed to atomically replace or sync the schema manifest",
        );
        return ExitCode::from(1);
    }
    log(
        Level::Info,
        format_args!("Generated schema manifest with {ctor_count} constructors"),
    );
    ExitCode::SUCCESS
}

// The Rust path below copies explicit input to a temp file, so the original
// disk identity must be checked here, before parsing or publishing either mode.
fn verify_distinct_output(schema: &Path, target: &Path) -> Result<(), &'static str> {
    const ALIAS_ERROR: &str = "Schema output must not identify the input schema file";
    const IDENTITY_ERROR: &str = "Cannot verify schema input/output paths";
    let input = std::fs::canonicalize(schema).map_err(|_| IDENTITY_ERROR)?;
    match std::fs::canonicalize(target) {
        Ok(output) if output == input => Err(ALIAS_ERROR),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(IDENTITY_ERROR),
    }
}

fn generate_rust(source: &str, target: &Path, check: bool) -> ExitCode {
    use std::io::Write;
    let result = (|| -> Result<bool, String> {
        let mut input =
            tempfile::NamedTempFile::new().map_err(|err| format!("temp schema file: {err}"))?;
        input
            .write_all(source.as_bytes())
            .map_err(|err| format!("write temp schema: {err}"))?;
        input
            .flush()
            .map_err(|err| format!("flush temp schema: {err}"))?;
        numera_grammers_secret_chat::schema_generator::Generator::default()
            .generate(input.path(), target, check)
            .map_err(|err| format!("{err}"))
    })();
    match result {
        Ok(true) => {
            log(
                Level::Info,
                if check {
                    "Generated Rust schema is up to date"
                } else {
                    "Generated the standalone Rust schema module"
                },
            );
            ExitCode::SUCCESS
        }
        Ok(false) => {
            log(
                Level::Error,
                "The Rust schema output is absent or differs; regenerate it",
            );
            ExitCode::FAILURE
        }
        Err(reason) => {
            diagnostic(
                Level::Error,
                format_args!("Rust schema generation failed: {reason}"),
                "Rust schema generation failed; verify the output directory and rustfmt installation",
            );
            ExitCode::FAILURE
        }
    }
}
