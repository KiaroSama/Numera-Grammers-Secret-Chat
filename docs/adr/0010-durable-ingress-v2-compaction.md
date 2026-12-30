# 0010. DurableIngress v2 compact encoding, applied-batch compaction, and explicit paused-chat retirement

- Status: accepted
- Date: 2026-12-30

## Context

Under `StrongSecretChatManager`, two structural limits remained after batching optimizations:

1. A single long-paused chat can hold a batch containing one deferred row alongside dozens of already-applied updates, preventing batch pruning until the global 4 MiB ledger limit blocks healthy chats on the same account.
2. Version 1 `Ledger` JSON serialized binary `SecretRecord` fields inside `IngressBatch` and `InputReceipt` as hex objects, inflating inner ledger size before outer AES-256-GCM encryption.

## Decision

1. **v2 compact base64 encoding:** `Ledger` version `2` encodes `checkpoint`, `IngressBatch` binary fields (`envelope`, `request`, `before`, `after`, `output`), and `InputReceipt::envelope` as compact single-layer base64 strings. Deserialization continues to accept existing version `1` hex `SecretRecord` ledgers seamlessly.
2. **Safe applied-batch compaction:** `DurableIngress::compact_applied_batches` strips already-applied updates from partially applied batches (keeping every unapplied update and its peers, resetting `cursor = 0` and `applied = {}`, and clearing redundant `envelope`/`request`/`before`/`after` bytes while setting `compacted = true`). It never evicts unapplied deliveries and preserves `id`, `identity`, `created_ms`, and `receipt_frontier`.
3. **Explicit operator retirement:** `StrongSecretChatManager::retire_paused_chat_ingress(chat_id)` refuses unless `chat_id` is already paused. Inside one atomic `Core::persist` transaction, it marks `chat_id` permanently non-resumable (`control.lost = true` in `custody/v1`) and marks every pending ingress row targeting `chat_id`, then prunes completed batches.

## Consequences

- Existing v1 ingress stores open without migration and compact automatically on subsequent persists.
- Unapplied obligations are never silently evicted; unblocking an account stalled by an abandoned paused chat requires an explicit operator call that records non-resumability atomically.
- `DurableIngress::ledger_diagnostics` and `StrongSecretChatManager::ingress_diagnostics` expose structural counts, per-chat deferred row counts, and oldest batch age without exposing message content.
