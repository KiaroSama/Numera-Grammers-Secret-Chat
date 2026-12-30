//! Native TL rich text and inline button parsing.
use super::{
    model::{array, boolean, integer, kind, string},
    model_document::bytes,
    model_peers::type_is,
    model_rich::*,
};
use serde_json::Value;
fn enum_value<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_value(Value::String(name.into())).ok()
}
pub fn parse_inline_button_action(data: &Value) -> Option<InlineButtonAction> {
    let mut action = InlineButtonAction::default();
    let name = kind(data)
        .trim_start_matches("InlineButtonType")
        .trim_start_matches("inlineButtonType");
    match name {
        "Url" => {
            action.r#type = InlineButtonActionType::Url;
            action.url = string(data, "url").into();
        }
        "UrlAuth" => {
            action.r#type = InlineButtonActionType::Auth;
            action.url = string(data, "url").into();
            action.button_id = integer(data, "button_id");
            action.forward_text = data["fwd_text"].as_str().map(str::to_owned);
        }
        "WebView" => {
            action.r#type = InlineButtonActionType::WebView;
            action.url = string(data, "url").into();
        }
        "Callback" => {
            action.requires_password = boolean(data, "requires_password");
            action.r#type = if action.requires_password {
                InlineButtonActionType::CallbackWithPassword
            } else {
                InlineButtonActionType::Callback
            };
            action.callback_data = bytes(&data["data"]);
        }
        "Game" => action.r#type = InlineButtonActionType::Game,
        "Buy" => action.r#type = InlineButtonActionType::Buy,
        "SwitchInline" => {
            action.same_peer = boolean(data, "same_peer");
            action.r#type = if action.same_peer {
                InlineButtonActionType::SwitchInlineSame
            } else {
                InlineButtonActionType::SwitchInline
            };
            action.query = string(data, "query").into();
            if data.get("peer_types").is_some_and(|v| !v.is_null()) {
                action.peer_types = Some(
                    array(data, "peer_types")
                        .iter()
                        .filter_map(|v| {
                            enum_value(
                                kind(v)
                                    .trim_start_matches("InlineQueryPeerType")
                                    .trim_start_matches("inlineQueryPeerType"),
                            )
                        })
                        .collect(),
                );
            }
        }
        "UserProfile" => {
            action.r#type = InlineButtonActionType::UserProfile;
            action.user_id = integer(data, "user_id");
        }
        "Copy" => {
            action.r#type = InlineButtonActionType::CopyText;
            action.copy_text = string(data, "copy_text").into();
        }
        "Disabled" => action.r#type = InlineButtonActionType::Disabled,
        _ => return None,
    }
    Some(action)
}
pub fn parse_rich_button(
    text: &Value,
    button_type: &Value,
    style: &Value,
    inline_button: bool,
) -> Option<RichText> {
    parse_rich_button_depth(text, button_type, style, inline_button, 0)
}
pub(super) fn fill_rich_button(
    text: &Value,
    button_type: &Value,
    style: &Value,
    inline_button: bool,
    depth: usize,
    out: &mut RichText,
) -> bool {
    if depth >= MAX_RICH_DEPTH {
        return false;
    }
    let Some(action) = parse_inline_button_action(button_type) else {
        return false;
    };
    let link_allowed = matches!(
        action.r#type,
        InlineButtonActionType::Callback
            | InlineButtonActionType::CallbackWithPassword
            | InlineButtonActionType::Disabled
    );
    let style = if style.is_null() {
        None
    } else {
        Some(if inline_button && boolean(style, "link") && link_allowed {
            RichButtonStyle::Link
        } else if boolean(style, "bg_danger") {
            RichButtonStyle::Danger
        } else if boolean(style, "bg_primary") {
            RichButtonStyle::Primary
        } else if boolean(style, "bg_success") {
            RichButtonStyle::Success
        } else {
            RichButtonStyle::Default
        })
    };
    out.r#type = RichTextType::Button;
    out.children.push(RichText::default());
    fill_rich_text(text, depth + 1, &mut out.children[0]);
    out.button = Some(RichButtonPayload { action, style });
    true
}
pub(super) fn parse_rich_button_depth(
    text: &Value,
    button_type: &Value,
    style: &Value,
    inline_button: bool,
    depth: usize,
) -> Option<RichText> {
    let mut out = Box::new(RichText::default());
    fill_rich_button(text, button_type, style, inline_button, depth, &mut out).then_some(*out)
}
fn fill_child(kind: RichTextType, child: &Value, depth: usize, out: &mut RichText) {
    out.r#type = kind;
    out.children.push(RichText::default());
    fill_rich_text(child, depth + 1, &mut out.children[0]);
}
pub fn parse_rich_text(text: &Value) -> RichText {
    let mut out = Box::new(RichText::default());
    fill_rich_text(text, 0, &mut out);
    *out
}
pub(super) fn fill_rich_text(text: &Value, depth: usize, out: &mut RichText) {
    if depth >= MAX_RICH_DEPTH {
        out.r#type = RichTextType::Plain;
        return;
    }
    let name = kind(text)
        .trim_start_matches("Text")
        .trim_start_matches("text");
    match name {
        "Bold" | "Italic" | "Underline" | "Strike" | "Fixed" | "Subscript" | "Superscript"
        | "Marked" | "Spoiler" | "Mention" | "Hashtag" | "BotCommand" | "Cashtag" | "AutoUrl"
        | "AutoEmail" | "AutoPhone" | "BankCard" | "TonAddress" => {
            fill_child(
                enum_value(name).unwrap_or_default(),
                &text["text"],
                depth,
                out,
            );
        }
        "Plain" => {
            out.r#type = RichTextType::Plain;
            out.text = string(text, "text").into();
        }
        "Url" => {
            out.data = string(text, "url").into();
            out.id = integer(text, "webpage_id");
            fill_child(RichTextType::Url, &text["text"], depth, out);
        }
        "Email" => {
            out.data = string(text, "email").into();
            fill_child(RichTextType::Email, &text["text"], depth, out);
        }
        "Concat" => {
            out.r#type = RichTextType::Concat;
            let items = array(text, "texts");
            out.children.reserve(items.len());
            for child in items {
                let idx = out.children.len();
                out.children.push(RichText::default());
                fill_rich_text(child, depth + 1, &mut out.children[idx]);
            }
        }
        "Phone" => {
            out.data = string(text, "phone").into();
            fill_child(RichTextType::Phone, &text["text"], depth, out);
        }
        "Image" => {
            out.r#type = RichTextType::InlineImage;
            out.id = integer(text, "document_id");
            out.width = integer(text, "w");
            out.height = integer(text, "h");
        }
        "Anchor" => {
            out.data = string(text, "name").into();
            fill_child(RichTextType::Anchor, &text["text"], depth, out);
        }
        "Math" => {
            out.r#type = RichTextType::Math;
            out.data = string(text, "source").into();
        }
        "CustomEmoji" => {
            out.r#type = RichTextType::CustomEmoji;
            out.text = string(text, "alt").into();
            out.id = integer(text, "document_id");
            out.custom_emoji_data = out.id.to_string();
        }
        "MentionName" => {
            out.id = integer(text, "user_id");
            fill_child(RichTextType::MentionName, &text["text"], depth, out);
        }
        "Date" => {
            out.date = integer(text, "date");
            out.relative = boolean(text, "relative");
            out.short_time = boolean(text, "short_time");
            out.long_time = boolean(text, "long_time");
            out.short_date = boolean(text, "short_date");
            out.long_date = boolean(text, "long_date");
            out.day_of_week = boolean(text, "day_of_week");
            fill_child(RichTextType::FormattedDate, &text["text"], depth, out);
        }
        "Diff" => {
            out.r#type = RichTextType::Diff;
            out.unsupported = true;
            out.children.push(RichText::default());
            fill_rich_text(&text["text"], depth + 1, &mut out.children[0]);
            out.old_children.push(RichText::default());
            fill_rich_text(&text["old_text"], depth + 1, &mut out.old_children[0]);
        }
        "Button" => {
            if !fill_rich_button(
                &text["text"],
                &text["type"],
                &text["style"],
                true,
                depth + 1,
                out,
            ) {
                fill_rich_text(&text["text"], depth + 1, out);
            }
        }
        _ => {}
    }
}
pub(super) fn parse_rich_text_depth(text: &Value, depth: usize) -> RichText {
    let mut out = Box::new(RichText::default());
    fill_rich_text(text, depth, &mut out);
    *out
}
pub fn parse_rich_caption(caption: &Value) -> RichCaption {
    let mut out = RichCaption::default();
    fill_rich_caption(caption, 0, &mut out);
    out
}
pub(super) fn fill_rich_caption(caption: &Value, depth: usize, out: &mut RichCaption) {
    fill_rich_text(&caption["text"], depth, &mut out.text);
    fill_rich_text(&caption["credit"], depth, &mut out.credit);
}
pub fn parse_rich_channel(chat: &Value) -> RichChannel {
    let mut result = RichChannel {
        id: integer(chat, "id"),
        ..Default::default()
    };
    if type_is(chat, "ChatEmpty") {
        return result;
    }
    result.title = chat["title"].as_str().map(str::to_owned);
    result.source = enum_value(kind(chat)).unwrap_or_default();
    if type_is(chat, "Channel") || type_is(chat, "ChannelForbidden") {
        result.broadcast = boolean(chat, "broadcast");
        result.megagroup = boolean(chat, "megagroup");
        result.monoforum = boolean(chat, "monoforum");
        result.access_hash = chat["access_hash"].as_i64();
        if type_is(chat, "Channel") {
            result.username = chat["username"].as_str().map(str::to_owned);
        }
    } else if type_is(chat, "Community") || type_is(chat, "CommunityForbidden") {
        result.access_hash = chat["access_hash"].as_i64();
    }
    result
}
pub fn parse_rich_map_point(point: &Value) -> RichMapPoint {
    let mut result = RichMapPoint::default();
    if type_is(point, "GeoPoint") || type_is(point, "InputGeoPoint") {
        result.source = if type_is(point, "GeoPoint") {
            RichMapPointSource::GeoPoint
        } else {
            RichMapPointSource::InputGeoPoint
        };
        result.latitude = point["lat"].as_f64().unwrap_or(0.0);
        result.longitude = point["long"].as_f64().unwrap_or(0.0);
        result.accuracy_radius = point["accuracy_radius"].as_i64();
        if type_is(point, "GeoPoint") {
            result.access_hash = point["access_hash"].as_i64();
        }
    } else if type_is(point, "InputGeoPointEmpty") {
        result.source = RichMapPointSource::InputGeoPointEmpty;
    }
    result
}
