# 0009. Desktop export and maintenance tools are Cargo features

- Status: accepted; full dependency and CLI separation in v0.8.0
- Date: 2026-11-30

`default = ["desktop-export"]` keeps Telegram Desktop-compatible HTML and JSON export, bundled assets, and native JPEG encoding available to existing applications. Use `default-features = false` for the pure-Rust headless library with no C toolchain requirement. This keeps the secret-chat protocol, encrypted media, storage, and key visualization without the Desktop exporter.

The `tools` feature builds one maintenance binary, `numera-grammers-secret-chat`. It enables CLI-only dependencies and SDK bundling for `Numera-Grammers-Secret-Chat prepare-sdk`. Integration tests that invoke the executable require `tools` and use `CARGO_BIN_EXE_numera-grammers-secret-chat`.

The [Rust workflow](../../.github/workflows/rust.yml) runs full-feature tests and checks the headless library separately with `--no-default-features --lib`.
