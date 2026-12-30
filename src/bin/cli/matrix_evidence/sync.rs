//! Synchronize and validate `migration/current-rust-cases.json` against `cargo test -- --list`.

use std::collections::BTreeSet;

use super::strip_ansi;

/// Parse `cargo test --all-features --all-targets -- --list` output (mixed stderr/stdout safe)
/// into canonical `<target>::<test_name>` identities matching `migration/current-rust-cases.json`.
pub fn parse_cargo_list(text: &str) -> Result<BTreeSet<String>, String> {
    let mut ids = BTreeSet::new();
    let mut current_label: Option<String> = None;
    let mut in_doc_tests = false;

    for raw in text.lines() {
        let line = strip_ansi(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Running ") {
            in_doc_tests = false;
            if let Some((label, _)) = rest.split_once(" (") {
                let normalized = label.trim().replace('\\', "/");
                if normalized.starts_with("tests/") || normalized.starts_with("unittests ") {
                    current_label = Some(normalized);
                    continue;
                }
            }
            // Non-test binary or unrecognized Running header — clear active suite.
            current_label = None;
            continue;
        }
        if trimmed.starts_with("Doc-tests ") {
            in_doc_tests = true;
            current_label = None;
            continue;
        }
        if in_doc_tests {
            continue;
        }
        if let Some(name) = trimmed.strip_suffix(": test") {
            let label = current_label
                .as_deref()
                .ok_or_else(|| format!("test entry without Running header: {trimmed}"))?;
            let id = format!("{label}::{name}");
            ids.insert(id);
        }
    }
    if ids.is_empty() {
        return Err("no test identities found in cargo --list output".into());
    }
    Ok(ids)
}

/// Compare a parsed `cargo test -- --list` inventory against a manifest JSON file.
pub fn check_manifest_sync(
    list_text: &str,
    manifest_json: &str,
    os_family: Option<&str>,
) -> Result<String, String> {
    let discovered = parse_cargo_list(list_text)?;
    let manifest: super::CurrentManifest =
        serde_json::from_str(manifest_json).map_err(|_| "Invalid current Rust matrix manifest")?;
    let mut expected: BTreeSet<String> = manifest.expected.into_iter().collect();
    if let Some(family) = os_family {
        if let Some(cases) = manifest.platform_excluded.get(family) {
            expected.retain(|id| !cases.contains(id));
        }
    } else {
        // When checking cross-platform without specifying an OS, ignore platform_excluded
        // entries only if caller checks exact list on Linux (where all unix tests exist).
        // No-op here: caller compares full `expected` set.
    }

    let missing: Vec<&String> = expected.difference(&discovered).collect();
    let extra: Vec<&String> = discovered.difference(&expected).collect();
    if missing.is_empty() && extra.is_empty() {
        return Ok(format!(
            "Manifest is in sync ({} test identities)",
            discovered.len()
        ));
    }
    let mut message = format!(
        "Manifest drift detected ({} missing from --list, {} extra in --list)",
        missing.len(),
        extra.len()
    );
    if !missing.is_empty() {
        let sample: Vec<&str> = missing.iter().take(20).map(|s| s.as_str()).collect();
        message.push_str(&format!("; missing: {sample:?}"));
    }
    if !extra.is_empty() {
        let sample: Vec<&str> = extra.iter().take(20).map(|s| s.as_str()).collect();
        message.push_str(&format!("; extra: {sample:?}"));
    }
    Err(message)
}
