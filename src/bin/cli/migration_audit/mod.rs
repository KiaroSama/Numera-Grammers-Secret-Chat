//! Report migration coverage without converting unimplemented cases into passes.

use crate::common::{Level, log};
use partitions::{check_current_cases, check_partitions};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    process::ExitCode,
};
mod partitions;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    baseline_commit: String,
    expected_cases: usize,
    cases: Vec<String>,
    mappings: BTreeMap<String, String>,
}
#[derive(Deserialize)]
struct CurrentInventory {
    expected: BTreeSet<String>,
}
pub(super) fn run(args: impl Iterator<Item = OsString>) -> ExitCode {
    const USAGE: &str = "Usage: Numera-Grammers-Secret-Chat migration-audit [--require-complete]\n\nInspect the archived Python-to-Rust migration ledger.";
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
            "Numera-Grammers-Secret-Chat migration-audit {}",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    let require_complete = match collected.as_slice() {
        [] => false,
        [flag] if flag.to_str() == Some("--require-complete") => true,
        _ => {
            log(Level::Error, USAGE);
            return ExitCode::from(2);
        }
    };
    match audit() {
        Ok(complete) => {
            if complete || !require_complete {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            crate::common::diagnostic(
                Level::Error,
                format_args!("The migration ledger is invalid: {err}"),
                "The migration ledger is invalid; no parity result was recorded.",
            );
            ExitCode::FAILURE
        }
    }
}
fn audit() -> Result<bool, Box<dyn std::error::Error>> {
    let ledger: Ledger =
        serde_json::from_str(include_str!("../../../../migration/legacy-cases.json"))?;
    let partitions = [
        include_str!("../../../../migration/core-mappings.json"),
        include_str!("../../../../migration/manager-mappings.json"),
        include_str!("../../../../migration/export-mappings.json"),
        include_str!("../../../../migration/primitive-mappings.json"),
        include_str!("../../../../migration/rekey-mappings.json"),
        include_str!("../../../../migration/security-mappings.json"),
        include_str!("../../../../migration/ci-mappings.json"),
    ]
    .map(serde_json::from_str)
    .into_iter()
    .collect::<Result<Vec<BTreeMap<String, String>>, _>>()?;
    check_partitions(&ledger.mappings, &partitions)?;
    let cases = ledger.cases.iter().collect::<BTreeSet<_>>();
    let rust_cases: BTreeSet<String> =
        serde_json::from_str(include_str!("../../../../migration/rust-cases.json"))?;
    let current: CurrentInventory = serde_json::from_str(include_str!(
        "../../../../migration/current-rust-cases.json"
    ))?;
    if cases.len() != ledger.expected_cases
        || cases.len() != ledger.cases.len()
        || ledger.expected_cases != 1851
        || ledger.baseline_commit != "d53c7c21574ac404e01b8c3535b0d0fcfa25a193"
        || ledger.mappings.keys().any(|case| !cases.contains(case))
        || ledger
            .mappings
            .values()
            .any(|name| name.is_empty() || !rust_cases.contains(name))
        || ledger.mappings.values().collect::<BTreeSet<_>>().len() != ledger.mappings.len()
    {
        return Err("Invalid case mapping".into());
    }
    check_current_cases(&rust_cases, &current.expected)?;
    log(
        Level::Info,
        format_args!("Baseline: {}", ledger.baseline_commit),
    );
    log(
        Level::Info,
        format_args!("Legacy CI cases: {}", cases.len()),
    );
    log(
        Level::Info,
        format_args!("Mapped Rust scenario identities: {}", ledger.mappings.len()),
    );
    log(
        Level::Info,
        format_args!(
            "Legacy cases without a native mapping: {}",
            cases.len() - ledger.mappings.len()
        ),
    );
    let complete =
        cases.len() == ledger.mappings.len() && rust_cases.len() == ledger.expected_cases;
    log(
        Level::Info,
        "Mapping completeness does not prove execution; validate the current seven-leg logs with Numera-Grammers-Secret-Chat matrix-evidence.",
    );
    if !complete {
        log(
            Level::Warning,
            "INCOMPLETE: Rust tests passing does not establish migration parity.",
        );
    }
    Ok(complete)
}
