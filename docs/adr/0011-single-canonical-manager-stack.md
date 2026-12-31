# 0011. Single canonical manager stack and legacy removal

- Status: accepted
- Date: 2026-12-30 (Phase 2 completed in `v1.2.0` on 2026-12-31)

## Context

Earlier releases carried two parallel manager and storage hierarchies:

1. **Canonical stack:** `manager::SecretChatManager`, `manager::StrongSecretChatManager`, `storage::{Storage, FileStorage, EncryptedFileStorage}`, `custody::{CustodyStorage, TransientStorage, ProtectedFileStorage}`, and `ingress::{DurableIngress, EncryptedIngressStorage}`.
2. **Legacy v0.6 compatibility stack:** `runtime_modes::*`, `storage_backend::*`, `custody::store_core`, `ingress::controller`, `orchestration::custody`, and `protocol::retained_text`.

Maintaining both hierarchies doubled the surface touched by every security, durability, and media fix.

## Decision

1. **Phase 1 (`v1.1.0` — soft deprecation):** Marked public `runtime_modes` and `storage_backend` manager/store types with `#[deprecated(since = "1.1.0", ...)]` and published the 1-to-1 migration table in [integration-boundaries.md](../integration-boundaries.md).
2. **Phase 2 (`v1.2.0` — completed removal):** Removed the legacy stack (`runtime_modes`, `storage_backend`, `custody::store_core`, `ingress::controller`, `orchestration::custody`, `protocol::retained_text`, and legacy v0.6 `binding_migration` APIs). All integrations use the canonical stack.

## Migration matrix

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

## Consequences

- Integrations target one canonical stack with unified locking, durability, and media semantics.
- Several thousand lines of duplicated legacy code and tests are gone.
