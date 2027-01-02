//! The slabs of function contexts whose calls return their result and are
//! done with: the calls of a CONST or SEGMENT section, which runs again only
//! when the parameters or the forcing change (see `interp::keeps_frames`).
//!
//! Such a context stays allocated between its runs, but its slab does not
//! belong to it: [`take`] lends it one for a run and [`give`] takes it back,
//! with no value in it kept. So a thread holds as many slabs as contexts
//! were running at once on it, however many functions its programs call, and
//! a run after the first makes no allocator call.
//!
//! A slab lent holds whatever its last borrower left. A test build fills it
//! with values no program computes first, so an instruction that relied on a
//! new slab being zero, or on a value of an earlier run, changes a result.

use std::cell::RefCell;

/// The most elements of a new slab kept from a program's first priming. A
/// program built to run once (a regridding evaluated at build time) may need
/// gigabytes, which no later run would use. A slab lent to a program that
/// has primed before is kept whatever its size.
pub(super) const FIRST_KEPT: usize = 1 << 20;

thread_local! {
    /// The slabs this thread is not using.
    static FREE: RefCell<Vec<Vec<f64>>> = const { RefCell::new(Vec::new()) };
}

/// A slab of at least `len` elements, of any values: the smallest free one
/// that is large enough, else a new one in place of the largest free one.
/// The flag says whether the slab was already pooled.
pub(super) fn take(len: usize) -> (Vec<f64>, bool) {
    if len == 0 {
        return (Vec::new(), false);
    }
    let free = FREE.try_with(|f| {
        let mut f = f.borrow_mut();
        let fits = (0..f.len())
            .filter(|&k| f[k].len() >= len)
            .min_by_key(|&k| f[k].len());
        let k = fits.or_else(|| (0..f.len()).max_by_key(|&k| f[k].len()))?;
        Some(f.swap_remove(k))
    });
    let mut slab = free.ok().flatten().unwrap_or_default();
    let reused = slab.len() >= len;
    if !reused {
        drop(slab);
        slab = vec![0.0; len];
    }
    spoil(&mut slab);
    (slab, reused)
}

/// Keep large slabs if already pooled or the borrower primes repeatedly.
pub(super) fn give(slab: Vec<f64>, keep_large: bool) {
    if slab.is_empty() || !(keep_large || slab.len() <= FIRST_KEPT) {
        return;
    }
    // At thread exit the list may be gone; the slab is then freed.
    let _ = FREE.try_with(|f| f.borrow_mut().push(slab));
}

/// In a test build, fill `slab` with values that no run may read: NaN and an
/// integer past any subscript.
#[inline]
pub(super) fn spoil(slab: &mut [f64]) {
    if cfg!(test) {
        for (k, v) in slab.iter_mut().enumerate() {
            *v = if k % 2 == 0 { f64::NAN } else { 9.0e15 };
        }
    }
}

#[cfg(test)]
pub(in crate::simulate_array::tape) fn free_lens() -> Vec<usize> {
    FREE.with(|f| f.borrow().iter().map(Vec::len).collect())
}

#[cfg(test)]
pub(in crate::simulate_array::tape) fn clear() {
    FREE.with(|f| f.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::super::{FuncFrames, RETURNS};
    use super::*;
    use crate::simulate_array::tape::{
        batch_tests::many_lookups,
        test_support::{compile, superop_cfg},
    };
    use std::{collections::HashSet, sync::Arc};

    fn frames() -> FuncFrames {
        let compiled = compile(many_lookups(16, true, false));
        let prog = compiled
            .build_tape_opts(&HashSet::new(), Some(superop_cfg()))
            .0
            .unwrap();
        FuncFrames::new(&prog.funcs[0], true)
    }

    #[test]
    fn nested_priming_returns_each_context_once() {
        let template = Arc::clone(&frames().ctx.prog);
        for depth in [4, 16, 32] {
            RETURNS.set(0);
            let mut child = None;
            for _ in 0..depth {
                let mut parent = Box::new(FuncFrames::new(&template, true));
                parent.primed = true;
                parent.ctx.exec.scratch.funcs.lent.push(child);
                parent.give_back(false);
                child = Some(parent);
            }
            assert_eq!(RETURNS.get(), depth);
        }
    }

    #[test]
    fn a_first_borrower_preserves_a_recurring_programs_large_slab() {
        clear();
        let mut ff = frames();
        let len = FIRST_KEPT + 1;
        give(vec![0.0; len], true);
        (ff.ctx.exec.slab, ff.pooled) = take(8);
        ff.give_back(false);
        let (_, reused) = take(len);
        assert!(reused);
    }

    #[test]
    fn the_smallest_slab_that_fits_is_lent_and_too_small_ones_are_replaced() {
        clear();
        give(vec![0.0; 8], false);
        give(vec![0.0; 32], false);
        give(vec![0.0; 16], false);
        let (a, _) = take(10);
        assert_eq!(a.len(), 16);
        assert!(a[0].is_nan() && a[1] == 9.0e15);
        // None fits: the largest free one goes.
        let (b, _) = take(40);
        assert_eq!(b.len(), 40);
        assert_eq!(free_lens(), [8]);
        assert!(take(0).0.is_empty());
        assert_eq!(free_lens(), [8]);
        clear();
    }

    #[test]
    fn a_large_slab_is_kept_only_for_a_program_that_runs_again() {
        clear();
        give(vec![0.0; FIRST_KEPT + 1], false);
        assert!(free_lens().is_empty());
        give(vec![0.0; FIRST_KEPT + 1], true);
        assert_eq!(free_lens(), [FIRST_KEPT + 1]);
        clear();
    }
}
