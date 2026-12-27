# Transfer Throughput and Streaming I/O Benchmark (`v1.0.1`)

Measured with `fast-anything` (`scan`, 7 runs each, Windows x64, Rust `1.101.0`, unoptimized test profile so runtime differences reflect real buffer/dispatch and allocation overhead).

| Workload | Version | Session ID | Runs | Median Time | Delta |
| --- | --- | --- | --- | --- | --- |
| `files::primitive_tests::encrypt_decrypt_and_stream_roundtrip` (`8 MiB` + 7 B) | `v0.9.11` | `my58ju6r-3dc0d7b0e1` | 7 | `0.9478434 s` | historical baseline (`1.100.1`) |
| `files::primitive_tests::encrypt_decrypt_and_stream_roundtrip` (`8 MiB` + 7 B) | `v1.0.0` | `my59byct-64753d54da` | 7 | `0.2832441 s` | 3.35x faster vs `v0.9.11` |
| `files::primitive_tests::encrypt_decrypt_and_stream_roundtrip` (back-to-back, warm cache) | `v1.0.0` | `my6h01ta-b439cddcf0` | 7 | `0.2541273 s` | `1.101.0` baseline |
| `files::primitive_tests::encrypt_decrypt_and_stream_roundtrip` (back-to-back, warm cache) | `v1.0.1` | `my6h05ve-3482048d90` | 7 | `0.2545299 s` | parity (+0.16%) |
| `files::primitive_tests::streaming_decrypt_saver_roundtrip_and_failure_cleanup` | `v1.0.0` | `my6gk3ej-bd18d4be2f` | 7 | `0.0461048 s` | `1.101.0` baseline |
| `files::primitive_tests::streaming_decrypt_saver_roundtrip_and_failure_cleanup` | `v1.0.1` | `my6gyz2z-9526d73dcc` | 7 | `0.0437649 s` | **-5.1%** |
| `ported::crypto::tests::preserves_padding_and_rejects_short_frame` | `v1.0.0` | `my6gk6o7-3c89f4c661` | 7 | `0.0168023 s` | `1.101.0` baseline |
| `ported::crypto::tests::preserves_padding_and_rejects_short_frame` | `v1.0.1` | `my6gz2l0-b32336bd24` | 7 | `0.0162286 s` | **-3.4%** |
| `crypto::tests::encrypt_and_decrypt_frame_single_alloc_roundtrip` (`0..65536` B, both directions) | `v1.0.1` | `my6gz6e2-b457201de9` | 7 | `0.0259721 s` | new single-alloc check |

Note: earlier cold-cache single runs of `encrypt_decrypt_and_stream_roundtrip` (`my6gjnrb-b20977a7e9` `0.9621484 s` vs `my6gyuc7-c6ee31b03c` `1.1138016 s`) reflected OS/disk cache variance; back-to-back warm runs above confirmed zero regression on the file streaming path.

## Structural Improvements in `v1.0.1`

- **Single-allocation MTProto framing (`src/crypto.rs`):** `encrypt_frame` allocates the final frame buffer once (`3 -> 1` allocations) and encrypts `&mut frame[HEADER_LENGTH..]` in place; `decrypt_frame` shifts plaintext in place (`2 -> 1` allocations), zeroizes trailing padding bytes, and truncates before returning.
- **Global per-manager `TransferLimiters` (`src/media/config.rs`):** Shares one upload semaphore and one download semaphore across overlapping single-file and batch transfers so total concurrent part RPCs stay capped at `upload_workers` / `download_workers` (avoiding `4 * 8 = 32` concurrent RPC bursts). Upload permits are acquired before locking `parts` or allocating `512 KiB` buffers; download permits wrap only the RPC inside `fetch_chunk_with_retry`.
- **Cold zero-secret RPC diagnostics (`src/media/retry.rs`):** Adds a `#[cold]` `tracing::warn!` helper on exhausted retries, `Ok(false)` replies, or fatal errors with zero impact on the hot success path.
- **Bounded pure-Rust media sniffing (`src/media/mp4.rs`, `src/ogg.rs`):** Walks up to 64 MP4 top-level boxes skipping `mdat` via seek (`moov <= 4 MiB`), and inspects only the trailing `<= 64 KiB` for `> 8 MiB` Ogg Opus voice-note duration.

## Structural Improvements Carried from `v1.0.0`

- **`CipherReader::refill` chunk size (`64 KiB` -> `512 KiB`):** Matches Telegram's `PART_SIZE`, reducing blocking-pool `spawn_blocking` dispatches per upload by **8x**.
- **`files::{encrypt_file, decrypt_file}` buffer (`64 KiB` -> `256 KiB`):** Reduces read/write syscall count by **4x** for synchronous encryption and decryption paths.
- **Single-pass `StreamingDecryptSaver`:** Decrypts ordered incoming chunks straight into one atomic temp file and calls `sync_all` once (**50% less disk I/O** on large downloads).
- **Balanced concurrent part workers (`TransferConfig`):** Keeps part/chunk `0` sequential first, then runs up to **8** concurrent upload/download workers (clamped `1..=16`) with a bounded `4 MiB` sliding-window reorder buffer.

## Reproducing Locally

```powershell
cargo test --locked --lib --no-run
fast-anything scan --json -- <test-exe> "files::primitive_tests::encrypt_decrypt_and_stream_roundtrip" --exact --nocapture
```
