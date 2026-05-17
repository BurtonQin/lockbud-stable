# Lockbud Stable

Lockbud Stable is an experimental Rust static-analysis plugin built on
`rustc_public` MIR. It currently focuses on Rust-aware concurrency resource
identity analysis: tracking where synchronization resources are created, how
they move through values, where operations use them, and whether they escape to
closures, threads, or unknown calls.

The project is intentionally not a general pointer-alias analyzer. For normal
well-checked Rust MIR, concurrency analysis is usually more useful when it asks:

```text
Do these operations use the same Mutex, RwLock, Atomic, Condvar, or channel?
```

instead of:

```text
Do these arbitrary pointers alias?
```

## Current Status

This is research/prototype code. It can compile as a custom `rustc` wrapper and
run during `cargo check` for a target crate. The resource analysis can currently
collect and report:

- lock, try-lock, read-lock, write-lock, and unlock-by-drop operations
- atomic load/store/swap/compare-exchange/fetch operations
- channel creation, send, receive, and try-receive operations
- closure capture and `std::thread::spawn` escape facts
- returned resources and resources passed to unknown calls
- coarse warnings for unsupported or unsummarized calls

It also contains scaffolding for ADT-level shared-method summaries and lock-order
risk detection.

## Requirements

The repository pins its toolchain in `rust-toolchain.toml`:

```toml
[toolchain]
channel = "nightly-2026-02-07"
components = ["llvm-tools", "rustc-dev", "rust-src", "rustfmt"]
```

Install the pinned toolchain with rustup:

```bash
rustup toolchain install nightly-2026-02-07 \
  --component llvm-tools \
  --component rustc-dev \
  --component rust-src \
  --component rustfmt
```

You also need normal Cargo access to any dependencies used by the crate being
analyzed.

## Build

Build the plugin binary:

```bash
cargo build
```

For a release binary:

```bash
cargo build --release
```

Run the unit tests:

```bash
cargo test
```

Format before sending changes:

```bash
cargo fmt
```

## Usage

Lockbud Stable is run as a `RUSTC` wrapper for another Rust crate. The wrapper
receives Cargo's normal rustc arguments, lets rustc compile the crate, and runs
the resource analysis from `src/analysis/resource/`.

From this repository:

```bash
cargo build

LOCKBUD_TARGET_CRATE=lock_closure \
RUSTC="$PWD/target/debug/lockbud-stable" \
cargo check --manifest-path toys/lock-closure/Cargo.toml
```

Detection scope is configured with environment variables so Cargo/rustc args are
not polluted:

- `LOCKBUD_ANALYSIS_SCOPE=workspace`: analyze workspace crates only. This is the
  default. `LOCKBUD_SCOPE` is accepted as a shorter alias.
- `LOCKBUD_ANALYSIS_SCOPE=local-only`: analyze only the local target crate.
- `LOCKBUD_ANALYSIS_SCOPE=all`: include third-party dependency crates. This is
  usually noisy and not recommended.
- `LOCKBUD_ANALYSIS_SCOPE=custom`: analyze a local/workspace base plus an
  allowlist of third-party crates. Set `LOCKBUD_ANALYSIS_BASE=local-only` or
  `LOCKBUD_ANALYSIS_BASE=workspace`, then set
  `LOCKBUD_THIRD_PARTY_ALLOWLIST=crate_a,crate_b`.

`LOCKBUD_TARGET_CRATE` narrows the local target crate and is still supported.
The older `TARGET_CRATE_NAME` environment variable is also supported for
compatibility with `run_demo.sh`. For workspace scope, optional
`LOCKBUD_WORKSPACE_ROOTS=/path/one,/path/two` can mark path dependencies as
workspace crates when Cargo does not expose enough primary-package information.

The crate name is normalized by replacing `-` with `_`, matching rustc crate
names. For example:

```bash
LOCKBUD_ANALYSIS_SCOPE=local-only \
LOCKBUD_TARGET_CRATE=rwlock_read_write \
RUSTC="$PWD/target/debug/lockbud-stable" \
cargo check --manifest-path toys/rwlock-read-write/Cargo.toml
```

When the plugin finds resource activity, it prints diagnostics to stderr with the
`lockbud-resource:` prefix:

```text
lockbud-resource: crate=lock_closure functions=6 operations=23 escapes=17 warnings=2
lockbud-resource: function=lock_closure::two_closures::{closure#0}
  op=Lock bb=1 stmt=None resources=1
  op=UnlockByDrop bb=6 stmt=None resources=1
```

If Cargo reuses cached build artifacts, rustc may not run and the plugin will not
execute. Use `cargo clean` for the target crate when validating analyzer changes:

```bash
cargo clean --manifest-path toys/lock-closure/Cargo.toml
```

## Toy Validation

The `toys/` directory contains small crates used as smoke tests for the analyzer.
To check one toy:

```bash
cargo clean --manifest-path toys/lock-closure/Cargo.toml
LOCKBUD_TARGET_CRATE=lock_closure \
RUSTC="$PWD/target/debug/lockbud-stable" \
cargo check --manifest-path toys/lock-closure/Cargo.toml
```

To sweep the small toy crates:

```bash
for manifest in toys/*/Cargo.toml; do
  dir="${manifest%/Cargo.toml}"
  case "$dir" in
    toys/reth) echo "SKIP $dir"; continue ;;
  esac

  name=$(awk -F'"' '/^name = / { print $2; exit }' "$manifest")
  echo "CHECK $dir"
  cargo clean --manifest-path "$manifest" >/tmp/lockbud-toy-clean.log 2>&1
  LOCKBUD_ANALYSIS_SCOPE=local-only \
  LOCKBUD_TARGET_CRATE="$name" \
  RUSTC="$PWD/target/debug/lockbud-stable" \
  cargo check --manifest-path "$manifest"
done
```

`toys/reth` is a large external workspace and is usually skipped for quick local
validation.

## Code Structure

Top-level files:

- `src/main.rs`: rustc wrapper/plugin entrypoint. It filters the target crate,
  collects local MIR instances, runs `ResourceIdentityAnalysis`, and emits the
  current text report.
- `src/analysis.rs`: analysis module root and re-exports.
- `src/analysis/callgraph.rs`: call graph construction over MIR call
  terminators.
- `src/analysis/dataflow/`: generic dataflow analyses such as liveness,
  reaching definitions, and available expressions.
- `src/analysis/dominator.rs`: dominator and post-dominator utilities.
- `src/analysis/extension.rs`: MIR control-flow graph helpers.
- `src/analysis/pointsto/andersen.rs`: older Andersen-style pointer analysis.
  It is kept in the tree but is not the center of the resource analysis.
- `src/interest/`: older type-interest matching experiments. The current plugin
  binary does not wire this module.

Resource identity analysis:

- `src/analysis/resource/resource.rs`: resource identity types:
  `ResourceId`, `ResourceKey`, `ResourceKind`, `ResourceOrigin`, confidence, and
  atomic/channel classifications.
- `src/analysis/resource/handle.rs`: handle categories such as mutex guards,
  rwlock guards, channel endpoints, access modes, and release rules.
- `src/analysis/resource/classifier.rs`: layered type/function classifier
  scaffolding. Exact DefId-based classification is the intended direction;
  current matching still uses name heuristics as fallback.
- `src/analysis/resource/operation_summary.rs`: declarative operation-summary
  model for future call-transfer rules.
- `src/analysis/resource/place.rs`: abstract MIR place model.
- `src/analysis/resource/operation.rs`: observed resource operation events.
- `src/analysis/resource/escape.rs`: resource escape facts.
- `src/analysis/resource/warning.rs`: analysis warnings.
- `src/analysis/resource/local_flow.rs`: local resource propagation maps,
  transfer rules, operation recording, escape recording, and unit tests for the
  first resource scenarios.
- `src/analysis/resource/global_index.rs`: static/global resource index.
- `src/analysis/resource/struct_index.rs`: struct-field resource index.
- `src/analysis/resource/summary.rs`: grouping helpers and ADT-level summary
  types.
- `src/analysis/resource/query.rs`: resource-set comparison, including
  `MustSame`, `MaySame`, `MustDifferent`, and `Unknown`.
- `src/analysis/resource/analysis.rs`: MIR body traversal and call-summary
  application.

## What It Can Achieve

The current implementation is useful for building evidence about concurrency
resource use:

- Identify local resources constructed with known constructors, such as
  `Mutex::new`, `RwLock::new`, `Atomic*::new`, `Condvar::new`, `Barrier::new`,
  `Once::new`, and `OnceLock::new`.
- Propagate resources through moves, copies, borrows, wrapper construction,
  clone-like calls, tuple/aggregate fields, and closure captures.
- Connect `Mutex::lock`, `RwLock::read`, `RwLock::write`, atomic operations,
  channel operations, and thread spawn calls back to the resource sets currently
  known at the receiver.
- Mark resources as captured by closure, sent to thread, returned, stored in
  struct fields, or passed to unknown calls.
- Group operations by resource identity in unit-level APIs.
- Provide a foundation for ADT-level checks such as "shared-reference methods on
  the same struct acquire fields in conflicting order."

## Gotchas and Limitations

This analyzer is not yet a sound concurrency verifier.

- Type and function classification is still mostly string/name based. This can
  be confused by aliases, re-exports, wrapper types, user-defined primitives, or
  names that merely contain words like `Mutex`.
- Exact `DefId`/stable identity classification is planned but not implemented
  as the primary classifier.
- Unknown calls do not invent general alias edges and do not assume the return
  value aliases argument 0. They record escape/warning facts instead.
- The old Andersen analysis remains in the repository, but the resource analysis
  is not built around it.
- The current report is stderr text, not a stable JSON or SARIF output format.
- Cargo caching matters. If a crate is already fresh, Cargo may not invoke rustc,
  so the plugin will not run.
- The resource model is conservative around unsupported MIR forms. It should add
  warnings/TODOs rather than panic, but coverage is still incomplete.
- Async runtimes, parking_lot, crossbeam, tokio, and flume are only partially
  represented in the classifier scaffolding.
- ADT shared-method analysis is present as data structures and first detector
  logic, but it is not yet a polished end-user report.
- The analysis operates on MIR available through the current `rustc_public` API,
  so changes in nightly Rust can break it.

## Development Notes

When changing the resource analysis, use this minimum loop:

```bash
cargo fmt
cargo check
cargo test
cargo build
```

Then run at least one toy through the rebuilt plugin:

```bash
cargo clean --manifest-path toys/lock-closure/Cargo.toml
LOCKBUD_TARGET_CRATE=lock_closure \
RUSTC="$PWD/target/debug/lockbud-stable" \
cargo check --manifest-path toys/lock-closure/Cargo.toml
```

Keep changes scoped. Do not delete the old Andersen module unless there is a
separate task for that migration.
