//! Ownership-aware temporary files. Cleanup requires affirmative owner-death evidence.
use crate::error::{Error, Result};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};
static ACTIVE: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
pub(crate) struct OwnedTemporary {
    file: Option<tempfile::NamedTempFile>,
    path: PathBuf,
}
fn prefix_valid(prefix: &str) -> bool {
    !prefix.is_empty()
        && prefix.len() <= 128
        && prefix
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}
pub(crate) fn create(parent: &Path, prefix: &str) -> Result<OwnedTemporary> {
    if !prefix_valid(prefix) {
        return Err(Error::Storage);
    }
    let parent = std::path::absolute(parent).map_err(|_| Error::Storage)?;
    let mut active = ACTIVE.lock().map_err(|_| Error::Storage)?;
    let file = tempfile::Builder::new()
        .prefix(&format!("{prefix}{}-", std::process::id()))
        .rand_bytes(12)
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|_| Error::Storage)?;
    file.as_file().try_lock().map_err(|_| Error::Storage)?;
    let path = file.path().to_path_buf();
    active.insert(path.clone());
    Ok(OwnedTemporary {
        file: Some(file),
        path,
    })
}
impl OwnedTemporary {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
    pub(crate) fn as_file(&self) -> &File {
        match &self.file {
            Some(file) => file.as_file(),
            None => unreachable!("persist consumes temporary ownership"),
        }
    }
    pub(crate) fn as_file_mut(&mut self) -> &mut File {
        match &mut self.file {
            Some(file) => file.as_file_mut(),
            None => unreachable!("persist consumes temporary ownership"),
        }
    }
    pub(crate) fn persist(mut self, destination: &Path) -> Result<File> {
        self.file
            .take()
            .ok_or(Error::Storage)?
            .persist(destination)
            .map_err(|_| Error::Storage)
    }
}
impl Drop for OwnedTemporary {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE.lock() {
            active.remove(&self.path);
        }
    }
}
impl Deref for OwnedTemporary {
    type Target = File;
    fn deref(&self) -> &File {
        self.as_file()
    }
}
impl DerefMut for OwnedTemporary {
    fn deref_mut(&mut self) -> &mut File {
        self.as_file_mut()
    }
}
impl Read for OwnedTemporary {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.as_file_mut().read(buffer)
    }
}
impl Write for OwnedTemporary {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.as_file_mut().write(buffer)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.as_file_mut().flush()
    }
}
impl Seek for OwnedTemporary {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.as_file_mut().seek(position)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProcessState {
    Alive,
    Dead,
    Unknown,
}
#[cfg(any(target_os = "linux", test))]
fn process_lookup(result: io::Result<()>) -> ProcessState {
    match result {
        Ok(()) => ProcessState::Alive,
        Err(error) if error.kind() == io::ErrorKind::NotFound => ProcessState::Dead,
        Err(_) => ProcessState::Unknown,
    }
}
fn native_process(pid: u32) -> ProcessState {
    if pid == 0 || pid > i32::MAX as u32 {
        return ProcessState::Unknown;
    }
    #[cfg(target_os = "linux")]
    {
        process_lookup(std::fs::metadata(Path::new("/proc").join(pid.to_string())).map(|_| ()))
    }
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "pid="])
            .output();
        match output {
            Ok(output)
                if output.status.success()
                    && std::str::from_utf8(&output.stdout)
                        .ok()
                        .is_some_and(|text| {
                            text.split_whitespace()
                                .any(|part| part.parse::<u32>() == Ok(pid))
                        }) =>
            {
                ProcessState::Alive
            }
            Ok(output)
                if output.status.code() == Some(1)
                    && output.stdout.is_empty()
                    && output.stderr.is_empty() =>
            {
                ProcessState::Dead
            }
            _ => ProcessState::Unknown,
        }
    }
    #[cfg(target_os = "windows")]
    {
        let Some(root) = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        else {
            return ProcessState::Unknown;
        };
        match std::process::Command::new(root.join("System32").join("tasklist.exe"))
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .stdin(std::process::Stdio::null())
            .output()
        {
            Ok(output) if output.status.success() => {
                parse_tasklist_output(pid, &output.stdout, &output.stderr)
            }
            _ => ProcessState::Unknown,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        ProcessState::Unknown
    }
}
#[cfg(any(windows, test))]
fn parse_tasklist_output(pid: u32, stdout: &[u8], stderr: &[u8]) -> ProcessState {
    let text = String::from_utf8_lossy(stdout);
    if text.lines().any(|line| {
        // The quoted image name may itself contain commas.
        line.strip_prefix('"')
            .and_then(|row| row.split_once("\",\""))
            .and_then(|(_, rest)| rest.split_once('"'))
            .is_some_and(|(field, _)| field.parse::<u32>() == Ok(pid))
    }) {
        ProcessState::Alive
    } else if !text.contains('"') && !text.trim().is_empty() && stderr.is_empty() {
        ProcessState::Dead
    } else {
        ProcessState::Unknown
    }
}

pub(crate) fn cleanup(parent: &Path, prefix: &str) {
    static CLEANED: std::sync::LazyLock<Mutex<HashSet<(PathBuf, String)>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));
    let key = (
        std::path::absolute(parent).unwrap_or_else(|_| parent.to_path_buf()),
        prefix.to_owned(),
    );
    if let Ok(seen) = CLEANED.lock()
        && seen.contains(&key)
    {
        return;
    }
    if cleanup_with(parent, prefix, native_process, |path| {
        std::fs::remove_file(path)
    }) && let Ok(mut seen) = CLEANED.lock()
    {
        seen.insert(key);
    }
}
fn cleanup_with(
    parent: &Path,
    prefix: &str,
    probe: impl Fn(u32) -> ProcessState,
    remove: impl Fn(&Path) -> io::Result<()>,
) -> bool {
    if !prefix_valid(prefix) {
        return false;
    }
    let Ok(parent) = std::path::absolute(parent) else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        tracing::warn!("Owned temporary cleanup deferred");
        return false;
    };
    let mut all_clear = true;
    let mut pids = HashMap::new();
    for entry in entries {
        let Ok(entry) = entry else {
            all_clear = false;
            continue;
        };
        let path = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(rest) = name.strip_prefix(prefix) else {
            continue;
        };
        let Some((pid, suffix)) = rest.split_once('-') else {
            continue;
        };
        if !suffix.ends_with(".tmp") || suffix.len() <= 4 {
            continue;
        }
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        if pid == 0 || pid > i32::MAX as u32 {
            continue;
        }
        let our_pid = pid == std::process::id();
        if our_pid && !ACTIVE.lock().is_ok_and(|active| !active.contains(&path)) {
            all_clear = false;
            continue;
        }
        let Ok(file) = crate::storage_file::no_follow_options()
            .read(true)
            .write(true)
            .open(&path)
        else {
            all_clear = false;
            continue;
        };
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            all_clear = false;
            continue;
        }
        if file.try_lock().is_err() {
            all_clear = false;
            continue;
        }
        if !our_pid && *pids.entry(pid).or_insert_with(|| probe(pid)) != ProcessState::Dead {
            all_clear = false;
            continue;
        }
        if remove(&path).is_err() {
            all_clear = false;
            tracing::warn!("Owned temporary cleanup deferred");
        }
    }
    all_clear
}
#[cfg(test)]
mod tests;

#[cfg(test)]
mod tasklist_tests {
    use super::*;

    #[test]
    fn parse_tasklist_output_handles_non_utf8_localized_windows_output() {
        assert!(parse_tasklist_output(42, b"\xc8\xe1\xe3: none\r\n", b"") == ProcessState::Dead);
        assert!(
            parse_tasklist_output(42, b"\"\xc8,app.exe\",\"42\",\"Console\"\r\n", b"")
                == ProcessState::Alive
        );
        assert!(parse_tasklist_output(42, b"", b"") == ProcessState::Unknown);
        assert!(parse_tasklist_output(42, b"failed", b"error") == ProcessState::Unknown);
    }

    #[test]
    fn cleanup_with_deduplicates_pid_probes_per_directory_scan() -> io::Result<()> {
        use std::cell::Cell;
        let dir = tempfile::tempdir()?;
        let pid = if std::process::id() == 1 { 2 } else { 1 };
        for i in 0..5 {
            std::fs::write(dir.path().join(format!("test-{pid}-{i}.tmp")), b"fixture")?;
        }
        let calls = Cell::new(0);
        cleanup_with(
            dir.path(),
            "test-",
            |seen| {
                assert_eq!(seen, pid);
                calls.set(calls.get() + 1);
                ProcessState::Dead
            },
            |path| std::fs::remove_file(path),
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }
}
