//! One copy of each array-constant payload in the process.
//!
//! A payload the build computes ([`ProgramTables::const_data`]: a folded
//! build-time observed, an inline literal, a gather's kept positions) is
//! often the same in many programs: every document built from one model
//! folds the same constant observed, and every compiled function that binds
//! it holds it, laid out (transposed) for its caller. A large one, such as
//! a regridding's weights over a fine source grid, is then held once per
//! program, which over the documents of one model is gigabytes. The pool
//! keeps a weak reference to each payload it has seen, by its contents, and
//! hands an equal payload the one already held, so equal payloads share one
//! allocation for as long as any program holds it. Equal means equal bit
//! for bit: the pool never changes a value.
//!
//! The axis-reversed copy of a payload ([`transposed`]) is kept the same
//! way, by the payload it was made from, so a payload bound by many
//! functions of one build is transposed once.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, Weak};

/// Payloads shorter than this are not pooled: a lookup costs more than the
/// copy it saves.
const MIN_POOLED: usize = 1 << 12;

type Payload = Arc<Vec<f64>>;

#[derive(Default)]
struct Pool {
    /// By (length, hash of the bits): the payloads seen, weakly.
    by_content: HashMap<(usize, u64), Vec<Weak<Vec<f64>>>>,
    /// By the source payload and its shape: the transposed payload, weakly,
    /// with the source held weakly so its address is not reused meanwhile.
    transposed: HashMap<(usize, Vec<usize>), (Weak<Vec<f64>>, Weak<Vec<f64>>)>,
    /// Inserts since the last sweep of dead entries.
    since_sweep: usize,
}

static POOL: Mutex<Option<Pool>> = Mutex::new(None);

fn content_key(v: &[f64]) -> (usize, u64) {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for x in v {
        x.to_bits().hash(&mut h);
    }
    (v.len(), h.finish())
}

fn same_bits(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

impl Pool {
    fn sweep(&mut self) {
        self.since_sweep += 1;
        if self.since_sweep < 256 {
            return;
        }
        self.since_sweep = 0;
        self.by_content.retain(|_, v| {
            v.retain(|w| w.strong_count() > 0);
            !v.is_empty()
        });
        self.transposed
            .retain(|_, (src, out)| src.strong_count() > 0 && out.strong_count() > 0);
    }

    fn intern(&mut self, values: Payload) -> Payload {
        let key = content_key(&values);
        let held = self.by_content.entry(key).or_default();
        for w in held.iter() {
            if let Some(p) = w.upgrade() {
                if Arc::ptr_eq(&p, &values) || same_bits(&p, &values) {
                    return p;
                }
            }
        }
        held.push(Arc::downgrade(&values));
        self.sweep();
        values
    }
}

/// The pool's payload equal to `values` (bit for bit), or `values` itself,
/// which the pool then hands to later equal payloads.
pub(super) fn intern(values: Payload) -> Payload {
    if values.len() < MIN_POOLED {
        return values;
    }
    let mut g = POOL.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(Pool::default).intern(values)
}

/// `make(values)`, the axis-reversed copy of `values` over `shape`, made once
/// per payload and shape while both are held, and pooled by its contents.
pub(super) fn transposed(
    values: &Payload,
    shape: &[usize],
    make: impl FnOnce(&[f64]) -> Vec<f64>,
) -> Payload {
    if values.len() < MIN_POOLED {
        return Arc::new(make(values));
    }
    let key = (Arc::as_ptr(values) as usize, shape.to_vec());
    {
        let mut g = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = g.get_or_insert_with(Pool::default);
        if let Some((src, out)) = pool.transposed.get(&key) {
            // The weak source keeps its allocation, so a live one at this
            // address is this payload.
            if let (Some(s), Some(o)) = (src.upgrade(), out.upgrade()) {
                if Arc::ptr_eq(&s, values) {
                    return o;
                }
            }
        }
    }
    // Transposed outside the lock: it is the long part.
    let out = Arc::new(make(values));
    let mut g = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let pool = g.get_or_insert_with(Pool::default);
    let out = pool.intern(out);
    pool.transposed
        .insert(key, (Arc::downgrade(values), Arc::downgrade(&out)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_payloads_share_one_allocation() {
        let a = Arc::new((0..MIN_POOLED).map(|i| i as f64).collect::<Vec<_>>());
        let b = Arc::new((0..MIN_POOLED).map(|i| i as f64).collect::<Vec<_>>());
        let a = intern(a);
        let b = intern(b);
        assert!(Arc::ptr_eq(&a, &b));
        let mut c: Vec<f64> = (0..MIN_POOLED).map(|i| i as f64).collect();
        c[7] = -0.0 * c[7];
        // 7.0 vs -0.0 differ; a negative zero is not a zero bit for bit.
        let c = intern(Arc::new(c));
        assert!(!Arc::ptr_eq(&a, &c));
        let mut z: Vec<f64> = vec![0.0; MIN_POOLED];
        let zp = intern(Arc::new(z.clone()));
        z[0] = -0.0;
        let zn = intern(Arc::new(z));
        assert!(!Arc::ptr_eq(&zp, &zn));
        assert_eq!(zn[0].to_bits(), (-0.0f64).to_bits());
    }

    #[test]
    fn a_payload_is_transposed_once() {
        let a = Arc::new((0..2 * MIN_POOLED).map(|i| i as f64).collect::<Vec<_>>());
        let mut made = 0;
        let t1 = transposed(&a, &[2, MIN_POOLED], |v| {
            made += 1;
            v.iter().rev().copied().collect()
        });
        let t2 = transposed(&a, &[2, MIN_POOLED], |v| {
            made += 1;
            v.iter().rev().copied().collect()
        });
        assert_eq!(made, 1);
        assert!(Arc::ptr_eq(&t1, &t2));
        // Another shape of the same payload is another copy.
        let t3 = transposed(&a, &[MIN_POOLED, 2], |v| v.to_vec());
        assert!(!Arc::ptr_eq(&t1, &t3));
    }
}
