# Live Telegram interoperability tests

With the owner's approval, run live server interoperability checks only with a consenting caller-owned Telegram client using the owner's active Telegram client sessions. Use a test chat and a consenting peer. Never copy authorization or session material to GitHub Actions or provide it through cloud secrets. Concurrent use can trigger `AUTH_KEY_DUPLICATED`, which means Telegram has invalidated the session.

Choose the checks needed for the change. For a text round trip, establish a secret chat, confirm the client receives the expected text, and verify the reply in the other direction. Record which checks ran, what each side observed, and whether cleanup succeeded. Keep session material, peer identifiers, and message contents out of the report. A text round trip does not verify media, TTL, read receipts, or rekeying.

The [Rust workflow](../.github/workflows/rust.yml) runs offline protocol, transport, and rekey vector tests automatically. Offline results do not count as live interoperability evidence. See [interoperability testing](interop-testing.md) for the CI coverage.
