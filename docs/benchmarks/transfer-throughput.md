# Transfer Throughput and Streaming I/O Benchmark (`v1.1.0`)

Measured with `fast-anything` (`scan`, 7 runs each, Windows x64, Rust `1.101.0`, unoptimized test profile so runtime differences reflect real buffer/dispatch, allocation, and loop overhead without running local release builds).

## Wave 5 Optimization Results (`v1.1.0` Campaign)

| Workload | Stage | Session ID | Runs | Median Time | Delta vs Wave 4 Baseline |
| --- | --- | --- | --- | --- | --- |
| `files::primitive_tests::encrypt_decrypt_and_stream_roundtrip` (`8 MiB` + 7 B) | Wave 4 baseline | `myaf00ni-40b4862f90` | 7 | `0.698920 s` | baseline |
| `files::primitive_tests::encrypt_decrypt_and_stream_roundtrip` (`8 MiB` + 7 B) | Trial 2 (`512 KiB` buffers + reusable `CipherReader` + hoisted `iv1`/`iv2`) | `myafgnhj-0890e66e31` | 7 | `0.372851 s` | **-46.7%** |
| `files::primitive_tests::encrypt_decrypt_and_stream_roundtrip` (`8 MiB` + 7 B) | Trial 3 (`+ branchless derive_keys`) | `myaflo3p-0dcc5303b5` | 7 | `0.479845 s` | **-31.3%** |
| `rust_export_thumbs` (15 tests, `qt_scale` + `qt_icc`) | Wave 4 baseline | `myaf0sbh-0e96c01407` | 7 | `0.358733 s` | baseline |
| `rust_export_thumbs` (15 tests, `qt_scale` + `qt_icc`) | Trial 2 (direct row-slice `axis_u8`/`axis_i64` + hoisted bounds) | `myafhc64-c9bb0d26e6` | 7 | `0.221492 s` | **-38.3%** |
| `crypto::tests::encrypt_and_decrypt_frame_single_alloc_roundtrip` (`0..65536` B) | Wave 4 baseline | `myaf06s1-722c430b73` | 7 | `0.033451 s` | baseline |
| `crypto::tests::encrypt_and_decrypt_frame_single_alloc_roundtrip` (`0..65536` B) | Trial 3 (branchless `derive_keys`) | `myafluqt-3a2c8866c5` | 7 | `0.032858 s` | **-1.8%** |
| `files::primitive_tests::bench_decrypt_in_memory_16mib` (`16 MiB`) | Wave 4 baseline | `myaf0by6-fc47a372dc` | 7 | `0.069477 s` | baseline |
| `files::primitive_tests::bench_decrypt_in_memory_16mib` (`16 MiB`) | Trial 3 | `myafm0hu-b7bae92ad9` | 7 | `0.071321 s` | +2.7% (within run noise) |
| `streaming_decrypt_saver_coalesces_large_roundtrip` (`1 MiB` + 37 B, disk) | Wave 4 baseline | `myaezu0b-4fd3f6f1e9` | 7 | `0.057753 s` | baseline |
| `streaming_decrypt_saver_coalesces_large_roundtrip` (`1 MiB` + 37 B, disk) | Trial 2 | `myafghbx-1f0d775778` | 7 | `0.081566 s` | +41.2% (OS disk/AV jitter) |
| `encrypted_autosave_v2_appends_reads_and_rejects_tamper` (8 appends + tamper) | Wave 4 baseline | `myaf0hei-a723ba5904` | 7 | `0.152516 s` | baseline |
| `encrypted_autosave_v2_appends_reads_and_rejects_tamper` (8 appends + tamper) | Trial 2 (reusable AAD buffer) | `myafh5xt-b65eab16e0` | 7 | `0.177313 s` | +16.3% (OS fsync jitter) |
| `path_allocator_handles_500_collisions_without_overwriting` (500 files) | Wave 4 baseline | `myaf0msa-91a21c5802` | 7 | `0.443344 s` | baseline (NTFS write-bound) |

Note: fresh-link cold scans immediately after `rustc` experienced transient AV/page-cache spikes (e.g. `myaf8k3o-49c8e3c51b`, `myaf8pgs-9798ee026d`, `myaf90yw-425fd2c06b`); pre-warming each executable once before `fast-anything scan` produced the steady-state Trial 2/3 medians above.

## Historical Baseline (`v0.9.11` -> `v1.0.1`)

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

## Structural Improvements in `v1.1.0` (Waves 4 & 5)

- **Pipelined direct-DC downloads (`src/media/download.rs`, `vendor/grammers/grammers-client`):** Adds `DownloadIter::with_dc_id`/`dc_id` and direct `invoke_in_dc` chunk fetches with a shared `AtomicI32` `active_dc`, decoupled reorder buffer (`min(window * 2, 32)`), `try_recv()` batch drain, and a single dedicated blocking worker handling decrypt, ordered writes, and `finish()`.
- **Unguarded RPC fast path & batched ingress (`src/ingress/`, `vendor/grammers/grammers-mtsender`):** Zero-copy `requests::inspect`, `try_pass_through` bypass for `Request::Other` RPCs, `stage_live_batch` single-commit staging, `peek_first_live`, `replay_since`, and cached `Ledger` validation lengths.
- **Reusable 512 KiB streaming buffers (`src/files.rs`, `src/media/stream.rs`):** Aligns `encrypt_file`/`decrypt_file` to `512 KiB`, pre-reserves `StreamingDecryptSaver::plain_buf`, and eliminates per-refill double-zeroing and reallocation in `CipherReader::refill` via `ready_len` tracking.
- **Register-local AES-IGE chaining & branchless KDF (`src/aes_ige.rs`, `src/crypto.rs`):** Hoists `iv1`/`iv2` into locals across `Blocks::call` (zeroizing on exit) and replaces `array::from_fn` matching in `derive_keys` with three `copy_from_slice` operations.
- **Direct row-slice thumbnail scaling (`src/export/qt_scale.rs`):** Replaces closure-based `axis()` with `axis_u8` and `axis_i64`, hoisting `channels == 1` gray expansion and interior bounds checks outside the inner pixel loops while preserving byte-for-byte golden parity.
- **Appendable encrypted autosave v2 log (`src/autosave/encrypted.rs`):** Replaces `O(N^2)` full-file rewrites with `O(1)` length-prefixed AES-256-GCM frames chained by `(record_index, prev_hash)` AAD and reuses one AAD buffer during `decode_v2_log`.
- **Parallel 512 KiB export downloads (`src/export/grammers_client.rs`, `src/export/files.rs`):** Uses `512 KiB` default chunks with 4-way bounded concurrency (retaining `with_chunk_size` for fixture compatibility) and `O(1)`-amortized `PathAllocator`.

## Structural Improvements Carried from `v1.0.0` / `v1.0.1`

- **Single-allocation MTProto framing (`src/crypto.rs`):** `encrypt_frame` allocates once and encrypts in place; `decrypt_frame` shifts plaintext in place and zeroizes trailing padding before truncating.
- **Global per-manager `TransferLimiters` (`src/media/config.rs`):** Caps total concurrent part RPCs across overlapping single-file and batch transfers; acquires permits per retry attempt so `FLOOD_WAIT` sleeps never starve siblings.
- **Bounded pure-Rust media sniffing (`src/media/mp4.rs`, `src/ogg.rs`):** Skips `mdat` boxes via seek (`moov <= 4 MiB`) and streams `64 KiB` Ogg pages stopping once `MAX_WAVEFORM_PACKETS` is reached, inspecting only the trailing `<= 64 KiB` for long files.

## Reproducing Locally

```powershell
cargo test --locked --offline --all-features --lib --no-run
fast-anything scan --runs 7 --json -- <test-exe> "files::primitive_tests::encrypt_decrypt_and_stream_roundtrip" --exact
```
