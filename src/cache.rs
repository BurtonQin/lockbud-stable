use std::collections::BTreeMap;

use crate::diagnostic::DiagnosticView;
use crate::session::{FunctionView, SyncAdtView, TypeView};

#[derive(Default)]
pub struct FactCache {
    pub sync_adts: Option<Vec<SyncAdtView>>,
    pub function_index: Option<Vec<FunctionView>>,
    pub type_index: Option<Vec<TypeView>>,
}

#[derive(Default)]
pub struct AnalysisCache {
    pub diagnostics: BTreeMap<String, Vec<DiagnosticView>>,
}
