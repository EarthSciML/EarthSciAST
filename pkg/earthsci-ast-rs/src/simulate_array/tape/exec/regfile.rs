//! Register files of fused groups, held by the thread that runs them.
//!
//! A fused group's register file is scratch: each run of a group writes a
//! register before it reads it, and nothing in it is read after the run
//! (the files were already shared by every group of a program, each run
//! finding what the last one left). So a file need not belong to the
//! execution context that runs the group. Held per context, a program
//! calling many functions, each with a context per thread and per caller,
//! held one file per (function, thread, caller) for the life of the
//! contexts; held per thread, it holds one file per thread, as large as
//! the largest group that thread has run.
//!
//! [`RegFile::take`] lends a file for one group's run; dropping it gives it
//! back. A thread that starts a run while it holds a file (a run that calls
//! back into the executor) is lent another one, so a run never shares its
//! file with another run.

use std::cell::RefCell;

thread_local! {
    /// The files this thread is not using, most recently returned last.
    static FREE: RefCell<Vec<Vec<f64>>> = const { RefCell::new(Vec::new()) };
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    static LAST_GREW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The split fused shares run on test-pool workers since the last
/// [`take_worker_shares`]: per share, its thread, its file and whether the
/// file had to grow (a new or larger allocation) for it.
#[cfg(all(test, not(target_arch = "wasm32")))]
static WORKER_SHARES: std::sync::Mutex<Vec<(std::thread::ThreadId, usize, bool)>> =
    std::sync::Mutex::new(Vec::new());

/// Note a split fused share's file `regs`, just taken, if a test-pool worker
/// runs it.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) fn note_worker_share(regs: &RegFile) {
    if super::pool::in_test_pool() {
        let grew = LAST_GREW.get();
        let mut log = WORKER_SHARES.lock().unwrap_or_else(|e| e.into_inner());
        log.push((std::thread::current().id(), regs.as_ptr() as usize, grew));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) fn take_worker_shares() -> Vec<(std::thread::ThreadId, usize, bool)> {
    std::mem::take(&mut *WORKER_SHARES.lock().unwrap_or_else(|e| e.into_inner()))
}

/// A register file lent by the calling thread's pool (module docs).
pub(super) struct RegFile(Vec<f64>);

impl RegFile {
    /// A file of at least `len` elements.
    pub(super) fn take(len: usize) -> RegFile {
        let mut v = FREE
            .try_with(|f| f.borrow_mut().pop())
            .ok()
            .flatten()
            .unwrap_or_default();
        #[cfg(all(test, not(target_arch = "wasm32")))]
        LAST_GREW.set(v.len() < len);
        if v.len() < len {
            // Keep register files used by different workers off the same
            // cache line even if the allocator places them next to each other.
            #[cfg(not(target_arch = "wasm32"))]
            v.reserve(len - v.len() + super::fused::PAD_BYTES / std::mem::size_of::<f64>());
            v.resize(len, 0.0);
        }
        RegFile(v)
    }
}

impl std::ops::Deref for RegFile {
    type Target = [f64];
    fn deref(&self) -> &[f64] {
        &self.0
    }
}

impl std::ops::DerefMut for RegFile {
    fn deref_mut(&mut self) -> &mut [f64] {
        &mut self.0
    }
}

impl Drop for RegFile {
    fn drop(&mut self) {
        let v = std::mem::take(&mut self.0);
        // At thread exit the pool may be gone; the file is then freed.
        let _ = FREE.try_with(|f| f.borrow_mut().push(v));
    }
}

#[cfg(test)]
mod tests {
    use super::RegFile;

    #[test]
    fn a_returned_file_is_lent_again_and_a_nested_take_gets_another() {
        let p = {
            let a = RegFile::take(64);
            assert!(a.len() >= 64);
            a.as_ptr()
        };
        let a = RegFile::take(16);
        assert_eq!(a.as_ptr(), p, "the returned file is lent again");
        assert!(a.len() >= 64, "a lent file keeps its size");
        let b = RegFile::take(32);
        assert_ne!(b.as_ptr(), a.as_ptr(), "a file in use is not lent twice");
        assert!(b.len() >= 32);
    }
}
