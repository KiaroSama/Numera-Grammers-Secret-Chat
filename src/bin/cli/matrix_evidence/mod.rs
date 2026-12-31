//! Fail closed on incomplete Rust execution evidence, including declared skips.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};
mod coverage;
pub use coverage::check_coverage;
mod doctests;
use doctests::check_doctests;
pub mod sync;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CliError {
    Usage(String),
    Runtime(String),
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Usage(msg) | Self::Runtime(msg) => f.write_str(msg),
        }
    }
}

fn leg_os_family(leg: &str) -> Option<&'static str> {
    if leg.contains("-windows-") {
        Some("windows")
    } else if leg.contains("-ubuntu-") || leg.contains("-linux-") {
        Some("linux")
    } else {
        None
    }
}

fn expand_excluded_key(key: &str) -> Vec<String> {
    match key {
        "windows" | "linux" => LEGS
            .iter()
            .filter(|leg| leg_os_family(leg) == Some(key))
            .map(|leg| (*leg).to_owned())
            .collect(),
        other => vec![other.to_owned()],
    }
}
pub const EXPECTED_CASES: usize = 1851;
pub const SUPPLEMENTAL_CASES: [&str; 9] = [
    "unittests src/lib.rs::aes_ige::tests::decryption_rejects_partial_blocks - should panic",
    "unittests src/lib.rs::aes_ige::tests::encryption_rejects_partial_blocks - should panic",
    "unittests src/lib.rs::aes_ige::tests::streaming_matches_reference",
    "unittests src/lib.rs::aes_ige::tests::unaligned_buffers_match_reference",
    "unittests src/lib.rs::chat::validation::signed_secret_chat_id_validates_only_when_nonzero",
    "unittests src/lib.rs::ingress::strong_tests::signed_secret_chat_id_for_strong_replay_must_be_nonzero",
    "unittests src/lib.rs::ingress::strong_tests::signed_secret_chat_id_for_unknown_discard_must_be_nonzero",
    "unittests src/lib.rs::storage::lifecycle_tests::signed_secret_chat_id_is_retained_in_malformed_record_errors",
    "unittests src/lib.rs::storage::lifecycle_tests::signed_secret_chat_id_survives_file_reopen",
];
pub const LEGS: [&str; 7] = [
    "rust-ubuntu-24.04-x86_64-1.95.0-debug",
    concat!(
        "rust-ubuntu-24.04-x86_64-",
        env!("NUMERA_PINNED_RUST"),
        "-debug"
    ),
    concat!(
        "rust-ubuntu-24.04-x86_64-",
        env!("NUMERA_PINNED_RUST"),
        "-release"
    ),
    concat!(
        "rust-ubuntu-24.04-x86_64-",
        env!("NUMERA_PINNED_RUST"),
        "-portable-aes"
    ),
    concat!(
        "rust-ubuntu-24.04-arm-aarch64-",
        env!("NUMERA_PINNED_RUST"),
        "-release"
    ),
    WINDOWS_LEGS[0],
    WINDOWS_LEGS[1],
];
pub const LIVE_CASES: [&str; 10] = [
    "tests/rust_live_interop.rs::both_ends_agree_on_key_fingerprint",
    "tests/rust_live_interop.rs::message_crosses_both_directions",
    "tests/rust_live_interop.rs::closing_here_refuses_later_send",
    "tests/rust_live_interop.rs::media_opened_by_official_client",
    "tests/rust_live_interop.rs::incoming_file_decrypts_and_is_written",
    "tests/rust_live_interop.rs::official_client_accepts_rekey",
    "tests/rust_live_interop.rs::pair_text_rekey_files_and_restart",
    "tests/rust_live_interop.rs::peer_close_arrives_on_update_sync",
    "tests/rust_live_interop.rs::sending_after_peer_close_ends_local_chat",
    "tests/rust_live_interop.rs::delete_both_sides_removes_peer_chat",
];
pub const WINDOWS_LEGS: [&str; 2] = [
    concat!(
        "rust-windows-2025-x86_64-",
        env!("NUMERA_PINNED_RUST"),
        "-release"
    ),
    concat!(
        "rust-windows-11-arm-aarch64-",
        env!("NUMERA_PINNED_RUST"),
        "-release"
    ),
];
pub const WINDOWS_CASES: [&str; 3] = [
    "unittests src/lib.rs::storage::contract_tests::file_backend_is_owner_only",
    "unittests src/lib.rs::storage::guard_tests::symlinked_store_refuses_without_touching_target",
    "unittests src/lib.rs::storage::guard_tests::ordinary_directory_sync_failure_warns_after_whole_replace",
];
#[derive(Clone)]
pub struct Policy {
    pub expected: BTreeSet<String>,
    pub live: BTreeSet<String>,
    pub platform: BTreeMap<String, BTreeSet<String>>,
    pub optional: BTreeSet<String>,
    excluded: BTreeMap<String, BTreeSet<String>>,
    supplemental: &'static [&'static str],
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CurrentManifest {
    pub(super) expected: Vec<String>,
    #[serde(default)]
    pub(super) platform_excluded: BTreeMap<String, BTreeSet<String>>,
}

impl Policy {
    fn current(text: &str) -> Result<Self, String> {
        let manifest: CurrentManifest =
            serde_json::from_str(text).map_err(|_| "Invalid current Rust matrix manifest")?;
        let mut live = [
            "tests/live_interop_harness.rs::same_library_pair",
            "tests/live_interop_harness.rs::official_client_interop",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
        let expected: BTreeSet<_> = manifest.expected.iter().cloned().collect();
        live.extend(
            LIVE_CASES
                .iter()
                .filter(|id| expected.contains(**id))
                .map(|id| (*id).to_owned()),
        );
        let platform_ignored: BTreeSet<_> = WINDOWS_CASES
            .iter()
            .filter(|id| expected.contains(**id))
            .map(|id| (*id).to_owned())
            .collect();
        let mut expanded_excluded: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (key, cases) in &manifest.platform_excluded {
            let valid_key =
                matches!(key.as_str(), "windows" | "linux") || LEGS.contains(&key.as_str());
            if !valid_key
                || !cases.is_subset(&expected)
                || !cases.is_disjoint(&live)
                || !cases.is_disjoint(&platform_ignored)
            {
                return Err(
                    "Current Rust matrix manifest has invalid testcase or platform declarations"
                        .into(),
                );
            }
            for leg in expand_excluded_key(key) {
                expanded_excluded
                    .entry(leg)
                    .or_default()
                    .extend(cases.iter().cloned());
            }
        }
        if expected.len() != manifest.expected.len()
            || !live.is_subset(&expected)
            || expected.len() == live.len()
            || expected.iter().any(|identity| {
                !live.contains(identity)
                    && LEGS.iter().all(|leg| {
                        expanded_excluded
                            .get(*leg)
                            .is_some_and(|cases| cases.contains(identity))
                    })
            })
        {
            return Err(
                "Current Rust matrix manifest has invalid testcase or platform declarations".into(),
            );
        }
        Ok(Self {
            expected,
            live,
            platform: WINDOWS_LEGS
                .map(|leg| (leg.to_owned(), platform_ignored.clone()))
                .into_iter()
                .collect(),
            optional: BTreeSet::new(),
            excluded: expanded_excluded,
            supplemental: &[],
        })
    }

    pub fn from_manifest(text: &str) -> Result<Self, String> {
        let names: Vec<String> = serde_json::from_str(text)
            .map_err(|_| "Rust case manifest is not a JSON string array".to_owned())?;
        let expected: BTreeSet<_> = names.iter().cloned().collect();
        if names.len() != EXPECTED_CASES || expected.len() != EXPECTED_CASES {
            return Err(format!(
                "Rust case manifest must contain exactly {EXPECTED_CASES} unique identities; got {} rows and {} identities",
                names.len(),
                expected.len()
            ));
        }
        let live = LIVE_CASES
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<BTreeSet<_>>();
        let windows = WINDOWS_CASES
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<BTreeSet<_>>();
        for id in live.iter().chain(&windows) {
            if !expected.contains(id) {
                return Err(format!("declared skip absent from Rust manifest: {id}"));
            }
        }
        Ok(Self {
            expected,
            live,
            platform: WINDOWS_LEGS
                .map(|leg| (leg.to_owned(), windows.clone()))
                .into_iter()
                .collect(),
            optional: BTreeSet::new(),
            excluded: BTreeMap::new(),
            supplemental: &SUPPLEMENTAL_CASES,
        })
    }
}
#[derive(Default)]
struct Suite {
    declared: usize,
    rows: Vec<(String, bool)>,
    passed: usize,
    ignored: usize,
    open: bool,
}
fn count(summary: &str, word: &str) -> Result<usize, String> {
    let tokens = summary.split_whitespace();
    tokens
        .clone()
        .zip(tokens.skip(1))
        .find(|(_, next)| *next == word)
        .and_then(|(value, _)| value.parse().ok())
        .ok_or_else(|| format!("malformed libtest {word} summary"))
}
pub fn parse_record(text: &str, leg: &str, policy: &Policy) -> Result<BTreeSet<String>, String> {
    let mut expected_all = policy.expected.clone();
    if let Some(excluded) = policy.excluded.get(leg) {
        expected_all.retain(|id| !excluded.contains(id));
    }
    for &id in policy.supplemental {
        if !expected_all.insert(id.to_owned()) {
            return Err(format!(
                "{leg}: supplemental testcase identity overlap: {id}"
            ));
        }
    }
    let text = strip_ansi(text);
    if text.contains("test result: FAILED") || text.contains("error: test failed") {
        return Err(format!("{leg}: failing test run"));
    }
    let mut suite = Suite::default();
    let mut labels = Vec::new();
    let mut suites = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(run) = line.strip_prefix("Running ") {
            let label = run
                .split(" (")
                .next()
                .ok_or("missing Cargo suite label")?
                .replace('\\', "/");
            if !(label.starts_with("tests/") || label.starts_with("unittests ")) {
                return Err(format!("{leg}: unexpected Cargo test suite {label}"));
            }
            labels.push(label);
            continue;
        }
        if line.starts_with("Doc-tests ") {
            labels.push(line.to_owned());
            continue;
        }
        if let Some(declared) = line.strip_prefix("running ").and_then(|value| {
            value
                .strip_suffix(" tests")
                .or_else(|| value.strip_suffix(" test"))
        }) {
            if suite.open {
                return Err(format!("{leg}: a test block has no result summary"));
            }
            suite = Suite {
                declared: declared
                    .parse()
                    .map_err(|_| format!("{leg}: invalid declared test count"))?,
                open: true,
                ..Suite::default()
            };
            continue;
        }
        if line.starts_with("test result: ok.") {
            if !suite.open {
                return Err(format!("{leg}: summary without a test suite"));
            }
            let passed = count(line, "passed;")?;
            let failed = count(line, "failed;")?;
            let skip = count(line, "ignored;")?;
            let measured = count(line, "measured;")?;
            let filtered = count(line, "filtered")?;
            if passed != suite.passed
                || skip != suite.ignored
                || failed != 0
                || measured != 0
                || filtered != 0
                || passed.checked_add(skip) != Some(suite.declared)
            {
                return Err(format!(
                    "{leg}: summary and declared counts disagree with actual executed rows"
                ));
            }
            suite.open = false;
            suites.push(std::mem::take(&mut suite));
            continue;
        }
        if let Some(test) = line.strip_prefix("test ")
            && let Some((name, status)) = test.split_once(" ... ")
        {
            if !suite.open {
                return Err(format!("{leg}: test row outside a running suite"));
            }
            if status == "ok" {
                suite.passed += 1;
                suite.rows.push((name.to_owned(), false));
            } else if status == "ignored" || status.starts_with("ignored,") {
                suite.ignored += 1;
                suite.rows.push((name.to_owned(), true));
            } else {
                return Err(format!(
                    "{leg}: failed or unknown status for {name}: {status}"
                ));
            }
        }
    }
    if suite.open || suites.is_empty() || labels.len() != suites.len() {
        return Err(format!("{leg}: incomplete or empty executed test record"));
    }
    // Cargo writes headers to stderr; libtest writes blocks to stdout. Native
    // Windows capture can interleave these streams, but each stream preserves
    // Cargo's sequential suite order. Pair only after checking both complete
    // inventories, never by guessing which case names belong to a suite.
    let mut cases = BTreeSet::new();
    let mut ignored = BTreeSet::new();
    for (label, suite) in labels.into_iter().zip(suites) {
        if label.starts_with("Doc-tests ") {
            continue;
        }
        for (name, skipped) in suite.rows {
            let id = format!("{label}::{name}");
            if !cases.insert(id.clone()) {
                return Err(format!("{leg}: duplicate testcase identity {id}"));
            }
            if skipped {
                ignored.insert(id);
            }
        }
    }
    if cases.is_empty() {
        return Err(format!("{leg}: incomplete or empty executed test record"));
    }
    for &id in policy.supplemental {
        if ignored.contains(id) {
            return Err(format!("{leg}: cannot skip supplemental testcase {id}"));
        }
    }
    let mut required = policy.live.clone();
    if let Some(platform) = policy.platform.get(leg) {
        required.extend(platform.iter().cloned());
    }
    let allowed = required
        .union(&policy.optional)
        .cloned()
        .collect::<BTreeSet<_>>();
    if !required.is_subset(&ignored) || !ignored.is_subset(&allowed) {
        let unexpected = ignored
            .difference(&allowed)
            .take(20)
            .cloned()
            .collect::<Vec<_>>();
        let missing = required
            .difference(&ignored)
            .take(20)
            .cloned()
            .collect::<Vec<_>>();
        return Err(format!(
            "{leg}: skip declarations differ; unexpected {unexpected:?}; missing {missing:?}"
        ));
    }
    if cases.len() == ignored.len() {
        return Err(format!("{leg}: no offline tests executed"));
    }
    if cases != expected_all {
        let extra = cases
            .difference(&expected_all)
            .take(20)
            .cloned()
            .collect::<Vec<_>>();
        let missing = expected_all
            .difference(&cases)
            .take(20)
            .cloned()
            .collect::<Vec<_>>();
        return Err(format!(
            "{leg}: testcase identities differ; extra {extra:?}; missing {missing:?}"
        ));
    }
    Ok(cases)
}
pub fn check_matrix(root: &Path, policy: &Policy, expect_legs: usize) -> Result<String, String> {
    if expect_legs != LEGS.len() {
        return Err(format!(
            "expected {expect_legs} matrix legs, but the declared Rust matrix contains {}",
            LEGS.len()
        ));
    }
    let actual = fs::read_dir(root)
        .map_err(|_| "matrix evidence directory could not be read")?
        .map(|entry| {
            entry
                .map_err(|_| "matrix artifact could not be read".to_owned())
                .and_then(|entry| {
                    if !entry
                        .file_type()
                        .map_err(|_| "matrix artifact metadata unavailable")?
                        .is_dir()
                    {
                        return Err("matrix artifacts must be directories".into());
                    }
                    entry
                        .file_name()
                        .into_string()
                        .map_err(|_| "matrix artifact name is not UTF-8".into())
                })
        })
        .collect::<Result<BTreeSet<_>, String>>()?;
    let expected = LEGS
        .iter()
        .map(|s| (*s).to_owned())
        .collect::<BTreeSet<_>>();
    if actual != expected {
        return Err(format!(
            "missing or unexpected matrix artifacts; expected {expected:?}; found {actual:?}"
        ));
    }
    for leg in LEGS {
        let text = fs::read_to_string(root.join(leg).join("rust-tests.txt"))
            .map_err(|_| format!("{leg}: executed test log is missing or not UTF-8"))?;
        parse_record(&text, leg, policy)?;
    }
    Ok(format!(
        "Verified all {} Rust matrix legs against the declared inventory of {} test cases. The {} live Telegram cases were not run.",
        LEGS.len(),
        policy.expected.len() + policy.supplemental.len(),
        policy.live.len(),
    ))
}
pub fn strip_ansi(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for control in chars.by_ref() {
                if ('@'..='~').contains(&control) {
                    break;
                }
            }
        } else {
            output.push(ch);
        }
    }
    output
}
pub(super) const USAGE: &str = "Usage: Numera-Grammers-Secret-Chat matrix-evidence RECORDS [--manifest LEGACY_JSON | --current-manifest JSON] [--expect-legs N]\n       Numera-Grammers-Secret-Chat matrix-evidence --coverage LLVM_JSON\n       Numera-Grammers-Secret-Chat matrix-evidence --doctests RUSTDOC_LOG\n       Numera-Grammers-Secret-Chat matrix-evidence --check-manifest-sync LIST_OUTPUT [--current-manifest JSON] [--os windows|linux]\n\nThe default is the bundled current executable inventory. Current JSON lists unique test identities in expected and, optionally, a platform_excluded object mapping OS family names (\"windows\", \"linux\") or exact leg names to cfg-absent identities. Declared live tests and the three Windows filesystem contract ignores remain collected and are verified separately. --manifest selects the historical migration inventory.";

pub(super) fn run(arguments: impl IntoIterator<Item = OsString>) -> Result<String, CliError> {
    let mut directory = PathBuf::from("records");
    let mut have_directory = false;
    let mut manifest = None;
    let mut count = LEGS.len();
    let mut have_count = false;
    let mut supplied = false;
    let mut current = true;
    let mut sync_list: Option<PathBuf> = None;
    let mut os_family: Option<String> = None;
    let mut args = arguments.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str().unwrap_or_default() {
            "--current-manifest" if manifest.is_none() => {
                current = true;
                manifest = Some(PathBuf::from(args.next().ok_or_else(|| {
                    CliError::Usage("--current-manifest requires a path".into())
                })?));
            }
            "--check-manifest-sync" if sync_list.is_none() => {
                sync_list = Some(PathBuf::from(args.next().ok_or_else(|| {
                    CliError::Usage("--check-manifest-sync requires a path (or - for stdin)".into())
                })?));
            }
            "--os" if os_family.is_none() => {
                let value = args
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| CliError::Usage("--os requires windows or linux".into()))?;
                if !matches!(value.as_str(), "windows" | "linux") {
                    return Err(CliError::Usage("--os requires windows or linux".into()));
                }
                os_family = Some(value);
            }
            "--doctests" if !supplied => {
                let path = args
                    .next()
                    .ok_or_else(|| CliError::Usage("--doctests requires a log path".into()))?;
                if args.next().is_some() {
                    return Err(CliError::Usage(
                        "--doctests must be used alone with its log path".into(),
                    ));
                }
                let text = fs::read_to_string(path)
                    .map_err(|_| CliError::Runtime("Doctest log could not be read".into()))?;
                check_doctests(&text).map_err(|msg| CliError::Runtime(msg.to_owned()))?;
                return Ok("All three documentation modules passed a doctest".into());
            }
            "--coverage" if !supplied => {
                let path = args
                    .next()
                    .ok_or_else(|| CliError::Usage("--coverage requires a summary path".into()))?;
                if args.next().is_some() {
                    return Err(CliError::Usage(
                        "--coverage must be used alone with its summary path".into(),
                    ));
                }
                let bytes = fs::read(path)
                    .map_err(|_| CliError::Runtime("Coverage summary could not be read".into()))?;
                let root = std::env::current_dir().map_err(|_| {
                    CliError::Runtime("Coverage source checkout is unavailable".into())
                })?;
                return check_coverage(&bytes, &root).map_err(CliError::Runtime);
            }
            "--manifest" if manifest.is_none() => {
                current = false;
                manifest =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        CliError::Usage("--manifest requires a path".into())
                    })?));
            }
            "--expect-legs" if !have_count => {
                count = args
                    .next()
                    .ok_or_else(|| CliError::Usage("--expect-legs requires a count".into()))?
                    .to_str()
                    .and_then(|value| value.parse().ok())
                    .ok_or_else(|| CliError::Usage("invalid expected leg count".into()))?;
                have_count = true;
            }
            _ if !arg.as_encoded_bytes().starts_with(b"-") && !have_directory => {
                directory = arg.into();
                have_directory = true;
            }
            _ => {
                return Err(CliError::Usage(USAGE.into()));
            }
        }
        supplied = true;
    }
    if sync_list.is_some() && (have_directory || have_count || !current) {
        return Err(CliError::Usage(USAGE.into()));
    }
    if sync_list.is_none() && (os_family.is_some() || !have_directory) {
        return Err(CliError::Usage(USAGE.into()));
    }
    let manifest_text = if let Some(path) = manifest {
        fs::read_to_string(path)
            .map_err(|_| CliError::Runtime("Rust case manifest could not be read".into()))?
    } else {
        include_str!("../../../../migration/current-rust-cases.json").to_owned()
    };
    if let Some(list_path) = sync_list {
        let list_text = if list_path == Path::new("-") {
            use std::io::Read;
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|_| CliError::Runtime("Could not read cargo --list from stdin".into()))?;
            buf
        } else {
            fs::read_to_string(list_path).map_err(|_| {
                CliError::Runtime("Cargo --list output file could not be read".into())
            })?
        };
        return sync::check_manifest_sync(&list_text, &manifest_text, os_family.as_deref())
            .map_err(CliError::Runtime);
    }
    let policy = if current {
        Policy::current(&manifest_text).map_err(CliError::Runtime)?
    } else {
        Policy::from_manifest(&manifest_text).map_err(CliError::Runtime)?
    };
    check_matrix(&directory, &policy, count).map_err(CliError::Runtime)
}
