//! The document passes a build applies to every flattened system it compiles
//! (esm-libraries-spec §2.5.14): `power_lowering`, then `simplification`, in
//! registry order, each under the build's switch.
//!
//! A Problem build opens a [`Scope`] with its switches; every build-owned
//! flattening site ([`flatten_for_build`], [`transformed_copy`]) then applies
//! the passes the switches turn on, and the scope remembers, per pass, the
//! most it fired in one flattened system (a build flattens its document more
//! than once, and some of those systems are parts of the whole). A program
//! built later from the Problem applies the same passes with the Problem's
//! switches ([`apply`], [`apply_expr`]). Public flattening applies none.
//! `projection_pushdown` is a document pass too, but it rewrites the document
//! before flattening, so it is not run here.

use std::cell::Cell;

use crate::Expr;
use crate::flatten::FlattenedSystem;
use crate::passes::{Pass, PassCounts, PassSwitches};

/// The document passes that rewrite a flattened system, in registry order.
const ON_FLATTENED: [Pass; 2] = [Pass::PowerLowering, Pass::Simplification];

/// How often each pass of [`ON_FLATTENED`] fired.
pub(crate) type Fired = [usize; ON_FLATTENED.len()];

thread_local! {
    /// The switches of the build open on this thread, if one is.
    static SCOPE: Cell<Option<PassSwitches>> = const { Cell::new(None) };
    /// Per pass, the most it fired in one system flattened in the scope.
    static LAST_FIRED: Cell<Fired> = const { Cell::new([0; ON_FLATTENED.len()]) };
}

/// A Problem build's document-pass switches and counts. Only build-owned
/// flattening sites consult this scope.
pub(crate) struct Scope {
    previous: Option<PassSwitches>,
    previous_fired: Fired,
}

impl Scope {
    pub(crate) fn enter(switches: PassSwitches) -> Scope {
        Scope {
            previous: SCOPE.with(|s| s.replace(Some(switches))),
            previous_fired: LAST_FIRED.with(|c| c.replace([0; ON_FLATTENED.len()])),
        }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        SCOPE.with(|s| s.set(self.previous));
        LAST_FIRED.with(|c| c.set(self.previous_fired));
    }
}

/// Apply the passes `switches` turns on to `flat`, in order. Returns how
/// often each fired.
pub(crate) fn apply(flat: &mut FlattenedSystem, switches: PassSwitches) -> Fired {
    let mut fired = [0; ON_FLATTENED.len()];
    for (i, p) in ON_FLATTENED.into_iter().enumerate() {
        if switches.on(p) {
            fired[i] = match p {
                Pass::PowerLowering => crate::power_lowering::lower_flattened(flat),
                Pass::Simplification => crate::simplification::simplify_flattened(flat),
                _ => unreachable!("only the flattened-system passes are listed"),
            };
        }
    }
    fired
}

/// One expression a build adds to a flattened system after the passes ran
/// on it, rewritten by the passes `switches` turns on.
pub(crate) fn apply_expr(e: &Expr, switches: PassSwitches) -> Expr {
    let mut out = e.clone();
    for p in ON_FLATTENED {
        if switches.on(p) {
            out = match p {
                Pass::PowerLowering => crate::power_lowering::lower_expr(&out, &mut 0),
                Pass::Simplification => crate::simplification::simplify_expr(&out, &mut 0),
                _ => unreachable!("only the flattened-system passes are listed"),
            };
        }
    }
    out
}

fn note(fired: Fired) {
    LAST_FIRED.with(|c| {
        let mut last = c.get();
        for (l, f) in last.iter_mut().zip(fired) {
            *l = (*l).max(f);
        }
        c.set(last);
    });
}

/// A copy of `flat`, a system a caller flattened, with the passes of the open
/// build's scope applied, when a scope is open and some pass changed it.
pub(crate) fn transformed_copy(flat: &FlattenedSystem) -> Option<FlattenedSystem> {
    let switches = SCOPE.with(Cell::get)?;
    let mut copy = flat.clone();
    let fired = apply(&mut copy, switches);
    note(fired);
    fired.iter().any(|&n| n > 0).then_some(copy)
}

/// Flatten for a Problem build and apply its document passes before compiling.
/// Record deferred equation balance when `whole` identifies the complete
/// document for the build.
pub(crate) fn flatten_for_build(
    file: &crate::EsmFile,
    whole: bool,
) -> Result<FlattenedSystem, crate::flatten::FlattenError> {
    let mut flat = crate::flatten::flatten(file)?;
    if whole {
        crate::flatten::note_deferred_balance(file, &flat);
    }
    if let Some(switches) = SCOPE.with(Cell::get) {
        note(apply(&mut flat, switches));
    }
    Ok(flat)
}

/// Note in `counts`, for every pass of this module that `switches` turns on,
/// the most it fired in one system flattened on this thread since the scope
/// opened.
pub(crate) fn note_fired(counts: &mut PassCounts, switches: PassSwitches) {
    let last = LAST_FIRED.with(Cell::get);
    for (i, p) in ON_FLATTENED.into_iter().enumerate() {
        if switches.on(p) {
            counts.note(p, last[i]);
        }
    }
}
