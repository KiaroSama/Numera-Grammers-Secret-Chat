# 0011. Single canonical manager stack and staged `v2.0` deprecation

- Status: accepted
- Date: 2026-12-30

## Context

The repository currently ships two parallel manager and storage hierarchies:

1. **Canonical stack:** `manager::SecretChatManager`, `manager::StrongSecretChatManager`, `storage::{Storage, FileStorage, EncryptedFileStorage}`, `custody::CustodyStorage`, `custody::TransientStorage`, and `ingress::{DurableIngress, EncryptedIngressStorage}`.
2. **Legacy v0.6 compatibility stack:** `runtime_modes::{PersistentSecretChatManager, BoundedSecretChatManager, TransientSecretChatManager, StrongSecretChatManager}`, `storage_backend::{SecretChatStore, MemoryStorage, FileStorage, ProtectedFileStorage}`, `custody::CustodyStore`, and `ingress::EncryptedIngressStore`.

Maintaining both hierarchies doubles the surface touched by every security, durability, and media fix.

## Decision

1. **Phase 1 (`v1.1.0` — soft deprecation):** Mark public `runtime_modes` and `storage_backend` manager/store types with `#[deprecated(since = "1.1.0", ...)]`, publish the 1-to-1 migration table in [integration-boundaries.md](../integration-boundaries.md), and keep all compatibility tests passing with zero API removals.
2. **Phase 2 (`v2.0.0` — removal):** After one full `v1.x` deprecation cycle, remove `runtime_modes::*`, `storage_backend::*`, `custody::CustodyStore`, `ingress::EncryptedIngressStore`, and legacy `ported::*` shims on a major release branch.

## Migration matrix

| Legacy compatibility API | Canonical replacement |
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

- New integrations target one canonical stack without losing compatibility during `v1.x`.
- `v2.0.0` can delete several thousand lines of duplicated code cleanly.
