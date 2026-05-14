use super::operation::ResourceSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResourceAliasKind {
    MustSame,
    MaySame,
    MustDifferent,
    Unknown,
}

pub fn compare_resource_sets(left: &ResourceSet, right: &ResourceSet) -> ResourceAliasKind {
    if left.is_empty() || right.is_empty() {
        return ResourceAliasKind::Unknown;
    }

    if left.len() == 1 && right.len() == 1 && left == right {
        return ResourceAliasKind::MustSame;
    }

    let left_unknown = left.iter().any(|resource| resource.is_unknown());
    let right_unknown = right.iter().any(|resource| resource.is_unknown());
    if left_unknown || right_unknown {
        return ResourceAliasKind::MaySame;
    }

    if !left.is_disjoint(right) {
        return ResourceAliasKind::MaySame;
    }

    ResourceAliasKind::MustDifferent
}
