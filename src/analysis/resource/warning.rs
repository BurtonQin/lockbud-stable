use super::place::MirLocation;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceWarning {
    UnknownCall {
        loc: MirLocation,
        callee: String,
        reason: String,
    },
    UnsupportedMir {
        loc: MirLocation,
        form: String,
        reason: String,
    },
}
