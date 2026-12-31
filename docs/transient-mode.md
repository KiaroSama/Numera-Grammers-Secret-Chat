# Transient mode

For transient custody, use `custody::ProtectedFileStorage` or `custody::TransientStorage`
with `manager::SecretChatManager` (`StoreMode::Transient` / `StoreMode::Protected`).

## Core guarantees

- Ordinary and service message payloads remain in RAM only; transient storage refuses disk persistence for message payloads.
- Outgoing messages select the protocol's current TTL under the chat-state lock when their sequence is reserved, after older pending sends drain. An authenticated peer TTL update received while a send waits applies to that new message, while a retry keeps its original ciphertext and TTL.
- Returned receive batches remain caller-owned; `SecretChatManager` exposes events through `drain_events`.
- On process restart, previously active transient chats are marked permanently suspended and cannot silently resume with missing volatile payloads.
- Subsequent sends or receives on a permanently suspended transient chat fail closed until explicitly closed or forgotten.

## Boundaries

In-memory custody reduces disk exposure and zeroizes key material on drop, but cannot protect against OS swap, crash dumps, or copies retained by caller code or external transports. Callers remain responsible for authorization, media/archive decisions, and transport-level `qts` acknowledgement.
