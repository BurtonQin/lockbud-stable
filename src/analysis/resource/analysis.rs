use std::collections::{HashMap, VecDeque};

use rustc_public::CrateDef;
use rustc_public::mir::mono::Instance;
use rustc_public::mir::{
    AggregateKind, Body, LocalDecl, Operand, Place, Rvalue, StatementKind, TerminatorKind,
};
use rustc_public::ty::{RigidTy, TyKind};

use crate::analysis::extension::ControlFlowGraph;

use super::classifier::{classify_channel_kind, classify_resource_kind_by_name};
use super::escape::EscapeKind;
use super::global_index::GlobalResourceIndex;
use super::local_flow::{LocalResourceFlow, kind_from_constructor_name};
use super::operation::{ResourceOperationKind, ResourceSet};
use super::place::{AbstractPlace, MirLocation};
use super::query::{ResourceAliasKind, compare_resource_sets};
use super::resource::{Confidence, ResourceId, ResourceKind, ResourceOrigin};
use super::struct_index::StructResourceIndex;
use super::summary::{AdtConcurrencySummary, ReceiverKind, ResourceAccess, SharedMethodSummary};

/// Result of crate-wide resource identity analysis.
#[derive(Clone, Debug, Default)]
pub struct CrateResourceFlow {
    /// Per-function flow results, keyed by instance name.
    pub flows: HashMap<String, LocalResourceFlow>,
    /// Per-ADT concurrency summaries.
    pub adt_summaries: HashMap<String, AdtConcurrencySummary>,
}

#[derive(Clone, Debug, Default)]
pub struct ResourceIdentityAnalysis {
    pub globals: GlobalResourceIndex,
    pub structs: StructResourceIndex,
}

impl ResourceIdentityAnalysis {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn analyze_instance(&self, instance: Instance) -> Option<LocalResourceFlow> {
        let body = instance.body()?;
        Some(self.analyze_body(&instance.name(), &body))
    }

    pub fn resources_of(
        &self,
        flows: &CrateResourceFlow,
        instance: &str,
        place: &AbstractPlace,
    ) -> ResourceSet {
        flows
            .flows
            .get(instance)
            .map(|flow| flow.resources_of(place))
            .unwrap_or_default()
    }

    pub fn guard_source(
        &self,
        flows: &CrateResourceFlow,
        instance: &str,
        guard: &AbstractPlace,
    ) -> ResourceSet {
        flows
            .flows
            .get(instance)
            .map(|flow| flow.guard_sources_of(guard))
            .unwrap_or_default()
    }

    pub fn same_resource(&self, a: &ResourceSet, b: &ResourceSet) -> ResourceAliasKind {
        compare_resource_sets(a, b)
    }

    pub fn same_lock_object(&self, a: &ResourceSet, b: &ResourceSet) -> ResourceAliasKind {
        compare_resource_sets(
            &filter_resources(a, is_lock_resource),
            &filter_resources(b, is_lock_resource),
        )
    }

    pub fn same_atomic_object(&self, a: &ResourceSet, b: &ResourceSet) -> ResourceAliasKind {
        compare_resource_sets(
            &filter_resources(a, |resource| {
                matches!(resource.kind(), ResourceKind::Atomic(_))
            }),
            &filter_resources(b, |resource| {
                matches!(resource.kind(), ResourceKind::Atomic(_))
            }),
        )
    }

    pub fn same_channel(&self, a: &ResourceSet, b: &ResourceSet) -> ResourceAliasKind {
        let a_channels = channel_resources(a);
        let b_channels = channel_resources(b);
        compare_resource_sets(&a_channels, &b_channels)
    }

    /// Analyze a set of mono items using bottom-up call-graph order.
    ///
    /// Builds a [`CallGraph`] from `mono_items`, then analyzes each
    /// function body, storing the results in a [`CrateResourceFlow`].
    /// Leaf functions (no callees) are analyzed first so that callers
    /// can eventually consume callee summaries.
    pub fn analyze_crate(&self, mono_items: &[Instance]) -> CrateResourceFlow {
        use crate::analysis::CallGraph;

        let mut callgraph = CallGraph::default();
        callgraph.analyze(mono_items);

        let mut result = CrateResourceFlow::default();

        // Simple topological-ish order: iterate over analyzed instances.
        // A proper post-order would require computing SCCs, but for now
        // the single-pass-per-function fixpoint handles recursion safely.
        for instance in &callgraph.analyzed {
            let name = instance.name();
            if let Some(body) = instance.body() {
                let flow = self.analyze_body(&name, &body);
                result.flows.insert(name, flow);
            }
        }

        result
    }

    pub fn analyze_body(&self, function: &str, body: &Body) -> LocalResourceFlow {
        let cfg = ControlFlowGraph::new(body);
        let locals = body.locals();
        let mut flow = LocalResourceFlow::new();
        seed_argument_resources(function, body, &mut flow);

        let mut worklist = VecDeque::from([cfg.entry]);
        let mut visited = vec![false; body.blocks.len()];
        let mut iterations = 0usize;
        let iteration_budget = body.blocks.len().saturating_mul(64).max(1024);

        while let Some(bb) = worklist.pop_front() {
            iterations += 1;
            if bb >= body.blocks.len() {
                continue;
            }

            let before_size = flow.state_size();
            let first_visit = !visited[bb];
            visited[bb] = true;

            let block = &body.blocks[bb];
            for (stmt_idx, stmt) in block.statements.iter().enumerate() {
                let loc = MirLocation::from_statement(bb, stmt_idx);
                flow.set_current_span(stmt.span.diagnostic());
                match &stmt.kind {
                    StatementKind::Assign(dst, rvalue) => {
                        self.process_assignment(function, loc, locals, &mut flow, dst, rvalue);
                    }
                    // This resource analysis is a monotone may-analysis over
                    // resource identities. Killing borrow facts globally here
                    // makes loop bodies oscillate and is unsound without
                    // per-block state, so StorageDead is intentionally ignored.
                    StatementKind::StorageDead(_) => {}
                    StatementKind::SetDiscriminant { .. }
                    | StatementKind::FakeRead(_, _)
                    | StatementKind::StorageLive(_)
                    | StatementKind::Retag(_, _)
                    | StatementKind::PlaceMention(_)
                    | StatementKind::AscribeUserType { .. }
                    | StatementKind::Coverage(_)
                    | StatementKind::Intrinsic(_)
                    | StatementKind::ConstEvalCounter
                    | StatementKind::Nop => {}
                }
            }

            flow.set_current_span(block.terminator.span.diagnostic());
            self.process_terminator(
                function,
                MirLocation::from_terminator(bb),
                locals,
                &mut flow,
                &block.terminator.kind,
            );

            if first_visit || flow.state_size() != before_size {
                let mut successors = cfg.successors(bb);
                successors.sort_unstable();
                for successor in successors {
                    if successor < body.blocks.len() {
                        worklist.push_back(successor);
                    }
                }
            }

            if iterations > iteration_budget {
                flow.warnings
                    .push(super::warning::ResourceWarning::UnsupportedMir {
                        loc: MirLocation::from_terminator(bb),
                        form: "worklist".to_string(),
                        reason: "resource worklist exceeded iteration budget".to_string(),
                    });
                break;
            }
        }
        flow
    }

    pub fn summarize_shared_method(
        &self,
        adt_path: &str,
        method: &str,
        flow: &LocalResourceFlow,
    ) -> SharedMethodSummary {
        let mut summary = SharedMethodSummary::shared(method);
        for op in &flow.operations {
            for resource in &op.resources {
                if matches!(
                    &resource.origin(),
                    ResourceOrigin::StructField {
                        adt_path: resource_adt,
                        ..
                    } if resource_adt == adt_path
                ) {
                    summary.accesses.push(ResourceAccess {
                        place: op.receiver.clone(),
                        resource: resource.clone(),
                        operation: op.kind.clone(),
                    });
                    if matches!(
                        op.kind,
                        ResourceOperationKind::Lock
                            | ResourceOperationKind::TryLock
                            | ResourceOperationKind::RwRead
                            | ResourceOperationKind::RwWrite
                    ) {
                        summary.lock_sequence.push(resource.clone());
                    }
                    if matches!(
                        op.kind,
                        ResourceOperationKind::AtomicLoad
                            | ResourceOperationKind::AtomicStore
                            | ResourceOperationKind::AtomicSwap
                            | ResourceOperationKind::AtomicCompareExchange
                            | ResourceOperationKind::AtomicFetchAdd
                            | ResourceOperationKind::AtomicFetchSub
                            | ResourceOperationKind::AtomicFetchAnd
                            | ResourceOperationKind::AtomicFetchOr
                            | ResourceOperationKind::AtomicFetchXor
                    ) {
                        summary.atomic_ops.push(op.clone());
                    }
                    if matches!(
                        op.kind,
                        ResourceOperationKind::Send
                            | ResourceOperationKind::Recv
                            | ResourceOperationKind::TryRecv
                    ) {
                        summary.channel_ops.push(op.clone());
                    }
                }
            }
        }
        summary
    }

    pub fn summarize_adt(
        &self,
        adt_path: &str,
        methods: Vec<SharedMethodSummary>,
    ) -> AdtConcurrencySummary {
        let mut summary = AdtConcurrencySummary::new(adt_path);
        summary.sync_assumption = if methods
            .iter()
            .any(|method| method.receiver_kind == ReceiverKind::SharedSelf)
        {
            super::summary::SyncAssumption::AssumedSyncBecauseSharedMethods
        } else {
            super::summary::SyncAssumption::Unknown
        };
        summary.resource_fields = self
            .structs
            .resources_for_adt(adt_path)
            .into_iter()
            .cloned()
            .collect();
        summary.shared_methods = methods;
        summary.detect_lock_order_risks();
        summary
    }

    fn process_assignment(
        &self,
        function: &str,
        loc: MirLocation,
        locals: &[LocalDecl],
        flow: &mut LocalResourceFlow,
        dst: &Place,
        rvalue: &Rvalue,
    ) {
        let dst_place = AbstractPlace::from_mir_place(dst);
        match rvalue {
            Rvalue::Use(operand) => {
                if let Some(src) = operand_place(operand) {
                    flow.copy_place(dst_place, &src);
                }
            }
            Rvalue::CopyForDeref(place) => {
                flow.copy_place(dst_place, &AbstractPlace::from_mir_place(place));
            }
            Rvalue::Ref(_, _, place) | Rvalue::AddressOf(_, place) => {
                if dst.projection.is_empty() {
                    flow.borrow_place(dst.local, AbstractPlace::from_mir_place(place));
                } else {
                    flow.copy_place(dst_place, &AbstractPlace::from_mir_place(place));
                }
            }
            Rvalue::Aggregate(kind, operands) => {
                let fields: Vec<_> = operands.iter().filter_map(operand_place).collect();
                if matches!(kind, AggregateKind::Closure(_, _)) {
                    flow.closure_aggregate(loc, dst_place, &fields);
                } else {
                    flow.aggregate_fields(dst_place, &fields);
                }
            }
            Rvalue::ThreadLocalRef(item) => {
                let def_path = item.name();
                let ty = format!("{:?}", item.ty());
                let resource = self.globals.get_or_unknown_static(&def_path, &ty);
                flow.insert_direct(dst_place, resource);
            }
            Rvalue::Cast(_, operand, _)
            | Rvalue::UnaryOp(_, operand)
            | Rvalue::Repeat(operand, _)
            | Rvalue::ShallowInitBox(operand, _) => {
                if let Some(src) = operand_place(operand) {
                    flow.copy_place(dst_place, &src);
                }
            }
            Rvalue::BinaryOp(_, left, right) | Rvalue::CheckedBinaryOp(_, left, right) => {
                if let Some(src) = operand_place(left) {
                    flow.copy_place(dst_place.clone(), &src);
                }
                if let Some(src) = operand_place(right) {
                    flow.copy_place(dst_place, &src);
                }
            }
            Rvalue::Len(_) | Rvalue::Discriminant(_) => {}
        }

        let dst_place = AbstractPlace::from_mir_place(dst);
        if !has_raw_resource_fact(flow, &dst_place)
            && let Ok(ty) = dst.ty(locals)
        {
            let ty_string = format!("{ty:?}");
            if let Some(kind) = classify_resource_kind_by_name(&ty_string) {
                let resource = ResourceId::new(
                    kind,
                    ResourceOrigin::Unknown {
                        ty: ty_string,
                        reason: "resource-like assignment without constructor summary".to_string(),
                    },
                    Confidence::Heuristic,
                );
                flow.insert_contained(dst_place, resource);
            }
        }
        let _ = function;
    }

    fn process_terminator(
        &self,
        function: &str,
        loc: MirLocation,
        locals: &[LocalDecl],
        flow: &mut LocalResourceFlow,
        terminator: &TerminatorKind,
    ) {
        match terminator {
            TerminatorKind::Call {
                func,
                args,
                destination,
                ..
            } => {
                let callee = callee_name(func, locals).unwrap_or_else(|| "<unknown>".to_string());
                let arg_places: Vec<_> = args.iter().filter_map(operand_place).collect();
                let dest = AbstractPlace::from_mir_place(destination);
                flow.record_method_call(loc, callee.clone(), arg_places.first().cloned());
                self.apply_call_summary(
                    function,
                    loc,
                    locals,
                    flow,
                    &callee,
                    args,
                    &arg_places,
                    dest,
                );
            }
            TerminatorKind::Return => {
                let ret = AbstractPlace::Local(rustc_public::mir::RETURN_LOCAL);
                for resource in flow.resources_of(&ret) {
                    flow.record_escape(loc, resource, EscapeKind::Returned);
                }
            }
            TerminatorKind::Drop { place, .. } => {
                let dropped = AbstractPlace::from_mir_place(place);
                let resources = flow.guard_sources_of(&dropped);
                if !resources.is_empty() {
                    flow.record_operation(
                        loc,
                        ResourceOperationKind::UnlockByDrop,
                        dropped,
                        resources,
                    );
                }
            }
            _ => {}
        }
    }

    fn apply_call_summary(
        &self,
        function: &str,
        loc: MirLocation,
        locals: &[LocalDecl],
        flow: &mut LocalResourceFlow,
        callee: &str,
        args: &[Operand],
        arg_places: &[AbstractPlace],
        dest: AbstractPlace,
    ) {
        if let Some(kind) = kind_from_constructor_name(callee) {
            let ty = dest_ty_string(&dest, locals).unwrap_or_else(|| callee.to_string());
            flow.create_local_resource(function, loc, ty, kind, dest);
            return;
        }

        if callee.contains("mpsc") && callee.contains("channel") {
            flow.create_channel(function, loc, dest, classify_channel_kind(callee));
            return;
        }

        if is_resource_wrapper_new(callee) {
            if let Some(src) = arg_places.first() {
                flow.wrap_resource(dest, src);
            }
            return;
        }

        if is_clone(callee) {
            if let Some(src) = arg_places.first() {
                flow.clone_resource_handle(dest, src);
            }
            return;
        }

        if is_unwrap_or_expect(callee) {
            if let Some(src) = arg_places.first() {
                flow.unwrap_result(dest, src);
            }
            return;
        }

        if is_deref(callee) {
            if let Some(src) = arg_places.first()
                && let Some(ty) = dest_ty_string(&dest, locals)
                && let Some(kind) = classify_contained_resource_kind_by_name(&ty)
            {
                let receiver = flow.resolve_place(src);
                let resource =
                    self.resource_for_receiver(function, loc, locals, &receiver, ty, kind);
                flow.insert_contained(dest, resource);
            }
            return;
        }

        if let Some(kind) = lock_operation_kind(callee) {
            if let Some(receiver) = arg_places.first() {
                let resolved = flow.resolve_place(receiver);
                if flow.resources_of(&resolved).is_empty() {
                    if let Some(resource) =
                        self.infer_receiver_resource(function, loc, locals, &args[0], &resolved)
                    {
                        flow.insert_contained(resolved, resource);
                    }
                }
                flow.lock_operation(loc, kind, receiver.clone(), dest);
            }
            return;
        }

        if let Some(kind) = atomic_operation_kind(callee) {
            if let Some(receiver) = arg_places.first() {
                flow.atomic_operation(loc, kind, receiver.clone());
            }
            return;
        }

        if let Some(kind) = channel_operation_kind(callee) {
            if let Some(receiver) = arg_places.first() {
                let receiver = flow.resolve_place(receiver);
                let resources = flow.resources_of(&receiver);
                flow.record_operation(loc, kind, receiver, resources);
            }
            return;
        }

        if callee.contains("thread") && callee.contains("spawn") {
            if let Some(closure) = arg_places.first() {
                flow.thread_spawn(loc, closure.clone());
            }
            return;
        }

        let has_resources = arg_places
            .iter()
            .any(|arg| !flow.resources_of(arg).is_empty());
        if has_resources {
            flow.unknown_call(loc, callee, arg_places);
        }
        if !has_raw_resource_fact(flow, &dest)
            && let Some(ty) = dest_ty_string(&dest, locals)
        {
            if classify_resource_kind_by_name(&ty).is_some() {
                flow.insert_direct(
                    dest,
                    ResourceId::unknown(ty, format!("unknown return from {callee}")),
                );
            }
        }
        let _ = args;
    }

    fn infer_receiver_resource(
        &self,
        function: &str,
        loc: MirLocation,
        locals: &[LocalDecl],
        arg: &Operand,
        receiver: &AbstractPlace,
    ) -> Option<ResourceId> {
        let ty = operand_ty_string(arg, locals)?;
        let kind = classify_contained_resource_kind_by_name(&ty)?;
        Some(self.resource_for_receiver(function, loc, locals, receiver, ty, kind))
    }

    fn resource_for_receiver(
        &self,
        function: &str,
        loc: MirLocation,
        locals: &[LocalDecl],
        receiver: &AbstractPlace,
        ty: String,
        kind: super::resource::ResourceKind,
    ) -> ResourceId {
        if let Some(field_path) = receiver.field_path_from_self(1) {
            if let Some(adt_path) = self_arg_adt_path(locals) {
                return ResourceId::new(
                    kind,
                    ResourceOrigin::StructField {
                        adt_path,
                        field_path,
                        field_ty: ty,
                    },
                    Confidence::Inferred,
                );
            }
        }

        ResourceId::new(
            kind,
            ResourceOrigin::Local {
                function: function.to_string(),
                loc,
                ty,
            },
            Confidence::Inferred,
        )
    }
}

fn seed_argument_resources(function: &str, body: &Body, flow: &mut LocalResourceFlow) {
    for (local, decl) in body.local_decls().take(body.arg_locals().len() + 1).skip(1) {
        let ty = format!("{:?}", decl.ty);
        if let Some(kind) = classify_resource_kind_by_name(&ty) {
            flow.insert_contained(
                AbstractPlace::Local(local),
                ResourceId::new(
                    kind,
                    ResourceOrigin::Argument {
                        function: function.to_string(),
                        local,
                        ty,
                    },
                    Confidence::Heuristic,
                ),
            );
        }
    }
}

fn operand_place(operand: &Operand) -> Option<AbstractPlace> {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => Some(AbstractPlace::from_mir_place(place)),
        Operand::Constant(_) | Operand::RuntimeChecks(_) => None,
    }
}

fn has_raw_resource_fact(flow: &LocalResourceFlow, place: &AbstractPlace) -> bool {
    flow.direct.get(place).is_some_and(|set| !set.is_empty())
        || flow.contained.get(place).is_some_and(|set| !set.is_empty())
        || flow.guards.get(place).is_some_and(|set| !set.is_empty())
}

fn filter_resources(resources: &ResourceSet, keep: impl Fn(&ResourceId) -> bool) -> ResourceSet {
    resources
        .iter()
        .filter(|resource| keep(resource))
        .cloned()
        .collect()
}

fn is_lock_resource(resource: &ResourceId) -> bool {
    matches!(resource.kind(), ResourceKind::Mutex | ResourceKind::RwLock)
}

fn channel_resources(resources: &ResourceSet) -> ResourceSet {
    resources
        .iter()
        .filter(|resource| matches!(resource.kind(), ResourceKind::Channel(_)))
        .cloned()
        .collect()
}

fn callee_name(func: &Operand, locals: &[LocalDecl]) -> Option<String> {
    let func_ty = func.ty(locals).ok()?;
    match func_ty.kind() {
        TyKind::RigidTy(RigidTy::FnDef(def, args)) => Instance::resolve(def, &args)
            .map(|instance| instance.name())
            .ok()
            .or_else(|| Some(format!("{def:?}"))),
        _ => Some(format!("{func_ty:?}")),
    }
}

fn dest_ty_string(dest: &AbstractPlace, locals: &[LocalDecl]) -> Option<String> {
    match dest {
        AbstractPlace::Local(local) => locals.get(*local).map(|decl| format!("{:?}", decl.ty)),
        _ => None,
    }
}

fn operand_ty_string(operand: &Operand, locals: &[LocalDecl]) -> Option<String> {
    Some(format!("{:?}", operand.ty(locals).ok()?))
}

fn is_resource_wrapper_new(name: &str) -> bool {
    (name.contains("Arc") || name.contains("Rc") || name.contains("Box")) && name.contains("new")
}

fn is_clone(name: &str) -> bool {
    name.contains("clone") || name.contains("Clone")
}

fn is_unwrap_or_expect(name: &str) -> bool {
    name.contains("unwrap") || name.contains("expect")
}

fn is_deref(name: &str) -> bool {
    name.rsplit("::").next() == Some("deref")
}

fn classify_contained_resource_kind_by_name(ty: &str) -> Option<super::resource::ResourceKind> {
    classify_resource_kind_by_name(ty).or_else(|| {
        if ty.contains("RwLock") {
            Some(super::resource::ResourceKind::RwLock)
        } else if ty.contains("Mutex") {
            Some(super::resource::ResourceKind::Mutex)
        } else if ty.contains("Atomic") {
            Some(super::resource::ResourceKind::Atomic(
                super::classifier::classify_atomic_kind(ty),
            ))
        } else {
            None
        }
    })
}

fn self_arg_adt_path(locals: &[LocalDecl]) -> Option<String> {
    let ty = format!("{:?}", locals.get(1)?.ty);
    type_head_name(&ty).map(ToString::to_string)
}

fn type_head_name(ty: &str) -> Option<&str> {
    ty.split_once("name: \"")
        .and_then(|(_, after_name)| after_name.split_once('"').map(|(name, _)| name))
}

fn lock_operation_kind(name: &str) -> Option<ResourceOperationKind> {
    if is_method(name, "try_lock") {
        Some(ResourceOperationKind::TryLock)
    } else if is_method(name, "lock") && name.contains("Mutex") {
        Some(ResourceOperationKind::Lock)
    } else if is_method(name, "try_read") {
        Some(ResourceOperationKind::TryLock)
    } else if is_method(name, "try_write") {
        Some(ResourceOperationKind::TryLock)
    } else if is_method(name, "read") && name.contains("RwLock") {
        Some(ResourceOperationKind::RwRead)
    } else if is_method(name, "write") && name.contains("RwLock") {
        Some(ResourceOperationKind::RwWrite)
    } else {
        None
    }
}

fn is_method(name: &str, method: &str) -> bool {
    name.rsplit("::").next() == Some(method)
}

fn atomic_operation_kind(name: &str) -> Option<ResourceOperationKind> {
    if !name.contains("Atomic") {
        return None;
    }
    if name.contains("compare_exchange") {
        Some(ResourceOperationKind::AtomicCompareExchange)
    } else if name.contains("fetch_add") {
        Some(ResourceOperationKind::AtomicFetchAdd)
    } else if name.contains("fetch_sub") {
        Some(ResourceOperationKind::AtomicFetchSub)
    } else if name.contains("fetch_and") {
        Some(ResourceOperationKind::AtomicFetchAnd)
    } else if name.contains("fetch_or") {
        Some(ResourceOperationKind::AtomicFetchOr)
    } else if name.contains("fetch_xor") {
        Some(ResourceOperationKind::AtomicFetchXor)
    } else if name.contains("swap") {
        Some(ResourceOperationKind::AtomicSwap)
    } else if name.contains("store") {
        Some(ResourceOperationKind::AtomicStore)
    } else if name.contains("load") {
        Some(ResourceOperationKind::AtomicLoad)
    } else {
        None
    }
}

fn channel_operation_kind(name: &str) -> Option<ResourceOperationKind> {
    if name.contains("send") {
        Some(ResourceOperationKind::Send)
    } else if name.contains("try_recv") {
        Some(ResourceOperationKind::TryRecv)
    } else if name.contains("recv") {
        Some(ResourceOperationKind::Recv)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::analysis::resource::resource::{AtomicKind, ChannelKind};

    fn loc(stmt: usize) -> MirLocation {
        MirLocation::from_statement(0, stmt)
    }

    fn local_resource(kind: ResourceKind, stmt: usize) -> ResourceId {
        ResourceId::new(
            kind,
            ResourceOrigin::Local {
                function: "crate::f".to_string(),
                loc: loc(stmt),
                ty: "resource".to_string(),
            },
            Confidence::Inferred,
        )
    }

    #[test]
    fn top_level_queries_compare_resource_classes() {
        let analysis = ResourceIdentityAnalysis::new();
        let lock = local_resource(ResourceKind::Mutex, 1);
        let atomic = local_resource(ResourceKind::Atomic(AtomicKind::Bool), 2);
        let left = HashSet::from([lock.clone(), atomic.clone()]);
        let right = HashSet::from([lock, atomic.clone()]);

        assert_eq!(
            analysis.same_resource(&left, &right),
            ResourceAliasKind::MaySame
        );
        assert_eq!(
            analysis.same_lock_object(&left, &right),
            ResourceAliasKind::MustSame
        );
        assert_eq!(
            analysis.same_atomic_object(&left, &right),
            ResourceAliasKind::MustSame
        );
    }

    #[test]
    fn top_level_channel_query_ignores_non_channel_resources() {
        let analysis = ResourceIdentityAnalysis::new();
        let lock = local_resource(ResourceKind::Mutex, 1);
        let channel = local_resource(ResourceKind::Channel(ChannelKind::StdMpsc), 2);
        let left = HashSet::from([lock, channel.clone()]);
        let right = HashSet::from([channel]);

        assert_eq!(
            analysis.same_channel(&left, &right),
            ResourceAliasKind::MustSame
        );
    }
}
