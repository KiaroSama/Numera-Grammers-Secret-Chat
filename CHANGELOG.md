# Changelog

Every change to the public API gets a line here in the same commit. The consumer pins this
package by commit and reads this file before moving its pin. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/) with the pre-1.0 rule that a minor bump may break.

## 1.2.0 - 2026-12-31

### Breaking Changes
- Removed the deprecated legacy v0.6 compatibility stack (ADR `0011` Phase 2, Option B): `runtime_modes::*`, `storage_backend::*`, `custody::store_core`, `ingress::controller`, `orchestration::custody`, `protocol::retained_text`, and legacy v0.6 `binding_migration` functions. Use canonical `manager::*`, `storage::*`, `custody::{CustodyStorage, TransientStorage, ProtectedFileStorage}`, `ingress::{DurableIngress, EncryptedIngressStorage}`, and `binding_migration::{migrate_v1_enc_store_to_v2, migrate_v1_json_store_to_v2}`.

### Fixed
- Resolved all 4 open CodeQL alerts (`#16`–`#19`) in `src/crypto.rs` (`derive_keys` via `std::array::from_fn`) and `src/files.rs` tests (`FileKey::generate()` plus decryption assertions).
- Core, protocol, ingress, and security fixes: preserved read/typing updates in `sweep_nonsecret_and_prune`, rejected `Service` frames carrying files and negative `NotifyLayer` values, retained `previous_key` while unacknowledged outbox frames reference its fingerprint, added `original_output_hash` and active-batch fencing on ingress compaction, locked protocol state across paused-chat ingress retirement, bounded recursive `InitConnection` peeling, fixed `storage_file::atomic_write_temp` parent fsync and error-kind preservation, normalized `g_a_or_b` leading zero bytes, rejected all-zero keys, replaced `serde(flatten)` with `zeroize_json` RAII cleanup in `migrate_json_v1_to_v2`, released `.lock` on failed `resume_storage`, prevented `Resend` re-insertion of acknowledged outbox rows, rejected non-canonical `skip_tl_bytes` lengths, zeroized `pending_frames` and secret message bodies on drop, redacted `Debug` on `SavedSecretMessage`, used constant-time fingerprint checks, and acquired upload part semaphores inside the retry closure.
- Media, export, autosave, and vendored fixes: bounded `GrammersExportClient::download_chunks` reorder buffer with semaphore + `tokio::select!`, single-shot `copy_auth_to_dc` per non-home DC, directional upload/download stall tracking with per-transfer waiter counts, atomic `ProgressTracker` mutex state, shared `commit_and_transmit_media` enforcing headroom and payload reservation across batch helpers, `SavedDownloads` queue cap (`256`), 3-byte JPEG thumbnail magic, MPEG-2/2.5 Layer 2 coefficient (`144`), layer `< 45` `Video` downgrade and caption validation, unified Windows reserved-name checks (`CONIN$`, `CONOUT$`, superscripts) and dangling-symlink checks, RAII temp cleanup in `publish_media_with`, hardened `ArchiveWorker::publish` fallback and `EncryptedRecords::append`, lowercase MIME normalization, Ogg tail-lacing bounds, ID3v2.2 `PIC` `-->` rejection, `MAX_DURATION_SECONDS` cap on MP4, JSON injection fix on `user_id`, `scale_legacy` memory cap, native `qt_icc::convert_to_srgb` routing, `OutputFile::close` error propagation, and vendored `grammers` fixes (`CdnRedirect`, `skip_chunks`, `file_name`, `select!` fail-fast, negative offset guard, SQLite sidecar `OsString::push` + propagated `chmod`).
- CLI, CI, signing, and dependency fixes: idempotent GitHub Release creation on tag publish, `coverage_v110` feature gating and `headless` test compilation check, `matrix-evidence --check-manifest-sync` `- should panic` normalization and duplicate detection, single-LF `jq -ej` PEM emission with `openssl` DER SHA-256 verification, LF-only Windows `SHA256SUMS`, stdin/stdout `rustfmt` in `generate-schema --check`, `create_dir_all` in `bin/common/atomic.rs`, order-independent CLI flags with duplicate rejection and required `RECORDS`, 3-attempt Windows `signtool` retry + `publish` secret guards, red coverage badge publishing on `main` failure, isolated `rust_manager_restart_cwd` test binary, `serde_json 1.0.158`, `syn 3.0.14`, and refreshed workflow SHA pins (`codeql-action` `536ab0cf`, `rust-toolchain` `d915a31d`).

## 1.1.0 - 2026-12-30

### Added
- Rich media send options across `SecretChatManager` and `StrongSecretChatManager`: extended `SendFileOptions` (`ttl`, `entities`, `silent`, `no_webpage`) and `SendMessageOptions` (`no_webpage`), plus `InlineMediaOptions`, `ForwardFileOptions`, `Venue`, `convert_caption_entities`, and `*_with_options` helpers.
- Read receipts and typing indicators: `Transport::read_encrypted_history` and `set_encrypted_typing` (wired in `GrammersTransport`), `Event::{MessagesRead, PeerTyping}` forwarding across both managers, and `read_history_up_to` / `set_encrypted_typing`.
- Pure-Rust `auto-thumbs` Cargo feature (`dep:image` only, no C `mozjpeg`) split out of `desktop-export`, plus `ThumbnailProvider` / `GeneratedThumbnail` (`Options::thumbnail_provider`) for caller-supplied thumbnail generation in headless builds.
- Per-item settled batch APIs (`send_files_batch_settled`, `save_files_concurrent_settled`) on both managers and opt-in `media::scope_transfer_progress` transfer progress observers (`TransferDirection`, `TransferProgress`, `ProgressObserver`).
- Durable ingress `v2` base64 encoding (`"b64:"`-prefixed with `v1` hex read fallback), ledger compaction and diagnostics (`IngressDiagnostics`, `ledger_diagnostics`, `compact_applied_batches`, `retire_paused_chat_ingress_atomic`), and `StrongSecretChatManager::{ingress_diagnostics, retire_paused_chat_ingress}` (ADR `0010`).
- Pure-Rust M4A (`moov/udta/meta/ilst` `©nam`/`©ART`/`covr` + `mvhd` duration) and multi-page Ogg Opus/Vorbis metadata and pre-decode-capped `METADATA_BLOCK_PICTURE` cover-art sniffing in `src/media/audio_containers.rs`.
- `matrix-evidence --check-manifest-sync` CLI check and unified CLI diagnostics.
- ADRs `0011` (single canonical manager stack) and `0012` (distribution and crates.io strategy), plus `## Upgrading to v1.1.0` migration table in `docs/integration-boundaries.md`.

### Changed
- Performance: pipelined downloads, bypassed unguarded ingress work, hoisted AES-IGE IVs, reused `CipherReader` buffers, and specialized `qt_scale` (documented in `docs/benchmarks/transfer-throughput.md`).
- Deprecated legacy `runtime_modes::*` and `storage_backend::*` public types/traits in favor of `manager::*` (scheduled for removal in `v2.0.0`).
- Deduplicated shared helpers (`schema_tl`, `dh::fixed_power`, `ogg::looks_like_voice`, `storage_file::atomic_write_temp`), lifted all 21 `#[allow(dead_code, clippy::all)]` attributes from `src/ported/mod.rs`, split large modules under the 800-line ceiling, and synced architecture docs and ADRs.
- Tightened `cargo-deny` policy, hardened secret scanner and signing scripts, aligned the CI coverage gate to `> 85%`, and added a zero-`mozjpeg` `auto-thumbs` CI check.

### Fixed
- Fixed correctness, media, export, zeroization, and vendored hardening issues identified during the full repository audit, including unambiguous `b64:` vs hex `SecretRecord` decoding and detached `DurableIngress` inspection/compaction checks.

### Tests
- Added coverage for media send options, read/typing events, `auto-thumbs` / `ThumbnailProvider`, settled batches, transfer progress observers, v2 ingress compaction, M4A/Opus/Vorbis metadata sniffing, and matrix manifest sync; registered `2,471` expected Rust cases in `migration/current-rust-cases.json`.

## 1.0.3 - 2026-12-30

### Fixed
- Prevent `send_files_batch` false `stall_window` aborts on slow or shared MTProto links (`V103-01`): `TransferLimiters` now tracks a shared atomic `activity` counter incremented by `note_transfer_progress()`, production `WorkKind::File` stall windows (`operation_seconds >= 5.0`) scale up to `min(operation_seconds * 4.0, 60.0)` while preserving short test policies unchanged, and stall timeouts emit a cold zero-secret `tracing::warn!(reason = "stall_window", elapsed_ms, stall_window_ms, ...)`.
- Auto-populate omitted or zero `MediaKind::Audio` metadata and embedded album cover art in both `send_file` and `send_files_batch` (`V103-02`): added pure-Rust bounded `src/media/audio.rs` (`AudioMetadata`, `sniff_audio_metadata`, `sniff_audio_metadata_reader`) supporting ID3v2.2/2.3/2.4 (`TIT2`/`TT2`, `TPE1`/`TP1`, `TLEN`/`TLE`, `APIC`/`PIC`), MP3 Xing/Info/VBRI/CBR duration, FLAC (`STREAMINFO`, `VORBIS_COMMENT`, `PICTURE`), and MP4/M4A duration fallback. Under `desktop-export`, `src/media/thumb.rs::auto_media_thumbnail` encodes embedded cover art as Android-safe JPEG thumbnails (`<= 320px`, `<= 20,000 B`) via shared `encode_jpeg_thumbnail`.

### Tests
- Added unit and integration coverage for shared limiter activity, `file_stall_window` scaling, ID3v2.3/v2.4/FLAC audio sniffing, and end-to-end `send_file(MediaKind::Audio)` metadata/thumbnail auto-population; registered all 6 new tests in `migration/current-rust-cases.json` (`2427` expected).

## 1.0.2 - 2026-12-29

### Fixed

- Propagate `ACTIVE_CONFIG`, `ACTIVE_PROGRESS`, and `ACTIVE_LIMITERS` into every spawned `JoinSet` upload and download worker (`src/media/config.rs::TransferScope`, `src/media/upload.rs`, `src/media/download.rs`). Previously, workers did not inherit `tokio::task_local!` state, so multi-part transfers over `512 KiB` stopped reporting progress to the `15s` stall window and failed with `Error::Transport` while bypassing global RPC semaphores (`V102-01`).
- Rate-limit `DurableIngress ledger shape`, `DurableIngress deferred or retired encrypted message row`, and `Committed ingress replay awaits recovery` `WARN` logs to at most once every 60 seconds (or on `>= 256 KiB` ledger growth) via `src/ingress/rate_limit.rs`, moving suppressed repeats to `debug` (`V102-02`).

### Changed

- Pipeline multi-part uploads with a bounded read-ahead producer (`mpsc::channel(workers.max(2))`) that reads, AES-IGE encrypts, and hashes parts ahead of network RPCs; workers acquire global upload permits strictly around `SaveFilePart` / `SaveBigFilePart` calls instead of holding them during local I/O.
- Batch all contiguous ready download chunks inside `download_file_guarded` so one `blocking::spawn` turn decrypts and writes them together before releasing semaphore permits.
- Document official Telegram Android's `TL_message_secret` 32-bit `from_id.user_id` truncation (`Unknown artist` on user IDs above `2,147,483,647`) and camera-baked round-video corner watermarks in `docs/integration-boundaries.md`.
- Merge Dependabot PR `#68` (`taiki-e/install-action` `2.91.6 -> 2.91.9`) and apply compatible lockfile updates (`data-encoding`, `pxfm`, `syn`, `thiserror`, `thiserror-impl`) while keeping `tracing-core` pinned at `0.1.36`.

## 1.0.1 - 2026-12-28

### Added

- Pure-Rust bounded ISOBMFF MP4 box sniffing (`src/media/mp4.rs`: `Mp4Metadata`, `sniff_mp4_metadata`, `sniff_mp4_metadata_reader`) walking up to 64 top-level boxes, skipping `mdat` via seek, reading `moov` up to `4 MiB`, and extracting `mvhd` v0/v1 duration and `tkhd` v0/v1 16.16 dimensions automatically for `Video`, `VideoNote`, and `Animation` in both `send_file` and `send_files_batch`.
- Shared per-manager `TransferLimiters` upload/download semaphores (`src/media/config.rs`) capping total concurrent in-flight part RPCs across overlapping single-file and batch transfers at `upload_workers` / `download_workers`.
- Cold zero-secret `tracing::warn!` failure diagnostics in `src/media/retry.rs` logging only error reason, RPC code/name, retry count, and flood-wait count when a part transfer exhausts retries, receives `Ok(false)` past limit, or fails fatally.
- Tail-granule scanning (`64 KiB` seek from EOF) in `src/ogg.rs::sniff_voice_metadata_reader` for Ogg Opus voice notes larger than `8 MiB`.

### Changed

- Optimize `src/crypto.rs::encrypt_frame` and `decrypt_frame` to single-allocation in-place framing (keeping `pad_payload` public, preserving constant-time checks and zeroization).
- Treat `Some(0)` as missing when auto-sniffing `VoiceNote` duration, `Photo` dimensions, and MP4 `duration`/`width`/`height` in `send_file` and `send_files_batch`.
- Raise `src/ingress/test_fixture.rs` capture timeout from `1s` to `5s` to stabilize cold debug CI runs.
- Implement `core::str::FromStr` alongside `TryFrom<&str>` for `export::Format` (zero breaking change; satisfies Rust `1.101.0` Clippy `try_from_instead_of_from_str`).
- Bump pinned toolchain to Rust `1.101.0` (MSRV `1.95` kept) and update `tokio` to `1.55.1` plus compatible patch/minor lockfile updates (`flate2 1.2.0`, `proc-macro2 1.0.113`, `syn 3.0.11`), keeping `tracing-core` pinned at `0.1.36` so `once_cell/std` stays active on Windows MSVC.

## 1.0.0 - 2026-12-27

### Added

- `TransferConfig` (`upload_workers: 8`, `download_workers: 8`, `max_concurrent_transfers: 4`, `part_retries: 3`, `max_flood_wait_seconds: 30`) with safe clamping via `sanitized()` and task-local `note_transfer_progress()` for custom transports.
- `BatchFileItem`, `transfer_config()`, `set_transfer_config()`, `send_files_batch()` (validates upfront, overlaps uploads outside the outbound lock, commits in strict `0..N` order, falls back sequentially in `StoreMode::Protected`), and `save_files_concurrent()` (semaphore-bounded backpressure returning paths in exact input order) on both `SecretChatManager` and `StrongSecretChatManager`.
- `src/media/retry.rs` with `FLOOD_WAIT`/`FLOOD_PREMIUM_WAIT` guarded sleep slices (`<= 250 ms` checking auth/binding guards), bounded backoff retries for transient RPCs (`>= 500`, `TIMEOUT`, `RPC_CALL_FAIL`, `Dropped`, `Io`), and retries on `Ok(false)` part replies.
- Single-pass `files::StreamingDecryptSaver` decrypting ordered incoming chunks straight into one atomic staging file (auto-removed on drop/failure) and zeroizing trailing padding.
- Sliding-window concurrent downloads (`src/media/download.rs`) with `OwnedSemaphorePermit` backpressure capping in-flight plus reorder memory at `download_workers * 512 KiB`, plus concurrent `upload_encrypted_bytes`/`download_encrypted_bytes` on `GrammersTransport`.
- Integration suite `tests/concurrent_transfers_v100.rs` and benchmark note `docs/benchmarks/transfer-throughput.md`.

### Changed

- Upgrade `src/media/upload.rs` to keep part `0` sequential first (preserving initial binding failure aborts) and dispatch up to `upload_workers` concurrent workers with per-part retry and sequential MD5 under `parts.lock()`.
- Increase `CipherReader::refill` chunks from `64 KiB` to `512 KiB` (8x fewer blocking spawns) and `files::{encrypt_file, decrypt_file}` buffers from `64 KiB` to `256 KiB` (4x fewer syscalls). `fast-anything` measured `encrypt_decrypt_and_stream_roundtrip` improving from `0.9478434 s` (`my58ju6r-3dc0d7b0e1`) to `0.2832441 s` (`my59byct-64753d54da`, **3.35x faster**).
- Replace static capped `WorkKind::File` timeout in `src/manager/runtime.rs` with a stall-aware progress deadline (boxing `WorkKind::File` and `cancellable` futures to avoid debug stack overflow).
- Update `Cargo.toml` dependencies (`getrandom 0.4.4`, `jiff 1.1.1`, `tokio 1.55.0`) and compatible Rust 1.95 lockfile entries while keeping `grammers` pinned at `24326e69` (Layer 237).

### Fixed

- `save_file` now uses `WorkKind::File` stall-aware progress timeouts instead of flat `WorkKind::Persistence`.
- `save_message_file` delegates directly to `save_file` without double-consuming a `WorkPermit` (succeeds with `policy.tasks == 1`).
- Non-`Protected` disk-streamed `FileSource::Path` uploads now reserve `size.min(8 MiB)` instead of `size * 4`, avoiding false `Error::Capacity` on large or concurrent uploads while keeping `StoreMode::Protected` fail-closed.

## 0.9.11 - 2026-12-26

### Added

- `files::decrypt_in_place` to decrypt a padded AES-256-IGE ciphertext buffer in place, zeroize trailing padding bytes, and truncate to the exact plaintext length.
- `grouped_id: Option<i64>` on both `MessageReceived` and `SendFileOptions`, wired end-to-end through `DecryptedMessage.grouped_id` for secret-chat albums.
- Zero-upload inline media senders on `SecretChatManager` and `StrongSecretChatManager`: `send_geo_point`, `send_venue`, and `send_contact`, backed by shared `send_inline_media` validation (`Error::MediaField`).
- Pure-Rust Ogg Opus metadata extraction (`ogg::sniff_voice_metadata` and `ogg::sniff_voice_metadata_reader`) that computes playback duration (48 kHz minus `pre_skip`) and a 100-bin 5-bit packed Telegram waveform (`63` bytes), auto-filled on `MediaKind::VoiceNote` when omitted without overwriting caller-supplied values.
- Best-effort `desktop-export` photo thumbnail helper (`src/media/thumb.rs`) emitting Official Telegram Android-safe JPEG thumbnails (`<= 90px`, `<= 6000 B`) and missing photo dimensions when omitted.

### Changed

- Run 4 concurrent upload workers in `src/media/upload.rs` for all multi-part uploads (`total > 1`, not only files over 10 MiB), keeping sequential ciphertext MD5 updates inside `parts.lock()` before each RPC.
- Use `files::decrypt_in_place` inside `src/media/transfer.rs::download_bytes_guarded` to eliminate the second full-file `plaintext` allocation and chunk copy (50% lower peak RAM on in-memory downloads; `fast_scan` baseline `my4qqj0q-5b76b818c2` 0.764 s, in-place `my4r3721-9f141974d7` 0.828 s in debug).
- Scale `WorkKind::File` operation timeout in `src/manager/runtime.rs` when `timeout_bytes > 1 MiB` (`(op + bytes / 256 KiB).min(op * 10.0)`), keeping `<= 1 MiB` exact.
- Update dev-dependency `proc-macro2` from `1.0.108` to `1.0.112`.

### Fixed

- Return `Error::Transport` without pausing the chat when a pre-commit `WorkKind::File` upload or download times out outside `StoreMode::Protected` before a sequence number is reserved (`pending` is empty). Post-commit timeouts keep `PendingCause::Deadline`.

## 0.9.10 - 2026-12-26

### Added

- `media::sniff_image_dimensions` (`src/media/dimensions.rs`) to read PNG (`IHDR`), JPEG (`SOF0`–`SOF2`), and WebP (`VP8 `/`VP8L`/`VP8X`) dimensions from the 64 KiB peeked header without decoding pixels.
- Cloud-hosted sticker and document helpers on `SecretChatManager` and `StrongSecretChatManager`: `send_external_document` (zero upload), `receive_external_document` (bounded RAM download, no temp files), and `save_external_document` (atomic write, refused in `StoreMode::Protected`), backed by `media::validate_external_document`, `media::download_external_document_guarded`, and defaulted `Transport::download_external_document`.

### Changed

- Emit native `DecryptedMessageMedia::Photo` (or `PhotoLegacy32798a8c` below layer 45 without a caption) when sending `MediaKind::Photo`, sniffing dimensions automatically when omitted.
- Align secret-chat document attributes with TDLib: omit `DocumentAttribute::Filename` on `Video`, `VideoNote`, `VoiceNote`, and `Sticker`; allow `duration` on `MediaKind::Animation` and emit `DocumentAttribute::Video` when `duration > 0` or MIME type is `video/mp4`.
- Split `src/manager/media.rs` into `src/manager/media/mod.rs` and `src/manager/media/external.rs` to stay well under the 800-line ceiling.
- Reuse zeroized 64 KiB buffers in `files::encrypt_file` and `files::decrypt_file`, and encrypt whole blocks in-place inside `CipherReader::refill` (`src/media/stream.rs`), zeroizing plaintext tail slices before truncation. Measured 2.24x speedup (`0.550s -> 0.245s`) on the 8 MiB + 7 B round-trip workload.
- Update dev-dependency `proc-macro2` from `1.0.107` to `1.0.108`.

### Fixed

- Return `Error::Capacity` instead of `Error::Paused` when a downloaded file's declared size exceeds the caller's `maximum` bound in `receive_file` / `save_file`.

## 0.9.9 - 2026-12-24

### Added

- Incoming TL compatibility constructors in `schema/end-to-end.tl` for official Layer 151+ Telegram clients inside `PhotoSize`, `MaskCoords`, `InputStickerSet`, `DocumentAttribute`, and `MessageEntity` (verified against Telegram Android `TLRPC.java`, TDLib `secret_api.tl`, and pinned `grammers` Layer 237 `api.tl`). Existing Layer 144 primary Rust type names and `MAX_LAYER = 144` negotiation remain unchanged.
- `wire::validate_with_diagnostic` and `wire::WireDiagnostic`, returning only the TL family name and optional 4-byte constructor ID (never payload or key bytes).
- `PauseReason::Protocol` (`"protocol"` in JSON) for protocol-triggered non-resumable pauses in `CustodyStorage::mark_nonresumable`.
- Advisory `.github/workflows/workflow-lint.yml` running `actionlint` and `zizmor`.

### Changed

- Log non-secret `family` and hex `constructor_id` on `Error::InnerMessageRejected` in `framing::unwrap`, log `chat_id` and static close reason before `close_failed_protocol` in `SecretChatManager::receive`, and emit a specific `"inner message constructor or TL layout was rejected"` reason.
- Recognize `DocumentAttribute::StickerMasked` and `DocumentAttribute::VideoModern` (`round_message`) when enforcing media caption rules in `media::reference::forwarded_media`.
- Split `src/ingress/tests.rs` into `src/ingress/tests/mod.rs` and `src/ingress/tests/frontier.rs` to stay well under the 800-line ceiling while preserving every test identity.
- Update dependencies: `tokio 1.54.2 -> 1.55.0` and `libc 0.2.191 -> 0.2.192` (PR #66), `thiserror 2.0.21 -> 2.0.24`, and `syn 2 -> 3.0.10`.
- Switch README Badge #1 (`CI`) and `coverage-badge.json` to semantic green/red status colors, and refresh `docs/architecture.md` and `docs/protocol-reference.md`.

## 0.9.8 - 2026-12-24

### Fixed

- Retain and process live `UpdateNewEncryptedMessage` updates inside stale-`seq` `Updates` containers in `MessageBoxes::process_updates_inner` while keeping cloud updates skipped and leaving `self.seq`/`self.date` unchanged.
- Emit live `UpdateNewEncryptedMessage` updates carrying positive `qts <= entry.pts` tagged with the held monotonic `MessageBox::Secondary { qts: entry.pts }` frontier (refreshing `entry.deadline`), so downstream secret-chat sequence validation deduplicates true replays without silently dropping live encrypted messages or rewinding `qts`. Negative `qts` continues to fail closed.
- Extend the `#[cold] #[inline(never)]` `DurableIngress` unmaterialized live encrypted message warning with non-secret integer counters (`incoming_qts`, `before_seq`, `incoming_seq_start`, `incoming_seq`).

## 0.9.2 - 2026-12-21

### Fixed

- Handle non-fatal per-channel `updates.getChannelDifference` RPC errors (`PERSISTENT_TIMESTAMP_EMPTY`, `PERSISTENT_TIMESTAMP_INVALID`, `CHANNEL_INVALID`, and `CHANNEL_PUBLIC_GROUP_NA`) in `UpdatesReceiver::next` by dropping the stale or inaccessible channel cursor via `PrematureEndReason::Banned` instead of aborting the entire account update stream or spinning in a retry loop. Logs record only the static RPC error name.
- Document and test that account-wide `updates.getDifference` remains fail-closed on `PERSISTENT_TIMESTAMP_EMPTY` / `PERSISTENT_TIMESTAMP_INVALID` under `DurableIngress`, preserving the checkpoint and canceling the in-flight permit cleanly so encrypted updates cannot be silently lost.

## 0.9.1 - 2026-12-20

### Fixed

- Preserve monotonic `qts` across `updates.difference` and `updates.differenceSlice` in `MessageBoxes::apply_difference_type` whenever `state.qts >= 0` (matching TDLib `PtsManager` and Telegram Desktop `Updates::setState`), including when `new_encrypted_messages` or `Key::Secondary` updates are present. Emitted `MessageBox::Secondary` states now match the monotonic `effective_qts` frontier.
- Explicitly fail closed in `DurableIngressHook::guard_result` when `updates.difference` or `updates.differenceSlice` carries any negative state counter (`pts`, `qts`, `date`, or `seq < 0`).
- Emit non-secret numeric sequence counters in `DurableIngress` logs when monotonic `qts` preservation activates or when `Ledger::capture` rejects `sequence_qts` or `sequence_pts`.

## 0.9.0 - 2026-12-19

### Changed

- Rebrand repository, Cargo package (`numera-grammers-secret-chat`), Rust library (`numera_grammers_secret_chat`), maintenance binary (`Numera-Grammers-Secret-Chat`), scanner crate (`numera-secret-scan`), and environment overrides (`NUMERA_LOG_DIR`, `NUMERA_PINNED_RUST`, `NUMERA_COMPILE_TARGET`) to **Numera Grammers Secret Chat** (`https://github.com/KiaroSama/Numera-Grammers-Secret-Chat`).
- Embed the approved project logo into tracked brand assets (`assets/logo.png`, `assets/logo.svg`, multi-size `assets/logo.ico`), the Windows executable icon resources (`RT_ICON`/`RT_GROUP_ICON`) via a pure-Rust Win32 `.res` compiler in `build.rs`, and `src/bin/cli/mod.rs`.
- Decouple documentation, templates, and release contracts from any external MCP server repository so the crate and CLI operate strictly standalone with any caller-owned `grammers` client.
- Package the single maintenance executable under `bin/Numera-Grammers-Secret-Chat(.exe)` with `assets/logo.png`, verify embedded logo resources before signing, and add Windows Authenticode (`signtool.exe`, SHA-256 + RFC 3161 timestamp) plus one-byte tamper rejection checks in the protected `numera-signing` release workflow.

### Security

- Merge Dependabot lockfile updates (`tracing 0.1.45`, `tracing-attributes 0.1.32`, `tracing-subscriber 0.3.24`).

## 0.8.5 - 2026-12-18

### Added

- Expose `DurableIngress::is_failed(&self) -> bool` so consumers can detect terminal ingress refusal and isolate secret-chat state without disrupting ordinary Telegram operations.

### Fixed

- Preserve a held positive `qts` when `updates.getDifference` returns `state.qts == 0` with no `new_encrypted_messages` and no secondary `qts` update in `other_updates` (matching TDLib `PtsManager`). Positive `qts` regressions and `state.qts == 0` with encrypted messages continue to fail closed with `Error::Sequence`.

## 0.8.4 - 2026-12-17

### Added

- Emit static, secret-free `check`, `kind`, `reason`, and `step` tracing diagnostics across `Ledger::capture`, `Ledger::validate`, `Core::persist`, and `DurableIngressHook` when a difference or live ingress receipt is rejected.

## 0.8.3 - 2026-12-17

### Changed

- Upgrade pinned `Lonami/grammers` dependencies and vendored SDK crates to Layer 237 (`24326e69044e08bd66e6eb3175f65903be6d1a10`).

### Fixed

- Allow pristine empty `DurableIngress` checkpoints (`pts == 0`, `qts == 0`, `date == 0`) to complete one initial `updates.getState` bootstrap and seed `begin_durable_difference` cleanly while refusing subsequent `updates.getState` calls and preserving non-secret stage diagnostics on every `IngressRefused` path.
- Fall back gracefully on `updates.channelDifferenceTooLong` dialogs without `pts` and on inner channel-difference gaps instead of panicking inside `DurableWorker`.

## 0.8.2 - 2026-12-16

### Fixed

- Allow monotonic `updates.differenceTooLong` responses under `DurableIngress` to advance cloud `pts` while preserving the held secret-chat `qts` frontier, and keep fencing regressive or negative `pts` values.
- Advance `request.pts` on forward `updates.differenceTooLong` responses in the live-test difference pump while keeping `request.qts` intact.

## 0.8.1 - 2026-12-02

### Fixed

- Preserve `incoming_key_cutover` and `accepted_exchange` when `retire_previous_key_if_settled` runs with no previous key held.
- Track persisted rekey age in a separate `prior_age` duration so ages larger than host uptime survive snapshot restore without resetting to zero.
- Restrict `rekey::should_rekey` to `ChatState::Ready` chats so closed, requested, waiting, suspended, and in-progress rekey chats do not trigger rekeying.
- Escape HTML metacharacters in `PaymentSent` and `PaymentRefunded` currency formatting, and escape `\r`, `\n`, U+2028, and U+2029 in `ShowTextCopied` inline button handlers.
- Bound media-group album geometry layout to at most 12 items instead of running cubic loops that return an empty result.
- Abort the export writer when `account.FinishTakeoutSession` fails after `run()` completes.
- Allow single dots inside `check-test-matrix` leg names while rejecting leading dots, trailing dots, `..`, and path separators.
- Reject non-zero `failed`, `ignored`, `measured`, or `filtered` doctest counts and individual `ignored` doctest lines in `matrix-evidence`.
- Remove a stray `0x08` control byte from `README.md`.

### Security

- Use constant-time comparison for `AuthorizationBinding` and Grammers transport authorization-key tags, and zeroize cached transport authorization tags on drop.
- Scope `export_saved_records` attachments to the configured `source_folder` root, refuse symlinks (file leaves and intermediate directories), and copy through a regular-file, size-bounded staged handle.
- Validate `safe_relative_path` and Unix parent containment before reading rich video thumbnails in `push_rich_video_media`.
- Enforce `Settings::media.size_limit` per downloaded chunk in `LazyFile` (and `MAX_FILE_SIZE` in `GrammersExportClient::download`) even when server metadata reports size `0`.
- Reject path traversal, absolute paths, and symlink components when verifying `prepare-sdk` upstream manifest entries.
- Verify signed Windows release archive signatures against the pinned `docs/signing/publisher.json` public key in `.github/workflows/rust.yml`.

## 0.8.0 - 2026-12-01

### Changed

- Breaking: rename the Cargo package from `kiaro-secret-chat` to `numera-grammers-secret-chat`. Update Rust imports from `kiaro_secret_chat` to `numera_grammers_secret_chat`.
- Replace five standalone maintenance tools with `bin/Numera-Grammers-Secret-Chat.exe` on Windows and `bin/Numera-Grammers-Secret-Chat` on Linux. Enable `tools` to build the CLI and use its `prepare-sdk`, `generate-schema`, `migration-audit`, `check-test-matrix`, and `matrix-evidence` subcommands.
- Make Desktop export dependencies optional (Plan 072). `desktop-export` remains on by default. Setting `default-features = false` removes `mozjpeg`, `image`, and the other export dependencies, so the headless library builds without a C toolchain. The separate `tools` feature enables the CLI dependencies and the `bundle_sdk` step in `build.rs`.
- Accept [ADR 0008](docs/adr/0008-single-canonical-core.md) (Plan 071). Use the canonical Rust core for frame crypto, Diffie-Hellman, rekeying, sequence handling, media, and HTML escaping.

### Removed

- Remove `.github/workflows/live-interop.yml`. Live Telegram testing runs with a consenting caller-owned Telegram client; GitHub CI retains the offline protocol and transport tests.

## 0.7.0 - 2026-11-30

### Added

- Add `storage::EncryptedFileStorage` and `migrate_plaintext_to_encrypted`. Migration preserves settings, requires a new destination, and leaves the plaintext source and any configured plaintext archive unchanged.
- Add `SecretChatManager::new_with_encrypted_autosave` for an archive opened with `AutoSave::open_encrypted`. It protects saved records and download obligations; downloaded attachments remain plaintext. Add `AutoSaveStore::open_bound` for the separate typed store.
- Re-export `protocol::{PersistedProtocolState, PersistedExchangeRole}`. Add `Transport::unregister_chat` with a default no-op, `write_image_thumb_with_budget`, and `export::Settings::image_budget`.
- Add the default-on `desktop-export` Cargo feature and a CI check for the headless library. Optional dependency trimming and tools/binary gating are deferred to v0.8; `CARGO_BIN_EXE_*` integration tests depend on default-built binaries.
- Add UTC maintenance-tool file logs, compile-checked Rust examples, Windows Clippy, warning-free documentation checks, and lockfile auditing.

### Changed

- Use Jiff in place of the direct Chrono dependency, align Base64 and SHA-2, and use the existing MD5 crate for Telegram's legacy media fingerprint. Chrono remains in `Cargo.lock` only as an optional dependency of `serde_with` through the vendored Grammers session crate; no workspace feature activates it.
- Split oversized source and test modules, reuse core Rust helpers, tighten compatibility bridges, and keep `MediaContent` unchanged. Align the gap byte cap with the 16 MiB checkpoint pending-data cap.
- Refresh development and migration instructions, third-party attributions, protocol and storage documentation, and the exact test inventory. Include the locked-dependency documentation follow-up from PR #56.
- Prepare release builds for the existing four 64-bit Windows and Linux targets. Binary branding was deferred because there is no approved project icon.
- [ADR 0008](docs/adr/0008-single-canonical-core.md) defers frame crypto, DH, runtime rekey and sequence adapters, full media convergence, and HTML handler escaping to v0.8.

### Fixed

- Accept negative nonzero chat IDs consistently. Handle malformed service actions without wedging delivery. Clear protected close state and roll back failed bounded registration.
- Count rekey messages under the current key and preserve delivery and gap state during typed replay. Limit updates to the affected chat and release transport and manager caches after a chat is forgotten.
- Accept authenticated TDLib receive padding above 1024 bytes while keeping minimum padding and frame limits. Preserve no-clobber media publication where hard links are unavailable and reject oversized media reservations before the download.
- Bound image decompression, replace JPEG decoder panic paths with errors, and add mutation coverage. Make Windows temp-file checks and async regression waits more reliable.
- Preserve native paths in the maintenance tools, sync schema publication on Unix, and make `prepare-sdk` create missing output parents from the bundled upstream manifest.

### Security

- Use fixed-width Diffie-Hellman exponentiation, cache only verified prime parameters, zeroize additional key and plaintext buffers, and reject all-zero authorization tags and bidirectional filename controls.
- Unix stores reject group- or world-readable files and refuse symlink leaves on protected paths. Bound autosave reads, tie encrypted writes to their owner process, and keep explicit plaintext stores documented separately.
- Generate media keys and IVs before constructing the key record. Keep protocol-mandated hashes documented and test-only AES key material out of literal-key scan results.

## [0.6.1] - 2026-11-28

### Fixed

- Revisit deferred durable ingress after a later batch establishes its chat.
  Strong-mode `accept`, `create`, and `resume_chat` also wake retained input after
  completion, failure, or cancellation. Replay stops when no row progresses,
  preserves paused and uncertain-creation custody, and remains owned by the
  manager for shutdown. Top-level `accept` and `create` now join owned replay on
  completion and can return its error after a successful operation; the original
  operation error takes precedence if both fail.
  See the [readiness recheck](docs/audits/2026-11-28-v060-readiness.md).

## [0.6.0] - 2026-11-28

### Changed (Breaking on 0.x)

- `Chat` adds three public fields: `incoming_key_cutover`, `accepted_exchange`,
  and `gap_key_fingerprints`. They record which rekey key authenticated each
  buffered message across sequence gaps and restarts (PR #54, F01). Update
  complete struct literals and exhaustive patterns. The loader refuses legacy
  two-key snapshots with gaps and no authentication provenance without changing
  the stored file.

### Fixed

- PR #54 (F01 through F09): retain rekey authentication provenance across gaps
  and restarts, preserve `Error::Fingerprint`, and scrub rekey state on closure.
  Validate buffered neighbors' ACKs and layers before sending an immediate
  `Resend`. Allow the terminal sequence count `i32::MAX / 2 + 1`.
- Reject duplicate keys and numeric key aliases in persisted and migrated stores.
  Native `FileStorage` requires an empty, regular lockfile.
- Check account binding on every chunk of native media uploads and both RAM and
  disk downloads. Require staged export downloads to match the declared length
  exactly before publishing them.
- Enforce the cross-platform verification matrix with 2,258 test identities.
  Restore Rust code generation via `generate-schema --output` alongside JSON
  output via `--out`.
- On startup, `StrongSecretChatManager` and `DurableIngress` retire
  stale encrypted message rows for explicitly `Closed` or permanently absent
  chats without failing `start()`, so healthy chats can recover. `Requested` and
  `Waiting` rows stay pending until ready. Paused custody, including pauses that
  cannot resume, and `UpdateEncryption` handling are unchanged.

## [0.5.0] - 2026-11-28

### Added

- Full managed API and `bf0fc26` feature parity restored on top of `v0.4.0` audit hardening:
  - Generated Layer-144 Rust secret-chat TL `types::*`, `enums::*`, `LAYER`, `name_for_id`,
    `deserialize::*`, `wire::{validate, validate_at_depth, constructor_count}`, `build.rs`,
    and `schema_generator`.
  - Full `manager::SecretChatManager<S, T>` and `manager::StrongSecretChatManager` with
    `send_message`, `send_message_with_options` (entities, replies, per-message TTL, silent),
    encrypted media transfer (`send_file`, `forward_file`, `forward_message_file`,
    `receive_file`, `receive_file_with_limit`, `receive_message_file`, `save_file`,
    `save_message_file`), chat actions (`delete_messages`, `flush_history`, `screenshot`,
    `set_typing`, `rekey`, `retry_pending`, `close`, `forget`, `delete_secret_chat`,
    `delete_secret_chat_both_sides`), direct establishment (`create`, `accept`,
    `handle_encryption`, `set_accepting_requests`), custody/pause/inspection (`list`,
    `status`, `read_history`, `settle`, `pause_chat`, `pause_status`, `resume_chat`,
    `check_custody`, `is_suspended`), autosave management, typed `Event`/`MessageReceived`
    callback registries, and proof-gated `grammers_mtsender::DurableIngressHook` wiring.
  - Standalone public modules `actions`, `binding` (upgraded to `v2` `AuthorizationBinding::v2`
    using `Client::authorization_key_tag()`), `chat`, `crypto`, `dh`, `entities`, `error`,
    `files`, `framing`, `ogg`, `rekey`, `sequence`, `storage`, `temporary`, `visualization`,
    and `wire`.
  - Full Telegram Desktop-compatible rich HTML/JSON exporter (`src/export/*`) with embedded
    assets and packed-buffer ICC/JPEG thumbnail scaling reusing `mozjpeg = "=0.10.13"`.
  - Explicit offline migration for historical encrypted `aead/ingress-v1` and plaintext JSON
    stores (`binding_migration::{LegacyAuthorizationBinding, migrate_v1_enc_store_to_v2,
    migrate_v1_json_store_to_v2}`) alongside `v0.4.0` store migrators.
  - Opt-in decoded-image working budget (`export_archive::{DecodedImageBudget,
    export_saved_chat_with_image_budget}`), opt-in bounded async lifecycle subscription
    (`orchestration::{BoundedLifecycleSubscription, BackpressurePolicy}`), and opt-in ignored
    live-interop test harness (`tests/live_interop_harness.rs`).
  - Restored auxiliary maintenance binaries `prepare-sdk`, `matrix-evidence`, and
    `migration-audit` alongside `check-test-matrix` and `generate-schema` in the 4-target
    signed release archives.
- Deterministic property-based state-machine tests (`tests/property_state_machine.rs`)
  covering message reordering, replays, gap filling, PFS rekey cutovers, restart
  checkpoints, and Strong-mode contiguous acknowledgement invariants.
- Versioned typed protocol snapshots (`protocol::typed_state::{TypedPersistedProtocol,
  PersistedGapState, PersistedRekeyExchange, migrate_json_v1_to_v2, decode_v2_json}`)
  making illegal gap and rekey combinations unrepresentable while preserving `v1`
  snapshot round-trip compatibility (`tests/typed_persisted_state.rs`).
- Reproducible whole-file checkpoint benchmark suite (`tests/storage_checkpoint_bench.rs`)
  and sizing guide (`docs/benchmarks/checkpoint-storage.md`) documenting when whole-file
  atomic snapshots suffice versus when append-only or WAL storage is warranted.
- Explicit offline `v1`-to-`v2` binding migration helpers (`binding_migration::{
  BindingOwnershipProof, MigrationSummary, migrate_chat_store_v1_to_v2,
  migrate_custody_store_v1_to_v2, migrate_ingress_store_v1_to_v2}`) with strict
  caller-supplied old/new identity verification (`tests/binding_migration.rs`).
- Caller-owned orchestration helpers (`orchestration::{MediaBudgets, MediaOrchestrator,
  SentEncryptedMedia, AutoSaveSubscription, BoundedCustodySettlement, RichTextEntity,
  ServiceArchiveEvent, RichArchiveRecord, render_rich_html, export_rich_saved_chat}`)
  for bounded encrypted media transfer, per-chat autosave routing, rich entity/service-event
  archive export, and in-memory bounded delivery settlement (`tests/orchestration_parity.rs`).
- Opt-in manual live interoperability workflow (`.github/workflows/live-interop.yml`)
  and three-tier verification guide (`docs/interop-testing.md`) separating offline
  vectors, same-library live pairs, and official-client interoperability.

### Fixed

- Resolve implicit text TTL at sequence reservation after queued transmissions,
  and keep caller-ID retries stable across TTL changes, restart, and key retirement.
  Preserve explicit RAM TTL and legacy digests; see the
  [follow-up audit](docs/audits/2026-11-28-followup.md) for legacy recovery limits.
- Disable inaccessible duplicate events at persistent/transient manager construction,
  while preserving the direct RAM manager's public event stream.
- Keep thumbnail ICC/scaling pixels in packed buffers. A valid 24 MP JPEG now has
  regression coverage through both thumbnail and archive paths in a 512 MiB child.
- Bind `GrammersTransport` to the actual local authorization-key tag, verified user,
  home DC, and generation; accept current-session management hash `0`, and guard
  RPC, multipart, download, and handshake await boundaries against identity changes.
- Refuse oversized `EstablishedChat::encrypt_text` output before consuming a sequence.
- Checkpoint durable manager transitions before RAM publication; retain accepted
  receive batches across save refusal, response failure/cancellation, and restart.
  Strong mode retains results through explicit consumer ACK, with bounded receipts
  and retryable cleanup. Mandatory closure remains terminal in RAM during save failure.
- Propagate memory-store transient marker errors, use authoritative transient TTL,
  and avoid inaccessible duplicate RAM events in durable managers.
- Reject inconsistent restored counters, pending wrappers, replay/key provenance,
  recovery windows, and gap metadata before saving or installing protocol state.
- Refuse duplicate identities and unknown fields in authenticated autosave history
  without changing public message/media Serde behavior or valid writer output.
- Stage complete archives before publication, clean failed output, validate media
  forwarding locations/sizes, and require complete Ogg Opus identification headers.

### Compatibility and documentation

- Authorization binding domain `v2` intentionally differs from the old adapter's
  management-hash identity. Existing adapter-bound stores are not automatically
  rebound. See [integration boundaries](docs/integration-boundaries.md).
- Existing valid checkpoint records remain readable under an unchanged binding;
  absent accepted-batch journals default to empty. Previously accepted malformed
  snapshots now fail closed. Public RAM-manager signatures and event behavior remain.
- Document caller-owned initial handshake futures, explicit autosave recording,
  helper-level media composition, archive export scope, and consumer cursor semantics.
  Correct module links and CI/release claims. The immutable `v0.4.0` tag is unchanged.

## [0.4.0] - 2026-11-27

### Added

- Full initial secret-chat network establishment and caller-owned Layer 234 `grammers_client::Client` transport adapter (`transport::GrammersTransport`, `transport::EstablishmentTransport`, `establishment::SecretChatEstablisher`: `request_chat`, `complete_outgoing_handshake`, `accept_chat`, `discard_chat`, `delete_chat_both_sides`, plus dependency-free 12x12 key visualization PNG renderer `render_key_visualization_png`).
- Full persistent, restartable secret-chat storage and runtime mode managers (`storage_backend::{SecretChatStore, MemoryStorage, FileStorage, ProtectedFileStorage, PersistedChatRecord}`, `runtime_modes::{PersistentSecretChatManager, BoundedSecretChatManager, TransientSecretChatManager, StrongSecretChatManager}`) preserving keys, sequence counters, TTL, PFS rekey state, previous-key cutover intervals, and retained outboxes across process restarts with atomic compare-and-swap checkpoints.
- Contiguous durable ingress cursor (`applied_cursor`, `acknowledge_contiguous`, `list_pending_page`, `IngressOrigin::VerifiedTransport`) and isolated per-chat closed-chat startup replay handling.
- Full encrypted media support for all 8 secret-chat media kinds (`media::{SecretMediaKind, encrypt_media_payload, decrypt_media_payload, encrypt_media_stream, decrypt_media_stream, build_forward_media_descriptor, detect_voice_note, save_media_atomic}`), opt-in encrypted atomic `autosave::AutoSaveStore`, and complete Telegram Desktop-compatible HTML + JSON saved-chat archive export (`export_archive::export_saved_chat`).

### Fixed

- Integrated PR #51 (`12125bb2`, R01-R10): previous-key sequence interval cutover, buffered neighbor acknowledgement and wrapper-layer monotonicity checks, duplicate authenticated wrapper drop before inner TL decode, owner-bound `CustodyStore`, empty-lockfile integrity check, strict serde duplicate/alias rejection, stale-revision check before empty `drain_in_order`, strict schema generator syntax validation, tracked live-secret filename checks in `validate-source.sh`, and Jiff `1.0.3` upgrade (`parse_zoned_datetime`) in vendored `grammers-client` (superseding PR #50).

### Changed

- Renamed repository and all project references to **Numera Grammers Secret Chat** (`KiaroSama/Numera-Grammers-Secret-Chat`).
- Ignored `.cargo/` completely in `.gitignore` (`/.cargo/` and `**/.cargo/`) and split oversized Rust modules below 700 lines.

## [0.3.2] - 2026-11-27

### Fixed

- Preserve encrypted custody across failed updates with exclusive staging files, atomic replacement without deleting the previous destination, file/Unix-directory flushing, cooperative file locks, and stale ingress snapshot refusal.
- Preserve retained custody at capacity, reject volatile records at the disk boundary, validate restored identity/accounting/limits, and authenticate files before cleanup.
- Make ingress acknowledgement failures observable: `drain_in_order` now returns `Result`; add non-consuming polling and explicit durable acknowledgement so consumers can settle work before releasing it.
- Retain original outbound frames and sequence reservations through transport failure or cancellation, serialize sends, preserve authenticated gap batches, and enforce wire/schema/padding boundaries.
- Implement live runtime rekey and service transport handling, with key-transition and outbox capacity checks. This does not add initial network establishment or persisted manager restoration.
- Redact payload-bearing diagnostics and correct the public media vocabulary and key-visualization palette.

### Documentation and API scope

- Replace claims of complete Python-to-Rust parity with an explicit current capability inventory. `PUBLIC_EXPORTS` is descriptive migration metadata, now including availability status and notes; it does not define aliases for missing Rust managers, backends, media types, or events.
- Document current custody/ingress limits, fallible drain migration, service transport requirements, volatile manager state, consumer settlement, and unsupported native media/archive and protected-mode workflows.
- Correct the protocol reference: received MTProto 2.0 padding must be 12 through 1024 bytes; TDLib's larger total encrypted-size buckets do not permit larger padding.
- Preserve the historical migration receipt and Python feature notes as evidence, with explicit qualification that adapter counts and recorded gates are not proof of complete native runtime parity.

## [0.3.1] - 2026-11-27

The migration announcement and Python feature notes below are historical. The current Rust scope and audit corrections are stated above and in [README.md](README.md). In particular, inventory totals do not establish that all baseline APIs or workflows are callable in Rust.

### Changed

- Recorded migration adapter work for the 92-file frozen Python baseline `5b68ef95bacbcc6d520f960899fca58ad447e7ea` through `rust-anything 5.0.1` in `migration/019-rust-anything-receipt.json`. The Rust package removed PyO3/Python runtime dependencies and forbids unsafe code in its own crate. The inventory is not a complete feature-parity proof, and mozjpeg remains a native C dependency.
- Synced vendored `Lonami/grammers` crates under `vendor/grammers/` to upstream commit `11e13a989a754f9cf01a798480a2e20ce9e5b1fd` (Telegram API Layer 234, including TCP `nodelay`) while preserving local credentialed SOCKS5 and durable-ingress patches across 88 verified SHA-256 hashes.
- Added Rust `check-test-matrix` and `generate-schema` maintenance binaries with configured 64-bit Linux/Windows build, signing, and provenance workflows. Actual published assets and successful checks must be verified on their release revision.

### Historical Python feature notes

These notes describe capabilities of the retired Python baseline. They are preserved for historical context and are not current Rust API documentation; several named managers and media/archive APIs below are unavailable in the Rust crate.

- Opt-in strong-ingress contracts: `EncryptedIngressStorage`, `DurableIngress`,
  `IngressLimits`, `IngressBatch` and `StrongSecretChatManager`, plus a checksum-pinned
  client prerequisite builder (replaced in Rust by vendored `grammers`). Public preparation validates a protected baseline
  before connection. The lifecycle/fault matrix and installed-wheel CI passed on
  `f52dd57fa06445875164d45475f29b881a70bdee`; independent source review completed and PR26 merged. The
  optional `strong` extra supplies cryptography 50.0.2. See [status](docs/strong-ingress.md).
- Opt-in `BoundedSecretChatManager` and `CustodyLimits`: isolated pre-effect admission/pause,
  finite durable protocol custody, explicit safe resume, stable consumer relay obligations
  with acknowledgment, and byte-capped RAM media receipt. Refused ingress is not promised
  recoverable; default/transient modes are unchanged. See [contract](docs/bounded-mode.md).
- File-backed `SecretChatManager` automatically enables saved copies beside the state file
  when no preference exists; `auto_save_folder=` supplies a custom initial destination.
  Durable chat/queue recovery continues healthy chats after restart. Explicit OFF and
  previously chosen archive locations persist; the transient opt-in remains payload-free.
- Opt-in `TransientSecretChatManager`, `ProtectedFileStorage` and validated `TransientLimits`:
  ordinary and service payloads remain bounded RAM-only, using the caller's existing client.
  Protected keys/counters survive; stop/reconstruction permanently suspends known chats without
  automatic discard or claimed lossless replay. Includes explicit acceptance control, bounded
  async callbacks and memory-only media receipt. See [limitations](docs/transient-mode.md).
- `export_saved_messages`: offline Desktop-style HTML, JSON or both from retained saved
  records, with media, size, date and destination options. The shared exporter and assets
  are copied unchanged; Pillow handles images and the optional Windows `thumbs` extra
  enables the tested Desktop JPEG/ICC path. No new login or server takeout is needed.
- Auto-save: `start_auto_save_secret_chats(folder)` / `stop_auto_save_secret_chats()` save every
  message of every secret chat (self-destructing ones included) and download every file at once;
  `read_saved_messages` / `delete_saved_messages`. The switch is kept in the storage, which gains
  `load_setting` / `save_setting`.
- `delete_secret_chat(chat_id)` and `delete_secret_chat_both_sides(chat_id)`: delete a chat on this
  side only, or also ask Telegram to erase the peer's history (`messages.discardEncryption`
  `delete_history`, as TDLib does). A peer's delete for both sides removes the chat here, and
  `ChatClosedEvent` gains `history_deleted`.
- A stateful property test generates long start/stop/restart, send, TTL, close and
  storage-failure sequences and checks after every step that memory and storage agree,
  closed chats hold no key material, and a returned `start()` leaves a running manager.

### Fixed

- Transient operations have one cancellation deadline owner, preventing a competing timer
  from cancelling a resistant operation twice and misreporting incomplete cleanup.
- Track returned handler Tasks with their wrappers during shutdown: avoid cleanup deadlocks,
  cancellation of a stop caller through its wrapper, and restart from discarded-task cleanup.
- Prevent Python 3.14 shield diagnostics from exposing errors after a cancelled shutdown wait.
- Let cancelled handlers finish without recursively waiting on their own shutdown coordinator;
  reject a restart from that cleanup, and recover a failed shutdown before restarting.
- Retain and retrieve failures from handler Tasks cancelled before their wrapper starts or
  returned while stopping; exception messages never reach the event-loop logger.
- Verify the final ciphertext stream length before replacing a saved file.
- Protect active file/store temporary writers; retain legacy temporary names until offline cleanup.
- Reject stale operations across stop/start, isolate the new send queue, and share concurrent shutdown.
- Preserve a peer discard arriving before the create RPC response; validate persisted runtime fields.
- Validate file-key fingerprints on forwarding and reject malformed serialized media references.
- Enforce declared TL result families in generated readers; persist TTL/layer service effects atomically.

### Changed

- CI explicitly exercises the native `cryptg` backend in addition to the default backend.
- `ManagerStopping` also identifies an operation invalidated by a stop/start lifecycle change.

## [0.2.0] - 2026-09-29

Tagged `v0.2.0`.

### Added

- A pair test tier (`tests/live_pair`): this package on both ends over the real Telegram
  server, two of the owner's accounts, run by `scripts/run_interop.ps1 -PeerAccount`.
  Real-server evidence, not interop evidence.
- The first official-client capture (`tests/vectors/fixtures`), replayed offline.
- `send_file` media metadata: `duration`, `width`/`height`, `thumbnail` + `thumbnail_size`,
  `waveform`, `title`/`performer`, `sticker_alt`, each checked against the kind before upload.
- `send_file` accepts bytes or a seekable stream (with `file_name`) as well as a path.
- `MediaReference` (`MessageReceived.media_reference`): save or forward a received file after a
  restart; `save_file` accepts it.
- `forward_file`: re-send a received file into any chat by its server handle, no upload (ADR 0006).
- `key_visualization`, `KeyVisualization`, `PALETTE`: the key picture as data.

### Changed

- `send_file`'s second parameter is now `source` (was `path`); positional calls are unaffected.
- A failed `discardEncryption` is logged as a warning with its error type.
- A secret chat this session asked for but lost the answer to (unknown waiting or ready chat
  outside `create()`) is discarded on the server and reported as `DecryptFailed`.
- Documented: a peer's close reaches this side on its next update sync or its next send.

## [0.1.0] - 2026-09-29

Tagged `v0.1.0`.

### Changed

- The historical Python distribution was renamed to avoid colliding with an unrelated
  upstream package on PyPI while preserving consumer compatibility.
- `__version__` is read from the installed metadata, so the version is written in one place.
- `list()` and `status()` return a read-only `ChatSnapshot` with no key material instead of
  the live chat object.
- A send whose message was stored but whose transmission failed raises `SendPending` carrying
  the `random_id`; the message is retried by the next send or `start()` and must not be
  resent by the caller.
- Formatted text is parsed with the client's default parse mode, and the entities are mapped
  to the secret-chat schema; entity types the secret-chat layer cannot carry are dropped.
- The in-memory history keeps the most recent `history_limit` messages per chat (default
  1000, a new keyword of `SecretChatManager`).
- Legacy Python client dependency was capped below major version 2 and setuptools below 86.
- `create()` and `accept()` return a `ChatSnapshot`.
- A message that authenticates but will not parse ends the chat, as TDLib does; a stored
  mailbox item that no longer parses is dropped with `DecryptFailed` instead of blocking
  the messages behind it.
- Files are encrypted and decrypted in pieces (chained IGE) instead of in memory, and a
  download is written to a temporary file beside the target.
- A file upload no longer holds the chat lock: the chat keeps receiving meanwhile, and
  messages sent during the upload still land after the file.
- `retry_pending` sends the records behind a failing one instead of stopping at it.

### Added

- `forget(chat_id)` drops a closed chat's record.
- `UnknownChat` (also a `KeyError`) and `ManagerStopping` (also a `RuntimeError`), so every
  failure is inside `SecretChatError`.
- The `SendFailed(chat_id, random_id, cause)` event for a message Telegram permanently
  rejected; the message is withdrawn as a self-delete that keeps its sequence slot. A send
  answered with a chat-ending error (`ENCRYPTION_DECLINED` and similar) closes the chat.
- The `fast` extra (`cryptg`) for native AES.
- `py.typed`; CI runs a lenient mypy check.
- Crash-leftover temporary files beside the store (`.secret-chat-store-*.tmp`) and beside a
  saved file (`.secret-chat-file-*.tmp`) are deleted on the next open or save.

### Fixed (since the tree first pinned by the consumer, 42fd06f)

- Rekey and resend recovery hardened; remaining audit gaps closed (2026-09-26).
- `start()` validates every stored record and raises `StoreCorrupt` before installing any
  chat; `create()` discards the server-side request when its record cannot be saved; service
  actions rekey first when the trigger is due (2026-09-21 to 2026-09-26).
- Durability and protocol repairs from the audit, with strict TL parsing regenerated from the
  tracked schema (2026-09-21).

## [0.0.1] - 2026-09-19

- First scaffold; the tree the consumer first pinned is `42fd06f` (2026-09-21).
