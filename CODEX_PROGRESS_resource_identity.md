# Resource Identity Progress

Updated: 2026-05-16

## Phase Status

- Phase 0: Complete. Old Andersen code remains untouched; resource identity lives under `src/analysis/resource/`.
- Phase 1: Complete. Core resource, place, operation, escape, warning, and query types are implemented and unit tested.
- Phase 2: Complete. Type and call classifiers cover std locks, atomics, channels, wrappers, constructors, lock calls, atomic calls, channel calls, unwrap/expect, clone, deref, and thread spawn.
- Phase 3: Complete. `StructResourceIndex` models struct-field resources and supports shared-ADT summaries.
- Phase 4: Complete. `GlobalResourceIndex` models static/global resources and local flow attaches static resource identities when exposed by MIR.
- Phase 5: Complete. `LocalResourceFlow` tracks direct resources, contained resources, guard sources, borrow origins, operations, escapes, warnings, and method calls.
- Phase 6: Complete. MIR place lowering covers locals, fields, derefs, indexes, downcasts/opaque casts, and unknown fallback.
- Phase 7: Complete. Assignment transfer covers use/copy, borrows, reborrows via deref resolution, aggregates, closure captures, field movement, casts, unary/binary propagation, and thread-local refs.
- Phase 8: Complete. Terminator call summaries create local resources, wrap/clone handles, propagate lock results through unwrap/expect, record lock/atomic/channel operations, record thread escapes, and warn on unknown resource calls without assuming `dest = arg0`.
- Phase 9: Complete. Class-B self-field matching creates `StructField` resource origins for shared receiver methods.
- Phase 10: Complete. ADT shared-method summaries and shared-ADT lock-order risk detection are implemented.
- Phase 11: Complete. Lock operations can be grouped by `ResourceId`.
- Phase 12: Complete. ADT/shared-method lock-order conflicts are reported as possible lock-order cycles.
- Phase 13: Complete. Unit tests cover local mutex locks, Arc clone propagation, struct-field locks, ADT lock-order risk, static mutex identity, atomic grouping, mpsc endpoint grouping, thread escape, unknown alias comparison, and top-level query APIs.

## Verification

- `cargo test` passed: 92 tests.
- `bash scripts/gen_all_toy_json.sh` passed and skipped `toys/reth`.
- `python3 scripts/check_all_toy_json.py target/lockbud-json/toys` passed: 24 toy JSON files validated.

## Recheck 2026-05-17

- Added inter-method struct-field lock-order edges so callers holding a field lock across a method call contribute `held -> callee lock` order constraints.
- `toys/conflict-inter` now emits a `LockOrderCycle` for `conflict_inter::Foo`: `mu1 -> rw1` through `std_mutex_1 -> std_rw_2`, and `rw1 -> mu1` through `std_rw_1 -> std_mutex_2`.
- `cargo test` passed: 95 tests.
- `cargo build` passed.
- `bash scripts/gen_all_toy_json.sh` passed and skipped `toys/reth`.
- `python3 scripts/check_all_toy_json.py target/lockbud-json/toys` passed: 25 toy JSON files validated.
- `git diff --check` passed.

## Recheck 2026-05-16

- `cargo test` passed: 92 tests.
- `git diff --check` passed.
- `bash scripts/gen_all_toy_json.sh` passed and skipped `toys/reth`.
- `python3 scripts/check_all_toy_json.py target/lockbud-json/toys` passed: 24 toy JSON files validated.
- Individual `toys/reth` package check passed:
  - `reth-metrics`: `LOCKBUD_TARGET_CRATE=reth_metrics RUSTC=target/debug/lockbud-stable cargo check --manifest-path toys/reth/crates/metrics/Cargo.toml`
  - `reth-tasks`: `LOCKBUD_TARGET_CRATE=reth_tasks RUSTC=target/debug/lockbud-stable cargo check --manifest-path toys/reth/crates/tasks/Cargo.toml`
- `reth-tasks` emitted real resource output: 123 functions, 15 operations, 5 escapes, and 2 warnings. Observed resource events include channel creation, thread spawn/capture, atomic load/fetch operations, mutex lock/drop, and unknown-call escapes for `Once`/`OnceLock`.

## Notes

- JSON-facing output remains deterministic by sorting resource labels and JSON resource IDs during report generation.
- No blocker file was written because the plan is complete.

## Live Session Recheck 2026-05-18

- Extracted live-session protocol, diagnostics, cache, TCP server, and session dispatch into dedicated modules.
- Preserved existing demo behavior by making `LOCKBUD_MODE=oneshot` the default; `LOCKBUD_MODE=server` starts the live `TyCtxt` session.
- Added structured JSON methods for `ping`, `session.info`, `sync_adts`, `function.search`, `diagnostics.run`, `cache.summary`, `mcp.tools`, and `exit`.
- Updated `lockbud_client` to decode structured protocol errors.
- `cargo check --bin lockbud_client` passed.
- `cargo check --bin lockbud-stable` passed.
- `cargo test` passed: 95 tests.
- `cargo build --bin lockbud-stable` passed.
- `bash scripts/gen_all_toy_json.sh` passed and skipped `toys/reth`.
- `python3 scripts/check_all_toy_json.py target/lockbud-json/toys` passed: 25 toy JSON files validated.
- `cargo metadata --manifest-path toys/reth/Cargo.toml --no-deps --format-version 1` passed; full live-server reth smoke could not be completed in this sandbox because localhost TCP bind is denied.
