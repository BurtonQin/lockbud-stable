use rustc_public::mir::MirVisitor;
use rustc_public::mir::visit::Location;
use rustc_public::ty::Ty;
use rustc_public::visitor::Visitable;

#[derive(Default)]
pub struct TypeAnalyzer {
    // known: KnownDefs,
}

impl MirVisitor for TypeAnalyzer {
    fn visit_ty(&mut self, ty: &Ty, _location: Location) {
        // rigid
        eprintln!("{:?}", ty.kind());
        self.super_ty(ty);
        // Recurse into generic args, refs, tuples, fields, closure args, etc.
    }
}
