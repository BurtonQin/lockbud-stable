use petgraph::algo::dominators::simple_fast;
use petgraph::prelude::NodeIndex;
use petgraph::visit::Reversed;
use petgraph::{algo::dominators::Dominators, graph::DiGraph};
use rustc_public::mir::{BasicBlock, BasicBlockIdx, Body, TerminatorKind, UnwindAction};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MirLocation {
    pub block_id: usize,
    pub inst_id: Option<usize>, // None for terminator, Some for statement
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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SuccessorKind {
    Normal,
    Unwind,
}

pub struct ControlFlowGraph {
    pub graph: DiGraph<BasicBlockIdx, SuccessorKind>,
    pub entry: BasicBlockIdx,
    pub exits: Vec<BasicBlockIdx>,
}

impl ControlFlowGraph {
    pub fn new(body: &Body) -> Self {
        let mut graph: DiGraph<BasicBlockIdx, SuccessorKind> = DiGraph::new();
        let mut exits = vec![];
        // Add nodes for each block: block idx == node index
        for block_id in 0..body.blocks.len() {
            let idx = graph.add_node(block_id);
            debug_assert_eq!(idx, NodeIndex::new(block_id));
        }

        for (block_id, block) in body.blocks.iter().enumerate() {
            let term = &block.terminator;
            // find unwind block
            let unwind_bb = if let Some(UnwindAction::Cleanup(bb)) = &term.kind.unwind() {
                Some(*bb)
            } else {
                None
            };
            // no successors, add to exits
            if term.successors().is_empty() {
                exits.push(block_id);
            }
            // add edges for successors, distinguish unwind vs normal
            for successor in term.successors().iter() {
                if let Some(bb) = unwind_bb
                    && bb == *successor
                {
                    graph.add_edge(
                        NodeIndex::new(block_id),
                        NodeIndex::new(*successor),
                        SuccessorKind::Unwind,
                    );
                } else {
                    graph.add_edge(
                        NodeIndex::new(block_id),
                        NodeIndex::new(*successor),
                        SuccessorKind::Normal,
                    );
                }
            }
        }

        Self {
            graph,
            entry: 0, // always start at entry 0
            exits,
        }
    }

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
}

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

    pub fn immediate_dominator(&self, bb: BasicBlockIdx) -> Option<BasicBlockIdx> {
        self.dominators
            .immediate_dominator(Self::bb_node(bb))
            .map(Self::node_bb)
    }

    pub fn dominators_of(&self, bb: BasicBlockIdx) -> Option<Vec<BasicBlockIdx>> {
        self.dominators
            .dominators(Self::bb_node(bb))
            .map(|iter| iter.map(Self::node_bb).collect())
    }

    pub fn strict_dominators_of(&self, bb: BasicBlockIdx) -> Option<Vec<BasicBlockIdx>> {
        self.dominators
            .strict_dominators(Self::bb_node(bb))
            .map(|iter| iter.map(Self::node_bb).collect())
    }

    pub fn dominates(&self, a: BasicBlockIdx, b: BasicBlockIdx) -> bool {
        self.dominators_of(b).is_some_and(|doms| doms.contains(&a))
    }

    pub fn strictly_dominates(&self, a: BasicBlockIdx, b: BasicBlockIdx) -> bool {
        a != b && self.dominates(a, b)
    }
}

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

        // Add synthetic exit after all MIR basic blocks.
        let synthetic_exit = graph.add_node(usize::MAX);

        // In original CFG:
        //
        //   real_exit -> synthetic_exit
        //
        // In reversed CFG:
        //
        //   synthetic_exit -> real_exit
        //
        // So all exits become reachable from the synthetic root.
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

    pub fn post_dominators_of(&self, bb: BasicBlockIdx) -> Option<Vec<BasicBlockIdx>> {
        self.post_dominators
            .dominators(Self::bb_node(bb))
            .map(|iter| {
                iter.filter(|&node| node != self.synthetic_exit)
                    .map(Self::node_bb)
                    .collect()
            })
    }

    pub fn strict_post_dominators_of(&self, bb: BasicBlockIdx) -> Option<Vec<BasicBlockIdx>> {
        self.post_dominators
            .strict_dominators(Self::bb_node(bb))
            .map(|iter| {
                iter.filter(|&node| node != self.synthetic_exit)
                    .map(Self::node_bb)
                    .collect()
            })
    }

    pub fn post_dominates(&self, a: BasicBlockIdx, b: BasicBlockIdx) -> bool {
        self.post_dominators_of(b)
            .is_some_and(|pdoms| pdoms.contains(&a))
    }

    pub fn strictly_post_dominates(&self, a: BasicBlockIdx, b: BasicBlockIdx) -> bool {
        a != b && self.post_dominates(a, b)
    }
}
