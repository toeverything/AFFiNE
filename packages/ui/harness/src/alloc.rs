//! Heap allocation counts of the calling thread, for benchmarks and trace spans.
//!
//! A harness binary installs the counting allocator with
//! [`install_counting_allocator!`](crate::install_counting_allocator). It forwards every call to
//! `std::alloc::System`. While no [`CountingScope`] is open, each call costs one relaxed atomic
//! load and touches no thread-local storage. Scopes nest: a closing inner scope keeps an outer
//! scope counting.

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

/// How many [`CountingScope`]s are open in the process.
static COUNT_DEPTH: AtomicUsize = AtomicUsize::new(0);

/// What one thread allocated and freed while a scope was open. `realloc` counts as one
/// allocation of the new size and one free of the old size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllocTotals {
    pub alloc_calls: u64,
    pub alloc_bytes: u64,
    pub dealloc_calls: u64,
    pub dealloc_bytes: u64,
}

impl AllocTotals {
    /// The change from `earlier` to `self`.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            alloc_calls: self.alloc_calls.wrapping_sub(earlier.alloc_calls),
            alloc_bytes: self.alloc_bytes.wrapping_sub(earlier.alloc_bytes),
            dealloc_calls: self.dealloc_calls.wrapping_sub(earlier.dealloc_calls),
            dealloc_bytes: self.dealloc_bytes.wrapping_sub(earlier.dealloc_bytes),
        }
    }
}

thread_local! {
    static TLS_ALLOC: Cell<AllocTotals> = const {
        Cell::new(AllocTotals { alloc_calls: 0, alloc_bytes: 0, dealloc_calls: 0, dealloc_bytes: 0 })
    };
}

/// Adds `update` to the totals of this thread while a scope is open. A thread that is shutting
/// down has no totals left: its calls stay uncounted (`try_with`), so a free during thread
/// teardown never panics.
#[inline]
fn record(update: impl FnOnce(&mut AllocTotals)) {
    if COUNT_DEPTH.load(Ordering::Relaxed) == 0 {
        return;
    }
    let _ = TLS_ALLOC.try_with(|cell| {
        let mut totals = cell.get();
        update(&mut totals);
        cell.set(totals);
    });
}

/// Counts an allocation of `bytes`. The installed allocator calls it.
#[inline]
pub fn record_alloc(bytes: usize) {
    record(|t| {
        t.alloc_calls += 1;
        t.alloc_bytes += bytes as u64;
    });
}

/// Counts a free of `bytes`. The installed allocator calls it.
#[inline]
pub fn record_dealloc(bytes: usize) {
    record(|t| {
        t.dealloc_calls += 1;
        t.dealloc_bytes += bytes as u64;
    });
}

/// Counts a reallocation from `old_bytes` to `new_bytes`. The installed allocator calls it.
#[inline]
pub fn record_realloc(old_bytes: usize, new_bytes: usize) {
    record(|t| {
        t.alloc_calls += 1;
        t.alloc_bytes += new_bytes as u64;
        t.dealloc_calls += 1;
        t.dealloc_bytes += old_bytes as u64;
    });
}

/// Counting stays on while a scope lives.
#[must_use = "counting stops when the scope drops"]
pub struct CountingScope(());

impl CountingScope {
    pub fn open() -> Self {
        COUNT_DEPTH.fetch_add(1, Ordering::Relaxed);
        Self(())
    }
}

impl Drop for CountingScope {
    fn drop(&mut self) {
        COUNT_DEPTH.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The running totals of this thread.
pub fn thread_totals() -> AllocTotals {
    TLS_ALLOC.try_with(Cell::get).unwrap_or_default()
}

/// What this thread allocated and freed while `work` ran. Without the counting allocator
/// installed, every count is `0`.
pub fn allocations_of(work: impl FnOnce()) -> AllocTotals {
    let _scope = CountingScope::open();
    let before = thread_totals();
    work();
    thread_totals().since(before)
}

/// Installs the counting allocator as the global allocator of the binary that expands it.
///
/// Expand it once, at the top level of the binary crate.
#[macro_export]
macro_rules! install_counting_allocator {
    () => {
        struct UiHarnessCountingAllocator;

        // SAFETY: every method forwards its arguments unchanged to `std::alloc::System`. The
        // counters are relaxed atomics and a thread-local `Cell` of plain integers, which
        // never allocate.
        unsafe impl ::std::alloc::GlobalAlloc for UiHarnessCountingAllocator {
            #[inline]
            unsafe fn alloc(&self, layout: ::std::alloc::Layout) -> *mut u8 {
                $crate::alloc::record_alloc(layout.size());
                // SAFETY: the caller upholds the `GlobalAlloc::alloc` contract.
                unsafe { ::std::alloc::GlobalAlloc::alloc(&::std::alloc::System, layout) }
            }

            #[inline]
            unsafe fn alloc_zeroed(&self, layout: ::std::alloc::Layout) -> *mut u8 {
                $crate::alloc::record_alloc(layout.size());
                // SAFETY: the caller upholds the `GlobalAlloc::alloc_zeroed` contract.
                unsafe { ::std::alloc::GlobalAlloc::alloc_zeroed(&::std::alloc::System, layout) }
            }

            #[inline]
            unsafe fn dealloc(&self, ptr: *mut u8, layout: ::std::alloc::Layout) {
                $crate::alloc::record_dealloc(layout.size());
                // SAFETY: the caller upholds the `GlobalAlloc::dealloc` contract.
                unsafe { ::std::alloc::GlobalAlloc::dealloc(&::std::alloc::System, ptr, layout) }
            }

            #[inline]
            unsafe fn realloc(
                &self,
                ptr: *mut u8,
                layout: ::std::alloc::Layout,
                new_size: usize,
            ) -> *mut u8 {
                $crate::alloc::record_realloc(layout.size(), new_size);
                // SAFETY: the caller upholds the `GlobalAlloc::realloc` contract.
                unsafe {
                    ::std::alloc::GlobalAlloc::realloc(&::std::alloc::System, ptr, layout, new_size)
                }
            }
        }

        #[global_allocator]
        static UI_HARNESS_COUNTING_ALLOCATOR: UiHarnessCountingAllocator =
            UiHarnessCountingAllocator;
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_nest_and_record_only_while_open() {
        let start = thread_totals();
        record_alloc(8);
        assert_eq!(thread_totals(), start, "no scope, no count");
        let outer = CountingScope::open();
        let inner = allocations_of(|| {
            record_alloc(16);
            record_realloc(16, 32);
            record_dealloc(32);
        });
        assert_eq!(
            inner,
            AllocTotals {
                alloc_calls: 2,
                alloc_bytes: 48,
                dealloc_calls: 2,
                dealloc_bytes: 48,
            }
        );
        record_alloc(4);
        assert_eq!(
            thread_totals().since(start).alloc_calls,
            3,
            "inner close keeps outer on"
        );
        drop(outer);
        record_alloc(4);
        assert_eq!(thread_totals().since(start).alloc_calls, 3);
    }
}
