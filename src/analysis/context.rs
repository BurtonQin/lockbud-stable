use rustc_middle::ty::TyCtxt;

#[derive(Debug, Default)]
pub struct QueryCache;
#[derive(Debug, Default)]
pub struct DepGraph;
#[derive(Debug, Default)]
pub struct AnalysisConfig;

pub struct AnalysisContext<'tcx> {
    tcx: &'tcx TyCtxt<'tcx>,
    queries: QueryCache,
    dep_graph: DepGraph,
    config: AnalysisConfig,
}

impl<'tcx> AnalysisContext<'tcx> {
    pub fn new(tcx: &'tcx TyCtxt<'tcx>, config: AnalysisConfig) -> Self {
        Self {
            tcx,
            queries: Default::default(),
            dep_graph: Default::default(),
            config,
        }
    }

    pub fn analyze(&mut self) {}
}

// Cross-crate
// In-crate
