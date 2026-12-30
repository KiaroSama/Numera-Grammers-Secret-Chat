# 0012. Distribution and `crates.io` publication strategy

- Status: accepted
- Date: 2026-12-30

## Context

`Cargo.toml` sets `publish = false` because the crate depends on three vendored path crates (`vendor/grammers/grammers-{client,mtsender,session}`) and pinned Codeberg git dependencies (`grammers-crypto`, `grammers-mtproto`, `grammers-tl-types`, `grammers-tl-gen`, `grammers-tl-parser`).

The local patches recorded in `vendor/grammers/local-patches.json` fall into two groups:

1. **General SDK fixes suitable for upstreaming to `Lonami/grammers`:** clock/monotonicity safety, SQLite `0o600` private permissions, `Update::Encryption` rescue handling, and parser safety fixes.
2. **Secret-chat-specific hooks:** `DurableIngressHook` pre-ack update interception in `grammers-mtsender`, `authorization_key_tag` exposure in `grammers-client`, and durable checkpoint helpers in `grammers-session`.

## Decision

Evaluate three concrete distribution options before changing `publish = false`:

- **Option A (preferred long-term):** Upstream group (1) fixes and minimal group (2) hook traits to `Lonami/grammers`, then depend on published `grammers` crates and enable `cargo publish`.
- **Option B (fallback if upstream rejects hooks):** Publish namespaced companion crates (`numera-grammers-{client,mtsender,session}`) on `crates.io` with full LGPL/MIT/Apache notices, then publish the root crate.
- **Option C (current baseline):** Retain `publish = false` with pinned Git tags, locked dependency metadata, and signed multi-target release archives verified against `docs/signing/publisher.json`.

## Consequences

- Option C remains the stable, verifiable baseline for `v1.1.0`.
- Revisit Option A whenever `Lonami/grammers` cuts a new minor release; adopt Option B only if downstream consumers require `crates.io` resolution and upstream hooks are declined.
