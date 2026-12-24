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
//! The axis-reversed copy of a payload ([`transposed`]) is also shared
//! across builds while a program holds the output.

use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

/// Payloads shorter than this are not pooled: a lookup costs more than the
/// copy it saves.
const MIN_POOLED: usize = 1 << 12;
const MIN_SWEEP_INTERVAL: usize = 256;

type Payload = Arc<Vec<f64>>;
type WeakPayload = Weak<Vec<f64>>;
type TransposeKey = (u128, Vec<usize>);

struct Transpose {
    // Live source identities keep repeat lookups cheap across builds.
    sources: SmallVec<[WeakPayload; 1]>,
    output: WeakPayload,
}

#[derive(Default)]
struct Pool {
    by_content: HashMap<u128, Vec<WeakPayload>>,
    transposed: HashMap<TransposeKey, Vec<Transpose>>,
    since_sweep: usize,
    sweep_interval: usize,
}

static POOL: Mutex<Option<Pool>> = Mutex::new(None);

/// The hash of each constant payload's bits, by the payload's address (the
/// weak reference prevents address reuse).
#[derive(Default)]
pub(super) struct PayloadHashes {
    entries: FxHashMap<usize, HashedPayload>,
    #[cfg(test)]
    scans: usize,
}

struct HashedPayload {
    _source: WeakPayload,
    key: u128,
    interned: WeakPayload,
}

impl PayloadHashes {
    pub(super) fn of(&mut self, values: &Payload) -> u128 {
        self.entry(values).key
    }

    fn entry(&mut self, values: &Payload) -> &mut HashedPayload {
        use std::hash::Hasher;
        self.entries
            .entry(Arc::as_ptr(values) as usize)
            .or_insert_with(|| {
                #[cfg(test)]
                {
                    self.scans += 1;
                }
                let mut a = std::collections::hash_map::DefaultHasher::default();
                let mut b = std::collections::hash_map::DefaultHasher::default();
                a.write_usize(values.len());
                b.write_usize(values.len());
                for v in values.iter() {
                    a.write_u64(v.to_bits());
                    b.write_u64(v.to_bits() ^ 0x5bd1_e995);
                }
                HashedPayload {
                    _source: Arc::downgrade(values),
                    key: (u128::from(a.finish()) << 64) | u128::from(b.finish()),
                    interned: Weak::new(),
                }
            })
    }
}

pub(super) fn same_bits(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

impl Pool {
    fn inserted(&mut self) {
        self.since_sweep += 1;
        if self.since_sweep < self.sweep_interval.max(MIN_SWEEP_INTERVAL) {
            return;
        }
        self.since_sweep = 0;
        self.by_content.retain(|_, v| {
            v.retain(|w| w.strong_count() > 0);
            !v.is_empty()
        });
        self.transposed.retain(|_, v| {
            v.retain(|t| t.output.strong_count() > 0);
            !v.is_empty()
        });
        // A full scan costs at least the number of buckets visited. Wait
        // proportionally longer when many entries survive each sweep.
        if self.by_content.capacity() / 4 > self.by_content.len() {
            self.by_content.shrink_to_fit();
        }
        if self.transposed.capacity() / 4 > self.transposed.len() {
            self.transposed.shrink_to_fit();
        }
        self.sweep_interval = self.by_content.capacity() + self.transposed.capacity();
    }

    fn intern(&mut self, values: &Payload, key: u128) -> Payload {
        let held = self.by_content.entry(key).or_default();
        for w in held.iter() {
            if let Some(p) = w.upgrade() {
                if Arc::ptr_eq(&p, values) || same_bits(&p, values) {
                    return p;
                }
            }
        }
        held.retain(|w| w.strong_count() > 0);
        held.push(Arc::downgrade(values));
        self.inserted();
        Arc::clone(values)
    }

    fn remember_transpose(&mut self, key: TransposeKey, source: &Payload, output: &Payload) {
        let held = self.transposed.entry(key).or_default();
        held.retain(|t| t.output.strong_count() > 0);
        let source = Arc::downgrade(source);
        let output = Arc::downgrade(output);
        if let Some(entry) = held.iter_mut().find(|t| t.output.ptr_eq(&output)) {
            entry.sources.retain(|src| src.strong_count() > 0);
            if !entry.sources.iter().any(|src| src.ptr_eq(&source)) {
                entry.sources.push(source);
            }
        } else {
            held.push(Transpose {
                sources: smallvec::smallvec![source],
                output,
            });
            self.inserted();
        }
    }
}

/// The pool's payload equal to `values` (bit for bit), or `values` itself.
pub(super) fn intern(values: &Payload, hashes: &mut PayloadHashes) -> Payload {
    if values.len() < MIN_POOLED {
        return Arc::clone(values);
    }
    let entry = hashes.entry(values);
    if let Some(interned) = entry.interned.upgrade() {
        return interned;
    }
    let key = entry.key;
    let mut g = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let interned = g.get_or_insert_with(Pool::default).intern(values, key);
    drop(g);
    entry.interned = Arc::downgrade(&interned);
    // Later programs may already hold the allocation returned here.
    if !Arc::ptr_eq(&interned, values) {
        hashes
            .entries
            .entry(Arc::as_ptr(&interned) as usize)
            .or_insert_with(|| HashedPayload {
                _source: Arc::downgrade(&interned),
                key,
                interned: Weak::new(),
            })
            .interned = Arc::downgrade(&interned);
    }
    interned
}

/// The axis-reversed copy of `values` over `shape`, pooled by its contents.
/// `offsets` visits the output positions in source order.
pub(super) fn transposed<I: Iterator<Item = usize>>(
    values: &Payload,
    shape: &[usize],
    hashes: &mut PayloadHashes,
    offsets: impl Fn() -> I,
) -> Payload {
    let make = || {
        let mut out = vec![0.0; values.len()];
        for (&v, k) in values.iter().zip(offsets()) {
            out[k] = v;
        }
        Arc::new(out)
    };
    if values.len() < MIN_POOLED {
        return make();
    }
    let key = (hashes.of(values), shape.to_vec());
    let candidates: SmallVec<[WeakPayload; 1]> = {
        let mut g = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let mut candidates = SmallVec::new();
        if let Some(held) = g.as_mut().and_then(|pool| pool.transposed.get_mut(&key)) {
            held.retain(|t| t.output.strong_count() > 0);
            if let Some(out) = held.iter().find_map(|t| {
                t.sources
                    .iter()
                    .any(|src| std::ptr::eq(src.as_ptr(), Arc::as_ptr(values)))
                    .then(|| t.output.upgrade())
                    .flatten()
            }) {
                return out;
            }
            candidates.extend(held.iter().map(|t| t.output.clone()));
        }
        candidates
    };
    // Compare in reversed coordinates to resolve hash collisions even if
    // the original source is gone. The lookup needs no second array copy.
    let hit = candidates.iter().filter_map(Weak::upgrade).find(|out| {
        out.len() == values.len()
            && values
                .iter()
                .zip(offsets())
                .all(|(v, k)| out[k].to_bits() == v.to_bits())
    });
    let out = hit.unwrap_or_else(|| intern(&make(), hashes));
    let mut g = POOL.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(Pool::default)
        .remember_transpose(key, values, &out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_payloads_share_one_allocation() {
        let mut hashes = PayloadHashes::default();
        let a = Arc::new((0..MIN_POOLED).map(|i| i as f64).collect::<Vec<_>>());
        let b = Arc::new((0..MIN_POOLED).map(|i| i as f64).collect::<Vec<_>>());
        let a = intern(&a, &mut hashes);
        let b = intern(&b, &mut hashes);
        assert!(Arc::ptr_eq(&a, &b));
        let mut c = a.as_ref().clone();
        c[7] = -0.0;
        let c = intern(&Arc::new(c), &mut hashes);
        assert!(!Arc::ptr_eq(&a, &c));

        let mut z: Vec<f64> = vec![0.0; MIN_POOLED];
        let zp = intern(&Arc::new(z.clone()), &mut hashes);
        z[0] = -0.0;
        let zn = intern(&Arc::new(z), &mut hashes);
        assert!(!Arc::ptr_eq(&zp, &zn));
        assert_eq!(zn[0].to_bits(), (-0.0f64).to_bits());
    }

    #[test]
    fn separate_sources_reuse_a_live_transpose() {
        let source = || Arc::new((0..2 * MIN_POOLED).map(|i| i as f64).collect());
        let a = source();
        let shape = [2, MIN_POOLED];
        let offsets = || (0..2 * MIN_POOLED).map(|i| 2 * (i % MIN_POOLED) + i / MIN_POOLED);
        let t1 = transposed(&a, &shape, &mut PayloadHashes::default(), offsets);
        let weak = Arc::downgrade(&a);
        drop(a);
        assert!(
            weak.upgrade().is_none(),
            "the source can die before the output"
        );

        let mut hashes = PayloadHashes::default();
        let b = source();
        let t2 = transposed(&b, &shape, &mut hashes, offsets);
        // Creating a replacement would also hash its output before interning.
        assert_eq!(hashes.scans, 1);
        assert!(Arc::ptr_eq(&t1, &t2));

        let t3 = transposed(&b, &[MIN_POOLED, 2], &mut hashes, || {
            (0..2 * MIN_POOLED).map(|i| MIN_POOLED * (i % 2) + i / 2)
        });
        assert!(!Arc::ptr_eq(&t1, &t3));
    }

    #[test]
    fn interning_reuses_the_fingerprints_payload_hash() {
        let values = Arc::new(vec![42.0; MIN_POOLED]);
        let canonical = intern(
            &Arc::new(values.as_ref().clone()),
            &mut PayloadHashes::default(),
        );
        let mut hashes = PayloadHashes::default();
        hashes.of(&values);
        for _ in 0..8 {
            assert!(Arc::ptr_eq(
                &intern(&Arc::clone(&values), &mut hashes),
                &canonical
            ));
        }
        assert_eq!(hashes.scans, 1);
    }

    #[test]
    fn sweeps_space_out_as_live_entries_accumulate() {
        let mut pool = Pool::default();
        let payloads: Vec<_> = (0..4 * MIN_SWEEP_INTERVAL)
            .map(|i| {
                let values = Arc::new(vec![i as f64]);
                pool.intern(&values, i as u128)
            })
            .collect();
        assert!(pool.sweep_interval >= MIN_SWEEP_INTERVAL * 2);
        let dead = Arc::downgrade(&payloads[0]);
        drop(payloads);
        assert_eq!(dead.strong_count(), 0);
        let insertions = pool.sweep_interval - pool.since_sweep;
        for i in 0..insertions {
            pool.intern(&Arc::new(vec![0.0]), (4 * MIN_SWEEP_INTERVAL + i) as u128);
        }
        assert_eq!(pool.since_sweep, 0);
        assert!(!pool.by_content.contains_key(&0));
    }

    #[test]
    fn rebuilding_a_payload_replaces_dead_entries_in_both_buckets() {
        let mut pool = Pool::default();
        let key = (7, vec![1, 2]);
        let source = Arc::new(vec![1.0, 2.0]);
        for _ in 0..8 {
            let output = pool.intern(&Arc::new(vec![1.0, 2.0]), key.0);
            pool.remember_transpose(key.clone(), &source, &output);
            assert_eq!(pool.by_content[&key.0].len(), 1);
            assert_eq!(pool.transposed[&key].len(), 1);
        }
        assert!(pool.since_sweep < MIN_SWEEP_INTERVAL);
    }
}
