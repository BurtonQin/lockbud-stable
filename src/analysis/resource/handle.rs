use rustc_public::mir::Local;

use super::place::{FieldPath, MirLocation};
use super::resource::{ChannelKind, Confidence, ResourceKey};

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
pub struct HandleClassification {
    pub kind: HandleKind,
    pub mode: AccessMode,
    pub release: ReleaseRule,
}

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
