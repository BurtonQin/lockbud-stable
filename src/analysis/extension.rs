use petgraph::graph::DiGraph;
use petgraph::prelude::NodeIndex;
use rustc_public::mir::{BasicBlockIdx, Body, UnwindAction};

// ── MirLocation ──────────────────────────────────────────────────────────────

/// Identifies a single instruction inside a MIR body.
///
/// `inst_id = None`  → the block's terminator.
/// `inst_id = Some(i)` → the i-th statement of the block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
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

    // ── ControlFlowGraph tests ────────────────────────────────────────────────

    #[test]
    fn test_cfg_linear_exits() {
        let cfg = linear_cfg();
        assert_eq!(cfg.exits, vec![2]);
        assert_eq!(cfg.entry, 0);
    }

    #[test]
    fn test_cfg_linear_edges() {
        let cfg = linear_cfg();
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
        let cfg = loop_cfg();
        assert_eq!(cfg.exits, vec![3]);
    }

    #[test]
    fn test_cfg_loop_back_edge_present() {
        let cfg = loop_cfg();
        let mut succ2 = cfg.successors(2);
        succ2.sort();
        assert_eq!(succ2, vec![1, 3]);
    }

    #[test]
    fn test_cfg_multiple_exits() {
        let cfg = two_exit_cfg();
        let mut exits = cfg.exits.clone();
        exits.sort();
        assert_eq!(exits, vec![1, 2]);
    }

    #[test]
    fn test_cfg_unwind_edge_kind() {
        let cfg = unwind_cfg();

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
        assert_eq!(cfg.predecessors(1), vec![0]);
        assert_eq!(cfg.predecessors(2), vec![0]);
        let mut pred3 = cfg.predecessors(3);
        pred3.sort();
        assert_eq!(pred3, vec![1, 2]);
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
        assert_eq!(loop_cfg().graph.edge_count(), 4);
    }
}
