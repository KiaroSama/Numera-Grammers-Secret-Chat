#![allow(clippy::unwrap_used)]
#[path = "support_manager/mod.rs"]
mod support;
mod support_export_saved;
use numera_grammers_secret_chat::export::{
    self, ExportError, ExportWriter, Format, MediaSettings, Settings,
    format::DateContext,
    model::{SkipReason, TextPart, TextType},
    model_actions::Action,
    model_media::MediaContent,
    saved::*,
    saved_parse::parse_saved_messages,
    settings::Environment,
};
use serde_json::{Value, json};
use std::fs;
use support_export_saved::{
    BASE, Recorder, check_path_normalization, fixture, invalid, manager, message,
    missing_attachments_stay_unavailable, offline, options, photo_row, users,
};
#[test]
fn records_ids_replies_actions() {
    let (own, peer) = users();
    let mut first = message(-55, BASE);
    first["out"] = json!(true);
    first["text"] = json!("hi bold");
    first["entities"] = json!([{"_":"messageEntityCustomEmoji","offset":0,"length":2,"document_id":9},{"_":"messageEntityBold","offset":3,"length":4},{"_":"somethingElse","offset":0,"length":1}]);
    let mut reply = message(77, BASE + 3);
    reply["reply_to"] = json!(-55);
    let mut missing = message(78, BASE + 4);
    missing["reply_to"] = json!(12345);
    let service = |i, kind, out| json!({"type":"service","id":format!("service-{i}"),"date":BASE+i,"out":out,"action":{"_":kind,"ttl_seconds":30}});
    let rows = vec![
        first,
        service(1, "decryptedMessageActionSetMessageTTL", false),
        service(2, "decryptedMessageActionDeleteMessages", false),
        reply,
        missing,
        service(5, "decryptedMessageActionScreenshotMessages", false),
        service(6, "decryptedMessageActionFlushHistory", true),
    ];
    let m = parse_saved_messages(&rows, &own, &peer, &DateContext::utc()).unwrap();
    assert_eq!(
        m.iter().map(|m| m.id).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6]
    );
    assert_eq!(
        (m[0].from_id, m[0].peer_id, m[0].self_id, m[0].out),
        (1, 100, 1, true)
    );
    assert_eq!(
        m[0].text
            .iter()
            .map(|t| (t.kind, t.text.as_str()))
            .collect::<Vec<_>>(),
        [
            (TextType::CustomEmoji, "hi"),
            (TextType::Text, " "),
            (TextType::Bold, "bold")
        ]
    );
    assert_eq!(m[0].text[0].additional, TextPart::UNAVAILABLE_EMOJI);
    assert!(matches!(&m[1].action.content,Some(Action::SetMessagesTTL(a))if a.period==30));
    assert_eq!(
        (m[2].from_id, m[2].reply_to_msg_id, m[3].reply_to_msg_id),
        (100, 1, 0)
    );
    assert!(matches!(
        m[4].action.content,
        Some(Action::ScreenshotTaken(_))
    ));
    assert!(matches!(m[5].action.content, Some(Action::HistoryClear(_))));
    assert_eq!(m[5].from_id, 1);
}
#[test]
fn saved_media_mapping() {
    let (own, peer) = users();
    let media = vec![
        json!({"_":"decryptedMessageMediaPhoto","w":800,"h":600,"size":50,"caption":"cap"}),
        json!({"_":"decryptedMessageMediaDocument","mime_type":"video/mp4","attributes":[{"_":"documentAttributeVideo","round_message":true,"duration":3,"w":240,"h":240}]}),
        json!({"_":"decryptedMessageMediaDocument","mime_type":"audio/ogg","attributes":[{"_":"documentAttributeAudio","voice":true,"duration":2}]}),
        json!({"_":"decryptedMessageMediaDocument","mime_type":"image/webp","attributes":[{"_":"documentAttributeSticker","alt":"x"}]}),
        json!({"_":"decryptedMessageMediaDocument","mime_type":"video/mp4","attributes":[{"_":"documentAttributeAnimated"},{"_":"documentAttributeFilename","file_name":"a:b.mp4"}]}),
        json!({"_":"decryptedMessageMediaVideo","duration":4,"w":1,"h":1,"size":10}),
        json!({"_":"decryptedMessageMediaGeoPoint","lat":1.5,"long":2.5}),
        json!({"_":"decryptedMessageMediaContact","phone_number":"1","first_name":"A","last_name":"","user_id":5}),
        json!({"_":"decryptedMessageMediaWebPage","url":"https://t.me"}),
    ];
    let rows = media
        .into_iter()
        .enumerate()
        .map(|(i, media)| {
            let mut row = message(i as i64 + 1, BASE);
            row["media"] = media;
            row
        })
        .collect::<Vec<_>>();
    let m = parse_saved_messages(&rows, &own, &peer, &DateContext::utc()).unwrap();
    let Some(MediaContent::Photo(p)) = &m[0].media.content else {
        panic!()
    };
    assert_eq!((p.image.width, p.image.height), (800, 600));
    assert_eq!(
        p.image.file.suggested_path,
        "photos/photo_1@14-11-2023_22-13-20.jpg"
    );
    assert_eq!(m[0].text, [TextPart::plain("cap")]);
    assert_eq!(
        m[1..6]
            .iter()
            .map(|m| m.media.file().suggested_path)
            .collect::<Vec<_>>(),
        [
            "round_video_messages/file_1@14-11-2023_22-13-20.mp4",
            "voice_messages/audio_1@14-11-2023_22-13-20.ogg",
            "stickers/file_2@14-11-2023_22-13-20.webp",
            "animations/a_b.mp4",
            "video_files/video_1@14-11-2023_22-13-20.mp4"
        ]
    );
    assert!(matches!(&m[1].media.content,Some(MediaContent::Document(d))if d.is_video_message));
    assert!(matches!(&m[2].media.content,Some(MediaContent::Document(d))if d.duration==2));
    assert!(matches!(&m[6].media.content,Some(MediaContent::GeoPoint(p))if p.valid));
    assert!(matches!(
        &m[7].media.content,
        Some(MediaContent::SharedContact(_))
    ));
    assert!(m[8].media.content.is_none());
}
#[test]
fn copies_media_policy_and_collision() {
    let bounded = tempfile::tempdir().unwrap();
    let actual = bounded.path().join("actual");
    fs::write(&actual, [7; 32]).unwrap();
    let (owner, other) = users();
    let mut limit = options(&bounded.path().join("out"));
    limit.media.size_limit = 8;
    let mut output = Recorder::default();
    let result = export_saved_chat(
        &[photo_row(1, BASE, Some(&actual), 1)],
        &limit,
        &mut output,
        &owner,
        &other,
        &Environment::default(),
    )
    .unwrap();
    assert_eq!(result.files, 0);
    assert_eq!(
        output.slices[0].list[0].media.file().skip_reason,
        SkipReason::FileSize
    );

    let d = tempfile::tempdir().unwrap();
    let source = d.path().join("saved");
    fs::write(&source, b"sssss").unwrap();
    let (own, peer) = users();
    let mut rows = vec![
        photo_row(1, BASE, Some(&source), 5),
        photo_row(2, BASE + 1, None, 5),
    ];
    for id in [3, 4] {
        let mut r = message(id, BASE + id);
        r["media"] = json!({"_":"decryptedMessageMediaDocument","mime_type":"application/pdf","size":5,"attributes":[{"_":"documentAttributeFilename","file_name":"r.pdf"}]});
        r["file"] = json!(source);
        rows.push(r);
    }
    rows.push(photo_row(5, BASE + 4, Some(&source), 9 * 1024 * 1024));
    let mut s = options(&d.path().join("out"));
    s.media.types = MediaSettings::PHOTO | MediaSettings::FILE;
    let mut w = Recorder::default();
    let r = export_saved_chat(&rows, &s, &mut w, &own, &peer, &Environment::default()).unwrap();
    assert_eq!(
        w.calls,
        [
            "start",
            "dialogs_start",
            "dialog_start",
            "slice",
            "dialog_end",
            "dialogs_end",
            "finish"
        ]
    );
    assert_eq!(w.settings.single_peer, Some(100));
    assert_eq!(w.dialog.relative_path, "");
    assert_eq!(w.dialog.r#type, export::model_dialogs::DialogType::Personal);
    assert_eq!((r.messages, r.files, r.takeout), (5, 3, false));
    let files = w.slices[0]
        .list
        .iter()
        .map(|m| m.media.file())
        .collect::<Vec<_>>();
    assert_eq!(
        files[0].relative_path,
        "photos/photo_1@14-11-2023_22-13-20.jpg"
    );
    assert_eq!(files[1].skip_reason, SkipReason::Unavailable);
    assert_eq!(files[2].relative_path, "files/r.pdf");
    assert_eq!(files[3].relative_path, "files/r (1).pdf");
    assert_eq!(files[4].skip_reason, SkipReason::FileSize);
    assert_eq!(fs::read(s.path.join("files/r (1).pdf")).unwrap(), b"sssss");
    assert_eq!(
        w.slices[0].peers.keys().copied().collect::<Vec<_>>(),
        [1, 100]
    );
    s.path = d.path().join("onlyfiles");
    s.media.types = MediaSettings::FILE;
    let mut w = Recorder::default();
    export_saved_chat(&rows[..1], &s, &mut w, &own, &peer, &Environment::default()).unwrap();
    assert_eq!(
        w.slices[0].list[0].media.file().skip_reason,
        SkipReason::FileType
    );
}
#[test]
fn saved_dates_handed_to_writer() {
    let unsorted = tempfile::tempdir().unwrap();
    let (owner, other) = users();
    let rows = [
        message(1, BASE + 100),
        message(2, BASE + 300),
        message(3, BASE + 200),
    ];
    let mut bounded = options(&unsorted.path().join("out"));
    bounded.single_peer_from = BASE + 250;
    let mut output = Recorder::default();
    assert_eq!(
        export_saved_chat(
            &rows,
            &bounded,
            &mut output,
            &owner,
            &other,
            &Environment::default()
        )
        .unwrap()
        .messages,
        1
    );
    assert_eq!(output.dialog.messages_count_per_split, [1]);
    assert_eq!(
        output.slices[0]
            .list
            .iter()
            .map(|m| m.date)
            .collect::<Vec<_>>(),
        [BASE + 100, BASE + 300, BASE + 200]
    );
    bounded.path = unsorted.path().join("inclusive");
    bounded.single_peer_from = BASE + 300;
    assert_eq!(
        export_saved_chat(
            &rows[1..2],
            &bounded,
            &mut Recorder::default(),
            &owner,
            &other,
            &Environment::default()
        )
        .unwrap()
        .messages,
        1
    );

    let destination = unsorted.path().join("actual-json");
    let settings = Settings {
        format: Format::Json,
        single_peer_from: BASE + 250,
        ..Default::default()
    };
    export::export_saved_records(&rows, &destination, &owner, &other, &settings, None).unwrap();
    let result: Value =
        serde_json::from_slice(&fs::read(destination.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        result["messages"][0]["date_unixtime"],
        (BASE + 300).to_string()
    );
    let d = tempfile::tempdir().unwrap();
    let source = d.path().join("saved");
    fs::write(&source, b"sssss").unwrap();
    let rows = (1..=3)
        .map(|i| photo_row(i, BASE + i * 100, Some(&source), 5))
        .collect::<Vec<_>>();
    let (own, peer) = users();
    let mut s = options(&d.path().join("out"));
    s.single_peer_from = BASE + 150;
    s.single_peer_till = BASE + 250;
    let mut w = Recorder::default();
    export_saved_chat(&rows, &s, &mut w, &own, &peer, &Environment::default()).unwrap();
    assert_eq!(
        w.slices[0]
            .list
            .iter()
            .map(|m| m.media.file().relative_path)
            .collect::<Vec<_>>(),
        ["", "photos/photo_2@14-11-2023_22-16-40.jpg", ""]
    );
    assert!(
        w.slices[0]
            .list
            .iter()
            .all(|m| m.media.file().skip_reason == SkipReason::None)
    );
    s.single_peer_from = BASE + 1000;
    s.single_peer_till = 0;
    let mut w = Recorder::default();
    let r = export_saved_chat(&rows, &s, &mut w, &own, &peer, &Environment::default()).unwrap();
    assert_eq!((r.messages, r.files), (0, 0));
    assert_eq!(w.dialog.messages_count_per_split, [0]);
    assert!(w.slices.is_empty());
}
#[test]
fn offline_html() {
    offline(Format::Html)
}
#[test]
fn offline_json() {
    offline(Format::Json)
}
#[test]
fn offline_both() {
    offline(Format::Both)
}
#[test]
fn html_export_uses_configured_image_budget_and_keeps_original() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("original.png");
    image::RgbImage::from_pixel(100, 100, image::Rgb([30, 60, 90]))
        .save(&source)
        .unwrap();
    let original = fs::read(&source).unwrap();
    let mut row = photo_row(1, BASE, Some(&source), original.len() as u64);
    row["media"]["w"] = json!(100);
    row["media"]["h"] = json!(100);
    let (own, peer) = users();
    let full = directory.path().join("full");
    let limited = directory.path().join("limited");
    let settings = options(&full);
    let mut restrictive = settings.clone();
    restrictive.image_budget.max_pixels = 9_999;
    for (output, settings, allows_thumb) in
        [(&full, &settings, true), (&limited, &restrictive, false)]
    {
        export::export_saved_records(
            std::slice::from_ref(&row),
            output,
            &own,
            &peer,
            settings,
            None,
        )
        .unwrap();
        let page = fs::read_to_string(output.join("messages.html")).unwrap();
        assert_eq!(page.contains("_thumb.jpg"), allows_thumb);
        let original_path = output.join("photos/photo_1@14-11-2023_22-13-20.jpg");
        assert_eq!(fs::read(original_path).unwrap(), original);
    }
}

#[test]
fn invalid_format() {
    invalid(json!({"format":"bad"}))
}
#[test]
fn invalid_negative_size() {
    invalid(json!({"size_limit":-1}))
}
#[test]
fn invalid_boolean_size() {
    invalid(json!({"size_limit":true}))
}
#[test]
fn invalid_negative_date() {
    invalid(json!({"date_from":-1}))
}
#[test]
fn invalid_date_order() {
    invalid(json!({"date_till":2,"date_from":3}))
}
#[test]
fn invalid_media_group() {
    invalid(json!({"media_types":["unknown"]}))
}
#[test]
fn invalid_media_string() {
    invalid(json!({"media_types":"photo"}))
}
#[test]
fn overlap_refusal_preserves_source() {
    check_path_normalization();
    missing_attachments_stay_unavailable();
    // Both entrypoints normalize a populated destination to a fresh subdirectory.
    // An archived attachment called result.json must remain byte-for-byte intact.
    let direct = tempfile::tempdir().unwrap();
    let original = direct.path().join("result.json");
    let original_bytes = b"public archived attachment, never an export output";
    fs::write(&original, original_bytes).unwrap();
    let (owner, other) = users();
    let rows = [photo_row(
        1,
        BASE,
        Some(&original),
        original_bytes.len() as u64,
    )];
    let mut settings = options(direct.path());
    settings.format = Format::Json;
    let exported =
        export_saved_records(&rows, direct.path(), &owner, &other, &settings, None).unwrap();
    assert_ne!(exported.path, direct.path());
    assert_eq!(exported.files, 1);
    assert!(exported.path.join("result.json").is_file());
    assert_eq!(fs::read(&original).unwrap(), original_bytes);
    let exported = export_saved_chat(
        &rows,
        &settings,
        &mut export::json_writer::JsonWriter::new(),
        &owner,
        &other,
        &Environment::default(),
    )
    .unwrap();
    assert_ne!(exported.path, direct.path());
    assert_eq!(exported.files, 1);
    assert!(exported.path.join("result.json").is_file());
    assert_eq!(fs::read(&original).unwrap(), original_bytes);
    let d = tempfile::tempdir().unwrap();
    let (_, source, before) = fixture(d.path());
    let (own, peer) = users();
    let s = options(d.path());
    let manager = manager(&source);
    assert_eq!(
        manager
            .export_saved_messages(7, source.parent().unwrap(), &own, &peer, &s)
            .unwrap_err(),
        ExportError::InvalidOptions
    );
    assert_eq!(fs::read(source).unwrap(), before);
}
#[test]
fn failure_hides_contents_and_preserves_source() {
    let d = tempfile::tempdir().unwrap();
    let (_, source, before) = fixture(d.path());
    let (own, peer) = users();
    let destination = d.path().join("private message and credentials");
    fs::write(&destination, b"blocker").unwrap();
    let mut s = options(d.path());
    s.format = Format::Json;
    let manager = manager(&source);
    let e = manager
        .export_saved_messages(7, &destination, &own, &peer, &s)
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "Saved export failed; saved messages were not changed"
    );
    assert_eq!(fs::read(source).unwrap(), before);
}
#[test]
fn copy_failure_closes_output_handles() {
    let d = tempfile::tempdir().unwrap();
    let (mut rows, source, before) = fixture(d.path());
    let photo = source.parent().unwrap().join("photo.jpg");
    fs::write(&photo, b"synthetic copy failure input").unwrap();
    rows[0] = photo_row(99, BASE, Some(&photo), 28);
    let out = d.path().join("output");
    let s = options(&out);
    let (own, peer) = users();
    {
        let mut w = export::HtmlAndJsonWriter::new(
            Box::new(export::html_writer::HtmlWriter::new()),
            Box::new(export::json_writer::JsonWriter::new()),
        );
        let result = export_saved_chat_with_copier(
            &rows,
            &s,
            &mut w,
            &own,
            &peer,
            &Environment::default(),
            |_, _| Err(ExportError::Filesystem),
        );
        assert_eq!(result.unwrap_err(), ExportError::Filesystem);
        assert!(out.join("result.json").is_file());
        let output = out.join("result.json");
        let moved = out.join("closed.json");
        fs::rename(&output, &moved).unwrap();
        fs::remove_file(moved).unwrap();
        #[cfg(target_os = "linux")]
        for entry in fs::read_dir("/proc/self/fd").unwrap() {
            if let Ok(target) = fs::read_link(entry.unwrap().path()) {
                assert!(!target.starts_with(&out), "leaked export file descriptor");
            }
        }
        assert!(w.main_file_path().ends_with("messages.html"));
        assert_eq!(w.write_dialog_end(), Err(ExportError::WriterState));
    }
    assert_eq!(fs::read(photo).unwrap(), b"synthetic copy failure input");
    assert_eq!(fs::read(source).unwrap(), before);
}
#[test]
fn date_range_reaches_native_writer() {
    let d = tempfile::tempdir().unwrap();
    let (_, source, _) = fixture(d.path());
    let (own, peer) = users();
    let mut s = options(d.path());
    s.format = Format::Json;
    s.single_peer_from = BASE + 50;
    s.single_peer_till = BASE + 150;
    let manager = manager(&source);
    let result = manager
        .export_saved_messages(7, &d.path().join("limited"), &own, &peer, &s)
        .unwrap();
    assert_eq!(result.messages, 1);
    let v: Value =
        serde_json::from_slice(&fs::read(result.path.join("result.json")).unwrap()).unwrap();
    assert_eq!(
        v["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [2]
    );
    s.single_peer_till = BASE + 80;
    let empty = manager
        .export_saved_messages(7, &d.path().join("empty-range"), &own, &peer, &s)
        .unwrap();
    assert_eq!(empty.messages, 0);
    let value: Value =
        serde_json::from_slice(&fs::read(empty.path.join("result.json")).unwrap()).unwrap();
    assert!(value["messages"].as_array().unwrap().is_empty());
}
#[test]
fn saved_export_scopes_sources_to_archive_root_and_rejects_symlinks_and_oversized() {
    let d = tempfile::tempdir().unwrap();
    let archive_root = d.path().join("archive");
    let sub = archive_root.join("media");
    fs::create_dir_all(&sub).unwrap();
    let inside_ok = sub.join("ok.jpg");
    let inside_big = sub.join("big.jpg");
    let outside = d.path().join("outside.jpg");
    fs::write(&inside_ok, b"1234").unwrap();
    fs::write(&inside_big, b"0123456789abcdef").unwrap();
    fs::write(&outside, b"leak").unwrap();
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut rows = vec![
        photo_row(1, BASE, Some(&inside_ok), 4),
        photo_row(2, BASE + 10, Some(&outside), 4),
        photo_row(3, BASE + 20, Some(&inside_big), 1),
    ];
    #[cfg(unix)]
    {
        let link_file = archive_root.join("link.jpg");
        let link_dir = archive_root.join("linkdir");
        std::os::unix::fs::symlink(&inside_ok, &link_file).unwrap();
        std::os::unix::fs::symlink(&sub, &link_dir).unwrap();
        rows.push(photo_row(4, BASE + 30, Some(&link_file), 4));
        rows.push(photo_row(5, BASE + 40, Some(&link_dir.join("ok.jpg")), 4));
    }
    let (own, peer) = users();
    let mut s = options(&d.path().join("out"));
    s.format = Format::Json;
    s.media.size_limit = 8;
    let res = export_saved_records(
        &rows,
        &d.path().join("out"),
        &own,
        &peer,
        &s,
        Some(&archive_root),
    )
    .unwrap();
    assert_eq!(res.files, 1);
    let data: Value =
        serde_json::from_slice(&fs::read(res.path.join("result.json")).unwrap()).unwrap();
    let msgs = data["messages"].as_array().unwrap();
    assert!(
        msgs[0]["photo"]
            .as_str()
            .is_some_and(|p| p.starts_with("photos/"))
    );
    assert!(
        msgs[1]["photo"]
            .as_str()
            .is_some_and(|p| p.contains("File unavailable"))
    );
    assert!(
        msgs[2]["photo"]
            .as_str()
            .is_some_and(|p| p.contains("exceeds"))
    );
    #[cfg(unix)]
    {
        assert!(
            msgs[3]["photo"]
                .as_str()
                .is_some_and(|p| p.contains("File unavailable"))
        );
        assert!(
            msgs[4]["photo"]
                .as_str()
                .is_some_and(|p| p.contains("File unavailable"))
        );
    }
}
