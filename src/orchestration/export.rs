use crate::autosave::SavedSecretMessage;
use crate::errors::SecretChatError;
use crate::export::{escape_html_text, safe_http_href};
use crate::export_archive::{ExportFormat, ExportOptions, ExportReport, export_saved_chat_with};
use crate::media::parameter;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;

/// Offsets and lengths are UTF-8 byte counts, not Telegram wire UTF-16 offsets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RichTextEntity {
    Bold {
        offset: usize,
        len: usize,
    },
    Italic {
        offset: usize,
        len: usize,
    },
    Code {
        offset: usize,
        len: usize,
    },
    Pre {
        offset: usize,
        len: usize,
        language: Option<String>,
    },
    TextUrl {
        offset: usize,
        len: usize,
        url: String,
    },
    Mention {
        offset: usize,
        len: usize,
    },
    Spoiler {
        offset: usize,
        len: usize,
    },
    Strikethrough {
        offset: usize,
        len: usize,
    },
}

#[cfg(feature = "desktop-export")]
impl RichTextEntity {
    fn range(&self) -> (usize, usize) {
        use RichTextEntity::*;
        match *self {
            Bold { offset, len }
            | Italic { offset, len }
            | Code { offset, len }
            | Pre { offset, len, .. }
            | TextUrl { offset, len, .. }
            | Mention { offset, len }
            | Spoiler { offset, len }
            | Strikethrough { offset, len } => (offset, len),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceArchiveEvent {
    ChatCreated { title: String },
    TtlChanged { seconds: i32 },
    ScreenshotTaken,
    HistoryCleared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RichArchiveRecord {
    pub base: SavedSecretMessage,
    pub entities: Vec<RichTextEntity>,
    pub service_event: Option<ServiceArchiveEvent>,
}

/// Renders disjoint nonempty spans and refuses unsafe link destinations.
#[cfg(feature = "desktop-export")]
pub fn render_rich_html(
    text: &str,
    entities: &[RichTextEntity],
) -> Result<String, SecretChatError> {
    render_rich(text, entities, None)
}

#[cfg(feature = "desktop-export")]
fn render_rich(
    text: &str,
    entities: &[RichTextEntity],
    mut segments: Option<&mut Vec<Value>>,
) -> Result<String, SecretChatError> {
    use RichTextEntity::*;
    let mut ordered: Vec<_> = entities.iter().collect();
    ordered.sort_unstable_by_key(|entity| entity.range());
    let mut out = String::new();
    let mut cursor = 0;
    for entity in ordered {
        let (offset, len) = entity.range();
        let end = offset
            .checked_add(len)
            .filter(|_| len > 0)
            .ok_or_else(|| parameter("invalid archive entity length"))?;
        let plain = text
            .get(cursor..offset)
            .ok_or_else(|| parameter("invalid or overlapping archive entity spans"))?;
        let part = text
            .get(offset..end)
            .ok_or_else(|| parameter("archive entity is outside a UTF-8 text boundary"))?;
        push_plain(&mut out, segments.as_deref_mut(), plain)?;
        let value = escape_html_text(part)?;
        let (kind, html, extra) = match entity {
            Bold { .. } => ("bold", format!("<strong>{value}</strong>"), None),
            Italic { .. } => ("italic", format!("<em>{value}</em>"), None),
            Code { .. } => ("code", format!("<code>{value}</code>"), None),
            Pre { language: None, .. } => ("pre", format!("<pre><code>{value}</code></pre>"), None),
            Pre {
                language: Some(language),
                ..
            } => (
                "pre",
                format!(
                    "<pre><code data-language=\"{}\">{value}</code></pre>",
                    escape_html_text(language)?
                ),
                Some(("language", language.clone())),
            ),
            TextUrl { url, .. } => {
                let href = safe_http_href(url)
                    .ok()
                    .flatten()
                    .ok_or_else(|| parameter("archive entity link must be HTTP or HTTPS"))?;
                (
                    "text_link",
                    format!(
                        "<a href=\"{}\" rel=\"noopener noreferrer\">{value}</a>",
                        escape_html_text(&href)?
                    ),
                    Some(("href", href)),
                )
            }
            Mention { .. } => (
                "mention",
                format!("<span class=\"mention\">{value}</span>"),
                None,
            ),
            Spoiler { .. } => (
                "spoiler",
                format!("<span class=\"spoiler\">{value}</span>"),
                None,
            ),
            Strikethrough { .. } => ("strikethrough", format!("<s>{value}</s>"), None),
        };
        out.push_str(&html);
        if let Some(segments) = segments.as_deref_mut() {
            let mut item = json!({"type": kind, "text": part});
            if let Some((key, value)) = extra {
                item[key] = json!(value);
            }
            segments.push(item);
        }
        cursor = end;
    }
    push_plain(&mut out, segments, &text[cursor..])?;
    Ok(out)
}

#[cfg(feature = "desktop-export")]
fn push_plain(
    out: &mut String,
    segments: Option<&mut Vec<Value>>,
    plain: &str,
) -> Result<(), SecretChatError> {
    out.push_str(&escape_html_text(plain)?);
    if let Some(segments) = segments
        && !plain.is_empty()
    {
        segments.push(json!({"type": "plain", "text": plain}));
    }
    Ok(())
}

#[cfg(feature = "desktop-export")]
fn render_service(
    event: &ServiceArchiveEvent,
) -> Result<(&'static str, String, Value), SecretChatError> {
    use ServiceArchiveEvent::*;
    Ok(match event {
        ChatCreated { title } if !title.trim().is_empty() => (
            "chat_created",
            format!("Chat created: {title}"),
            json!({"title": title}),
        ),
        TtlChanged { seconds } if *seconds >= 0 => (
            "ttl_changed",
            format!("TTL changed to {seconds} seconds"),
            json!({"seconds": seconds}),
        ),
        ScreenshotTaken => ("screenshot_taken", "Screenshot taken".into(), json!({})),
        HistoryCleared => ("history_cleared", "History cleared".into(), json!({})),
        _ => return Err(parameter("invalid archive service event")),
    })
}

/// Publishes the base archive and rich sidecars together. The export format
/// selects which `rich_messages` sidecars to write. All output is plaintext.
#[cfg(feature = "desktop-export")]
pub fn export_rich_saved_chat(
    records: &[RichArchiveRecord],
    options: &ExportOptions,
) -> Result<ExportReport, SecretChatError> {
    let want_html = options.format != ExportFormat::Json;
    let want_json = options.format != ExportFormat::Html;
    let title = escape_html_text(&options.chat_title)?;
    let mut html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{title}</title><link rel=\"stylesheet\" href=\"css/style.css\"></head><body><div class=\"page_wrap\"><header class=\"page_header\"><h1 dir=\"auto\">{title}</h1></header><main class=\"page_body chat_page\"><div class=\"history\">\n"
    );
    let mut selected: Vec<_> = records
        .iter()
        .filter(|record| {
            let msg = &record.base;
            msg.chat_id == options.chat_id
                && options
                    .date_from_unix
                    .is_none_or(|start| msg.date_unix >= start)
                && options.date_to_unix.is_none_or(|end| msg.date_unix <= end)
        })
        .collect();
    selected.sort_unstable_by_key(|record| (record.base.date_unix, record.base.id));
    let mut entries = Vec::new();
    let mut base = Vec::with_capacity(selected.len());
    for record in selected {
        let msg = &record.base;
        let mut segments = Vec::new();
        let content = render_rich(
            &msg.text,
            &record.entities,
            want_json.then_some(&mut segments),
        )?;
        let service = record
            .service_event
            .as_ref()
            .map(render_service)
            .transpose()?;
        if want_html {
            let class = if service.is_some() {
                "service"
            } else {
                "default clearfix"
            };
            let sender = escape_html_text(&msg.sender_name)?;
            html.push_str(&format!("<article class=\"message {class}\" id=\"message{}\"><div class=\"body\"><div class=\"from_name\" dir=\"auto\">{sender}</div>", msg.id));
            if let Some((_, label, _)) = &service {
                html.push_str(&format!(
                    "<div class=\"details\" dir=\"auto\">{}</div>",
                    escape_html_text(label)?
                ));
            }
            html.push_str(&format!(
                "<div class=\"text\" dir=\"auto\">{content}</div></div></article>\n"
            ));
        }
        if want_json {
            let mut entry = json!({"id": msg.id, "type": "message", "date_unixtime": msg.date_unix.to_string(), "from": msg.sender_name,
                "from_id": format!("user{}", msg.sender_id), "text": msg.text, "text_entities": segments});
            if let Some((action, _, fields)) = service {
                entry["type"] = json!("service");
                entry["action"] = json!(action);
                entry["action_details"] = fields;
            }
            entries.push(entry);
        }
        base.push(msg.clone());
    }
    html.push_str("</div></main></div></body></html>\n");
    export_saved_chat_with(&base, options, |stage| {
        if want_json {
            let file = fs::File::create(stage.join("rich_messages.json"))
                .map_err(|_| parameter("could not create rich JSON archive"))?;
            let archive = json!({
                "name": options.chat_title, "type": "personal_chat",
                "id": options.peer_id, "messages": entries,
            });
            serde_json::to_writer_pretty(file, &archive)
                .map_err(|_| parameter("could not write rich JSON archive"))?;
        }
        if want_html {
            fs::write(stage.join("rich_messages.html"), html)
                .map_err(|_| parameter("could not write rich HTML archive"))?;
        }
        Ok(())
    })
}
