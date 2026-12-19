# Rust migration and current execution evidence

The immutable Python baseline is commit
`d53c7c21574ac404e01b8c3535b0d0fcfa25a193`. It collected **1851 cases**,
including parametrization and explicitly gated live cases. `legacy-cases.json`
retains those original identities and maps each to one distinct native Rust
scenario. The individual `*-mappings.json` ledgers partition those mappings;
`rust-cases.json` records the 1851 mapped native identities.

The mapped integration scenarios are executable `tests/rust_*.rs` entry points,
with supporting fixtures and helper modules. A helper function or JSON mapping
alone is not an executed test. The restored suites retain unit/regression,
async/lifecycle, property/stateful, independent crypto/schema/export oracle,
source/Git installed-consumer, SDK boundary, and opt-in real-peer scenarios.
The subsequent core, native, and regression suites remain enabled alongside them.

## Two different checks

`Numera-Grammers-Secret-Chat migration-audit --require-complete` verifies the historical mapping: all 1851
legacy cases have distinct native identities, the owner ledgers agree, and every
mapped test remains in the current executable inventory. The verifier checks
explicit replacements for six moved tests without rewriting their archived
names. This check does not establish that any test has run.

`Numera-Grammers-Secret-Chat matrix-evidence` verifies Cargo execution logs against
`current-rust-cases.json`, the separate inventory of the current source. It checks
all seven declared native CI legs, exact identities, per-suite counts, summaries,
failures, duplicate identities, and allowed ignores. A missing suite, unexpected
skip, incomplete artifact, extra test, or unreported test failure rejects the
matrix. The current inventory must be reviewed when tests are intentionally added
or changed; CI never regenerates it from a possibly incomplete run.

```sh
cargo test --locked --all-targets --all-features -- --test-threads=2
cargo test --locked --doc --all-features
bin/Numera-Grammers-Secret-Chat migration-audit --require-complete
bin/Numera-Grammers-Secret-Chat matrix-evidence /path/to/downloaded-seven-leg-records
```

On Windows, run `bin/Numera-Grammers-Secret-Chat.exe` for the two CLI commands.

The default evidence policy is the bundled current inventory. An explicit
`--current-manifest PATH` selects a separately reviewed current inventory.
`--manifest PATH` retains the historical 1851-case policy plus its native
supplemental cases for archived records; it is not the current CI policy.

The required **Rust CI** job downloads the seven `rust-*` log artifacts and the
Linux verifier package from the same workflow run, verifies the package hashes,
and runs both checks. This makes the gate apply to the final tested commit rather
than to an ancestor or to a green component subset.

## Explicit live and platform boundaries

Ten cases in `tests/rust_live_interop.rs` and two in
`tests/live_interop_harness.rs` are live Telegram entry points and are explicitly
ignored in normal CI. Their credential parsers, offline protocol vectors, and
local transport fixtures execute normally. The ignored cases are not reported as
passed or used as evidence of a new real-account run. Live testing uses
a consenting caller-owned Telegram client with controlled accounts; see the [interoperability procedure](../docs/interop-testing.md).

The current inventory includes unit tests for the binary entry point
`src/bin/Numera-Grammers-Secret-Chat.rs`. Both Windows legs omit the same 19 tests at
compile time; the manifest lists them under `platform_excluded`. Windows also
collects and explicitly ignores three Unix
filesystem contracts: owner-only permissions, symlink privileges, and directory
sync behavior. A collected ignore cannot count as a compile-time exclusion.
CI checks the four `numera_grammers_secret_chat` documentation examples separately.

Independent reference encoders emitted the historical expected vectors before
removal of the old implementation. Project corrections and upstream updates use
explicit reviewed overlays rather than silently replacing those baseline
expectations. The burned official-client capture is historical evidence.
