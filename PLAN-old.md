# lockbud-stable — Implementation Plan

## Current State

The following foundations are already in place and working:

| Module | What exists |
|--------|-------------|
| `src/analysis/extension.rs` | `ControlFlowGraph`, `DominatorAnalysis`, `PostDominatorAnalysis` |
| `src/analysis/callgraph.rs` | Inter-procedural `CallGraph` (static calls, closure capture, drop) |
| `src/analysis/error.rs` | `Error` enum |
| `src/main.rs` | `rustc_public::run!` driver skeleton |

**Missing**: unit tests for all three analyses, and all of the concurrency-bug detection pipeline.

---

## Guiding Principles

1. **Each analysis is a pure data-structure transformation** — build it from a `Body`/`CallGraph` and expose a clean query API; keep it testable without the compiler driver.
2. **Layered dependency** — lower analyses are prerequisites for higher ones; implement in order.
3. **Every analysis ships with `#[cfg(test)]` unit tests** — tests use manually-constructed MIR-like graphs (petgraph `DiGraph`) so they run with `cargo test` without needing `rustc_private`.
4. **Soundy, not sound** — we accept some false negatives (e.g. dynamic dispatch, FFI) in exchange for low false-positive rates and compilable proofs.

---

## Layer 0 — Foundations (unit-tests for existing code)

### 0-A · Unit tests for `ControlFlowGraph`

File: `src/analysis/extension.rs` (`#[cfg(test)]` module)

Tests to write (using hand-built `DiGraph<usize, SuccessorKind>`):

| Test | What it checks |
|------|---------------|
| `test_cfg_linear` | 3-block linear chain → exits = [2] |
| `test_cfg_branch` | diamond (0→1, 0→2, 1→3, 2→3) → exits = [3] |
| `test_cfg_loop` | back-edge (0→1→2→1, 2→3) → exits = [3] |
| `test_cfg_unwind` | unwind edge tagged `SuccessorKind::Unwind` |
| `test_cfg_multiple_exits` | two `Return` blocks → exits has both |

### 0-B · Unit tests for `DominatorAnalysis`

Tests (same hand-built graphs):

| Test | What it checks |
|------|---------------|
| `test_dom_linear` | 0 dominates 1, 1 dominates 2 |
| `test_dom_diamond` | 0 dominates all; 1 does not dominate 3 |
| `test_dom_idom` | immediate dominator of 3 in diamond is 0 |
| `test_dom_strictly_dominates` | a node does not strictly dominate itself |

### 0-C · Unit tests for `PostDominatorAnalysis`

| Test | What it checks |
|------|---------------|
| `test_pdom_linear` | 2 post-dominates 0 and 1 |
| `test_pdom_diamond` | 3 post-dominates all |
| `test_pdom_multi_exit` | no single post-dominator when exits are disjoint |
| `test_pdom_ipdom` | immediate post-dominator of 0 in diamond is 3 |

### 0-D · Unit tests for `CallGraph`

Because `CallGraph` operates on `Instance` (a `rustc_public` type), we test it via integration with the driver (see §4-A Integration test harness) rather than pure unit tests.  However, we add a **builder** abstraction `CallGraphBuilder` so the graph topology can be tested separately using `u32` node IDs.

---

## Layer 1 — Intra-procedural Data Flow

### 1-A · `LiveVariableAnalysis`

**File**: `src/analysis/dataflow/liveness.rs`

**Algorithm**: classic backward bit-vector dataflow over the CFG.

```
gen[b]  = variables *used* in b before any definition
kill[b] = variables *defined* in b
live_in[b]  = gen[b] ∪ (live_out[b] − kill[b])
live_out[b] = ∪ live_in[s]  for s in successors(b)
```

**API**:
```rust
pub struct LiveVariableAnalysis {
    pub live_in:  Vec<BitSet<Local>>,   // indexed by BasicBlockIdx
    pub live_out: Vec<BitSet<Local>>,
}
impl LiveVariableAnalysis {
    pub fn new(cfg: &ControlFlowGraph, body: &Body) -> Self;
    pub fn is_live_at_entry(&self, local: Local, bb: BasicBlockIdx) -> bool;
    pub fn is_live_at_exit(&self, local: Local, bb: BasicBlockIdx) -> bool;
}
```

**Unit tests** (`#[cfg(test)]`):

| Test | Pattern |
|------|---------|
| `test_lv_linear_use_def` | `x = 1; use(x)` → x live before use |
| `test_lv_dead_after_def` | `x = 1; y = 2; use(y)` → x not live at exit |
| `test_lv_loop_back_edge` | variable used after loop → live on back-edge |
| `test_lv_phi_like` | join point: live if live on any predecessor path |

**Consumers**: Lock-guard lifetime (§3-A), atomicity evidence (§3-D).

---

### 1-B · `ReachingDefinitionAnalysis`

**File**: `src/analysis/dataflow/reaching_defs.rs`

**Algorithm**: forward bit-vector. Each "definition" is a `(Local, MirLocation)` pair.

**API**:
```rust
pub struct ReachingDefinitionAnalysis {
    pub in_:  Vec<BTreeSet<Definition>>,
    pub out_: Vec<BTreeSet<Definition>>,
}
impl ReachingDefinitionAnalysis {
    pub fn new(cfg: &ControlFlowGraph, body: &Body) -> Self;
    pub fn definitions_at(&self, local: Local, bb: BasicBlockIdx) -> Vec<&Definition>;
}
```

**Unit tests**:

| Test | Pattern |
|------|---------|
| `test_rd_single_def` | one assignment reaches all subsequent blocks |
| `test_rd_kill_redef` | redefinition kills previous def |
| `test_rd_branch_merge` | both branch defs reach the join |
| `test_rd_loop` | def inside loop reaches its own header (fixed point) |

**Consumers**: Taint analysis (§1-D), alias analysis (§2-A).

---

### 1-C · `AvailableExpressionAnalysis`

**File**: `src/analysis/dataflow/available_exprs.rs`

Used later to detect redundant atomic loads (a pattern in atomicity violations).

**Algorithm**: forward, intersection-based.

**API**:
```rust
pub struct AvailableExpressionAnalysis { ... }
impl AvailableExpressionAnalysis {
    pub fn new(cfg: &ControlFlowGraph, body: &Body) -> Self;
    pub fn is_available_at(&self, expr: &Rvalue, bb: BasicBlockIdx) -> bool;
}
```

**Unit tests**:

| Test | Pattern |
|------|---------|
| `test_ae_simple` | `x = a + b` available after assignment |
| `test_ae_killed_by_write` | writing `a` kills `a + b` |
| `test_ae_branch_intersect` | expr available only if available on both branches |

---

### 1-D · `TaintAnalysis` (forward, intra-procedural)

**File**: `src/analysis/dataflow/taint.rs`

Tracks which locals are **tainted by an atomic load** (or any configured source).  Used to detect atomicity violations: "atomic load result flows into atomic store without CAS protection."

**Algorithm**: forward bit-vector; taint sources are configured at construction.

**API**:
```rust
pub struct TaintAnalysis {
    pub tainted_at: Vec<BitSet<Local>>,  // tainted locals at each block entry
}
impl TaintAnalysis {
    /// `sources`: (bb, local) pairs that are initial taint sources
    pub fn new(cfg: &ControlFlowGraph, body: &Body, sources: &[(BasicBlockIdx, Local)]) -> Self;
    pub fn is_tainted(&self, local: Local, bb: BasicBlockIdx) -> bool;
}
```

**Unit tests**:

| Test | Pattern |
|------|---------|
| `test_taint_propagates` | taint flows through assignment |
| `test_taint_killed_by_sanitizer` | a CAS use clears taint (configurable) |
| `test_taint_branch_join` | tainted on either branch → tainted at join |
| `test_taint_no_false_spread` | unrelated local stays clean |

---

## Layer 2 — Pointer / Alias Analysis

### 2-A · `EscapeAnalysis`

**File**: `src/analysis/alias/escape.rs`

Determines which locals *escape* their defining function (via `Arc::new`, `&mut` params, return values, statics, closures capturing by reference).  A local "escapes" if it could be observed from another thread.

**Algorithm**: single-pass over the MIR body using `ReachingDefinitionAnalysis` + type inspection (`Arc<T>`, `&T` in `Send` position).

**API**:
```rust
pub enum EscapeReason { ReturnValue, ArcClone, ClosureCapture, StaticStorage, FfiCall }
pub struct EscapeAnalysis {
    pub escaped: HashMap<Local, Vec<EscapeReason>>,
}
impl EscapeAnalysis {
    pub fn new(body: &Body, reaching_defs: &ReachingDefinitionAnalysis) -> Self;
    pub fn escapes(&self, local: Local) -> bool;
}
```

**Unit tests**:

| Test | Pattern |
|------|---------|
| `test_escape_arc_new` | `Arc::new(x)` → `x` escapes |
| `test_escape_return` | local returned from fn → escapes |
| `test_escape_local_only` | local not returned or captured → does not escape |
| `test_escape_closure_capture` | closure capturing `&mut x` → `x` escapes |

---

### 2-B · `AliasAnalysis` (field-sensitive, flow-insensitive, intra)

**File**: `src/analysis/alias/alias.rs`

A simplified **Andersen-style** points-to analysis scoped to a single function body.  Each local maps to a set of abstract "allocation sites" (`AllocSite`).  Field projections are tracked as `(AllocSite, FieldPath)`.

**Limitations** (documented, not bugs): no interprocedural propagation; `dyn` calls not resolved; raw-pointer arithmetic treated as opaque.

**API**:
```rust
pub type AllocSite = MirLocation;           // where the value was created
pub struct AliasAnalysis {
    pub points_to: HashMap<Local, HashSet<AllocSite>>,
}
impl AliasAnalysis {
    pub fn new(body: &Body, reaching_defs: &ReachingDefinitionAnalysis) -> Self;
    pub fn may_alias(&self, a: Local, b: Local) -> bool;
    pub fn must_alias(&self, a: Local, b: Local) -> bool;
}
```

**Unit tests**:

| Test | Pattern |
|------|---------|
| `test_alias_no_alias` | two independent `Box::new` → no alias |
| `test_alias_copy` | `let b = a` → `b` aliases `a` |
| `test_alias_arc_clone` | `Arc::clone(&a)` → points to same allocation |
| `test_alias_field` | `a.field` vs `b.field` when `a` and `b` point to different allocs |

---

## Layer 3 — Concurrency-Specific Analyses

### 3-A · `LockSetAnalysis` (guard lifetime tracking)

**File**: `src/analysis/concurrency/lockset.rs`

**Goal**: For every program point in a MIR body, compute the set of lock guards that are *definitely held* and the set that are *possibly held*.

**Algorithm**:
- Forward dataflow over the CFG.
- `gen[b]` = lock calls whose return value (guard local) is live at block exit.
- `kill[b]` = guard locals whose liveness ends (drop / `mem::drop` / explicit unlock).
- "Definitely held" = intersection across all predecessors.
- "Possibly held" = union across all predecessors.
- Uses `LiveVariableAnalysis` to determine when a guard local is no longer live.

**Recognition**: Identify lock-acquiring calls by matching callee names against a known set:

```
std::sync::Mutex::lock          → MutexGuard
std::sync::RwLock::read         → RwLockReadGuard
std::sync::RwLock::write        → RwLockWriteGuard
parking_lot::Mutex::lock        → MutexGuard
parking_lot::RwLock::read       → RwLockReadGuard
parking_lot::RwLock::write      → RwLockWriteGuard
parking_lot::RwLock::read_recursive → RwLockReadGuard  (non-deadlocking)
spin::Mutex::lock               → SpinMutexGuard
spin::RwLock::read/write        → SpinRwLockGuard
tokio::sync::Mutex::lock.await  → TokioMutexGuard  (async guard)
```

**API**:
```rust
pub struct HeldGuard {
    pub local:    Local,
    pub resource: ResourceId,   // which lock primitive (see §3-B)
    pub mode:     LockMode,     // Read | Write | Exclusive
    pub acq_site: MirLocation,
}
pub struct LockSetAnalysis {
    pub definite: Vec<Vec<HeldGuard>>,  // [bb][guard]
    pub possible: Vec<Vec<HeldGuard>>,
}
impl LockSetAnalysis {
    pub fn new(cfg: &ControlFlowGraph, body: &Body, lv: &LiveVariableAnalysis) -> Self;
    pub fn held_at_entry(&self, bb: BasicBlockIdx) -> &[HeldGuard];
    pub fn held_at_exit(&self, bb: BasicBlockIdx) -> &[HeldGuard];
}
```

**Unit tests**:

| Test | Pattern |
|------|---------|
| `test_ls_acquire_release` | guard live → guard drops → empty set |
| `test_ls_nested` | `lock_a` then `lock_b` → both held |
| `test_ls_branch_definite_vs_possible` | lock acquired only on one branch → "possible" not "definite" |
| `test_ls_mem_drop_explicit` | `mem::drop(g)` → guard removed |
| `test_ls_reentrant_parking_lot_recursive` | `read_recursive` not in deadlock set |

---

### 3-B · `ResourceCollector`

**File**: `src/analysis/concurrency/resource.rs`

Walks all ADT definitions in the local crate and all `static` items to collect every concurrency primitive instance.  Produces the `Resource` catalog used by all later analyses.

**Algorithm**:
- Enumerate `all_local_items()` + `crate_statics()`.
- For each ADT field, recursively walk the field type tree.
- Match type paths against known primitive patterns (Mutex, RwLock, Condvar, Atomic*, Channel, UnsafeCell, etc.).
- Assign each a stable `ResourceId: u32`.

**Data model**:
```rust
pub enum ResourceOwner { AdtField { adt: AdtDef, field_path: Vec<FieldIdx> }, Static { name: String } }
pub enum ConcurrencyPrimitiveKind { Mutex, RwLock, Condvar, Atomic(AtomicTy), OnceLock, LazyLock, Once, Barrier, ChannelSender, ChannelReceiver, UnsafeCell, Cell, RefCell, RawPtr, NonNull, OtherInteriorMutable }
pub struct Resource { pub id: ResourceId, pub owner: ResourceOwner, pub kind: ConcurrencyPrimitiveKind, pub ty_pretty: String }
```

**Unit tests**: integration-style, run against toy crates via the driver harness (§4-A).

---

### 3-C · `LockOrderGraph` (inter-procedural deadlock detection)

**File**: `src/analysis/concurrency/lock_order.rs`

**Goal**: Detect **lock-order inversions** — situations where two methods acquire the same pair of locks in opposite orders, which can deadlock if called concurrently.

**Algorithm**:
1. For each method body, run `LockSetAnalysis`.
2. For every acquisition site where guard `G2` is acquired while guard `G1` is **definitely held**, record an edge `G1.resource → G2.resource` in the lock-order graph.
3. Propagate edges inter-procedurally through the `CallGraph` (callees inherit the caller's held set at the call site).
4. Detect **cycles** in the resulting directed graph using DFS (`petgraph::algo::is_cyclic_directed`).
5. Each cycle is a potential deadlock; report the cycle path with source spans.

**Detection cases covered by toys**:
- `toys/inter` — classical A→B / B→A inversion across two methods.
- `toys/conflict` — nested locks within the same struct.
- `toys/conflict-inter` — inversion across threads.
- `toys/lock-closure` — inversion inside thread closures.
- `toys/issue71` — inversion with `Arc`-wrapped locks across thread::spawn.
- `toys/static-ref` — double acquisition of a `lazy_static` Mutex.
- `toys/parking-lot-deadlock` — same lock acquired twice (non-reentrant).
- `toys/rwlock-read-write` — read then write on the same RwLock.
- `toys/recursive-no-deadlock` — `read_recursive` should NOT trigger.
- `toys/call-no-deadlock` — explicit `mem::drop` before re-acquisition should NOT trigger.
- `toys/wait-lock-no-deadlock` — guard passed by value, not double-acquired.

**Data model**:
```rust
pub struct LockOrderEdge {
    pub from:   ResourceId,
    pub to:     ResourceId,
    pub method: Instance,
    pub path:   Vec<MirLocation>,  // acquisition chain
    pub span:   Span,
}
pub struct LockOrderGraph {
    pub edges: Vec<LockOrderEdge>,
}
impl LockOrderGraph {
    pub fn build(call_graph: &CallGraph, lock_sets: &HashMap<Instance, LockSetAnalysis>) -> Self;
    pub fn cycles(&self) -> Vec<Vec<LockOrderEdge>>;   // each Vec is one cycle
}
```

**Unit tests** (graph-level, no compiler needed):

| Test | Pattern |
|------|---------|
| `test_log_no_cycle` | A→B only → no cycle |
| `test_log_simple_cycle` | A→B and B→A → one cycle |
| `test_log_self_loop` | A→A (reentrant non-reentrant lock) → cycle |
| `test_log_transitive` | A→B→C→A → one three-cycle |

---

### 3-D · `BlockingWhileHoldingAnalysis`

**File**: `src/analysis/concurrency/blocking.rs`

**Goal**: Detect when a blocking operation (channel recv/send, `thread::sleep`, `thread::join`, condvar wait) is performed while a lock guard is definitely held.

**Algorithm**:
- For each method, run `LockSetAnalysis`.
- For each `TerminatorKind::Call`, check if the callee is a known blocking operation.
- If any guard is "definitely held" at that call site, emit a `BlockingWhileHolding` warning.

**Known blocking calls**:
```
std::sync::mpsc::{Sender,SyncSender}::send  (sync_channel only)
std::sync::mpsc::Receiver::recv
std::thread::sleep
std::thread::JoinHandle::join
std::sync::Condvar::wait  (only if a *different* lock is held alongside)
tokio::time::sleep  (async)
```

**Toys**: `toys/condvar-struct` (`std_deadlock_wait`), `toys/condvar-closure` (`std_deadlock_wait`).

**Unit tests**:

| Test | Pattern |
|------|---------|
| `test_bwh_sleep_while_locked` | `thread::sleep` with guard alive → warning |
| `test_bwh_recv_while_locked` | `rx.recv()` with guard alive → warning |
| `test_bwh_no_guard_no_warn` | blocking call, no guard → clean |
| `test_bwh_condvar_own_lock_ok` | `cvar.wait(guard)` where guard IS the cvar's lock → not a warning |

---

### 3-E · `AtomicityViolationAnalysis`

**File**: `src/analysis/concurrency/atomicity.rs`

**Goal**: Detect **non-atomic read-modify-write** sequences: an atomic load result is used to compute a value that is then stored back, *without* using CAS/RMW operations — i.e. the check-then-act is not atomic.

**Algorithm**:
1. Find all `AtomicXxx::load` calls → mark result local as a **taint source**.
2. Run `TaintAnalysis` forward from each source.
3. Find all `AtomicXxx::store` calls.
4. If the *value* being stored is tainted by a load on the *same* resource, and there is no `compare_exchange`/`fetch_add`/etc. on that resource between the load and store that would "sanitize" the taint → emit `AtomicityEvidence`.

**Detection cases**:
- `toys/atomic-violation` — all four buggy patterns (`buggy_control_dep_bool`, `buggy_control_dep_i32`, `buggy_data_dep_i32`, `buggy_both_dep_i32`).
- `toys/atomic-violation-inter` — load in one function, store in another (via callgraph).
- `maybe_false_positive` in `toys/atomic-violation` — CAS protects the store, should NOT be flagged.

**Unit tests**:

| Test | Pattern |
|------|---------|
| `test_av_data_dep` | load → add → store on same atomic → violation |
| `test_av_control_dep` | load → branch → store on same atomic → violation |
| `test_av_cas_sanitizes` | load → CAS → no violation |
| `test_av_different_atomics` | load A, store B → no violation (different resources) |

---

### 3-F · `ChannelAnalysis` (channel deadlock / orphan)

**File**: `src/analysis/concurrency/channel.rs`

**Goal**:
1. **Channel deadlock**: a blocking `send` (on `sync_channel(0)`) before any receiver has been scheduled.
2. **Orphan receiver**: a `Receiver` exists but the corresponding `Sender` has been dropped before any send — `recv()` will block forever.

**Algorithm**: pattern-match on `std::sync::mpsc` API calls, track sender/receiver lifetimes using `LockSetAnalysis`-style liveness, check for:
- `tx.send(x)` where `tx` is a `SyncSender` (bounded=0) and `rx` is not yet alive in another thread context.
- `rx.recv()` where no live `tx` exists.

**Toys**: `toys/channel-deadlock`, `toys/channel-orphan`.

**Unit tests**:

| Test | Pattern |
|------|---------|
| `test_ch_sync_send_before_recv` | sync_channel(0), send before recv → deadlock |
| `test_ch_orphan_rx` | sender dropped, receiver waits → orphan |
| `test_ch_normal_async_channel` | unbounded channel → no warning |

---

## Layer 4 — Integration, Driver, and Reporting

### 4-A · Integration test harness

**File**: `tests/integration.rs` (or `tests/` directory with one file per toy)

- Each integration test calls `run_demo.sh toys/<name>` via `std::process::Command` and asserts that the stderr output contains (or does not contain) specific diagnostic strings.
- Tests are `#[ignore]` by default, run explicitly with `cargo test -- --ignored` or in CI.

Example:
```rust
#[test]
#[ignore = "requires compiled driver and toy crate"]
fn test_intra_deadlock_detected() {
    let out = run_analyzer("toys/intra");
    assert!(out.contains("lock-order inversion"));
}
```

### 4-B · `SharedAdtAnalyzer` — top-level orchestrator

**File**: `src/analyzer.rs`

Runs the full pipeline (Phases A–D from the README design) for a given crate:

```
Phase A: enumerate user-defined ADTs          → ResourceCollector
Phase B: find ADTs with &self methods         → CrateDef + DefKind queries
Phase C: collect instantiated types           → all_local_items + Instance
Phase D: check Sync trait impl                → trait_impls query
Phase E: collect method bodies + CFG/dominator
Phase F: run LockSetAnalysis per body
Phase G: build LockOrderGraph
Phase H: run BlockingWhileHoldingAnalysis
Phase I: run AtomicityViolationAnalysis
Phase J: run ChannelAnalysis
Phase K: serialize report
```

### 4-C · `Report` — structured JSON output

**File**: `src/report.rs`

Serializable (`serde_json`) report structure:

```rust
pub struct AdtReport {
    pub adt:                String,
    pub instantiated_ty:    String,
    pub sync_status:        SyncStatus,
    pub shared_methods:     Vec<String>,
    pub resources:          Vec<ResourceReport>,
    pub data_race:          DataRaceResult,
    pub deadlock:           DeadlockResult,
    pub atomicity_evidence: Vec<AtomicityEvidence>,
}
```

Output written to stdout as newline-delimited JSON (one object per ADT), allowing downstream tooling to parse it.

---

## Module File Tree (target state)

```
src/
├── main.rs                          ← driver entry point (unchanged interface)
├── analyzer.rs                      ← Phase A–K orchestrator  [NEW]
├── report.rs                        ← JSON report types       [NEW]
├── analysis.rs                      ← re-exports
└── analysis/
    ├── callgraph.rs                 ← existing
    ├── dominator.rs                 ← existing (move dom/pdom here)
    ├── error.rs                     ← existing
    ├── extension.rs                 ← existing (CFG + dom + pdom + unit tests)
    ├── dataflow/
    │   ├── mod.rs
    │   ├── liveness.rs              ← §1-A  [NEW]
    │   ├── reaching_defs.rs         ← §1-B  [NEW]
    │   ├── available_exprs.rs       ← §1-C  [NEW]
    │   └── taint.rs                 ← §1-D  [NEW]
    ├── alias/
    │   ├── mod.rs
    │   ├── escape.rs                ← §2-A  [NEW]
    │   └── alias.rs                 ← §2-B  [NEW]
    └── concurrency/
        ├── mod.rs
        ├── resource.rs              ← §3-B  [NEW]
        ├── lockset.rs               ← §3-A  [NEW]
        ├── lock_order.rs            ← §3-C  [NEW]
        ├── blocking.rs              ← §3-D  [NEW]
        ├── atomicity.rs             ← §3-E  [NEW]
        └── channel.rs               ← §3-F  [NEW]
tests/
└── integration.rs                   ← §4-A  [NEW]
```

---

## Implementation Order (strict dependency order)

```
Step 1   Layer 0    Unit tests for CFG, Dominator, PostDominator, CallGraph
Step 2   §1-A       LiveVariableAnalysis + unit tests
Step 3   §1-B       ReachingDefinitionAnalysis + unit tests
Step 4   §1-C       AvailableExpressionAnalysis + unit tests
Step 5   §1-D       TaintAnalysis + unit tests
Step 6   §2-A       EscapeAnalysis + unit tests
Step 7   §2-B       AliasAnalysis + unit tests
Step 8   §3-B       ResourceCollector
Step 9   §3-A       LockSetAnalysis + unit tests
Step 10  §3-C       LockOrderGraph + unit tests
Step 11  §3-D       BlockingWhileHoldingAnalysis + unit tests
Step 12  §3-E       AtomicityViolationAnalysis + unit tests
Step 13  §3-F       ChannelAnalysis + unit tests
Step 14  §4-B       SharedAdtAnalyzer orchestrator
Step 15  §4-C       Report / JSON serialization
Step 16  §4-A       Integration tests against toy crates
```

---

## Toy Crate Coverage Map

| Toy | Bug type | Detecting analysis |
|-----|----------|--------------------|
| `intra` | double-lock intra-proc | LockOrderGraph (self-loop) |
| `inter` | lock-order inversion | LockOrderGraph (cycle) |
| `conflict` | nested same-struct locks in wrong order | LockOrderGraph |
| `conflict-inter` | inversion across threads | LockOrderGraph |
| `lock-closure` | inversion inside closure | LockOrderGraph + CallGraph |
| `call-closure` | double-lock via closure call | LockOrderGraph |
| `issue71` | Arc-wrapped lock inversion | LockOrderGraph |
| `static-ref` | lazy_static double-acquire | LockOrderGraph (self-loop) |
| `parking-lot-deadlock` | non-reentrant re-lock | LockOrderGraph |
| `rwlock-read-write` | read then write same RwLock | LockOrderGraph |
| `recursive-no-deadlock` | `read_recursive` is OK | LockOrderGraph (no false positive) |
| `call-no-deadlock` | explicit drop before re-acquire | LockSetAnalysis + LockOrderGraph (no FP) |
| `wait-lock-no-deadlock` | guard passed by value | LockSetAnalysis (no FP) |
| `condvar-struct` | blocking while holding other lock | BlockingWhileHoldingAnalysis |
| `condvar-closure` | same, via closure | BlockingWhileHoldingAnalysis |
| `channel-deadlock` | sync_channel send before recv | ChannelAnalysis |
| `channel-orphan` | orphan receiver | ChannelAnalysis |
| `atomic-violation` | non-atomic RMW (4 variants) | AtomicityViolationAnalysis |
| `atomic-violation-inter` | non-atomic RMW across functions | AtomicityViolationAnalysis + CallGraph |
| `tikv-wrapper` | RwLock through wrapper methods | ResourceCollector + LockOrderGraph |
| `async-tokio-mutex` | tokio Mutex in async context | LockSetAnalysis (async aware) |
| `use-after-free` | UAF via raw pointer escape | EscapeAnalysis |
| `invalid-free` | uninitialized memory | EscapeAnalysis |
| `panic` | panic paths skipped cleanly | CFG unwind edge handling |

---

## Non-Goals (explicitly out of scope)

- **Third-party crate analysis** — only local crate items are analyzed.
- **FFI soundness** — `extern "C"` call bodies are not available; treated as opaque.
- **Full alias soundness** — the alias analysis is unsound for complex pointer arithmetic; false negatives are acceptable.
- **Dynamic dispatch (dyn Trait)** — vtable call targets not resolved; treated as unknown.
- **Async/await full graph** — `tokio::spawn` tracked only as a `thread::spawn` analogue; future poll graphs are not modeled.
