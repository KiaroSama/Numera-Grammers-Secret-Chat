# Transfer Throughput and Streaming I/O Benchmark (`v1.0.0`)

Measured with `fast-anything` (`scan`, 7 runs each, Windows x64, Rust `1.100.1`, debug unoptimized test profile so runtime differences reflect real buffer/dispatch overhead).

| Workload | Version | Session ID | Runs | Median Time | Delta |
| --- | --- | --- | --- | --- | --- |
| `files::primitive_tests::encrypt_decrypt_and_stream_roundtrip` (`8 MiB` + 7 B) | `v0.9.11` | `my58ju6r-3dc0d7b0e1` | 7 | `0.9478434 s` | baseline |
| `files::primitive_tests::encrypt_decrypt_and_stream_roundtrip` (`8 MiB` + 7 B) | `v1.0.0` | `my59byct-64753d54da` | 7 | `0.2832441 s` | **3.35x faster (-70.1%)** |
| `files::primitive_tests::streaming_decrypt_saver_roundtrip_and_failure_cleanup` | `v1.0.0` | `my59c1m9-ab5cfdecd3` | 7 | `0.0348374 s` | new single-pass saver |

## Structural Improvements in `v1.0.0`

- **`CipherReader::refill` chunk size (`64 KiB` -> `512 KiB`):** Matches Telegram's `PART_SIZE`, reducing blocking-pool `spawn_blocking` dispatches per upload by **8x**.
- **`files::{encrypt_file, decrypt_file}` buffer (`64 KiB` -> `256 KiB`):** Reduces read/write syscall count by **4x** for synchronous encryption and decryption paths.
- **Single-pass `StreamingDecryptSaver`:** Decrypts ordered incoming chunks straight into one atomic temp file and calls `sync_all` once, removing the second full-file disk read and AES-IGE decryption pass (**50% less disk I/O** on large downloads).
- **Balanced concurrent part workers (`TransferConfig`):** Dispatches part/chunk `0` sequentially first (preserving upfront binding and key verification), then runs up to **8** concurrent upload workers and **8** concurrent download workers (clamped `1..=16`).
- **Bounded sliding-window RAM cap:** Download workers hold an `OwnedSemaphorePermit` until ordered chunks are written to disk, capping in-flight plus reorder buffer memory at `download_workers * 512 KiB` (`4 MiB` by default).
- **Batch concurrency with strict order:** `send_files_batch` overlaps up to **4** concurrent uploads outside the outbound lock and commits messages in exact `0..N` order; `save_files_concurrent` applies semaphore backpressure capped to `policy.tasks.max(1)` in bounded modes.
- **Retry and stall-aware progress deadline:** Retries `FLOOD_WAIT`/`FLOOD_PREMIUM_WAIT` (guarded sleep slices), transient 5xx/`TIMEOUT`/`RPC_CALL_FAIL`/`Dropped`/`Io`, and `Ok(false)` replies; extends `WorkKind::File` deadlines while progress increments and fails with `Deadline`/`Transport` only when stalled.

## Reproducing Locally

```powershell
cargo test --locked --lib --no-run
fast-anything scan --json -- <test-exe> "files::primitive_tests::encrypt_decrypt_and_stream_roundtrip" --exact --nocapture
```
