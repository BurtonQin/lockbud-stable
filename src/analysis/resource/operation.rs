use std::collections::HashSet;

use super::place::{AbstractPlace, MirLocation};
use super::resource::ResourceId;

pub type ResourceSet = HashSet<ResourceId>;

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
