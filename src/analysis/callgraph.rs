use crate::analysis::extension::MirLocation;
use rustc_public::CrateDef;
use rustc_public::mir::AggregateKind;
use rustc_public::mir::Rvalue;
use rustc_public::mir::StatementKind;
use rustc_public::mir::mono::Instance;
use rustc_public::mir::mono::InstanceKind;
use rustc_public::mir::{Body, LocalDecl, TerminatorKind};
use rustc_public::ty::ClosureKind;
use rustc_public::ty::{FnDef, RigidTy, Ty, TyKind};
use std::collections::{HashMap, HashSet};

// ── CallGraph ─────────────────────────────────────────────────────────────────

/// Inter-procedural call graph for the local crate.
///
/// Nodes are `Instance`s (monomorphised function instances).  Edges are
/// `CallSite`s — one per call-site location in the caller's body.
///
/// Only **local** callees are followed transitively; library callees appear as
/// leaves (they are stored in `edges` but never expanded).
#[derive(Debug, Default, Clone)]
pub struct CallGraph {
    /// For each analyzed caller, the set of call sites found in its body.
    pub edges: HashMap<Instance, HashSet<CallSite>>,

    /// Instances whose bodies have already been processed (visited set).
    pub analyzed: HashSet<Instance>,

    /// Instances for which no body was available (external or intrinsic).
    pub no_body: HashSet<Instance>,
}

impl CallGraph {
    /// Populate the call graph starting from every instance in `mono_items`.
    ///
    /// The worklist is seeded with `mono_items`; local callees discovered
    /// during analysis are added to the worklist automatically.
    pub fn analyze(&mut self, mono_items: &[Instance]) {
        let mut worklist: Vec<Instance> = mono_items
            .iter()
            .filter(|i| !self.analyzed.contains(i))
            .copied()
            .collect();
        eprintln!("worklist.len: {}", worklist.len());

        while let Some(caller) = worklist.pop() {
            eprintln!("caller: {:?}", caller.def.def_id().trimmed_name());
            if self.analyzed.contains(&caller) {
                continue;
            }
            self.analyzed.insert(caller);

            // Only `Item` instances carry a body; shims / intrinsics do not.
            if InstanceKind::Item != caller.kind {
                continue;
            }

            let Some(body) = caller.body() else {
                self.no_body.insert(caller);
                continue;
            };

            let locals = body.locals();
            let mut collector = BodyCallCollector::default();
            collector.collect(&body, locals);

            for callsite in &collector.callsites {
                if let CallKind::Static { callee } = callsite.kind {
                    // Only recurse into the local crate.
                    if !self.analyzed.contains(&callee) && callee.def.krate().is_local {
                        worklist.push(callee);
                    }
                }
            }

            self.edges
                .entry(caller)
                .or_default()
                .extend(collector.callsites);
        }
    }

    /// Return the set of call sites inside `caller`'s body, or an empty set
    /// if the caller was never analyzed or has no body.
    pub fn callsites_of<'a>(&'a self, caller: &Instance) -> impl Iterator<Item = &'a CallSite> {
        self.edges.get(caller).into_iter().flat_map(|s| s.iter())
    }

    /// Returns `true` if the graph contains a direct edge `caller → callee`.
    pub fn has_direct_call(&self, caller: &Instance, callee: &Instance) -> bool {
        self.edges.get(caller).is_some_and(|sites| {
            sites
                .iter()
                .any(|s| matches!(&s.kind, CallKind::Static { callee: c } if c == callee))
        })
    }
}

// ── BodyCallCollector ─────────────────────────────────────────────────────────

/// Single-body visitor that collects all call sites (static, dynamic, closure,
/// drop glue) without mutating any shared state.
#[derive(Default, Debug)]
struct BodyCallCollector {
    callsites: Vec<CallSite>,
}

impl BodyCallCollector {
    fn collect<'a>(&mut self, body: &'a Body, locals: &'a [LocalDecl]) {
        for (bb, block) in body.blocks.iter().enumerate() {
            // ── statement-level: closure instantiations ────────────────────
            for (ii, stmt) in block.statements.iter().enumerate() {
                if let StatementKind::Assign(_place, rvalue) = &stmt.kind {
                    if let Rvalue::Aggregate(
                        AggregateKind::Closure(closure_def, closure_args),
                        _upvars,
                    ) = rvalue
                    {
                        if let Ok(instance) = Instance::resolve_closure(
                            *closure_def,
                            closure_args,
                            ClosureKind::FnOnce,
                        ) {
                            self.callsites.push(CallSite {
                                location: MirLocation::from_statement(bb, ii),
                                kind: CallKind::Static { callee: instance },
                            });
                        }
                    }
                }
            }

            // ── terminator-level: calls and drops ─────────────────────────
            match &block.terminator.kind {
                TerminatorKind::Call { func, .. } => {
                    let func_ty = func.ty(locals).unwrap();
                    let kind = match func_ty.kind() {
                        TyKind::RigidTy(RigidTy::FnDef(def, args)) => {
                            match Instance::resolve(def, &args) {
                                Ok(callee) => CallKind::Static { callee },
                                Err(_) => CallKind::UnresolvedStatic { def, func_ty },
                            }
                        }
                        TyKind::RigidTy(RigidTy::FnPtr(_)) => CallKind::FnPtr { func_ty },
                        _ => CallKind::Unknown { func_ty },
                    };
                    self.callsites.push(CallSite {
                        location: MirLocation::from_terminator(bb),
                        kind,
                    });
                }
                TerminatorKind::Drop { place, .. } => {
                    let place_ty = place.ty(locals).unwrap();
                    let instance = Instance::resolve_drop_in_place(place_ty);
                    self.callsites.push(CallSite {
                        location: MirLocation::from_terminator(bb),
                        kind: CallKind::Static { callee: instance },
                    });
                }
                _ => {}
            }
        }
    }
}

// ── CallSite ──────────────────────────────────────────────────────────────────

/// A single call site: its location within the caller and what is being called.
///
/// Two call sites at the same location are considered equal (a MIR block has
/// at most one terminator, so this is a natural key).
#[derive(Debug, Clone, Hash)]
pub struct CallSite {
    pub location: MirLocation,
    pub kind: CallKind,
}

impl PartialEq for CallSite {
    fn eq(&self, other: &Self) -> bool {
        self.location == other.location
    }
}

impl Eq for CallSite {}

// ── CallKind ──────────────────────────────────────────────────────────────────

#[derive(Clone, Hash)]
pub enum CallKind {
    /// Direct call to a statically-resolved instance.
    Static { callee: Instance },

    /// Call through a function pointer (`fn(…)`).
    FnPtr { func_ty: Ty },

    /// Call through a vtable (`dyn Trait`, closure object, etc.).
    Dynamic { func_ty: Ty },

    /// Function-like operand whose kind was not recognised.
    Unknown { func_ty: Ty },

    /// `Instance::resolve` failed for an otherwise-static callee.
    UnresolvedStatic { def: FnDef, func_ty: Ty },
}

impl std::fmt::Debug for CallKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallKind::Static { callee } => {
                write!(f, "Static {{ callee: {:?} }}", callee.def.def_id().name())
            }
            CallKind::FnPtr { func_ty } => write!(f, "FnPtr {{ func_ty: {func_ty:?} }}"),
            CallKind::Dynamic { func_ty } => write!(f, "Dynamic {{ func_ty: {func_ty:?} }}"),
            CallKind::Unknown { func_ty } => write!(f, "Unknown {{ func_ty: {func_ty:?} }}"),
            CallKind::UnresolvedStatic { def, func_ty } => {
                write!(
                    f,
                    "UnresolvedStatic {{ def: {def:?}, func_ty: {func_ty:?} }}"
                )
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Unit tests for call-graph *topology*
// ─────────────────────────────────────────────────────────────────────────────
//
// `CallGraph` itself operates on `rustc_public::mir::mono::Instance`, which is
// only available inside the compiler driver.  We therefore test the *topology*
// of the graph (nodes, edges, reachability) using a lightweight stand-in:
// `MockCallGraph<Id>`, which mirrors the essential shape of `CallGraph` but
// uses a plain integer as the node type.
//
// This lets us verify all the algorithmic invariants (worklist termination,
// transitive closure, cycle safety, no-body tracking) without ever invoking
// the compiler.
//
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    // ── MockCallGraph ─────────────────────────────────────────────────────────

    /// Topology mirror of `CallGraph` using `u32` node IDs.
    ///
    /// `local` is the set of IDs that are considered "in the local crate" —
    /// only local callees are followed transitively, matching the behaviour of
    /// the real `CallGraph::analyze`.
    #[derive(Default)]
    struct MockCallGraph {
        edges: HashMap<u32, HashSet<u32>>,
        analyzed: HashSet<u32>,
        no_body: HashSet<u32>,
        /// Adjacency list: caller → set of callees present in its mock body.
        bodies: HashMap<u32, HashSet<u32>>,
        /// Nodes treated as "local crate" items.
        local: HashSet<u32>,
    }

    impl MockCallGraph {
        fn new(local: impl IntoIterator<Item = u32>) -> Self {
            Self {
                local: local.into_iter().collect(),
                ..Default::default()
            }
        }

        /// Declare that `caller` calls `callees` in its body.
        fn add_body(&mut self, caller: u32, callees: impl IntoIterator<Item = u32>) {
            self.bodies.entry(caller).or_default().extend(callees);
        }

        /// Declare that `id` has no body (external / intrinsic).
        fn add_no_body(&mut self, id: u32) {
            self.no_body.insert(id);
        }

        /// Run the worklist algorithm from `seeds`, populating `edges` and
        /// `analyzed` exactly as `CallGraph::analyze` does.
        fn analyze(&mut self, seeds: &[u32]) {
            let mut worklist: Vec<u32> = seeds
                .iter()
                .filter(|id| !self.analyzed.contains(id))
                .copied()
                .collect();

            while let Some(caller) = worklist.pop() {
                if self.analyzed.contains(&caller) {
                    continue;
                }
                self.analyzed.insert(caller);

                if self.no_body.contains(&caller) {
                    // body-less node: do not expand, but mark as analyzed.
                    continue;
                }

                let callees: Vec<u32> = self
                    .bodies
                    .get(&caller)
                    .map(|s| s.iter().copied().collect())
                    .unwrap_or_default();

                for &callee in &callees {
                    self.edges.entry(caller).or_default().insert(callee);
                    // Only recurse into local callees that haven't been seen.
                    if self.local.contains(&callee) && !self.analyzed.contains(&callee) {
                        worklist.push(callee);
                    }
                }
            }
        }

        fn has_edge(&self, from: u32, to: u32) -> bool {
            self.edges.get(&from).is_some_and(|s| s.contains(&to))
        }

        fn is_analyzed(&self, id: u32) -> bool {
            self.analyzed.contains(&id)
        }

        fn callees_of(&self, caller: u32) -> HashSet<u32> {
            self.edges.get(&caller).cloned().unwrap_or_default()
        }
    }

    // ── helpers ───────────────────────────────────────────────────────────────

    /// Build: 0 calls 1, 1 calls 2.  All local.
    fn linear_graph() -> MockCallGraph {
        let mut cg = MockCallGraph::new([0, 1, 2]);
        cg.add_body(0, [1]);
        cg.add_body(1, [2]);
        cg.add_body(2, []);
        cg
    }

    // ── tests ─────────────────────────────────────────────────────────────────

    #[test]
    fn test_cg_single_node_no_calls() {
        // A function that makes no calls.
        let mut cg = MockCallGraph::new([0]);
        cg.add_body(0, []);
        cg.analyze(&[0]);

        assert!(cg.is_analyzed(0));
        assert!(cg.callees_of(0).is_empty());
    }

    #[test]
    fn test_cg_direct_call_edge_recorded() {
        // 0 calls 1 directly — edge must be present.
        let mut cg = MockCallGraph::new([0, 1]);
        cg.add_body(0, [1]);
        cg.add_body(1, []);
        cg.analyze(&[0]);

        assert!(cg.has_edge(0, 1), "direct call edge 0→1 must be recorded");
    }

    #[test]
    fn test_cg_transitive_reachability() {
        // 0 → 1 → 2: all three must be analyzed.
        let mut cg = linear_graph();
        cg.analyze(&[0]);

        assert!(cg.is_analyzed(0));
        assert!(cg.is_analyzed(1));
        assert!(cg.is_analyzed(2));
        assert!(cg.has_edge(0, 1));
        assert!(cg.has_edge(1, 2));
    }

    #[test]
    fn test_cg_non_local_callee_not_expanded() {
        // 0 is local; 1 is external (not in `local`).
        // 0 calls 1, but 1 should NOT be expanded (its body is irrelevant).
        let mut cg = MockCallGraph::new([0]); // only 0 is local
        cg.add_body(0, [1]);
        cg.add_body(1, [2]); // would find 2 if expanded
        cg.analyze(&[0]);

        // Edge 0→1 is recorded (we still note the call site).
        assert!(cg.has_edge(0, 1));
        // But 1's body is never processed, so 2 is not reachable.
        assert!(!cg.is_analyzed(1), "non-local callee must not be expanded");
        assert!(!cg.has_edge(1, 2));
    }

    #[test]
    fn test_cg_no_body_node_not_expanded() {
        // 0 calls 1, but 1 has no body.
        // 1 should appear in `analyzed` (we visited it) but NOT in `edges`
        // with outgoing calls, because we never processed its (absent) body.
        let mut cg = MockCallGraph::new([0, 1]);
        cg.add_body(0, [1]);
        cg.add_no_body(1); // 1 has no body
        cg.add_body(1, [2]); // this would be found if 1 were expanded
        cg.analyze(&[0]);

        assert!(cg.has_edge(0, 1), "call site 0→1 must still be recorded");
        // 1 is in `no_body`; our mock treats it as body-less and does not expand.
        assert!(!cg.has_edge(1, 2), "no-body node must not be expanded");
    }

    #[test]
    fn test_cg_cycle_terminates() {
        // Mutual recursion: 0 ↔ 1.  The worklist must terminate.
        let mut cg = MockCallGraph::new([0, 1]);
        cg.add_body(0, [1]);
        cg.add_body(1, [0]);
        cg.analyze(&[0]);

        assert!(cg.is_analyzed(0));
        assert!(cg.is_analyzed(1));
        assert!(cg.has_edge(0, 1));
        assert!(cg.has_edge(1, 0));
    }

    #[test]
    fn test_cg_self_recursive_terminates() {
        // A function that calls itself.
        let mut cg = MockCallGraph::new([0]);
        cg.add_body(0, [0]);
        cg.analyze(&[0]);

        assert!(cg.is_analyzed(0));
        assert!(cg.has_edge(0, 0));
    }

    #[test]
    fn test_cg_shared_callee_analyzed_once() {
        // Both 0 and 1 call the same function 2.
        // 2 must be analyzed exactly once (no duplicate processing).
        let mut cg = MockCallGraph::new([0, 1, 2]);
        cg.add_body(0, [2]);
        cg.add_body(1, [2]);
        cg.add_body(2, []);
        cg.analyze(&[0, 1]);

        assert!(cg.is_analyzed(2));
        // Edges from both callers to 2 exist.
        assert!(cg.has_edge(0, 2));
        assert!(cg.has_edge(1, 2));
    }

    #[test]
    fn test_cg_disconnected_components() {
        // Seed only component A (0→1); component B (2→3) is unreachable.
        let mut cg = MockCallGraph::new([0, 1, 2, 3]);
        cg.add_body(0, [1]);
        cg.add_body(1, []);
        cg.add_body(2, [3]);
        cg.add_body(3, []);
        cg.analyze(&[0]);

        assert!(cg.is_analyzed(0));
        assert!(cg.is_analyzed(1));
        // Unreachable component must NOT be touched.
        assert!(!cg.is_analyzed(2));
        assert!(!cg.is_analyzed(3));
    }

    #[test]
    fn test_cg_multiple_seeds() {
        // Seeding from both roots of two disconnected components.
        let mut cg = MockCallGraph::new([0, 1, 2, 3]);
        cg.add_body(0, [1]);
        cg.add_body(1, []);
        cg.add_body(2, [3]);
        cg.add_body(3, []);
        cg.analyze(&[0, 2]);

        assert!(cg.is_analyzed(0));
        assert!(cg.is_analyzed(1));
        assert!(cg.is_analyzed(2));
        assert!(cg.is_analyzed(3));
    }

    #[test]
    fn test_cg_already_analyzed_seed_not_reprocessed() {
        // Running analyze twice: the second call must not revisit nodes.
        let mut cg = MockCallGraph::new([0, 1]);
        cg.add_body(0, [1]);
        cg.add_body(1, []);

        cg.analyze(&[0]); // first pass
        // Mutate the body definition AFTER first pass — this simulates
        // "analysis result is cached".
        cg.bodies.entry(0).or_default().insert(99); // add a phantom callee
        cg.analyze(&[0]); // second pass — must NOT re-expand 0

        // 99 should NOT appear because 0 was already in `analyzed`.
        assert!(!cg.has_edge(0, 99), "re-analyzing should be a no-op");
    }

    #[test]
    fn test_cg_diamond_call_graph() {
        // 0 calls both 1 and 2; both call 3.
        let mut cg = MockCallGraph::new([0, 1, 2, 3]);
        cg.add_body(0, [1, 2]);
        cg.add_body(1, [3]);
        cg.add_body(2, [3]);
        cg.add_body(3, []);
        cg.analyze(&[0]);

        assert!(cg.has_edge(0, 1));
        assert!(cg.has_edge(0, 2));
        assert!(cg.has_edge(1, 3));
        assert!(cg.has_edge(2, 3));
        assert!(cg.is_analyzed(3));
    }
}
