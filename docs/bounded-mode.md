# Bounded custody mode

`Numera Grammers Secret Chat` implements bounded custody through
`custody::CustodyStorage`, `CustodyLimits`, and `PauseReason` in
[custody/mod.rs](../src/custody/mod.rs) paired with `manager::SecretChatManager`.

## Data model and limits

`CustodyLimits` bounds retained message count, total stored bytes, and maximum retention age.

| Field | Default | Hard ceiling |
| --- | ---: | ---: |
| `max_retained_messages` | 512 | 4096 |
| `max_stored_bytes` | 4 MiB | 64 MiB |

Limits must be positive. Reaching count or byte capacity preserves all retained payloads and pauses the chat instead of evicting pending obligations.

## Owner binding, pause, and resume

- Durable custody storage binds to the authenticated authorization identity so another account cannot mix or overwrite records.
- Pausing preserves keys and pending queues locally without remote discard. Sweeps pause over-budget chats without eviction or auto-resume.
- Resuming fails closed when an irreversible missed-ingress pause reason is recorded.

## Persistence boundaries

All writes use exclusive staging files, flushing, atomic replacement without an unlink gap, and cooperative empty-lockfile verification. Encrypted custody files hold retained payloads; callers must protect parent directory permissions and store encryption keys separately.
