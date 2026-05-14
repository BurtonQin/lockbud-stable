use std::collections::{HashMap, HashSet};

use super::operation::{ResourceOperation, ResourceOperationKind};
use super::place::AbstractPlace;
use super::resource::{ResourceId, ResourceOrigin};

pub type AdtId = String;
pub type InstanceId = String;

#[derive(Clone, Debug)]
pub struct AdtConcurrencySummary {
    pub adt: AdtId,
    pub sync_assumption: SyncAssumption,
    pub resource_fields: Vec<super::struct_index::FieldResource>,
    pub shared_methods: Vec<SharedMethodSummary>,
    pub findings: Vec<AdtConcurrencyFinding>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncAssumption {
    ProvenSync,
    AssumedSyncBecauseSharedMethods,
    NotSyncButPotentialMisuse,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct SharedMethodSummary {
    pub method: InstanceId,
    pub receiver_kind: ReceiverKind,
    pub accesses: Vec<ResourceAccess>,
    pub lock_sequence: Vec<ResourceId>,
    pub atomic_ops: Vec<ResourceOperation>,
    pub channel_ops: Vec<ResourceOperation>,
    pub calls: Vec<MethodCall>,
}

impl SharedMethodSummary {
    pub fn shared(method: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            receiver_kind: ReceiverKind::SharedSelf,
            accesses: Vec::new(),
            lock_sequence: Vec::new(),
            atomic_ops: Vec::new(),
            channel_ops: Vec::new(),
            calls: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReceiverKind {
    SharedSelf,
    MutableSelf,
    OwnedSelf,
    NoSelf,
}

#[derive(Clone, Debug)]
pub struct ResourceAccess {
    pub place: AbstractPlace,
    pub resource: ResourceId,
    pub operation: ResourceOperationKind,
}

#[derive(Clone, Debug)]
pub struct MethodCall {
    pub callee: InstanceId,
    pub receiver: Option<AbstractPlace>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdtConcurrencyFinding {
    pub adt: String,
    pub method_a: String,
    pub order_a: Vec<ResourceId>,
    pub method_b: String,
    pub order_b: Vec<ResourceId>,
    pub message: String,
}

impl AdtConcurrencySummary {
    pub fn new(adt: impl Into<String>) -> Self {
        Self {
            adt: adt.into(),
            sync_assumption: SyncAssumption::Unknown,
            resource_fields: Vec::new(),
            shared_methods: Vec::new(),
            findings: Vec::new(),
        }
    }

    pub fn detect_lock_order_risks(&mut self) {
        let shared_methods: Vec<_> = self
            .shared_methods
            .iter()
            .filter(|method| method.receiver_kind == ReceiverKind::SharedSelf)
            .collect();

        for i in 0..shared_methods.len() {
            for j in (i + 1)..shared_methods.len() {
                let left = shared_methods[i];
                let right = shared_methods[j];
                if has_conflicting_order(&left.lock_sequence, &right.lock_sequence) {
                    self.findings.push(AdtConcurrencyFinding {
                        adt: self.adt.clone(),
                        method_a: left.method.clone(),
                        order_a: left.lock_sequence.clone(),
                        method_b: right.method.clone(),
                        order_b: right.lock_sequence.clone(),
                        message: format!(
                            "ADT `{}` has shared-reference methods that may be called concurrently on the same instance. They acquire resource fields in conflicting order: {} and {}. Under the shared-ADT assumption, this ADT is not internally thread-safe.",
                            self.adt, left.method, right.method
                        ),
                    });
                }
            }
        }
    }
}

pub fn has_conflicting_order(left: &[ResourceId], right: &[ResourceId]) -> bool {
    let left_edges = ordered_pairs(left);
    let right_edges = ordered_pairs(right);
    left_edges
        .iter()
        .any(|(a, b)| right_edges.contains(&(b.clone(), a.clone())))
}

fn ordered_pairs(sequence: &[ResourceId]) -> HashSet<(ResourceId, ResourceId)> {
    let mut pairs = HashSet::new();
    for i in 0..sequence.len() {
        for j in (i + 1)..sequence.len() {
            if sequence[i] != sequence[j] {
                pairs.insert((sequence[i].clone(), sequence[j].clone()));
            }
        }
    }
    pairs
}

pub fn group_by_resource(
    operations: &[ResourceOperation],
    kinds: &[ResourceOperationKind],
) -> HashMap<ResourceId, Vec<ResourceOperation>> {
    let mut grouped: HashMap<ResourceId, Vec<ResourceOperation>> = HashMap::new();
    for op in operations {
        if !kinds.contains(&op.kind) {
            continue;
        }
        for resource in &op.resources {
            grouped
                .entry(resource.clone())
                .or_default()
                .push(op.clone());
        }
    }
    grouped
}

pub fn channel_origin(resource: &ResourceId) -> Option<ResourceOrigin> {
    match &resource.origin {
        ResourceOrigin::ChannelEndpoint { channel, .. } => Some((**channel).clone()),
        ResourceOrigin::Local { .. }
            if matches!(resource.kind, super::resource::ResourceKind::Channel(_)) =>
        {
            Some(resource.origin.clone())
        }
        _ => None,
    }
}
