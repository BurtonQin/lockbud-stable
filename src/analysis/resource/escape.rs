use super::place::MirLocation;
use super::resource::ResourceId;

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
