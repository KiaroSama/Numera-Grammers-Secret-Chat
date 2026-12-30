# 0009. Desktop export and maintenance tools are Cargo features

- Status: accepted; full dependency and CLI separation in v0.8.0
- Date: 2026-11-30

`default = ["desktop-export"]` keeps Telegram Desktop-compatible HTML and JSON export, bundled assets, and native JPEG encoding available to existing applications. The `auto-thumbs` feature (`dep:image` only, zero C `mozjpeg`) enables pure-Rust inline photo and audio-cover thumbnails independently of Desktop export, and `desktop-export` implies `auto-thumbs`. Use `default-features = false` for the pure-Rust headless library with no C toolchain or image decoder requirement. This keeps the secret-chat protocol, encrypted media, storage, and key visualization without the Desktop exporter.

The `tools` feature builds one maintenance binary, `Numera-Grammers-Secret-Chat`. It enables CLI-only dependencies and SDK bundling for `Numera-Grammers-Secret-Chat prepare-sdk`. Integration tests that invoke the executable require `tools` and use `CARGO_BIN_EXE_Numera-Grammers-Secret-Chat`.

The [Rust workflow](../../.github/workflows/rust.yml) runs full-feature tests and checks the headless library separately with `--no-default-features --lib`.
