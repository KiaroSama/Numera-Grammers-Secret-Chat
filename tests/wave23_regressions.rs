#![allow(clippy::unwrap_used)]
//! Regression tests for Waves 2 and 3 (Plans 075-087).

#[cfg(feature = "desktop-export")]
use numera_grammers_secret_chat::export::fetch_files::LoadedFileCache;
#[cfg(feature = "desktop-export")]
use numera_grammers_secret_chat::export::html_text::{format_custom_emoji, format_text};
#[cfg(feature = "desktop-export")]
use numera_grammers_secret_chat::export::json_serialize::{JsonContext, serialize_text};
#[cfg(feature = "desktop-export")]
use numera_grammers_secret_chat::export::model::{FileLocation, TextPart, TextType};
#[cfg(feature = "desktop-export")]
use numera_grammers_secret_chat::export::parse_rich_block::parse_rich_block;
#[cfg(feature = "desktop-export")]
use numera_grammers_secret_chat::export::parse_rich_text::parse_rich_text;
#[cfg(feature = "desktop-export")]
use numera_grammers_secret_chat::export::settings::{Format, Settings};
use numera_grammers_secret_chat::media::AudioMetadata;
#[cfg(feature = "desktop-export")]
use serde_json::json;

#[cfg(feature = "desktop-export")]
#[test]
fn export_sinks_block_scheme_and_json_injection() {
    let bad_emoji = format_custom_emoji("javascript:alert(1)", "x", "");
    assert!(bad_emoji.contains("ShowNotAvailableEmoji()"));
    assert!(!bad_emoji.contains("javascript:"));

    let bad_parts = [
        TextPart {
            kind: TextType::Mention,
            text: "javascript:alert(1)".into(),
            additional: String::new(),
        },
        TextPart {
            kind: TextType::Email,
            text: "a@b.com?body=evil".into(),
            additional: String::new(),
        },
        TextPart {
            kind: TextType::Phone,
            text: "123\" onclick=\"x".into(),
            additional: String::new(),
        },
    ];
    let rendered = String::from_utf8(format_text(&bad_parts, "", "")).unwrap();
    assert!(!rendered.contains("<a href="));

    let mut ctx = JsonContext::default();
    let valid_mention = serialize_text(
        &mut ctx,
        &[TextPart {
            kind: TextType::MentionName,
            text: "Alice".into(),
            additional: "12345".into(),
        }],
        true,
    );
    let parsed_valid: serde_json::Value = serde_json::from_slice(&valid_mention).unwrap();
    assert_eq!(parsed_valid[0]["user_id"], json!(12345));

    let mut ctx = JsonContext::default();
    let injected = serialize_text(
        &mut ctx,
        &[TextPart {
            kind: TextType::MentionName,
            text: "Alice".into(),
            additional: "1,\"evil\":true".into(),
        }],
        true,
    );
    let parsed_injected: serde_json::Value = serde_json::from_slice(&injected).unwrap();
    assert_eq!(parsed_injected[0]["user_id"], json!("1,\"evil\":true"));
    assert!(parsed_injected[0].get("evil").is_none());
}

#[cfg(feature = "desktop-export")]
fn drop_json_iteratively(value: serde_json::Value) {
    let mut stack = vec![value];
    while let Some(node) = stack.pop() {
        match node {
            serde_json::Value::Array(items) => stack.extend(items),
            serde_json::Value::Object(map) => stack.extend(map.into_values()),
            _ => {}
        }
    }
}

#[cfg(feature = "desktop-export")]
#[test]
fn rich_text_and_block_parsers_bound_deep_nesting() {
    let mut text = json!({ "_": "TextPlain", "text": "leaf" });
    for _ in 0..2000 {
        let mut map = serde_json::Map::new();
        map.insert("_".into(), json!("TextBold"));
        map.insert("text".into(), text);
        text = serde_json::Value::Object(map);
    }
    let parsed_text = parse_rich_text(&text);
    let mut depth = 0;
    let mut cur = &parsed_text;
    while let Some(child) = cur.children.first() {
        depth += 1;
        cur = child;
    }
    assert_eq!(depth, 64);
    assert_eq!(
        cur.r#type,
        numera_grammers_secret_chat::export::model_rich::RichTextType::Plain
    );
    drop_json_iteratively(text);

    let mut block = json!({ "_": "PageBlockParagraph", "text": { "_": "TextPlain", "text": "x" } });
    for _ in 0..2000 {
        let mut map = serde_json::Map::new();
        map.insert("_".into(), json!("PageBlockDetails"));
        map.insert("title".into(), json!({ "_": "TextPlain", "text": "d" }));
        map.insert("blocks".into(), serde_json::Value::Array(vec![block]));
        block = serde_json::Value::Object(map);
    }
    let parsed_block = parse_rich_block(&block);
    let mut bdepth = 0;
    let mut bcur = &parsed_block;
    while let Some(child) = bcur.blocks.first() {
        bdepth += 1;
        bcur = child;
    }
    assert_eq!(bdepth, 63);
    assert!(bcur.blocks.is_empty());
    drop_json_iteratively(block);
}

#[cfg(feature = "desktop-export")]
#[test]
fn export_settings_accept_both_and_cache_avoids_other_collisions() {
    let settings = Settings {
        format: Format::Both,
        ..Default::default()
    };
    assert!(settings.validate());

    let mut cache = LoadedFileCache::new(4);
    let peer_a = FileLocation {
        dc_id: 2,
        data: json!({"_": "InputPeerPhotoFileLocation", "peer_id": 1, "photo_id": 10, "file_reference": "a"}),
    };
    let peer_b = FileLocation {
        dc_id: 2,
        data: json!({"_": "InputPeerPhotoFileLocation", "peer_id": 2, "photo_id": 20, "file_reference": "b"}),
    };
    cache.save(&peer_a, "a.jpg".into());
    cache.save(&peer_b, "b.jpg".into());
    assert_eq!(cache.find(&peer_a), Some("a.jpg"));
    assert_eq!(cache.find(&peer_b), Some("b.jpg"));
    // Repeating saves for an existing key must not evict live entries.
    for i in 0..10 {
        cache.save(&peer_a, format!("a-{i}.jpg"));
    }
    assert_eq!(cache.find(&peer_b), Some("b.jpg"));
}

#[test]
fn audio_metadata_debug_redacts_secrets_and_ported_dh_rejects_nonpositive_rounds() {
    let meta = AudioMetadata {
        duration: Some(12),
        title: Some("Secret Song".into()),
        performer: Some("Secret Artist".into()),
        cover_art: Some(vec![0xFF, 0xD8, 0xAB]),
    };
    let dbg = format!("{meta:?}");
    assert!(!dbg.contains("Secret Song"));
    assert!(!dbg.contains("Secret Artist"));
    assert!(!dbg.contains("255"));

    assert!(numera_grammers_secret_chat::ported::dh::is_probable_prime(vec![91], Some(0)).is_err());
    assert!(
        numera_grammers_secret_chat::ported::dh::is_probable_prime(vec![91], Some(-5)).is_err()
    );
}
