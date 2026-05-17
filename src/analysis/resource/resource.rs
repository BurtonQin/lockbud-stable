use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use rustc_public::mir::Local;

use super::place::{FieldPath, MirLocation};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId {
    pub key: ResourceKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceKey(pub u32);

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceInfo {
    pub kind: ResourceKind,
    pub origin: ResourceOrigin,
    pub confidence: Confidence,
    pub fingerprint: ResourceFingerprint,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResourceFingerprint {
    Static {
        def_path: String,
        ty: String,
        kind: ResourceKind,
    },
    StructField {
        adt_path: String,
        field_path: FieldPath,
        field_ty: String,
        kind: ResourceKind,
    },
    Local {
        function: String,
        loc: MirLocation,
        ty: String,
        kind: ResourceKind,
    },
    Argument {
        function: String,
        local: Local,
        ty: String,
        kind: ResourceKind,
    },
    Allocation {
        function: String,
        loc: MirLocation,
        allocator: AllocationKind,
        ty: String,
        kind: ResourceKind,
    },
    Channel {
        function: String,
        loc: MirLocation,
        channel_kind: ChannelKind,
        ty: String,
    },
    Unknown {
        sequence: u32,
        ty: String,
        reason: String,
    },
}

impl ResourceFingerprint {
    pub fn from_parts(kind: &ResourceKind, origin: &ResourceOrigin) -> Self {
        match origin {
            ResourceOrigin::Static { def_path, ty } => Self::Static {
                def_path: def_path.clone(),
                ty: ty.clone(),
                kind: kind.clone(),
            },
            ResourceOrigin::StructField {
                adt_path,
                field_path,
                field_ty,
            } => Self::StructField {
                adt_path: adt_path.clone(),
                field_path: field_path.clone(),
                field_ty: field_ty.clone(),
                kind: kind.clone(),
            },
            ResourceOrigin::Local { function, loc, ty } => Self::Local {
                function: function.clone(),
                loc: *loc,
                ty: ty.clone(),
                kind: kind.clone(),
            },
            ResourceOrigin::Argument {
                function,
                local,
                ty,
            } => Self::Argument {
                function: function.clone(),
                local: *local,
                ty: ty.clone(),
                kind: kind.clone(),
            },
            ResourceOrigin::Allocation {
                function,
                loc,
                allocator,
                ty,
            } => Self::Allocation {
                function: function.clone(),
                loc: *loc,
                allocator: allocator.clone(),
                ty: ty.clone(),
                kind: kind.clone(),
            },
            ResourceOrigin::Channel {
                function,
                loc,
                channel_kind,
                ty,
            } => Self::Channel {
                function: function.clone(),
                loc: *loc,
                channel_kind: channel_kind.clone(),
                ty: ty.clone(),
            },
            ResourceOrigin::Unknown { ty, reason } => Self::Unknown {
                sequence: 0,
                ty: ty.clone(),
                reason: reason.clone(),
            },
        }
    }

    fn with_unknown_sequence(self, sequence: u32) -> Self {
        match self {
            Self::Unknown { ty, reason, .. } => Self::Unknown {
                sequence,
                ty,
                reason,
            },
            other => other,
        }
    }

    fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }
}

#[derive(Clone, Debug, Default)]
pub struct ResourceTable {
    next_key: u32,
    by_fingerprint: HashMap<ResourceFingerprint, ResourceId>,
    infos: HashMap<ResourceId, ResourceInfo>,
}

impl ResourceTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn intern(
        &mut self,
        kind: ResourceKind,
        origin: ResourceOrigin,
        confidence: Confidence,
    ) -> ResourceId {
        let mut fingerprint = ResourceFingerprint::from_parts(&kind, &origin);
        if fingerprint.is_unknown() {
            fingerprint = fingerprint.with_unknown_sequence(self.next_key);
        } else if let Some(id) = self.by_fingerprint.get(&fingerprint) {
            return id.clone();
        }

        let id = ResourceId {
            key: ResourceKey(self.next_key),
        };
        self.next_key = self.next_key.checked_add(1).unwrap_or(u32::MAX);
        let info = ResourceInfo {
            kind,
            origin,
            confidence,
            fingerprint: fingerprint.clone(),
        };
        self.by_fingerprint.insert(fingerprint, id.clone());
        self.infos.insert(id.clone(), info);
        id
    }

    pub fn info(&self, id: &ResourceId) -> Option<&ResourceInfo> {
        self.infos.get(id)
    }
}

impl ResourceId {
    pub fn new(kind: ResourceKind, origin: ResourceOrigin, confidence: Confidence) -> Self {
        global_resource_table()
            .lock()
            .expect("resource table lock poisoned")
            .intern(kind, origin, confidence)
    }

    pub fn inferred(kind: ResourceKind, origin: ResourceOrigin) -> Self {
        Self::new(kind, origin, Confidence::Inferred)
    }

    pub fn heuristic(kind: ResourceKind, origin: ResourceOrigin) -> Self {
        Self::new(kind, origin, Confidence::Heuristic)
    }

    pub fn unknown(ty: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::new(
            ResourceKind::Unknown,
            ResourceOrigin::Unknown {
                ty: ty.into(),
                reason: reason.into(),
            },
            Confidence::Unknown,
        )
    }

    pub fn info(&self) -> Option<ResourceInfo> {
        global_resource_table()
            .lock()
            .expect("resource table lock poisoned")
            .info(self)
            .cloned()
    }

    pub fn kind(&self) -> ResourceKind {
        self.info()
            .map(|info| info.kind)
            .unwrap_or(ResourceKind::Unknown)
    }

    pub fn origin(&self) -> ResourceOrigin {
        self.info()
            .map(|info| info.origin)
            .unwrap_or_else(|| ResourceOrigin::Unknown {
                ty: "<missing resource info>".to_string(),
                reason: format!("no ResourceInfo for key {}", self.key.0),
            })
    }

    pub fn confidence(&self) -> Confidence {
        self.info()
            .map(|info| info.confidence)
            .unwrap_or(Confidence::Unknown)
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self.kind(), ResourceKind::Unknown)
            || matches!(self.origin(), ResourceOrigin::Unknown { .. })
            || matches!(self.confidence(), Confidence::Unknown)
    }

    pub fn is_synchronization_resource(&self) -> bool {
        matches!(
            self.kind(),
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
        matches!(self.kind(), ResourceKind::Atomic(_))
    }
}

fn global_resource_table() -> &'static Mutex<ResourceTable> {
    static TABLE: OnceLock<Mutex<ResourceTable>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(ResourceTable::new()))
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

#[cfg(test)]
mod resource_id_tests {
    use super::*;

    fn loc(stmt: usize) -> MirLocation {
        MirLocation::from_statement(0, stmt)
    }

    fn local_origin(stmt: usize) -> ResourceOrigin {
        ResourceOrigin::Local {
            function: "crate::f".to_string(),
            loc: loc(stmt),
            ty: "std::sync::Mutex<i32>".to_string(),
        }
    }

    #[test]
    fn resource_id_is_stable_small_identity_for_same_fingerprint() {
        let left = ResourceId::new(ResourceKind::Mutex, local_origin(1), Confidence::Inferred);
        let right = ResourceId::new(ResourceKind::Mutex, local_origin(1), Confidence::Inferred);

        assert_eq!(left, right);
        assert_eq!(left.kind(), ResourceKind::Mutex);
        assert_eq!(left.origin(), local_origin(1));
    }

    #[test]
    fn resource_id_distinguishes_different_local_locations() {
        let left = ResourceId::new(ResourceKind::Mutex, local_origin(1), Confidence::Inferred);
        let right = ResourceId::new(ResourceKind::Mutex, local_origin(2), Confidence::Inferred);

        assert_ne!(left, right);
        assert_ne!(left.key, right.key);
    }

    #[test]
    fn resource_table_intern_reuses_known_fingerprints() {
        let mut table = ResourceTable::new();
        let left = table.intern(ResourceKind::Mutex, local_origin(1), Confidence::Inferred);
        let right = table.intern(ResourceKind::Mutex, local_origin(1), Confidence::Heuristic);

        assert_eq!(left, right);
        assert_eq!(table.info(&left).unwrap().kind, ResourceKind::Mutex);
        assert!(matches!(
            table.info(&left).unwrap().fingerprint,
            ResourceFingerprint::Local { .. }
        ));
    }

    #[test]
    fn resource_table_unknown_resources_do_not_collapse() {
        let mut table = ResourceTable::new();
        let origin = ResourceOrigin::Unknown {
            ty: "std::sync::Mutex<i32>".to_string(),
            reason: "external return".to_string(),
        };
        let left = table.intern(ResourceKind::Unknown, origin.clone(), Confidence::Unknown);
        let right = table.intern(ResourceKind::Unknown, origin, Confidence::Unknown);

        assert_ne!(left, right);
        assert_ne!(left.key, right.key);
    }

    #[test]
    fn resource_id_unknown_constructor_allocates_distinct_ids() {
        let left = ResourceId::unknown("std::sync::Mutex<i32>", "external return");
        let right = ResourceId::unknown("std::sync::Mutex<i32>", "external return");

        assert_ne!(left, right);
        assert!(left.is_unknown());
        assert!(right.is_unknown());
    }

    #[test]
    fn resource_fingerprint_distinguishes_struct_fields() {
        let first = ResourceFingerprint::from_parts(
            &ResourceKind::Mutex,
            &ResourceOrigin::StructField {
                adt_path: "crate::S".to_string(),
                field_path: FieldPath(vec![super::super::place::FieldKey::Field(0)]),
                field_ty: "std::sync::Mutex<()>".to_string(),
            },
        );
        let second = ResourceFingerprint::from_parts(
            &ResourceKind::Mutex,
            &ResourceOrigin::StructField {
                adt_path: "crate::S".to_string(),
                field_path: FieldPath(vec![super::super::place::FieldKey::Field(1)]),
                field_ty: "std::sync::Mutex<()>".to_string(),
            },
        );

        assert_ne!(first, second);
    }
}
