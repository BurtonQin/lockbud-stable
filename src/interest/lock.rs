/// A generic register for Lock-related types
///
/// # Examples
///
/// ```no_run
/// User define CustomMutex<T>
/// Related types: CustomMutexGuard<T, _>
/// Behavior:
/// lock: CustomMutex<T> -> Result<CustomMutexGuard<T, _>, _>
/// util: Result<CustomMutexGuard<T, _>, _> -> CustomMutexGuard<T, _>
/// unlock: drop(CustomMutexGuard<T, _>)
///
/// ```
use rustc_public::ty::RigidTy::Adt;
use rustc_public::ty::{AdtDef, Ty, TyKind};
/// Type of locks
/// 1. Lock: Mutex, RwLock
/// 2. LockGuard: MutexGuard, ReadLockGuard, WriteLockGuard
/// 3. func: lock(); drop(LockGuard)
// define a lock
// e.g., std::sync::Mutex

pub trait LockMatch {
    //
}

pub struct StdSyncMutex {
    lock_ty_matcher: Vec<String>,
}

impl StdSyncMutex {
    pub fn new(lock_ty_str: Vec<String>) -> Self {
        Self {
            lock_ty_matcher: lock_ty_str,
        }
    }

    pub fn match_lock_ty(&self, lock_ty_kind: &TyKind) -> bool {
        if let TyKind::RigidTy(Adt(AdtDef(def_id), args)) = lock_ty_kind {
            // eprintln!("kind: {:?}", lock_ty_kind);
            // eprintln!("name: {}", def_id.name());
            // eprintln!("trimmed_name: {}", def_id.trimmed_name());
            // if let Some(parent) = def_id.parent() {
            //     eprintln!("parent name: {}", parent.name());
            //     eprintln!("parent trimmed name: {}", parent.trimmed_name());
            // }
            if def_id.name() == "std::sync::Mutex" {
                eprintln!("{:?}", args);
                true
            } else {
                false
            }
        } else {
            false
        }
        // if lock_ty == self.lock_ty_matcher {
        //     true
        // } else {
        //     false
        // }
    }
}
