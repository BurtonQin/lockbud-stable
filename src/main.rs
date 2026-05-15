#![feature(rustc_private)]

extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_public;

mod analysis;
mod interest;

use rustc_public::mir::mono::Instance;
use rustc_public::mir::visit::Location;
use rustc_public::mir::{LocalDecl, MirVisitor, Terminator, TerminatorKind};
use rustc_public::run;
use rustc_public::ty::{AdtDef, RigidTy, Ty, TyKind};
use rustc_public::{CompilerError, CrateDef};
use std::collections::HashSet;
use std::env;
use std::io::stdout;
use std::ops::ControlFlow;
use std::process::ExitCode;

use analysis::CallGraph;
use analysis::resource::analysis::ResourceIdentityAnalysis;
use analysis::{ControlFlowGraph, DominatorAnalysis, PostDominatorAnalysis};
use rustc_public::visitor::{Visitable, Visitor};

use crate::interest::StdSyncMutex;
use analysis::TypeAnalyzer;

fn main() -> ExitCode {
    let rustc_args: Vec<String> = std::env::args().collect();
    // eprintln!("args: {:?}", rustc_args);
    let result = run!(&rustc_args, start_demo);

    match result {
        Ok(_) | Err(CompilerError::Skipped | CompilerError::Interrupted(_)) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

fn start_demo() -> ControlFlow<()> {
    let target_crate_name = env::var("TARGET_CRATE_NAME")
        .unwrap_or("intra".to_string())
        .replace("-", "_");
    let crate_name = rustc_public::local_crate().name;
    eprintln!("--- Analyzing crate: {crate_name} against {target_crate_name}");
    if crate_name != target_crate_name {
        return ControlFlow::Continue(());
    }
    // if let Some(entry_fn) = rustc_public::entry_fn()
    //     && let Some(body) = entry_fn.body()
    // {
    //     let cfg = ControlFlowGraph::new(&body);
    //     eprintln!("{:?}", cfg.exits);
    //     cfg.dump(&mut std::io::stderr()).ok();
    //     let dominator_analysis = DominatorAnalysis::new(&cfg);
    //     eprintln!("{}", dominator_analysis.dominates(0, 1));
    //     let postdominator_analysis = PostDominatorAnalysis::new(&cfg);
    //     eprintln!("{}", postdominator_analysis.post_dominates(0, 1));
    // }
    //

    if true {
        let crate_items = rustc_public::all_local_items();
        assert!(crate_items.len() > 0);
        let mut mono_items = vec![];
        for item in crate_items {
            // eprintln!("{}", item.name());
            // if item.requires_monomorphization() {
            //     continue;
            // }
            // eprintln!("{:?}", item);
            if let Ok(instance) = Instance::try_from(item) {
                eprintln!("instance {}", item.name());
                if instance.has_body() {
                    mono_items.push(instance.clone());
                    let mut type_analyzer = TypeAnalyzer::default();
                    if let Some(body) = instance.body() {
                        type_analyzer.visit_body(&body);
                    }

                    let resource_analysis = ResourceIdentityAnalysis::new();
                    if let Some(flow) = resource_analysis.analyze_instance(instance) {
                        if !flow.operations.is_empty() {
                            eprintln!("  resource operations: {}", flow.operations.len());
                            for op in &flow.operations {
                                eprintln!(
                                    "    {:?} at bb={} stmt={}",
                                    op.kind, op.loc.bb, op.loc.stmt
                                );
                            }
                        }
                        if !flow.escapes.is_empty() {
                            eprintln!("  resource escapes: {}", flow.escapes.len());
                            for esc in &flow.escapes {
                                eprintln!("    {:?} resource={:?}", esc.kind, esc.resource.origin);
                            }
                        }
                        if !flow.warnings.is_empty() {
                            for warning in &flow.warnings {
                                eprintln!("  warning: {:?}", warning);
                            }
                        }
                    }
                }
            } else {
                eprintln!("- {:?}: {:?}", item.name(), item.kind());
            }
        }

        // let entry_fn = rustc_public::entry_fn().unwrap();
        // let entry_instance = Instance::try_from(entry_fn).unwrap();
        // // analyze_instance(entry_instance);
        if false {
            let mut callgraph = CallGraph::default();
            callgraph.analyze(&mono_items);
            eprintln!("Call graph:");
            for (caller, callsites) in &callgraph.edges {
                eprintln!("- {:?}", caller.def.def_id().name());
                for callsite in callsites {
                    eprintln!("  -> {:?}", callsite.kind);
                }
            }
        }
    }
    ControlFlow::Break(())
}

fn lock_matcher() {}

// fn analyze_instance(instance: Instance) {
//     eprintln!("--- Analyzing instance: {}", instance.name());
//     eprintln!("  - Mangled name: {}", instance.mangled_name());
//     eprintln!("  - FnABI: {:?}", instance.fn_abi().unwrap());

//     let body = instance.body().unwrap();
//     let mut visitor = Visitor {
//         locals: body.locals(),
//         tys: Default::default(),
//         fn_calls: Default::default(),
//     };
//     visitor.visit_body(&body);
//     visitor
//         .tys
//         .iter()
//         .for_each(|ty| eprintln!("  - Visited: {ty}"));
//     visitor
//         .fn_calls
//         .iter()
//         .for_each(|instance| eprintln!("  - Call: {}", instance.name()));

//     body.dump(&mut stdout().lock(), &instance.name()).unwrap();
// }

// struct Visitor<'a> {
//     locals: &'a [LocalDecl],
//     tys: HashSet<Ty>,
//     fn_calls: HashSet<Instance>,
// }

// impl<'a> MirVisitor for Visitor<'a> {
//     fn visit_terminator(&mut self, term: &Terminator, _location: Location) {
//         match term.kind {
//             TerminatorKind::Call { ref func, .. } => {
//                 let op_ty = func.ty(self.locals).unwrap();
//                 let TyKind::RigidTy(RigidTy::FnDef(def, args)) = op_ty.kind() else {
//                     return;
//                 };
//                 self.fn_calls.insert(Instance::resolve(def, &args).unwrap());
//             }
//             _ => {}
//         }
//     }

//     fn visit_ty(&mut self, ty: &Ty, _location: Location) {
//         self.tys.insert(*ty);
//     }
// }
