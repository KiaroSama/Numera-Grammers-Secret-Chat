# Integration and upgrade boundaries

## Upgrading to v1.2.0

`v1.2.0` completes ADR `0011` Phase 2 (Option B) by removing the legacy v0.6 compatibility stack (`runtime_modes::*`, `storage_backend::*`, `custody::store_core`, `ingress::controller`, `orchestration::custody`, `protocol::retained_text`, and legacy v0.6 `binding_migration` functions). Migrate any remaining references using the table below:

| Removed legacy API | Canonical replacement |
| --- | --- |
| `runtime_modes::PersistentSecretChatManager` | `manager::SecretChatManager` + `storage::EncryptedFileStorage` |
| `runtime_modes::BoundedSecretChatManager` | `manager::SecretChatManager` + `custody::CustodyStorage` |
| `runtime_modes::TransientSecretChatManager` | `manager::SecretChatManager` + `custody::TransientStorage` |
| `runtime_modes::StrongSecretChatManager` | `manager::StrongSecretChatManager` + `ingress::DurableIngress` |
| `storage_backend::SecretChatStore` | `storage::Storage` |
| `storage_backend::MemoryStorage` | `storage::MemoryStorage` |
| `storage_backend::FileStorage` | `storage::EncryptedFileStorage` |
| `storage_backend::ProtectedFileStorage` | `custody::ProtectedFileStorage` |

See [ADR 0011](adr/0011-single-canonical-manager-stack.md) and [ADR 0012](adr/0012-distribution-and-crates-io-strategy.md).

## Upgrading to v1.1.0

`v1.1.0` added backward-compatible capabilities across media, events, batch transfers, ingress durability, and pure-Rust audio sniffing, and began soft deprecation of the legacy stack removed in `v1.2.0`:

- **Per-message media and inline send options:** `SendFileOptions` gains `ttl`, `entities`, `silent`, and `no_webpage`; `SendMessageOptions` gains `no_webpage` (all `Default`-initialized so callers using `..Default::default()` stay source-compatible). New `forward_file_with_options`, `send_external_document_with_options`, `send_geo_point_with_options`, `send_venue_with_options` (with `Venue`), and `send_contact_with_options` exist on both `SecretChatManager` and `StrongSecretChatManager`; existing positional methods keep delegating to defaults.
- **Server-level read and typing events:** `Transport` gains default `read_encrypted_history` and `set_encrypted_typing` methods (overridden by `GrammersTransport`). `Event` gains `MessagesRead` and `PeerTyping` (match exhaustively or add a wildcard arm). `SecretChatManager` and `StrongSecretChatManager` gain `read_history_up_to` and `set_encrypted_typing`.
- **Pure-Rust `auto-thumbs` and `ThumbnailProvider`:** `auto-thumbs` (`dep:image` only, zero C `mozjpeg`) is now decoupled from `desktop-export`. `Options::thumbnail_provider` lets hosts supply validated inline JPEG thumbnails (`<= 20,000 B`, `1..=320px`) for video, video-note, and animation uploads inside `blocking::spawn`.
- **Settled batch helpers and progress observer:** `send_files_batch_settled` and `save_files_concurrent_settled` return aligned `Vec<Result<...>>` without aborting healthy siblings on per-item errors. `media::scope_transfer_progress` emits numeric, non-secret `TransferProgress` snapshots across single-file, batch, and multi-worker transfers.
- **`DurableIngress` v2 and paused-chat retirement:** Inner ledger records write compact base64 v2 JSON while transparently reading v1 hex ledgers. `ingress_diagnostics()`, `DurableIngress::compact_applied_batches()`, and `StrongSecretChatManager::retire_paused_chat_ingress(chat_id)` (paused chats only; atomically marks non-resumable and retires deferred rows) prevent stalled accounts. See [ADR 0010](adr/0010-durable-ingress-v2-compaction.md).
- **M4A `ilst` and Ogg Opus/Vorbis audio sniffing:** `MediaKind::Audio` now extracts `title`, `performer`, `duration`, and optional front cover art from M4A `moov/udta/meta/ilst` (`©nam`, `©ART`, `covr`) and multi-page Ogg Opus/Vorbis (`OpusTags` / `\x03vorbis` + `METADATA_BLOCK_PICTURE`) in addition to ID3v2 and FLAC.

### Legacy stack migration table (`runtime_modes` / `storage_backend` -> canonical stack)

| Legacy API (deprecated in `v1.1.0`, removed in `v1.2.0`) | Canonical replacement |
| --- | --- |
| `runtime_modes::PersistentSecretChatManager` | `manager::SecretChatManager` + `storage::EncryptedFileStorage` |
| `runtime_modes::BoundedSecretChatManager` | `manager::SecretChatManager` + `custody::CustodyStorage` |
| `runtime_modes::TransientSecretChatManager` | `manager::SecretChatManager` + `custody::TransientStorage` |
| `runtime_modes::StrongSecretChatManager` | `manager::StrongSecretChatManager` + `ingress::DurableIngress` |
| `storage_backend::SecretChatStore` | `storage::Storage` |
| `storage_backend::MemoryStorage` | `storage::MemoryStorage` |
| `storage_backend::FileStorage` | `storage::EncryptedFileStorage` |
| `storage_backend::ProtectedFileStorage` | `custody::ProtectedFileStorage` |

See [ADR 0011](adr/0011-single-canonical-manager-stack.md) and [ADR 0012](adr/0012-distribution-and-crates-io-strategy.md).

## Upgrading to v1.0.3

`v1.0.3` is 100% backward-compatible with `v1.0.2` (additive `AudioMetadata`, `sniff_audio_metadata`, and `sniff_audio_metadata_reader` exports only; no breaking API or storage changes). Production `WorkKind::File` transfers now share a manager-wide `TransferLimiters` activity counter and scale `stall_window` (`operation_seconds >= 5.0`) up to `60s` so slow links running `send_files_batch` do not falsely abort healthy files; stall aborts emit a cold zero-secret `tracing::warn!(reason = "stall_window", ...)`. Direct `MediaKind::Audio` sends in both `send_file` and `send_files_batch` auto-populate omitted or zero `title`, `performer`, `duration`, and (under `desktop-export`) embedded album cover art (`<= 320px`, `<= 20,000 B` JPEG) from ID3v2.2/2.3/2.4, MP3 Xing/Info/VBRI/CBR, and FLAC headers, with MP4/M4A `moov/mvhd` duration fallback.

## Upgrading to v1.0.2

`v1.0.2` is 100% backward-compatible with `v1.0.1` (no public API or storage changes). Multi-part uploads and downloads (`> 512 KiB`) now explicitly pass `TransferScope` into spawned `JoinSet` workers so stall-window progress heartbeats and global per-manager semaphores work reliably. Uploads pipeline disk reads, AES-IGE encryption, and MD5 hashing ahead of network RPCs, and downloads batch contiguous ready chunks into a single blocking decrypt/write turn. Routine `DurableIngress` warnings are rate-limited to once per 60 seconds (or per `256 KiB` ledger growth) with repeats logged at `debug`.

### Official Telegram Android interop notes

- **`Unknown artist` on voice notes and video notes:** In official Telegram Android (`DrKLO/Telegram`), `TLRPC.TL_message_secret` (`0x555555fa`) serializes `from_id.user_id` as a 32-bit integer (`readInt32` / `writeInt32`). Accounts with IDs above `2,147,483,647` (for example `6607216251`) are truncated locally, so `MessageObject.getMusicAuthor()` cannot resolve the sender and falls back to `Unknown artist`. Older accounts with IDs fitting in signed 32-bit int (such as `235801474`) keep showing the sender's name across restarts. This is an upstream Android storage limit, not a wire-attribute defect.
- **Round-video corner watermark:** Official Telegram Android's instant camera bakes the paper-plane icon and curved `TELEGRAM` text into the four outer corners of the `480x480` H.264 stream. Secret chats deliver those encrypted bytes untouched.

## Upgrading to v1.0.1

`v1.0.1` is 100% backward-compatible with `v1.0.0`. Global per-manager `TransferLimiters` automatically cap total in-flight upload and download part RPCs across overlapping single-file and batch transfers at `upload_workers` / `download_workers` without changing caller APIs. Pure-Rust MP4 box sniffing (`media::sniff_mp4_metadata`, `media::sniff_mp4_metadata_reader`) fills missing or zero `duration`, `width`, and `height` on `Video`, `VideoNote`, and `Animation` uploads, and `VoiceNote` sniffing now treats `Some(0)` as missing and scans the tail `64 KiB` of `> 8 MiB` Ogg Opus streams. Callers running `tracing` subscribers now see non-secret `warn` events on exhausted or fatal part RPC failures.

## Upgrading to v1.0.0

`v1.0.0` is 100% backward-compatible with `v0.9.11` (`Options` and existing trait/method signatures are unchanged). New concurrent transfer controls are additive: `manager.transfer_config()`, `manager.set_transfer_config(TransferConfig::default())`, `manager.send_files_batch(...)`, `manager.save_files_concurrent(...)`, and `media::note_transfer_progress()`. All new multi-part transfers keep part/chunk `0` sequential first so initial binding and key verification fail before spawning workers. In `StoreMode::Protected`, `send_files_batch` runs sequentially to preserve strict RAM budgets.

## Upgrading to v0.8.0

Use `numera-grammers-secret-chat` in Cargo manifests and `numera_grammers_secret_chat` in Rust
imports. To omit Desktop export and build the pure-Rust headless library without a
C toolchain, set `default-features = false`. See [Cargo feature separation](adr/0009-cargo-features-and-tool-separation.md).

The `tools` feature builds one executable. Run maintenance tasks as
`Numera-Grammers-Secret-Chat <subcommand>`. See the [subcommand list](../CONTRIBUTING.md).

## Upgrading to `v0.6.0`

`Chat` now exposes `incoming_key_cutover`, `accepted_exchange`, and
`gap_key_fingerprints` so rekey authentication survives sequence gaps and
restarts. Update complete `Chat` struct literals and exhaustive patterns. Back
up your store before upgrading. If you must downgrade, restore the pre-upgrade
backup: older versions do not enforce the provenance recorded by `v0.6.0`.

A legacy snapshot with one key and buffered gaps remains readable. If a legacy
snapshot has two keys, buffered gaps, and no provenance identifying which key
verified each message, `v0.6.0` refuses to open it and leaves the file unchanged.

At startup, `StrongSecretChatManager` uses `DurableIngress` to retire
stale encrypted message rows for explicitly closed chats or absent chats with
no pending creation. Those rows no longer stop other chats from recovering.
Rows for `Requested` and `Waiting` chats stay pending until the chat is ready.
Replay preserves paused custody, including pauses that cannot resume, and
continues to process `UpdateEncryption` as before.

In `v0.6.1` (R01), replay repeats while rows make progress and stops after a pass
with no progress. `accept`, `create`, and `resume_chat` wake replay for retained
durable ingress on success, error, or cancellation, after releasing any creation
slots and outbound guards they held. This includes cancellation when the future
is dropped outside an entered Tokio runtime. Top-level `accept` and `create`
join the manager-owned replay on completion. If the operation succeeds, a
replay error can be returned; if both fail, the original operation error wins.

## Authorization ownership

`GrammersTransport` binds to the remotely verified user, home DC, a local opaque
tag of the permanent authorization key, and the caller's generation string.
The current authorization's session-management hash can be zero; it is not used
as the device's cryptographic identity. Each adapter operation checks local key
continuity before dispatch and before publishing its result. Multipart upload
and download steps repeat that guard. These checks cannot undo an RPC already
dispatched when an external authorization change occurs.

The binding domain changed from `kiaro-grammers-binding-v1` to
`kiaro-grammers-binding-v2`. Files created with the former derived identity fail
the new owner/AAD checks on ordinary opens; ordinary opens never migrate. For
an explicit offline rebind after quiescing and backing up store files, use
`binding_migration` (`migrate_chat_store_v1_to_v2`, `migrate_custody_store_v1_to_v2`,
`migrate_ingress_store_v1_to_v2`) with `BindingOwnershipProof`, which requires
both the exact old `v1` identity and the verified `v2` identity and rewrites one
file at a time (no cross-store transaction). Changing an owner string to bypass
the check does not prove identity. Custom transports retaining the same valid
binding can read existing records; the new accepted-batch field defaults to empty
for older writer output.

## Establishment and restart

The caller owns update routing, pending outgoing handshakes, and the returned
established chat. Request/accept futures hold their private exchange state in
memory. Dropping a future after dispatch may leave a remote request or acceptance
without the local exponent/key. Retain and resume a pinned future when a timeout
must not discard that state. Initial exchanges have no durable restart journal.

After establishment, persistent managers checkpoint keys, counters, rekey state,
gaps, outboxes, and owed receive batches. File stores persist across process
restart; `MemoryStorage` only persists within its object. Strong mode adds the
[explicit consumer settlement contract](strong-ingress.md).

## Text TTL and retry identity

Persistent and transient wrappers infer each new message's TTL from protocol
state at sequence reservation, under the final chat-state lock after pending
outbox transmission. Peer TTL updates processed while that send waits apply to
the new frame. Public RAM `SecretChatManager::send_text` keeps its explicit TTL
argument; an explicit retry must use the same text and TTL.

For newly staged persistent requests, `send_text_with_id` binds the caller's ID
to the text independently of the conversation TTL. While the outbox retains that
ID, retrying the same ID and text returns and, when needed, retransmits the exact
original ciphertext, even after a TTL change or restart. Changing the text is
refused. A successful peer acknowledgement removes the retained entry; the ID
is not a permanent application deduplication key after that retirement.

Existing outbox entries keep their original identity digest and ciphertext. A
legacy retry first checks the existing text/TTL digest with the current TTL. If
that no longer matches, it authenticates the original outgoing frame with a
still-held key, recovers its original TTL, and checks the original digest. This
does not change the stored format, relabel the identity, or encrypt a replacement
frame. If the original key has already retired and the current-TTL digest does
not match, the request is safely refused with `retry_pending` guidance. The old
digest alone cannot recover the missing TTL or distinguish changed text; no
retired key is restored or retained merely for this fallback. `retry_pending`
can still transmit entries marked pending using their exact retained ciphertext
without decrypting it. Entries whose RPC already succeeded remain retained for
peer acknowledgement and are not forcibly retransmitted; this call can correctly
return `0`. New implicit identities do not need that legacy recovery path.

The serialized record shape is unchanged, but the new implicit digest needs the
updated matcher. Downgrading to older code may reject `send_text_with_id` for a
new-format retained entry; `retry_pending` can still resend its original frame
when the entry is pending.
Unchanged serialization does not imply bidirectional retry compatibility.

## Media, saved history, and orchestration

`media` provides metadata, encryption/decryption, forwarding descriptors, voice
header detection, and file-saving helpers. `GrammersTransport` exposes encrypted
file RPC operations. `orchestration::MediaOrchestrator` layers bounded upload,
download, and zero-reupload forwarding over `EstablishmentTransport` while the
caller still owns protocol framing, sequence state, and retries. Use
`send_encrypted_media_with_frame` when the frame must include the freshly
generated file key and IV; the prebuilt-frame method treats frame bytes as
opaque. The local adapter's file-size ceiling is not a claim about every
Telegram account's server upload allowance. The file fingerprint checks key/IV
identity; it is not ciphertext authentication.

`AutoSaveStore` is independent opt-in storage. Applications may call
`AutoSaveStore::record_message` directly or use `orchestration::AutoSaveSubscription`
to route saved records per subscribed chat. Subscriptions store only records
explicitly passed to `on_message`; they install no protocol or event hook.
Persistent and transient wrappers do not retain a duplicate RAM event queue;
their receive batches remain available through their existing delivery APIs.
Direct RAM managers keep the public `drain_events` API. Unknown stored fields
and duplicate identities are refused instead of being silently discarded by a
later rewrite.

`orchestration::BoundedCustodySettlement` tracks caller-owned pending
deliveries in memory with ledger-wide ceilings, non-consuming polling, explicit
acknowledgement, and missed-ingress pause handling.

## Archive publication

`export_saved_chat` renders saved plain text and media records in Desktop-style
HTML/JSON and copies referenced assets. `orchestration::export_rich_saved_chat`
extends that staged publication with formatted entities (`RichTextEntity`), replies,
and service events (`ServiceArchiveEvent`), writing both the base export and rich
output before a single atomic directory rename. The destination must be new or
empty; append and in-place regeneration are not supported.

The exporter stages all content in a private sibling directory, cleans it on
ordinary failure, and renames the completed directory into place. Existing
nonempty output is preserved. On Windows, a verified-empty destination is removed
immediately before the rename and recreation is attempted if publication fails; its uninterrupted
existence is not promised. Parent directories must be private. Directory rename
publishes completed contents but is not a power-loss durability guarantee, and
newly created parent directories may remain after failure.

## Evidence and sizing boundaries

Offline tests exercise real message crypto, authenticated store files, controlled
RPC outcomes, property-based state invariants, and restart/cancellation behavior.
They do not establish live Telegram interoperability, signed release availability,
or physical power-loss recovery. See [interoperability testing](interop-testing.md)
for separate live checks with a consenting caller-owned Telegram client and [checkpoint storage sizing](benchmarks/checkpoint-storage.md)
for whole-file snapshot scaling thresholds. Inspect checks and release assets at
the exact reviewed commit.
