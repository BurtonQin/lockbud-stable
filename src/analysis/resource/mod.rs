//! Rust-aware concurrency resource identity analysis.
//!
//! This module tracks resource creation, propagation, operations, and escape
//! facts for Rust concurrency primitives.  It intentionally models resource
//! identity rather than general pointer aliases.

pub mod analysis;
pub mod classifier;
pub mod escape;
pub mod global_index;
pub mod handle;
pub mod local_flow;
pub mod operation;
pub mod operation_summary;
pub mod place;
pub mod query;
pub mod resource;
pub mod struct_index;
pub mod summary;
pub mod warning;
