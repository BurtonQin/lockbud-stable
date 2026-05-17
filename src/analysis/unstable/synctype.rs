//! Analysis of whether a user-defined ADT type impls `Sync`.
//!
//! Useful for quick identification of types which may be shared across threads,
//! which are detection targets for potential concurrency issues.

use rustc_hir::def_id::DefId;
use rustc_middle::ty::{self, AdtDef, GenericArgs, ParamEnv, Ty, TyCtxt, TypingMode};
use rustc_public::{
    rustc_internal,
    ty::AdtDef as StableAdtDef,
    ty::{RigidTy as StableRigidTy, Ty as StableTy, TyKind as StableTyKind},
};
use rustc_trait_selection::{
    infer::TyCtxtInferExt,
    traits::{Obligation, ObligationCause, query::evaluate_obligation::InferCtxtExt},
};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub enum SyncKind {
    Auto,
    Manual,
    No,
}
#[derive(Debug, Clone, Default)]
pub struct SyncAdts {
    pub sync_adts: HashMap<StableAdtDef, SyncKind>,
}

impl SyncAdts {
    pub fn collect<'tcx>(tcx: TyCtxt<'tcx>) -> Option<Self> {
        let mut sync_adts = HashMap::new();
        let sync_def_id = tcx.lang_items().sync_trait()?;
        eprintln!("SyncDefId: {:?}", sync_def_id);
        for (adt, sync_kind) in collect_user_defined_sync_adts(tcx, sync_def_id) {
            let stable_adt = adt_to_stable_adt(tcx, adt);
            sync_adts.insert(stable_adt, sync_kind);
        }

        Some(Self { sync_adts })
    }

    pub fn sync_kind(&self, adt: StableAdtDef) -> SyncKind {
        self.sync_adts.get(&adt).copied().unwrap_or(SyncKind::No)
    }

    pub fn sync_kind_ty(&self, ty: StableTy) -> Option<SyncKind> {
        match ty.kind() {
            StableTyKind::RigidTy(StableRigidTy::Adt(adt, _args)) => Some(self.sync_kind(adt)),
            _ => None,
        }
    }
}

/// Return true if rustc can prove `ty: Sync` in `param_env`.
///
/// This does not distinguish manual Sync from auto Sync. It answers the easier
/// and more useful question:
///
///     does this concrete `Ty<'tcx>` implement Sync?
///
pub fn ty_is_sync<'tcx>(
    tcx: TyCtxt<'tcx>,
    ty: Ty<'tcx>,
    param_env: ParamEnv<'tcx>,
    sync_def_id: DefId,
) -> bool {
    let trait_ref = ty::TraitRef::new(tcx, sync_def_id, [<Ty<'tcx> as Into<Ty>>::into(ty)]);
    let obligation = Obligation::new(tcx, ObligationCause::dummy(), param_env, trait_ref);
    let infcx = tcx.infer_ctxt().build(TypingMode::PostAnalysis);
    infcx.predicate_must_hold_modulo_regions(&obligation)
}

/// Return true if the identity type of this ADT implements `Sync`.
///
/// For:
///
/// ```ignore
/// struct Example<T> {
///     value: T,
/// }
/// ```
///
/// this checks `Example<T>: Sync` in `tcx.param_env(Example)`.
pub fn adt_identity_is_sync<'tcx>(
    tcx: TyCtxt<'tcx>,
    adt: AdtDef<'tcx>,
    sync_def_id: DefId,
) -> bool {
    let args = GenericArgs::identity_for_item(tcx, adt.did());
    let ty = Ty::new_adt(tcx, adt, args);
    let param_env = tcx.param_env(adt.did());
    ty_is_sync(tcx, ty, param_env, sync_def_id)
}

/// Collect all user-defined local ADTs whose identity type implements Sync.
pub fn collect_user_defined_sync_adts<'tcx>(
    tcx: TyCtxt<'tcx>,
    sync_def_id: DefId,
) -> Vec<(AdtDef<'tcx>, SyncKind)> {
    let mut result = Vec::new();
    let crate_items = tcx.hir_crate_items(());
    for item_id in crate_items.free_items() {
        let item = tcx.hir_item(item_id);
        if !item.is_adt() {
            continue;
        }
        let local_def_id = item.owner_id.def_id;
        let def_id = local_def_id.to_def_id();
        if !def_id.is_local() {
            continue;
        }

        let adt = tcx.adt_def(def_id);
        if has_manual_trait_impl_for_adt(tcx, def_id, sync_def_id) {
            result.push((adt, SyncKind::Manual));
        } else if adt_identity_is_sync(tcx, adt, sync_def_id) {
            result.push((adt, SyncKind::Auto));
        }
    }
    result
}

pub fn adt_to_middle_identity_ty<'tcx>(tcx: TyCtxt<'tcx>, adt: AdtDef<'tcx>) -> Ty<'tcx> {
    let args = GenericArgs::identity_for_item(tcx, adt.did());
    Ty::new_adt(tcx, adt, args)
}

pub fn adt_to_stable_identity_ty<'tcx>(tcx: TyCtxt<'tcx>, adt: AdtDef<'tcx>) -> StableTy {
    let ty = adt_to_middle_identity_ty(tcx, adt);
    rustc_internal::stable(ty)
}

pub fn adt_to_stable_adt<'tcx>(tcx: TyCtxt<'tcx>, adt: AdtDef<'tcx>) -> StableAdtDef {
    let stable_ty = adt_to_stable_identity_ty(tcx, adt);

    match stable_ty.kind() {
        StableTyKind::RigidTy(StableRigidTy::Adt(stable_adt, _args)) => stable_adt,
        other => panic!("expected stable ADT type, got {other:?}"),
    }
}

// //! Analysis of whether a user-defined ADT type impls `Sync`.
// //! Useful for quick identification of types which may be shared across threads,
// //! which are our detection targets for potential concurrency issues.
// use rustc_hir::def_id::DefId;
// use rustc_middle::ty::{self, AdtDef, GenericArgs, ParamEnv, Ty, TyCtxt, TypingMode};
// use rustc_public::{rustc_internal, ty::AdtDef as StableAdtDef};
// use rustc_trait_selection::{
//     infer::TyCtxtInferExt,
//     traits::{Obligation, ObligationCause, query::evaluate_obligation::InferCtxtExt},
// };
// use std::collections::HashSet;

// pub struct SyncAdts {
//     pub sync_adts: HashSet<StableAdtDef>,
// }

// impl SyncAdts {
//     //
// }

// pub fn ty_is_sync<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, param_env: ParamEnv<'tcx>) -> bool {
//     let Some(sync_def_id) = tcx.lang_items().sync_trait() else {
//         return false;
//     };

//     let trait_ref = ty::TraitRef::new(tcx, sync_def_id, [<Ty<'tcx> as Into<Ty>>::into(ty)]);

//     let obligation = Obligation::new(tcx, ObligationCause::dummy(), param_env, trait_ref);

//     let infcx = tcx.infer_ctxt().build(TypingMode::PostAnalysis);

//     infcx.predicate_must_hold_modulo_regions(&obligation)
// }

// pub fn adt_identity_is_sync<'tcx>(tcx: TyCtxt<'tcx>, adt: AdtDef<'tcx>) -> bool {
//     let args = GenericArgs::identity_for_item(tcx, adt.did());
//     let ty = Ty::new_adt(tcx, adt, args);
//     let param_env = tcx.param_env(adt.did());
//     ty_is_sync(tcx, ty, param_env)
// }

// pub fn collect_user_defined_sync_structs<'tcx>(tcx: TyCtxt<'tcx>) {
//     let trait_def_id = if let Some(sync_trait) = tcx.lang_items().sync_trait() {
//         eprintln!("Sync trait: {:?}", sync_trait);
//         sync_trait
//     } else {
//         eprintln!("Sync trait not found");
//         return;
//     };
//     let crate_items = tcx.hir_crate_items(());
//     for item_id in crate_items.free_items() {
//         let item = tcx.hir_item(item_id);
//         if !item.is_adt() {
//             continue;
//         }
//         let local_def_id = item.owner_id.def_id;
//         let def_id = local_def_id.to_def_id();
//         if !def_id.is_local() {
//             continue;
//         }
//         // let stable_adt_def = rustc_internal::stable(adt_def);

//         if has_manual_trait_impl_for_adt(tcx, trait_def_id, def_id) {
//             eprintln!("Manual trait impl found for: {:?}", def_id);
//         }
//         if adt_identity_is_sync(tcx, tcx.adt_def(def_id)) {
//             eprintln!("Auto trait impl found for: {:?}", def_id);
//         }

//         // let result = ty_is_sync(
//         //     tcx,
//         //     Ty::new_adt(
//         //         tcx,
//         //         tcx.adt_def(def_id),
//         //         GenericArgs::identity_for_item(tcx, def_id),
//         //     ),
//         //     tcx.param_env(def_id),
//         // );
//         // eprintln!("auto: {:?}", result);

//         // let internal_adt = tcx.adt_def(def_id);

//         // eprintln!("{:?}, {:?}", internal_adt, internal_adt.adt_kind());
//     }
// }
pub fn has_manual_trait_impl_for_adt<'tcx>(
    tcx: TyCtxt<'tcx>,
    trait_def_id: DefId,
    adt_def_id: DefId,
) -> bool {
    for impl_local_def_id in tcx.local_trait_impls(trait_def_id) {
        let impl_def_id = impl_local_def_id.to_def_id();

        let trait_ref = tcx.impl_trait_ref(impl_def_id).instantiate_identity();

        // This should already be `trait_def_id`, because we came from
        // `local_trait_impls(trait_def_id)`, but keep the check for safety.
        if trait_ref.def_id != trait_def_id {
            continue;
        }

        let self_ty = trait_ref.self_ty();

        if let ty::Adt(self_adt, _args) = self_ty.kind() {
            if self_adt.did() == adt_def_id {
                return true;
            }
        }
    }

    false
}
