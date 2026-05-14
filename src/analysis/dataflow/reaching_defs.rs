//! Forward bit-vector reaching-definitions analysis over a MIR control-flow graph.
//!
//! # Definitions
//!
//! A **definition** is a `(Local, MirLocation)` pair: the local variable `x`
//! is assigned at a specific program point.
//!
//! A definition `d = (x, loc)` **reaches** a program point `p` if there exists
//! a path from `loc` to `p` along which `x` is not redefined.
//!
//! # Equations
//!
//! ```text
//! in_[b]  = ⋃ { out_[p]  |  p ∈ predecessors(b) }     (in_[entry] = ∅)
//! out_[b] = defs[b]  ∪  (in_[b] \ kill_locals[b])
//! ```
//!
//! where
//! * `defs[b]`        = definitions created in block `b` whose local is not
//!                     redefined later in `b` (survive to the end of `b`).
//! * `kill_locals[b]` = set of locals that are (re-)defined anywhere in `b`.
//!
//! # Test strategy
//!
//! [`ReachingDefinitionAnalysis::from_transfer`] accepts pre-built
//! [`ReachingTransfer`] values, allowing unit tests to drive the fixpoint
//! solver without needing a real MIR [`Body`].  Only
//! [`ReachingDefinitionAnalysis::new`] requires the compiler.

use std::collections::{BTreeSet, HashMap, HashSet};

use rustc_public::mir::{BasicBlockIdx, Body, Local, StatementKind, TerminatorKind};

use crate::analysis::extension::{ControlFlowGraph, MirLocation};

// ── Definition ────────────────────────────────────────────────────────────────

/// A single definition site: local variable `local` was assigned at `location`.
///
/// `Ord` is derived (lexicographic: `location` then `local`) so that
/// [`BTreeSet`] can be used as the element container in the dataflow sets.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Definition {
    /// The local variable that is defined.
    pub local: Local,
    /// The program point where the definition occurs.
    pub location: MirLocation,
}

impl Definition {
    /// Convenience constructor for tests.
    pub fn new(local: Local, block_id: usize, inst_id: Option<usize>) -> Self {
        Self {
            local,
            location: MirLocation { block_id, inst_id },
        }
    }
}

// ── ReachingTransfer ──────────────────────────────────────────────────────────

/// Per-block gen/kill summary used by the forward dataflow solver.
///
/// * `defs`  — definitions that are created in this block and survive to its
///            end (i.e., the last definition of each local assigned in `b`).
/// * `kill_locals` — set of locals that are assigned anywhere in this block.
///            Any incoming definition whose `.local` is in this set is removed
///            from `out_[b]`.
///
/// `ReachingTransfer` is public so that unit tests can construct it directly
/// without requiring a real MIR body.
#[derive(Debug, Default, Clone)]
pub struct ReachingTransfer {
    /// Definitions generated in this block that reach the block's exit (GEN).
    pub defs: BTreeSet<Definition>,
    /// Locals that are (re-)defined in this block (KILL).
    pub kill_locals: HashSet<Local>,
}

// ── ReachingDefinitionAnalysis ────────────────────────────────────────────────

/// Result of the forward reaching-definitions fixpoint.
///
/// Both `in_` and `out_` are indexed by `BasicBlockIdx`.
pub struct ReachingDefinitionAnalysis {
    /// Definitions that reach the *entry* of each basic block.
    pub in_: Vec<BTreeSet<Definition>>,
    /// Definitions that reach the *exit* of each basic block.
    pub out_: Vec<BTreeSet<Definition>>,
}

impl ReachingDefinitionAnalysis {
    // ── construction ──────────────────────────────────────────────────────

    /// Compute reaching definitions from a real MIR `Body`.
    ///
    /// Requires the compiler; call [`Self::from_transfer`] in unit tests.
    pub fn new(cfg: &ControlFlowGraph, body: &Body) -> Self {
        let transfer = compute_transfer(body);
        Self::from_transfer(cfg, &transfer)
    }

    /// Compute reaching definitions from pre-built per-block transfer functions.
    ///
    /// `transfer[bb]` must correspond to basic block `bb` in `cfg`.
    /// The length of `transfer` must equal the number of nodes in `cfg`.
    ///
    /// This is the entry point for unit tests.
    pub fn from_transfer(cfg: &ControlFlowGraph, transfer: &[ReachingTransfer]) -> Self {
        let n = transfer.len();
        debug_assert_eq!(
            cfg.graph.node_count(),
            n,
            "transfer length must match number of basic blocks in CFG"
        );

        let mut in_: Vec<BTreeSet<Definition>> = vec![BTreeSet::new(); n];
        let mut out_: Vec<BTreeSet<Definition>> = vec![BTreeSet::new(); n];

        // ── forward dataflow fixpoint ────────────────────────────────────
        //
        // We iterate blocks in forward index order on each pass.  This is a
        // reasonable approximation of reverse-postorder for most CFG shapes
        // and is correct regardless (the fixpoint is independent of iteration
        // order; only convergence speed varies).
        let mut changed = true;
        while changed {
            changed = false;

            for bb in 0..n {
                // in_[bb] = ⋃ out_[p] for p ∈ predecessors(bb)
                // (empty for the entry block)
                let new_in: BTreeSet<Definition> = if bb == cfg.entry {
                    BTreeSet::new()
                } else {
                    cfg.predecessors(bb)
                        .iter()
                        .flat_map(|&p| out_[p].iter().cloned())
                        .collect()
                };

                // out_[bb] = defs[bb] ∪ { d ∈ new_in | d.local ∉ kill_locals[bb] }
                let mut new_out: BTreeSet<Definition> = transfer[bb].defs.clone();
                for d in &new_in {
                    if !transfer[bb].kill_locals.contains(&d.local) {
                        new_out.insert(d.clone());
                    }
                }

                if new_in != in_[bb] || new_out != out_[bb] {
                    in_[bb] = new_in;
                    out_[bb] = new_out;
                    changed = true;
                }
            }
        }

        Self { in_, out_ }
    }

    // ── queries ───────────────────────────────────────────────────────────

    /// Returns all definitions of `local` that reach the *entry* of block `bb`.
    ///
    /// If `local` has not been definitely assigned on all incoming paths, the
    /// returned vector may contain definitions from multiple different source
    /// locations (one per path).
    pub fn definitions_at(&self, local: Local, bb: BasicBlockIdx) -> Vec<&Definition> {
        self.in_[bb].iter().filter(|d| d.local == local).collect()
    }

    /// Returns all definitions (of any local) that reach the *entry* of block `bb`.
    pub fn all_definitions_at(&self, bb: BasicBlockIdx) -> &BTreeSet<Definition> {
        &self.in_[bb]
    }

    /// Returns all definitions (of any local) that reach the *exit* of block `bb`.
    pub fn all_definitions_at_exit(&self, bb: BasicBlockIdx) -> &BTreeSet<Definition> {
        &self.out_[bb]
    }
}

// ── Transfer function computation from MIR ────────────────────────────────────

/// Compute per-block gen/kill from a real MIR body.
///
/// Processes statements in forward order within each block.  For each local
/// that is defined, we record the definition location and mark the local as
/// killed.  Only the *last* definition of a local in the block survives into
/// `gen[b]` — earlier definitions are overwritten.
fn compute_transfer(body: &Body) -> Vec<ReachingTransfer> {
    let mut transfers = vec![ReachingTransfer::default(); body.blocks.len()];

    for (bb, block) in body.blocks.iter().enumerate() {
        let t = &mut transfers[bb];

        // Track the latest (surviving) definition of each local in this block.
        let mut latest_def: HashMap<Local, Definition> = HashMap::new();

        // ── statements ────────────────────────────────────────────────────
        for (si, stmt) in block.statements.iter().enumerate() {
            match &stmt.kind {
                StatementKind::Assign(place, _rvalue) => {
                    // Direct assignment (no projection): this is a full definition.
                    if place.projection.is_empty() {
                        let local = place.local;
                        let location = MirLocation::from_statement(bb, si);
                        t.kill_locals.insert(local);
                        latest_def.insert(local, Definition { local, location });
                    }
                    // Projected assignment (e.g. `x.f = v`): the base local is
                    // read-modified, not fully redefined, so we do NOT treat it
                    // as a kill.
                }

                // StorageDead does not define a new value — nothing to record.

                // All other statement kinds (Nop, StorageLive, FakeRead,
                // Coverage, …) carry no definitions relevant to reaching-defs.
                _ => {}
            }
        }

        // ── terminator ────────────────────────────────────────────────────
        match &block.terminator.kind {
            TerminatorKind::Call { destination, .. } => {
                // The call's return value is written to `destination`.
                // If the destination has no projection, treat it as a
                // full definition.
                if destination.projection.is_empty() {
                    let local = destination.local;
                    let location = MirLocation::from_terminator(bb);
                    t.kill_locals.insert(local);
                    latest_def.insert(local, Definition { local, location });
                }
            }

            // Other terminators (Goto, SwitchInt, Return, Resume, Abort,
            // Unreachable, Drop, Assert, InlineAsm) do not introduce new
            // definitions.
            _ => {}
        }

        // The defs set for this block is all definitions that survive to the
        // block's end (one per defined local — the last one).
        t.defs = latest_def.into_values().collect();
    }

    transfers
}

// ─────────────────────────────────────────────────────────────────────────────
// Unit tests
// ─────────────────────────────────────────────────────────────────────────────
//
// All tests use `ReachingDefinitionAnalysis::from_transfer` with hand-built
// `ReachingTransfer` values and `ControlFlowGraph::from_raw`, so they run
// under plain `cargo test` without the compiler driver.
//
// Test graph shapes:
//
//   LINEAR   : 0 → 1 → 2
//
//   DIAMOND  : 0 → 1 → 3
//              0 → 2 → 3
//
//   LOOP     : 0 → 1 → 2 → 1  (back-edge)
//                      2 → 3
//
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::extension::{ControlFlowGraph, SuccessorKind};
    use std::collections::BTreeSet;

    // ── constants ─────────────────────────────────────────────────────────────

    const X: Local = 1;
    const Y: Local = 2;
    const Z: Local = 99;

    // ── helpers ───────────────────────────────────────────────────────────────

    /// Shorthand: create a `Definition` from a statement assignment.
    fn def(local: Local, bb: usize, si: usize) -> Definition {
        Definition::new(local, bb, Some(si))
    }

    /// Shorthand: create a `Definition` from a terminator (e.g. call return).
    fn def_term(local: Local, bb: usize) -> Definition {
        Definition::new(local, bb, None)
    }

    /// Shorthand: build a `ReachingTransfer` from explicit defs/kill sets.
    fn transfer(defs: &[Definition], kill_locals: &[Local]) -> ReachingTransfer {
        ReachingTransfer {
            defs: defs.iter().cloned().collect(),
            kill_locals: kill_locals.iter().copied().collect(),
        }
    }

    /// Assert that exactly the given definitions are in `in_[bb]`.
    fn assert_in(rd: &ReachingDefinitionAnalysis, bb: usize, expected: &[Definition]) {
        let got = rd.all_definitions_at(bb);
        let want: BTreeSet<Definition> = expected.iter().cloned().collect();
        assert_eq!(
            got, &want,
            "in_[{bb}]:\n  got  {:?}\n  want {:?}",
            got, want
        );
    }

    /// Assert that exactly the given definitions are in `out_[bb]`.
    fn assert_out(rd: &ReachingDefinitionAnalysis, bb: usize, expected: &[Definition]) {
        let got = rd.all_definitions_at_exit(bb);
        let want: BTreeSet<Definition> = expected.iter().cloned().collect();
        assert_eq!(
            got, &want,
            "out_[{bb}]:\n  got  {:?}\n  want {:?}",
            got, want
        );
    }

    // ── CFG builders ──────────────────────────────────────────────────────────

    fn linear_cfg() -> ControlFlowGraph {
        ControlFlowGraph::from_raw(
            3,
            vec![(0, 1, SuccessorKind::Normal), (1, 2, SuccessorKind::Normal)],
            vec![2],
        )
    }

    fn diamond_cfg() -> ControlFlowGraph {
        ControlFlowGraph::from_raw(
            4,
            vec![
                (0, 1, SuccessorKind::Normal),
                (0, 2, SuccessorKind::Normal),
                (1, 3, SuccessorKind::Normal),
                (2, 3, SuccessorKind::Normal),
            ],
            vec![3],
        )
    }

    fn loop_cfg() -> ControlFlowGraph {
        ControlFlowGraph::from_raw(
            4,
            vec![
                (0, 1, SuccessorKind::Normal),
                (1, 2, SuccessorKind::Normal),
                (2, 1, SuccessorKind::Normal),
                (2, 3, SuccessorKind::Normal),
            ],
            vec![3],
        )
    }

    // ── test_rd_single_def ────────────────────────────────────────────────────
    //
    // One assignment in BB0 reaches all subsequent blocks.
    //
    //   BB0: X defined at statement 0
    //   BB1: (empty)
    //   BB2: (exit)

    #[test]
    fn test_rd_single_def() {
        let cfg = linear_cfg();
        let d0 = def(X, 0, 0);
        let t = [
            transfer(&[d0.clone()], &[X]), // BB0: def X
            transfer(&[], &[]),            // BB1: empty
            transfer(&[], &[]),            // BB2: exit
        ];
        let rd = ReachingDefinitionAnalysis::from_transfer(&cfg, &t);

        // Entry block: nothing reaches in, but the def reaches out.
        assert_in(&rd, 0, &[]);
        assert_out(&rd, 0, &[d0.clone()]);

        // BB1: the def reaches in and out.
        assert_in(&rd, 1, &[d0.clone()]);
        assert_out(&rd, 1, &[d0.clone()]);

        // BB2: the def reaches in and out.
        assert_in(&rd, 2, &[d0.clone()]);
        assert_out(&rd, 2, &[d0.clone()]);
    }

    // ── test_rd_kill_redef ────────────────────────────────────────────────────
    //
    // Redefinition kills the previous definition.
    //
    //   BB0: X defined at statement 0
    //   BB1: X redefined at statement 0 (different location)
    //   BB2: (exit)

    #[test]
    fn test_rd_kill_redef() {
        let cfg = linear_cfg();
        let d0 = def(X, 0, 0);
        let d1 = def(X, 1, 0);
        let t = [
            transfer(&[d0.clone()], &[X]), // BB0: def X
            transfer(&[d1.clone()], &[X]), // BB1: redef X (kills old def)
            transfer(&[], &[]),            // BB2: exit
        ];
        let rd = ReachingDefinitionAnalysis::from_transfer(&cfg, &t);

        // BB0: only d0 at exit.
        assert_in(&rd, 0, &[]);
        assert_out(&rd, 0, &[d0.clone()]);

        // BB1: d0 reaches entry, but d0 is killed, only d1 reaches exit.
        assert_in(&rd, 1, &[d0.clone()]);
        assert_out(&rd, 1, &[d1.clone()]);

        // BB2: only d1 (the redefinition) reaches.
        assert_in(&rd, 2, &[d1.clone()]);
        assert_out(&rd, 2, &[d1.clone()]);
    }

    // ── test_rd_branch_merge ──────────────────────────────────────────────────
    //
    // Both branch definitions reach the join point.
    //
    // CFG: 0 → 1 → 3
    //      0 → 2 → 3
    //
    //   BB0: (empty)
    //   BB1: X defined at statement 0   →  d1
    //   BB2: X defined at statement 0   →  d2  (different location)
    //   BB3: exit

    #[test]
    fn test_rd_branch_merge() {
        let cfg = diamond_cfg();
        let d1 = def(X, 1, 0);
        let d2 = def(X, 2, 0);
        let t = [
            transfer(&[], &[]),            // BB0: empty
            transfer(&[d1.clone()], &[X]), // BB1: def X
            transfer(&[d2.clone()], &[X]), // BB2: def X (different location)
            transfer(&[], &[]),            // BB3: exit
        ];
        let rd = ReachingDefinitionAnalysis::from_transfer(&cfg, &t);

        // BB0: nothing reaches.
        assert_in(&rd, 0, &[]);
        assert_out(&rd, 0, &[]);

        // BB1: nothing in, d1 out.
        assert_in(&rd, 1, &[]);
        assert_out(&rd, 1, &[d1.clone()]);

        // BB2: nothing in, d2 out.
        assert_in(&rd, 2, &[]);
        assert_out(&rd, 2, &[d2.clone()]);

        // BB3 (join): BOTH definitions reach (from different paths).
        assert_in(&rd, 3, &[d1.clone(), d2.clone()]);
        assert_out(&rd, 3, &[d1.clone(), d2.clone()]);
    }

    // ── test_rd_loop ──────────────────────────────────────────────────────────
    //
    // A definition inside a loop body reaches its own header via the back-edge.
    //
    // CFG: 0 → 1 → 2 → 1  (back-edge)
    //             2 → 3
    //
    //   BB0: (empty)
    //   BB1: X defined at statement 0  (loop header)
    //   BB2: (empty)
    //   BB3: exit

    #[test]
    fn test_rd_loop() {
        let cfg = loop_cfg();
        let d1 = def(X, 1, 0);
        let t = [
            transfer(&[], &[]),            // BB0: entry
            transfer(&[d1.clone()], &[X]), // BB1: def X (loop header)
            transfer(&[], &[]),            // BB2: loop body (empty)
            transfer(&[], &[]),            // BB3: exit
        ];
        let rd = ReachingDefinitionAnalysis::from_transfer(&cfg, &t);

        // BB0: nothing.
        assert_in(&rd, 0, &[]);
        assert_out(&rd, 0, &[]);

        // BB1: d1 reaches entry (from back-edge, after fixpoint), d1 at exit.
        assert_in(&rd, 1, &[d1.clone()]);
        assert_out(&rd, 1, &[d1.clone()]);

        // BB2: d1 reaches from BB1.
        assert_in(&rd, 2, &[d1.clone()]);
        assert_out(&rd, 2, &[d1.clone()]);

        // BB3: d1 from loop body.
        assert_in(&rd, 3, &[d1.clone()]);
        assert_out(&rd, 3, &[d1.clone()]);
    }

    // ── test_rd_definitions_at_query ──────────────────────────────────────────
    //
    // Verify that `definitions_at` correctly filters by local.

    #[test]
    fn test_rd_definitions_at_query() {
        let cfg = linear_cfg();
        let dx = def(X, 0, 0);
        let dy = def(Y, 0, 1);
        let t = [
            transfer(&[dx.clone(), dy.clone()], &[X, Y]), // BB0: def X, Y
            transfer(&[], &[]),                           // BB1: empty
            transfer(&[], &[]),                           // BB2: exit
        ];
        let rd = ReachingDefinitionAnalysis::from_transfer(&cfg, &t);

        // Query for X only.
        let x_defs = rd.definitions_at(X, 1);
        assert_eq!(x_defs.len(), 1);
        assert_eq!(x_defs[0], &dx);

        // Query for Y only.
        let y_defs = rd.definitions_at(Y, 1);
        assert_eq!(y_defs.len(), 1);
        assert_eq!(y_defs[0], &dy);

        // Query for an undefined local.
        let z_defs = rd.definitions_at(Z, 1);
        assert!(z_defs.is_empty());
    }

    // ── test_rd_multiple_locals ───────────────────────────────────────────────
    //
    // Two different locals are defined; each survives independently.

    #[test]
    fn test_rd_multiple_locals() {
        let cfg = linear_cfg();
        let dx = def(X, 0, 0);
        let dy = def(Y, 1, 0);
        let t = [
            transfer(&[dx.clone()], &[X]), // BB0: def X
            transfer(&[dy.clone()], &[Y]), // BB1: def Y (does NOT kill X)
            transfer(&[], &[]),            // BB2: exit
        ];
        let rd = ReachingDefinitionAnalysis::from_transfer(&cfg, &t);

        // BB0.
        assert_out(&rd, 0, &[dx.clone()]);

        // BB1: X from BB0 reaches in; both X and Y reach out.
        assert_in(&rd, 1, &[dx.clone()]);
        assert_out(&rd, 1, &[dx.clone(), dy.clone()]);

        // BB2: both reach.
        assert_in(&rd, 2, &[dx.clone(), dy.clone()]);
    }

    // ── test_rd_same_block_kill ───────────────────────────────────────────────
    //
    // Two definitions of X in the same block: only the last one survives to
    // the block's exit.
    //
    //   BB0: X defined at stmt 0, then X redefined at stmt 1.
    //
    // gen[0] should contain ONLY the second definition.

    #[test]
    fn test_rd_same_block_kill() {
        let cfg = ControlFlowGraph::from_raw(1, vec![], vec![0]);
        let d1 = def(X, 0, 1); // only the last def survives
        let t = [transfer(&[d1.clone()], &[X])];
        let rd = ReachingDefinitionAnalysis::from_transfer(&cfg, &t);

        // Only the second definition should be in gen (out).
        assert_in(&rd, 0, &[]);
        assert_out(&rd, 0, &[d1.clone()]);
        assert_eq!(rd.definitions_at(X, 0).len(), 0); // nothing reaches entry
    }
}
