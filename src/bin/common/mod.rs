pub(super) mod atomic;

use jiff::{Timestamp, tz::TimeZone};
use std::{
    ffi::OsStr,
    fmt::Display,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Mutex,
    time::Instant,
};

pub enum Level {
    Info,
    Warning,
    Error,
    Debug,
    // Retained to match the documented log level contract in README.md.
    #[allow(dead_code)]
    Critical,
}

impl Level {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warning => "WARNING",
            Self::Error => "ERROR",
            Self::Debug => "DEBUG",
            Self::Critical => "CRITICAL",
        }
    }
}

static LOGGER: Mutex<Option<Logger>> = Mutex::new(None);

struct Logger {
    component: &'static str,
    file: File,
}

pub fn with_log(component: &'static str, run: impl FnOnce() -> ExitCode) -> ExitCode {
    let started = Instant::now();
    let opened = log_directory().and_then(|dir| {
        dir.map(|dir| open_log(&dir, component, Timestamp::now()))
            .transpose()
    });
    match opened {
        Ok(logger) => {
            if let Ok(mut slot) = LOGGER.lock() {
                *slot = logger;
            }
        }
        Err(_) => warning("File logging is unavailable; continuing with console output"),
    }
    file_log(
        Level::Info,
        format_args!(
            "Started version={} os={} pid={}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::process::id()
        ),
    );
    let status = run();
    let successful = status == ExitCode::SUCCESS;
    file_log(
        if successful {
            Level::Info
        } else {
            Level::Error
        },
        format_args!(
            "Finished success={successful} duration_ms={}",
            started.elapsed().as_millis()
        ),
    );
    if let Ok(mut slot) = LOGGER.lock() {
        *slot = None;
    }
    status
}

fn log_directory() -> io::Result<Option<PathBuf>> {
    if let Some(path) = std::env::var_os("NUMERA_LOG_DIR") {
        let path = PathBuf::from(path);
        return if path.is_absolute()
            && !path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            Ok(Some(path))
        } else {
            Err(io::ErrorKind::InvalidInput.into())
        };
    }
    let exe = std::env::current_exe()?;
    let parent = exe.parent().ok_or(io::ErrorKind::NotFound)?;
    // Cargo runs existing integration tests with binaries under its target directory.
    if parent
        .ancestors()
        .any(|part| part.file_name() == Some(OsStr::new("target")))
    {
        return Ok(None);
    }
    let root = if parent.file_name() == Some(OsStr::new("bin")) {
        parent.parent().unwrap_or(parent)
    } else {
        parent
    };
    Ok(Some(root.join("logs")))
}

fn open_log(dir: &Path, component: &'static str, timestamp: Timestamp) -> io::Result<Logger> {
    fs::create_dir_all(dir)?;
    let utc = timestamp.to_zoned_datetime(TimeZone::UTC);
    let base = format!("{component}_{}_UTC", utc.strftime("%Y-%m-%d_%H-%M-%S"));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    for suffix in 0..10_000 {
        let name = if suffix == 0 {
            format!("{base}.log")
        } else {
            format!("{base}_{suffix}.log")
        };
        match options.open(dir.join(name)) {
            Ok(file) => return Ok(Logger { component, file }),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

// Only pass fixed messages or trusted counts and process metadata here.
pub fn file_log(level: Level, message: impl Display) {
    let Ok(mut slot) = LOGGER.lock() else { return };
    let Some(logger) = slot.as_mut() else { return };
    let utc = Timestamp::now().to_zoned_datetime(TimeZone::UTC);
    let time = utc.strftime("%Y-%m-%d %H:%M:%S");
    let message = message.to_string().replace(['\r', '\n'], " ");
    if writeln!(
        logger.file,
        "[{time} UTC] [{}] [{}] {message}",
        level.as_str(),
        logger.component
    )
    .and_then(|()| logger.file.flush())
    .is_err()
    {
        *slot = None;
        warning("File logging stopped after a write failure; continuing with console output");
    }
}

pub fn log(level: Level, message: impl Display) {
    print_log(&level, &message);
    file_log(level, message);
}

// Keep caller-supplied details out of the log file.
pub fn diagnostic(level: Level, detail: impl Display, summary: &'static str) {
    print_log(&level, detail);
    file_log(level, summary);
}

fn print_log(level: &Level, message: impl Display) {
    let utc = Timestamp::now().to_zoned_datetime(TimeZone::UTC);
    let timestamp = utc.strftime("%Y-%m-%dT%H:%M:%S%.3fZ");
    let severity = level.as_str();
    if matches!(level, Level::Error | Level::Critical) {
        eprintln!("{timestamp} [{severity}] {message}");
    } else {
        println!("{timestamp} [{severity}] {message}");
    }
}

fn warning(message: &str) {
    let utc = Timestamp::now().to_zoned_datetime(TimeZone::UTC);
    eprintln!(
        "{} [WARNING] {message}",
        utc.strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
    );
}
