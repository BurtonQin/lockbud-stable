//! Backward bit-vector liveness analysis over a MIR control-flow graph.
//!
//! # Definitions
//!
//! A local variable `x` is **live** at a program point `p` if there exists a
//! path from `p` to some use of `x` that does not pass through a (re-)
//! definition of `x`.
//!
//! # Equations
//!
//! ```text
//! live_out[b] = ⋃ { live_in[s]  |  s ∈ successors(b) }
//! live_in[b]  = gen[b]  ∪  (live_out[b] \ kill[b])
//! ```
//!
//! where
//! * `gen[b]`  = locals that are *used* in `b` before any definition in `b`
//!               (upward-exposed uses, a.k.a. UEVar).
//! * `kill[b]` = locals that are *defined* in `b` (VarKill).
//!
//! # Test strategy
//!
//! [`LiveVariableAnalysis::from_transfer`] accepts pre-built [`BlockTransfer`]
//! values, allowing unit tests to drive the fixpoint solver without needing a
//! real MIR [`Body`].  Only [`LiveVariableAnalysis::new`] requires the
//! compiler.

use std::collections::HashSet;

use rustc_public::mir::{
    BasicBlockIdx, Body, InlineAsmOperand, Local, Operand, Place, ProjectionElem, RETURN_LOCAL,
    Rvalue, StatementKind, TerminatorKind,
};

use crate::analysis::extension::ControlFlowGraph;

// ── BlockTransfer ─────────────────────────────────────────────────────────────

/// Per-block gen/kill summary used by the backward dataflow solver.
///
/// * `uses`  — upward-exposed uses (UEVar / gen): locals read in this block
///             before any definition within the same block.
/// * `defs`  — definitions (VarKill / kill): locals written unconditionally
///             in this block (direct assignment with no projections, or
///             [`StorageDead`][rustc_public::mir::StatementKind::StorageDead]).
///
/// `BlockTransfer` is public so that unit tests can construct it directly
/// without requiring a real MIR body.
#[derive(Debug, Default, Clone)]
pub struct BlockTransfer {
    /// Upward-exposed uses (UEVar / gen set).
    pub uses: HashSet<Local>,
    /// Definitions / kills (VarKill / kill set).
    pub defs: HashSet<Local>,
}

// ── LiveVariableAnalysis ──────────────────────────────────────────────────────

/// Result of the backward liveness fixpoint.
///
/// Both `live_in` and `live_out` are indexed by `BasicBlockIdx`.
pub struct LiveVariableAnalysis {
    /// Locals live at the *entry* of each basic block.
    pub live_in: Vec<HashSet<Local>>,
    /// Locals live at the *exit* of each basic block.
    pub live_out: Vec<HashSet<Local>>,
}

impl LiveVariableAnalysis {
    // ── construction ──────────────────────────────────────────────────────

    /// Compute liveness from a real MIR `Body`.
    ///
    /// Requires the compiler; call [`Self::from_transfer`] in unit tests.
    pub fn new(cfg: &ControlFlowGraph, body: &Body) -> Self {
        let transfer = compute_transfer(body);
        Self::from_transfer(cfg, &transfer)
    }

    /// Compute liveness from pre-built per-block transfer functions.
    ///
    /// `transfer[bb]` must correspond to basic block `bb` in `cfg`.
    /// The length of `transfer` must equal the number of nodes in `cfg`.
    ///
    /// This is the entry point for unit tests.
    pub fn from_transfer(cfg: &ControlFlowGraph, transfer: &[BlockTransfer]) -> Self {
        let n = transfer.len();
        debug_assert_eq!(
            cfg.graph.node_count(),
            n,
            "transfer length must match number of basic blocks in CFG"
        );

        let mut live_in: Vec<HashSet<Local>> = vec![HashSet::new(); n];
        let mut live_out: Vec<HashSet<Local>> = vec![HashSet::new(); n];

        // ── backward dataflow fixpoint ────────────────────────────────────
        //
        // We iterate blocks in reverse index order on each pass.  This is a
        // reasonable approximation of reverse-postorder for most CFG shapes
        // and is correct regardless (the fixpoint is independent of iteration
        // order; only convergence speed varies).
        let mut changed = true;
        while changed {
            changed = false;

            for bb in (0..n).rev() {
                // live_out[bb] = ⋃ live_in[s] for s in successors(bb)
                let new_out: HashSet<Local> = cfg
                    .successors(bb)
                    .iter()
                    .flat_map(|&s| live_in[s].iter().copied())
                    .collect();

                // live_in[bb] = uses[bb] ∪ (live_out[bb] \ defs[bb])
                let new_in: HashSet<Local> = transfer[bb]
                    .uses
                    .iter()
                    .copied()
                    .chain(
                        new_out
                            .iter()
                            .copied()
                            .filter(|l| !transfer[bb].defs.contains(l)),
                    )
                    .collect();

                if new_out != live_out[bb] || new_in != live_in[bb] {
                    live_out[bb] = new_out;
                    live_in[bb] = new_in;
                    changed = true;
                }
            }
        }

        Self { live_in, live_out }
    }

    // ── queries ───────────────────────────────────────────────────────────

    /// Returns `true` if `local` is live at the *entry* of block `bb`.
    ///
    /// "Live at entry" means the variable is read somewhere on a path from
    /// the start of `bb` to an exit, without being redefined first.
    #[inline]
    pub fn is_live_at_entry(&self, local: Local, bb: BasicBlockIdx) -> bool {
        self.live_in[bb].contains(&local)
    }

    /// Returns `true` if `local` is live at the *exit* of block `bb`.
    ///
    /// "Live at exit" means the variable is read somewhere on a path starting
    /// from a successor of `bb`, without being redefined first.
    #[inline]
    pub fn is_live_at_exit(&self, local: Local, bb: BasicBlockIdx) -> bool {
        self.live_out[bb].contains(&local)
    }

    /// All locals live at the *entry* of block `bb`.
    #[inline]
    pub fn live_at_entry(&self, bb: BasicBlockIdx) -> &HashSet<Local> {
        &self.live_in[bb]
    }

    /// All locals live at the *exit* of block `bb`.
    #[inline]
    pub fn live_at_exit(&self, bb: BasicBlockIdx) -> &HashSet<Local> {
        &self.live_out[bb]
    }
}

// ── Transfer function computation from MIR ────────────────────────────────────

/// Compute per-block gen/kill from a real MIR body.
///
/// Processes statements in forward order within each block so that the
/// incremental gen/kill accumulation is correct:
/// * A use of local `x` in statement `i` is upward-exposed only if `x` has
///   not been defined (killed) by an earlier statement in the same block.
/// * A definition of `x` in statement `i` kills `x` for all subsequent
///   uses within the same block.
fn compute_transfer(body: &Body) -> Vec<BlockTransfer> {
    let mut transfers = vec![BlockTransfer::default(); body.blocks.len()];

    for (bb, block) in body.blocks.iter().enumerate() {
        let t = &mut transfers[bb];

        // ── statements ────────────────────────────────────────────────────
        for stmt in &block.statements {
            match &stmt.kind {
                StatementKind::Assign(place, rvalue) => {
                    // 1. Record uses from the rvalue (evaluated first).
                    for local in locals_in_rvalue(rvalue) {
                        record_use(local, t);
                    }
                    // 2. If the LHS has projections the base local is *read*
                    //    (read-modify-write pattern, e.g. `x.f = v`).
                    //    Index projections also use their index locals.
                    if !place.projection.is_empty() {
                        record_use(place.local, t);
                        for elem in &place.projection {
                            if let ProjectionElem::Index(idx) = elem {
                                record_use(*idx, t);
                            }
                        }
                    } else {
                        // 3. Direct assignment: kills the destination.
                        t.defs.insert(place.local);
                    }
                }

                // StorageDead marks the end of a variable's storage region;
                // treat it as a kill so that guard-liveness tracking sees
                // the drop point promptly.
                StatementKind::StorageDead(local) => {
                    t.defs.insert(*local);
                }

                // FakeRead is a use (semantically: "this place is read").
                StatementKind::FakeRead(_, place) => {
                    record_use(place.local, t);
                    for elem in &place.projection {
                        if let ProjectionElem::Index(idx) = elem {
                            record_use(*idx, t);
                        }
                    }
                }

                // All other statement kinds (Nop, StorageLive, Coverage, …)
                // carry no local uses or definitions relevant to liveness.
                _ => {}
            }
        }

        // ── terminator ────────────────────────────────────────────────────
        match &block.terminator.kind {
            TerminatorKind::Return => {
                // The return value local (_0) is consumed.
                record_use(RETURN_LOCAL, t);
            }

            TerminatorKind::Call {
                func,
                args,
                destination,
                ..
            } => {
                // Uses: the callee operand and every argument.
                for local in locals_in_operand(func) {
                    record_use(local, t);
                }
                for arg in args {
                    for local in locals_in_operand(arg) {
                        record_use(local, t);
                    }
                }
                // The destination is written after the call returns; treat it
                // as a kill at this block's terminator.
                if destination.projection.is_empty() {
                    t.defs.insert(destination.local);
                } else {
                    // Projected destination: the base local is read first.
                    record_use(destination.local, t);
                    for elem in &destination.projection {
                        if let ProjectionElem::Index(idx) = elem {
                            record_use(*idx, t);
                        }
                    }
                }
            }

            TerminatorKind::SwitchInt { discr, .. } => {
                for local in locals_in_operand(discr) {
                    record_use(local, t);
                }
            }

            TerminatorKind::Drop { place, .. } => {
                // Dropping a place reads it.
                record_use(place.local, t);
                for elem in &place.projection {
                    if let ProjectionElem::Index(idx) = elem {
                        record_use(*idx, t);
                    }
                }
            }

            TerminatorKind::Assert { cond, .. } => {
                for local in locals_in_operand(cond) {
                    record_use(local, t);
                }
            }

            TerminatorKind::InlineAsm { operands, .. } => {
                for op in operands {
                    record_inline_asm_operand(op, t);
                }
            }

            // Goto / Resume / Abort / Unreachable: no local uses or defs.
            _ => {}
        }
    }

    transfers
}

// ── helper functions ──────────────────────────────────────────────────────────

/// Record a use of `local`, adding it to `uses` only if it has not been killed
/// (defined) earlier in the same block.
#[inline]
fn record_use(local: Local, t: &mut BlockTransfer) {
    if !t.defs.contains(&local) {
        t.uses.insert(local);
    }
}

/// Extract all locals referenced by an [`InlineAsmOperand`]: in-value uses
/// and out-place definitions.
fn record_inline_asm_operand(op: &InlineAsmOperand, t: &mut BlockTransfer) {
    if let Some(in_op) = &op.in_value {
        for local in locals_in_operand(in_op) {
            record_use(local, t);
        }
    }
    if let Some(out_place) = &op.out_place {
        if out_place.projection.is_empty() {
            t.defs.insert(out_place.local);
        } else {
            record_use(out_place.local, t);
            for elem in &out_place.projection {
                if let ProjectionElem::Index(idx) = elem {
                    record_use(*idx, t);
                }
            }
        }
    }
}

/// Collect all locals referenced by a [`Place`]: the base local plus any
/// locals that appear as `Index` projection elements.
fn locals_in_place(place: &Place) -> Vec<Local> {
    let mut locals = vec![place.local];
    for elem in &place.projection {
        if let ProjectionElem::Index(local) = elem {
            locals.push(*local);
        }
    }
    locals
}

/// Collect all locals referenced by an [`Operand`].
fn locals_in_operand(op: &Operand) -> Vec<Local> {
    match op {
        Operand::Copy(place) | Operand::Move(place) => locals_in_place(place),
        // Constants and compile-time flags carry no runtime locals.
        Operand::Constant(_) | Operand::RuntimeChecks(_) => vec![],
    }
}

/// Collect all locals referenced on the *right-hand side* of an [`Rvalue`].
fn locals_in_rvalue(rvalue: &Rvalue) -> Vec<Local> {
    match rvalue {
        // Single-operand rvalues.
        Rvalue::Use(op)
        | Rvalue::Repeat(op, _)
        | Rvalue::Cast(_, op, _)
        | Rvalue::UnaryOp(_, op)
        | Rvalue::ShallowInitBox(op, _) => locals_in_operand(op),

        // Two-operand rvalues.
        Rvalue::BinaryOp(_, l, r) | Rvalue::CheckedBinaryOp(_, l, r) => {
            let mut v = locals_in_operand(l);
            v.extend(locals_in_operand(r));
            v
        }

        // Place-based rvalues: all locals in the source place.
        Rvalue::Ref(_, _, place)
        | Rvalue::AddressOf(_, place)
        | Rvalue::Len(place)
        | Rvalue::Discriminant(place)
        | Rvalue::CopyForDeref(place) => locals_in_place(place),

        // Aggregate: union of all operands.
        Rvalue::Aggregate(_, operands) => operands.iter().flat_map(locals_in_operand).collect(),

        // Thread-local reference: no runtime locals.
        Rvalue::ThreadLocalRef(_) => vec![],
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Unit tests
// ─────────────────────────────────────────────────────────────────────────────
//
// All tests use `LiveVariableAnalysis::from_transfer` with hand-built
// `BlockTransfer` values and `ControlFlowGraph::from_raw`, so they run under
// plain `cargo test` without the compiler driver.
//
// Test graph shapes and naming convention
// ──────────────────────────────────────
//
//  Variable aliases used throughout:
//    X = Local 1,  Y = Local 2,  Z = Local 3,  W = Local 4
//  (Local 0 is the MIR return slot; we avoid it in most tests to keep
//   assertions clean, but include it in the Return test.)
//
//  Graph shapes:
//    LINEAR   0 → 1 → 2
//    DIAMOND  0 → 1 → 3
//             0 → 2 → 3
//    LOOP     0 → 1 → 2 → 1  (back-edge)
//                     2 → 3
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::extension::{ControlFlowGraph, SuccessorKind};
    use std::collections::HashSet;

    // ── constants ─────────────────────────────────────────────────────────────

    const X: Local = 1;
    const Y: Local = 2;
    const Z: Local = 3;
    const W: Local = 4;

    // ── helpers ───────────────────────────────────────────────────────────────

    /// Shorthand: build a `BlockTransfer` from explicit use/def sets.
    fn transfer(uses: &[Local], defs: &[Local]) -> BlockTransfer {
        BlockTransfer {
            uses: uses.iter().copied().collect(),
            defs: defs.iter().copied().collect(),
        }
    }

    /// Shorthand: assert that exactly the given locals are live at the entry
    /// of `bb`, and nothing else.
    fn assert_live_in(lva: &LiveVariableAnalysis, bb: usize, expected: &[Local]) {
        let got = lva.live_at_entry(bb);
        let want: HashSet<Local> = expected.iter().copied().collect();
        assert_eq!(got, &want, "live_in[{bb}]: got {got:?}, expected {want:?}");
    }

    /// Shorthand: assert exactly the given locals are live at the exit of `bb`.
    fn assert_live_out(lva: &LiveVariableAnalysis, bb: usize, expected: &[Local]) {
        let got = lva.live_at_exit(bb);
        let want: HashSet<Local> = expected.iter().copied().collect();
        assert_eq!(got, &want, "live_out[{bb}]: got {got:?}, expected {want:?}");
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
        // 0 → 1 → 3
        // 0 → 2 → 3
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
        // 0 → 1 → 2 → 1  (back-edge)
        //             2 → 3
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

    // ── test_lv_single_block_use_def ──────────────────────────────────────────
    //
    // Single block: X is used, then Y is defined.
    // Expected: X live at entry (upward-exposed), Y not live at entry (never
    // used before being defined), nothing live at exit.

    #[test]
    fn test_lv_single_block_use_def() {
        let cfg = ControlFlowGraph::from_raw(1, vec![], vec![0]);
        //   BB0: gen={X}, kill={Y}   (X used before Y is defined; Y defined but never used)
        let t = [transfer(&[X], &[Y])];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        assert_live_in(&lva, 0, &[X]);
        assert_live_out(&lva, 0, &[]);
    }

    // ── test_lv_linear_use_def ────────────────────────────────────────────────
    //
    // Linear chain: BB0 defines X, BB1 uses X.
    //
    //   BB0: X = const   → gen={}, kill={X}
    //   BB1: use(X)      → gen={X}, kill={}
    //   BB2: (exit)      → gen={}, kill={}
    //
    // Expected:
    //   live_in[0]  = {}   (X not yet needed before its own def)
    //   live_out[0] = {X}  (X needed in BB1)
    //   live_in[1]  = {X}  (X is used here)
    //   live_out[1] = {}   (no successors need X)
    //   live_in[2]  = {}
    //   live_out[2] = {}

    #[test]
    fn test_lv_linear_use_def() {
        let cfg = linear_cfg();
        let t = [
            transfer(&[], &[X]), // BB0: def X
            transfer(&[X], &[]), // BB1: use X
            transfer(&[], &[]),  // BB2: exit
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        assert_live_in(&lva, 0, &[]);
        assert_live_out(&lva, 0, &[X]);
        assert_live_in(&lva, 1, &[X]);
        assert_live_out(&lva, 1, &[]);
        assert_live_in(&lva, 2, &[]);
        assert_live_out(&lva, 2, &[]);
    }

    // ── test_lv_def_then_use_same_block ───────────────────────────────────────
    //
    // X is defined (killed) and then used within the same block.
    // Because the definition comes first, X is NOT upward-exposed:
    //   gen={} (use of X comes after kill of X in incremental computation)
    //   kill={X}
    //
    // Expected: X is NOT live at entry of the block.

    #[test]
    fn test_lv_def_then_use_same_block() {
        let cfg = ControlFlowGraph::from_raw(1, vec![], vec![0]);
        // Simulate: X = const; use(X)  processed in order → kill X, then use X.
        // Since X is already in kill when the use is processed, X is NOT added to gen.
        let t = [transfer(&[], &[X])]; // gen={}, kill={X}
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        assert!(
            !lva.is_live_at_entry(X, 0),
            "X must NOT be live at entry after being def'd first"
        );
        assert_live_in(&lva, 0, &[]);
    }

    // ── test_lv_dead_after_def ────────────────────────────────────────────────
    //
    // BB0 defines both X and Y; BB1 uses only Y.
    // X is dead at every point — it's defined but never used.
    //
    //   BB0: gen={}, kill={X, Y}
    //   BB1: gen={Y}, kill={}
    //   BB2: (exit)
    //
    // Expected:
    //   live_out[0] = {Y}   (Y needed in BB1, X is dead)
    //   live_in[0]  = {}    (neither X nor Y is upward-exposed)

    #[test]
    fn test_lv_dead_after_def() {
        let cfg = linear_cfg();
        let t = [
            transfer(&[], &[X, Y]), // BB0: def X, def Y
            transfer(&[Y], &[]),    // BB1: use Y only
            transfer(&[], &[]),     // BB2: exit
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        assert_live_in(&lva, 0, &[]);
        assert_live_out(&lva, 0, &[Y]); // X is NOT in live_out
        assert!(!lva.is_live_at_exit(X, 0), "X must be dead at exit of BB0");
        assert_live_in(&lva, 1, &[Y]);
        assert_live_out(&lva, 1, &[]);
    }

    // ── test_lv_use_before_def ────────────────────────────────────────────────
    //
    // X is used in BB0 and then redefined in BB0 (use before def in same block).
    // X is upward-exposed.
    //
    //   BB0: gen={X}, kill={X}   (use first, then def)
    //   BB1: (exit)

    #[test]
    fn test_lv_use_before_def() {
        let cfg = ControlFlowGraph::from_raw(2, vec![(0, 1, SuccessorKind::Normal)], vec![1]);
        let t = [
            transfer(&[X], &[X]), // BB0: use X, then def X
            transfer(&[], &[]),   // BB1: exit
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        assert!(
            lva.is_live_at_entry(X, 0),
            "X is upward-exposed (used before def in BB0)"
        );
        assert!(
            !lva.is_live_at_exit(X, 0),
            "X is not live at BB0 exit (killed by def)"
        );
    }

    // ── test_lv_loop_back_edge ────────────────────────────────────────────────
    //
    // A loop where X is defined before the loop and used inside the loop body.
    // X must be live across the back-edge.
    //
    // CFG: 0 → 1 → 2 → 1 (back-edge), 2 → 3
    //
    //   BB0: gen={},  kill={X}   (def X before loop)
    //   BB1: gen={X}, kill={}    (use X in loop header / test)
    //   BB2: gen={},  kill={}    (loop body: no defs, no uses)
    //   BB3: exit
    //
    // Expected:
    //   live_in[1]  = {X}   (X used here)
    //   live_out[1] = {X}   (X live going into BB2, which loops back)
    //   live_in[2]  = {X}   (X must survive the back-edge)
    //   live_out[2] = {X}   (flows into live_in[1] via back-edge)

    #[test]
    fn test_lv_loop_back_edge() {
        let cfg = loop_cfg();
        let t = [
            transfer(&[], &[X]), // BB0: def X
            transfer(&[X], &[]), // BB1: use X (loop header)
            transfer(&[], &[]),  // BB2: loop body (empty)
            transfer(&[], &[]),  // BB3: exit
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        assert_live_in(&lva, 0, &[]);
        assert_live_out(&lva, 0, &[X]); // X flows into loop

        assert_live_in(&lva, 1, &[X]);
        assert_live_out(&lva, 1, &[X]); // X stays live through loop body

        // The back-edge from BB2→BB1 keeps X alive across the iteration.
        assert_live_in(&lva, 2, &[X]);
        assert_live_out(&lva, 2, &[X]);

        assert_live_in(&lva, 3, &[]);
        assert_live_out(&lva, 3, &[]);
    }

    // ── test_lv_loop_variable_defined_inside ──────────────────────────────────
    //
    // X is defined inside the loop body (BB2) and used in the loop header (BB1).
    // X must be live at BB2's exit because BB1 (reachable via the back-edge)
    // uses X on the next iteration.
    //
    // CFG: 0 → 1 → 2 → 1 (back-edge), 2 → 3
    //
    //   BB0: uses={},  defs={}
    //   BB1: uses={X}, defs={}    (use X in condition check)
    //   BB2: uses={},  defs={X}   (def X in loop body)
    //   BB3: exit
    //
    // Fixpoint (one full pass sufficient after seeding):
    //   live_in[BB3]  = {}
    //   live_out[BB2] = live_in[BB1] ∪ live_in[BB3] = {X}  ← back-edge carries X!
    //   live_in[BB2]  = {} ∪ (live_out[BB2] \ {X}) = {}    ← kill prevents upward exposure
    //   live_out[BB1] = live_in[BB2] = {}
    //   live_in[BB1]  = {X} ∪ ({} \ {}) = {X}
    //   (converged)

    #[test]
    fn test_lv_loop_variable_defined_inside() {
        let cfg = loop_cfg();
        let t = [
            transfer(&[], &[]),  // BB0
            transfer(&[X], &[]), // BB1: use X
            transfer(&[], &[X]), // BB2: def X
            transfer(&[], &[]),  // BB3: exit
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        // BB1 uses X → X is live at BB1's entry.
        assert!(lva.is_live_at_entry(X, 1), "X is used in loop header");

        // BB2's exit feeds BB1 (back-edge) and BB3. Since live_in[BB1]={X},
        // live_out[BB2] = {X}. The kill in BB2 only prevents X from being
        // *upward-exposed* within BB2 (live_in[BB2] = {}), not from being
        // live at its exit.
        assert!(
            lva.is_live_at_exit(X, 2),
            "X is live at BB2's exit: BB1 (back-edge successor) uses X"
        );
        assert!(
            !lva.is_live_at_entry(X, 2),
            "BB2 kills X before any use; X is not upward-exposed in BB2"
        );
    }

    // ── test_lv_phi_like_join ─────────────────────────────────────────────────
    //
    // Diamond shape: each branch uses a DIFFERENT variable; both variables
    // must be live at the fork's exit (live_out[0]).
    //
    // CFG: 0 → 1 → 3
    //      0 → 2 → 3
    //
    //   BB0 (fork): gen={},  kill={}
    //   BB1 (left): gen={X}, kill={Y}   (uses X, kills Y)
    //   BB2 (right):gen={Y}, kill={X}   (uses Y, kills X)
    //   BB3 (join): gen={},  kill={}    (exit)
    //
    // Expected:
    //   live_out[0] = {X, Y}   (both needed — one per branch)
    //   live_in[1]  = {X}
    //   live_in[2]  = {Y}
    //   live_in[3]  = {}

    #[test]
    fn test_lv_phi_like_join() {
        let cfg = diamond_cfg();
        let t = [
            transfer(&[], &[]),   // BB0: fork
            transfer(&[X], &[Y]), // BB1: left branch
            transfer(&[Y], &[X]), // BB2: right branch
            transfer(&[], &[]),   // BB3: join / exit
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        // At the fork exit both X (needed by BB1) and Y (needed by BB2) are live.
        assert_live_out(&lva, 0, &[X, Y]);
        assert_live_in(&lva, 1, &[X]);
        assert_live_in(&lva, 2, &[Y]);
        assert_live_in(&lva, 3, &[]);
    }

    // ── test_lv_join_variable_only_needed_on_one_branch ──────────────────────
    //
    // X is used after the join (BB3). One branch (BB1) kills X; the other
    // (BB2) does not. X must be live at entry of BB2 (propagated backward
    // from BB3 through the branch that doesn't kill it).
    //
    // CFG: 0 → 1 → 3
    //      0 → 2 → 3
    //
    //   BB0: gen={},  kill={}
    //   BB1: gen={},  kill={X}   (redefines X, so X not needed from above)
    //   BB2: gen={},  kill={}    (does nothing with X)
    //   BB3: gen={X}, kill={}    (uses X after join)

    #[test]
    fn test_lv_join_variable_only_needed_on_one_branch() {
        let cfg = diamond_cfg();
        let t = [
            transfer(&[], &[]),  // BB0
            transfer(&[], &[X]), // BB1: kills X
            transfer(&[], &[]),  // BB2: no def of X
            transfer(&[X], &[]), // BB3: uses X
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        // live_in[BB3] = {X}
        assert_live_in(&lva, 3, &[X]);

        // live_in[BB1] = gen[1] ∪ (live_out[1] \ kill[1]) = {} ∪ ({X} \ {X}) = {}
        assert_live_in(&lva, 1, &[]);

        // live_in[BB2] = gen[2] ∪ (live_out[2] \ kill[2]) = {} ∪ {X} = {X}
        assert_live_in(&lva, 2, &[X]);

        // live_out[BB0] = live_in[1] ∪ live_in[2] = {X}
        assert_live_out(&lva, 0, &[X]);
        // live_in[BB0] = {} ∪ {X} = {X}  (no gen, no kill in BB0)
        assert_live_in(&lva, 0, &[X]);
    }

    // ── test_lv_multiple_variables ────────────────────────────────────────────
    //
    // Several variables interact across a linear CFG.
    //
    //   BB0: def X, def Y             → gen={}, kill={X,Y}
    //   BB1: use X; def Z             → gen={X}, kill={Z}
    //   BB2: use Y, use Z             → gen={Y,Z}, kill={}
    //   BB3: exit
    //
    // Expected:
    //   live_in[0]  = {}
    //   live_out[0] = {X, Y}
    //   live_in[1]  = {X, Y}   (X used here; Y needed downstream)
    //   live_out[1] = {Y, Z}
    //   live_in[2]  = {Y, Z}
    //   live_out[2] = {}

    #[test]
    fn test_lv_multiple_variables() {
        let cfg = ControlFlowGraph::from_raw(
            4,
            vec![
                (0, 1, SuccessorKind::Normal),
                (1, 2, SuccessorKind::Normal),
                (2, 3, SuccessorKind::Normal),
            ],
            vec![3],
        );
        let t = [
            transfer(&[], &[X, Y]), // BB0
            transfer(&[X], &[Z]),   // BB1: use X; def Z
            transfer(&[Y, Z], &[]), // BB2: use Y, Z
            transfer(&[], &[]),     // BB3: exit
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        assert_live_in(&lva, 0, &[]);
        assert_live_out(&lva, 0, &[X, Y]);
        assert_live_in(&lva, 1, &[X, Y]);
        assert_live_out(&lva, 1, &[Y, Z]);
        assert_live_in(&lva, 2, &[Y, Z]);
        assert_live_out(&lva, 2, &[]);
        assert_live_in(&lva, 3, &[]);
    }

    // ── test_lv_variable_live_only_in_loop ───────────────────────────────
    //
    // X is used in the loop header (BB1) and redefined in the loop body (BB2).
    // Even though X is redefined in BB2, it is still live at BB2's exit
    // because BB1 (the back-edge successor) uses it on the next iteration.
    // X is NOT live after the loop exits (BB3 does not use X).
    //
    // CFG: 0 → 1 → 2 → 1, 2 → 3
    //
    //   BB0: uses={},  defs={X}    (initial def before entering loop)
    //   BB1: uses={X}, defs={}     (use X in loop header)
    //   BB2: uses={},  defs={X}    (redef X for next iteration)
    //   BB3: uses={},  defs={}     (X not used after loop)
    //
    // Fixpoint:
    //   live_in[BB3]  = {}
    //   live_out[BB2] = live_in[BB1] ∪ live_in[BB3] = {X}  ← back-edge!
    //   live_in[BB2]  = {} ∪ ({X} \ {X}) = {}             ← redef kills upward exposure
    //   live_out[BB1] = live_in[BB2] = {}
    //   live_in[BB1]  = {X} ∪ {} = {X}
    //   live_out[BB0] = live_in[BB1] = {X}
    //   live_in[BB0]  = {} ∪ ({X} \ {X}) = {}             ← initial def kills upward exposure

    #[test]
    fn test_lv_variable_live_only_in_loop() {
        let cfg = loop_cfg();
        let t = [
            transfer(&[], &[X]), // BB0: initial def
            transfer(&[X], &[]), // BB1: use X
            transfer(&[], &[X]), // BB2: redef X
            transfer(&[], &[]),  // BB3: exit (X not used)
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        // X is NOT live before the initial definition (BB0 kills X).
        assert_live_in(&lva, 0, &[]);
        // X flows into the loop from BB0.
        assert_live_out(&lva, 0, &[X]);
        // X is live at the loop header's entry.
        assert_live_in(&lva, 1, &[X]);
        // BB2 redefines X for the next iteration, so X IS live at BB2's exit
        // (the back-edge successor BB1 will use it).
        assert!(
            lva.is_live_at_exit(X, 2),
            "X live at BB2 exit: back-edge feeds BB1's use"
        );
        // BB2 kills X before any use, so X is NOT upward-exposed in BB2.
        assert!(
            !lva.is_live_at_entry(X, 2),
            "X not upward-exposed in BB2 (redef kills it)"
        );
        // X is NOT live after the loop exits.
        assert_live_in(&lva, 3, &[]);
        assert_live_out(&lva, 3, &[]);
    }

    // ── test_lv_no_uses_nowhere_live ─────────────────────────────────────────
    //
    // X is defined but never used. It should not appear in any live set.

    #[test]
    fn test_lv_no_uses_nowhere_live() {
        let cfg = linear_cfg();
        let t = [
            transfer(&[], &[X]), // BB0: def X
            transfer(&[], &[]),  // BB1: nothing
            transfer(&[], &[]),  // BB2: exit
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        for bb in 0..3 {
            assert!(
                !lva.is_live_at_entry(X, bb),
                "X must not be live at entry of BB{bb}"
            );
            assert!(
                !lva.is_live_at_exit(X, bb),
                "X must not be live at exit of BB{bb}"
            );
        }
    }

    // ── test_lv_query_api ─────────────────────────────────────────────────────
    //
    // Verify that `is_live_at_entry`, `is_live_at_exit`, `live_at_entry`, and
    // `live_at_exit` all agree with each other.

    #[test]
    fn test_lv_query_api() {
        let cfg = linear_cfg();
        let t = [
            transfer(&[], &[X]), // BB0: def X
            transfer(&[X], &[]), // BB1: use X
            transfer(&[], &[]),  // BB2: exit
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        // Scalar queries must agree with set queries.
        assert_eq!(
            lva.is_live_at_entry(X, 1),
            lva.live_at_entry(1).contains(&X)
        );
        assert_eq!(lva.is_live_at_exit(X, 0), lva.live_at_exit(0).contains(&X));
        assert_eq!(
            lva.is_live_at_entry(X, 0),
            lva.live_at_entry(0).contains(&X)
        );
        assert_eq!(lva.is_live_at_exit(X, 1), lva.live_at_exit(1).contains(&X));

        // Spot-check values.
        assert!(lva.is_live_at_exit(X, 0));
        assert!(lva.is_live_at_entry(X, 1));
        assert!(!lva.is_live_at_entry(X, 0));
        assert!(!lva.is_live_at_exit(X, 1));
    }

    // ── test_lv_storage_dead_kills ────────────────────────────────────────────
    //
    // `StorageDead` is represented as a kill in the transfer function.
    // After StorageDead, the variable should not propagate liveness backward
    // past the kill point.
    //
    // BB0: gen={X}, kill={X}   (use X, then StorageDead X → kill)
    // BB1: (exit)
    //
    // Even though X is used in BB0, it is also killed in BB0 by StorageDead,
    // so X IS upward-exposed (use comes before kill in gen incremental).

    #[test]
    fn test_lv_storage_dead_kills() {
        let cfg = ControlFlowGraph::from_raw(2, vec![(0, 1, SuccessorKind::Normal)], vec![1]);
        // gen={X} because X is used before StorageDead kills it.
        let t = [transfer(&[X], &[X]), transfer(&[], &[])];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        assert!(
            lva.is_live_at_entry(X, 0),
            "X is upward-exposed (used before StorageDead)"
        );
        assert!(
            !lva.is_live_at_exit(X, 0),
            "X is killed in BB0; not live at exit"
        );
    }

    // ── test_lv_return_local ──────────────────────────────────────────────────
    //
    // The return slot (Local 0 = RETURN_LOCAL) is used by the Return terminator.
    // It should be live at entry of the block containing Return.
    //
    // BB0: gen={RETURN_LOCAL}, kill={}   (Return uses _0)

    #[test]
    fn test_lv_return_local() {
        let cfg = ControlFlowGraph::from_raw(1, vec![], vec![0]);
        let t = [transfer(&[RETURN_LOCAL], &[])];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        assert!(
            lva.is_live_at_entry(RETURN_LOCAL, 0),
            "return local must be live at entry of the Return block"
        );
    }

    // ── test_lv_convergence_stress ────────────────────────────────────────────
    //
    // A more complex loop + diamond to stress convergence.
    //
    // CFG:  0 → 1 → 2 → 4
    //             1 → 3 → 4
    //             4 → 1  (back-edge to loop header)
    //             4 → 5  (exit)
    //
    //   BB0: gen={X,Y}, kill={}
    //   BB1: gen={X},   kill={}   (loop header: uses X)
    //   BB2: gen={Y},   kill={Z}  (left arm: uses Y, defs Z)
    //   BB3: gen={Z},   kill={W}  (right arm: uses Z, defs W)
    //   BB4: gen={W},   kill={}   (join + back-edge: uses W)
    //   BB5: gen={},    kill={}   (exit)

    #[test]
    fn test_lv_convergence_stress() {
        let cfg = ControlFlowGraph::from_raw(
            6,
            vec![
                (0, 1, SuccessorKind::Normal),
                (1, 2, SuccessorKind::Normal),
                (1, 3, SuccessorKind::Normal),
                (2, 4, SuccessorKind::Normal),
                (3, 4, SuccessorKind::Normal),
                (4, 1, SuccessorKind::Normal), // back-edge
                (4, 5, SuccessorKind::Normal),
            ],
            vec![5],
        );
        let t = [
            transfer(&[X, Y], &[]), // BB0
            transfer(&[X], &[]),    // BB1
            transfer(&[Y], &[Z]),   // BB2
            transfer(&[Z], &[W]),   // BB3
            transfer(&[W], &[]),    // BB4
            transfer(&[], &[]),     // BB5
        ];
        let lva = LiveVariableAnalysis::from_transfer(&cfg, &t);

        // X is used in BB1 (loop header); Y is used in BB2.
        // Both must be live at BB0's exit.
        assert!(lva.is_live_at_exit(X, 0));
        assert!(lva.is_live_at_exit(Y, 0));

        // X is live at entry of the loop header.
        assert!(lva.is_live_at_entry(X, 1));

        // W is used in BB4 (join); W is not live after BB4's kill.
        assert!(lva.is_live_at_entry(W, 4));

        // Nothing is live after the exit.
        assert_live_in(&lva, 5, &[]);
        assert_live_out(&lva, 5, &[]);
    }
}
