use std::collections::{HashMap, HashSet};

use rustc_public::mir::Local;

use super::classifier::classify_atomic_kind;
use super::escape::{EscapeKind, ResourceEscape};
use super::operation::{ResourceMethodCall, ResourceOperation, ResourceOperationKind, ResourceSet};
use super::place::{AbstractPlace, MirLocation};
use super::query::{ResourceAliasKind, compare_resource_sets};
use super::resource::{ChannelKind, Confidence, ResourceId, ResourceKind, ResourceOrigin};
use super::summary;
use super::warning::ResourceWarning;

#[derive(Clone, Debug, Default)]
pub struct LocalResourceFlow {
    pub direct: HashMap<AbstractPlace, ResourceSet>,
    pub contained: HashMap<AbstractPlace, ResourceSet>,
    pub guards: HashMap<AbstractPlace, ResourceSet>,
    pub borrow_origin: HashMap<Local, AbstractPlace>,
    pub current_span: Option<String>,
    pub operations: Vec<ResourceOperation>,
    pub method_calls: Vec<ResourceMethodCall>,
    pub escapes: Vec<ResourceEscape>,
    pub warnings: Vec<ResourceWarning>,
}

impl LocalResourceFlow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_current_span(&mut self, span: impl Into<String>) {
        self.current_span = Some(span.into());
    }

    pub fn insert_direct(&mut self, place: AbstractPlace, resource: ResourceId) {
        self.direct
            .entry(place.clone())
            .or_default()
            .insert(resource.clone());
        self.contained.entry(place).or_default().insert(resource);
    }

    pub fn insert_contained(&mut self, place: AbstractPlace, resource: ResourceId) {
        self.contained.entry(place).or_default().insert(resource);
    }

    pub fn create_local_resource(
        &mut self,
        function: impl Into<String>,
        loc: MirLocation,
        ty: impl Into<String>,
        kind: ResourceKind,
        dest: AbstractPlace,
    ) -> ResourceId {
        let ty = ty.into();
        let resource = ResourceId::new(
            kind,
            ResourceOrigin::Local {
                function: function.into(),
                loc,
                ty,
            },
            Confidence::Inferred,
        );
        self.insert_direct(dest, resource.clone());
        resource
    }

    pub fn resources_of(&self, place: &AbstractPlace) -> ResourceSet {
        let resolved = self.resolve_place(place);
        let mut resources = ResourceSet::new();
        if let Some(direct) = self.direct.get(&resolved) {
            resources.extend(direct.iter().cloned());
        }
        if let Some(contained) = self.contained.get(&resolved) {
            resources.extend(contained.iter().cloned());
        }
        resources
    }

    pub fn guard_sources_of(&self, place: &AbstractPlace) -> ResourceSet {
        let resolved = self.resolve_place(place);
        self.guards.get(&resolved).cloned().unwrap_or_default()
    }

    pub fn resolve_place(&self, place: &AbstractPlace) -> AbstractPlace {
        match place {
            AbstractPlace::Local(local) => self
                .borrow_origin
                .get(local)
                .cloned()
                .unwrap_or_else(|| place.clone()),
            AbstractPlace::Deref(inner) => self.resolve_place(inner),
            _ => place.clone(),
        }
    }

    pub fn copy_place(&mut self, dst: AbstractPlace, src: &AbstractPlace) {
        self.copy_set(MapKind::Direct, dst.clone(), src);
        self.copy_set(MapKind::Contained, dst.clone(), src);
        self.copy_set(MapKind::Guards, dst, src);
    }

    pub fn borrow_place(&mut self, dst_local: Local, src: AbstractPlace) {
        let dst = AbstractPlace::Local(dst_local);
        self.copy_set(MapKind::Direct, dst.clone(), &src);
        self.copy_set(MapKind::Contained, dst.clone(), &src);
        self.copy_set(MapKind::Guards, dst, &src);
        self.borrow_origin.insert(dst_local, src);
    }

    pub fn reborrow_place(&mut self, dst_local: Local, src: &AbstractPlace) {
        let resolved = self.resolve_place(src);
        self.borrow_place(dst_local, resolved);
    }

    pub fn aggregate_fields(&mut self, dst: AbstractPlace, fields: &[AbstractPlace]) {
        for (idx, src) in fields.iter().enumerate() {
            let field = AbstractPlace::field(dst.clone(), idx);
            self.copy_set(MapKind::Direct, field.clone(), src);
            self.copy_set(MapKind::Contained, field.clone(), src);
            self.copy_set(MapKind::Guards, field, src);
        }
    }

    pub fn closure_aggregate(
        &mut self,
        loc: MirLocation,
        dst: AbstractPlace,
        captures: &[AbstractPlace],
    ) {
        self.aggregate_fields(dst, captures);
        for capture in captures {
            for resource in self.resources_of(capture) {
                self.record_escape(loc, resource, EscapeKind::CapturedByClosure);
            }
        }
    }

    pub fn field_load(&mut self, dst: AbstractPlace, base: AbstractPlace, field: usize) {
        let field_place = AbstractPlace::field(base, field);
        self.copy_place(dst, &field_place);
    }

    pub fn field_store(
        &mut self,
        loc: MirLocation,
        field_place: AbstractPlace,
        src: &AbstractPlace,
    ) {
        self.copy_set(MapKind::Direct, field_place.clone(), src);
        self.copy_set(MapKind::Contained, field_place, src);
        for resource in self.resources_of(src) {
            self.record_escape(loc, resource, EscapeKind::StoredInStructField);
        }
    }

    pub fn clone_resource_handle(&mut self, dst: AbstractPlace, src: &AbstractPlace) {
        let resolved = self.resolve_place(src);
        self.copy_place(dst, &resolved);
    }

    pub fn wrap_resource(&mut self, dst: AbstractPlace, src: &AbstractPlace) {
        for resource in self.resources_of(src) {
            self.insert_contained(dst.clone(), resource);
        }
    }

    pub fn unwrap_result(&mut self, dst: AbstractPlace, src: &AbstractPlace) {
        self.copy_place(dst, src);
    }

    pub fn record_operation(
        &mut self,
        loc: MirLocation,
        kind: ResourceOperationKind,
        receiver: AbstractPlace,
        resources: ResourceSet,
    ) {
        let operation = ResourceOperation {
            loc,
            span: self.current_span.clone(),
            kind,
            receiver,
            resources,
        };
        if !self.operations.contains(&operation) {
            self.operations.push(operation);
        }
    }

    pub fn record_method_call(
        &mut self,
        loc: MirLocation,
        callee: impl Into<String>,
        receiver: Option<AbstractPlace>,
    ) {
        let call = ResourceMethodCall {
            loc,
            span: self.current_span.clone(),
            callee: callee.into(),
            receiver,
        };
        if !self.method_calls.contains(&call) {
            self.method_calls.push(call);
        }
    }

    pub fn record_escape(&mut self, loc: MirLocation, resource: ResourceId, kind: EscapeKind) {
        let escape = ResourceEscape {
            loc,
            span: self.current_span.clone(),
            resource,
            kind,
        };
        if !self.escapes.contains(&escape) {
            self.escapes.push(escape);
        }
    }

    pub fn lock_operation(
        &mut self,
        loc: MirLocation,
        kind: ResourceOperationKind,
        receiver: AbstractPlace,
        dest: AbstractPlace,
    ) {
        let resolved = self.resolve_place(&receiver);
        let resources = self.resources_of(&resolved);
        self.guards
            .entry(dest)
            .or_default()
            .extend(resources.iter().cloned());
        self.record_operation(loc, kind, resolved, resources);
    }

    pub fn atomic_operation(
        &mut self,
        loc: MirLocation,
        kind: ResourceOperationKind,
        receiver: AbstractPlace,
    ) {
        let resolved = self.resolve_place(&receiver);
        let resources = self.resources_of(&resolved);
        self.record_operation(loc, kind, resolved, resources);
    }

    pub fn create_channel(
        &mut self,
        function: impl Into<String>,
        loc: MirLocation,
        dest: AbstractPlace,
        channel_kind: ChannelKind,
    ) -> ResourceId {
        let channel = ResourceId::new(
            ResourceKind::Channel(channel_kind.clone()),
            ResourceOrigin::Channel {
                function: function.into(),
                loc,
                channel_kind,
                ty: "channel".to_string(),
            },
            Confidence::Inferred,
        );
        self.insert_contained(AbstractPlace::field(dest.clone(), 0), channel.clone());
        self.insert_contained(AbstractPlace::field(dest, 1), channel.clone());
        self.record_operation(
            loc,
            ResourceOperationKind::ChannelCreate,
            AbstractPlace::Unknown,
            HashSet::from([channel.clone()]),
        );
        channel
    }

    pub fn thread_spawn(&mut self, loc: MirLocation, closure: AbstractPlace) {
        let resources = self.resources_of(&closure);
        for field_idx in 0..16 {
            resources
                .iter()
                .cloned()
                .chain(self.resources_of(&AbstractPlace::field(closure.clone(), field_idx)))
                .for_each(|resource| {
                    self.record_escape(loc, resource, EscapeKind::SentToThread);
                });
        }
        self.record_operation(loc, ResourceOperationKind::ThreadSpawn, closure, resources);
    }

    pub fn unknown_call(
        &mut self,
        loc: MirLocation,
        callee: impl Into<String>,
        args: &[AbstractPlace],
    ) {
        let callee = callee.into();
        for arg in args {
            for resource in self.resources_of(arg) {
                self.record_escape(loc, resource, EscapeKind::PassedToUnknownCall);
            }
        }
        let warning = ResourceWarning::UnknownCall {
            loc,
            callee,
            reason: "no resource summary for callee".to_string(),
        };
        if !self.warnings.contains(&warning) {
            self.warnings.push(warning);
        }
    }

    pub fn group_lock_operations(&self) -> HashMap<ResourceId, Vec<ResourceOperation>> {
        summary::group_by_resource(
            &self.operations,
            &[
                ResourceOperationKind::Lock,
                ResourceOperationKind::TryLock,
                ResourceOperationKind::RwRead,
                ResourceOperationKind::RwWrite,
            ],
        )
    }

    pub fn group_atomic_operations(&self) -> HashMap<ResourceId, Vec<ResourceOperation>> {
        summary::group_by_resource(
            &self.operations,
            &[
                ResourceOperationKind::AtomicLoad,
                ResourceOperationKind::AtomicStore,
                ResourceOperationKind::AtomicSwap,
                ResourceOperationKind::AtomicCompareExchange,
                ResourceOperationKind::AtomicFetchAdd,
                ResourceOperationKind::AtomicFetchSub,
                ResourceOperationKind::AtomicFetchAnd,
                ResourceOperationKind::AtomicFetchOr,
                ResourceOperationKind::AtomicFetchXor,
            ],
        )
    }

    pub fn group_channel_operations(&self) -> HashMap<ResourceOrigin, Vec<ResourceOperation>> {
        let mut grouped = HashMap::new();
        for op in &self.operations {
            if !matches!(
                op.kind,
                ResourceOperationKind::ChannelCreate
                    | ResourceOperationKind::Send
                    | ResourceOperationKind::Recv
                    | ResourceOperationKind::TryRecv
            ) {
                continue;
            }
            for resource in &op.resources {
                if let Some(channel) = summary::channel_origin(resource) {
                    grouped
                        .entry(channel)
                        .or_insert_with(Vec::new)
                        .push(op.clone());
                }
            }
        }
        grouped
    }

    pub fn compare_guards(&self, left: &AbstractPlace, right: &AbstractPlace) -> ResourceAliasKind {
        compare_resource_sets(&self.guard_sources_of(left), &self.guard_sources_of(right))
    }

    pub fn local_mutex(function: &str, bb: usize, stmt: usize, local: Local) -> (Self, ResourceId) {
        let mut flow = Self::new();
        let resource = flow.create_local_resource(
            function,
            MirLocation::from_statement(bb, stmt),
            "std::sync::Mutex<()>",
            ResourceKind::Mutex,
            AbstractPlace::Local(local),
        );
        (flow, resource)
    }

    /// Total number of facts tracked (used for fixpoint detection).
    pub fn state_size(&self) -> usize {
        self.direct.values().map(|s| s.len()).sum::<usize>()
            + self.contained.values().map(|s| s.len()).sum::<usize>()
            + self.guards.values().map(|s| s.len()).sum::<usize>()
            + self.operations.len()
            + self.method_calls.len()
            + self.escapes.len()
            + self.warnings.len()
    }

    fn copy_set(&mut self, map: MapKind, dst: AbstractPlace, src: &AbstractPlace) {
        let resolved = self.resolve_place(src);
        let values = match map {
            MapKind::Direct => self.direct.get(&resolved).cloned(),
            MapKind::Contained => self.contained.get(&resolved).cloned(),
            MapKind::Guards => self.guards.get(&resolved).cloned(),
        };
        if let Some(values) = values {
            match map {
                MapKind::Direct => self.direct.entry(dst).or_default().extend(values),
                MapKind::Contained => self.contained.entry(dst).or_default().extend(values),
                MapKind::Guards => self.guards.entry(dst).or_default().extend(values),
            };
        }
    }
}

#[derive(Clone, Copy)]
enum MapKind {
    Direct,
    Contained,
    Guards,
}

pub fn kind_from_constructor_name(name: &str) -> Option<ResourceKind> {
    if name.contains("Mutex") && name.contains("new") {
        Some(ResourceKind::Mutex)
    } else if name.contains("RwLock") && name.contains("new") {
        Some(ResourceKind::RwLock)
    } else if name.contains("Atomic") && name.contains("new") {
        Some(ResourceKind::Atomic(classify_atomic_kind(name)))
    } else if name.contains("Condvar") && name.contains("new") {
        Some(ResourceKind::Condvar)
    } else if name.contains("Barrier") && name.contains("new") {
        Some(ResourceKind::Barrier)
    } else if name.contains("OnceLock") && name.contains("new") {
        Some(ResourceKind::OnceLock)
    } else if name.contains("Once") && name.contains("new") {
        Some(ResourceKind::Once)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::analysis::resource::place::FieldPath;
    use crate::analysis::resource::query::ResourceAliasKind;
    use crate::analysis::resource::resource::AtomicKind;
    use crate::analysis::resource::struct_index::StructResourceIndex;
    use crate::analysis::resource::summary::{
        AdtConcurrencySummary, ResourceAccess, SharedMethodSummary,
    };

    const M: Local = 1;
    const M2: Local = 2;
    const G1: Local = 3;
    const G2: Local = 4;
    const TX: Local = 10;
    const RX: Local = 11;

    fn loc(stmt: usize) -> MirLocation {
        MirLocation::from_statement(0, stmt)
    }

    fn local(local: Local) -> AbstractPlace {
        AbstractPlace::Local(local)
    }

    fn struct_resource(adt: &str, field: usize, ty: &str, kind: ResourceKind) -> ResourceId {
        ResourceId::new(
            kind,
            ResourceOrigin::StructField {
                adt_path: adt.to_string(),
                field_path: FieldPath::single(field),
                field_ty: ty.to_string(),
            },
            Confidence::Heuristic,
        )
    }

    #[test]
    fn local_mutex_lock_tracks_guard_source() {
        let (mut flow, mutex) = LocalResourceFlow::local_mutex("f", 0, 0, M);
        flow.lock_operation(loc(1), ResourceOperationKind::Lock, local(M), local(G1));

        assert_eq!(flow.resources_of(&local(M)), HashSet::from([mutex.clone()]));
        assert_eq!(flow.operations.len(), 1);
        assert_eq!(flow.operations[0].kind, ResourceOperationKind::Lock);
        assert_eq!(flow.guard_sources_of(&local(G1)), HashSet::from([mutex]));
    }

    #[test]
    fn arc_clone_mutex_guards_are_must_same() {
        let mut flow = LocalResourceFlow::new();
        let mutex = flow.create_local_resource(
            "f",
            loc(0),
            "std::sync::Mutex<i32>",
            ResourceKind::Mutex,
            local(M),
        );
        flow.clone_resource_handle(local(M2), &local(M));
        flow.lock_operation(loc(1), ResourceOperationKind::Lock, local(M), local(G1));
        flow.lock_operation(loc(2), ResourceOperationKind::Lock, local(M2), local(G2));

        assert_eq!(
            flow.compare_guards(&local(G1), &local(G2)),
            ResourceAliasKind::MustSame
        );
        assert_eq!(
            flow.guard_sources_of(&local(G1)),
            HashSet::from([mutex.clone()])
        );
        assert_eq!(flow.guard_sources_of(&local(G2)), HashSet::from([mutex]));
    }

    #[test]
    fn struct_field_lock_is_same_across_shared_methods() {
        let mut index = StructResourceIndex::new();
        let indexed = index
            .insert_field("S", FieldPath::single(0), "std::sync::Mutex<()>")
            .unwrap();
        let same = struct_resource("S", 0, "std::sync::Mutex<()>", ResourceKind::Mutex);
        assert_eq!(indexed, same);

        let a_lock = HashSet::from([indexed.clone()]);
        let b_lock = HashSet::from([indexed.clone()]);
        assert_eq!(
            compare_resource_sets(&a_lock, &b_lock),
            ResourceAliasKind::MustSame
        );
    }

    #[test]
    fn adt_lock_order_risk_reports_conflict() {
        let a = struct_resource("S", 0, "std::sync::Mutex<()>", ResourceKind::Mutex);
        let b = struct_resource("S", 1, "std::sync::Mutex<()>", ResourceKind::Mutex);

        let mut method_f = SharedMethodSummary::shared("S::f");
        method_f.lock_sequence = vec![a.clone(), b.clone()];
        let mut method_g = SharedMethodSummary::shared("S::g");
        method_g.lock_sequence = vec![b, a];

        let mut summary = AdtConcurrencySummary::new("S");
        summary.shared_methods = vec![method_f, method_g];
        summary.detect_lock_order_risks();

        assert_eq!(summary.findings.len(), 1);
        assert!(
            summary.findings[0]
                .message
                .contains("not internally thread-safe")
        );
    }

    #[test]
    fn static_mutex_is_same_across_functions() {
        let resource = ResourceId::new(
            ResourceKind::Mutex,
            ResourceOrigin::Static {
                def_path: "crate::LOCK".to_string(),
                ty: "std::sync::Mutex<()>".to_string(),
            },
            Confidence::Heuristic,
        );
        let mut a = LocalResourceFlow::new();
        let mut b = LocalResourceFlow::new();
        a.insert_direct(local(M), resource.clone());
        b.insert_direct(local(M2), resource.clone());

        assert_eq!(
            compare_resource_sets(&a.resources_of(&local(M)), &b.resources_of(&local(M2))),
            ResourceAliasKind::MustSame
        );
    }

    #[test]
    fn atomic_struct_field_operations_group_together() {
        let flag = struct_resource(
            "S",
            0,
            "std::sync::atomic::AtomicBool",
            ResourceKind::Atomic(AtomicKind::Bool),
        );
        let field = AbstractPlace::field(local(1), 0);
        let mut flow = LocalResourceFlow::new();
        flow.insert_direct(field.clone(), flag.clone());
        flow.atomic_operation(loc(1), ResourceOperationKind::AtomicLoad, field.clone());
        flow.atomic_operation(loc(2), ResourceOperationKind::AtomicStore, field);

        let grouped = flow.group_atomic_operations();
        assert_eq!(grouped.get(&flag).unwrap().len(), 2);
    }

    #[test]
    fn mpsc_sender_receiver_share_channel_origin() {
        let mut flow = LocalResourceFlow::new();
        let tuple = local(20);
        let channel = flow.create_channel("f", loc(0), tuple.clone(), ChannelKind::StdMpsc);
        flow.field_load(local(TX), tuple.clone(), 0);
        flow.field_load(local(RX), tuple, 1);
        flow.clone_resource_handle(local(12), &local(TX));

        let tx2_resources = flow.resources_of(&local(12));
        let rx_resources = flow.resources_of(&local(RX));
        assert_eq!(tx2_resources, HashSet::from([channel.clone()]));
        assert_eq!(rx_resources, HashSet::from([channel.clone()]));

        flow.record_operation(
            loc(1),
            ResourceOperationKind::Send,
            local(12),
            tx2_resources,
        );
        flow.record_operation(loc(2), ResourceOperationKind::Recv, local(RX), rx_resources);
        let grouped = flow.group_channel_operations();
        assert_eq!(grouped.get(&channel.origin()).unwrap().len(), 3);
    }

    #[test]
    fn thread_spawn_marks_captured_resource_sent_to_thread() {
        let mut flow = LocalResourceFlow::new();
        let mutex = flow.create_local_resource(
            "f",
            loc(0),
            "std::sync::Mutex<i32>",
            ResourceKind::Mutex,
            local(M),
        );
        flow.clone_resource_handle(local(M2), &local(M));
        let closure = local(30);
        flow.closure_aggregate(loc(1), closure.clone(), &[local(M2)]);
        flow.thread_spawn(loc(2), closure);

        assert!(flow.escapes.iter().any(|escape| {
            escape.resource == mutex && escape.kind == EscapeKind::CapturedByClosure
        }));
        assert!(
            flow.escapes.iter().any(|escape| {
                escape.resource == mutex && escape.kind == EscapeKind::SentToThread
            })
        );
    }

    #[test]
    fn unknown_resource_may_alias_known_resource() {
        let known = ResourceId::new(
            ResourceKind::Mutex,
            ResourceOrigin::Local {
                function: "f".to_string(),
                loc: loc(0),
                ty: "Mutex<()>".to_string(),
            },
            Confidence::Inferred,
        );
        let unknown = ResourceId::unknown("Mutex<()>", "external call");
        assert_eq!(
            compare_resource_sets(&HashSet::from([known]), &HashSet::from([unknown])),
            ResourceAliasKind::MaySame
        );
    }

    #[test]
    fn resource_access_type_remains_constructible() {
        let mutex = struct_resource("S", 0, "std::sync::Mutex<()>", ResourceKind::Mutex);
        let access = ResourceAccess {
            place: AbstractPlace::field(local(1), 0),
            resource: mutex,
            operation: ResourceOperationKind::Lock,
        };
        assert_eq!(access.operation, ResourceOperationKind::Lock);
    }
}
