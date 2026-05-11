use crate::analysis::extension::MirLocation;
use rustc_public::CrateDef;
use rustc_public::error::Error;
use rustc_public::mir::AggregateKind;
use rustc_public::mir::Rvalue;
use rustc_public::mir::StatementKind;
use rustc_public::mir::mono::Instance;
use rustc_public::mir::mono::InstanceKind;
use rustc_public::mir::visit::Location;
use rustc_public::mir::{Body, LocalDecl, MirVisitor, Operand, Terminator, TerminatorKind};
use rustc_public::ty::ClosureKind;
use rustc_public::ty::{FnDef, RigidTy, Ty, TyKind};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default, Clone)]
pub struct CallGraph {
    pub edges: HashMap<Instance, HashSet<CallSite>>,
    pub analyzed: HashSet<Instance>,
    pub no_body: HashSet<Instance>,
}

impl CallGraph {
    pub fn analyze(&mut self, mono_items: &[Instance]) {
        let mut worklist = vec![];
        // init worklist with all mono items (not previously analyzed)
        for item in mono_items {
            if self.analyzed.contains(item) {
                continue;
            }
            worklist.push(*item);
        }
        while let Some(caller) = worklist.pop() {
            if self.analyzed.contains(&caller) {
                continue;
            }
            self.analyzed.insert(caller);
            if InstanceKind::Item != caller.kind {
                continue;
            }
            let Some(body) = caller.body() else {
                self.no_body.insert(caller);
                continue;
            };
            let locals = body.locals();
            let mut collector = BodyCallCollector::default();
            // eprintln!("{:?}", caller);
            collector.collect(&body, locals);
            for callsite in collector.callsites.iter() {
                if let CallKind::Static { callee } = callsite.kind {
                    if !self.analyzed.contains(&callee) {
                        // Only analyze local items
                        if callee.def.krate().is_local {
                            worklist.push(callee);
                        }
                    }
                }
            }
            self.edges
                .entry(caller)
                .or_default()
                .extend(collector.callsites.into_iter());
        }
    }
}

#[derive(Default, Debug)]
struct BodyCallCollector {
    callsites: Vec<CallSite>,
}

impl BodyCallCollector {
    fn collect<'a>(&mut self, body: &'a Body, locals: &'a [LocalDecl]) {
        for (bb, block) in body.blocks.iter().enumerate() {
            for (ii, stmt) in block.statements.iter().enumerate() {
                if let StatementKind::Assign(ref place, ref rvalue) = stmt.kind {
                    match rvalue {
                        Rvalue::Aggregate(
                            AggregateKind::Closure(closure_def, closure_args),
                            upvars,
                        ) => {
                            if let Ok(instance) = Instance::resolve_closure(
                                *closure_def,
                                &closure_args,
                                ClosureKind::FnOnce,
                            ) {
                                let location = MirLocation::from_statement(bb, ii);
                                // eprintln!("{:?} captures {:?}", instance, upvars);
                                self.callsites.push(CallSite {
                                    location,
                                    kind: CallKind::Static { callee: instance },
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            match block.terminator.kind {
                TerminatorKind::Call { ref func, .. } => {
                    let func_ty = func.ty(locals).unwrap();
                    let kind = match func_ty.kind() {
                        TyKind::RigidTy(RigidTy::FnDef(def, args)) => {
                            match Instance::resolve(def, &args) {
                                Ok(callee) => CallKind::Static { callee },
                                Err(_) => CallKind::UnresolvedStatic { def, func_ty },
                            }
                        }
                        TyKind::RigidTy(RigidTy::FnPtr(_)) => CallKind::FnPtr { func_ty: func_ty },
                        _ => CallKind::Unknown { func_ty },
                    };
                    let location = MirLocation::from_terminator(bb);
                    self.callsites.push(CallSite { location, kind });
                }
                TerminatorKind::Drop { ref place, .. } => {
                    let place_ty = place.ty(locals).unwrap();
                    let instance = Instance::resolve_drop_in_place(place_ty);
                    let kind = CallKind::Static { callee: instance };
                    let location = MirLocation::from_terminator(bb);
                    self.callsites.push(CallSite { location, kind });
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, Hash)]
pub struct CallSite {
    pub location: MirLocation,
    pub kind: CallKind,
}

impl PartialEq for CallSite {
    fn eq(&self, other: &Self) -> bool {
        self.location == other.location
    }
}

impl Eq for CallSite {}

#[derive(Clone, Hash)]
pub enum CallKind {
    // Static call
    Static { callee: Instance },

    // Function pointer call
    FnPtr { func_ty: Ty },

    // dyn Trait call / vtable call / closure object etc.
    Dynamic { func_ty: Ty },

    // Function-like operand but not recognized yet.
    Unknown { func_ty: Ty },

    // Instance::resulve failed.
    UnresolvedStatic { def: FnDef, func_ty: Ty },
}

impl std::fmt::Debug for CallKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallKind::Static { callee } => {
                write!(f, "Static {{ callee: {:?} }}", callee.def.def_id().name())
            }
            CallKind::FnPtr { func_ty } => write!(f, "FnPtr {{ func_ty: {:?} }}", func_ty),
            CallKind::Dynamic { func_ty } => write!(f, "Dynamic {{ func_ty: {:?} }}", func_ty),
            CallKind::Unknown { func_ty } => write!(f, "Unknown {{ func_ty: {:?} }}", func_ty),
            CallKind::UnresolvedStatic { def, func_ty } => write!(
                f,
                "UnresolvedStatic {{ def: {:?}, func_ty: {:?} }}",
                def, func_ty
            ),
        }
    }
}
