use rustc_public::mir::{Local, Place, ProjectionElem};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MirLocation {
    pub bb: usize,
    pub stmt: usize,
}

impl MirLocation {
    pub const TERMINATOR: usize = usize::MAX;

    pub fn statement(bb: usize, stmt: usize) -> Self {
        Self { bb, stmt }
    }

    pub fn terminator(bb: usize) -> Self {
        Self {
            bb,
            stmt: Self::TERMINATOR,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldPath(pub Vec<FieldKey>);

impl FieldPath {
    pub fn empty() -> Self {
        Self(Vec::new())
    }

    pub fn single(field: usize) -> Self {
        Self(vec![FieldKey::Field(field)])
    }

    pub fn push(&mut self, key: FieldKey) {
        self.0.push(key);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FieldKey {
    Field(usize),
    FieldName(String),
    IndexAny,
    Deref,
    Opaque,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AbstractPlace {
    Local(Local),
    Field {
        base: Box<AbstractPlace>,
        path: FieldPath,
    },
    Static {
        def_path: String,
    },
    Deref(Box<AbstractPlace>),
    Unknown,
}

impl AbstractPlace {
    pub fn field(base: AbstractPlace, field: usize) -> Self {
        Self::Field {
            base: Box::new(base),
            path: FieldPath::single(field),
        }
    }

    pub fn with_field_path(base: AbstractPlace, path: FieldPath) -> Self {
        Self::Field {
            base: Box::new(base),
            path,
        }
    }

    pub fn from_mir_place(place: &Place) -> Self {
        let mut current = AbstractPlace::Local(place.local);
        let mut pending = FieldPath::empty();

        for elem in &place.projection {
            match elem {
                ProjectionElem::Field(idx, _) => pending.push(FieldKey::Field(*idx)),
                ProjectionElem::Index(_)
                | ProjectionElem::ConstantIndex { .. }
                | ProjectionElem::Subslice { .. } => pending.push(FieldKey::IndexAny),
                ProjectionElem::Deref => {
                    if !pending.0.is_empty() {
                        current = AbstractPlace::with_field_path(current, pending);
                        pending = FieldPath::empty();
                    }
                    current = AbstractPlace::Deref(Box::new(current));
                }
                ProjectionElem::Downcast(_) | ProjectionElem::OpaqueCast(_) => {
                    pending.push(FieldKey::Opaque);
                }
            }
        }

        if pending.0.is_empty() {
            current
        } else {
            AbstractPlace::with_field_path(current, pending)
        }
    }

    pub fn field_path_from_self(&self, self_local: Local) -> Option<FieldPath> {
        match self {
            AbstractPlace::Field { base, path } if **base == AbstractPlace::Local(self_local) => {
                Some(path.clone())
            }
            AbstractPlace::Deref(inner) => inner.field_path_from_self(self_local),
            _ => None,
        }
    }
}
