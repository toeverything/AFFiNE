//! Domain-neutral collection of product facts, performance facts, audit facts, and frame timings.
//!
//! - The call site pays one relaxed atomic load when nothing listens ([`NullSink`], the default):
//!   no allocation, no lock, and no thread.
//! - With a pipeline, a best-effort fact goes into a thread-local slab without a lock or an
//!   allocation. A bounded queue takes full slabs to the collector. A full queue drops slabs and
//!   records a [`GapNotice`] (fail-open).
//! - Audit facts skip the ring and go synchronously to the [`DurableSink`].
//! - The output stage ([`ProcessorChain`]) folds frames (Tier-A), runs custom processors, and
//!   applies the [`LegalRedactSlot`] before a sink sees a batch. [`WireSink`] encodes `ATEL`.
//! - The crate never reads a system clock: the host injects a [`TelemetryClock`].

#![forbid(unsafe_code)]

mod clock;
mod codec;
mod fact;
mod frame;
mod pruner;
mod ring;
mod scope;
mod sink;

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

pub use clock::{
    EventId, ManualClock, TelemetryClock, UuidV7Generator, default_rand_u64, splitmix64,
};
pub use codec::{
    DecodeError, DecodedFact, Decoder, Encoder, SchemaInfo, WireFrame, put_uleb, unzigzag,
    wire_type_of, zigzag,
};
pub use fact::{
    Delivery, FactClass, FactSchema, FieldData, FieldSpec, FieldType, FieldValue, MAX_FIELDS,
    OwnedValue, SchemaDescriptor, fnv1a32,
};
pub use frame::{
    FRAME_INPUT, FRAME_INTERACTION_EDGE, FRAME_PRESENTED, FRAME_RECORD_BYTES, FRAME_RING_CAPACITY,
    FrameProbe, FrameRecord, FrameRing,
};
pub use pruner::{
    BUCKETS, FRAME_METRICS, LegalRedactSlot, LegalRedactor, LogLinearSketch, MAX_OPEN_WINDOWS,
    MAX_RELATIVE_ERROR_PPM, Processor, ProcessorChain, PruneConfig, PruneTier, Redaction, SUB_BITS,
    SketchWindow, TierAPruner, bucket_bounds, bucket_midpoint, bucket_of, prune_tier,
    set_prune_tier,
};
pub use ring::{MAX_FIELD_BYTES, MAX_SLABS, QUEUE_SLABS, SLAB_BYTES, Stats, stats};
pub use scope::{
    MAX_SCOPE_BYTES, MAX_SCOPES, ScopeEntry, ScopeGuard, ScopeId, ScopeKey, ScopeTable, ScopeValue,
    current_scope, enter_scope, scopes,
};
pub use sink::{
    Batch, DurableError, DurableSink, FactEnvelope, FactField, FactRecord, GapNotice,
    NullDurableSink, NullSink, Sink, WireSink,
};

/// The memory that the runtime can hold: every slab, every scope at its string budget, and the
/// sketches of the open windows (dense bound).
pub const RESIDENT_BUDGET_BYTES: usize = MAX_SLABS * SLAB_BYTES
    + MAX_SCOPES * MAX_SCOPE_BYTES
    + MAX_OPEN_WINDOWS * FRAME_METRICS.len() * BUCKETS * size_of::<(u16, u32)>();
const _: () = assert!(
    RESIDENT_BUDGET_BYTES <= 1_310_720,
    "resident budget is above 1.25 MiB"
);

/// Which classes and which frames a pipeline collects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interest(pub u8);

impl Interest {
    pub const NONE: Self = Self(0);
    pub const PRODUCT: Self = Self(FactClass::Product.interest_bit());
    pub const PERF: Self = Self(FactClass::Perf.interest_bit());
    pub const AUDIT: Self = Self(FactClass::Audit.interest_bit());
    pub const FRAMES: Self = Self(1 << 3);
    pub const ALL: Self = Self(Self::PRODUCT.0 | Self::PERF.0 | Self::AUDIT.0 | Self::FRAMES.0);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// How the collector runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrainMode {
    /// A collector thread on native targets. `wasm32` always uses [`DrainMode::Manual`].
    #[default]
    Background,
    /// The host calls [`drain_batch`] (idle callbacks, workers, and deterministic tests).
    Manual,
}

/// The identity of the device stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineConfig {
    pub device_id: u64,
    /// The first `device_seq`. A host that keeps the last sequence across restarts passes it here.
    pub seq_base: u64,
}

/// Everything that one installed pipeline uses.
pub struct Pipeline {
    pub clock: Arc<dyn TelemetryClock>,
    pub sink: Box<dyn Sink>,
    pub durable: Box<dyn DurableSink>,
    pub chain: ProcessorChain,
    pub interest: Interest,
    pub config: PipelineConfig,
    pub drain: DrainMode,
}

impl Pipeline {
    /// A pipeline with all interest, the default Tier-A chain, and [`NullDurableSink`].
    pub fn new(clock: Arc<dyn TelemetryClock>, sink: impl Sink) -> Self {
        Self {
            clock,
            sink: Box::new(sink),
            durable: Box::new(NullDurableSink),
            chain: ProcessorChain::default(),
            interest: Interest::ALL,
            config: PipelineConfig::default(),
            drain: DrainMode::default(),
        }
    }
}

static INTEREST: AtomicU8 = AtomicU8::new(0);
pub(crate) static GENERATION: AtomicU64 = AtomicU64::new(1);
static RUNTIME: RwLock<Option<Arc<ring::Runtime>>> = RwLock::new(None);

pub(crate) fn current_runtime() -> Option<Arc<ring::Runtime>> {
    RUNTIME
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// `true` when the installed pipeline collects this class.
#[inline(always)]
pub fn is_class_enabled(class: FactClass) -> bool {
    INTEREST.load(Ordering::Relaxed) & class.interest_bit() != 0
}

/// `true` when the installed pipeline collects frames. A frame probe checks it before it reads
/// any clock.
#[inline(always)]
pub fn frame_probe_enabled() -> bool {
    INTEREST.load(Ordering::Relaxed) & Interest::FRAMES.0 != 0
}

/// The monotonic microseconds of the clock of the installed pipeline. `0` without a pipeline.
pub fn mono_us() -> u64 {
    current_runtime().map_or(0, |runtime| runtime.clock.mono_us())
}

/// Replaces the installed pipeline. The old pipeline drains and flushes first.
///
/// A call from inside telemetry code (for example from a sink) does nothing.
pub fn install(pipeline: Pipeline) {
    if ring::in_telemetry() {
        return;
    }
    shutdown();
    let Pipeline {
        clock,
        sink,
        durable,
        chain,
        interest,
        config,
        drain,
    } = pipeline;
    let collector = ring::Collector {
        chain,
        sink,
        device_id: config.device_id,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let transport = match drain {
        DrainMode::Background => ring::Transport::thread(collector),
        DrainMode::Manual => ring::Transport::manual(collector),
    };
    #[cfg(target_arch = "wasm32")]
    let transport = {
        let _ = drain;
        ring::Transport::manual(collector)
    };
    let mut slot = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
    let generation = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
    *slot = Some(Arc::new(ring::Runtime {
        generation,
        clock,
        durable,
        transport,
        seq: AtomicU64::new(config.seq_base),
        uuids: UuidV7Generator::new(),
    }));
    drop(slot);
    INTEREST.store(interest.0, Ordering::Release);
}

/// Removes the installed pipeline after it drains and flushes. Collection returns to
/// [`NullSink`]. Slabs that other threads still hold go to the old pipeline at their next fact
/// and drop there with a gap notice.
pub fn shutdown() {
    if ring::in_telemetry() {
        return;
    }
    INTEREST.store(0, Ordering::Release);
    ring::seal_thread_slab();
    let runtime = RUNTIME
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    GENERATION.fetch_add(1, Ordering::AcqRel);
    if let Some(runtime) = runtime {
        runtime.transport.stop();
    }
}

/// Sends the slab of this thread to the collector, runs the output stage on everything queued,
/// closes the open fold windows, and flushes the sink. On a background collector it waits until
/// the collector is done.
///
/// A call from inside telemetry code (for example from a sink) does nothing.
pub fn flush() {
    if ring::in_telemetry() {
        return;
    }
    ring::seal_thread_slab();
    if let Some(runtime) = current_runtime() {
        runtime.transport.flush();
    }
}

/// Runs the output stage on up to `max_slabs` queued slabs and returns how many ran. Only manual
/// mode (always on `wasm32`) queues slabs for it. The queue lock is free while the sink runs.
pub fn drain_batch(max_slabs: usize) -> usize {
    current_runtime().map_or(0, |runtime| runtime.transport.drain(max_slabs))
}

/// Emits a fact in the current scope of the thread.
#[inline(always)]
pub fn emit<F: FactSchema>(fact: &F) {
    if is_class_enabled(F::CLASS) {
        ring::emit_fact(fact, current_scope());
    }
}

/// Emits a fact in a named scope.
#[inline(always)]
pub fn emit_in<F: FactSchema>(scope: ScopeId, fact: &F) {
    if is_class_enabled(F::CLASS) {
        ring::emit_fact(fact, scope);
    }
}

/// Emits a frame record when frames have interest.
#[inline(always)]
pub fn emit_frame(frame: &FrameRecord) {
    if frame_probe_enabled() {
        ring::emit_frame_record(frame);
    }
}

/// Emits a fact. The fact expression runs only when its class has interest.
#[macro_export]
macro_rules! emit {
    ($fact:expr) => {{
        #[allow(unused_mut)]
        let mut __telemetry_fact = || $fact;
        if $crate::is_class_enabled($crate::__fact_class(&__telemetry_fact)) {
            $crate::emit(&__telemetry_fact());
        }
    }};
}

#[doc(hidden)]
#[inline(always)]
pub fn __fact_class<F: FactSchema, C: FnOnce() -> F>(_: &C) -> FactClass {
    F::CLASS
}
