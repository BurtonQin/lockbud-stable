use rustc_public::mir::Local;

use super::place::{FieldPath, MirLocation};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId {
    pub key: ResourceKey,
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
    pub confidence: Confidence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceKey(pub u32);

impl ResourceId {
    pub fn unknown(ty: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            key: ResourceKey(u32::MAX),
            kind: ResourceKind::Unknown,
            origin: ResourceOrigin::Unknown {
                ty: ty.into(),
                reason: reason.into(),
            },
            confidence: Confidence::Unknown,
        }
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self.kind, ResourceKind::Unknown)
            || matches!(self.origin, ResourceOrigin::Unknown { .. })
    }

    pub fn is_synchronization_resource(&self) -> bool {
        matches!(
            self.kind,
            ResourceKind::Mutex
                | ResourceKind::RwLock
                | ResourceKind::Condvar
                | ResourceKind::Barrier
                | ResourceKind::Once
                | ResourceKind::OnceLock
                | ResourceKind::LazyLock
                | ResourceKind::Channel(_)
                | ResourceKind::Semaphore
                | ResourceKind::Custom(_)
        )
    }

    pub fn is_atomic_resource(&self) -> bool {
        matches!(self.kind, ResourceKind::Atomic(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Confidence {
    Builtin,
    UserDeclared,
    Inferred,
    Heuristic,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResourceKind {
    Mutex,
    RwLock,
    Atomic(AtomicKind),
    Condvar,
    Barrier,
    Semaphore,
    Once,
    OnceLock,
    LazyLock,
    Channel(ChannelKind),

    // Ownership / sharing wrappers.
    Arc,
    Rc,
    Box,

    // Execution-related resources.
    ClosureEnv,
    ThreadHandle,

    // User-defined primitive.
    Custom(CustomResourceKind),

    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CustomResourceKind {
    pub name: String,
    pub semantic: CustomResourceSemantic,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CustomResourceSemantic {
    MutexLike,
    RwLockLike,
    AtomicLike,
    CondvarLike,
    SemaphoreLike,
    ChannelLike,
    OnceLike,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HandleId {
    pub key: HandleKey,
    pub kind: HandleKind,
    pub resource: Option<ResourceKey>,
    pub origin: HandleOrigin,
    pub confidence: Confidence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HandleKey(pub u32);

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HandleKind {
    MutexGuard,
    RwLockReadGuard,
    RwLockWriteGuard,
    SemaphorePermit,
    Sender(ChannelKind),
    Receiver(ChannelKind),
    JoinHandle,
    Custom(CustomHandleKind),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CustomHandleKind {
    pub name: String,
    pub mode: AccessMode,
    pub release: ReleaseRule,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AccessMode {
    Shared,
    Exclusive,
    Permit,
    Endpoint,
    None,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ReleaseRule {
    Drop,
    ExplicitFunction(String),
    DropOrExplicitFunction(String),
    Never,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HandleOrigin {
    ReturnValue {
        function: String,
        loc: MirLocation,
        ty: String,
    },
    Local {
        function: String,
        local: Local,
        loc: MirLocation,
        ty: String,
    },
    Argument {
        function: String,
        local: Local,
        ty: String,
    },
    Projection {
        base: Box<HandleOrigin>,
        field_path: FieldPath,
        ty: String,
    },
    Unknown {
        ty: String,
        reason: String,
    },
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
    Allocation {
        function: String,
        loc: MirLocation,
        allocator: AllocationKind,
        ty: String,
    },
    Channel {
        function: String,
        loc: MirLocation,
        channel_kind: ChannelKind,
        ty: String,
    },
    Unknown {
        ty: String,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AllocationKind {
    ArcNew,
    RcNew,
    BoxNew,
    LocalAggregate,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeClassification {
    Resource(ResourceKind),
    Handle(HandleClassification),
    Wrapper(WrapperKind),
    NotConcurrencyRelated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandleClassification {
    pub kind: HandleKind,
    pub mode: AccessMode,
    pub release: ReleaseRule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WrapperKind {
    Arc,
    Rc,
    Box,
    Option,
    Result,
    Tuple,
    Struct,
}

pub fn classify_type_by_name(ty: &str) -> TypeClassification {
    if ty.contains("MutexGuard") {
        TypeClassification::Handle(HandleClassification {
            kind: HandleKind::MutexGuard,
            mode: AccessMode::Exclusive,
            release: ReleaseRule::Drop,
        })
    } else if ty.contains("RwLockReadGuard") {
        TypeClassification::Handle(HandleClassification {
            kind: HandleKind::RwLockReadGuard,
            mode: AccessMode::Shared,
            release: ReleaseRule::Drop,
        })
    } else if ty.contains("RwLockWriteGuard") {
        TypeClassification::Handle(HandleClassification {
            kind: HandleKind::RwLockWriteGuard,
            mode: AccessMode::Exclusive,
            release: ReleaseRule::Drop,
        })
    } else if ty.contains("Mutex") {
        TypeClassification::Resource(ResourceKind::Mutex)
    } else if ty.contains("RwLock") {
        TypeClassification::Resource(ResourceKind::RwLock)
    } else if ty.contains("Atomic") {
        TypeClassification::Resource(ResourceKind::Atomic(classify_atomic_kind(ty)))
    } else if ty.contains("Condvar") {
        TypeClassification::Resource(ResourceKind::Condvar)
    } else if ty.contains("Barrier") {
        TypeClassification::Resource(ResourceKind::Barrier)
    } else if ty.contains("OnceLock") {
        TypeClassification::Resource(ResourceKind::OnceLock)
    } else if ty.contains("LazyLock") {
        TypeClassification::Resource(ResourceKind::LazyLock)
    } else if ty.contains("Once") {
        TypeClassification::Resource(ResourceKind::Once)
    } else if ty.contains("Sender") {
        TypeClassification::Handle(HandleClassification {
            kind: HandleKind::Sender(classify_channel_kind(ty)),
            mode: AccessMode::Endpoint,
            release: ReleaseRule::Drop,
        })
    } else if ty.contains("Receiver") {
        TypeClassification::Handle(HandleClassification {
            kind: HandleKind::Receiver(classify_channel_kind(ty)),
            mode: AccessMode::Endpoint,
            release: ReleaseRule::Drop,
        })
    } else {
        TypeClassification::NotConcurrencyRelated
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationSummary {
    pub function: FunctionPattern,
    pub effect: OperationEffect,
    pub confidence: Confidence,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationEffect {
    Acquire {
        resource: ArgSelector,
        mode: AccessMode,
        output: OutputSelector,
        blocking: BlockingKind,
    },
    Release {
        handle: ArgSelector,
    },
    AtomicLoad {
        resource: ArgSelector,
        ordering: Option<ArgSelector>,
    },
    AtomicStore {
        resource: ArgSelector,
        value: ArgSelector,
        ordering: Option<ArgSelector>,
    },
    AtomicRmw {
        resource: ArgSelector,
        ordering: Option<ArgSelector>,
    },
    Wait {
        condvar: ArgSelector,
        guard: ArgSelector,
        output: OutputSelector,
    },
    Notify {
        condvar: ArgSelector,
    },
    Send {
        sender: ArgSelector,
    },
    Receive {
        receiver: ArgSelector,
        output: OutputSelector,
    },
    Spawn {
        closure: ArgSelector,
        output: OutputSelector,
    },
    Join {
        handle: ArgSelector,
    },
    PropagateHandle {
        input: ArgSelector,
        output: OutputSelector,
    },
    MapHandle {
        input: ArgSelector,
        output: OutputSelector,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockingKind {
    Blocking,
    Try,
    Timed,
    Async,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArgSelector {
    SelfRef,
    Arg(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputSelector {
    Direct,
    ResultOk,
    OptionSome,
    TupleField(usize),
    StructField(String),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FunctionPattern {
    ExactDefPath(String),
    ExactDefId(String),
    MethodName {
        receiver_type: String,
        method: String,
    },
    HeuristicName(String),
}
