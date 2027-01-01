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

/// The most elements of a slab kept from a program's first priming. A
/// program built to run once (a regridding evaluated at build time) may need
/// gigabytes, which no later run would use. A slab lent to a program that
/// has primed before is kept whatever its size.
pub(super) const FIRST_KEPT: usize = 1 << 20;

thread_local! {
    /// The slabs this thread is not using.
    static FREE: RefCell<Vec<Vec<f64>>> = const { RefCell::new(Vec::new()) };
}

/// A slab of at least `len` elements, of any values: the smallest free one
/// that fits, else a new one replacing the largest free one only if we
/// will keep it. The flag records a previously retained large slab.
pub(super) fn take(len: usize, recurs: bool) -> (Vec<f64>, bool) {
    if len == 0 {
        return (Vec::new(), false);
    }
    let free = FREE.try_with(|f| {
        let mut f = f.borrow_mut();
        let fits = (0..f.len())
            .filter(|&k| f[k].len() >= len)
            .min_by_key(|&k| f[k].len());
        if fits.is_none() && !recurs && len > FIRST_KEPT {
            return None;
        }
        let k = fits.or_else(|| (0..f.len()).max_by_key(|&k| f[k].len()))?;
        Some(f.swap_remove(k))
    });
    let mut slab = free.ok().flatten().unwrap_or_default();
    let retained = slab.len() >= len && slab.len() > FIRST_KEPT;
    if slab.len() < len {
        drop(slab);
        slab = vec![0.0; len];
    }
    spoil(&mut slab);
    (slab, retained)
}

/// Take `slab` back. Keep large slabs for repeat borrowers or if already retained.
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
pub(in crate::simulate_array::tape) fn enlarge_free_slabs() {
    FREE.with(|f| {
        for slab in f.borrow_mut().iter_mut() {
            slab.resize(FIRST_KEPT + 1, 0.0);
        }
    });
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
    use super::*;

    #[test]
    fn the_smallest_slab_that_fits_is_lent_and_too_small_ones_are_replaced() {
        clear();
        give(vec![0.0; 8], false);
        give(vec![0.0; 32], false);
        give(vec![0.0; 16], false);
        let a = take(10, false).0;
        assert_eq!(a.len(), 16);
        assert!(a[0].is_nan() && a[1] == 9.0e15);
        // None fits: the largest free one goes.
        let b = take(40, false).0;
        assert_eq!(b.len(), 40);
        assert_eq!(free_lens(), [8]);
        assert!(take(0, false).0.is_empty());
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
