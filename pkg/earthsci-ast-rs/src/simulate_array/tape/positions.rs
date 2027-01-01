//! Element positions, held as arithmetic sequences where they are ones.
//!
//! A gather, a table read or a scatter whose positions are fixed names one
//! position per element. Most such lists are a few arithmetic sequences: a
//! row of a box, a value repeated over the lanes of a call, every n-th
//! element of a block. Held element by element they were the largest part of
//! what a call reads of its own program. A sequence takes the storage of
//! three elements whatever its length, and its elements are copied by a loop
//! that reads no positions.

/// `len` positions: `start`, `start + step`, ...
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seq {
    start: u32,
    len: u32,
    step: i32,
}

#[derive(Clone, Debug)]
enum Held {
    Seqs(Box<[Seq]>),
    Each(Box<[u32]>),
}

/// The position of each element of a box, in the box's order.
#[derive(Clone, Debug)]
pub(in crate::simulate_array::tape) struct Positions(Held);

/// The mean length from which sequences are read instead of the list: below
/// it their loops cost more than the positions they replace.
const MEAN_LEN: usize = 4;

/// How many elements of `at` its first sequence holds, and its step. Two
/// elements followed by a sequence that starts with the second of them are
/// not one: the first stands alone.
fn first_seq(at: &[u32]) -> (usize, i32) {
    let step = |k: usize| Some(i64::from(*at.get(k + 1)?) - i64::from(at[k]));
    let Some(s) = step(0).and_then(|s| i32::try_from(s).ok()) else {
        return (1, 0);
    };
    let mut n = 2;
    while step(n - 1) == Some(i64::from(s)) {
        n += 1;
    }
    if n == 2 && at.len() > 3 && step(1) == step(2) {
        return (1, 0);
    }
    (n, s)
}

impl Positions {
    pub(in crate::simulate_array::tape) fn of(at: Vec<u32>) -> Positions {
        let mut seqs = Vec::new();
        let mut rest = &at[..];
        while !rest.is_empty() {
            if (seqs.len() + 1) * MEAN_LEN > at.len() {
                return Positions(Held::Each(at.into()));
            }
            let (n, step) = first_seq(rest);
            seqs.push(Seq {
                start: rest[0],
                len: n as u32,
                step,
            });
            rest = &rest[n..];
        }
        Positions(Held::Seqs(seqs.into()))
    }

    /// `dst[k] = src[at[k]]`.
    ///
    /// # Safety
    /// Every position lies in `src`, `dst` holds one element per position,
    /// and the two do not overlap.
    #[inline(always)]
    pub(in crate::simulate_array::tape) unsafe fn read(&self, src: *const f64, mut dst: *mut f64) {
        match &self.0 {
            Held::Each(at) => {
                for (k, &p) in at.iter().enumerate() {
                    unsafe { *dst.add(k) = *src.add(p as usize) };
                }
            }
            Held::Seqs(seqs) => {
                for s in seqs {
                    let len = s.len as usize;
                    // SAFETY: the sequence's positions are among those the
                    // caller vouches for.
                    unsafe {
                        let from = src.add(s.start as usize);
                        match s.step {
                            1 => copy_run(from, dst, len),
                            0 => {
                                let v = *from;
                                for k in 0..len {
                                    *dst.add(k) = v;
                                }
                            }
                            step => {
                                for k in 0..len {
                                    *dst.add(k) = *from.offset(k as isize * step as isize);
                                }
                            }
                        }
                        dst = dst.add(len);
                    }
                }
            }
        }
    }

    /// `dst[at[k]] = src[k]`, in the order of `k`.
    ///
    /// # Safety
    /// As for [`Self::read`], with the two exchanged.
    #[inline(always)]
    pub(in crate::simulate_array::tape) unsafe fn write(&self, mut src: *const f64, dst: *mut f64) {
        match &self.0 {
            Held::Each(at) => {
                for (k, &p) in at.iter().enumerate() {
                    unsafe { *dst.add(p as usize) = *src.add(k) };
                }
            }
            Held::Seqs(seqs) => {
                for s in seqs {
                    let len = s.len as usize;
                    // SAFETY: as in `read`.
                    unsafe {
                        let to = dst.add(s.start as usize);
                        if s.step == 1 {
                            copy_run(src, to, len);
                        } else {
                            for k in 0..len {
                                *to.offset(k as isize * s.step as isize) = *src.add(k);
                            }
                        }
                        src = src.add(len);
                    }
                }
            }
        }
    }

    /// Every position, in order.
    pub(in crate::simulate_array::tape) fn list(&self) -> Vec<u32> {
        match &self.0 {
            Held::Each(at) => at.to_vec(),
            Held::Seqs(seqs) => (seqs.iter())
                .flat_map(|s| {
                    (0..i64::from(s.len))
                        .map(|k| (i64::from(s.start) + k * i64::from(s.step)) as u32)
                })
                .collect(),
        }
    }
}

/// Elements copied at a time by [`copy_run`].
const BLOCK: usize = 4;

/// Copy a run's elements, without the call a copy of unknown length makes.
///
/// # Safety
/// `src` and `dst` hold `len` elements and do not overlap.
#[inline(always)]
pub(in crate::simulate_array::tape) unsafe fn copy_run(src: *const f64, dst: *mut f64, len: usize) {
    let whole = len / BLOCK * BLOCK;
    for j in (0..whole).step_by(BLOCK) {
        unsafe {
            let x: [f64; BLOCK] = src.add(j).cast::<[f64; BLOCK]>().read();
            dst.add(j).cast::<[f64; BLOCK]>().write(x);
        }
    }
    for k in whole..len {
        unsafe { *dst.add(k) = *src.add(k) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lists of every kind: what they hold, how, and what a read and a write
    /// through them do, against the plain loops.
    #[test]
    fn positions_hold_and_move_what_their_list_names() {
        let n = 64;
        let cases: [(Vec<u32>, usize); 10] = [
            ((3..40).collect(), 1),
            (vec![7; 16], 1),
            ((0..10).map(|k| 60 - 6 * k).collect(), 1),
            ((0..8).chain(20..28).collect(), 2),
            ((0..16).map(|k| k / 8 * 5).collect(), 2),
            // One element before a sequence that does not hold it.
            ([50].into_iter().chain(0..7).collect(), 2),
            // Two positions written more than once: the later value stands.
            ((0..8).chain(4..12).collect(), 2),
            // Too short to earn a loop each.
            (vec![9, 1, 5, 2, 8, 0, 3, 3], 0),
            (vec![5], 0),
            (vec![], 0),
        ];
        let src: Vec<f64> = (0..n).map(|k| 100.0 + k as f64).collect();
        for (at, seqs) in cases {
            let p = Positions::of(at.clone());
            assert_eq!(p.list(), at);
            let held = match &p.0 {
                Held::Seqs(s) => s.len(),
                Held::Each(_) => 0,
            };
            assert_eq!(held, seqs, "{at:?}");
            let (mut a, mut b) = (vec![0.0; at.len()], vec![0.0; n]);
            // SAFETY: every position is below `n`.
            unsafe {
                p.read(src.as_ptr(), a.as_mut_ptr());
                p.write(src.as_ptr(), b.as_mut_ptr());
            }
            let mut want = vec![0.0; n];
            for (k, &i) in at.iter().enumerate() {
                assert_eq!(a[k], src[i as usize], "{at:?}");
                want[i as usize] = src[k];
            }
            assert_eq!(b, want, "{at:?}");
        }
    }

    /// A step no `i32` holds ends a sequence.
    #[test]
    fn a_step_too_wide_ends_a_sequence() {
        let far = u32::MAX - 8;
        let at: Vec<u32> = (0..8).chain(far..far + 8).chain(0..8).collect();
        let p = Positions::of(at.clone());
        assert!(matches!(&p.0, Held::Seqs(s) if s.len() == 3));
        assert_eq!(p.list(), at);
    }
}
