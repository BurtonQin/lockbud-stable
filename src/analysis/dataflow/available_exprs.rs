//! Forward available-expressions analysis over a MIR control-flow graph.
//!
//! # Definitions
//!
//! An **expression** `e` is **available** at a program point `p` if every
//! path from the entry to `p` includes a computation of `e`, and after the
//! last computation on each path, none of `e`'s operand locals are modified.
//!
//! This is a forward **MUST** analysis: intersection at merge points.
//!
//! Used later to detect redundant computations (e.g., repeated atomic loads).
//!
//! # Equations
//!
//! ```text
//! in_[b]  = ⋂ { out_[p]  |  p ∈ predecessors(b) }     (in_[entry] = ∅)
//! out_[b] = gen[b]  ∪  { e ∈ in_[b] | e.read_locals ∩ kill_locals[b] = ∅ }
//! ```
//!
//! where
//! * `gen[b]`        = expressions computed in block `b` that survive to its end.
//! * `kill_locals[b]` = set of locals assigned in block `b`; any incoming
//!                      expression that reads one of these locals is killed.
//!
//! # Test strategy
//!
//! [`AvailableExpressionAnalysis::from_transfer`] accepts pre-built
//! [`AvailableTransfer`] values, allowing unit tests to drive the fixpoint
//! solver without needing a real MIR [`Body`].  Only
//! [`AvailableExpressionAnalysis::new`] requires the compiler.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use rustc_public::mir::{
    BasicBlockIdx, Body, Local, Operand, Place, ProjectionElem, Rvalue, StatementKind,
    TerminatorKind,
};

use crate::analysis::extension::ControlFlowGraph;

// ── Expression ────────────────────────────────────────────────────────────────

/// An expression key used in the available-expressions analysis.
///
/// Equality, hashing, and ordering are based **only** on `repr`, so two
/// `Expression` values with the same `repr` are considered identical
/// regardless of their `read_locals`.  The `read_locals` field is only used
/// for kill computation during the fixpoint.
#[derive(Debug, Clone)]
pub struct Expression {
    /// Opaque key string that uniquely identifies the expression form.
    /// In production this is the `Debug` representation of an [`Rvalue`];
    /// in tests it is an arbitrary label.
    repr: String,
    /// Locals that this expression reads.  If any of these locals is
    /// assigned in a block, the expression is killed in that block.
    pub read_locals: Vec<Local>,
}

impl Expression {
    /// Production: create an `Expression` from an [`Rvalue`].
    ///
    /// The debug representation of the rvalue is used as the equality key;
    /// the operand locals are extracted for kill tracking.
    pub fn from_rvalue(rvalue: &Rvalue) -> Self {
        Self {
            repr: format!("{:?}", rvalue),
            read_locals: locals_in_rvalue(rvalue),
        }
    }

    /// Test-only: create an `Expression` from a label and explicit locals.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// let e = Expression::test("a+b", vec![X, Y]);
    /// ```
    pub fn test(label: &str, read_locals: Vec<Local>) -> Self {
        Self {
            repr: label.to_string(),
            read_locals,
        }
    }
}

// Equality based only on `repr`.
impl PartialEq for Expression {
    fn eq(&self, other: &Self) -> bool {
        self.repr == other.repr
    }
}

impl Eq for Expression {}

impl Hash for Expression {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.repr.hash(state);
    }
}

impl PartialOrd for Expression {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.repr.cmp(&other.repr))
    }
}

impl Ord for Expression {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.repr.cmp(&other.repr)
    }
}

// ── AvailableTransfer ────────────────────────────────────────────────────────

/// Per-block gen/kill summary used by the forward dataflow solver.
///
/// * `defs`   — expressions computed in this block that survive to its end.
/// * `kill_locals` — locals assigned in this block; incoming expressions
///           that read any of these locals are removed.
///
/// `AvailableTransfer` is public so that unit tests can construct it
/// directly without requiring a real MIR body.
#[derive(Debug, Default, Clone)]
pub struct AvailableTransfer {
    /// Expressions generated in this block that survive to its exit (GEN).
    pub defs: BTreeSet<Expression>,
    /// Locals assigned in this block (KILL).
    pub kill_locals: HashSet<Local>,
}

// ── AvailableExpressionAnalysis ──────────────────────────────────────────────

/// Result of the forward available-expressions fixpoint.
///
/// Both `in_` and `out_` are indexed by `BasicBlockIdx`.
pub struct AvailableExpressionAnalysis {
    /// Expressions available at the *entry* of each basic block.
    in_: Vec<BTreeSet<Expression>>,
    /// Expressions available at the *exit* of each basic block.
    out_: Vec<BTreeSet<Expression>>,
}

impl AvailableExpressionAnalysis {
    // ── construction ──────────────────────────────────────────────────────

    /// Compute available expressions from a real MIR `Body`.
    ///
    /// Requires the compiler; call [`Self::from_transfer`] in unit tests.
    pub fn new(cfg: &ControlFlowGraph, body: &Body) -> Self {
        let transfer = compute_transfer(body);
        Self::from_transfer(cfg, &transfer)
    }

    /// Compute available expressions from pre-built per-block transfer functions.
    ///
    /// `transfer[bb]` must correspond to basic block `bb` in `cfg`.
    /// The length of `transfer` must equal the number of nodes in `cfg`.
    ///
    /// This is the entry point for unit tests.
    pub fn from_transfer(cfg: &ControlFlowGraph, transfer: &[AvailableTransfer]) -> Self {
        let n = transfer.len();
        debug_assert_eq!(
            cfg.graph.node_count(),
            n,
            "transfer length must match number of basic blocks in CFG"
        );

        let mut in_: Vec<BTreeSet<Expression>> = vec![BTreeSet::new(); n];
        let mut out_: Vec<BTreeSet<Expression>> = vec![BTreeSet::new(); n];

        // ── forward dataflow fixpoint (intersection at merge points) ─────
        //
        // We iterate blocks in forward index order on each pass.  This is
        // correct regardless of order; only convergence speed varies.
        let mut changed = true;
        while changed {
            changed = false;

            for bb in 0..n {
                // in_[bb] = ⋂ out_[p] for p ∈ predecessors(bb)
                // (empty for the entry block or unreachable blocks)
                let preds = cfg.predecessors(bb);
                let new_in: BTreeSet<Expression> = if preds.is_empty() {
                    BTreeSet::new()
                } else {
                    let mut iter = preds.iter();
                    let first = out_[*iter.next().unwrap()].clone();
                    iter.fold(first, |acc, &p| {
                        acc.intersection(&out_[p]).cloned().collect()
                    })
                };

                // out_[bb] = defs[bb] ∪ { e ∈ new_in | e.read_locals ∩ kill_locals[bb] = ∅ }
                let mut new_out = transfer[bb].defs.clone();
                for e in &new_in {
                    if !e
                        .read_locals
                        .iter()
                        .any(|l| transfer[bb].kill_locals.contains(l))
                    {
                        new_out.insert(e.clone());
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

    /// Returns `true` if `expr` is available at the *entry* of block `bb`.
    ///
    /// This is the production query — it converts the [`Rvalue`] to an
    /// internal key and checks membership.
    pub fn is_available_at(&self, expr: &Rvalue, bb: BasicBlockIdx) -> bool {
        let key_repr = format!("{:?}", expr);
        self.in_[bb].iter().any(|e| e.repr == key_repr)
    }

    /// Returns `true` if the given [`Expression`] is available at the
    /// *entry* of block `bb`.  Useful in tests where [`Expression`] is
    /// built directly via [`Expression::test`].
    pub fn is_expr_available_at(&self, expr: &Expression, bb: BasicBlockIdx) -> bool {
        self.in_[bb].contains(expr)
    }

    /// Returns all expressions available at the *entry* of block `bb`.
    pub fn available_at(&self, bb: BasicBlockIdx) -> &BTreeSet<Expression> {
        &self.in_[bb]
    }

    /// Returns all expressions available at the *exit* of block `bb`.
    pub fn available_at_exit(&self, bb: BasicBlockIdx) -> &BTreeSet<Expression> {
        &self.out_[bb]
    }
}

// ── Transfer function computation from MIR ────────────────────────────────────

/// Compute per-block gen/kill from a real MIR body.
///
/// Processes statements in forward order within each block.  For each
/// assignment `x = rvalue`, we:
/// 1. Record the rvalue as a generated expression (if it survives).
/// 2. Kill the destination local (kills expressions that use `x`).
/// 3. Kill expressions that use locals assigned via projection.
fn compute_transfer(body: &Body) -> Vec<AvailableTransfer> {
    let mut transfers = vec![AvailableTransfer::default(); body.blocks.len()];

    for (bb, block) in body.blocks.iter().enumerate() {
        let t = &mut transfers[bb];

        // Track the latest surviving expression for each Rvalue form.
        // Key: expression repr (the rvalue debug string).
        // When a local used by an expression is killed, the expression is removed.
        // We maintain gen as a map: repr -> Expression, so that re-computation
        // of the same expression overwrites.
        let mut gen_map: HashMap<String, Expression> = HashMap::new();

        // ── statements ────────────────────────────────────────────────────
        for (_si, stmt) in block.statements.iter().enumerate() {
            match &stmt.kind {
                StatementKind::Assign(place, rvalue) => {
                    // 1. The rvalue is a generated expression.
                    let expr = Expression::from_rvalue(rvalue);
                    gen_map.insert(expr.repr.clone(), expr);

                    // 2. The destination is killed.
                    // Direct assignment: kills `place.local`.
                    if place.projection.is_empty() {
                        t.kill_locals.insert(place.local);
                        // Remove any gen'd expression that reads the killed local.
                        gen_map.retain(|_, e| !e.read_locals.contains(&place.local));
                    } else {
                        // Projected assignment (e.g. `x.f = v`): the base local
                        // is read for the projection, so we don't kill it.
                        // But index locals are read.
                    }

                    // 3. If the rvalue reads any locals that were killed earlier
                    //    in this block, the expression was already removed by
                    //    the retain above (since kill_locals already contains them).
                }

                // StorageDead / StorageLive / Nop / etc. — no effect on
                // available expressions.
                _ => {}
            }
        }

        // ── terminator ────────────────────────────────────────────────────
        match &block.terminator.kind {
            TerminatorKind::Call { destination, .. } => {
                // The call's return value is written to `destination`.
                if destination.projection.is_empty() {
                    t.kill_locals.insert(destination.local);
                    gen_map.retain(|_, e| !e.read_locals.contains(&destination.local));
                }
                // We do NOT model call return values as available expressions
                // because they depend on the callee's behavior.
            }

            // Other terminators do not introduce new expressions or kills
            // relevant to available expressions.
            _ => {}
        }

        t.defs = gen_map.into_values().collect();
    }

    transfers
}

// ── Helpers: extract locals from MIR types ────────────────────────────────────

/// Collect all locals referenced by a [`Place`].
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
        Operand::Constant(_) | Operand::RuntimeChecks(_) => vec![],
    }
}

/// Collect all locals referenced on the right-hand side of an [`Rvalue`].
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
// All tests use `AvailableExpressionAnalysis::from_transfer` with hand-built
// `AvailableTransfer` values and `ControlFlowGraph::from_raw`, so they run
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

    /// Locals that expressions read from (A, B, C, …).
    const A: Local = 1;
    const B: Local = 2;
    const C: Local = 3;

    // ── helpers ───────────────────────────────────────────────────────────────

    /// Shorthand: create an `Expression` for testing.
    fn expr(label: &str, read_locals: &[Local]) -> Expression {
        Expression::test(label, read_locals.to_vec())
    }

    /// Shorthand: build an `AvailableTransfer` from explicit defs/kill sets.
    fn transfer(defs: &[Expression], kill_locals: &[Local]) -> AvailableTransfer {
        AvailableTransfer {
            defs: defs.iter().cloned().collect(),
            kill_locals: kill_locals.iter().copied().collect(),
        }
    }

    /// Assert that exactly the given expressions are available at the entry of `bb`.
    fn assert_available(ae: &AvailableExpressionAnalysis, bb: usize, expected: &[Expression]) {
        let got = ae.available_at(bb);
        let want: BTreeSet<Expression> = expected.iter().cloned().collect();
        assert_eq!(
            got, &want,
            "available_at[{bb}]:\n  got  {got:?}\n  want {want:?}",
        );
    }

    /// Assert that exactly the given expressions are available at the exit of `bb`.
    fn assert_available_exit(ae: &AvailableExpressionAnalysis, bb: usize, expected: &[Expression]) {
        let got = ae.available_at_exit(bb);
        let want: BTreeSet<Expression> = expected.iter().cloned().collect();
        assert_eq!(
            got, &want,
            "available_at_exit[{bb}]:\n  got  {got:?}\n  want {want:?}",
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

    // ── test_ae_simple ────────────────────────────────────────────────────────
    //
    // `x = a + b` is available after assignment.
    //
    //   BB0: compute expression E = a+b (reads A, B); kills X
    //   BB1: (empty)
    //   BB2: exit
    //
    // Expected: E available at entry of BB1 and BB2.

    #[test]
    fn test_ae_simple() {
        let cfg = linear_cfg();
        let e = expr("a+b", &[A, B]);
        let t = [
            transfer(&[e.clone()], &[A]), // BB0: compute a+b, kill A (redef)
            transfer(&[], &[]),           // BB1: empty
            transfer(&[], &[]),           // BB2: exit
        ];
        let ae = AvailableExpressionAnalysis::from_transfer(&cfg, &t);

        // BB0: nothing available at entry, E available at exit.
        assert_available(&ae, 0, &[]);
        assert_available_exit(&ae, 0, &[e.clone()]);

        // BB1: E is available at entry and exit (no kill).
        assert_available(&ae, 1, &[e.clone()]);
        assert_available_exit(&ae, 1, &[e.clone()]);

        // BB2: E still available.
        assert_available(&ae, 2, &[e.clone()]);
    }

    // ── test_ae_killed_by_write ───────────────────────────────────────────────
    //
    // Writing `a` kills the expression `a + b`.
    //
    //   BB0: compute E = a+b (reads A, B); kills X
    //   BB1: write to A (kills E)
    //   BB2: exit
    //
    // Expected: E available at entry of BB1, but NOT at entry of BB2.

    #[test]
    fn test_ae_killed_by_write() {
        let cfg = linear_cfg();
        let e = expr("a+b", &[A, B]);
        let t = [
            transfer(&[e.clone()], &[]), // BB0: compute a+b (destination not in read_locals)
            transfer(&[], &[A]),         // BB1: kill A (kills E)
            transfer(&[], &[]),          // BB2: exit
        ];
        let ae = AvailableExpressionAnalysis::from_transfer(&cfg, &t);

        // BB0: E available at exit.
        assert_available_exit(&ae, 0, &[e.clone()]);

        // BB1: E arrives from BB0 (available at entry),
        // but is killed within BB1 (A ∈ kill_locals intersects E.read_locals).
        assert_available(&ae, 1, &[e.clone()]);
        assert_available_exit(&ae, 1, &[]);

        // BB2: E does NOT reach (nothing survives BB1 exit).
        assert_available(&ae, 2, &[]);
    }

    // ── test_ae_branch_intersect ──────────────────────────────────────────────
    //
    // An expression is available after the join ONLY if it is available on
    // BOTH branches (MUST analysis = intersection).
    //
    // CFG: 0 → 1 → 3
    //      0 → 2 → 3
    //
    //   BB0: empty
    //   BB1: compute E = a+b (reads A, B)
    //   BB2: empty (does NOT compute E)
    //   BB3: join / exit
    //
    // Expected: E is NOT available at entry of BB3 (intersection fails).

    #[test]
    fn test_ae_branch_intersect() {
        let cfg = diamond_cfg();
        let e = expr("a+b", &[A, B]);
        let t = [
            transfer(&[], &[]),          // BB0: empty
            transfer(&[e.clone()], &[]), // BB1: compute E
            transfer(&[], &[]),          // BB2: no E
            transfer(&[], &[]),          // BB3: exit
        ];
        let ae = AvailableExpressionAnalysis::from_transfer(&cfg, &t);

        // BB1 exit has E.
        assert_available_exit(&ae, 1, &[e.clone()]);

        // BB2 exit does NOT have E.
        assert_available_exit(&ae, 2, &[]);

        // BB3: intersection of {E} and {} = {} — E NOT available.
        assert_available(&ae, 3, &[]);
    }

    // ── test_ae_both_branches_have_expr ───────────────────────────────────────
    //
    // Both branches compute the SAME expression — it IS available after join.
    //
    // CFG: 0 → 1 → 3
    //      0 → 2 → 3
    //
    //   BB0: empty
    //   BB1: compute E1 = a+b
    //   BB2: compute E2 = a+b  (same repr, same read_locals)
    //   BB3: join / exit

    #[test]
    fn test_ae_both_branches_have_expr() {
        let cfg = diamond_cfg();
        let e1 = expr("a+b", &[A, B]);
        let e2 = expr("a+b", &[A, B]); // same repr → same Expression key
        let t = [
            transfer(&[], &[]),           // BB0
            transfer(&[e1.clone()], &[]), // BB1: compute a+b
            transfer(&[e2.clone()], &[]), // BB2: compute a+b (same key)
            transfer(&[], &[]),           // BB3: join
        ];
        let ae = AvailableExpressionAnalysis::from_transfer(&cfg, &t);

        // Both branches have the expression at exit.
        assert_available_exit(&ae, 1, &[e1.clone()]);
        assert_available_exit(&ae, 2, &[e2.clone()]);

        // BB3: intersection contains E (both branches have it).
        assert_available(&ae, 3, &[e1.clone()]);
    }

    // ── test_ae_loop_kill ─────────────────────────────────────────────────────
    //
    // Expression computed before a loop is killed inside the loop body.
    //
    // CFG: 0 → 1 → 2 → 1  (back-edge)
    //             2 → 3
    //
    //   BB0: compute E = a+b
    //   BB1: (empty — loop header)
    //   BB2: kill A (kills E)
    //   BB3: exit
    //
    // Expected: E available at entry of loop (BB1) on first iteration,
    // but killed by BB2 so NOT available after the loop (BB3).

    #[test]
    fn test_ae_loop_kill() {
        let cfg = loop_cfg();
        let e = expr("a+b", &[A, B]);
        let t = [
            transfer(&[e.clone()], &[]), // BB0: compute E
            transfer(&[], &[]),          // BB1: loop header (empty)
            transfer(&[], &[A]),         // BB2: kill A (kills E)
            transfer(&[], &[]),          // BB3: exit
        ];
        let ae = AvailableExpressionAnalysis::from_transfer(&cfg, &t);

        // BB0 exit has E.
        assert_available_exit(&ae, 0, &[e.clone()]);

        // BB1: on first iteration (in_[1] = out_[0] = {E}), E is available.
        // But after fixpoint, in_[1] = out_[1] ∩ out_[2] = out_[1] ∩ {} = {}.
        // So E is NOT available at BB1 entry.
        assert_available(&ae, 1, &[]);

        // BB3: E not available (killed in loop).
        assert_available(&ae, 3, &[]);
    }

    // ── test_ae_is_expr_available_at ──────────────────────────────────────────
    //
    // The `is_expr_available_at` query agrees with the set query.

    #[test]
    fn test_ae_is_expr_available_at() {
        let cfg = linear_cfg();
        let e = expr("a+b", &[A, B]);
        let f = expr("x*y", &[C, A]);
        let t = [
            transfer(&[e.clone()], &[]), // BB0: compute a+b
            transfer(&[f.clone()], &[]), // BB1: compute x*y
            transfer(&[], &[]),          // BB2: exit
        ];
        let ae = AvailableExpressionAnalysis::from_transfer(&cfg, &t);

        // BB1 entry: a+b available (from BB0), x*y NOT available.
        assert!(ae.is_expr_available_at(&e, 1));
        assert!(!ae.is_expr_available_at(&f, 1));

        // BB2 entry: both available (from BB0 and BB1).
        assert!(ae.is_expr_available_at(&e, 2));
        assert!(ae.is_expr_available_at(&f, 2));
    }

    // ── test_ae_different_expr_same_locals ────────────────────────────────────
    //
    // Two different expressions that read the same locals are tracked
    // independently; killing one local kills both.

    #[test]
    fn test_ae_different_expr_same_locals() {
        let cfg = linear_cfg();
        let e1 = expr("a+b", &[A, B]);
        let e2 = expr("a*b", &[A, B]); // different repr, same read_locals
        let t = [
            transfer(&[e1.clone(), e2.clone()], &[]), // BB0: both computed
            transfer(&[], &[A]),                      // BB1: kill A
            transfer(&[], &[]),                       // BB2: exit
        ];
        let ae = AvailableExpressionAnalysis::from_transfer(&cfg, &t);

        // Both available at BB0 exit.
        assert_available_exit(&ae, 0, &[e1.clone(), e2.clone()]);

        // BB1: both arrive from BB0, but both are killed (both read A).
        assert_available(&ae, 1, &[e1.clone(), e2.clone()]);
        assert_available_exit(&ae, 1, &[]);

        // BB2: neither available.
        assert_available(&ae, 2, &[]);
    }
}
