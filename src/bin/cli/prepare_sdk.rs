//! Reproduce the bundled SDK supplement from a verified official source checkout.
use crate::common::{Level, diagnostic, file_log};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
};
const USAGE: &str = "Usage: Numera-Grammers-Secret-Chat prepare-sdk --source OFFICIAL_CHECKOUT --output NEW_DIRECTORY";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Upstream {
    repository: String,
    revision: String,
    sha256: BTreeMap<String, String>,
}
fn verify(source: &Path) -> Result<(), String> {
    let manifest: Upstream = serde_json::from_str(include_str!(
        "../../../vendor/grammers/upstream-hashes.json"
    ))
    .map_err(|_| "upstream hash manifest is invalid".to_owned())?;
    if manifest.repository != "https://codeberg.org/Lonami/grammers"
        || manifest.revision.len() != 40
        || !manifest
            .revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        || manifest.sha256.is_empty()
    {
        return Err("upstream hash manifest metadata is invalid".to_owned());
    }
    verify_entries(source, &manifest.sha256)
}
fn verify_entries(source: &Path, entries: &BTreeMap<String, String>) -> Result<(), String> {
    for (name, expected) in entries {
        let mut path = source.to_path_buf();
        for component in Path::new(name).components() {
            match component {
                std::path::Component::Normal(part) => {
                    path.push(part);
                    if std::fs::symlink_metadata(&path)
                        .is_ok_and(|meta| meta.file_type().is_symlink())
                    {
                        return Err(format!("symlink encountered at {name}"));
                    }
                }
                std::path::Component::CurDir => {}
                _ => return Err(format!("invalid relative manifest path: {name}")),
            }
        }
        let bytes = std::fs::read(&path)
            .map_err(|_| format!("missing or unreadable upstream file: {name}"))?;
        if hex::encode(Sha256::digest(bytes)) != *expected {
            return Err(format!("checksum mismatch for upstream file: {name}"));
        }
    }
    Ok(())
}
include!(concat!(env!("OUT_DIR"), "/bundled_sdk.rs"));
fn write_bundle(target: &Path) -> Result<(), ()> {
    for (relative, bytes) in SDK_FILES {
        let path = target.join(relative);
        std::fs::create_dir_all(path.parent().ok_or(())?).map_err(|_| ())?;
        std::fs::write(path, bytes).map_err(|_| ())?;
    }
    Ok(())
}
fn prepare(args: impl Iterator<Item = OsString>) -> Result<(), (String, u8)> {
    let collected: Vec<OsString> = args.collect();
    if collected
        .iter()
        .any(|arg| matches!(arg.to_str(), Some("--help" | "-h")))
    {
        println!("{USAGE}");
        return Ok(());
    }
    if collected
        .iter()
        .any(|arg| matches!(arg.to_str(), Some("--version" | "-V")))
    {
        println!(
            "Numera-Grammers-Secret-Chat prepare-sdk {}",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }
    let mut args = collected.into_iter();
    let mut source: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--source") if source.is_none() => {
                source = Some(args.next().ok_or((USAGE.to_owned(), 2))?.into());
            }
            Some("--output") if output.is_none() => {
                output = Some(args.next().ok_or((USAGE.to_owned(), 2))?.into());
            }
            _ => return Err((USAGE.to_owned(), 2)),
        }
    }
    let source = source.ok_or(("The official upstream source is required".to_owned(), 2))?;
    let output = output.ok_or(("A new output directory is required".to_owned(), 2))?;
    verify(&source).map_err(|reason| {
        (
            format!(
                "The upstream source checksum does not match the pinned official revision ({reason})"
            ),
            2,
        )
    })?;
    file_log(Level::Info, "Verified the pinned upstream source checksums");
    if std::fs::symlink_metadata(&output).is_ok() {
        return Err(("The output directory must not already exist".to_owned(), 2));
    }
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|_| ("The SDK output could not be staged".to_owned(), 1))?;
    let stage = tempfile::Builder::new()
        .prefix(".prepared-grammers-")
        .tempdir_in(parent)
        .map_err(|_| ("The SDK output could not be staged".to_owned(), 1))?;
    write_bundle(stage.path())
        .map_err(|_| ("The SDK supplement could not be staged".to_owned(), 1))?;
    std::fs::rename(stage.path(), output)
        .map_err(|_| ("The SDK output could not be committed".to_owned(), 1))?;
    let _ = stage.keep();
    file_log(Level::Info, "Committed the SDK supplement");
    println!("Verified official grammers source and prepared the Rust SDK supplement.");
    Ok(())
}
pub(super) fn run(args: impl Iterator<Item = OsString>) -> ExitCode {
    match prepare(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err((message, code)) => {
            diagnostic(Level::Error, message, "Failed to prepare SDK supplement");
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_entries_rejects_traversal_absolute_and_symlinks()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("src");
        let sub = source.join("sub");
        std::fs::create_dir_all(&sub)?;
        let inside = sub.join("ok.rs");
        let outside = dir.path().join("outside.rs");
        std::fs::write(&inside, b"ok")?;
        std::fs::write(&outside, b"outside")?;
        let ok_hash = hex::encode(Sha256::digest(b"ok"));
        let out_hash = hex::encode(Sha256::digest(b"outside"));
        let entry = |k: &str, v: &str| BTreeMap::from([(k.to_owned(), v.to_owned())]);
        assert!(verify_entries(&source, &entry("sub/ok.rs", &ok_hash)).is_ok());
        assert!(verify_entries(&source, &entry("../outside.rs", &out_hash)).is_err());
        assert!(verify_entries(&source, &entry(&outside.to_string_lossy(), &out_hash)).is_err());
        #[cfg(unix)]
        {
            let parent_link = dir.path().join("parent-link");
            std::os::unix::fs::symlink(&source, &parent_link)?;
            assert!(verify_entries(&parent_link, &entry("sub/ok.rs", &ok_hash)).is_ok());
            std::os::unix::fs::symlink(&inside, source.join("link.rs"))?;
            std::os::unix::fs::symlink(&sub, source.join("linkdir"))?;
            assert!(verify_entries(&source, &entry("link.rs", &ok_hash)).is_err());
            assert!(verify_entries(&source, &entry("linkdir/ok.rs", &ok_hash)).is_err());
        }
        Ok(())
    }
}
