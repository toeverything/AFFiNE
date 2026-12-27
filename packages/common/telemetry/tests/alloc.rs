//! The emit path allocates nothing: not without a pipeline, and not in the steady state of an
//! installed pipeline. A counting allocator counts the allocations of the test thread.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use telemetry::{DrainMode, FrameRecord, ManualClock, NullSink, Pipeline, SLAB_BYTES};

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
}

// SAFETY: every method forwards its arguments unchanged to `System` and only adds a counter
// update in a thread-local `Cell`, which does not allocate.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller upholds the `GlobalAlloc::alloc` contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller upholds the `GlobalAlloc::alloc_zeroed` contract.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds the `GlobalAlloc::dealloc` contract.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller upholds the `GlobalAlloc::realloc` contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn allocations_of(f: impl FnOnce()) -> u64 {
    let before = ALLOCATIONS.with(Cell::get);
    f();
    ALLOCATIONS.with(Cell::get) - before
}

telemetry::define_fact! {
    pub struct Edit<'a> = "alloc.edit" (Product, BestEffort) {
        1 => doc: str,
        2 => len: u64,
    }
}

fn emit_many(n: u64) {
    for len in 0..n {
        telemetry::emit(&Edit { doc: "doc-1", len });
        telemetry::emit_frame(&FrameRecord {
            mono_us: len,
            ..FrameRecord::default()
        });
    }
}

#[test]
fn emit_allocates_nothing_without_a_pipeline_and_in_the_steady_state() {
    telemetry::shutdown();
    assert_eq!(allocations_of(|| emit_many(10_000)), 0);

    let clock = Arc::new(ManualClock::new(0, 0));
    let mut pipeline = Pipeline::new(clock, NullSink);
    pipeline.drain = DrainMode::Manual;
    telemetry::install(pipeline);
    // About 120 bytes go into slabs for each round: this seals 8 slabs and leaves them queued.
    let rounds = (8 * SLAB_BYTES / 120) as u64;
    // Warm up: the first rounds allocate the slabs, the queue, and the schema registry entry.
    emit_many(rounds);
    telemetry::flush();
    for _ in 0..3 {
        assert_eq!(allocations_of(|| emit_many(rounds)), 0);
        telemetry::flush();
    }
    telemetry::shutdown();
}
