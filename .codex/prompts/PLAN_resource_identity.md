Below is the **overnight implementation plan**. It replaces the Andersen-style alias analysis with a Rust-aware **Resource Identity Analysis** designed for Lockbud’s concurrency detectors.

The key premise: for well-checked Rust MIR, concurrency analysis should track **resource identity and resource use**, not arbitrary pointer aliases. This matches Rust’s `Sync` meaning: `T: Sync` means `&T` can be shared safely between threads, so an ADT’s `&self` methods are the right abstraction for potential concurrent use. ([doc.rust-lang.org][1])

---

# Goal

Implement:

```text
ResourceIdentityAnalysis
```

instead of:

```text
Andersen AliasAnalysis
```

The analysis should answer:

```text
1. Which Mutex/RwLock does this LockGuard come from?
2. Which Atomic object does this load/store/fetch_* access?
3. Which Sender/Receiver belong to the same channel?
4. Which resource fields of a Sync/assumed-Sync ADT are accessed by &self methods?
5. Which local-created resources escape to thread/closure/unknown calls?
```

It should not try to answer general C-style pointer aliasing.

---

# Important design decision

Use three resource classes:

```text
Class A: Static/global resource
Class B: Struct-field resource
Class C: Local-created resource
```

These should become the foundation of the implementation.

---

# Class A: Static/global resource

Examples:

```rust
static LOCK: Mutex<()> = Mutex::new(());
static ONCE: OnceLock<T> = OnceLock::new();
static FLAG: AtomicBool = AtomicBool::new(false);
```

Model:

```rust
ResourceOrigin::Static {
    def_path: String,
    ty: String,
}
```

Meaning:

```text
Same static item => MustSame resource.
Different static item => MustDifferent resource.
```

Implementation:

```text
Build a crate-level GlobalResourceIndex.
Find static/global items whose type is Mutex/RwLock/Atomic/Once/OnceLock/LazyLock/Condvar/etc.
When MIR uses the static, attach the same ResourceId.
```

This needs no Andersen analysis.

---

# Class B: Struct-field resource

Examples:

```rust
struct S {
    lock: Mutex<()>,
    counter: AtomicUsize,
    once: OnceLock<T>,
}
```

Model:

```rust
ResourceOrigin::StructField {
    adt_path: String,
    field_path: FieldPath,
    field_ty: String,
}
```

Main assumption:

```text
If an ADT is Sync, or if we conservatively assume it may be shared,
then any method taking &self may be called concurrently on the same instance.
```

Therefore:

```text
self.lock in S::foo(&self)
self.lock in S::bar(&self)

=> MustSame logical resource field under the shared-ADT assumption.
```

This is intentionally conservative. Even if the current program does not call both methods from different threads, the ADT’s design may permit future misuse. If the methods are not safe under concurrent calls, the ADT should not be considered internally thread-safe.

Implementation:

```text
1. Build StructResourceIndex from ADT field types.
2. For each impl method taking &self, analyze accesses to self.resource_field.
3. Summarize each &self method:
   - locks acquired
   - atomic operations
   - channel operations
   - condvar operations
   - calls to helper &self methods
4. Compare &self methods of the same ADT under same-receiver assumption.
```

This supports ADT-level detectors:

```text
Potential deadlock:
  S::a locks self.l1 -> self.l2
  S::b locks self.l2 -> self.l1

Potential atomicity issue:
  S::check loads self.flag then accesses self.data
  S::update writes self.flag / self.data

Potential channel misuse:
  S::send uses self.tx
  S::recv uses self.rx
```

---

# Class C: Local-created resource

Examples:

```rust
fn f() {
    let m = Arc::new(Mutex::new(0));
    let m2 = Arc::clone(&m);

    thread::spawn(move || {
        m2.lock().unwrap();
    });

    m.lock().unwrap();
}
```

Model:

```rust
ResourceOrigin::Local {
    function: String,
    loc: MirLocation,
    ty: String,
}
```

Rules:

```text
Mutex::new / RwLock::new / Atomic*::new / channel()
    => create fresh local ResourceId

move/copy/borrow/reborrow
    => propagate ResourceId

Arc::new / Rc::new / Box::new
    => destination carries contained resource

Arc::clone / Rc::clone
    => clone carries same resource

closure capture
    => closure field carries captured resource

thread::spawn
    => mark captured resources as SentToThread
```

For local resources, use a **forward resource-flow analysis**, not Andersen.

---

# Data model to implement

Create module:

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

---

## `resource.rs`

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

---

## `place.rs`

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

---

## `operation.rs`

```rust
#[derive(Clone, Debug)]
pub struct ResourceOperation {
    pub loc: MirLocation,
    pub kind: ResourceOperationKind,
    pub receiver: AbstractPlace,
    pub resources: ResourceSet,
}

pub type ResourceSet = std::collections::HashSet<ResourceId>;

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

---

## `escape.rs`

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

---

## `query.rs`

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResourceAliasKind {
    MustSame,
    MaySame,
    MustDifferent,
    Unknown,
}
```

Rules:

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

---

# Top-level analysis API

```rust
pub struct ResourceIdentityAnalysis {
    pub global_index: GlobalResourceIndex,
    pub struct_index: StructResourceIndex,
    pub functions: HashMap<InstanceId, LocalResourceFlow>,
    pub adt_summaries: HashMap<AdtId, AdtConcurrencySummary>,
}

impl ResourceIdentityAnalysis {
    pub fn new(crate_ctx: &CrateContext) -> Self;

    pub fn resources_of(
        &self,
        instance: InstanceId,
        place: &AbstractPlace,
    ) -> ResourceSet;

    pub fn guard_source(
        &self,
        instance: InstanceId,
        guard: &AbstractPlace,
    ) -> ResourceSet;

    pub fn same_resource(
        &self,
        a: &ResourceSet,
        b: &ResourceSet,
    ) -> ResourceAliasKind;

    pub fn same_lock_object(
        &self,
        a: &ResourceSet,
        b: &ResourceSet,
    ) -> ResourceAliasKind;

    pub fn same_atomic_object(
        &self,
        a: &ResourceSet,
        b: &ResourceSet,
    ) -> ResourceAliasKind;

    pub fn same_channel(
        &self,
        a: &ResourceSet,
        b: &ResourceSet,
    ) -> ResourceAliasKind;
}
```

If the existing codebase is still single-body oriented, Codex can first implement:

```rust
impl LocalResourceFlow {
    pub fn new(body: &Body) -> Self;
}
```

and add crate-level indices later.

---

# Implementation phases for Codex

## Phase 0: Do not patch Andersen directly

Do **not** spend the night fixing the old Andersen logic.

Keep old code if needed, but introduce a new module:

```text
src/analysis/resource/
```

The old Lockbud Andersen code has useful cases, but its core approximations should not be reused:

```text
Do not use Alloc(place) for every Place.
Do not use add_partial_copy.
Do not copy all aggregate fields into the base.
Do not use AliasCopy.
Do not assume unknown call returns arg0.
```

The old code itself shows these Rust-specific special cases: `Arc::clone`, `ptr::read`, `AtomicPtr::store`, constants, and closure upvars. Treat those as evidence that this should become a resource-summary analysis.

---

## Phase 1: Add core types

Implement:

```text
resource.rs
place.rs
operation.rs
escape.rs
warning.rs
query.rs
```

Add unit tests for equality/hash behavior:

```text
ResourceId equality
StructField ResourceOrigin equality
Local ResourceOrigin equality by function + loc
Channel endpoint origin equality
FieldPath equality
ResourceAliasKind set comparison
```

---

## Phase 2: Implement type classifiers

Create:

```text
summary.rs
```

Implement functions:

```rust
pub fn classify_resource_type(ty: &Type) -> Option<ResourceKind>;

pub fn is_mutex_ty(ty: &Type) -> bool;
pub fn is_rwlock_ty(ty: &Type) -> bool;
pub fn is_atomic_ty(ty: &Type) -> Option<AtomicKind>;
pub fn is_once_ty(ty: &Type) -> bool;
pub fn is_once_lock_ty(ty: &Type) -> bool;
pub fn is_condvar_ty(ty: &Type) -> bool;
pub fn is_channel_sender_ty(ty: &Type) -> Option<ChannelKind>;
pub fn is_channel_receiver_ty(ty: &Type) -> Option<ChannelKind>;
pub fn is_arc_ty(ty: &Type) -> bool;
pub fn is_rc_ty(ty: &Type) -> bool;
pub fn is_box_ty(ty: &Type) -> bool;
```

Also implement callee-name classifiers:

```rust
pub fn classify_call(callee_name: &str) -> Option<CallSummaryKind>;
```

Start with string matching. It is acceptable for the first version.

Must support:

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
Atomic*::fetch_add/sub/and/or/xor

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

Remember: MIR calls are usually terminators. `rustc_public` exposes MIR bodies as CFG blocks with statements and terminators; call handling should be in terminator processing, not rvalue-only processing. ([doc.rust-lang.org][2])

---

## Phase 3: Implement `StructResourceIndex`

Create:

```rust
pub struct StructResourceIndex {
    pub fields: HashMap<AdtId, Vec<FieldResource>>,
}
```

```rust
pub struct FieldResource {
    pub resource: ResourceId,
    pub field_path: FieldPath,
    pub field_name: Option<String>,
    pub kind: ResourceKind,
    pub ty: String,
}
```

Implementation requirements:

```text
1. Iterate local ADTs if available.
2. Inspect field types.
3. If field type directly is Mutex/RwLock/Atomic/etc., create ResourceOrigin::StructField.
4. Recursively inspect nested fields up to max depth = 4.
5. Handle wrappers:
   Arc<Mutex<T>>
   Box<Mutex<T>>
   Option<Mutex<T>>
   Vec<Mutex<T>> as IndexAny
6. Avoid infinite recursion on recursive types.
```

If `rustc_public` does not easily expose all ADT fields yet, implement the interface and add TODO adapters. Codex should not block on perfect ADT enumeration.

---

## Phase 4: Implement `GlobalResourceIndex`

Create:

```rust
pub struct GlobalResourceIndex {
    pub statics: HashMap<String, ResourceId>,
}
```

Implementation requirements:

```text
1. Iterate local static/global items if available.
2. Classify static type.
3. Create ResourceOrigin::Static.
4. During local flow, if a Place/Operand refers to that static, attach the ResourceId.
```

If static item enumeration is hard in current `rustc_public`, implement the data structure and use it through a stub adapter. Do not block the whole implementation.

---

## Phase 5: Implement `LocalResourceFlow`

Core struct:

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

Important distinction:

```text
direct(place):
  the place itself is the resource

contained(place):
  the place carries/contains concurrency resources
```

Examples:

```text
m = Mutex::new()
  direct(m) = { Mutex M0 }
  contained(m) = { Mutex M0 }

a = Arc::new(m)
  direct(a) may contain Arc A0 optionally
  contained(a) = { Mutex M0 }

s = S { lock: m }
  contained(field(s, lock)) = { Mutex M0 }
```

For most detectors use:

```rust
concurrency_resources_of(place) = direct(place) ∪ contained(place)
```

---

# Local flow transfer rules

## Statement: move/copy

```rust
dst = src
```

Transfer:

```text
direct(dst) += direct(src)
contained(dst) += contained(src)
guards(dst) += guards(src)
```

Use only for resource-like values. If typing is hard, safe over-approximation is okay inside resource maps because empty src does nothing.

---

## Statement: borrow

```rust
dst = &place
dst = &mut place
```

Transfer:

```text
direct(dst) += direct(place)
contained(dst) += contained(place)
guards(dst) += guards(place)
borrow_origin[dst.local] = place
```

For reborrow:

```rust
dst = &*src
```

Transfer:

```text
dst copies resources(src)
borrow_origin[dst.local] = src
```

---

## Statement: aggregate

```rust
dst = Struct { f0, f1, ... }
```

Transfer:

```text
field(dst, 0) gets resources(f0)
field(dst, 1) gets resources(f1)
...
```

Do **not** copy all field resources into `dst` as direct identity.

For closure aggregate:

```text
closure.field_i gets resources(captured_i)
record ResourceEscape::CapturedByClosure for captured resources
```

---

## Statement: field load

```rust
x = p.f
```

Transfer:

```text
resources(x) += resources(field(p, f))
```

If `p` is `self` and `p.f` matches `StructResourceIndex`, also attach:

```text
ResourceOrigin::StructField(ADT.f)
```

---

## Statement: field store

```rust
p.f = x
```

Transfer:

```text
resources(field(p, f)) += resources(x)
```

If field is a struct resource field, record:

```text
ResourceEscape::StoredInStructField
```

for resources stored into it.

---

# Terminator call summaries

## Constructors

```text
Mutex::new
RwLock::new
Atomic*::new
Condvar::new
Barrier::new
Once::new
OnceLock::new
```

Transfer:

```text
create ResourceId::Local { function, loc, ty }
direct(dest) += rid
contained(dest) += rid
```

---

## `Arc::new`, `Rc::new`, `Box::new`

Transfer:

```text
contained(dest) += resources(arg0)
```

Optionally record wrapper direct resource:

```text
direct(dest) += Arc/Rc/Box wrapper resource
```

But for Lockbud detectors, contained resource is more important.

---

## `Arc::clone`, `Rc::clone`, `Clone::clone`

Transfer:

```text
src = resolve_borrow_arg(arg0)
resources(dest) += resources(src)
```

MIR often creates a temporary borrow before clone:

```rust
_tmp = &a;
b = Arc::clone(move _tmp);
```

So:

```text
resolve_borrow_arg(_tmp) = borrow_origin[_tmp] = a
```

---

## Lock calls

```text
Mutex::lock
Mutex::try_lock
RwLock::read
RwLock::write
```

Transfer:

```text
receiver = resolve_receiver(arg0)
resources = concurrency_resources_of(receiver)

guards(dest) += resources

record ResourceOperation {
  kind: Lock / TryLock / RwRead / RwWrite,
  receiver,
  resources,
}
```

`Mutex` guards are RAII guards; Rust’s `Mutex` docs describe that protected data is accessed through guards returned by `lock` and `try_lock`. ([doc.rust-lang.org][3])

---

## `Result::unwrap` / `Result::expect`

For lock results:

```text
guards(dest) += guards(arg0)
direct(dest) += direct(arg0)
contained(dest) += contained(arg0)
```

This handles:

```rust
let g = self.lock.lock().unwrap();
```

---

## Atomic calls

```text
Atomic*::load
Atomic*::store
Atomic*::swap
Atomic*::compare_exchange
Atomic*::fetch_*
```

Transfer:

```text
receiver = resolve_receiver(arg0)
resources = concurrency_resources_of(receiver)

record ResourceOperation {
  kind: AtomicLoad / AtomicStore / AtomicRmw / ...
  receiver,
  resources,
}
```

Do not use pointer aliasing.

---

## Channel creation

```rust
let (tx, rx) = std::sync::mpsc::channel();
```

Transfer:

```text
create channel ResourceId C
create sender ResourceId Sender(C)
create receiver ResourceId Receiver(C)

field(dest, 0) gets Sender(C)
field(dest, 1) gets Receiver(C)

record ChannelCreate(C)
```

The standard library’s `sync_channel` returns `(SyncSender, Receiver)`, and `mpsc::channel` similarly creates sender/receiver endpoints; model these as endpoint resources tied to one channel identity. ([doc.rust-lang.org][4])

---

## Sender clone

```rust
tx2 = tx.clone()
```

Transfer:

```text
resources(tx2) += resources(tx)
```

---

## Send / recv

```text
Sender::send
Receiver::recv
Receiver::try_recv
```

Transfer:

```text
receiver = resolve_receiver(arg0)
resources = concurrency_resources_of(receiver)

record Send / Recv operation
```

`same_channel(tx, rx)` should compare endpoint origins.

---

## `thread::spawn`

Transfer:

```text
closure = arg0
resources = resources captured by closure fields

for each resource:
  record ResourceEscape {
    kind: SentToThread,
    loc,
    resource,
  }

record ThreadSpawn operation
```

Also propagate closure-captured resources to the closure body later if the current infrastructure supports closure body analysis.

---

## Unknown calls

Do **not** do:

```text
dest = arg0
```

Instead:

```text
If args contain resources:
  mark PassedToUnknownCall

If dest type is resource-like:
  create Unknown resource for dest

Emit ResourceWarning::UnknownCall
```

This is critical.

---

# Class B ADT shared-method analysis

Add:

```rust
pub struct AdtConcurrencySummary {
    pub adt: AdtId,
    pub sync_assumption: SyncAssumption,
    pub resource_fields: Vec<FieldResource>,
    pub shared_methods: Vec<SharedMethodSummary>,
    pub findings: Vec<AdtConcurrencyFinding>,
}
```

```rust
pub enum SyncAssumption {
    ProvenSync,
    AssumedSyncBecauseSharedMethods,
    NotSyncButPotentialMisuse,
    Unknown,
}
```

```rust
pub struct SharedMethodSummary {
    pub method: InstanceId,
    pub receiver_kind: ReceiverKind,
    pub accesses: Vec<ResourceAccess>,
    pub lock_sequence: Vec<ResourceId>,
    pub atomic_ops: Vec<ResourceOperation>,
    pub channel_ops: Vec<ResourceOperation>,
    pub calls: Vec<MethodCall>,
}
```

```rust
pub enum ReceiverKind {
    SharedSelf,
    MutableSelf,
    OwnedSelf,
    NoSelf,
}
```

Rules:

```text
1. Only &self methods are assumed concurrently callable.
2. &mut self methods are tracked but lower priority.
3. Same ADT + same field path in two &self methods = MustSame under shared-ADT assumption.
4. Different field paths = MustDifferent unless resource flow says otherwise.
5. If an &self method calls another &self method on self, import callee summary.
6. Avoid recursion with visited set.
```

---

# First detectors to implement

## Detector 1: Same lock resource grouping

Output:

```text
ResourceId -> all lock operations
```

This validates the analysis.

---

## Detector 2: ADT lock-order risk

For each ADT:

```text
For every &self method:
  collect lock acquisition sequence over StructField resources.

If method A has order L1 -> L2
and method B has order L2 -> L1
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

---

## Detector 3: Atomic operation grouping

Output:

```text
ResourceId -> atomic load/store/fetch operations
```

This validates whether `self.atomic.load()` and `self.atomic.store()` are matched to the same `StructField` resource.

---

## Detector 4: Channel endpoint grouping

Output:

```text
ChannelId -> sender operations / receiver operations
```

Validate:

```rust
let (tx, rx) = channel();
let tx2 = tx.clone();
tx2.send(...);
rx.recv();
```

Expected:

```text
tx, tx2, rx belong to same channel.
```

---

# Unit tests Codex should add first

## Test 1: local Mutex lock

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

---

## Test 2: Arc clone Mutex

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

---

## Test 3: struct field lock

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

---

## Test 4: ADT lock-order risk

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

---

## Test 5: static Mutex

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

---

## Test 6: Atomic struct field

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

---

## Test 7: mpsc channel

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

---

## Test 8: thread escape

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

---

# Overnight execution order

Give Codex this exact order:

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
```

---

# Hard warnings for Codex

```text
1. Do not implement general Andersen pointer analysis.
2. Do not create Alloc(place) for every MIR Place.
3. Do not add prefix-copy between p and p.f.
4. Do not treat aggregate construction as dst = field0 + field1 + ...
5. Do not assume unknown call returns arg0.
6. Do not use AliasCopy.
7. Calls are terminators in MIR; do not look only at Rvalue.
8. Do not panic on unsupported MIR forms; emit ResourceWarning.
9. Use Rust type/function-name summaries heavily.
10. For Class B, report ADT-level risks under the shared-ADT assumption, not definite concrete execution bugs.
```

---

# Final summary for Codex

```text
Replace the planned Andersen alias analysis with ResourceIdentityAnalysis.

The analysis tracks concurrency resource identity in three scopes:
  A. Static/global resources
  B. Struct-field resources
  C. Local-created resources

For Class B, assume &self methods of a Sync or potentially shared ADT may be called concurrently on the same instance. Therefore self.lock, self.atomic, self.tx, self.rx, etc. are logical shared resources across all &self methods.

The analysis should propagate ResourceId through safe Rust MIR patterns:
  constructors, moves, borrows, reborrows, Arc/Rc clone,
  aggregate fields, field load/store, closure capture, thread spawn,
  lock/atomic/channel method calls.

The output should be:
  ResourceId sets per place,
  guard -> source resource,
  operation list,
  escape list,
  ADT shared-method summaries,
  and first detectors for lock grouping, lock-order conflict, atomic grouping, channel grouping, and thread escape.

Do not solve arbitrary pointer aliasing.
Track where concurrency resources come from, how handles carry them, and where operations use them.
```

[1]: https://doc.rust-lang.org/nomicon/send-and-sync.html?utm_source=chatgpt.com "Send and Sync - The Rustonomicon"
[2]: https://doc.rust-lang.org/nightly/nightly-rustc/rustc_public/mir/body/struct.Terminator.html?utm_source=chatgpt.com "Terminator in rustc_public::mir::body"
[3]: https://doc.rust-lang.org/std/sync/struct.Mutex.html?utm_source=chatgpt.com "Mutex in std::sync"
[4]: https://doc.rust-lang.org/std/sync/mpsc/?utm_source=chatgpt.com "Module mpsc - std::sync"
