//! The collection runtime: thread-local slabs, the bounded queue, the collector, and the
//! re-entry guard.
//!
//! A best-effort fact goes into a 16 KiB slab of its thread without a lock or an allocation. A
//! full slab goes into a bounded queue. On native targets a collector thread blocks on the queue
//! and runs the output stage. On `wasm32` (and in manual mode) the host calls
//! [`crate::drain_batch`] from an idle callback or a worker. When the queue is full, the slab
//! drops (fail-open) and a gap notice records its sequence range.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::clock::{TelemetryClock, UuidV7Generator};
use crate::fact::{Delivery, FactSchema, FieldData, FieldValue, SchemaDescriptor};
use crate::frame::{FRAME_RECORD_BYTES, FrameRecord};
use crate::scope::ScopeId;
use crate::sink::{DurableSink, FactEnvelope, FactField, FactRecord, GapNotice};

mod transport;

pub(crate) use transport::{Collector, Transport};

/// The size of one slab.
pub const SLAB_BYTES: usize = 16 * 1024;
/// The largest number of slabs in memory: in threads, in the queue, in the collector, and free.
pub const MAX_SLABS: usize = 48;
/// The largest number of slabs that wait in the queue.
pub const QUEUE_SLABS: usize = 40;
/// A string or byte field longer than this is cut (strings at a `char` boundary).
pub const MAX_FIELD_BYTES: usize = 4096;
/// A thread seals its slab at its next fact when the first fact in it is this old.
pub const SLAB_MAX_AGE_US: u64 = 1_000_000;

const RECORD_FACT: u8 = 1;
const RECORD_FRAME: u8 = 2;
const FACT_HEADER_BYTES: usize = 1 + 4 + 16 + 8 * 3 + 4 + 4 + 1;

pub(crate) struct Slab {
    buf: Vec<u8>,
    facts: u64,
    frames: u64,
    seq_lo: u64,
    seq_hi: u64,
    first_mono_us: u64,
}

impl Slab {
    fn new(buf: Vec<u8>) -> Self {
        Self {
            buf,
            facts: 0,
            frames: 0,
            seq_lo: u64::MAX,
            seq_hi: 0,
            first_mono_us: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    fn room(&self) -> usize {
        SLAB_BYTES.saturating_sub(self.buf.len())
    }
}

static POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
static LIVE_SLABS: AtomicUsize = AtomicUsize::new(0);

fn take_slab() -> Option<Slab> {
    if let Some(buf) = POOL.lock().unwrap_or_else(PoisonError::into_inner).pop() {
        return Some(Slab::new(buf));
    }
    LIVE_SLABS
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < MAX_SLABS).then_some(n + 1)
        })
        .ok()
        .map(|_| Slab::new(Vec::with_capacity(SLAB_BYTES)))
}

impl Drop for Slab {
    /// Every slab buffer goes back to the pool, so the slab count never leaks.
    fn drop(&mut self) {
        let mut buf = std::mem::take(&mut self.buf);
        if buf.capacity() > 0 {
            buf.clear();
            POOL.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(buf);
        }
    }
}

/// Counters of the runtime since the process started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Facts and frames that a full queue or a missing slab dropped.
    pub dropped_overflow: u64,
    /// Facts that telemetry code emitted inside telemetry code.
    pub reentrant_drops: u64,
    /// Facts larger than one slab.
    pub oversize_drops: u64,
    pub durable_failures: u64,
    pub live_slabs: usize,
}

pub(crate) static DROPPED_OVERFLOW: AtomicU64 = AtomicU64::new(0);
pub(crate) static REENTRANT_DROPS: AtomicU64 = AtomicU64::new(0);
static OVERSIZE_DROPS: AtomicU64 = AtomicU64::new(0);
static DURABLE_FAILURES: AtomicU64 = AtomicU64::new(0);
static PENDING_GAP: Mutex<Option<GapNotice>> = Mutex::new(None);

pub fn stats() -> Stats {
    Stats {
        dropped_overflow: DROPPED_OVERFLOW.load(Ordering::Relaxed),
        reentrant_drops: REENTRANT_DROPS.load(Ordering::Relaxed),
        oversize_drops: OVERSIZE_DROPS.load(Ordering::Relaxed),
        durable_failures: DURABLE_FAILURES.load(Ordering::Relaxed),
        live_slabs: LIVE_SLABS.load(Ordering::Relaxed),
    }
}

fn record_gap(seq_lo: u64, seq_hi: u64, facts: u64, frames: u64) {
    DROPPED_OVERFLOW.fetch_add(facts + frames, Ordering::Relaxed);
    let mut pending = PENDING_GAP.lock().unwrap_or_else(PoisonError::into_inner);
    let gap = pending.get_or_insert(GapNotice {
        first_lost_seq: u64::MAX,
        ..GapNotice::default()
    });
    if facts > 0 {
        gap.first_lost_seq = gap.first_lost_seq.min(seq_lo);
        gap.last_lost_seq = gap.last_lost_seq.max(seq_hi);
    }
    gap.dropped_facts += facts;
    gap.dropped_frames += frames;
}

fn take_gap() -> Option<GapNotice> {
    let mut gap = PENDING_GAP
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()?;
    if gap.dropped_facts == 0 {
        gap.first_lost_seq = 0;
    }
    Some(gap)
}

fn drop_slab(slab: Slab) {
    record_gap(slab.seq_lo, slab.seq_hi, slab.facts, slab.frames);
}

static REGISTRY: Mutex<BTreeMap<u32, &'static SchemaDescriptor>> = Mutex::new(BTreeMap::new());

pub(crate) fn register_schema<F: FactSchema>() {
    if !F::registered().load(Ordering::Acquire) {
        let schema = F::schema();
        REGISTRY
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(schema.id)
            .or_insert(schema);
        F::registered().store(true, Ordering::Release);
    }
}

thread_local! {
    static IN_TELEMETRY: Cell<bool> = const { Cell::new(false) };
    static LOCAL: RefCell<Local> = const { RefCell::new(Local { generation: 0, runtime: None, slab: None }) };
}

/// `true` while this thread runs telemetry code (the emit path, the output stage, or a sink).
pub(crate) fn in_telemetry() -> bool {
    IN_TELEMETRY.try_with(Cell::get).unwrap_or(true)
}

/// Marks this thread as inside telemetry code until it drops.
pub(crate) struct ReentryGuard(());

impl ReentryGuard {
    pub(crate) fn enter() -> Option<Self> {
        match IN_TELEMETRY.try_with(|flag| flag.replace(true)) {
            Ok(false) => Some(Self(())),
            _ => {
                REENTRANT_DROPS.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }
}

impl Drop for ReentryGuard {
    fn drop(&mut self) {
        let _ = IN_TELEMETRY.try_with(|flag| flag.set(false));
    }
}

/// One installed pipeline.
pub(crate) struct Runtime {
    pub(crate) generation: u64,
    pub(crate) clock: Arc<dyn TelemetryClock>,
    pub(crate) durable: Box<dyn DurableSink>,
    pub(crate) transport: Transport,
    pub(crate) seq: AtomicU64,
    pub(crate) uuids: UuidV7Generator,
}

struct Local {
    generation: u64,
    runtime: Option<Arc<Runtime>>,
    slab: Option<Slab>,
}

impl Local {
    /// Seals the slab of an older pipeline and loads the current one.
    fn refresh(&mut self) {
        let generation = crate::GENERATION.load(Ordering::Acquire);
        if self.generation == generation {
            return;
        }
        seal(&mut self.slab, self.runtime.as_deref());
        self.runtime = crate::current_runtime();
        self.generation = self
            .runtime
            .as_ref()
            .map_or(generation, |runtime| runtime.generation);
    }
}

fn seal(slot: &mut Option<Slab>, runtime: Option<&Runtime>) {
    match (slot.take(), runtime) {
        (Some(slab), _) if slab.is_empty() => *slot = Some(slab),
        (Some(slab), Some(runtime)) => runtime.transport.send(slab),
        (Some(slab), None) => drop_slab(slab),
        (None, _) => {}
    }
}

/// A slab with `size` free bytes. A slab that is too full goes to the queue first.
fn slab_with_room<'s>(
    slot: &'s mut Option<Slab>,
    runtime: &Runtime,
    size: usize,
) -> Option<&'s mut Slab> {
    if slot.as_ref().is_some_and(|slab| slab.room() < size) {
        seal(slot, Some(runtime));
    }
    if slot.is_none() {
        *slot = take_slab();
    }
    slot.as_mut()
}

impl Drop for Local {
    fn drop(&mut self) {
        seal(&mut self.slab, self.runtime.as_deref());
    }
}

fn field_len(value: &FieldValue<'_>) -> usize {
    3 + match value {
        FieldValue::Bool(_) => 1,
        FieldValue::Str(text) => 4 + cut_str(text).len(),
        FieldValue::Bytes(bytes) => 4 + bytes.len().min(MAX_FIELD_BYTES),
        _ => 8,
    }
}

fn cut_str(text: &str) -> &str {
    if text.len() <= MAX_FIELD_BYTES {
        return text;
    }
    let end = (0..=MAX_FIELD_BYTES)
        .rev()
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0);
    &text[..end]
}

fn put_field(buf: &mut Vec<u8>, tag: u16, value: FieldValue<'_>) {
    buf.extend_from_slice(&tag.to_le_bytes());
    buf.push(value.field_type() as u8);
    match value {
        FieldValue::U64(v) => buf.extend_from_slice(&v.to_le_bytes()),
        FieldValue::I64(v) => buf.extend_from_slice(&v.to_le_bytes()),
        FieldValue::F64(v) => buf.extend_from_slice(&v.to_bits().to_le_bytes()),
        FieldValue::Bool(v) => buf.push(u8::from(v)),
        FieldValue::Str(text) => put_bytes(buf, cut_str(text).as_bytes()),
        FieldValue::Bytes(bytes) => put_bytes(buf, &bytes[..bytes.len().min(MAX_FIELD_BYTES)]),
    }
}

fn put_bytes(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    buf.extend_from_slice(bytes);
}

/// The slow path of `emit`: called only when the class has interest.
#[inline(never)]
pub(crate) fn emit_fact<F: FactSchema>(fact: &F, scope: ScopeId) {
    let Some(_guard) = ReentryGuard::enter() else {
        return;
    };
    register_schema::<F>();
    let _ = LOCAL.try_with(|cell| {
        let Ok(mut local) = cell.try_borrow_mut() else {
            REENTRANT_DROPS.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let local = &mut *local;
        local.refresh();
        let Some(runtime) = local.runtime.as_deref() else {
            return;
        };
        let schema = F::schema();
        let mono_us = runtime.clock.mono_us();
        let wall_us = runtime.clock.wall_us();
        let event_id = runtime.uuids.next(wall_us / 1000, runtime.clock.rand_u64());
        let device_seq = runtime.seq.fetch_add(1, Ordering::Relaxed);
        let envelope = FactEnvelope {
            event_id,
            device_seq,
            mono_us,
            wall_us,
            scope,
        };

        if F::DELIVERY == Delivery::Durable {
            let fields = schema
                .fields
                .iter()
                .enumerate()
                .map(|(index, spec)| FactField {
                    tag: spec.tag,
                    value: FieldData::Borrowed(fact.field(index)),
                })
                .collect();
            let record = FactRecord {
                envelope,
                schema,
                fields,
            };
            if runtime.durable.write_durable(&record).is_err() {
                DURABLE_FAILURES.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }

        let size = FACT_HEADER_BYTES
            + (0..schema.fields.len())
                .map(|i| field_len(&fact.field(i)))
                .sum::<usize>();
        if size > SLAB_BYTES {
            OVERSIZE_DROPS.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let Some(slab) = slab_with_room(&mut local.slab, runtime, size) else {
            record_gap(device_seq, device_seq, 1, 0);
            return;
        };
        if slab.is_empty() {
            slab.first_mono_us = mono_us;
        }
        let buf = &mut slab.buf;
        buf.push(RECORD_FACT);
        buf.extend_from_slice(&(size as u32).to_le_bytes());
        buf.extend_from_slice(&event_id.0);
        for value in [device_seq, mono_us, wall_us] {
            buf.extend_from_slice(&value.to_le_bytes());
        }
        buf.extend_from_slice(&scope.0.to_le_bytes());
        buf.extend_from_slice(&schema.id.to_le_bytes());
        buf.push(schema.fields.len() as u8);
        for (index, spec) in schema.fields.iter().enumerate() {
            put_field(buf, spec.tag, fact.field(index));
        }
        slab.facts += 1;
        slab.seq_lo = slab.seq_lo.min(device_seq);
        slab.seq_hi = slab.seq_hi.max(device_seq);
        if mono_us.saturating_sub(slab.first_mono_us) >= SLAB_MAX_AGE_US {
            seal(&mut local.slab, Some(runtime));
        }
    });
}

/// The slow path of `emit_frame`.
#[inline(never)]
pub(crate) fn emit_frame_record(frame: &FrameRecord) {
    let Some(_guard) = ReentryGuard::enter() else {
        return;
    };
    let _ = LOCAL.try_with(|cell| {
        let Ok(mut local) = cell.try_borrow_mut() else {
            REENTRANT_DROPS.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let local = &mut *local;
        local.refresh();
        let Some(runtime) = local.runtime.as_deref() else {
            return;
        };
        let Some(slab) = slab_with_room(&mut local.slab, runtime, 1 + FRAME_RECORD_BYTES) else {
            record_gap(0, 0, 0, 1);
            return;
        };
        if slab.is_empty() {
            slab.first_mono_us = frame.mono_us;
        }
        slab.buf.push(RECORD_FRAME);
        slab.buf.extend_from_slice(&frame.to_bytes());
        slab.frames += 1;
        if frame.mono_us.saturating_sub(slab.first_mono_us) >= SLAB_MAX_AGE_US {
            seal(&mut local.slab, Some(runtime));
        }
    });
}

/// Seals the slab of this thread into the queue of its pipeline.
pub(crate) fn seal_thread_slab() {
    let _ = LOCAL.try_with(|cell| {
        if let Ok(mut local) = cell.try_borrow_mut() {
            let local = &mut *local;
            local.refresh();
            seal(&mut local.slab, local.runtime.as_deref());
        }
    });
}
