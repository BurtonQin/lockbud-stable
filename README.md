# lockbud-stable

## Goal

Use Rust Stable-MIR primarily to prove no concurrency issues exist in user-defined ADT:
1. deadlock
2. data race
3. atomicity violation (developer confirm required)

No matter how user call methods of ADT in whatever order, threads, etc,
the above concurrency issues will not happen.

## Assume

1. Only check current crates' code. Dot not guarantee third-party lib.
2. Only use the concurrency primitives covered in this checker.
3. Only visit user-defined ADT's fields through ADT methods instead of direct access.
4. Only the concurrency primitives used in ADT methods are considered, including ADT's fields and global.

## Plan

Split the goal into **three levels of guarantee**.

```text
Level 1: Shareability
  Find user-defined ADTs that can be shared across threads.
  Exact check: ADT instance implements Sync.

Level 2: Data-race freedom
  Mostly provable for safe Rust if ADT: Sync and no unsafe interior access escapes.
  Needs extra checks for UnsafeCell, raw pointers, NonNull, FFI, unsafe methods.

Level 3: Deadlock freedom
  Not generally decidable for arbitrary Rust.
  Prove only under a restricted locking discipline, e.g. global lock ordering / no blocking while holding locks / no recursive lock acquisition.
```

For your analyzer, I would build this:

```text
User-defined shared ADT analyzer

Input:
  current crate

Find:
  1. local user-defined ADTs
  2. ADTs with &self methods
  3. ADTs that are Sync
  4. concurrency primitives in ADT fields, recursively
  5. global static concurrency primitives
  6. method → primitive-use relations
  7. method → lock/channel/atomic effects
  8. lock acquisition order graph
  9. warnings/proofs:
      - data race
      - deadlock
      - atomicity evidence
```

Stable-MIR can be your main IR for MIR bodies, type inspection, method body analysis, statics, trait impls, and instance/type queries; your pasted `CompilerInterface` exposes relevant queries such as `crate_statics`, `trait_impls`, `trait_impl`, `def_ty`, `def_ty_with_args`, `ty_kind`, `adt_kind`, `mir_body`, `instance_body`, `instance_ty`, and `all_local_items`, but note that `all_local_items()` only covers local crate items with MIR bodies, not every ADT definition.  The public `rustc_public` docs also expose `mir`, `ty`, `crate_def`, `compiler_interface`, and `rustc_internal` modules, so this hybrid architecture is realistic. ([Rust Documentation][1])

---

## 1. Definition of “shareable ADT”

For your purpose:

```rust
struct Foo {
    // fields
}

impl Foo {
    fn bar(&self) {}
}
```

Define a candidate as:

```text
CandidateSharedAdt =
  local user-defined ADT
  AND has at least one inherent method with &self receiver
  AND Ty: Sync is provable
```

Important:

```text
fn bar(&self) does not imply Foo: Sync.
Foo: Sync implies &Foo can be shared across threads.
```

So the real check is:

```text
Foo<args>: Sync
```

Rust’s `Sync` means references to the type are safe to share between threads; the standard docs define `Mutex<T>` as a primitive protecting shared data, where data access is mediated by lock guards. ([Rust Documentation][2])

For generic ADTs, report per observed instantiation:

```rust
struct Foo<T> {
    inner: T,
}

impl<T> Foo<T> {
    fn bar(&self) {}
}
```

Report:

```text
Foo<u32>: Sync
Foo<Arc<X>>: Sync
Foo<Rc<X>>: not Sync
Foo<T>: Sync under ParamEnv { T: Sync }
Foo<T>: not proven Sync under ParamEnv {}
```

---

## 2. Main data model

Use canonical **resource IDs** for fields and globals.

```rust
#[derive(Debug, Clone, Hash, Eq, PartialEq)]
pub enum ResourceOwner {
    AdtField {
        adt: String,          // crate::Foo
        field_path: Vec<String>, // ["inner", "lock"]
    },
    Static {
        name: String,         // crate::GLOBAL_LOCK
    },
}

#[derive(Debug, Clone)]
pub enum ConcurrencyPrimitiveKind {
    Mutex,
    RwLock,
    Condvar,
    Atomic { atomic_ty: String },
    OnceLock,
    LazyLock,
    Once,
    Barrier,
    ChannelSender,
    ChannelReceiver,
    UnsafeCell,
    Cell,
    RefCell,
    RawPtr,
    NonNull,
    OtherInteriorMutable,
}

#[derive(Debug, Clone)]
pub struct Resource {
    pub id: ResourceId,
    pub owner: ResourceOwner,
    pub kind: ConcurrencyPrimitiveKind,
    pub ty_pretty: String,
}

#[derive(Debug, Clone)]
pub struct SharedAdt {
    pub adt_def: String,
    pub instantiated_ty: String,
    pub kind: AdtKind,
    pub sync_status: SyncStatus,
    pub shared_methods: Vec<MethodId>,
    pub resources: Vec<ResourceId>,
}

#[derive(Debug, Clone)]
pub enum SyncStatus {
    ProvenSync,
    NotProvenSync,
    ExplicitNegative,
    Ambiguous,
    SolverOverflow,
}

#[derive(Debug, Clone)]
pub enum MethodEffect {
    Lock {
        resource: ResourceId,
        mode: LockMode,
        span: String,
    },
    TryLock {
        resource: ResourceId,
        mode: LockMode,
        span: String,
    },
    Unlock {
        resource: ResourceId,
        span: String,
    },
    AtomicLoad {
        resource: ResourceId,
        ordering: String,
        span: String,
    },
    AtomicStore {
        resource: ResourceId,
        ordering: String,
        span: String,
    },
    AtomicRmw {
        resource: ResourceId,
        op: String,
        ordering: String,
        span: String,
    },
    ChannelSend {
        resource: ResourceId,
        blocking: bool,
        span: String,
    },
    ChannelRecv {
        resource: ResourceId,
        blocking: bool,
        span: String,
    },
    CondvarWait {
        condvar: ResourceId,
        mutex: Option<ResourceId>,
        span: String,
    },
    CondvarNotify {
        condvar: ResourceId,
        all: bool,
        span: String,
    },
    UnsafeAccess {
        resource: Option<ResourceId>,
        reason: String,
        span: String,
    },
}
```

For deadlock:

```rust
#[derive(Debug, Clone)]
pub struct LockOrderEdge {
    pub from: ResourceId,
    pub to: ResourceId,
    pub method: MethodId,
    pub path: String,
    pub span: String,
}

#[derive(Debug, Clone)]
pub struct BlockingWhileHolding {
    pub held: Vec<ResourceId>,
    pub blocking_op: MethodEffect,
    pub method: MethodId,
}
```

For atomicity review:

```rust
#[derive(Debug, Clone)]
pub struct AtomicityEvidence {
    pub method: MethodId,
    pub reads: Vec<ResourceId>,
    pub writes: Vec<ResourceId>,
    pub locks_held: Vec<ResourceId>,
    pub atomics_used: Vec<ResourceId>,
    pub channels_used: Vec<ResourceId>,
    pub calls: Vec<MethodId>,
}
```

---

## 3. Analysis pipeline

### Phase A: enumerate user-defined ADTs

Use HIR/TyCtxt restrictively.

```text
local_user_adts =
  DefKind::Struct
  DefKind::Enum
  optionally DefKind::Union
```

Tuple struct is still a struct ADT:

```rust
struct Foo(u32); // DefKind::Struct, not TyKind::Tuple
```

Do not include normal tuple types:

```rust
(u32, bool) // not user-defined ADT
```

---

### Phase B: find ADTs with `&self` methods

For each local ADT:

```text
tcx.inherent_impls(adt_def_id)
  -> associated_items
  -> functions
  -> first argument type
  -> keep if receiver is &Self / &Foo / &'a Foo
```

You want only non-mutable shared receiver:

```rust
fn a(&self)             // yes
fn b(self: &Self)       // yes
fn c(&mut self)         // no for your current model
fn d(self)              // no
fn e(self: Arc<Self>)   // optional later
```

---

### Phase C: collect instantiated ADT types from Stable-MIR

Walk MIR bodies and recursively visit every type appearing in:

```text
locals
arguments
return place
place projections
rvalues
aggregates
constants
call operands
call destination
drop place
static initializers if available
```

Keep only:

```text
TyKind::Adt(adt_def, args)
where adt_def is local_user_adts
```

Then join with Phase B:

```text
Foo<u32> is interesting only if base ADT Foo has &self methods.
```

---

### Phase D: check `Sync`

Use rustc trait solver:

```text
goal = Foo<args>: Sync
param_env = tcx.param_env(mir_owner)
```

Result:

```text
ProvenSync:
  candidate is shareable

NotProvenSync / Ambiguous:
  do not claim shareability

ExplicitNegative:
  definitely not shareable
```

Do not implement `Sync` manually by recursive field rules. Recursive field scanning is useful for explanations, but the exact judgment should come from the compiler.

---

## 4. Recursive field scan

For each candidate ADT, recursively inspect fields.

Example:

```rust
struct Foo {
    a: Mutex<State>,
    b: Inner,
}

struct Inner {
    c: RwLock<Map>,
    d: AtomicUsize,
}
```

You should find:

```text
Foo.a       -> Mutex<State>
Foo.b.c     -> RwLock<Map>
Foo.b.d     -> AtomicUsize
```

Recognize at least:

```text
std::sync::Mutex
std::sync::RwLock
std::sync::Condvar
std::sync::Once
std::sync::OnceLock
std::sync::LazyLock
std::sync::Barrier

std::sync::atomic::AtomicBool
std::sync::atomic::AtomicI8/I16/I32/I64/Isize
std::sync::atomic::AtomicU8/U16/U32/U64/Usize
std::sync::atomic::AtomicPtr

std::sync::mpsc::Sender
std::sync::mpsc::SyncSender
std::sync::mpsc::Receiver

std::cell::UnsafeCell
std::cell::Cell
std::cell::RefCell

*const T
*mut T
core::ptr::NonNull<T>
```

Optional external primitives:

```text
parking_lot::Mutex
parking_lot::RwLock
tokio::sync::Mutex
tokio::sync::RwLock
crossbeam_channel::Sender
crossbeam_channel::Receiver
flume::Sender
flume::Receiver
dashmap::DashMap
arc_swap::ArcSwap
```

But classify async locks separately:

```text
std::sync::Mutex      -> blocking OS/thread lock
tokio::sync::Mutex    -> async lock, deadlock model differs
```

---

## 5. Global static concurrency primitives

Analyze static items too.

Stable-MIR gives static definitions through `crate_statics(crate_num)` in the interface you pasted. 

Collect:

```rust
static GLOBAL_LOCK: Mutex<u32> = Mutex::new(0);
static GLOBAL_ATOMIC: AtomicUsize = AtomicUsize::new(0);
static GLOBAL_CELL: UnsafeCell<u32> = UnsafeCell::new(0);
```

Resource IDs:

```text
static crate::GLOBAL_LOCK
static crate::GLOBAL_ATOMIC
static crate::GLOBAL_CELL
```

Also scan nested static types:

```rust
static GLOBAL_STATE: Global = Global {
    lock: Mutex::new(...),
};
```

Resource:

```text
crate::GLOBAL_STATE.lock -> Mutex
```

---

## 6. Method effect analysis

For each `&self` method of a candidate ADT, walk its MIR and identify primitive operations.

### Lock effects

Recognize calls such as:

```rust
self.lock.lock()
self.lock.try_lock()
self.rw.read()
self.rw.write()
```

Classify:

```text
Mutex::lock       -> Lock(mode = Exclusive, blocking = true)
Mutex::try_lock   -> TryLock(mode = Exclusive, blocking = false)

RwLock::read      -> Lock(mode = Shared, blocking = true)
RwLock::try_read  -> TryLock(mode = Shared, blocking = false)
RwLock::write     -> Lock(mode = Exclusive, blocking = true)
RwLock::try_write -> TryLock(mode = Exclusive, blocking = false)
```

`Mutex<T>` protects data through lock guards returned by `lock`/`try_lock`; Rust’s docs explicitly describe the guard-mediated access pattern. ([Rust Documentation][2]) `RwLock` differs because it supports multiple readers or one writer, and its poisoning behavior also differs from `Mutex`. ([Rust Documentation][3])

### Condvar effects

Recognize:

```rust
condvar.wait(guard)
condvar.wait_while(guard, ...)
condvar.notify_one()
condvar.notify_all()
```

Condvar wait is special:

```text
Condvar::wait:
  releases associated mutex
  blocks
  reacquires mutex before returning
```

So in the lock-state model, treat it as:

```text
Unlock(M)
BlockingWait(C)
Lock(M)
```

The Condvar docs/examples describe the wait operation as requiring a `MutexGuard`, temporarily unlocking while sleeping, then relocking before returning. ([Mara][4])

### Atomic effects

Recognize:

```rust
load(Ordering)
store(Ordering)
swap(Ordering)
compare_exchange(...)
fetch_add(...)
fetch_sub(...)
fetch_or(...)
fetch_and(...)
fetch_xor(...)
```

Record:

```text
atomic resource
operation kind
ordering
method
span
```

For data-race freedom, atomics are fine.

For atomicity review, they are important evidence.

### Channel effects

Recognize:

```rust
send
try_send
recv
try_recv
recv_timeout
```

Classify:

```text
send on bounded channel     -> potentially blocking
send on unbounded channel   -> usually nonblocking but may allocate/panic
recv                        -> blocking
try_recv                    -> nonblocking
```

For `std::sync::mpsc`, `sync_channel` send may block, while ordinary unbounded `channel` send usually does not block waiting for capacity. Your analyzer should track constructor origin when possible.

---

## 7. Data-race proof strategy

You can give a strong result under these assumptions:

```text
Assumptions:
  1. Only safe Rust is considered, or unsafe blocks are separately audited.
  2. Fields are private and do not escape except through analyzed methods.
  3. The ADT instance is shared only by &ADT / Arc<ADT>, not by raw pointers.
  4. Candidate type is proven Sync by rustc.
  5. No unchecked UnsafeCell/raw pointer mutation occurs in methods or callees.
```

Then:

```text
If Foo<args>: Sync and all analyzed &self methods are safe
and no unsafe interior mutation/raw pointer dereference is found,
then calling &self methods concurrently cannot cause a Rust data race.
```

Reason: safe Rust’s type system prevents unsynchronized mutable aliasing. Interior mutability is only legal through primitives such as `Mutex`, `RwLock`, atomics, or APIs built on `UnsafeCell`. MIR is the right level for this kind of flow-sensitive inspection because MIR is Rust’s simplified mid-level IR and is used by the compiler for checks including borrow checking and optimization. ([Rust Compiler Development Guide][5])

But be conservative for these:

```text
UnsafeCell
Cell
RefCell
raw pointer dereference
NonNull dereference
FFI call
unsafe fn call
inline asm
static mut
extern static
```

Report:

```text
DataRaceProof = Conditional
Reason = Unsafe interior mutation or raw pointer access requires manual audit
```

Useful classification:

```rust
enum DataRaceResult {
    ProvenNoDataRace {
        assumptions: Vec<String>,
    },
    NeedsUnsafeAudit {
        hazards: Vec<Hazard>,
    },
    NotShareable {
        reason: String,
    },
}
```

Do **not** claim no data race if you see:

```rust
struct Foo {
    x: UnsafeCell<u32>,
}

unsafe impl Sync for Foo {}

impl Foo {
    fn inc(&self) {
        unsafe { *self.x.get() += 1; }
    }
}
```

This can race even though `Foo: Sync` was manually asserted.

---

## 8. Deadlock proof strategy

For arbitrary Rust, full deadlock freedom is not decidable. For your target, prove a restricted property.

A good practical rule is:

```text
Deadlock-free if:
  1. no method acquires the same non-reentrant lock twice on any path;
  2. all blocking lock acquisitions follow a global strict lock order;
  3. no blocking channel recv/send occurs while holding a lock;
  4. no condvar wait uses inconsistent mutex pairing;
  5. no callback / trait-object / function-pointer / unknown call occurs while holding a lock;
  6. no recursive method cycle can reacquire currently held locks.
```

### Lock-order graph

For each method, symbolically execute MIR and maintain:

```text
held_locks: Set<ResourceId>
```

When seeing:

```text
Lock(B)
```

for each held lock `A`, add edge:

```text
A -> B
```

If the global graph has a cycle:

```text
A -> B -> C -> A
```

then possible deadlock.

If acyclic, and all lock acquisitions follow this graph, you can prove deadlock freedom **with respect to lock-order deadlocks**.

Example:

```rust
impl Foo {
    fn a(&self) {
        let _x = self.m1.lock().unwrap();
        let _y = self.m2.lock().unwrap();
    }

    fn b(&self) {
        let _y = self.m2.lock().unwrap();
        let _x = self.m1.lock().unwrap();
    }
}
```

Edges:

```text
m1 -> m2
m2 -> m1
```

Cycle:

```text
deadlock possible
```

Safe case:

```rust
impl Foo {
    fn a(&self) {
        let _x = self.m1.lock().unwrap();
        let _y = self.m2.lock().unwrap();
    }

    fn b(&self) {
        let _x = self.m1.lock().unwrap();
    }
}
```

Edges:

```text
m1 -> m2
```

Acyclic:

```text
no lock-order deadlock under the assumptions
```

### Guard lifetime tracking

In MIR, unlock occurs when the guard is dropped.

Track:

```text
lock call result -> guard local
guard local drop -> unlock resource
```

Example:

```rust
let g = self.lock.lock().unwrap();
// lock held
drop(g);
// unlock here
```

In MIR, this is usually visible as:

```text
Call lock -> destination local
Drop(local)
StorageDead(local)
```

You need to propagate through `Result<MutexGuard, PoisonError<MutexGuard>>` and `unwrap()`.

Practical summary:

```text
Call Mutex::lock
  returns LockResult<MutexGuard<T>>

Call unwrap / expect
  extracts MutexGuard<T>

Guard local live range
  lock is held until Drop/StorageDead/move
```

### Reentrant locking

Rust `std::sync::Mutex` is not specified as reentrant. Flag:

```text
Lock A while A already held
```

as:

```text
definite or possible self-deadlock
```

depending on path sensitivity.

### Blocking while holding lock

Flag:

```rust
let g = self.lock.lock().unwrap();
self.rx.recv().unwrap();
```

because `recv()` may block while holding `lock`.

Also flag:

```text
thread::join while holding lock
blocking channel recv while holding lock
bounded channel send while holding lock
Condvar wait with suspicious mutex
unknown call while holding lock
```

Unknown calls are important:

```rust
let g = self.lock.lock().unwrap();
callback();
```

`callback()` may call back into the same ADT or acquire another lock.

Report:

```text
Cannot prove deadlock freedom: unknown call while holding locks [Foo.lock]
```

---

## 9. Atomicity violation evidence

Do not try to prove user intent automatically. Print enough relations.

For each method, output:

```text
method:
  locks acquired:
    Foo.lock
    GLOBAL_LOCK

  atomics:
    Foo.state.load(Relaxed)
    Foo.state.store(Relaxed)
    Foo.counter.fetch_add(SeqCst)

  protected field accesses:
    Foo.data under Foo.lock

  unprotected atomic sequences:
    load Foo.flag
    load Foo.value
    store Foo.flag

  channel operations:
    send Foo.tx
    recv GLOBAL_RX

  call graph:
    method -> helper -> lock/global access
```

Useful derived warnings:

```text
Multiple atomics accessed without common lock:
  possible atomicity issue

Check-then-act pattern:
  atomic load / condition / atomic store
  possible lost update unless compare_exchange is used

Lock splitting:
  method reads under lock A, later writes under lock B
  possible invariant violation

Mixed protection:
  same field/resource accessed sometimes under lock, sometimes without lock

Relaxed ordering:
  atomics use Relaxed in cross-thread protocol
  manual memory-order review needed
```

Example report:

```text
Method Foo::start(&self)

Resources:
  self.state: AtomicUsize
  self.lock: Mutex<Inner>
  GLOBAL_QUEUE: Mutex<Vec<Job>>

Effects:
  1. load self.state Relaxed
  2. lock self.lock
  3. unlock self.lock
  4. lock GLOBAL_QUEUE
  5. unlock GLOBAL_QUEUE
  6. store self.state Release

Atomicity evidence:
  self.state participates in a multi-step protocol with self.lock and GLOBAL_QUEUE.
  No single common lock protects the whole sequence.
  Human review recommended.
```

---

## 10. Final proof/report format

I would output something like this:

```json
{
  "adt": "crate::Foo",
  "instantiated_ty": "crate::Foo<crate::State>",
  "shareable": true,
  "sync": "ProvenSync",
  "shared_methods": [
    "crate::Foo::bar(&self)",
    "crate::Foo::get(&self)"
  ],
  "resources": [
    {
      "id": "Foo.inner.lock",
      "kind": "Mutex",
      "ty": "std::sync::Mutex<Inner>"
    },
    {
      "id": "Foo.version",
      "kind": "Atomic",
      "ty": "std::sync::atomic::AtomicUsize"
    },
    {
      "id": "crate::GLOBAL_LOCK",
      "kind": "Mutex",
      "ty": "std::sync::Mutex<Global>"
    }
  ],
  "data_race": {
    "result": "ProvenNoDataRace",
    "assumptions": [
      "all methods are safe Rust",
      "no raw pointer dereference",
      "no UnsafeCell mutation outside recognized primitives",
      "fields do not escape"
    ]
  },
  "deadlock": {
    "result": "ProvenNoLockOrderDeadlock",
    "lock_order_edges": [
      ["Foo.inner.lock", "crate::GLOBAL_LOCK"]
    ],
    "assumptions": [
      "unknown calls do not acquire locks",
      "no blocking channel operation while holding locks",
      "no recursive reentry"
    ]
  },
  "atomicity_evidence": [
    {
      "method": "crate::Foo::bar",
      "atomics": ["Foo.version.load(Acquire)", "Foo.version.store(Release)"],
      "locks": ["Foo.inner.lock"],
      "note": "multi-step protocol; manual invariant review recommended"
    }
  ]
}
```

---

## What you can honestly “prove”

### You can prove this automatically

```text
Foo is shareable across threads:
  if rustc proves Foo<args>: Sync.

No Rust data race in safe code:
  if Foo<args>: Sync,
  methods are safe,
  no unsafe/raw/UnsafeCell hazards escape,
  and all interior mutation goes through recognized safe primitives.

No lock-order deadlock:
  if all lock acquisitions are known,
  all guards are tracked,
  lock-order graph is acyclic,
  no recursive lock acquisition,
  no blocking operation while holding locks,
  no unknown call while holding locks.
```

### You cannot prove this generally

```text
No deadlock for arbitrary Rust program.
No liveness bug involving channels/Condvar/thread scheduling.
No atomicity violation without knowing user invariants.
No correctness of manual unsafe impl Sync.
```

So the final analyzer should say:

```text
Strong proof where the program fits the restricted model.
Precise warnings and evidence where it does not.
```

That is the right balance for a Rust MIR / Stable-MIR concurrency analyzer.

[1]: https://doc.rust-lang.org/nightly/nightly-rustc/rustc_public/index.html?utm_source=chatgpt.com "rustc_public"
[2]: https://doc.rust-lang.org/std/sync/struct.Mutex.html?utm_source=chatgpt.com "Mutex in std::sync"
[3]: https://doc.rust-lang.org/std/sync/struct.RwLock.html?utm_source=chatgpt.com "RwLock in std::sync"
[4]: https://mara.nl/atomics/basics.html?utm_source=chatgpt.com "Rust Atomics and Locks — Chapter 1. Basics of ... - Mara Bos"
[5]: https://rustc-dev-guide.rust-lang.org/mir/index.html?utm_source=chatgpt.com "The MIR (Mid-level IR)"


