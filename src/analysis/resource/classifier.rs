use super::handle::{AccessMode, HandleClassification, HandleKind, ReleaseRule};
use super::operation_summary::OperationSummary;
use super::resource::{AtomicKind, ChannelKind, ResourceKind};

pub type MirType = str;
pub type MirFunction = str;

pub trait ResourceClassifier {
    fn classify_type(&self, ty: &MirType) -> Option<TypeClassification>;
    fn classify_function(&self, func: &MirFunction) -> Option<OperationSummary>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeClassification {
    Resource(ResourceKind),
    Handle(HandleClassification),
    Wrapper(WrapperKind),
    NotConcurrencyRelated,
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

#[derive(Default)]
pub struct CompositeClassifier {
    classifiers: Vec<Box<dyn ResourceClassifier>>,
}

impl CompositeClassifier {
    pub fn with_defaults() -> Self {
        Self {
            classifiers: vec![
                Box::new(BuiltinStdClassifier),
                Box::new(PopularCrateClassifier),
                Box::new(HeuristicStringClassifier),
            ],
        }
    }

    pub fn push(&mut self, classifier: Box<dyn ResourceClassifier>) {
        self.classifiers.push(classifier);
    }
}

impl ResourceClassifier for CompositeClassifier {
    fn classify_type(&self, ty: &MirType) -> Option<TypeClassification> {
        self.classifiers
            .iter()
            .find_map(|classifier| match classifier.classify_type(ty) {
                Some(TypeClassification::NotConcurrencyRelated) | None => None,
                classification => classification,
            })
            .or(Some(TypeClassification::NotConcurrencyRelated))
    }

    fn classify_function(&self, func: &MirFunction) -> Option<OperationSummary> {
        self.classifiers
            .iter()
            .find_map(|classifier| classifier.classify_function(func))
    }
}

pub struct BuiltinStdClassifier;
pub struct PopularCrateClassifier;
pub struct UserDeclaredClassifier;
pub struct HeuristicStringClassifier;

impl ResourceClassifier for BuiltinStdClassifier {
    fn classify_type(&self, ty: &MirType) -> Option<TypeClassification> {
        classify_std_type_by_name(ty)
    }

    fn classify_function(&self, _func: &MirFunction) -> Option<OperationSummary> {
        None
    }
}

impl ResourceClassifier for PopularCrateClassifier {
    fn classify_type(&self, ty: &MirType) -> Option<TypeClassification> {
        if ty.contains("parking_lot") {
            classify_lock_type_by_name(ty)
        } else if ty.contains("crossbeam") || ty.contains("tokio") || ty.contains("flume") {
            classify_channel_type_by_name(ty)
        } else {
            None
        }
    }

    fn classify_function(&self, _func: &MirFunction) -> Option<OperationSummary> {
        None
    }
}

impl ResourceClassifier for UserDeclaredClassifier {
    fn classify_type(&self, _ty: &MirType) -> Option<TypeClassification> {
        None
    }

    fn classify_function(&self, _func: &MirFunction) -> Option<OperationSummary> {
        None
    }
}

impl ResourceClassifier for HeuristicStringClassifier {
    fn classify_type(&self, ty: &MirType) -> Option<TypeClassification> {
        classify_type_by_name(ty)
    }

    fn classify_function(&self, _func: &MirFunction) -> Option<OperationSummary> {
        None
    }
}

pub fn classify_type_by_name(ty: &str) -> Option<TypeClassification> {
    let name = type_head_name(ty);
    classify_std_type_by_name(&name)
        .or_else(|| classify_lock_type_by_name(&name))
        .or_else(|| classify_channel_type_by_name(&name))
        .or_else(|| classify_wrapper_type_by_name(&name))
        .or(Some(TypeClassification::NotConcurrencyRelated))
}

pub fn classify_resource_kind_by_name(ty: &str) -> Option<ResourceKind> {
    match classify_type_by_name(ty)? {
        TypeClassification::Resource(kind) => Some(kind),
        TypeClassification::Handle(_) | TypeClassification::Wrapper(_) => None,
        TypeClassification::NotConcurrencyRelated => None,
    }
}

fn type_head_name(ty: &str) -> String {
    let Some((_, after_name)) = ty.split_once("name: \"") else {
        return ty.to_string();
    };
    let Some((name, _)) = after_name.split_once('"') else {
        return ty.to_string();
    };
    name.to_string()
}

fn classify_std_type_by_name(ty: &str) -> Option<TypeClassification> {
    if !(ty.contains("std::sync")
        || ty.contains("core::sync")
        || ty.contains("alloc::sync")
        || ty.contains("std::thread"))
    {
        return None;
    }
    classify_lock_type_by_name(ty)
        .or_else(|| classify_channel_type_by_name(ty))
        .or_else(|| classify_wrapper_type_by_name(ty))
}

fn classify_lock_type_by_name(ty: &str) -> Option<TypeClassification> {
    if ty.contains("MutexGuard") {
        Some(TypeClassification::Handle(HandleClassification {
            kind: HandleKind::MutexGuard,
            mode: AccessMode::Exclusive,
            release: ReleaseRule::Drop,
        }))
    } else if ty.contains("RwLockReadGuard") {
        Some(TypeClassification::Handle(HandleClassification {
            kind: HandleKind::RwLockReadGuard,
            mode: AccessMode::Shared,
            release: ReleaseRule::Drop,
        }))
    } else if ty.contains("RwLockWriteGuard") {
        Some(TypeClassification::Handle(HandleClassification {
            kind: HandleKind::RwLockWriteGuard,
            mode: AccessMode::Exclusive,
            release: ReleaseRule::Drop,
        }))
    } else if ty.contains("Mutex") {
        Some(TypeClassification::Resource(ResourceKind::Mutex))
    } else if ty.contains("RwLock") {
        Some(TypeClassification::Resource(ResourceKind::RwLock))
    } else if ty.contains("Atomic") {
        Some(TypeClassification::Resource(ResourceKind::Atomic(
            classify_atomic_kind(ty),
        )))
    } else if ty.contains("Condvar") {
        Some(TypeClassification::Resource(ResourceKind::Condvar))
    } else if ty.contains("Barrier") {
        Some(TypeClassification::Resource(ResourceKind::Barrier))
    } else if ty.contains("Semaphore") {
        Some(TypeClassification::Resource(ResourceKind::Semaphore))
    } else if ty.contains("OnceLock") {
        Some(TypeClassification::Resource(ResourceKind::OnceLock))
    } else if ty.contains("LazyLock") {
        Some(TypeClassification::Resource(ResourceKind::LazyLock))
    } else if ty.contains("Once") {
        Some(TypeClassification::Resource(ResourceKind::Once))
    } else {
        None
    }
}

fn classify_channel_type_by_name(ty: &str) -> Option<TypeClassification> {
    if ty.contains("Sender") {
        Some(TypeClassification::Handle(HandleClassification {
            kind: HandleKind::Sender(classify_channel_kind(ty)),
            mode: AccessMode::Endpoint,
            release: ReleaseRule::Drop,
        }))
    } else if ty.contains("Receiver") {
        Some(TypeClassification::Handle(HandleClassification {
            kind: HandleKind::Receiver(classify_channel_kind(ty)),
            mode: AccessMode::Endpoint,
            release: ReleaseRule::Drop,
        }))
    } else {
        None
    }
}

fn classify_wrapper_type_by_name(ty: &str) -> Option<TypeClassification> {
    if ty.contains("Arc<") || ty.ends_with("Arc") || ty.ends_with("::Arc") {
        Some(TypeClassification::Wrapper(WrapperKind::Arc))
    } else if ty.contains("Rc<") || ty.ends_with("Rc") || ty.ends_with("::Rc") {
        Some(TypeClassification::Wrapper(WrapperKind::Rc))
    } else if ty.contains("Box<") || ty.ends_with("Box") || ty.ends_with("::Box") {
        Some(TypeClassification::Wrapper(WrapperKind::Box))
    } else if ty.contains("Option<") {
        Some(TypeClassification::Wrapper(WrapperKind::Option))
    } else if ty.contains("Result<") {
        Some(TypeClassification::Wrapper(WrapperKind::Result))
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
    if name.contains("sync_channel") {
        ChannelKind::StdSyncMpsc
    } else if name.contains("sync::mpsc") || name.contains("std_mpsc") || name.contains("mpsc") {
        ChannelKind::StdMpsc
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
