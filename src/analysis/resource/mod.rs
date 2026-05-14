//! Rust-aware concurrency resource identity analysis.
//!
//! This module tracks resource creation, propagation, operations, and escape
//! facts for Rust concurrency primitives.  It intentionally models resource
//! identity rather than general pointer aliases.

pub mod analysis;
pub mod escape;
pub mod global_index;
pub mod local_flow;
pub mod operation;
pub mod place;
pub mod query;
pub mod resource;
pub mod struct_index;
pub mod summary;
pub mod warning;

pub use analysis::ResourceIdentityAnalysis;
pub use escape::{EscapeKind, ResourceEscape};
pub use global_index::GlobalResourceIndex;
pub use local_flow::LocalResourceFlow;
pub use operation::{ResourceOperation, ResourceOperationKind, ResourceSet};
pub use place::{AbstractPlace, FieldKey, FieldPath, MirLocation};
pub use query::{ResourceAliasKind, compare_resource_sets};
pub use resource::{
    AtomicKind, ChannelEndpointKind, ChannelKind, ResourceId, ResourceKind, ResourceOrigin,
};
pub use struct_index::{FieldResource, StructResourceIndex};
pub use summary::{
    AdtConcurrencyFinding, AdtConcurrencySummary, MethodCall, ReceiverKind, ResourceAccess,
    SharedMethodSummary, SyncAssumption,
};
pub use warning::ResourceWarning;
