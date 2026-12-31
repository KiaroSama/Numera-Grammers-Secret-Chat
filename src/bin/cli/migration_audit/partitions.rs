//! Validate that each legacy identity has exactly one owner mapping.

use std::collections::{BTreeMap, BTreeSet};

// The historical ledger keeps the names recorded at the migration baseline.
const MOVED_CASES: [(&str, &str); 7] = [
    (
        "tests/rust_manager_bounded.rs::custody_age_pause_preserves_original_obligation",
        "unittests src/lib.rs::manager::lifecycle::bounded_age_tests::custody_age_pause_preserves_original_obligation",
    ),
    (
        "tests/rust_manager_transient.rs::changed_authorization_refuses_without_recovery_effects",
        "tests/rust_manager_transient_lifecycle.rs::changed_authorization_refuses_without_recovery_effects",
    ),
    (
        "tests/rust_manager_transient.rs::real_grammers_authorization_surface_uses_caller_session_without_connection",
        "tests/rust_manager_transient_lifecycle.rs::real_grammers_authorization_surface_uses_caller_session_without_connection",
    ),
    (
        "tests/rust_manager_transient.rs::gap_completion_and_duplicate_preserve_original_delivery_ids",
        "tests/rust_manager_transient_lifecycle.rs::gap_completion_and_duplicate_preserve_original_delivery_ids",
    ),
    (
        "tests/rust_manager_transient.rs::gap_payload_stays_volatile_until_retention_expiry_suspends",
        "tests/rust_manager_transient_lifecycle.rs::gap_payload_stays_volatile_until_retention_expiry_suspends",
    ),
    (
        "tests/rust_manager_transient.rs::deadline_drops_transport_future_without_a_stale_owned_rpc",
        "tests/rust_manager_transient_lifecycle.rs::deadline_drops_transport_future_without_a_stale_owned_rpc",
    ),
    (
        "tests/rust_manager_restart.rs::relative_state_and_archive_keep_original_directory_after_cwd_change",
        "tests/rust_manager_restart_cwd.rs::relative_state_and_archive_keep_original_directory_after_cwd_change",
    ),
];

pub fn check_current_cases(
    historical: &BTreeSet<String>,
    current: &BTreeSet<String>,
) -> Result<(), &'static str> {
    let missing = historical.difference(current).map(String::as_str);
    let sources: BTreeSet<_> = MOVED_CASES.map(|(old, _)| old).into_iter().collect();
    let targets: BTreeSet<_> = MOVED_CASES.map(|(_, new)| new).into_iter().collect();
    if sources.len() != MOVED_CASES.len()
        || targets.len() != MOVED_CASES.len()
        || missing.collect::<BTreeSet<_>>() != sources
        || targets
            .into_iter()
            .any(|name| historical.contains(name) || !current.contains(name))
    {
        return Err("Current test inventory does not preserve historical cases");
    }
    Ok(())
}

pub fn check_partitions(
    aggregate: &BTreeMap<String, String>,
    partitions: &[BTreeMap<String, String>],
) -> Result<(), &'static str> {
    let mut union = BTreeMap::new();
    for partition in partitions {
        for (case, target) in partition {
            if union.insert(case.clone(), target.clone()).is_some() {
                return Err("A legacy identity appears in multiple owner ledgers");
            }
        }
    }
    if &union != aggregate {
        return Err("Owner ledgers disagree with the aggregate migration mapping");
    }
    Ok(())
}
