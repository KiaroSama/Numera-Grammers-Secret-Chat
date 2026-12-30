//! Validated offline export boundary. Export failures never disclose archived contents or paths.
use super::{
    error::{ExportError, Result},
    files::{PathAllocator, normalize_path},
    format::DateContext,
    html_writer::HtmlWriter,
    json_writer::JsonWriter,
    model::{SkipReason, User},
    model_dialogs::{DialogsInfo, dialog_info_from_user, finalize_dialogs_info},
    model_message::{Message, MessagesSlice, skip_message_by_date},
    model_peers::{Peer, PeerUser},
    saved_parse::parse_with_sources,
    settings::{Environment, Format, MediaSettings, Settings},
    writer::{ExportResult, ExportWriter, HtmlAndJsonWriter},
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};
#[derive(Debug, Clone, Default)]
pub struct SavedExportOptions {
    pub settings: Settings,
}
impl TryFrom<&Value> for SavedExportOptions {
    type Error = ExportError;
    fn try_from(value: &Value) -> Result<Self> {
        let map = value.as_object().ok_or(ExportError::InvalidOptions)?;
        let mut s = Settings::default();
        if let Some(v) = map.get("format") {
            s.format = Format::try_from(v.as_str().ok_or(ExportError::InvalidOptions)?)?;
        }
        if let Some(v) = map.get("size_limit") {
            s.media.size_limit = v.as_u64().ok_or(ExportError::InvalidOptions)?;
        }
        for (key, dest) in [
            ("date_from", &mut s.single_peer_from),
            ("date_till", &mut s.single_peer_till),
        ] {
            if let Some(v) = map.get(key) {
                *dest = v
                    .as_i64()
                    .filter(|n| *n >= 0)
                    .ok_or(ExportError::InvalidOptions)?;
            }
        }
        if let Some(v) = map.get("force_sub_path") {
            s.force_sub_path = v.as_bool().ok_or(ExportError::InvalidOptions)?;
        }
        if let Some(v) = map.get("media_types").filter(|v| !v.is_null()) {
            let names = v
                .as_array()
                .ok_or(ExportError::InvalidOptions)?
                .iter()
                .map(|v| v.as_str().ok_or(ExportError::InvalidOptions))
                .collect::<Result<Vec<_>>>()?;
            s.media = MediaSettings::select(names, s.media.size_limit)?;
        }
        validate(&s)?;
        Ok(Self { settings: s })
    }
}
fn validate(s: &Settings) -> Result<()> {
    if !s.media.validate()
        || s.single_peer_from < 0
        || s.single_peer_till < 0
        || s.single_peer_till != 0 && s.single_peer_till <= s.single_peer_from
    {
        return Err(ExportError::InvalidOptions);
    }
    Ok(())
}
/// Resolve existing symlinks before later `..` components, including destinations that do not yet exist.
pub fn resolve_path(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path).map_err(|_| ExportError::InvalidOptions)?;
    let mut resolved = PathBuf::new();
    let mut components = absolute.components().peekable();
    while let Some(component) = components.next() {
        match component {
            // A Windows prefix (for example \\?\C:) excludes RootDir. Do not
            // query the filesystem until the following separator completes it.
            Component::Prefix(prefix) if components.peek() == Some(&Component::RootDir) => {
                resolved.push(prefix.as_os_str());
            }
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => {
                resolved.push(other.as_os_str());
                match fs::canonicalize(&resolved) {
                    Ok(real) => resolved = real,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err(ExportError::InvalidOptions),
                }
            }
        }
    }
    Ok(resolved)
}
pub fn export_saved_records(
    records: &[Value],
    destination: &Path,
    own: &User,
    peer: &User,
    options: &Settings,
    source_folder: Option<&Path>,
) -> Result<ExportResult> {
    own.validate()?;
    peer.validate()?;
    validate(options)?;
    if destination.as_os_str().is_empty() || destination.to_string_lossy().trim().is_empty() {
        return Err(ExportError::InvalidOptions);
    }
    let destination = resolve_path(destination)?;
    let source_root = match source_folder {
        Some(source) => {
            let source = resolve_path(source)?;
            if destination.starts_with(&source) || source.starts_with(&destination) {
                return Err(ExportError::InvalidOptions);
            }
            Some(source)
        }
        None => None,
    };
    let mut settings = options.clone();
    settings.path = destination;
    let mut writer: Box<dyn ExportWriter> = match settings.format {
        Format::Html => Box::new(HtmlWriter::new()),
        Format::Json => Box::new(JsonWriter::new()),
        Format::Both => Box::new(HtmlAndJsonWriter::new(
            Box::new(HtmlWriter::new()),
            Box::new(JsonWriter::new()),
        )),
    };
    export_saved_chat_scoped(
        SavedExportCtx {
            records,
            options: &settings,
            own,
            peer,
            environment: &Environment::default(),
            source_root: source_root.as_deref(),
        },
        writer.as_mut(),
        copy_regular_bounded,
    )
}
pub fn export_saved_chat(
    records: &[Value],
    options: &Settings,
    writer: &mut dyn ExportWriter,
    own: &User,
    peer: &User,
    environment: &Environment,
) -> Result<ExportResult> {
    export_saved_chat_scoped(
        SavedExportCtx {
            records,
            options,
            own,
            peer,
            environment,
            source_root: None,
        },
        writer,
        copy_regular_bounded,
    )
}
/// Copier injection supports applications with encrypted archive file providers; no source is removed.
pub fn export_saved_chat_with_copier(
    records: &[Value],
    options: &Settings,
    writer: &mut dyn ExportWriter,
    own: &User,
    peer: &User,
    environment: &Environment,
    mut copier: impl FnMut(&Path, &Path) -> Result<()>,
) -> Result<ExportResult> {
    export_saved_chat_scoped(
        SavedExportCtx {
            records,
            options,
            own,
            peer,
            environment,
            source_root: None,
        },
        writer,
        move |source, target, _| copier(source, target),
    )
}
fn allowed_source(source: &Path, output_root: &Path, canon_source_root: Option<&Path>) -> bool {
    let Ok(metadata) = fs::symlink_metadata(source) else {
        return false;
    };
    if !metadata.file_type().is_file() {
        return false;
    }
    let Ok(resolved) = resolve_path(source) else {
        return false;
    };
    if resolved.starts_with(output_root) {
        return false;
    }
    let Some(canon_root) = canon_source_root else {
        return true;
    };
    let Ok(canon_source) = fs::canonicalize(source) else {
        return false;
    };
    if !canon_source.starts_with(canon_root) {
        return false;
    }
    let Ok(abs_source) = std::path::absolute(source) else {
        return false;
    };
    let mut current = PathBuf::new();
    for component in abs_source.components() {
        current.push(component);
        if current
            .parent()
            .and_then(|parent| fs::canonicalize(parent).ok())
            .is_some_and(|parent| parent.starts_with(canon_root))
            && fs::symlink_metadata(&current).is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return false;
        }
    }
    true
}
fn copy_regular_bounded(source: &Path, target: &Path, limit: u64) -> Result<()> {
    use std::io::Read;
    let file =
        crate::storage_file::open_regular_read(source).map_err(|_| ExportError::Filesystem)?;
    let mut reader = file.take(limit.saturating_add(1));
    let parent = target.parent().ok_or(ExportError::Filesystem)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".ksc-saved-")
        .tempfile_in(parent)
        .map_err(|_| ExportError::Filesystem)?;
    let copied =
        std::io::copy(&mut reader, staged.as_file_mut()).map_err(|_| ExportError::Filesystem)?;
    if copied > limit {
        return Err(ExportError::Filesystem);
    }
    staged
        .as_file()
        .sync_all()
        .map_err(|_| ExportError::Filesystem)?;
    staged
        .persist(target)
        .map_err(|_| ExportError::Filesystem)?;
    Ok(())
}
struct SavedExportCtx<'a> {
    records: &'a [Value],
    options: &'a Settings,
    own: &'a User,
    peer: &'a User,
    environment: &'a Environment,
    source_root: Option<&'a Path>,
}

fn export_saved_chat_scoped(
    ctx: SavedExportCtx<'_>,
    writer: &mut dyn ExportWriter,
    mut copier: impl FnMut(&Path, &Path, u64) -> Result<()>,
) -> Result<ExportResult> {
    let SavedExportCtx {
        records,
        options,
        own,
        peer,
        environment,
        source_root,
    } = ctx;
    let mut settings = options.clone();
    settings.single_peer = Some(peer.id);
    settings = settings.normalized();
    let dates = settings
        .time_zone
        .as_deref()
        .map_or_else(|| Ok(DateContext::system()), DateContext::named)?;
    settings.path = normalize_path(&settings, None, &dates)?;
    let (mut messages, mut sources) = parse_with_sources(records, own, peer, &dates)?;
    let output_root = resolve_path(&settings.path)?;
    let canon_source_root = match source_root {
        Some(root) => fs::canonicalize(root).ok(),
        None => None,
    };
    // Snapshot source eligibility before a writer creates its own output or
    // assets. A missing attachment must never become generated export media.
    sources.retain(|_, source| {
        if source_root.is_some() && canon_source_root.is_none() {
            return false;
        }
        allowed_source(source.as_path(), &output_root, canon_source_root.as_deref())
    });
    let mut peers = BTreeMap::new();
    peers.insert(own.id, Peer::User(PeerUser::from(own)));
    peers.insert(peer.id, Peer::User(PeerUser::from(peer)));
    let count = messages_count(&messages, &settings);
    let mut info = dialog_info_from_user(&PeerUser::from(peer));
    info.splits = vec![0];
    info.messages_count_per_split = vec![count as i64];
    let mut dialogs = DialogsInfo {
        chats: vec![info],
        ..Default::default()
    };
    finalize_dialogs_info(&mut dialogs, &settings)?;
    let result: Result<ExportResult> = (|| {
        writer.start(&settings, environment)?;
        writer.write_dialogs_start(&dialogs)?;
        writer.write_dialog_start(&dialogs.chats[0])?;
        let mut copied = 0;
        if count != 0 {
            copied = copy_files(&mut messages, &sources, &settings, &mut copier)?;
            for chunk in messages.chunks(100) {
                writer.write_dialog_slice(&MessagesSlice {
                    list: chunk.to_vec(),
                    peers: peers.clone(),
                })?;
            }
        }
        writer.write_dialog_end()?;
        writer.write_dialogs_end()?;
        writer.finish()?;
        Ok(ExportResult {
            path: settings.path,
            messages: count,
            files: copied,
            ..Default::default()
        })
    })();
    if result.is_err() {
        writer.abort();
    }
    result
}
fn messages_count(messages: &[Message], s: &Settings) -> usize {
    messages
        .iter()
        .filter(|message| !skip_message_by_date(message, s))
        .count()
}
fn copy_files(
    messages: &mut [Message],
    sources: &BTreeMap<i64, PathBuf>,
    s: &Settings,
    copier: &mut impl FnMut(&Path, &Path, u64) -> Result<()>,
) -> Result<usize> {
    let mut copied = 0;
    let mut allocator = PathAllocator::new();
    for message in messages {
        if skip_message_by_date(message, s) {
            continue;
        }
        let media_type = match &message.media.content {
            Some(super::model_media::MediaContent::Document(d)) => d.media_type(),
            _ => MediaSettings::PHOTO,
        };
        let Some(file) = message.media.file_mut() else {
            continue;
        };
        if !file.relative_path.is_empty() || file.skip_reason != SkipReason::None {
            continue;
        }
        let source = sources.get(&message.id);
        let Some((source, metadata)) = source.and_then(|path| {
            fs::symlink_metadata(path)
                .ok()
                .filter(|m| m.file_type().is_file())
                .map(|metadata| (path, metadata))
        }) else {
            file.skip_reason = SkipReason::Unavailable;
            continue;
        };
        file.skip_reason = if s.media.types & media_type != media_type {
            SkipReason::FileType
        } else if file.size.max(metadata.len()) > s.media.size_limit {
            SkipReason::FileSize
        } else {
            SkipReason::None
        };
        if file.skip_reason != SkipReason::None {
            continue;
        }
        let relative = allocator.prepare(&s.path, &file.suggested_path);
        let target = s.path.join(&relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|_| ExportError::Filesystem)?;
        }
        copier(source, &target, s.media.size_limit)?;
        file.relative_path = relative;
        copied += 1;
    }
    Ok(copied)
}
