Your current design is on the right track, but I think the key improvement is:

**Do not make `ResourceId` carry all semantic information.**
Make `ResourceId` a small stable identity, and move `kind/origin/confidence/aliases/provenance` into `ResourceInfo`.

Right now:

```rust
pub struct ResourceId {
    pub key: ResourceKey,
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
    pub confidence: Confidence,
}
```

This makes `ResourceId` too heavy. If later you improve confidence from `Heuristic` to `Inferred`, the `ResourceId` changes. If two analyses discover the same resource with different confidence, they become different IDs. That will create duplicate nodes and unstable JSON.

Instead:

```rust
pub struct ResourceId(pub u32);

pub struct ResourceInfo {
    pub id: ResourceId,
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
    pub confidence: Confidence,
    pub ty: String,
    pub aliases: Vec<ResourceAlias>,
    pub provenance: Vec<ResourceEvidence>,
}
```

`ResourceId` should answer only one question:

> Which abstract sync resource is this?

`ResourceInfo` should answer:

> What do we know about this resource, and how sure are we?

---

# 1. Suggested crate-level JSON output

For each detected project:

```bash
./run_demo.sh toys/xxx
```

except `reth`, generate one JSON file like:

```text
target/lockbud-json/toys/xxx/crate_sync_info.json
```

A good crate-level JSON structure:

```json
{
  "schema_version": 1,
  "crate": {
    "name": "toy_name",
    "manifest_path": "toys/toy_name/Cargo.toml",
    "target": "bin_or_lib",
    "edition": "2021"
  },
  "summary": {
    "resource_count": 3,
    "sync_op_count": 7,
    "relation_count": 8,
    "unknown_resource_count": 1
  },
  "resources": [
    {
      "id": 0,
      "kind": "Mutex",
      "origin": {
        "kind": "StructField",
        "adt_path": "toy::Counter",
        "field_path": ["lock"],
        "field_ty": "std::sync::Mutex<i32>"
      },
      "confidence": "Builtin",
      "aliases": [
        {
          "function": "toy::Counter::inc",
          "place": "_1.0",
          "access_path": ["deref", "field:lock"]
        }
      ],
      "created_at": null,
      "evidence": [
        {
          "kind": "TypeMatch",
          "message": "Matched std::sync::Mutex by DefId"
        }
      ]
    }
  ],
  "sync_ops": [
    {
      "id": 0,
      "kind": "Lock",
      "function": "toy::Counter::inc",
      "location": {
        "basic_block": 0,
        "statement_index": 3
      },
      "callee": "std::sync::Mutex::<T>::lock",
      "resources": [
        {
          "resource_id": 0,
          "access": "Must",
          "mode": "Exclusive"
        }
      ],
      "confidence": "Builtin"
    }
  ],
  "relations": [
    {
      "from": 0,
      "to": 1,
      "kinds": [
        {
          "kind": "SameResource",
          "possibility": "Must"
        },
        {
          "kind": "HappensBefore",
          "possibility": "May"
        }
      ]
    }
  ]
}
```

This JSON should be boring, deterministic, diff-friendly, and usable by agents such as Claude Code, Codex, or your own downstream detector.

---

# 2. Improve `Graph1`

Your design:

```rust
SyncOpGraph<Node=OpID, Edge=Relation([RelationKind, RelationPossibility]+)>
```

Good, but I would split edge payload into a real struct:

```rust
pub struct SyncOpGraph {
    pub nodes: BTreeMap<OpId, SyncOpInfo>,
    pub edges: BTreeMap<(OpId, OpId), SyncRelationSet>,
}

pub struct SyncRelationSet {
    pub relations: BTreeSet<SyncRelation>,
}

pub struct SyncRelation {
    pub kind: RelationKind,
    pub possibility: Possibility,
    pub confidence: Confidence,
    pub evidence: Vec<RelationEvidence>,
}
```

Use `BTreeMap`/`BTreeSet` for deterministic JSON output.

Avoid `HashMap` for anything that affects JSON order.

---

# 3. Improve `OpID`

`OpID` should be stable inside the current crate analysis run.

I suggest:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OpId(pub u32);
```

Then the stable identity material should live in `SyncOpInfo`:

```rust
pub struct SyncOpInfo {
    pub id: OpId,
    pub kind: SyncOpKind,
    pub location: OpLocation,
    pub callee: Option<String>,
    pub resources: Vec<ResourceAccess>,
    pub ordering: Option<MemoryOrdering>,
    pub guard: Option<GuardInfo>,
    pub confidence: Confidence,
    pub evidence: Vec<OpEvidence>,
}
```

For example:

```rust
pub enum SyncOpKind {
    Lock,
    TryLock,
    Unlock,
    RwReadLock,
    RwWriteLock,
    AtomicLoad,
    AtomicStore,
    AtomicRmw,
    AtomicCompareExchange,
    ThreadSpawn,
    ThreadJoin,
    ChannelSend,
    ChannelRecv,
    CondvarWait,
    CondvarNotifyOne,
    CondvarNotifyAll,
    BarrierWait,
    OnceCall,
    DropGuard,
    CloneHandle,
    Custom(String),
    Unknown,
}
```

This is more useful than only knowing that an operation touches a resource.

---

# 4. Improve `RelationKind`

This is the most important part for concurrency bug detection.

I would not make `RelationKind` too generic. It should directly support bug patterns.

Recommended first version:

```rust
pub enum RelationKind {
    // Resource identity
    SameResource,
    MaybeSameResource,
    DifferentResource,

    // Intra-thread / MIR control-flow relations
    ProgramOrder,
    Dominates,
    PostDominates,
    SameBasicBlock,
    SameFunction,
    SameInstance,
    SameThreadCandidate,

    // Lock/guard relations
    LockBeforeUnlock,
    GuardCreatedByLock,
    GuardDroppedAt,
    ProtectedBySameLock,
    NestedLock,
    LockOrder,

    // Atomic relations
    SameAtomic,
    AtomicReadModifyWrite,
    AtomicLoadStorePair,
    AtomicCompareExchangePair,
    AtomicOrderingStrongerThan,
    AtomicOrderingWeakerThan,

    // Thread relations
    SpawnCreatesThread,
    ClosureCapturedResource,
    JoinWaitsForThread,
    MayRunInParallel,
    MustNotRunInParallel,

    // Channel / Condvar / Barrier
    SendRecvPair,
    NotifyWaitPair,
    BarrierSynchronizes,

    // Alias / ownership relations
    SamePlace,
    MaybeAlias,
    SharedViaArc,
    SharedViaStatic,
    SharedViaStructField,
    MovedIntoClosure,

    // Bug-oriented derived relations
    ConflictingAccess,
    UnprotectedAccess,
    InconsistentLockOrder,
    BlockingWhileHoldingLock,
    CheckThenActPair,
    RedundantAtomicLoad,
}
```

But I would separate **primitive relations** from **derived bug-candidate relations**.

Better:

```rust
pub enum PrimitiveRelationKind {
    SameResource,
    ProgramOrder,
    Dominates,
    PostDominates,
    GuardCreatedByLock,
    GuardDroppedAt,
    LockOrder,
    MayRunInParallel,
    MovedIntoClosure,
    SharedViaArc,
    SharedViaStatic,
    SameAtomic,
    SendRecvCandidate,
    NotifyWaitCandidate,
}

pub enum DerivedRelationKind {
    ProtectedBy,
    ConflictingAccess,
    CheckThenAct,
    PossibleDeadlockCycle,
    PossibleAtomicityViolation,
    PossibleLostWakeup,
    PossibleDataRaceViaUnsafe,
}
```

Why?

Because primitive relations are reusable facts. Derived relations are detector interpretations.

For example:

```text
op1 Lock(A)
op2 Lock(B)
op3 Unlock(B)
op4 Unlock(A)
```

Primitive facts:

```text
ProgramOrder(op1, op2)
ProgramOrder(op2, op3)
ProgramOrder(op3, op4)
LockOrder(A -> B)
GuardCreatedByLock(op1 -> guardA)
GuardDroppedAt(guardA -> op4)
```

Deadlock detector later consumes `LockOrder` and finds cycles.

Do not bake deadlock too early into the core graph.

---

# 5. Improve `RelationPossibility`

Your `RelationPossibility` should distinguish two axes:

1. Is the relation semantically must/may?
2. How confident is the analyzer?

These are different.

Example:

```rust
pub enum Possibility {
    Must,
    May,
    MustNot,
    Unknown,
}

pub enum Confidence {
    Builtin,
    UserDeclared,
    Inferred,
    Heuristic,
    Unknown,
}
```

`May` is not the same as `Heuristic`.

Example:

```text
MayRunInParallel = May + Builtin
```

because thread spawn truly may run in parallel.

```text
SameResource = May + Heuristic
```

because alias analysis guessed it.

So relation should be:

```rust
pub struct SyncRelation {
    pub kind: RelationKind,
    pub possibility: Possibility,
    pub confidence: Confidence,
}
```

---

# 6. Improve `Map2`

Your current design:

```rust
SyncOpInfoMap<key=OpID, value=[ResourceID]+>
SyncOpLocationMap<key=OpID, value=Location>
```

I would merge these into one map:

```rust
pub type SyncOpInfoMap = BTreeMap<OpId, SyncOpInfo>;
```

because resource access and location are both fundamental properties of the op.

Use:

```rust
pub struct ResourceAccess {
    pub resource: ResourceId,
    pub possibility: Possibility,
    pub mode: AccessMode,
    pub role: ResourceRole,
}
```

For example:

```rust
pub enum AccessMode {
    Read,
    Write,
    ReadWrite,
    Exclusive,
    Shared,
    Signal,
    Wait,
    Create,
    CloneHandle,
    Drop,
    Unknown,
}

pub enum ResourceRole {
    Receiver,
    Argument,
    Guard,
    ProtectedData,
    ClosureCapture,
    ThreadHandle,
    ChannelSender,
    ChannelReceiver,
    Unknown,
}
```

Examples:

```text
mutex.lock()
resource = mutex
mode = Exclusive
role = Receiver
```

```text
atomic.load(Ordering::Relaxed)
resource = atomic
mode = Read
role = Receiver
```

```text
thread::spawn(move || ...)
resource = closure_env
mode = Create
role = ClosureCapture
```

```text
tx.send(x)
resource = channel
mode = Signal
role = ChannelSender
```

---

# 7. Improve `ResourceInfoMap`

Current:

```rust
ResourceInfoMap<key=ResourceID, value=ResourceInfo>
```

Yes. This is the right place for the heavy information.

Suggested:

```rust
pub struct ResourceInfo {
    pub id: ResourceId,
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
    pub ty: String,
    pub confidence: Confidence,
    pub aliases: BTreeSet<ResourceAlias>,
    pub creation_sites: BTreeSet<MirLocation>,
    pub access_sites: BTreeSet<OpId>,
    pub evidence: Vec<ResourceEvidence>,
}
```

Important improvement: `origin` should not be the only identity. A resource can be:

```text
static LOCK: Mutex<T>
```

used through:

```text
&LOCK
Arc::new(LOCK)
some wrapper field
closure capture
```

So add alias/evidence separately.

---

# 8. Problems in current `resource.rs`

## Problem 1: `DefaultHasher` is not a stable serialization identity

You currently do:

```rust
let mut hasher = DefaultHasher::new();
kind.hash(&mut hasher);
origin.hash(&mut hasher);
let mut key = hasher.finish() as u32;
```

Problems:

1. 64-bit to 32-bit truncation can collide.
2. Hash-derived IDs are hard to debug.
3. IDs may be unstable across compiler/session changes if source strings change.
4. `ResourceId` changes if `confidence` or origin representation changes.
5. Unknown resources all use `u32::MAX`, causing all unknowns to collapse.

Better:

```rust
pub struct ResourceTable {
    next_id: u32,
    by_fingerprint: BTreeMap<ResourceFingerprint, ResourceId>,
    infos: BTreeMap<ResourceId, ResourceInfo>,
}
```

Where:

```rust
pub struct ResourceFingerprint {
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
}
```

Then allocate IDs deterministically after sorting fingerprints, or allocate in deterministic traversal order.

For tests, deterministic order is critical.

---

## Problem 2: `Unknown` resource uses one global key

Current:

```rust
key: ResourceKey(u32::MAX)
```

This makes all unknown resources the same logical ID.

Instead:

```rust
ResourceKind::Unknown
ResourceOrigin::Unknown { function, loc, ty, reason }
```

Unknown should still have a unique origin.

Example:

```rust
Unknown {
    function: String,
    loc: Option<MirLocation>,
    ty: String,
    reason: String,
}
```

Do not reserve one ID for all unknowns.

---

## Problem 3: `Arc`, `Rc`, `Box`, `ClosureEnv`, `ThreadHandle` are not synchronization resources

This is good:

```rust
ResourceKind::Arc,
ResourceKind::Rc,
ResourceKind::Box,
ResourceKind::ClosureEnv,
ResourceKind::ThreadHandle,
```

But they are not all the same category as `Mutex` or `Atomic`.

I would split them:

```rust
pub enum ResourceKind {
    Sync(SyncResourceKind),
    Atomic(AtomicKind),
    Ownership(OwnershipResourceKind),
    Thread(ThreadResourceKind),
    Custom(CustomResourceKind),
    Unknown,
}
```

For example:

```rust
pub enum SyncResourceKind {
    Mutex,
    RwLock,
    Condvar,
    Barrier,
    Semaphore,
    Once,
    OnceLock,
    LazyLock,
    Channel(ChannelKind),
}

pub enum OwnershipResourceKind {
    Arc,
    Rc,
    Box,
    RefCell,
    UnsafeCell,
    Cell,
}

pub enum ThreadResourceKind {
    ClosureEnv,
    ThreadHandle,
}
```

This avoids confusing questions like:

```rust
is_synchronization_resource()
```

Should `Arc` be true? No. But it is very important for concurrency analysis.

So introduce:

```rust
pub fn is_sync_primitive(&self) -> bool;
pub fn is_atomic(&self) -> bool;
pub fn is_sharing_container(&self) -> bool;
pub fn is_thread_related(&self) -> bool;
```

---

## Problem 4: `ResourceOrigin::StructField` alone is not enough

Current:

```rust
StructField {
    adt_path: String,
    field_path: FieldPath,
    field_ty: String,
}
```

This identifies the field declaration, not the concrete object instance.

Example:

```rust
let a = Counter::new();
let b = Counter::new();
a.lock.lock();
b.lock.lock();
```

Both are the same `StructField` declaration:

```text
Counter.lock
```

But they are different runtime resources.

You need to distinguish:

```rust
ResourceOrigin::StructFieldDecl
```

from:

```rust
ResourceOrigin::StructFieldInstance
```

Possible design:

```rust
pub enum ResourceOrigin {
    Static {
        def_path: String,
        ty: String,
    },

    StructFieldDecl {
        adt_path: String,
        field_path: FieldPath,
        field_ty: String,
    },

    StructFieldInstance {
        base: Box<ResourceOrigin>,
        adt_path: String,
        field_path: FieldPath,
        field_ty: String,
    },

    Local {
        function: String,
        loc: MirLocation,
        local: Local,
        ty: String,
    },

    Argument {
        function: String,
        local: Local,
        ty: String,
    },

    Allocation {
        function: String,
        loc: MirLocation,
        allocator: AllocationKind,
        ty: String,
    },

    ClosureCapture {
        closure: String,
        capture_index: usize,
        captured_from: Box<ResourceOrigin>,
        ty: String,
    },

    Unknown {
        function: Option<String>,
        loc: Option<MirLocation>,
        ty: String,
        reason: String,
    },
}
```

For conservative crate-level analysis, you may initially collapse all `Counter.lock` fields into one abstract resource. That is okay, but the JSON must say so:

```json
"abstraction": "StructFieldDecl"
```

Then later you can refine to object-sensitive resource identity.

---

## Problem 5: Need resource abstraction level

This matters a lot.

Add:

```rust
pub enum ResourceAbstraction {
    ConcreteStatic,
    AllocationSite,
    StructFieldDecl,
    Argument,
    Local,
    ClosureCapture,
    Unknown,
}
```

Example:

```text
static LOCK: Mutex<_>
```

is precise.

```text
self.lock
```

may represent all instances of this ADT field.

For bug detection, false positives often come from this exact issue.

JSON should expose it.

---

# 9. Suggested replacement shape for `resource.rs`

I would refactor toward this shape:

```rust
use std::collections::{BTreeMap, BTreeSet};

use rustc_public::mir::Local;

use super::place::{FieldPath, MirLocation};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceFingerprint {
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
}

#[derive(Clone, Debug)]
pub struct ResourceInfo {
    pub id: ResourceId,
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
    pub abstraction: ResourceAbstraction,
    pub ty: String,
    pub confidence: Confidence,
    pub aliases: BTreeSet<ResourceAlias>,
    pub evidence: Vec<ResourceEvidence>,
}

#[derive(Clone, Debug, Default)]
pub struct ResourceTable {
    next_id: u32,
    by_fingerprint: BTreeMap<ResourceFingerprint, ResourceId>,
    infos: BTreeMap<ResourceId, ResourceInfo>,
}

impl ResourceTable {
    pub fn intern(
        &mut self,
        fingerprint: ResourceFingerprint,
        info_builder: impl FnOnce(ResourceId) -> ResourceInfo,
    ) -> ResourceId {
        if let Some(id) = self.by_fingerprint.get(&fingerprint) {
            return *id;
        }

        let id = ResourceId(self.next_id);
        self.next_id += 1;

        let info = info_builder(id);
        self.by_fingerprint.insert(fingerprint, id);
        self.infos.insert(id, info);
        id
    }

    pub fn get(&self, id: ResourceId) -> Option<&ResourceInfo> {
        self.infos.get(&id)
    }

    pub fn infos(&self) -> &BTreeMap<ResourceId, ResourceInfo> {
        &self.infos
    }
}
```

Then:

```rust
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResourceKind {
    Sync(SyncResourceKind),
    Atomic(AtomicKind),
    Ownership(OwnershipResourceKind),
    Thread(ThreadResourceKind),
    Custom(CustomResourceKind),
    Unknown,
}
```

This immediately improves correctness and JSON stability.

---

# 10. Crate-level design recommendation

You need three layers.

## Layer A: Raw MIR observation

This layer says:

```text
At function F, location L, I saw a call/rvalue/drop/aggregate.
```

Do not infer too much here.

Output internal type:

```rust
RawSyncObservation {
    location,
    instance,
    kind,
    receiver_place,
    args,
    callee,
}
```

Examples:

```text
Call std::sync::Mutex::lock
Call std::sync::atomic::AtomicUsize::load
Drop MutexGuard
Aggregate Closure
Call std::thread::spawn
```

---

## Layer B: Resource resolution

This layer answers:

```text
Which abstract resource does this operation touch?
```

It uses:

1. Receiver place.
2. Type DefId.
3. Known builtin sync primitive registry.
4. User-declared primitive registry.
5. Field path resolution.
6. Closure captures.
7. Allocation sites.
8. Static/global discovery.

Output:

```rust
SyncOpInfo {
    id,
    kind,
    resources,
    location,
}
```

---

## Layer C: Relation construction

This layer builds:

1. Program order.
2. Same resource.
3. Lock/guard relation.
4. Atomic load/store relation.
5. Thread spawn/closure capture relation.
6. May-run-in-parallel relation.
7. Lock order relation.
8. Channel send/recv candidate relation.
9. Condvar notify/wait candidate relation.

Output:

```rust
SyncCrateInfo {
    resources,
    sync_ops,
    graph,
}
```

---

# 11. Detailed implementation PLAN

## Phase 0 — Establish golden JSON testing

### Step 0.1 — Add CLI flag for JSON output

Add one flag to the demo path:

```bash
./run_demo.sh toys/mutex_basic --json
```

or:

```bash
LOCKBUD_JSON=1 ./run_demo.sh toys/mutex_basic
```

Expected output:

```text
target/lockbud-json/toys/mutex_basic/crate_sync_info.json
```

Verification:

```bash
test -f target/lockbud-json/toys/mutex_basic/crate_sync_info.json
python3 -m json.tool target/lockbud-json/toys/mutex_basic/crate_sync_info.json >/dev/null
```

---

### Step 0.2 — Add `tests/golden_json.rs`

The test should:

1. Enumerate `toys/*`.
2. Skip `reth`.
3. Run the analyzer.
4. Assert JSON parses.
5. Assert required top-level fields exist.

Required fields:

```text
schema_version
crate
summary
resources
sync_ops
relations
```

Verification:

```bash
cargo test golden_json_schema_all_toys
```

---

### Step 0.3 — Make JSON deterministic

Before any logic improvement, ensure two consecutive runs produce the same JSON.

Test:

```bash
./run_demo.sh toys/mutex_basic --json
cp target/lockbud-json/toys/mutex_basic/crate_sync_info.json /tmp/a.json

./run_demo.sh toys/mutex_basic --json
cp target/lockbud-json/toys/mutex_basic/crate_sync_info.json /tmp/b.json

diff -u /tmp/a.json /tmp/b.json
```

If this fails, replace `HashMap`/`HashSet` in output structures with `BTreeMap`/`BTreeSet`.

---

## Phase 1 — Refactor `ResourceId`

### Step 1.1 — Replace heavy `ResourceId`

Change from:

```rust
pub struct ResourceId {
    pub key: ResourceKey,
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
    pub confidence: Confidence,
}
```

to:

```rust
pub struct ResourceId(pub u32);
```

Create:

```rust
pub struct ResourceInfo {
    pub id: ResourceId,
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
    pub abstraction: ResourceAbstraction,
    pub ty: String,
    pub confidence: Confidence,
    pub aliases: BTreeSet<ResourceAlias>,
    pub evidence: Vec<ResourceEvidence>,
}
```

Verification:

```bash
cargo test resource_id_is_small_stable_identity
```

Test should assert:

```rust
size_of::<ResourceId>() == size_of::<u32>()
```

and that changing confidence does not change the ID of an interned resource.

---

### Step 1.2 — Introduce `ResourceTable`

Add:

```rust
ResourceTable::intern(fingerprint, info_builder) -> ResourceId
```

Verification test:

```rust
let id1 = table.intern(fp.clone(), ...);
let id2 = table.intern(fp.clone(), ...);
assert_eq!(id1, id2);
```

Also test different origins produce different IDs.

---

### Step 1.3 — Remove `DefaultHasher` from identity generation

Delete:

```rust
ResourceKey::from_parts(...)
```

or keep only for debug fingerprints, not identity.

Verification:

```bash
grep -R "DefaultHasher" src/analysis | grep resource
```

should return nothing, unless used only for non-ID debug purposes.

---

## Phase 2 — Improve resource kinds

### Step 2.1 — Split resource kind categories

Replace flat enum:

```rust
Mutex,
RwLock,
Atomic,
Arc,
Rc,
Box,
ClosureEnv,
ThreadHandle,
...
```

with:

```rust
ResourceKind::Sync(SyncResourceKind)
ResourceKind::Atomic(AtomicKind)
ResourceKind::Ownership(OwnershipResourceKind)
ResourceKind::Thread(ThreadResourceKind)
ResourceKind::Custom(CustomResourceKind)
ResourceKind::Unknown
```

Verification:

```bash
cargo test resource_kind_classification
```

Assertions:

```rust
Mutex => is_sync_primitive == true
Arc => is_sharing_container == true
Arc => is_sync_primitive == false
AtomicUsize => is_atomic == true
ThreadHandle => is_thread_related == true
```

---

### Step 2.2 — Add `ResourceAbstraction`

Add:

```rust
pub enum ResourceAbstraction {
    ConcreteStatic,
    AllocationSite,
    StructFieldDecl,
    Argument,
    Local,
    ClosureCapture,
    Unknown,
}
```

Every `ResourceInfo` must have this.

Verification:

```bash
cargo test resource_info_has_abstraction
```

Also add JSON assertion that every resource has `"abstraction"`.

---

## Phase 3 — Improve origin modeling

### Step 3.1 — Split struct field declaration from instance

Change:

```rust
StructField { adt_path, field_path, field_ty }
```

to:

```rust
StructFieldDecl {
    adt_path: String,
    field_path: FieldPath,
    field_ty: String,
}
```

Later:

```rust
StructFieldInstance {
    base: Box<ResourceOrigin>,
    adt_path: String,
    field_path: FieldPath,
    field_ty: String,
}
```

Start with `StructFieldDecl` only if object sensitivity is not ready.

Verification toy:

```rust
struct Counter {
    lock: Mutex<i32>,
}

impl Counter {
    fn inc(&self) {
        let _g = self.lock.lock().unwrap();
    }
}
```

Expected JSON:

```json
"origin": {
  "kind": "StructFieldDecl",
  "adt_path": "...Counter",
  "field_path": ["lock"]
}
```

---

### Step 3.2 — Improve unknown origin

Replace:

```rust
Unknown { ty, reason }
```

with:

```rust
Unknown {
    function: Option<String>,
    loc: Option<MirLocation>,
    ty: String,
    reason: String,
}
```

Verification:

Create a toy with an unsupported custom lock.

Expected:

```text
unknown_resource_count >= 1
```

and every unknown resource has function or location if available.

---

### Step 3.3 — Add closure capture origin

Add:

```rust
ClosureCapture {
    closure: String,
    capture_index: usize,
    captured_from: Box<ResourceOrigin>,
    ty: String,
}
```

Verification toy:

```rust
let lock = Arc::new(Mutex::new(0));
let lock2 = lock.clone();

std::thread::spawn(move || {
    let _g = lock2.lock().unwrap();
});
```

Expected JSON contains:

```text
ThreadSpawn op
ClosureEnv resource
Mutex resource
SharedViaArc relation
MovedIntoClosure relation
```

---

## Phase 4 — Define sync operation model

### Step 4.1 — Add `SyncOpKind`

Add:

```rust
pub enum SyncOpKind {
    Lock,
    TryLock,
    Unlock,
    RwReadLock,
    RwWriteLock,
    AtomicLoad,
    AtomicStore,
    AtomicRmw,
    AtomicCompareExchange,
    ThreadSpawn,
    ThreadJoin,
    ChannelSend,
    ChannelRecv,
    CondvarWait,
    CondvarNotifyOne,
    CondvarNotifyAll,
    BarrierWait,
    OnceCall,
    DropGuard,
    CloneHandle,
    Custom(String),
    Unknown,
}
```

Verification:

For each toy, assert no panic and every sync op has a valid kind.

---

### Step 4.2 — Add `ResourceAccess`

Add:

```rust
pub struct ResourceAccess {
    pub resource: ResourceId,
    pub possibility: Possibility,
    pub mode: AccessMode,
    pub role: ResourceRole,
}
```

Verification toy:

```rust
let _g = mutex.lock().unwrap();
```

Expected operation:

```json
{
  "kind": "Lock",
  "resources": [
    {
      "mode": "Exclusive",
      "role": "Receiver"
    }
  ]
}
```

---

### Step 4.3 — Merge `SyncOpInfoMap` and `SyncOpLocationMap`

Use:

```rust
pub type SyncOpInfoMap = BTreeMap<OpId, SyncOpInfo>;
```

Delete separate location map unless needed as an index.

Optional secondary indexes:

```rust
pub type OpsByLocation = BTreeMap<MirLocation, OpId>;
pub type OpsByResource = BTreeMap<ResourceId, BTreeSet<OpId>>;
```

Verification:

```bash
cargo test sync_op_info_contains_location_and_resources
```

---

## Phase 5 — Builtin sync primitive registry

### Step 5.1 — Add `BuiltinSyncRegistry`

Create a registry that maps DefId/type paths to known resources and operations.

Examples:

```text
std::sync::Mutex<T>                 -> Sync(Mutex)
std::sync::Mutex<T>::lock           -> Lock
std::sync::Mutex<T>::try_lock       -> TryLock
std::sync::MutexGuard<T>::drop      -> DropGuard / Unlock

std::sync::RwLock<T>::read          -> RwReadLock
std::sync::RwLock<T>::write         -> RwWriteLock

std::sync::atomic::AtomicUsize      -> Atomic(Usize)
AtomicUsize::load                   -> AtomicLoad
AtomicUsize::store                  -> AtomicStore
AtomicUsize::fetch_add              -> AtomicRmw
AtomicUsize::compare_exchange       -> AtomicCompareExchange

std::thread::spawn                  -> ThreadSpawn
JoinHandle::join                    -> ThreadJoin

std::sync::mpsc::channel            -> Channel creation
Sender::send                        -> ChannelSend
Receiver::recv                      -> ChannelRecv
```

Verification:

```bash
cargo test builtin_registry_mutex
cargo test builtin_registry_atomic
cargo test builtin_registry_thread_spawn
cargo test builtin_registry_channel
```

---

### Step 5.2 — Prefer DefId matching over string matching

Use type path string only as fallback/debug.

Verification:

Add test asserting that `std::sync::Mutex` is matched even when imported as:

```rust
use std::sync::Mutex as M;
```

Toy:

```rust
use std::sync::Mutex as M;

fn main() {
    let m = M::new(0);
    let _g = m.lock().unwrap();
}
```

Expected:

```text
ResourceKind::Sync(Mutex)
SyncOpKind::Lock
```

---

## Phase 6 — Resource resolution

### Step 6.1 — Resolve static resources

Toy:

```rust
static LOCK: Mutex<i32> = Mutex::new(0);

fn f() {
    let _g = LOCK.lock().unwrap();
}
```

Expected resource:

```json
"origin": {
  "kind": "Static",
  "def_path": "...LOCK"
}
```

Verification:

```bash
cargo test resource_static_mutex
```

---

### Step 6.2 — Resolve local allocation resources

Toy:

```rust
fn main() {
    let m = Mutex::new(0);
    let _g = m.lock().unwrap();
}
```

Expected resource:

```json
"origin": {
  "kind": "Local",
  "function": "...main"
}
```

or:

```json
"origin": {
  "kind": "Allocation",
  "allocator": "LocalAggregate"
}
```

Choose one and make it consistent.

Verification:

```bash
cargo test resource_local_mutex
```

---

### Step 6.3 — Resolve struct field resources

Toy:

```rust
struct S {
    m: Mutex<i32>,
}

impl S {
    fn f(&self) {
        let _g = self.m.lock().unwrap();
    }
}
```

Expected:

```json
"origin": {
  "kind": "StructFieldDecl",
  "adt_path": "...S",
  "field_path": ["m"]
}
```

Verification:

```bash
cargo test resource_struct_field_mutex
```

---

### Step 6.4 — Resolve argument resources

Toy:

```rust
fn f(m: &Mutex<i32>) {
    let _g = m.lock().unwrap();
}
```

Expected:

```json
"origin": {
  "kind": "Argument",
  "function": "...f"
}
```

Verification:

```bash
cargo test resource_argument_mutex
```

---

### Step 6.5 — Resolve `Arc<Mutex<T>>`

Toy:

```rust
let m = Arc::new(Mutex::new(0));
let m2 = m.clone();
std::thread::spawn(move || {
    let _g = m2.lock().unwrap();
});
```

Expected resources:

```text
Ownership(Arc)
Sync(Mutex)
Thread(ClosureEnv)
```

Expected relation:

```text
SharedViaArc(Arc, Mutex)
MovedIntoClosure(Arc or Mutex, ClosureEnv)
```

Verification:

```bash
cargo test resource_arc_mutex_thread_spawn
```

---

## Phase 7 — Guard and unlock modeling

### Step 7.1 — Detect guard creation

For:

```rust
let g = m.lock().unwrap();
```

Need to connect:

```text
Lock op -> guard local
```

Relation:

```text
GuardCreatedByLock(lock_op, guard_resource_or_place)
```

You may not need a `ResourceId` for guard. Could be:

```rust
GuardInfo {
    local: Local,
    created_by: OpId,
    protects: ResourceId,
}
```

Verification:

```bash
cargo test mutex_guard_created_by_lock
```

Expected:

```json
"guard": {
  "protects": 0
}
```

---

### Step 7.2 — Detect guard drop as unlock

MIR has explicit `Drop`.

Detect drop of `MutexGuard`, `RwLockReadGuard`, `RwLockWriteGuard`.

Create op:

```text
DropGuard / Unlock
```

Relation:

```text
LockBeforeUnlock(lock_op, unlock_op)
```

Verification:

```rust
fn f(m: &Mutex<i32>) {
    let g = m.lock().unwrap();
    drop(g);
}
```

Expected:

```text
Lock op count = 1
Unlock op count = 1
LockBeforeUnlock relation = 1
```

---

### Step 7.3 — Scope-based drop

Toy:

```rust
fn f(m: &Mutex<i32>) {
    {
        let _g = m.lock().unwrap();
    }
    let _g2 = m.lock().unwrap();
}
```

Expected:

```text
first lock unlock before second lock
```

Verification:

```bash
cargo test mutex_guard_scope_drop_order
```

---

## Phase 8 — Relation graph construction

### Step 8.1 — Add `ProgramOrder`

For all sync ops in same MIR body, add:

```text
ProgramOrder(op_i, op_j)
```

when `op_i` appears before `op_j` in the same basic block or must precede through CFG.

Start simple:

1. Same basic block only.
2. Later use dominator/postdominator.

Verification:

```rust
let a = x.load(Relaxed);
let b = x.load(Relaxed);
```

Expected:

```text
ProgramOrder(load1, load2)
```

---

### Step 8.2 — Add `SameResource`

For every pair of ops touching same resource:

```text
SameResource(op_i, op_j)
```

Possibility comes from access resolution:

```text
Must if both resource accesses are Must
May otherwise
```

Verification:

```rust
m.lock();
m.lock();
```

Expected:

```text
SameResource(lock1, lock2)
```

---

### Step 8.3 — Add `LockOrder`

For nested locks:

```rust
let _a = a.lock().unwrap();
let _b = b.lock().unwrap();
```

Add:

```text
LockOrder(a -> b)
```

You may encode this as op relation:

```text
LockOrder(lock_a, lock_b)
```

and optionally as resource relation later.

Verification:

```bash
cargo test lock_order_nested_mutexes
```

Expected JSON relation:

```json
{
  "from": "lock_a",
  "to": "lock_b",
  "kind": "LockOrder"
}
```

---

### Step 8.4 — Add `MayRunInParallel`

Start conservative:

If two ops are in different functions and one function can be called inside `thread::spawn`, mark as may parallel with caller-thread ops after spawn.

Toy:

```rust
let m = Arc::new(Mutex::new(0));
let m2 = m.clone();

let h = std::thread::spawn(move || {
    let _g = m2.lock().unwrap();
});

let _g = m.lock().unwrap();
h.join().unwrap();
```

Expected:

```text
MayRunInParallel(spawned_lock, main_lock)
JoinWaitsForThread(join, spawn)
```

Verification:

```bash
cargo test relation_thread_spawn_may_parallel
```

---

### Step 8.5 — Add atomic relations

For:

```rust
let a = x.load(Relaxed);
let b = x.load(Relaxed);
```

Expected:

```text
SameAtomic(load1, load2)
ProgramOrder(load1, load2)
```

For:

```rust
let v = x.load(Relaxed);
if v == 0 {
    x.store(1, Relaxed);
}
```

Expected derived candidate:

```text
CheckThenActPair(load, store)
```

Verification:

```bash
cargo test relation_atomic_check_then_act
```

---

## Phase 9 — Derived bug-candidate relations

### Step 9.1 — Possible deadlock cycle

Consume `LockOrder` relations.

If:

```text
A -> B
B -> A
```

emit:

```text
PossibleDeadlockCycle
```

Toy:

```rust
fn f(a: &Mutex<i32>, b: &Mutex<i32>) {
    let _a = a.lock().unwrap();
    let _b = b.lock().unwrap();
}

fn g(a: &Mutex<i32>, b: &Mutex<i32>) {
    let _b = b.lock().unwrap();
    let _a = a.lock().unwrap();
}
```

Expected:

```text
LockOrder(A, B)
LockOrder(B, A)
PossibleDeadlockCycle
```

Verification:

```bash
cargo test derived_deadlock_cycle
```

---

### Step 9.2 — Possible atomicity violation

Look for:

```text
AtomicLoad(x)
ProgramOrder
AtomicStore(x) or AtomicRmw(x)
MayRunInParallel with another write to x
```

Toy:

```rust
let old = x.load(Relaxed);
if old == 0 {
    x.store(1, Relaxed);
}
```

Expected:

```text
CheckThenActPair
PossibleAtomicityViolation
```

Verification:

```bash
cargo test derived_atomicity_violation_check_then_store
```

---

### Step 9.3 — Possible blocking while holding lock

Pattern:

```rust
let _g = m.lock().unwrap();
rx.recv().unwrap();
```

Expected:

```text
BlockingWhileHoldingLock
```

Blocking ops:

```text
recv
join
condvar.wait
sleep maybe
blocking IO later
```

Verification:

```bash
cargo test derived_blocking_while_holding_lock
```

---

## Phase 10 — Custom/user-defined primitives

### Step 10.1 — Add user primitive config

JSON/TOML config example:

```toml
[[resources]]
type = "my_crate::CustomMutex"
semantic = "MutexLike"

[[operations]]
callee = "my_crate::CustomMutex::lock"
kind = "Lock"
receiver_resource = "self"
returns_guard = true

[[guards]]
type = "my_crate::CustomMutexGuard"
drops_resource = "my_crate::CustomMutex"
```

Verification toy:

```rust
struct CustomMutex<T> { ... }
impl<T> CustomMutex<T> {
    fn lock(&self) -> CustomMutexGuard<T> { ... }
}
```

Expected:

```text
ResourceKind::Custom(MutexLike)
SyncOpKind::Lock
```

---

### Step 10.2 — Allow heuristic fallback

If type name contains:

```text
Mutex
RwLock
Atomic
Condvar
Semaphore
Channel
```

mark as:

```text
confidence = Heuristic
```

Do not treat heuristic as builtin.

Verification:

```bash
cargo test custom_mutex_heuristic_detection
```

Expected:

```json
"confidence": "Heuristic"
```

---

## Phase 11 — All-toys runner

### Step 11.1 — Add script

Create:

```bash
scripts/gen_all_toy_json.sh
```

Behavior:

```bash
for dir in toys/*; do
  name=$(basename "$dir")
  if [ "$name" = "reth" ]; then
    continue
  fi

  ./run_demo.sh "$dir" --json
done
```

Verification:

```bash
bash scripts/gen_all_toy_json.sh
find target/lockbud-json/toys -name crate_sync_info.json
```

---

### Step 11.2 — Add summary validator

Create:

```bash
scripts/check_all_toy_json.py
```

Checks:

1. JSON parseable.
2. `schema_version == 1`.
3. Resource IDs unique.
4. Op IDs unique.
5. Every `resource_id` referenced by op exists.
6. Every relation `from`/`to` exists.
7. No duplicate relation objects.
8. Deterministic sorted output.

Verification:

```bash
python3 scripts/check_all_toy_json.py target/lockbud-json/toys
```

---

### Step 11.3 — Add CI-style test

Add cargo test that runs all toy analysis except `reth`.

```rust
#[test]
fn all_toys_generate_valid_crate_json() {
    // enumerate toys/*
    // skip reth
    // run analyzer in-process if possible
    // validate schema
}
```

If running all toys in cargo test is too slow, use:

```bash
cargo test toy_json_fast
bash scripts/gen_all_toy_json.sh
python3 scripts/check_all_toy_json.py target/lockbud-json/toys
```

---

# 12. Recommended milestone order

## Milestone 1 — Stable JSON skeleton

Goal:

```text
Every toy except reth emits deterministic valid JSON.
```

Do not worry about perfect detection yet.

Must pass:

```bash
bash scripts/gen_all_toy_json.sh
python3 scripts/check_all_toy_json.py target/lockbud-json/toys
```

---

## Milestone 2 — Resource identity correctness

Goal:

```text
Mutex/Atomic/Arc/Thread resources have stable IDs and useful origins.
```

Must pass:

```bash
cargo test resource_static_mutex
cargo test resource_local_mutex
cargo test resource_struct_field_mutex
cargo test resource_argument_mutex
cargo test resource_arc_mutex_thread_spawn
```

---

## Milestone 3 — Sync operation extraction

Goal:

```text
Lock, unlock, atomic load/store/rmw, spawn, join, channel send/recv are represented as SyncOpInfo.
```

Must pass:

```bash
cargo test sync_op_mutex_lock_unlock
cargo test sync_op_atomic_load_store
cargo test sync_op_thread_spawn_join
cargo test sync_op_channel_send_recv
```

---

## Milestone 4 — Primitive relation graph

Goal:

```text
ProgramOrder, SameResource, GuardCreatedByLock, LockBeforeUnlock, LockOrder, MayRunInParallel work.
```

Must pass:

```bash
cargo test relation_program_order
cargo test relation_same_resource
cargo test relation_guard_lock_unlock
cargo test relation_lock_order
cargo test relation_thread_spawn_may_parallel
```

---

## Milestone 5 — Derived bug candidates

Goal:

```text
Deadlock cycle, check-then-act atomicity, blocking while holding lock.
```

Must pass:

```bash
cargo test derived_deadlock_cycle
cargo test derived_atomicity_violation_check_then_store
cargo test derived_blocking_while_holding_lock
```

---

# 13. What I would change in your design summary

Your current:

```text
Graph1:
SyncOpGraph<Node=OpID, Edge=Relation([RelationKind, RelationPossibility]+)>

Map2:
SyncOpInfoMap<key=OpID, value=[ResourceID]+>
SyncOpLocationMap<key=OpID, value=Location>

Map3:
ResourceInfoMap<key=ResourceID, value=ResourceInfo>
```

Recommended:

```text
SyncCrateInfo
├── resources: BTreeMap<ResourceId, ResourceInfo>
├── ops: BTreeMap<OpId, SyncOpInfo>
├── relations: BTreeMap<(OpId, OpId), SyncRelationSet>
├── indexes:
│   ├── ops_by_resource: BTreeMap<ResourceId, BTreeSet<OpId>>
│   ├── ops_by_location: BTreeMap<MirLocation, OpId>
│   └── ops_by_function: BTreeMap<InstanceDef, BTreeSet<OpId>>
└── summary: CrateSyncSummary
```

Where:

```rust
SyncOpInfo {
    id,
    kind,
    location,
    callee,
    resources: Vec<ResourceAccess>,
    guard,
    ordering,
    confidence,
    evidence,
}
```

and:

```rust
ResourceInfo {
    id,
    kind,
    origin,
    abstraction,
    ty,
    confidence,
    aliases,
    evidence,
}
```

This gives you a clean crate-level fact database.

The graph is then only one view over the facts, not the only source of truth.

---

# 14. Most important design rule

Do not let the detector directly depend on raw MIR details everywhere.

Use this pipeline:

```text
MIR
  -> Raw observations
  -> Resource resolution
  -> SyncOpInfo
  -> Primitive relations
  -> Derived bug candidates
  -> JSON
```

This makes the system inspectable by agents.

When Claude Code or Codex asks:

```text
Why do you think this is a deadlock?
```

You can answer from JSON:

```text
Because op 3 locks A before B, op 9 locks B before A,
both resource identities are inferred as the same pair,
and both functions may run in parallel.
```

That is much stronger than only outputting “potential deadlock.”
