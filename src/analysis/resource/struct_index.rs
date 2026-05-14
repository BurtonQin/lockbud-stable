use std::collections::HashMap;

use super::place::FieldPath;
use super::resource::{ResourceId, ResourceOrigin, classify_resource_kind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldResource {
    pub adt_path: String,
    pub field_path: FieldPath,
    pub field_ty: String,
    pub resource: ResourceId,
}

#[derive(Clone, Debug, Default)]
pub struct StructResourceIndex {
    fields: HashMap<(String, FieldPath), FieldResource>,
}

impl StructResourceIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_field(
        &mut self,
        adt_path: impl Into<String>,
        field_path: FieldPath,
        field_ty: impl Into<String>,
    ) -> Option<ResourceId> {
        let adt_path = adt_path.into();
        let field_ty = field_ty.into();
        let kind = classify_resource_kind(&field_ty)?;
        let resource = ResourceId {
            kind,
            origin: ResourceOrigin::StructField {
                adt_path: adt_path.clone(),
                field_path: field_path.clone(),
                field_ty: field_ty.clone(),
            },
        };
        let field = FieldResource {
            adt_path: adt_path.clone(),
            field_path: field_path.clone(),
            field_ty,
            resource: resource.clone(),
        };
        self.fields.insert((adt_path, field_path), field);
        Some(resource)
    }

    pub fn get(&self, adt_path: &str, field_path: &FieldPath) -> Option<&FieldResource> {
        self.fields.get(&(adt_path.to_string(), field_path.clone()))
    }

    pub fn resources_for_adt(&self, adt_path: &str) -> Vec<&FieldResource> {
        self.fields
            .iter()
            .filter_map(|((adt, _), field)| (adt == adt_path).then_some(field))
            .collect()
    }
}
