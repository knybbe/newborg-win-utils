//! Panic containment at FFI boundaries.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};

static CAUGHT: AtomicU64 = AtomicU64::new(0);

/// Runs `f`, converting a panic into `default`. Use for the body of every `extern "system"`
/// callback: unwinding across an FFI boundary is undefined behaviour (and aborts in Rust ≥ 1.81).
/// The panic itself is reported by the global panic hook (installed by the app) before unwinding
/// reaches here.
#[inline]
pub fn ffi_guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(_) => {
            CAUGHT.fetch_add(1, Ordering::Relaxed);
            default
        }
    }
}

/// Number of panics contained so far (shown in the log on exit and by the watchdog).
pub fn caught_panics() -> u64 {
    CAUGHT.load(Ordering::Relaxed)
}
