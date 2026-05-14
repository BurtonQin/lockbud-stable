use petgraph::algo::dominators::simple_fast;
use petgraph::prelude::NodeIndex;
use petgraph::visit::Reversed;
use petgraph::{algo::dominators::Dominators, graph::DiGraph};
use rustc_public::mir::{BasicBlockIdx, Body, UnwindAction};

// ── MirLocation ──────────────────────────────────────────────────────────────

/// Identifies a single instruction inside a MIR body.
///
/// `inst_id = None`  → the block's terminator.
/// `inst_id = Some(i)` → the i-th statement of the block.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MirLocation {
    pub block_id: usize,
    pub inst_id: Option<usize>,
}

impl MirLocation {
    pub fn from_statement(block_id: usize, inst_id: usize) -> Self {
        Self {
            block_id,
            inst_id: Some(inst_id),
        }
    }

    pub fn from_terminator(block_id: usize) -> Self {
        Self {
            block_id,
            inst_id: None,
        }
    }
}

// ── SuccessorKind ─────────────────────────────────────────────────────────────

/// Distinguishes normal control flow edges from unwind (cleanup) edges.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SuccessorKind {
    Normal,
    Unwind,
}

// ── ControlFlowGraph ──────────────────────────────────────────────────────────

/// A petgraph-backed CFG derived from a MIR `Body`.
///
/// Invariant: node index `i` always carries the value `i` as its weight, so
/// `NodeIndex::new(bb)` is always the node for basic-block `bb`.
pub struct ControlFlowGraph {
    pub graph: DiGraph<BasicBlockIdx, SuccessorKind>,
    pub entry: BasicBlockIdx,
    pub exits: Vec<BasicBlockIdx>,
}

impl ControlFlowGraph {
    // ── construction from a real MIR body ─────────────────────────────────

    /// Build a CFG from a MIR `Body`.
    pub fn new(body: &Body) -> Self {
        let mut graph: DiGraph<BasicBlockIdx, SuccessorKind> = DiGraph::new();
        let mut exits = vec![];

        // Add nodes: block idx == node index (invariant).
        for block_id in 0..body.blocks.len() {
            let idx = graph.add_node(block_id);
            debug_assert_eq!(idx, NodeIndex::new(block_id));
        }

        for (block_id, block) in body.blocks.iter().enumerate() {
            let term = &block.terminator;

            // Identify the unwind cleanup target (if any).
            let unwind_bb = match &term.kind.unwind() {
                Some(UnwindAction::Cleanup(bb)) => Some(*bb),
                _ => None,
            };

            // Blocks with no successors are exit points.
            if term.successors().is_empty() {
                exits.push(block_id);
            }

            // Add edges, distinguishing unwind vs. normal.
            for &successor in term.successors().iter() {
                let kind = if unwind_bb == Some(successor) {
                    SuccessorKind::Unwind
                } else {
                    SuccessorKind::Normal
                };
                graph.add_edge(NodeIndex::new(block_id), NodeIndex::new(successor), kind);
            }
        }

        Self {
            graph,
            entry: 0,
            exits,
        }
    }

    // ── construction from raw topology (used by unit tests) ───────────────

    /// Build a `ControlFlowGraph` directly from an edge list.
    ///
    /// `num_blocks` nodes are created (indices 0 … num_blocks-1).
    /// `edges` is a list of `(from, to, kind)` triples.
    /// `exits` must be supplied explicitly (blocks with no outgoing edges).
    ///
    /// This constructor exists so that unit tests can exercise
    /// `DominatorAnalysis` and `PostDominatorAnalysis` without needing a
    /// real MIR `Body`.
    pub fn from_raw(
        num_blocks: usize,
        edges: Vec<(usize, usize, SuccessorKind)>,
        exits: Vec<usize>,
    ) -> Self {
        let mut graph: DiGraph<BasicBlockIdx, SuccessorKind> = DiGraph::new();

        for block_id in 0..num_blocks {
            let idx = graph.add_node(block_id);
            debug_assert_eq!(idx, NodeIndex::new(block_id));
        }

        for (from, to, kind) in edges {
            graph.add_edge(NodeIndex::new(from), NodeIndex::new(to), kind);
        }

        Self {
            graph,
            entry: 0,
            exits,
        }
    }

    // ── helpers ───────────────────────────────────────────────────────────

    /// Dump the CFG as a plain text edge-list to `writer`.
    pub fn dump(&self, writer: &mut impl std::io::Write) -> std::io::Result<()> {
        for (node_id, _) in self.graph.node_indices().enumerate() {
            writeln!(writer, "{}", node_id)?;
        }
        for edge in self.graph.edge_indices() {
            let (source, target) = self.graph.edge_endpoints(edge).unwrap();
            writeln!(writer, "{} -> {}", source.index(), target.index())?;
        }
        Ok(())
    }

    /// Return the set of basic-block indices that are successors of `bb`.
    pub fn successors(&self, bb: BasicBlockIdx) -> Vec<BasicBlockIdx> {
        self.graph
            .neighbors(NodeIndex::new(bb))
            .map(|n| n.index())
            .collect()
    }

    /// Return the set of basic-block indices that are predecessors of `bb`.
    pub fn predecessors(&self, bb: BasicBlockIdx) -> Vec<BasicBlockIdx> {
        self.graph
            .neighbors_directed(NodeIndex::new(bb), petgraph::Direction::Incoming)
            .map(|n| n.index())
            .collect()
    }
}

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

        // Synthetic super-exit: all real exits feed into it.
        // Running dominance on Reversed(&graph) from synthetic_exit gives
        // post-dominators of the original graph.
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
//   UNWIND   : 0 → 1  (Normal)
//              0 → 2  (Unwind)
//              (both 1 and 2 are exits)
//
//   TRIANGLE : 0 → 1 → 2
//              0 → 2
//
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Build graph: 0 -Normal→ 1, 0 -Unwind→ 2  (two exits, mixed kinds)
    fn unwind_cfg() -> ControlFlowGraph {
        ControlFlowGraph::from_raw(
            3,
            vec![(0, 1, SuccessorKind::Normal), (0, 2, SuccessorKind::Unwind)],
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

    // ── ControlFlowGraph tests ────────────────────────────────────────────────

    #[test]
    fn test_cfg_linear_exits() {
        // A three-block linear chain: only block 2 is an exit.
        let cfg = linear_cfg();
        assert_eq!(cfg.exits, vec![2]);
        assert_eq!(cfg.entry, 0);
    }

    #[test]
    fn test_cfg_linear_edges() {
        let cfg = linear_cfg();
        // 0 → 1, 1 → 2
        let mut succ0 = cfg.successors(0);
        succ0.sort();
        assert_eq!(succ0, vec![1]);

        let mut succ1 = cfg.successors(1);
        succ1.sort();
        assert_eq!(succ1, vec![2]);

        assert!(cfg.successors(2).is_empty());
    }

    #[test]
    fn test_cfg_diamond_exits() {
        // Diamond: only block 3 (the join) is an exit.
        let cfg = diamond_cfg();
        assert_eq!(cfg.exits, vec![3]);
    }

    #[test]
    fn test_cfg_diamond_edges() {
        let cfg = diamond_cfg();
        let mut succ0 = cfg.successors(0);
        succ0.sort();
        assert_eq!(succ0, vec![1, 2]);

        let mut succ1 = cfg.successors(1);
        succ1.sort();
        assert_eq!(succ1, vec![3]);

        let mut succ2 = cfg.successors(2);
        succ2.sort();
        assert_eq!(succ2, vec![3]);
    }

    #[test]
    fn test_cfg_loop_exits() {
        // Loop: back-edge 2→1 does not make 1 an exit; only block 3 exits.
        let cfg = loop_cfg();
        assert_eq!(cfg.exits, vec![3]);
    }

    #[test]
    fn test_cfg_loop_back_edge_present() {
        let cfg = loop_cfg();
        // Block 2 reaches both 1 (back-edge) and 3 (exit).
        let mut succ2 = cfg.successors(2);
        succ2.sort();
        assert_eq!(succ2, vec![1, 3]);
    }

    #[test]
    fn test_cfg_multiple_exits() {
        // Two-exit graph: both 1 and 2 are exits.
        let cfg = two_exit_cfg();
        let mut exits = cfg.exits.clone();
        exits.sort();
        assert_eq!(exits, vec![1, 2]);
    }

    #[test]
    fn test_cfg_unwind_edge_kind() {
        // The unwind successor is labelled Unwind, the other Normal.
        let cfg = unwind_cfg();

        // Collect edge kinds out of node 0.
        let mut kinds: Vec<SuccessorKind> = cfg
            .graph
            .edges(NodeIndex::new(0))
            .map(|e| e.weight().clone())
            .collect();
        kinds.sort_by_key(|k| match k {
            SuccessorKind::Normal => 0,
            SuccessorKind::Unwind => 1,
        });
        assert_eq!(kinds, vec![SuccessorKind::Normal, SuccessorKind::Unwind]);
    }

    #[test]
    fn test_cfg_predecessors() {
        let cfg = diamond_cfg();
        // Both 1 and 2 have 0 as their only predecessor.
        assert_eq!(cfg.predecessors(1), vec![0]);
        assert_eq!(cfg.predecessors(2), vec![0]);
        // Block 3 has predecessors 1 and 2.
        let mut pred3 = cfg.predecessors(3);
        pred3.sort();
        assert_eq!(pred3, vec![1, 2]);
        // Entry has no predecessors.
        assert!(cfg.predecessors(0).is_empty());
    }

    #[test]
    fn test_cfg_node_count() {
        assert_eq!(linear_cfg().graph.node_count(), 3);
        assert_eq!(diamond_cfg().graph.node_count(), 4);
        assert_eq!(loop_cfg().graph.node_count(), 4);
    }

    #[test]
    fn test_cfg_edge_count() {
        assert_eq!(linear_cfg().graph.edge_count(), 2);
        assert_eq!(diamond_cfg().graph.edge_count(), 4);
        // loop: 0→1, 1→2, 2→1 (back-edge), 2→3 = 4
        assert_eq!(loop_cfg().graph.edge_count(), 4);
    }

    // ── DominatorAnalysis tests ───────────────────────────────────────────────

    #[test]
    fn test_dom_entry_dominates_all() {
        // The entry node (0) must dominate every reachable node.
        let cfg = diamond_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        for node in 0..4 {
            assert!(dom.dominates(0, node), "entry should dominate node {node}");
        }
    }

    #[test]
    fn test_dom_linear_chain() {
        // 0 → 1 → 2: each node dominates all later ones.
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
        // In a diamond 0→1→3, 0→2→3:
        // neither 1 nor 2 dominates 3 (both paths must pass through a node
        // for it to dominate).
        let cfg = diamond_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert!(!dom.dominates(1, 3), "1 should NOT dominate 3");
        assert!(!dom.dominates(2, 3), "2 should NOT dominate 3");
        // But 0 does dominate 3 (it's the only entry path).
        assert!(dom.dominates(0, 3));
    }

    #[test]
    fn test_dom_immediate_dominator() {
        // Linear: idom(1)=0, idom(2)=1.
        let cfg = linear_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert_eq!(dom.immediate_dominator(1), Some(0));
        assert_eq!(dom.immediate_dominator(2), Some(1));
        // Entry node has no idom.
        assert_eq!(dom.immediate_dominator(0), None);
    }

    #[test]
    fn test_dom_immediate_dominator_diamond() {
        // In diamond: idom(1)=0, idom(2)=0, idom(3)=0.
        let cfg = diamond_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert_eq!(dom.immediate_dominator(1), Some(0));
        assert_eq!(dom.immediate_dominator(2), Some(0));
        assert_eq!(dom.immediate_dominator(3), Some(0));
    }

    #[test]
    fn test_dom_strictly_dominates_not_reflexive() {
        // A node does not strictly dominate itself.
        let cfg = linear_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert!(!dom.strictly_dominates(0, 0));
        assert!(!dom.strictly_dominates(1, 1));
        assert!(!dom.strictly_dominates(2, 2));
    }

    #[test]
    fn test_dom_strict_dominators_of_entry() {
        // Entry node has no strict dominators.
        let cfg = linear_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        // strict_dominators_of returns None for unreachable nodes but for
        // entry it returns Some with an empty iterator.
        let sdoms = dom.strict_dominators_of(0).unwrap_or_default();
        assert!(sdoms.is_empty(), "entry has no strict dominators");
    }

    #[test]
    fn test_dom_dominators_of_includes_self() {
        let cfg = linear_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        // dominators_of(1) = [0, 1]
        let mut doms = dom.dominators_of(1).unwrap();
        doms.sort();
        assert!(doms.contains(&1), "node should dominate itself");
        assert!(doms.contains(&0));
    }

    #[test]
    fn test_dom_loop_header() {
        // Loop: 0 → 1 → 2 → 1 (back-edge), 2 → 3.
        // Both 0 and 1 dominate 2 (every path to 2 goes 0→1→2 or 0→1→…→2).
        let cfg = loop_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert!(dom.dominates(0, 2));
        assert!(dom.dominates(1, 2));
        // 2 does NOT dominate 1 (even though there is a 2→1 edge, the path
        // 0→1 reaches 1 without passing through 2).
        assert!(!dom.dominates(2, 1));
    }

    #[test]
    fn test_dom_triangle_shortcut() {
        // Triangle: 0 → 1 → 2, 0 → 2.
        // 1 does NOT dominate 2 (can reach 2 directly from 0).
        let cfg = triangle_cfg();
        let dom = DominatorAnalysis::new(&cfg);

        assert!(dom.dominates(0, 2));
        assert!(!dom.dominates(1, 2));
    }

    // ── PostDominatorAnalysis tests ───────────────────────────────────────────

    #[test]
    fn test_pdom_exit_post_dominates_all() {
        // In a linear chain, the single exit (2) post-dominates every node.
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
        // 0 → 1 → 2: later nodes post-dominate earlier ones.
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
        // In a diamond, the join node (3) post-dominates every other node.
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
        // Branch nodes 1 and 2 do NOT post-dominate the entry (0), because
        // entry can reach the join (3) via either branch.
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
        // Linear: ipdom(0)=1, ipdom(1)=2.
        let cfg = linear_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        assert_eq!(pdom.immediate_post_dominator(0), Some(1));
        assert_eq!(pdom.immediate_post_dominator(1), Some(2));
        // The exit's ipdom is the synthetic super-exit, so we return None.
        assert_eq!(pdom.immediate_post_dominator(2), None);
    }

    #[test]
    fn test_pdom_immediate_post_dominator_diamond() {
        // In diamond: ipdom(0)=3, ipdom(1)=3, ipdom(2)=3.
        let cfg = diamond_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        assert_eq!(pdom.immediate_post_dominator(0), Some(3));
        assert_eq!(pdom.immediate_post_dominator(1), Some(3));
        assert_eq!(pdom.immediate_post_dominator(2), Some(3));
    }

    #[test]
    fn test_pdom_multi_exit_entry_has_no_single_post_dominator() {
        // Two-exit graph (0→1, 0→2): there is no single node that
        // post-dominates 0 among the real nodes, because 0 can exit via 1
        // or via 2.
        let cfg = two_exit_cfg();
        let pdom = PostDominatorAnalysis::new(&cfg);

        // Neither 1 nor 2 post-dominates 0.
        assert!(!pdom.post_dominates(1, 0));
        assert!(!pdom.post_dominates(2, 0));
        // The ipdom of 0 should be None (synthetic exit is its only
        // post-dominator above the exits).
        assert_eq!(pdom.immediate_post_dominator(0), None);
    }

    #[test]
    fn test_pdom_loop_exit_post_dominates_back_edge_source() {
        // Loop: 0→1→2→1 (back-edge), 2→3.
        // Block 3 is the only exit. Every node must be post-dominated by 3.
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

        // The exit node (2) has no strict post-dominators among real nodes.
        let spdoms = pdom.strict_post_dominators_of(2).unwrap_or_default();
        assert!(spdoms.is_empty());
    }
}
