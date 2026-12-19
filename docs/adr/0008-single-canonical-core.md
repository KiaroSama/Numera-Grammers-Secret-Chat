# ADR 0008: One owner for each protocol and export operation

Status: Accepted (v0.8.0)

Scope: Internal convergence in `numera-grammers-secret-chat`. Public deprecations and removals still need maintainer approval.

## Context

The crate exposes both the original Rust compatibility stack and the managed Rust API. They sometimes implement the same operation independently. Recent fixes to frame limits, gap custody and JPEG decoding showed how easily those implementations can diverge. At the same time, callers can use public `protocol`, `ported`, storage and export paths directly. The two encrypted stores, plaintext and encrypted histories, and legacy JSON checkpoint formats cannot be treated as interchangeable.

## Decision

Keep compatibility signatures at their current paths. Move an operation only when the adapter can preserve its accepted inputs, output, errors, custody behavior and on-disk format.

| Surface | Canonical owner and compatibility boundary |
| --- | --- |
| Errors | `src/error.rs` owns managed errors. Keep `src/errors.rs` variants and fields at the compatibility boundary; map errors where an operation is shared. |
| Crypto, DH, framing, sequence and rekey | `src/crypto.rs`, `src/dh.rs`, `src/framing.rs`, `src/sequence.rs` and `src/rekey.rs` own managed protocol primitives. Keep validation and return-value translation in the `protocol::SecretChat` and `ported` adapters. Legacy zero-exponent DH and signed integer inputs remain unchanged. |
| Protocol and managers | `protocol::Protocol` and `manager::SecretChatManager` own managed protocol effects. `protocol::SecretChat` and `runtime_modes` retain their state, events and lifecycle contracts until adapters can demonstrate parity. |
| Storage | `src/storage/` owns strict identity decoding. `src/storage.rs` and `src/storage_backend/` keep their existing interfaces, format versions, locks and publication semantics. |
| Auto-save | `src/autosave/` owns history policy. `AutoSave` and `AutoSaveStore` retain separate plaintext and encrypted custody contracts. Reuse serialization guards, not storage formats or key policies. |
| Media | `src/media/` owns shared encrypted media operations. `media::v4` keeps its public types and return contracts while it adopts matching internal helpers. |
| Export | `src/export/` owns Telegram Desktop encoding and rendering reference behavior. `src/export_archive/` keeps its archive model, stages and publication rules. Both can use the native JPEG implementation without changing the public legacy oracle. |

## Internal convergence

The strict map helper retains the caller's original diagnostics and the point at which it checks duplicates. In particular, the legacy protocol checkpoint parses a duplicate value before rejecting the key; the other stores refuse a duplicate key before parsing its value. This changes neither serialized formats nor the 13 retained service-action representations.

The protocol facades share AES-IGE, message-key derivation, key fingerprints and the 2048-bit modular exponentiation with the native core. The legacy frame adapter still owns its length and padding checks, validation order and error strings. The legacy DH adapter uses the canonical configuration validator; its general signed arithmetic, zero-exponent behavior and caller-selected primality rounds remain part of the compatibility contract.

Legacy rekey shares collision resolution, thresholds, random IDs and wire counter transforms. The compatibility receive path and the JSON checkpoint adapter share neighbor checks and gap-window math. The two state representations retain their transition and replay rules. Legacy service actions serialize through the generated TL types and use the canonical action groups. The error-description adapter retains the frozen JSON fields and text, which differ from managed errors.

The media facade shares the file-key fingerprint and the streaming AES-IGE cipher. It retains its filename rules, destination naming and atomic publication behavior. The Desktop adapters share QUrl parsing and encoding, HTML link validation, supported Qt scaling and JPEG thumbnail generation. The thumbnail path uses the canonical decode budget. Legacy link scheme rules, port parsing, JPEG metadata and signed scale inputs keep their compatibility behavior. HTML text and byte-sliced handler attributes share escape rules; the byte path preserves split UTF-8 and the string path handles Unicode line separators.

`ported::temporary`, `ported::async_seam_proof` and the public protocol and Desktop module paths remain available. Desktop adapters are compiled only with the `desktop-export` feature, which is enabled by default.

## Consequences

Use exact-SHA CI and the existing MTProto/TDLib and Desktop byte oracles before claiming parity. Preserve public signatures, persisted format readers, and test identities during internal convergence. A future release may deprecate aliases after checking downstream imports, including downstream caller-owned applications. Removing a public facade or changing a persisted format needs a separate maintainer decision and an explicit migration; no removal schedule is approved here.

This decision preserves the explicit backend (ADR 0001), decryption failure events (0002), the MTProto 2.0 layer boundary (0003), two-key rekey retention (0004), serialized sends (0005), forwarding custody (0006), and transient payload refusal (0007).
