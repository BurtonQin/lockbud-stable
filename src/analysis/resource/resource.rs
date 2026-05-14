use rustc_public::mir::Local;

use super::place::{FieldPath, MirLocation};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId {
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
}

impl ResourceId {
    pub fn unknown(ty: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            kind: ResourceKind::Unknown,
            origin: ResourceOrigin::Unknown {
                ty: ty.into(),
                reason: reason.into(),
            },
        }
    }

    pub fn is_unknown(&self) -> bool {
        matches!(
            self.kind,
            ResourceKind::Unknown
                | ResourceKind::Arc
                | ResourceKind::Rc
                | ResourceKind::Box
                | ResourceKind::ClosureEnv
                | ResourceKind::ThreadHandle
        ) || matches!(self.origin, ResourceOrigin::Unknown { .. })
    }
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

pub fn classify_resource_kind(ty: &str) -> Option<ResourceKind> {
    if ty.contains("MutexGuard") {
        Some(ResourceKind::LockGuard)
    } else if ty.contains("RwLockReadGuard") {
        Some(ResourceKind::RwLockReadGuard)
    } else if ty.contains("RwLockWriteGuard") {
        Some(ResourceKind::RwLockWriteGuard)
    } else if ty.contains("Mutex") {
        Some(ResourceKind::Mutex)
    } else if ty.contains("RwLock") {
        Some(ResourceKind::RwLock)
    } else if ty.contains("Atomic") {
        Some(ResourceKind::Atomic(classify_atomic_kind(ty)))
    } else if ty.contains("Condvar") {
        Some(ResourceKind::Condvar)
    } else if ty.contains("Barrier") {
        Some(ResourceKind::Barrier)
    } else if ty.contains("OnceLock") {
        Some(ResourceKind::OnceLock)
    } else if ty.contains("LazyLock") {
        Some(ResourceKind::LazyLock)
    } else if ty.contains("Once") {
        Some(ResourceKind::Once)
    } else if ty.contains("Sender") {
        Some(ResourceKind::Sender(classify_channel_kind(ty)))
    } else if ty.contains("Receiver") {
        Some(ResourceKind::Receiver(classify_channel_kind(ty)))
    } else {
        None
    }
}

pub fn classify_atomic_kind(ty: &str) -> AtomicKind {
    if ty.contains("AtomicBool") {
        AtomicKind::Bool
    } else if ty.contains("AtomicI8") {
        AtomicKind::I8
    } else if ty.contains("AtomicI16") {
        AtomicKind::I16
    } else if ty.contains("AtomicI32") {
        AtomicKind::I32
    } else if ty.contains("AtomicI64") {
        AtomicKind::I64
    } else if ty.contains("AtomicIsize") {
        AtomicKind::Isize
    } else if ty.contains("AtomicU8") {
        AtomicKind::U8
    } else if ty.contains("AtomicU16") {
        AtomicKind::U16
    } else if ty.contains("AtomicU32") {
        AtomicKind::U32
    } else if ty.contains("AtomicU64") {
        AtomicKind::U64
    } else if ty.contains("AtomicUsize") {
        AtomicKind::Usize
    } else if ty.contains("AtomicPtr") {
        AtomicKind::Ptr
    } else {
        AtomicKind::Unknown
    }
}

pub fn classify_channel_kind(name: &str) -> ChannelKind {
    if name.contains("sync::mpsc") || name.contains("std_mpsc") {
        ChannelKind::StdMpsc
    } else if name.contains("sync_channel") {
        ChannelKind::StdSyncMpsc
    } else if name.contains("crossbeam") {
        ChannelKind::Crossbeam
    } else if name.contains("tokio") && name.contains("mpsc") {
        ChannelKind::TokioMpsc
    } else if name.contains("flume") {
        ChannelKind::Flume
    } else {
        ChannelKind::Unknown
    }
}
