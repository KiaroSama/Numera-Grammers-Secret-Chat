<div align="center">

<img src="assets/logo.png" alt="Numera Grammers Secret Chat logo" width="240">

# Numera Grammers Secret Chat

**Standalone Telegram MTProto 2.0 end-to-end encrypted secret chats in Rust for any caller-owned `grammers` client.**

[![Rust CI](https://img.shields.io/github/actions/workflow/status/KiaroSama/Numera-Grammers-Secret-Chat/rust.yml?branch=main&style=flat-square&label=CI)](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/actions/workflows/rust.yml)
[![CI coverage](https://img.shields.io/endpoint?url=https://kiarosama.github.io/Numera-Grammers-Secret-Chat/coverage-badge.json&style=flat-square)](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/actions/workflows/rust.yml)
[![Gitleaks secret scan](https://img.shields.io/github/actions/workflow/status/KiaroSama/Numera-Grammers-Secret-Chat/gitleaks.yml?branch=main&style=flat-square&label=Gitleaks)](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/actions/workflows/gitleaks.yml)
[![GPL-3.0-or-later](https://img.shields.io/github/license/KiaroSama/Numera-Grammers-Secret-Chat?style=flat-square&color=2563eb)](LICENSE)
[![Latest repository tag](https://img.shields.io/github/v/tag/KiaroSama/Numera-Grammers-Secret-Chat?sort=semver&style=flat-square&color=ea580c&label=tag)](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/tags)
[![Native first-party, vendor, and scanner tests](https://img.shields.io/badge/tests-native%20%7C%20vendor%20%7C%20scanner-0f766e?style=flat-square)](#verification-and-testing)
[![Rust 1.101.0 toolchain, edition 2024, MSRV 1.95](https://img.shields.io/badge/Rust-1.101.0-8b5cf6?style=flat-square)](rust-toolchain.toml)
[![Supported platforms: 64-bit Linux and Windows](https://img.shields.io/badge/platform-Linux%20%7C%20Windows-0891b2?style=flat-square)](.github/workflows/rust.yml)
[![Install from Git or signed release archives](https://img.shields.io/badge/install-Git%20%7C%20release-4f46e5?style=flat-square)](#build-and-use)
[![Protocol reference, architecture, and ADRs](https://img.shields.io/badge/docs-protocol%20%7C%20architecture-0284c7?style=flat-square)](docs/architecture.md)
[![Live GitHub repository size](https://img.shields.io/github/repo-size/KiaroSama/Numera-Grammers-Secret-Chat?style=flat-square&color=ca8a04)](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat)
[![Built with pinned grammers 0.12.0 on Layer 237](https://img.shields.io/badge/built%20with-grammers%200.12.0-15803d?style=flat-square)](vendor/grammers/README.md)
[![MTProto 2.0 secret-chat protocol layers 46 to 144](https://img.shields.io/badge/MTProto%202.0-layers%2046--144-b45309?style=flat-square)](docs/protocol-reference.md)
[![No unsafe code in first-party Rust sources](https://img.shields.io/badge/unsafe-forbidden-059669?style=flat-square)](src/lib.rs)
[![Signed 4-target prebuilt archives](https://img.shields.io/badge/releases-signed%204--target-7c3aed?style=flat-square)](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases)
[![Support donations](https://img.shields.io/badge/Support-donations-d04a9a?style=flat-square)](#donate)

</div>

`numera-grammers-secret-chat` is a standalone library implementing Telegram's MTProto 2.0 end-to-end encrypted secret chats for any application that owns an authenticated [`grammers`](https://codeberg.org/Lonami/grammers) client. It has zero dependencies on external MCP servers or companion repositories, reuses the caller's client without performing account login or starting another client, forbids `unsafe` Rust across first-party source, and carries zero Python or PyO3 dependencies.

## Features and module layout

| Area | Modules | Capabilities |
| --- | --- | --- |
| Network transport & establishment | [src/transport/](src/transport/mod.rs), [src/establishment.rs](src/establishment.rs) | Caller-owned `GrammersTransport` over Layer 237 (`getDhConfig`, `requestEncryption`, `acceptEncryption`, `discardEncryption`, `sendEncrypted`, `sendEncryptedService`, `sendEncryptedFile`, `setEncryptedTyping`, `readEncryptedHistory`, encrypted file upload/download, `adapt_update`), full Diffie-Hellman validation, and 12x12 key visualization PNG rendering. |
| Protocol core, TL codegen & PFS rekey | [src/protocol/](src/protocol/mod.rs), [build.rs](build.rs), [src/schema_generator.rs](src/schema_generator.rs), [src/wire.rs](src/wire.rs), [src/framing.rs](src/framing.rs), [src/rekey.rs](src/rekey.rs) | Generated Rust TL `types`/`enums`/`deserialize`/`wire` from the bundled schema (negotiation up to Layer 144 plus incoming Layer 151+ compatibility constructors for official clients), MTProto 2.0 encryption, `msg_key` KDF, sequence counters, gap queues, automatic and explicit PFS rekeying, previous-key cutover, duplicate wrapper dedup, versioned typed snapshots, and 12x12 key visualization ([src/visualization.rs](src/visualization.rs)). |
| Full managers & runtime modes | [src/manager/](src/manager/mod.rs), [src/storage.rs](src/storage.rs), [src/storage_backend/](src/storage_backend/mod.rs), [src/binding_migration.rs](src/binding_migration.rs), [src/runtime_modes/](src/runtime_modes/mod.rs) | `manager::SecretChatManager<S, T>` and `manager::StrongSecretChatManager` (rich `send_message`/`send_message_with_options`, `read_history_up_to`/`set_encrypted_typing`, `Event::{MessagesRead, PeerTyping}`, encrypted `send_file`/`send_files_batch`/`send_files_batch_settled`/`forward_file_with_options`/`receive_file`/`save_file`/`save_files_concurrent`/`save_files_concurrent_settled`, `TransferConfig`, `Options::thumbnail_provider`, cloud sticker helpers `send_external_document_with_options`/`receive_external_document`/`save_external_document`, establishment, actions, custody/pause, autosave, typed `Event`/`MessageReceived` callbacks, and `grammers_mtsender` `DurableIngressHook` wiring). Compatibility `runtime_modes::*` and `storage_backend::*` types remain available (deprecated in `v1.1.0`, scheduled for removal in `v2.0.0`). |
| Custody & durable ingress | [src/custody/](src/custody/mod.rs), [src/ingress/](src/ingress/mod.rs), [src/binding.rs](src/binding.rs), [src/storage_file.rs](src/storage_file.rs) | Domain `v2` `AuthorizationBinding` (`Client::authorization_key_tag()`), `DurableIngress` pre-ack callback wiring, `EncryptedIngressStorage`, `CustodyLimits`/`StoreCustodyLimits`, `CustodyStorage`, `RelayDelivery`, atomic AES-256-GCM replacement, empty-lockfile integrity, strict duplicate-key serde rejection, stale-revision refusal, and explicit non-consuming polling + acknowledgement. |
| Encrypted media & orchestration | [src/media/](src/media/mod.rs), [src/orchestration/](src/orchestration/mod.rs) | Metadata and native TDLib-aligned constructors for 8 media kinds (`photo` as `DecryptedMessageMediaPhoto` with PNG/JPEG/WebP header dimension sniffing via `sniff_image_dimensions` and best-effort JPEG thumbnails under `auto-thumbs`, `video`, `document`, `audio` with pure-Rust `audio.rs` ID3v2/FLAC/M4A `ilst`/Ogg Opus/Vorbis sniffing and optional cover art, `voice_note`, `video_note`, `sticker`, `gif` including `duration` on MP4 animations), concurrent 8-worker part uploads and sliding-window downloads with `FLOOD_WAIT`/transient retry, opt-in `media::scope_transfer_progress` observer, one-pass `StreamingDecryptSaver`, cloud `ExternalDocument` download validation, streaming AES-256-IGE (`EncryptingReader`, `FileSource`, `DocumentMediaInput`, `MediaReference`), Ogg Opus header detection, forwarding descriptors, no-clobber file saving (atomic where hard links are supported), plus caller-owned `MediaOrchestrator`, `AutoSaveSubscription`, `BoundedCustodySettlement`, and bounded async `BoundedLifecycleSubscription`. |
| Auto-save & Desktop archive export | [src/autosave/](src/autosave/mod.rs), [src/export/](src/export/mod.rs), [src/export_archive/](src/export_archive/mod.rs), [src/orchestration/](src/orchestration/mod.rs) | Saved history in AES-256-GCM (`AutoSaveStore`) or plaintext JSON (`autosave::AutoSave`), plus Telegram Desktop-compatible HTML/JSON export with embedded assets, ICC/JPEG thumbnail scaling, opt-in `DecodedImageBudget`, and staged archive publication. |
| Maintenance CLI | [src/bin/Numera-Grammers-Secret-Chat.rs](src/bin/Numera-Grammers-Secret-Chat.rs), [src/bin/cli/](src/bin/cli/) | Secret-chat TL schema generation, SDK preparation, migration auditing, and test evidence checks with embedded project logo (`assets/logo.ico` on Windows MSVC, `assets/logo.png` in binary). Requires the `tools` feature. |

## Build and use

The repository uses Rust edition 2024 (MSRV 1.95, pinned to `1.101.0` in [rust-toolchain.toml](rust-toolchain.toml)) and vendors `grammers-client`, `grammers-mtsender`, and `grammers-session` under [vendor/grammers/](vendor/grammers/README.md) pinned to `24326e69044e08bd66e6eb3175f65903be6d1a10` (Layer 237).

Add the crate to a Rust application by Git tag or commit:

```toml
[dependencies]
numera-grammers-secret-chat = { git = "https://github.com/KiaroSama/Numera-Grammers-Secret-Chat.git", tag = "v1.1.0" }
```

Import the library as `numera_grammers_secret_chat`. Read the [integration and upgrade boundaries](docs/integration-boundaries.md) before opening an existing `v1` store.

### Cargo features

| Setting | What it includes |
| --- | --- |
| `auto-thumbs` | Pure-Rust inline photo and audio-cover JPEG thumbnails (`dep:image` only, zero C `mozjpeg`). Combine with `default-features = false` for headless builds with thumbnails. |
| `default = ["desktop-export"]` | Implies `auto-thumbs` and adds Telegram Desktop-compatible export and native `mozjpeg` encoding (`mozjpeg-sys` requires a C toolchain). |
| `default-features = false` | The headless library, without Desktop export dependencies or auto-generated JPEG photo/audio-cover thumbnails (`image` crate). It builds with Rust and needs no C toolchain. |
| `tools` | Enables the `Numera-Grammers-Secret-Chat` maintenance CLI, its dependencies, embedded logo resources, and SDK bundling in `build.rs`. It does not enable `desktop-export` on its own. |

### Prebuilt signed binaries (no local build needed)

[Release archives](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases) contain one maintenance executable per target inside `bin/` along with `assets/logo.png`: Windows x64 and arm64, and Linux x64 and arm64. Verify the archive checksum, Windows Authenticode signature, and RSA-SHA256 signatures against [the publisher record](docs/signing/publisher.json) before installing the executable as `bin/Numera-Grammers-Secret-Chat.exe` on Windows or `bin/Numera-Grammers-Secret-Chat` on Linux. The library does not require this executable.

Run `bin/Numera-Grammers-Secret-Chat <subcommand> --help` on Linux or `.\bin\Numera-Grammers-Secret-Chat.exe <subcommand> --help` in PowerShell for command options:

| Subcommand | Purpose |
| --- | --- |
| `prepare-sdk` | Prepare the vendored SDK from the pinned upstream checkout. |
| `generate-schema` | Generate or check the secret-chat TL constructor manifest or Rust schema. |
| `migration-audit` | Verify the archived Python-to-Rust case mappings. |
| `check-test-matrix` | Verify archived Python JUnit evidence. |
| `matrix-evidence` | Verify the current Rust CI test logs and doctests. |

### Development checks

Fetch the locked dependency graph before running the checks. The compatibility
tests query Cargo metadata offline, including dependencies beyond those compiled
for the current host. Repeat the fetch after changing `Cargo.lock` or starting
with an empty Cargo cache. Keep the fetch unrestricted by `--target`.

```powershell
cargo fetch --locked
cargo fmt --all --check
cargo clippy --locked --all-targets --all-features --no-deps -- -D warnings
cargo test --locked --all-features
```

CI validates the four compile-checked Rust documentation examples separately from the native test identity inventory.

## Runtime logging

The maintenance CLI writes UTF-8 files named `logs/<tool-name>_YYYY-MM-DD_HH-mm-ss_UTC.log`, using the subcommand name for `<tool-name>`. The `logs/` directory sits beside the executable, or beside `bin/` for an executable installed there. Set `NUMERA_LOG_DIR` to an absolute path to override that location. By default, Cargo executables under `target/` skip file logging.

Each line uses `[YYYY-MM-DD HH:mm:ss UTC] [LEVEL] [COMPONENT] Message`. Levels are `DEBUG`, `INFO`, `WARNING`, `ERROR`, and `CRITICAL`. Runs starting in the same second add `_1`, `_2`, and so on before `.log`. Files contain operation summaries, not raw input, output paths, credentials, or keys. If the file cannot be opened or written, the tool warns on stderr and continues with console output. The CLI does not rotate or remove old logs; review files before attaching them to a support report.

## Security and storage boundaries

- First-party Rust sources forbid `unsafe` code (`#![forbid(unsafe_code)]`) and zeroize secret keys and temporary crypto buffers on drop.
- The crate does not implement MTProto 1.0. Explicit `protocol::require_supported_layer` checks report `LayerUnsupported` below secret-chat layer 73; incoming undecryptable legacy frames surface as `DecryptFailed` (no fallback).
- `storage_backend::{FileStorage, ProtectedFileStorage}`, `EncryptedIngressStorage` / `EncryptedIngressStore`, `CustodyStore`, and `AutoSaveStore` encrypt data at rest with AES-256-GCM. These stores use explicit absolute paths, exclusive staging files, flushing, atomic replacement, and cooperative lockfiles. Callers manage directory permissions, encryption keys, and anti-rollback anchors.
- `storage::FileStorage` and `autosave::AutoSave` write plaintext JSON. Use an encrypted store or provide your own filesystem encryption to protect keys and messages at rest.
- See [docs/architecture.md](docs/architecture.md), [docs/bounded-mode.md](docs/bounded-mode.md), [docs/transient-mode.md](docs/transient-mode.md), [docs/strong-ingress.md](docs/strong-ingress.md), [docs/protocol-reference.md](docs/protocol-reference.md), [docs/benchmarks/checkpoint-storage.md](docs/benchmarks/checkpoint-storage.md), and [docs/interop-testing.md](docs/interop-testing.md) for full contracts.

### Encrypted manager storage and autosave

Open `storage::EncryptedFileStorage` with a dedicated key and an absolute path in a private directory. To convert an existing plaintext manager snapshot, stop the manager and call `storage::migrate_plaintext_to_encrypted(source, destination, key)`. The destination must not exist. Migration preserves settings and leaves both the plaintext snapshot and any configured plaintext archive unchanged. It does not enable encrypted autosave.

For encrypted saved history, open an `AutoSave` with `AutoSave::open_encrypted` using a separate key and a private directory. Pass it to `SecretChatManager::new_with_encrypted_autosave(transport, storage, authorization, options, archive)`. Use durable storage, leave `Options.auto_save_folder` unset, and make the archive owner match the manager's authorization. Reopen and supply the archive on each process start. The archive encrypts the record log and download obligations. The manager still writes downloaded attachments as unencrypted files. `AutoSaveStore::open_bound` opens the separate typed store; the manager constructor takes an `AutoSave`.

## Verification and testing

The primary Rust workflow runs via `workflow_dispatch` (with an optional `sign` input for protected release signing) across 64-bit Linux (x64, arm64, MSRV 1.95, `portable-aes`), Windows (x64, arm64), vendored `grammers` tests, standalone scanner tests, source distribution validation, and an automated CI coverage gate (enforcing `>85%` owned-library line coverage). Gitleaks checks pushes and pull requests. CodeQL Rust analysis checks `main` pushes, pull requests targeting `main`, and its scheduled/manual runs. Check the exact head commit's results before merging. Release tags use the protected `numera-signing` environment to Authenticode-sign Windows executables, RSA-SHA256-sign all four archives and checksums, verify one-byte tamper rejection, and emit provenance attestations. CI runs the offline protocol and transport tests; live Telegram interoperability runs separately using any consenting caller-owned Telegram client harness.

## Author

Created and maintained by [KiaroSama](https://github.com/KiaroSama) (`Kiaro.Sama.Dev@gmail.com`).

## License

Copyright (C) 2026 KiaroSama. Licensed under the GNU General Public License v3.0 or later; see [LICENSE](LICENSE).

## Donate

If this project helps you, donations are appreciated.

| Currency | Network | Address |
| --- | --- | --- |
| Bitcoin (BTC) | Bitcoin | `bc1qmth5m03pu5hujw5xw5jmywam3jj3sqwqupesdt` |
| USDT, BNB, USDC, etc. | BEP20 | `0x0Bd0BA443a8B9cf15922bf7f0Bb0a4b495fD06Ef` |
| USDT, TRX, USDC, etc. | TRC20 | `TWBA3xFTqgZAeAYMxqo85xWnzvty3DcAhw` |
| Ethereum (ETH) | ERC20 | `0x0Bd0BA443a8B9cf15922bf7f0Bb0a4b495fD06Ef` |
| TON | TON | `UQCN8Umo_OfOWqImZetQsrNStPcmLkMAKajFyiCOhso23NDb` |
| Litecoin (LTC) | LTC | `ltc1qntqnnrunadurnw4cshv3qgspywrueyyeyngwuy` |
| Solana (SOL) | Solana | `7B2wkczUjmkDhETwQuknBL8sUsbuV7nErxc317TmQuwR` |
| Polygon (POL) | Polygon | `0x0Bd0BA443a8B9cf15922bf7f0Bb0a4b495fD06Ef` |
