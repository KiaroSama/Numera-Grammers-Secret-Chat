# 0007. Transient payloads refuse rather than invent restart recovery

- Status: accepted

## Context

The default atomic mailbox/outbox/gap contract retains ordinary payloads. Operators
who need a no-payload-write, no-automatic-deletion boundary cannot persist ordinary
or service frames across process restarts.

## Decision

The explicit transient manager commits only validated protected protocol state,
keeping all ordinary and service frames in bounded RAM; the durable service-frame
bound is zero. Every stop, reconstruction, or required-state loss permanently
suspends affected chats, retaining their protected keys and counters without
automatic remote discard, sequence reset, or replacement messages.

## Consequences

This sacrifices recovery and availability for the requested no-payload-write and
no-automatic-deletion boundary. It is local nonparticipation, not an extension of
Telegram's protocol: an unsatisfiable Resend normally requires abort, and retained
previous keys in suspended chats do not satisfy normal PFS retirement. The caller's
existing grammers connection owns transport `qts` acknowledgement, which callbacks
cannot defer or undo. There is deliberately no resume or migration API; enabling
ordinary durable storage later does not recover lost content.

## Rust implementation note

Enforced by `StoreMode::Transient` / `StoreMode::Protected` in [storage.rs](../../src/storage.rs), [storage_backend/mod.rs](../../src/storage_backend/mod.rs) (`ProtectedFileStorage`), and the compatibility wrapper `runtime_modes::TransientSecretChatManager` in [runtime_modes/mod.rs](../../src/runtime_modes/mod.rs).
