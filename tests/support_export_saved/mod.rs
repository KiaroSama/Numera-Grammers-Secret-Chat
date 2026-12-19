use numera_grammers_secret_chat::export::{
    self, ExportWriter, Format, Result, Settings,
    model::User,
    model_dialogs::{DialogInfo, DialogsInfo},
    model_message::MessagesSlice,
    saved::{SavedExportOptions, export_saved_chat, export_saved_records},
    settings::Environment,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

use super::support;

pub(super) const BASE: i64 = 1_700_000_000;
pub(super) fn users() -> (User, User) {
    (
        User {
            id: 1,
            is_self: true,
            first_name: "Me".into(),
            ..Default::default()
        },
        User {
            id: 100,
            first_name: "Peer".into(),
            access_hash: Some(7),
            ..Default::default()
        },
    )
}
pub(super) fn message(id: i64, date: i64) -> Value {
    json!({"v":1,"type":"message","id":id,"date":date,"out":false,"text":"","entities":[],"media":null})
}
pub(super) fn options(path: &Path) -> Settings {
    Settings {
        path: path.into(),
        time_zone: Some("UTC".into()),
        ..Default::default()
    }
}
#[derive(Default)]
pub(super) struct Recorder {
    pub(super) calls: Vec<&'static str>,
    pub(super) slices: Vec<MessagesSlice>,
    pub(super) settings: Settings,
    pub(super) dialog: DialogInfo,
}
impl ExportWriter for Recorder {
    fn format(&self) -> Format {
        Format::Html
    }
    fn start(&mut self, s: &Settings, _: &Environment) -> Result<()> {
        self.calls.push("start");
        self.settings = s.clone();
        Ok(())
    }
    fn write_dialogs_start(&mut self, _: &DialogsInfo) -> Result<()> {
        self.calls.push("dialogs_start");
        Ok(())
    }
    fn write_dialog_start(&mut self, d: &DialogInfo) -> Result<()> {
        self.calls.push("dialog_start");
        self.dialog = d.clone();
        Ok(())
    }
    fn write_dialog_slice(&mut self, s: &MessagesSlice) -> Result<()> {
        self.calls.push("slice");
        self.slices.push(s.clone());
        Ok(())
    }
    fn write_dialog_end(&mut self) -> Result<()> {
        self.calls.push("dialog_end");
        Ok(())
    }
    fn write_dialogs_end(&mut self) -> Result<()> {
        self.calls.push("dialogs_end");
        Ok(())
    }
    fn finish(&mut self) -> Result<()> {
        self.calls.push("finish");
        Ok(())
    }
    fn main_file_path(&self) -> PathBuf {
        self.settings.path.clone()
    }
}
pub(super) fn photo_row(id: i64, date: i64, source: Option<&Path>, size: u64) -> Value {
    let mut row = message(id, date);
    row["media"] = json!({"_":"decryptedMessageMediaPhoto","w":1,"h":1,"size":size});
    if let Some(p) = source {
        row["file"] = json!(p);
    }
    row
}
pub(super) fn fixture(d: &Path) -> (Vec<Value>, PathBuf, Vec<u8>) {
    let source = d.join("saved source/7/messages.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    let mut a = message(99, BASE);
    a["out"] = json!(true);
    a["text"] = json!("hello فارسی");
    let mut b = message(100, BASE + 100);
    b["text"] = json!("reply");
    b["reply_to"] = json!(99);
    let records = vec![a, b];
    let bytes = records
        .iter()
        .map(|r| format!("{r}\n"))
        .collect::<String>()
        .into_bytes();
    fs::write(&source, &bytes).unwrap();
    (records, source, bytes)
}
pub(super) fn manager(source: &Path) -> support::Manager {
    let (a, _, _) = support::managers();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        a.start_auto_save_secret_chats(source.parent().unwrap().parent().unwrap())
            .await
            .unwrap();
        a.stop_auto_save_secret_chats().await.unwrap();
    });
    assert!(a.list().unwrap().is_empty());
    a
}
pub(super) fn offline(format: Format) {
    let d = tempfile::tempdir().unwrap();
    let (_, source, before) = fixture(d.path());
    let (own, peer) = users();
    let mut s = options(Path::new("unused"));
    s.format = format;
    let manager = manager(&source);
    let r = manager
        .export_saved_messages(7, &d.path().join("export destination"), &own, &peer, &s)
        .unwrap();
    assert!(manager.list().unwrap().is_empty());
    assert_eq!((r.messages, r.files, r.takeout), (2, 0, false));
    if matches!(format, Format::Json | Format::Both) {
        let v: Value =
            serde_json::from_slice(&fs::read(r.path.join("result.json")).unwrap()).unwrap();
        assert_eq!(v["messages"][0]["id"], 1);
        assert_eq!(v["messages"][1]["id"], 2);
        assert_eq!(v["messages"][0]["text"], "hello فارسی");
        assert_eq!(v["messages"][1]["reply_to_message_id"], 1);
    }
    if matches!(format, Format::Html | Format::Both) {
        let page = fs::read_to_string(r.path.join("messages.html")).unwrap();
        assert!(page.contains("hello فارسی") && page.contains("message2"));
        assert!(r.path.join("css/style.css").is_file() && r.path.join("js/script.js").is_file());
    }
    assert_eq!(fs::read(source).unwrap(), before);
}
pub(super) fn invalid(value: Value) {
    let d = tempfile::tempdir().unwrap();
    let (_, source, before) = fixture(d.path());
    assert!(SavedExportOptions::try_from(&value).is_err());
    assert!(!d.path().join("invalid").exists());
    assert_eq!(fs::read(source).unwrap(), before);
}
pub(super) fn check_path_normalization() {
    let canonical_directory = tempfile::tempdir().unwrap();
    let canonical_root = fs::canonicalize(canonical_directory.path()).unwrap();
    for path in [
        canonical_root.clone(),
        canonical_root.join("missing").join("output"),
    ] {
        let resolved = export::saved::resolve_path(&path).unwrap();
        assert_eq!(export::saved::resolve_path(&resolved).unwrap(), resolved);
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Path, PathBuf, Prefix};
        // canonicalize returns a verbatim path on Windows. Its drive prefix is
        // not a complete root until the following RootDir has been appended.
        let mut components = canonical_root.components();
        let prefix = components.next().unwrap();
        assert!(
            matches!(prefix, Component::Prefix(p) if matches!(p.kind(), Prefix::VerbatimDisk(_)))
        );
        let root = components.next().unwrap();
        assert_eq!(root, Component::RootDir);
        let mut drive_root = PathBuf::from(prefix.as_os_str());
        assert_eq!(drive_root.components().nth(1), None);
        assert!(export::saved::resolve_path(&drive_root).is_err());
        drive_root.push(root.as_os_str());
        assert!(drive_root.is_absolute());
        assert_eq!(drive_root.components().nth(1), Some(Component::RootDir));
        assert_eq!(
            export::saved::resolve_path(&drive_root).unwrap(),
            drive_root
        );
        // Exercise the real Windows component parser without contacting a UNC
        // server: both kinds have a separate prefix and root separator.
        for unc in [
            r"\\fixture-server\fixture-share\",
            r"\\?\UNC\fixture-server\fixture-share\",
        ] {
            let mut components = Path::new(unc).components();
            let prefix = components.next().unwrap();
            assert!(
                matches!(prefix, Component::Prefix(p) if matches!(p.kind(), Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _)))
            );
            assert!(!prefix.as_os_str().to_string_lossy().ends_with('\\'));
            assert_eq!(components.next(), Some(Component::RootDir));
            assert_eq!(components.next(), None);
        }
    }
}

pub(super) fn missing_attachments_stay_unavailable() {
    let mut fabricated = Vec::new();
    for direct_writer in [false, true] {
        let source_kinds: &[u8] = if cfg!(unix) { &[0, 1, 2] } else { &[0] };
        for &source_kind in source_kinds {
            let empty = tempfile::tempdir().unwrap();
            let destination = empty.path().join("out");
            if source_kind != 2 {
                fs::create_dir(&destination).unwrap();
            }
            let missing = destination.join("result.json");
            let source = if source_kind == 0 {
                missing
            } else {
                #[cfg(unix)]
                {
                    let alias = empty.path().join("source-alias");
                    std::os::unix::fs::symlink(&destination, &alias).unwrap();
                    alias.join("result.json")
                }
                #[cfg(not(unix))]
                {
                    unreachable!("source aliases are exercised on Unix")
                }
            };
            assert!(!source.exists());
            let (owner, other) = users();
            let rows = [photo_row(1, BASE, Some(&source), 1)];
            let mut settings = options(&destination);
            settings.format = Format::Json;
            let result = if direct_writer {
                export_saved_chat(
                    &rows,
                    &settings,
                    &mut export::json_writer::JsonWriter::new(),
                    &owner,
                    &other,
                    &Environment::default(),
                )
            } else {
                export_saved_records(&rows, &destination, &owner, &other, &settings, None)
            }
            .unwrap();
            let output: Value =
                serde_json::from_slice(&fs::read(result.path.join("result.json")).unwrap())
                    .unwrap();
            if result.files != 0
                || output["messages"][0]["photo"] != "(File unavailable, please try again later)"
                || destination.join("photos").exists()
            {
                fabricated.push((direct_writer, source_kind, result.files));
            }
        }
    }
    assert!(
        fabricated.is_empty(),
        "a missing attachment became generated export media (direct writer, source kind, copies): {fabricated:?}"
    );
}
