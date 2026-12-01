//! Shared thread-local counting allocator for desktop allocation integration tests.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

#[derive(Clone, Copy, Default)]
pub(crate) struct AllocStats {
    pub(crate) allocs: usize,
    pub(crate) deallocs: usize,
    pub(crate) bytes: u64,
    pub(crate) max_bytes: usize,
    exact_target: usize,
    pub(crate) exact_hits: usize,
}

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static STATS: Cell<AllocStats> = const { Cell::new(AllocStats {
        allocs: 0,
        deallocs: 0,
        bytes: 0,
        max_bytes: 0,
        exact_target: 0,
        exact_hits: 0,
    }) };
}

struct CountingAllocator;

fn record_alloc(size: usize, is_realloc: bool) {
    if !ACTIVE.try_with(Cell::get).unwrap_or(false) {
        return;
    }
    let _ = STATS.try_with(|cell| {
        let mut stats = cell.get();
        stats.allocs += 1;
        if is_realloc {
            stats.deallocs += 1;
        }
        stats.bytes = stats.bytes.saturating_add(size as u64);
        stats.max_bytes = stats.max_bytes.max(size);
        if stats.exact_target != 0 && size == stats.exact_target {
            stats.exact_hits += 1;
        }
        cell.set(stats);
    });
}

fn record_dealloc() {
    if !ACTIVE.try_with(Cell::get).unwrap_or(false) {
        return;
    }
    let _ = STATS.try_with(|cell| {
        let mut stats = cell.get();
        stats.deallocs += 1;
        cell.set(stats);
    });
}

// SAFETY: Every call delegates directly to `System` with unchanged arguments, and per-thread
// counters live in `Cell` thread-local storage that performs no allocation.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_alloc(layout.size(), false);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_alloc(layout.size(), false);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record_dealloc();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_alloc(new_size, true);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

struct ResetGuard;

impl Drop for ResetGuard {
    fn drop(&mut self) {
        let _ = ACTIVE.try_with(|active| active.set(false));
    }
}

/// Runs `f` while recording allocation statistics for the current thread.
pub(crate) fn measure_with_target<T>(
    exact_target: usize,
    f: impl FnOnce() -> T,
) -> (T, AllocStats) {
    STATS.with(|cell| {
        cell.set(AllocStats {
            exact_target,
            ..AllocStats::default()
        });
    });
    ACTIVE.with(|active| active.set(true));
    let _guard = ResetGuard;
    let output = f();
    drop(_guard);
    (output, STATS.with(Cell::get))
}

/// Runs `f` while recording allocation statistics for the current thread.
pub(crate) fn measure<T>(f: impl FnOnce() -> T) -> (T, AllocStats) {
    measure_with_target(0, f)
}
