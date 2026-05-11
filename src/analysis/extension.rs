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
