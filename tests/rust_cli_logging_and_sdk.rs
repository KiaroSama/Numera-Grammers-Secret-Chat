use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[test]
fn cli_logger_writes_utc_file_handles_collision_spaces_and_readonly_fallback() {
    let temporary = tempfile::tempdir().unwrap();
    let logs = temporary.path().join("logs with spaces");
    fs::create_dir(&logs).unwrap();
    let now = jiff::Timestamp::now().as_second();
    for seconds in now - 3..=now + 30 {
        let utc = jiff::Timestamp::from_second(seconds)
            .unwrap()
            .to_zoned_datetime(jiff::tz::TimeZone::UTC);
        let name = format!(
            "generate-schema_{}_UTC.log",
            utc.strftime("%Y-%m-%d_%H-%M-%S")
        );
        fs::write(logs.join(name), b"existing log").unwrap();
    }
    let run = |path: &Path| {
        Command::new(env!("CARGO_BIN_EXE_Numera-Grammers-Secret-Chat"))
            .arg("generate-schema")
            .current_dir(temporary.path())
            .env("NUMERA_LOG_DIR", path)
            .arg("--version")
            .output()
            .unwrap()
    };
    let first = run(&logs);
    assert!(first.status.success());
    assert!(first.stderr.is_empty());
    let mut lines = Vec::new();
    for entry in fs::read_dir(&logs).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let name = name.to_str().unwrap();
        let bytes = fs::read(entry.path()).unwrap();
        if name.ends_with("_UTC_1.log") {
            assert!(lines.is_empty());
            lines = String::from_utf8(bytes)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(entry.metadata().unwrap().permissions().mode() & 0o077, 0);
            }
        } else {
            assert_eq!(bytes, b"existing log");
        }
    }
    assert_eq!(lines.len(), 2);
    for line in &lines {
        assert!(line.starts_with('['));
        jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", &line[1..20]).unwrap();
        assert!(line[20..].starts_with(" UTC] [INFO] [generate-schema] "));
    }
    assert!(lines[0].contains("Started version="));
    assert!(lines[1].contains("Finished success=true duration_ms="));

    // A regular file cannot be opened as a directory, even by an administrator.
    let unavailable = temporary.path().join("unavailable logs");
    fs::write(&unavailable, b"keep this").unwrap();
    let result = run(&unavailable);
    assert!(result.status.success());
    assert_eq!(result.stdout, first.stdout);
    let warning = String::from_utf8(result.stderr).unwrap();
    assert_eq!(warning.lines().count(), 1);
    assert!(warning.contains("[WARNING] File logging is unavailable"));
    assert_eq!(fs::read(unavailable).unwrap(), b"keep this");
}

#[test]
fn prepare_sdk_creates_missing_parent_and_keeps_renamed_stage() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"));
    let metadata = Command::new(env!("CARGO"))
        .current_dir(project)
        .args(["metadata", "--format-version", "1", "--locked", "--offline"])
        .output()
        .unwrap();
    assert!(
        metadata.status.success(),
        "{}",
        String::from_utf8_lossy(&metadata.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let manifest = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"] == "grammers-crypto")
        .unwrap()["manifest_path"]
        .as_str()
        .unwrap();
    let upstream = Path::new(manifest).parent().unwrap().parent().unwrap();
    let temporary = tempfile::tempdir().unwrap();
    let parent = temporary.path().join("missing parent").join("nested");
    let output = parent.join("prepared SDK");
    assert!(!parent.exists());
    let result = Command::new(env!("CARGO_BIN_EXE_Numera-Grammers-Secret-Chat"))
        .arg("prepare-sdk")
        .current_dir(temporary.path())
        .env("NUMERA_LOG_DIR", temporary.path().join("logs"))
        .arg("--source")
        .arg(upstream)
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(output.join("upstream-hashes.json").is_file());
    let children: Vec<PathBuf> = fs::read_dir(parent)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(children, [output]);
}

#[test]
fn matrix_evidence_accepts_native_coverage_path_and_redacts_its_input() {
    let temporary = tempfile::tempdir().unwrap();
    let logs = temporary.path().join("logs");
    #[cfg(unix)]
    let name = {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        OsString::from_vec(b"coverage-\xff.json".to_vec())
    };
    #[cfg(not(unix))]
    let name = "coverage.json";
    let coverage = temporary.path().join(name);
    fs::write(&coverage, b"caller-private-fixture-marker").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_Numera-Grammers-Secret-Chat"))
        .arg("matrix-evidence")
        .current_dir(temporary.path())
        .env("NUMERA_LOG_DIR", &logs)
        .arg("--coverage")
        .arg(&coverage)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(stderr.contains("Rust matrix evidence rejected:"));
    assert!(!stderr.contains("could not be read"));
    let entry = fs::read_dir(logs).unwrap().next().unwrap().unwrap();
    let name = entry.file_name();
    let name = name.to_str().unwrap();
    assert!(name.starts_with("matrix-evidence_") && name.ends_with("_UTC.log"));
    let log = fs::read_to_string(entry.path()).unwrap();
    assert!(log.contains("[ERROR] [matrix-evidence] Rust matrix evidence rejected\n"));
    assert!(!log.contains("caller-private-fixture-marker"));
    assert!(!log.contains("coverage"));
}

#[test]
fn ported_json_date_preserves_system_local_timestamp_and_rejects_out_of_range() {
    use numera_grammers_secret_chat::ported::tdexport_json_serialize::serialize_date;

    for seconds in [0, 1_767_225_600, 1_782_864_000] {
        let local = jiff::Timestamp::from_second(seconds)
            .unwrap()
            .to_zoned_datetime(jiff::tz::TimeZone::system());
        let expected = format!(
            "\"{}T{:02}:{:02}:{:02}\"",
            local.date(),
            local.hour(),
            local.minute(),
            local.second()
        );
        assert_eq!(serialize_date(seconds).unwrap(), expected.into_bytes());
    }
    let error = "OSError: [Errno 22] Invalid argument";
    assert_eq!(serialize_date(i64::MAX).unwrap_err(), error);
    #[cfg(windows)]
    assert_eq!(serialize_date(-1).unwrap_err(), error);
}
