# AGENTS.md

## Project Context

This repository is Lockbud / Rust MIR static analysis work. The current task is to implement a Rust-aware concurrency **Resource Identity Analysis** over `rustc_public` MIR.

The analysis should replace the planned Andersen-style pointer analysis for concurrency detection. Do **not** center the implementation around general pointer aliasing. For well-checked Rust MIR, concurrency bugs are better modeled by tracking **resource identity**, **resource propagation**, **resource operations**, and **resource escape**.

The main resources of interest are:

- `Mutex`, `RwLock`, `MutexGuard`, `RwLockReadGuard`, `RwLockWriteGuard`
- `Atomic*`
- `Condvar`, `Barrier`, `Once`, `OnceLock`, `LazyLock`
- `std::sync::mpsc` / `sync_channel` Sender and Receiver endpoints
- `Arc`, `Rc`, `Box` only as resource-carrying wrappers
- closure environments and thread-spawn captures

## Hard Constraints

- Stay inside this repository.
- Do not touch files outside the workspace.
- Do not touch `~/.ssh`, `~/.codex`, `.env`, credentials, tokens, or private config.
- Do not commit changes unless explicitly instructed.
- Do not delete the old Andersen analysis.
- Do not redesign the whole project.
- Prefer small, compiling changes.
- If something is unsupported in `rustc_public`, add a TODO and a warning rather than blocking or panicking.
- Run `cargo fmt` before finishing.
- Run tests if feasible.

## Do Not Implement

Do **not** implement a general Andersen pointer analysis for this task.

Avoid these old Lockbud Andersen shortcuts:

- Do not create `Alloc(place)` for every MIR `Place`.
- Do not add prefix-copy edges between `p` and `p.f`.
- Do not model aggregate construction as `dst = field0 + field1 + ...`.
- Do not use an `AliasCopy` edge.
- Do not assume an unknown call returns `arg0`.
- Do not panic on unsupported MIR forms.

The target is **ResourceIdentityAnalysis**, not `AliasAnalysis`.

## Core Concept

Track:

```text
where concurrency resources are created,
how handles carry them,
where operations use them,
and whether they escape to threads / closures / unknown calls.
```

Do not ask:

```text
Do these arbitrary pointers alias?
```

Ask:

```text
Do these operations access the same Mutex / RwLock / Atomic / channel?
```

## Three Resource Classes

### Class A: Static / Global Resource

Examples:

```rust
static LOCK: Mutex<()> = Mutex::new(());
static ONCE: OnceLock<T> = OnceLock::new();
static FLAG: AtomicBool = AtomicBool::new(false);
```

Model as:

```rust
ResourceOrigin::Static { def_path, ty }
```

Rules:

- Same static item means `MustSame`.
- Different static items mean `MustDifferent`.
- Static resources are crate-global and can be used across functions.

### Class B: Struct-Field Resource

Examples:

```rust
struct S {
    lock: Mutex<()>,
    counter: AtomicUsize,
}
```

Model as:

```rust
ResourceOrigin::StructField {
    adt_path,
    field_path,
    field_ty,
}
```

Important Class-B assumption:

```text
If an ADT is Sync, or if we conservatively assume it may be shared,
then any method taking &self may be called concurrently on the same instance.
```

Therefore:

```text
self.lock in S::foo(&self)
self.lock in S::bar(&self)
```

is the same logical resource field under the shared-ADT assumption.

This analysis should report ADT-level thread-safety risks, not only concrete current execution bugs.

### Class C: Local-Created Resource

Examples:

```rust
fn f() {
    let m = Arc::new(Mutex::new(0));
    let m2 = Arc::clone(&m);
    std::thread::spawn(move || {
        let _g = m2.lock().unwrap();
    });
    let _g = m.lock().unwrap();
}
```

Model as:

```rust
ResourceOrigin::Local { function, loc, ty }
```

Rules:

- Constructors create fresh local resource IDs.
- Moves, borrows, reborrows, `Arc::clone`, `Rc::clone`, and field transfers propagate resource IDs.
- Closure capture and `thread::spawn` create escape facts.

## New Module Layout

Create a new module:

```text
src/analysis/resource/
```

Suggested files:

```text
src/analysis/resource/mod.rs
src/analysis/resource/resource.rs
src/analysis/resource/place.rs
src/analysis/resource/operation.rs
src/analysis/resource/escape.rs
src/analysis/resource/warning.rs
src/analysis/resource/global_index.rs
src/analysis/resource/struct_index.rs
src/analysis/resource/local_flow.rs
src/analysis/resource/summary.rs
src/analysis/resource/query.rs
src/analysis/resource/analysis.rs
```

If the existing repository structure prefers fewer files, it is acceptable to start with fewer files, but keep the conceptual separation.

## Core Types

Implement types equivalent to the following. Adjust imports and local type names to match the repository.

### `resource.rs`

```rust
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId {
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResourceKind {
    Mutex,
    RwLock,
    Atomic(AtomicKind),
    Condvar,
    Barrier,
    Once,
    OnceLock,
    LazyLock,
    Channel(ChannelKind),
    Sender(ChannelKind),
    Receiver(ChannelKind),
    LockGuard,
    RwLockReadGuard,
    RwLockWriteGuard,
    Arc,
    Rc,
    Box,
    ClosureEnv,
    ThreadHandle,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AtomicKind {
    Bool,
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    Ptr,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChannelKind {
    StdMpsc,
    StdSyncMpsc,
    Crossbeam,
    TokioMpsc,
    Flume,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResourceOrigin {
    Static {
        def_path: String,
        ty: String,
    },
    StructField {
        adt_path: String,
        field_path: FieldPath,
        field_ty: String,
    },
    Local {
        function: String,
        loc: MirLocation,
        ty: String,
    },
    Argument {
        function: String,
        local: Local,
        ty: String,
    },
    ChannelEndpoint {
        channel: Box<ResourceOrigin>,
        endpoint: ChannelEndpointKind,
    },
    Unknown {
        ty: String,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChannelEndpointKind {
    Sender,
    Receiver,
}
```

### `place.rs`

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MirLocation {
    pub bb: usize,
    pub stmt: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldPath(pub Vec<FieldKey>);

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FieldKey {
    Field(usize),
    FieldName(String),
    IndexAny,
    Deref,
    Opaque,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AbstractPlace {
    Local(Local),
    Field {
        base: Box<AbstractPlace>,
        path: FieldPath,
    },
    Static {
        def_path: String,
    },
    Deref(Box<AbstractPlace>),
    Unknown,
}
```

### `operation.rs`

```rust
pub type ResourceSet = std::collections::HashSet<ResourceId>;

#[derive(Clone, Debug)]
pub struct ResourceOperation {
    pub loc: MirLocation,
    pub kind: ResourceOperationKind,
    pub receiver: AbstractPlace,
    pub resources: ResourceSet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceOperationKind {
    Lock,
    TryLock,
    RwRead,
    RwWrite,
    UnlockByDrop,
    AtomicLoad,
    AtomicStore,
    AtomicSwap,
    AtomicCompareExchange,
    AtomicFetchAdd,
    AtomicFetchSub,
    AtomicFetchAnd,
    AtomicFetchOr,
    AtomicFetchXor,
    ChannelCreate,
    Send,
    Recv,
    TryRecv,
    CondvarWait,
    CondvarNotifyOne,
    CondvarNotifyAll,
    ThreadSpawn,
    Join,
    UnknownCall,
}
```

### `escape.rs`

```rust
#[derive(Clone, Debug)]
pub struct ResourceEscape {
    pub loc: MirLocation,
    pub resource: ResourceId,
    pub kind: EscapeKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EscapeKind {
    CapturedByClosure,
    SentToThread,
    Returned,
    StoredInStatic,
    StoredInStructField,
    PassedToUnknownCall,
}
```

### `query.rs`

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResourceAliasKind {
    MustSame,
    MaySame,
    MustDifferent,
    Unknown,
}
```

Set-comparison rules:

```text
MustSame:
  both sets are singleton and equal

MaySame:
  intersection non-empty or Unknown resource involved

MustDifferent:
  both known, no unknowns, disjoint

Unknown:
  insufficient information
```

## `LocalResourceFlow`

Implement:

```rust
pub struct LocalResourceFlow {
    pub direct: HashMap<AbstractPlace, ResourceSet>,
    pub contained: HashMap<AbstractPlace, ResourceSet>,
    pub guards: HashMap<AbstractPlace, ResourceSet>,
    pub borrow_origin: HashMap<Local, AbstractPlace>,
    pub operations: Vec<ResourceOperation>,
    pub escapes: Vec<ResourceEscape>,
    pub warnings: Vec<ResourceWarning>,
}
```

Meaning:

```text
direct(place):
  the place itself is the resource

contained(place):
  the place carries or contains concurrency resources

guards(place):
  the place is a guard or lock-result derived from resources
```

For most detectors:

```rust
concurrency_resources_of(place) = direct(place) ∪ contained(place)
```

## Transfer Rules

### Move / copy

```rust
dst = src
```

```text
direct(dst) += direct(src)
contained(dst) += contained(src)
guards(dst) += guards(src)
```

### Borrow / reborrow

```rust
dst = &place
dst = &mut place
```

```text
direct(dst) += direct(place)
contained(dst) += contained(place)
guards(dst) += guards(place)
borrow_origin[dst.local] = place
```

For:

```rust
dst = &*src
```

copy resources from `src` and record reborrow origin.

### Aggregate

```rust
dst = Struct { f0, f1, ... }
```

```text
field(dst, 0) gets resources(f0)
field(dst, 1) gets resources(f1)
```

Do not copy all fields into `dst` as direct identity.

For closure aggregate:

```text
closure.field_i gets resources(captured_i)
record CapturedByClosure for captured resources
```

### Field load

```rust
x = p.f
```

```text
resources(x) += resources(field(p, f))
```

If `p` is `self` and `p.f` matches `StructResourceIndex`, attach `ResourceOrigin::StructField`.

### Field store

```rust
p.f = x
```

```text
resources(field(p, f)) += resources(x)
```

If storing into a struct field, record `StoredInStructField` escape.

## Call Summaries

Function calls are usually MIR terminators. Handle call summaries in terminator processing.

Implement string-based callee classification first. It is acceptable for the first version.

Support these calls:

```text
Mutex::new
Mutex::lock
Mutex::try_lock

RwLock::new
RwLock::read
RwLock::write
RwLock::try_read
RwLock::try_write

Atomic*::new
Atomic*::load
Atomic*::store
Atomic*::swap
Atomic*::compare_exchange
Atomic*::fetch_add
Atomic*::fetch_sub
Atomic*::fetch_and
Atomic*::fetch_or
Atomic*::fetch_xor

Condvar::new
Condvar::wait
Condvar::notify_one
Condvar::notify_all

Barrier::new
Once::new
OnceLock::new
OnceLock::get
OnceLock::get_or_init
LazyLock

std::sync::mpsc::channel
std::sync::mpsc::sync_channel
Sender::send
Receiver::recv
Receiver::try_recv
Sender::clone

Arc::new
Arc::clone
Rc::new
Rc::clone
Box::new

Result::unwrap
Result::expect

std::thread::spawn
```

### Constructors

For resource constructors:

```text
Mutex::new
RwLock::new
Atomic*::new
Condvar::new
Barrier::new
Once::new
OnceLock::new
```

create fresh local `ResourceId`:

```text
direct(dest) += rid
contained(dest) += rid
```

### `Arc::new`, `Rc::new`, `Box::new`

```text
contained(dest) += resources(arg0)
```

Wrapper direct resources are optional. Lockbud detectors usually care about contained resources.

### `Arc::clone`, `Rc::clone`, `Clone::clone`

Resolve temporary borrow first:

```rust
_tmp = &a;
b = Arc::clone(move _tmp);
```

```text
resolve_borrow_arg(_tmp) = borrow_origin[_tmp] = a
resources(b) += resources(a)
```

### Lock calls

For:

```text
Mutex::lock
Mutex::try_lock
RwLock::read
RwLock::write
```

```text
receiver = resolve_receiver(arg0)
resources = concurrency_resources_of(receiver)

guards(dest) += resources
record ResourceOperation Lock/TryLock/RwRead/RwWrite
```

### `Result::unwrap` / `Result::expect`

```text
guards(dest) += guards(arg0)
direct(dest) += direct(arg0)
contained(dest) += contained(arg0)
```

This handles:

```rust
let g = self.lock.lock().unwrap();
```

### Atomic calls

For:

```text
Atomic*::load
Atomic*::store
Atomic*::swap
Atomic*::compare_exchange
Atomic*::fetch_*
```

```text
receiver = resolve_receiver(arg0)
resources = concurrency_resources_of(receiver)
record Atomic operation
```

### Channel creation

For:

```rust
let (tx, rx) = std::sync::mpsc::channel();
```

```text
create Channel resource C
create Sender(C)
create Receiver(C)
field(dest, 0) gets Sender(C)
field(dest, 1) gets Receiver(C)
record ChannelCreate(C)
```

### Sender clone

```text
resources(tx2) += resources(tx)
```

### Send / recv

```text
Sender::send
Receiver::recv
Receiver::try_recv
```

```text
receiver = resolve_receiver(arg0)
resources = concurrency_resources_of(receiver)
record Send / Recv operation
```

### `thread::spawn`

```text
closure = arg0
resources = resources captured by closure fields
for each resource: record SentToThread
record ThreadSpawn operation
```

### Unknown calls

Do not default-copy arg0 into destination.

Instead:

```text
If args contain resources:
  mark PassedToUnknownCall

If destination type is resource-like:
  create Unknown resource for dest

Emit ResourceWarning::UnknownCall
```

## Class-B ADT Shared-Method Analysis

Implement:

```rust
pub struct AdtConcurrencySummary {
    pub adt: AdtId,
    pub sync_assumption: SyncAssumption,
    pub resource_fields: Vec<FieldResource>,
    pub shared_methods: Vec<SharedMethodSummary>,
    pub findings: Vec<AdtConcurrencyFinding>,
}

pub enum SyncAssumption {
    ProvenSync,
    AssumedSyncBecauseSharedMethods,
    NotSyncButPotentialMisuse,
    Unknown,
}

pub struct SharedMethodSummary {
    pub method: InstanceId,
    pub receiver_kind: ReceiverKind,
    pub accesses: Vec<ResourceAccess>,
    pub lock_sequence: Vec<ResourceId>,
    pub atomic_ops: Vec<ResourceOperation>,
    pub channel_ops: Vec<ResourceOperation>,
    pub calls: Vec<MethodCall>,
}

pub enum ReceiverKind {
    SharedSelf,
    MutableSelf,
    OwnedSelf,
    NoSelf,
}
```

Rules:

```text
1. &self methods are assumed concurrently callable on the same instance.
2. &mut self methods are tracked but lower priority.
3. Same ADT + same field path in two &self methods = MustSame under shared-ADT assumption.
4. Different field paths = MustDifferent unless resource flow says otherwise.
5. If an &self method calls another &self method on self, import callee summary.
6. Avoid recursion with visited set.
```

## First Detectors

### Detector 1: lock operation grouping

Output:

```text
ResourceId -> all lock operations
```

### Detector 2: ADT lock-order risk

For each ADT:

```text
For every &self method:
  collect lock acquisition sequence over StructField resources.

If method A has L1 -> L2
and method B has L2 -> L1
then report potential ADT-internal deadlock.
```

Report wording:

```text
ADT `S` has shared-reference methods that may be called concurrently on the same instance.
They acquire resource fields in conflicting order:
  S::a: self.l1 -> self.l2
  S::b: self.l2 -> self.l1
Under the shared-ADT assumption, this ADT is not internally thread-safe.
```

### Detector 3: atomic operation grouping

Output:

```text
ResourceId -> atomic load/store/fetch operations
```

### Detector 4: channel endpoint grouping

Output:

```text
ChannelId -> sender operations / receiver operations
```

## Tests to Add First

### Test 1: local Mutex lock

```rust
fn f() {
    let m = Mutex::new(0);
    let g = m.lock().unwrap();
}
```

Expected:

```text
one Mutex local resource
one Lock operation
guard_source(g) == Mutex resource
```

### Test 2: Arc clone Mutex

```rust
fn f() {
    let m = Arc::new(Mutex::new(0));
    let m2 = Arc::clone(&m);
    let g1 = m.lock().unwrap();
    let g2 = m2.lock().unwrap();
}
```

Expected:

```text
g1 and g2 guard MustSame Mutex resource
```

### Test 3: struct field lock

```rust
struct S {
    lock: Mutex<()>,
}

impl S {
    fn a(&self) {
        let _g = self.lock.lock().unwrap();
    }

    fn b(&self) {
        let _g = self.lock.lock().unwrap();
    }
}
```

Expected:

```text
S.lock is StructField Mutex resource
S::a and S::b access MustSame resource under shared-ADT assumption
```

### Test 4: ADT lock-order risk

```rust
struct S {
    a: Mutex<()>,
    b: Mutex<()>,
}

impl S {
    fn f(&self) {
        let _a = self.a.lock().unwrap();
        let _b = self.b.lock().unwrap();
    }

    fn g(&self) {
        let _b = self.b.lock().unwrap();
        let _a = self.a.lock().unwrap();
    }
}
```

Expected:

```text
Report conflicting lock order:
S.a -> S.b
S.b -> S.a
```

### Test 5: static Mutex

```rust
static LOCK: Mutex<()> = Mutex::new(());

fn a() {
    let _g = LOCK.lock().unwrap();
}

fn b() {
    let _g = LOCK.lock().unwrap();
}
```

Expected:

```text
a and b lock same Static resource
```

### Test 6: Atomic struct field

```rust
struct S {
    flag: AtomicBool,
}

impl S {
    fn a(&self) {
        self.flag.load(Ordering::Relaxed);
    }

    fn b(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }
}
```

Expected:

```text
load and store use same StructField(S.flag) Atomic resource
```

### Test 7: mpsc channel

```rust
fn f() {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx2 = tx.clone();
    tx2.send(1).unwrap();
    rx.recv().unwrap();
}
```

Expected:

```text
tx and tx2 are Sender endpoint of same Channel
rx is Receiver endpoint of same Channel
send and recv grouped under same Channel
```

### Test 8: thread escape

```rust
fn f() {
    let m = Arc::new(Mutex::new(0));
    let m2 = Arc::clone(&m);
    std::thread::spawn(move || {
        let _g = m2.lock().unwrap();
    });
}
```

Expected:

```text
Mutex resource marked SentToThread
closure capture carries same Mutex resource
```

## Overnight Work Order

Follow this order:

```text
1. Create src/analysis/resource module and core data types.
2. Implement ResourceAliasKind set comparison.
3. Implement LocalResourceFlow with direct/contained/guards maps.
4. Implement basic MIR place lowering:
   Local, Field, Deref, Static/Unknown fallback.
5. Implement assignment transfers:
   copy, borrow, reborrow, aggregate, field load/store.
6. Implement call summary classifier by callee-name string matching.
7. Implement call transfers:
   constructors, Arc/Rc clone, lock, unwrap/expect, atomic ops, channel, thread::spawn.
8. Add operation and escape recording.
9. Add StructResourceIndex skeleton and Class-B self.field matching.
10. Add ADT &self method summaries with shared-ADT assumption.
11. Add first detector:
    group lock operations by ResourceId.
12. Add second detector:
    ADT lock-order conflict among &self methods.
13. Add unit tests 1–8.
14. Keep old Andersen untouched except do not use it in the new resource tests.
15. Run cargo fmt.
16. Run cargo test if feasible.
17. Print changed files, implemented features, tests added, remaining TODOs, and commands run.
```

## Completion Report Format

At the end, print:

```text
Summary:
- Files changed:
- Features implemented:
- Tests added:
- Tests passing:
- Remaining TODOs:
- Commands run:
```

## Final Reminder

The implementation target is:

```text
ResourceIdentityAnalysis
```

not:

```text
AndersenAnalysis
```

Track:

```text
resource creation,
resource propagation,
resource operations,
resource escape,
ADT shared-method risks.
```

Do not solve arbitrary pointer aliasing.
