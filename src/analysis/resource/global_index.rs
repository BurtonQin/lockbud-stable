use std::collections::HashMap;

use super::classifier::classify_resource_kind_by_name;
use super::resource::{Confidence, ResourceId, ResourceKind, ResourceOrigin};

#[derive(Clone, Debug, Default)]
pub struct GlobalResourceIndex {
    statics: HashMap<String, ResourceId>,
}

impl GlobalResourceIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_static(
        &mut self,
        def_path: impl Into<String>,
        ty: impl Into<String>,
    ) -> Option<ResourceId> {
        let def_path = def_path.into();
        let ty = ty.into();
        let kind = classify_resource_kind_by_name(&ty)?;
        let resource = ResourceId::new(
            kind,
            ResourceOrigin::Static {
                def_path: def_path.clone(),
                ty,
            },
            Confidence::Heuristic,
        );
        self.statics.insert(def_path, resource.clone());
        Some(resource)
    }

    pub fn get(&self, def_path: &str) -> Option<&ResourceId> {
        self.statics.get(def_path)
    }

    pub fn get_or_unknown_static(&self, def_path: &str, ty: &str) -> ResourceId {
        self.get(def_path).cloned().unwrap_or_else(|| {
            ResourceId::heuristic(
                classify_resource_kind_by_name(ty).unwrap_or(ResourceKind::Unknown),
                ResourceOrigin::Static {
                    def_path: def_path.to_string(),
                    ty: ty.to_string(),
                },
            )
        })
    }
}
