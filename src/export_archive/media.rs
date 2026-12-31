use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

use crate::{
    autosave::SavedMediaRecord,
    errors::SecretChatError,
    export::qt_jpeg::desktop_thumb_with_budget,
    media::{SecretMediaKind, parameter, safe_filename, write_media_atomic},
    storage_file::open_regular_read,
};

use super::{Attachment, DecodedImageBudget, ExportMediaFilter, ExportOptions};

const THUMB_SOURCE_LIMIT: u64 = 8 * 1024 * 1024;

pub(super) fn verify_media_relative(path: &str) -> Result<(), SecretChatError> {
    if !path.split('/').all(safe_filename) || Path::new(path).is_absolute() {
        return Err(parameter("unsafe saved media relative path"));
    }
    Ok(())
}

fn media_folder(kind: SecretMediaKind, filter: &ExportMediaFilter) -> (&'static str, bool) {
    use SecretMediaKind::*;
    match kind {
        Photo => ("photos", filter.photos),
        Video => ("videos", filter.videos),
        VoiceNote => ("voice_messages", filter.voice_messages),
        VideoNote => ("video_messages", filter.video_messages),
        Sticker => ("stickers", filter.stickers),
        Gif => ("video_files", filter.gifs),
        Audio | Document => ("files", filter.files),
    }
}

pub(super) fn copy_media(
    media: &SavedMediaRecord,
    options: &ExportOptions,
    id: i64,
    html: bool,
    budget: Option<DecodedImageBudget>,
) -> Result<Attachment, SecretChatError> {
    const FILE_UNAVAILABLE: &str = "(File unavailable, please try again later)";
    const OVER_LIMIT: &str =
        "(File exceeds maximum size. Change data exporting settings to download.)";
    let (folder, allowed) = media_folder(media.kind, &options.media_filter);
    if !allowed {
        return Ok(Attachment::Skipped(
            "(File not included. Change data exporting settings to download.)",
        ));
    }
    let limit = options.media_filter.size_limit_bytes;
    if media.size_bytes > limit {
        return Ok(Attachment::Skipped(OVER_LIMIT));
    }
    let (Some(root), Some(rel)) = (&options.media_root, &media.local_rel_path) else {
        return Ok(Attachment::Skipped(FILE_UNAVAILABLE));
    };
    let root = root
        .canonicalize()
        .map_err(|_| parameter("could not open saved media root"))?;
    let requested = root.join(rel);
    // Reject symlinked components cross-platform before opening the target.
    {
        let mut cur = root.clone();
        for comp in std::path::Path::new(rel).components() {
            match comp {
                std::path::Component::Normal(part) => {
                    cur.push(part);
                    match fs::symlink_metadata(&cur) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            return Err(parameter("saved media path must not follow symlinks"));
                        }
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            return Ok(Attachment::Skipped(FILE_UNAVAILABLE));
                        }
                        Err(_) => return Err(parameter("could not resolve saved media path")),
                    }
                }
                std::path::Component::CurDir => {}
                _ => return Err(parameter("saved media path escapes its root")),
            }
        }
    }
    let source = match requested.canonicalize() {
        Ok(path) if path.starts_with(&root) => path,
        Ok(_) => return Err(parameter("saved media path escapes its root")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Attachment::Skipped(FILE_UNAVAILABLE));
        }
        Err(_) => return Err(parameter("could not resolve saved media path")),
    };
    let input =
        open_regular_read(&source).map_err(|_| parameter("could not open saved media file"))?;
    let metadata = input
        .metadata()
        .map_err(|_| parameter("could not inspect saved media file"))?;
    if metadata.len() > limit {
        return Ok(Attachment::Skipped(OVER_LIMIT));
    }
    let dir = options.output_dir.join(folder);
    fs::create_dir_all(&dir).map_err(|_| parameter("could not create archive media directory"))?;
    let default = format!("media_{id}.bin");
    let name = if safe_filename(&media.file_name) {
        &media.file_name
    } else {
        &default
    };
    let wants_thumb = html
        && media.kind == SecretMediaKind::Photo
        && media.mime_type.eq_ignore_ascii_case("image/jpeg")
        && media.width.is_some_and(|w| w > 0)
        && media.height.is_some_and(|h| h > 0);
    let mut teed_photo: Option<Vec<u8>> = if wants_thumb { Some(Vec::new()) } else { None };
    let mut reader = input.take(limit);
    let path = write_media_atomic(&dir, name, |staged| {
        let mut total = 0u64;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            staged.write_all(&buf[..n])?;
            total = total.saturating_add(n as u64);
            if let Some(captured) = teed_photo.as_mut() {
                if total <= THUMB_SOURCE_LIMIT {
                    captured.extend_from_slice(&buf[..n]);
                } else {
                    teed_photo = None;
                }
            }
        }
        if total != metadata.len() || reader.get_mut().read(&mut [0])? != 0 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(())
    })
    .map_err(|_| parameter("could not copy saved media atomically"))?;
    let thumb = if wants_thumb {
        if let Some(source) = teed_photo {
            attach_thumbnail_bytes(&path, &source, media, folder, id, budget)?
        } else {
            None
        }
    } else {
        None
    };
    Ok(Attachment::Copied {
        path: relative_file(folder, &path)?,
        thumb,
    })
}

fn relative_file(folder: &str, path: &Path) -> Result<String, SecretChatError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| parameter("invalid archive media filename"))?;
    Ok(format!("{folder}/{name}"))
}

fn attach_thumbnail_bytes(
    path: &Path,
    source: &[u8],
    media: &SavedMediaRecord,
    folder: &str,
    id: i64,
    budget: Option<DecodedImageBudget>,
) -> Result<Option<String>, SecretChatError> {
    let (Some(width), Some(height)) = (media.width, media.height) else {
        return Ok(None);
    };
    if source.len() as u64 > THUMB_SOURCE_LIMIT || width == 0 || height == 0 {
        return Ok(None);
    }
    let longest = u64::from(width.max(height)).max(320);
    let target = |size: u32| ((u64::from(size) * 320 / longest).max(1)) as u32;
    let (width, height) = (target(width), target(height));
    let Ok(bytes) =
        desktop_thumb_with_budget(source, (width, height), None, budget.unwrap_or_default())
    else {
        return Ok(None);
    };
    let dir = path
        .parent()
        .ok_or_else(|| parameter("invalid archive thumbnail path"))?;
    let thumb = write_media_atomic(dir, &format!("photo_{id}_thumb.jpg"), |file| {
        std::io::Write::write_all(file, &bytes)
    })
    .map_err(|_| parameter("could not write archive thumbnail"))?;
    Ok(Some(relative_file(folder, &thumb)?))
}
