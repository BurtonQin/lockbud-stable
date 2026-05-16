use super::place::MirLocation;
use super::resource::ResourceId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceEscape {
    pub loc: MirLocation,
    pub span: Option<String>,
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
