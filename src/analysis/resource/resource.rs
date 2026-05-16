use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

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

impl ResourceKey {
    pub fn from_parts(kind: &ResourceKind, origin: &ResourceOrigin) -> Self {
        let mut hasher = DefaultHasher::new();
        kind.hash(&mut hasher);
        origin.hash(&mut hasher);
        let mut key = hasher.finish() as u32;
        if key == u32::MAX {
            key -= 1;
        }
        Self(key)
    }
}

impl ResourceId {
    pub fn new(kind: ResourceKind, origin: ResourceOrigin, confidence: Confidence) -> Self {
        let key = ResourceKey::from_parts(&kind, &origin);
        Self {
            key,
            kind,
            origin,
            confidence,
        }
    }

    pub fn inferred(kind: ResourceKind, origin: ResourceOrigin) -> Self {
        Self::new(kind, origin, Confidence::Inferred)
    }

    pub fn heuristic(kind: ResourceKind, origin: ResourceOrigin) -> Self {
        Self::new(kind, origin, Confidence::Heuristic)
    }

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
            || matches!(self.confidence, Confidence::Unknown)
    }

    pub fn is_synchronization_resource(&self) -> bool {
        matches!(
            self.kind,
            ResourceKind::Mutex
                | ResourceKind::RwLock
                | ResourceKind::Condvar
                | ResourceKind::Barrier
                | ResourceKind::Semaphore
                | ResourceKind::Once
                | ResourceKind::OnceLock
                | ResourceKind::LazyLock
                | ResourceKind::Channel(_)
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
    Arc,
    Rc,
    Box,
    ClosureEnv,
    ThreadHandle,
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
