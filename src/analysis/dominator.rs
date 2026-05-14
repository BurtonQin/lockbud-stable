use petgraph::algo::dominators::Dominators;
use petgraph::algo::dominators::simple_fast;
use petgraph::prelude::NodeIndex;
use petgraph::visit::Reversed;

use crate::analysis::extension::{ControlFlowGraph, SuccessorKind};
use rustc_public::mir::BasicBlockIdx;

// ── DominatorAnalysis ─────────────────────────────────────────────────────────

/// Forward dominator tree built from a `ControlFlowGraph`.
///
/// A node A *dominates* node B iff every path from the entry to B passes
/// through A.
pub struct DominatorAnalysis {
    dominators: Dominators<NodeIndex>,
}

impl DominatorAnalysis {
    #[inline]
    fn bb_node(bb: BasicBlockIdx) -> NodeIndex {
        NodeIndex::new(bb)
    }

    #[inline]
    fn node_bb(node: NodeIndex) -> BasicBlockIdx {
        node.index()
    }

    pub fn new(cfg: &ControlFlowGraph) -> Self {
        let dominators = simple_fast(&cfg.graph, Self::bb_node(cfg.entry));
        Self { dominators }
    }

    /// Immediate dominator of `bb`, or `None` for the entry node.
    pub fn immediate_dominator(&self, bb: BasicBlockIdx) -> Option<BasicBlockIdx> {
        self.dominators
            .immediate_dominator(Self::bb_node(bb))
            .map(Self::node_bb)
    }

    /// All dominators of `bb`, including `bb` itself.
    /// Returns `None` if `bb` is unreachable from the entry.
    pub fn dominators_of(&self, bb: BasicBlockIdx) -> Option<Vec<BasicBlockIdx>> {
        self.dominators
            .dominators(Self::bb_node(bb))
            .map(|iter| iter.map(Self::node_bb).collect())
    }

    /// Strict dominators of `bb` (all dominators except `bb` itself).
    /// Returns `None` if `bb` is unreachable from the entry.
    pub fn strict_dominators_of(&self, bb: BasicBlockIdx) -> Option<Vec<BasicBlockIdx>> {
        self.dominators
            .strict_dominators(Self::bb_node(bb))
            .map(|iter| iter.map(Self::node_bb).collect())
    }

    /// Returns `true` if `a` dominates `b`.
    pub fn dominates(&self, a: BasicBlockIdx, b: BasicBlockIdx) -> bool {
        self.dominators_of(b).is_some_and(|doms| doms.contains(&a))
    }

    /// Returns `true` if `a` strictly dominates `b` (dominates and `a != b`).
    pub fn strictly_dominates(&self, a: BasicBlockIdx, b: BasicBlockIdx) -> bool {
        a != b && self.dominates(a, b)
    }
}

// ── PostDominatorAnalysis ─────────────────────────────────────────────────────

/// Reverse/post dominator tree built from a `ControlFlowGraph`.
///
/// A node A *post-dominates* node B iff every path from B to *any* exit passes
/// through A.  Implemented by adding a synthetic super-exit connected from all
/// real exits and running forward dominance on the reversed graph.
pub struct PostDominatorAnalysis {
    post_dominators: Dominators<NodeIndex>,
    synthetic_exit: NodeIndex,
}

impl PostDominatorAnalysis {
    #[inline]
    fn bb_node(bb: BasicBlockIdx) -> NodeIndex {
        NodeIndex::new(bb)
    }

    #[inline]
    fn node_bb(node: NodeIndex) -> BasicBlockIdx {
        node.index()
    }

    pub fn new(cfg: &ControlFlowGraph) -> Self {
        let mut graph = cfg.graph.clone();

        let synthetic_exit = graph.add_node(usize::MAX);

        for &exit_bb in &cfg.exits {
            graph.add_edge(
                Self::bb_node(exit_bb),
                synthetic_exit,
                SuccessorKind::Normal,
            );
        }

        let post_dominators = simple_fast(Reversed(&graph), synthetic_exit);

        Self {
            post_dominators,
            synthetic_exit,
        }
    }

    /// Immediate post-dominator of `bb`.
    /// Returns `None` when `bb`'s immediate post-dominator is the synthetic
    /// super-exit (i.e. `bb` directly precedes the exit) or when `bb` is
    /// unreachable.
    pub fn immediate_post_dominator(&self, bb: BasicBlockIdx) -> Option<BasicBlockIdx> {
        let ipdom = self
            .post_dominators
            .immediate_dominator(Self::bb_node(bb))?;

        if ipdom == self.synthetic_exit {
            None
        } else {
            Some(Self::node_bb(ipdom))
        }
    }

    /// All post-dominators of `bb`, including `bb` itself (synthetic exit
    /// node filtered out).
    /// Returns `None` if `bb` is unreachable from the entry.
    pub fn post_dominators_of(&self, bb: BasicBlockIdx) -> Option<Vec<BasicBlockIdx>> {
        self.post_dominators
            .dominators(Self::bb_node(bb))
            .map(|iter| {
                iter.filter(|&node| node != self.synthetic_exit)
                    .map(Self::node_bb)
                    .collect()
            })
    }

    /// Strict post-dominators of `bb` (all post-dominators except `bb`
    /// itself; synthetic exit filtered out).
    pub fn strict_post_dominators_of(&self, bb: BasicBlockIdx) -> Option<Vec<BasicBlockIdx>> {
        self.post_dominators
            .strict_dominators(Self::bb_node(bb))
            .map(|iter| {
                iter.filter(|&node| node != self.synthetic_exit)
                    .map(Self::node_bb)
                    .collect()
            })
    }

    /// Returns `true` if `a` post-dominates `b`.
    pub fn post_dominates(&self, a: BasicBlockIdx, b: BasicBlockIdx) -> bool {
        self.post_dominators_of(b)
            .is_some_and(|pdoms| pdoms.contains(&a))
    }

    /// Returns `true` if `a` strictly post-dominates `b`.
    pub fn strictly_post_dominates(&self, a: BasicBlockIdx, b: BasicBlockIdx) -> bool {
        a != b && self.post_dominates(a, b)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Unit tests
// ─────────────────────────────────────────────────────────────────────────────
//
// All tests use `ControlFlowGraph::from_raw` so they run under plain
// `cargo test` without a real MIR body or the rustc driver.
//
// Graph shapes used across the tests:
//
//   LINEAR   : 0 → 1 → 2
//
//   DIAMOND  : 0 → 1 → 3
//              0 → 2 → 3
//
//   LOOP     : 0 → 1 → 2 → 1   (back-edge 2→1)
//                       2 → 3
//
//   TWO_EXIT : 0 → 1
//              0 → 2
//              (both 1 and 2 are exits)
//
//   TRIANGLE : 0 → 1 → 2
//              0 → 2
//
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::extension::{ControlFlowGraph, SuccessorKind};

    // ── helpers ──────────────────────────────────────────────────────────────

    /// Build graph: 0 → 1 → 2
    fn linear_cfg() -> ControlFlowGraph {
        ControlFlowGraph::from_raw(
            3,
            vec![(0, 1, SuccessorKind::Normal), (1, 2, SuccessorKind::Normal)],
            vec![2],
        )
    }

    /// Build graph: 0 → 1 → 3, 0 → 2 → 3  (diamond)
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

    /// Build graph: 0 → 1 → 2 → 1 (back-edge), 2 → 3
    fn loop_cfg() -> ControlFlowGraph {
        ControlFlowGraph::from_raw(
            4,
            vec![
                (0, 1, SuccessorKind::Normal),
                (1, 2, SuccessorKind::Normal),
                (2, 1, SuccessorKind::Normal), // back-edge
                (2, 3, SuccessorKind::Normal),
            ],
            vec![3],
        )
    }

    /// Build graph: 0 → 1, 0 → 2  (two exits, no further edges)
    fn two_exit_cfg() -> ControlFlowGraph {
        ControlFlowGraph::from_raw(
            3,
            vec![(0, 1, SuccessorKind::Normal), (0, 2, SuccessorKind::Normal)],
            vec![1, 2],
        )
    }

    /// Build graph: 0 → 1 → 2, 0 → 2  (triangle / shortcut)
    fn triangle_cfg() -> ControlFlowGraph {
        ControlFlowGraph::from_raw(
            3,
            vec![
                (0, 1, SuccessorKind::Normal),
                (1, 2, SuccessorKind::Normal),
                (0, 2, SuccessorKind::Normal),
            ],
            vec![2],
        )
    }

    // ── DominatorAnalysis tests ───────────────────────────────────────────────

    #[test]
    fn test_dom_entry_dominates_all() {
        let cfg = diamond_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        for node in 0..4 {
            assert!(dom.dominates(0, node), "entry should dominate node {node}");
        }
    }

    #[test]
    fn test_dom_linear_chain() {
        let cfg = linear_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert!(dom.dominates(0, 0));
        assert!(dom.dominates(0, 1));
        assert!(dom.dominates(0, 2));
        assert!(dom.dominates(1, 2));
        assert!(!dom.dominates(2, 1));
        assert!(!dom.dominates(2, 0));
    }

    #[test]
    fn test_dom_diamond_branch_nodes_do_not_dominate_join() {
        let cfg = diamond_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert!(!dom.dominates(1, 3), "1 should NOT dominate 3");
        assert!(!dom.dominates(2, 3), "2 should NOT dominate 3");
        assert!(dom.dominates(0, 3));
    }

    #[test]
    fn test_dom_immediate_dominator() {
        let cfg = linear_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert_eq!(dom.immediate_dominator(1), Some(0));
        assert_eq!(dom.immediate_dominator(2), Some(1));
        assert_eq!(dom.immediate_dominator(0), None);
    }

    #[test]
    fn test_dom_immediate_dominator_diamond() {
        let cfg = diamond_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert_eq!(dom.immediate_dominator(1), Some(0));
        assert_eq!(dom.immediate_dominator(2), Some(0));
        assert_eq!(dom.immediate_dominator(3), Some(0));
    }

    #[test]
    fn test_dom_strictly_dominates_not_reflexive() {
        let cfg = linear_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert!(!dom.strictly_dominates(0, 0));
        assert!(!dom.strictly_dominates(1, 1));
        assert!(!dom.strictly_dominates(2, 2));
    }

    #[test]
    fn test_dom_strict_dominators_of_entry() {
        let cfg = linear_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        let sdoms = dom.strict_dominators_of(0).unwrap_or_default();
        assert!(sdoms.is_empty(), "entry has no strict dominators");
    }

    #[test]
    fn test_dom_dominators_of_includes_self() {
        let cfg = linear_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        let mut doms = dom.dominators_of(1).unwrap();
        doms.sort();
        assert!(doms.contains(&1), "node should dominate itself");
        assert!(doms.contains(&0));
    }

    #[test]
    fn test_dom_loop_header() {
        let cfg = loop_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert!(dom.dominates(0, 2));
        assert!(dom.dominates(1, 2));
        assert!(!dom.dominates(2, 1));
    }

    #[test]
    fn test_dom_triangle_shortcut() {
        let cfg = triangle_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert!(dom.dominates(0, 2));
        assert!(!dom.dominates(1, 2));
    }

    // ── PostDominatorAnalysis tests ───────────────────────────────────────────

    #[test]
    fn test_pdom_exit_post_dominates_all() {
        let cfg = linear_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        for node in 0..3 {
            assert!(
                pdom.post_dominates(2, node),
                "exit should post-dominate node {node}"
            );
        }
    }

    #[test]
    fn test_pdom_linear_chain() {
        let cfg = linear_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        assert!(pdom.post_dominates(2, 0));
        assert!(pdom.post_dominates(2, 1));
        assert!(pdom.post_dominates(1, 0));
        assert!(!pdom.post_dominates(0, 1));
        assert!(!pdom.post_dominates(0, 2));
        assert!(!pdom.post_dominates(1, 2));
    }

    #[test]
    fn test_pdom_diamond_join_post_dominates_all() {
        let cfg = diamond_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        for node in 0..3 {
            assert!(
                pdom.post_dominates(3, node),
                "join should post-dominate node {node}"
            );
        }
    }

    #[test]
    fn test_pdom_diamond_branch_nodes_do_not_post_dominate_entry() {
        let cfg = diamond_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        assert!(!pdom.post_dominates(1, 0), "1 should NOT post-dominate 0");
        assert!(!pdom.post_dominates(2, 0), "2 should NOT post-dominate 0");
    }

    #[test]
    fn test_pdom_strictly_post_dominates_not_reflexive() {
        let cfg = linear_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        assert!(!pdom.strictly_post_dominates(0, 0));
        assert!(!pdom.strictly_post_dominates(1, 1));
        assert!(!pdom.strictly_post_dominates(2, 2));
    }

    #[test]
    fn test_pdom_immediate_post_dominator_linear() {
        let cfg = linear_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        assert_eq!(pdom.immediate_post_dominator(0), Some(1));
        assert_eq!(pdom.immediate_post_dominator(1), Some(2));
        assert_eq!(pdom.immediate_post_dominator(2), None);
    }

    #[test]
    fn test_pdom_immediate_post_dominator_diamond() {
        let cfg = diamond_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        assert_eq!(pdom.immediate_post_dominator(0), Some(3));
        assert_eq!(pdom.immediate_post_dominator(1), Some(3));
        assert_eq!(pdom.immediate_post_dominator(2), Some(3));
    }

    #[test]
    fn test_pdom_multi_exit_entry_has_no_single_post_dominator() {
        let cfg = two_exit_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        assert!(!pdom.post_dominates(1, 0));
        assert!(!pdom.post_dominates(2, 0));
        assert_eq!(pdom.immediate_post_dominator(0), None);
    }

    #[test]
    fn test_pdom_loop_exit_post_dominates_back_edge_source() {
        let cfg = loop_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        for node in 0..4 {
            assert!(
                pdom.post_dominates(3, node),
                "exit block 3 should post-dominate node {node}"
            );
        }
    }

    #[test]
    fn test_pdom_post_dominators_of_includes_self() {
        let cfg = linear_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        let pdoms = pdom.post_dominators_of(1).unwrap();
        assert!(pdoms.contains(&1), "node should post-dominate itself");
    }

    #[test]
    fn test_pdom_strict_post_dominators_of_exit_is_empty() {
        let cfg = linear_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        let spdoms = pdom.strict_post_dominators_of(2).unwrap_or_default();
        assert!(spdoms.is_empty());
    }
}
