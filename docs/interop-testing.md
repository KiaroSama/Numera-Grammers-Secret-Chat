# Interoperability testing

## Offline vectors in CI

The [Rust workflow](../.github/workflows/rust.yml) automatically runs the offline protocol, transport, and rekey suites: `protocol_vectors`, `transport_establishment`, and `parity_rekey_restart_audit`. The suites cover MTProto framing and encryption, DH validation, sequence counters, replay handling, and rekey behavior across restarts. They use no Telegram credentials or network connection.

## Live Telegram testing

Run live server interoperability checks only with a consenting caller-owned Telegram client, using the owner's active Telegram client sessions. Keep those sessions out of GitHub Actions. Reusing an active authorization on a cloud runner can trigger Telegram's [`AUTH_KEY_DUPLICATED`](https://core.telegram.org/api/errors) error and revoke the session.

See [live Telegram tests](rust-live-tests.md) for scope and what to record.
