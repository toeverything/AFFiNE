//! The output stage: the Tier-A frame pruner with its log-linear sketch, the processor chain, and
//! the legal redaction slot.
//!
//! Collection keeps every fact and every frame. Only this stage, before a sink encodes or uploads
//! a batch, folds or changes data.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::fact::{FieldData, FieldValue, OwnedValue, SchemaDescriptor};
use crate::frame::{FRAME_INTERACTION_EDGE, FrameRecord};
use crate::sink::{Batch, FactRecord};

/// Sub-buckets of one octave are `2^SUB_BITS`.
pub const SUB_BITS: u32 = 6;
pub const SUB_COUNT: u32 = 1 << SUB_BITS;
/// Values below this limit have exact buckets of 1 µs.
pub const LINEAR_LIMIT: u32 = 1 << (SUB_BITS + 1);
pub const OCTAVES: u32 = 19;
/// Values at or above this limit (about 67 s) go into the overflow bucket.
pub const MAX_TRACKED_US: u32 = LINEAR_LIMIT << OCTAVES;
pub const OVERFLOW_BUCKET: u16 = (LINEAR_LIMIT + OCTAVES * SUB_COUNT) as u16;
/// 128 linear buckets, 19 octaves of 64 buckets, and the overflow bucket: 1345.
pub const BUCKETS: usize = OVERFLOW_BUCKET as usize + 1;
/// The largest relative error of a bucket midpoint: `1 / 2^(SUB_BITS + 1)`, `0.78125%`.
pub const MAX_RELATIVE_ERROR_PPM: u32 = 1_000_000 >> (SUB_BITS + 1);

/// The bucket of a value in microseconds. Integer operations only, the same on every platform.
pub const fn bucket_of(us: u32) -> u16 {
    if us < LINEAR_LIMIT {
        return us as u16;
    }
    let bit_len = 32 - us.leading_zeros();
    let octave = bit_len - (SUB_BITS + 2);
    if octave >= OCTAVES {
        return OVERFLOW_BUCKET;
    }
    let shift = bit_len - (SUB_BITS + 1);
    let sub = (us >> shift) & (SUB_COUNT - 1);
    (LINEAR_LIMIT + octave * SUB_COUNT + sub) as u16
}

/// The half-open value range `[low, high)` of a bucket.
pub const fn bucket_bounds(bucket: u16) -> (u32, u32) {
    let b = bucket as u32;
    if b < LINEAR_LIMIT {
        return (b, b + 1);
    }
    if bucket >= OVERFLOW_BUCKET {
        return (MAX_TRACKED_US, u32::MAX);
    }
    let rel = b - LINEAR_LIMIT;
    let shift = rel / SUB_COUNT + 1;
    let low = (SUB_COUNT + rel % SUB_COUNT) << shift;
    (low, low + (1 << shift))
}

/// The value that represents a bucket: its lower bound for linear buckets, else its midpoint.
pub const fn bucket_midpoint(bucket: u16) -> u32 {
    let (low, high) = bucket_bounds(bucket);
    if bucket >= OVERFLOW_BUCKET || high - low == 1 {
        low
    } else {
        low + (high - low) / 2
    }
}

/// A mergeable integer quantile sketch with log-linear buckets.
///
/// Merge is commutative and associative, so windows, sessions, and devices combine without
/// quantile drift. Buckets are sparse and sorted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogLinearSketch {
    count: u64,
    sum: u64,
    min: u32,
    max: u32,
    bins: Vec<(u16, u32)>,
}

impl LogLinearSketch {
    pub fn record(&mut self, us: u32) {
        self.add_bin(bucket_of(us), 1);
        self.sum = self.sum.saturating_add(u64::from(us));
        if self.count == 0 {
            (self.min, self.max) = (us, us);
        } else {
            self.min = self.min.min(us);
            self.max = self.max.max(us);
        }
        self.count += 1;
    }

    pub fn merge(&mut self, other: &Self) {
        if other.count == 0 {
            return;
        }
        for &(bucket, count) in &other.bins {
            self.add_bin(bucket, count);
        }
        if self.count == 0 {
            (self.min, self.max) = (other.min, other.max);
        } else {
            self.min = self.min.min(other.min);
            self.max = self.max.max(other.max);
        }
        self.sum = self.sum.saturating_add(other.sum);
        self.count = self.count.saturating_add(other.count);
    }

    fn add_bin(&mut self, bucket: u16, count: u32) {
        match self.bins.binary_search_by_key(&bucket, |(b, _)| *b) {
            Ok(at) => {
                if let Some(bin) = self.bins.get_mut(at) {
                    bin.1 = bin.1.saturating_add(count);
                }
            }
            Err(at) => self.bins.insert(at, (bucket, count)),
        }
    }

    /// The value at quantile `ppm / 1_000_000`. `None` for an empty sketch.
    pub fn quantile_ppm(&self, ppm: u32) -> Option<u32> {
        if self.count == 0 {
            return None;
        }
        let ppm = u128::from(ppm.min(1_000_000));
        let rank = (u128::from(self.count) * ppm).div_ceil(1_000_000).max(1);
        let mut seen = 0u128;
        for &(bucket, count) in &self.bins {
            seen += u128::from(count);
            if seen >= rank {
                if bucket >= OVERFLOW_BUCKET {
                    return Some(self.max);
                }
                return Some(bucket_midpoint(bucket).clamp(self.min, self.max));
            }
        }
        Some(self.max)
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn sum(&self) -> u64 {
        self.sum
    }

    pub fn min(&self) -> u32 {
        self.min
    }

    pub fn max(&self) -> u32 {
        self.max
    }

    /// The non-empty buckets, sorted by bucket.
    pub fn bins(&self) -> &[(u16, u32)] {
        &self.bins
    }

    /// Builds a sketch from decoded parts. `None` when the bins are not sorted and unique, a
    /// bucket is out of range, or the bin counts do not add up to `count`.
    pub fn from_parts(
        count: u64,
        sum: u64,
        min: u32,
        max: u32,
        bins: Vec<(u16, u32)>,
    ) -> Option<Self> {
        let sorted = bins.windows(2).all(|pair| pair[0].0 < pair[1].0);
        let in_range = bins
            .iter()
            .all(|(bucket, n)| usize::from(*bucket) < BUCKETS && *n > 0);
        let total = bins
            .iter()
            .try_fold(0u64, |acc, (_, n)| acc.checked_add(u64::from(*n)));
        (sorted && in_range && total == Some(count) && min <= max).then_some(Self {
            count,
            sum,
            min,
            max,
            bins,
        })
    }
}

/// The frame metrics of a sketch window, in the order of [`SketchWindow::metrics`].
pub const FRAME_METRICS: [&str; 6] = [
    "total",
    "build",
    "prepaint",
    "paint",
    "present",
    "input_to_frame",
];

/// The folded frames of one window and one time slice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SketchWindow {
    pub window_scope: u32,
    pub first_mono_us: u64,
    pub last_mono_us: u64,
    pub frames: u64,
    /// Distributions in the order of [`FRAME_METRICS`]. `input_to_frame` records only frames
    /// with input.
    pub metrics: [LogLinearSketch; 6],
    /// Sums of `nodes_created`, `nodes_reused`, `lines_shaped`, and `layers_demoted`.
    pub counters: [u64; 4],
}

impl SketchWindow {
    fn add(&mut self, frame: &FrameRecord) {
        if self.frames == 0 {
            self.first_mono_us = frame.mono_us;
        }
        self.first_mono_us = self.first_mono_us.min(frame.mono_us);
        self.last_mono_us = self.last_mono_us.max(frame.mono_us);
        self.frames += 1;
        let values = [
            frame.total_us,
            frame.build_us,
            frame.prepaint_us,
            frame.paint_us,
            frame.present_us,
        ];
        for (sketch, value) in self.metrics.iter_mut().zip(values) {
            sketch.record(value);
        }
        if frame.input_to_frame_us > 0 {
            self.metrics[5].record(frame.input_to_frame_us);
        }
        let counters = [
            u64::from(frame.nodes_created),
            u64::from(frame.nodes_reused),
            u64::from(frame.lines_shaped),
            u64::from(frame.layers_demoted),
        ];
        for (sum, value) in self.counters.iter_mut().zip(counters) {
            *sum = sum.saturating_add(value);
        }
    }
}

/// How much the output stage folds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum PruneTier {
    /// Keep every fact and the outlier frames. Fold the other frames into sketch windows.
    #[default]
    TierA = 0,
    /// Keep everything without folding (local profiling).
    TierC = 2,
}

static TIER: AtomicU8 = AtomicU8::new(PruneTier::TierA as u8);

/// Switches the tier of all pipelines. The next batch uses it.
pub fn set_prune_tier(tier: PruneTier) {
    TIER.store(tier as u8, Ordering::Relaxed);
}

pub fn prune_tier() -> PruneTier {
    match TIER.load(Ordering::Relaxed) {
        2 => PruneTier::TierC,
        _ => PruneTier::TierA,
    }
}

/// The settings of the Tier-A frame fold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PruneConfig {
    /// A frame at or above this total time stays a raw sample (16_667 µs at 60 Hz).
    pub slow_frame_budget_us: u32,
    /// The length of one fold window on the monotonic clock.
    pub window_us: u64,
}

impl Default for PruneConfig {
    fn default() -> Self {
        Self {
            slow_frame_budget_us: 16_667,
            window_us: 10_000_000,
        }
    }
}

/// The largest number of windows that fold at the same time. More windows close the oldest one.
pub const MAX_OPEN_WINDOWS: usize = 4;

/// Folds regular frames into sketch windows and keeps the outlier frames.
#[derive(Debug, Default)]
pub struct TierAPruner {
    config: PruneConfig,
    open: BTreeMap<u32, (u64, SketchWindow)>,
}

impl TierAPruner {
    pub fn new(config: PruneConfig) -> Self {
        Self {
            config,
            open: BTreeMap::new(),
        }
    }

    /// `true` when Tier-A keeps the frame as a raw sample.
    pub fn is_outlier(&self, frame: &FrameRecord) -> bool {
        let budget = self.config.slow_frame_budget_us;
        frame.total_us >= budget
            || frame.input_to_frame_us >= budget.saturating_mul(2)
            || frame.layers_demoted > 0
            || frame.flags & FRAME_INTERACTION_EDGE != 0
    }

    /// Prunes the frames of one batch in place and adds the closed windows to the batch.
    pub fn process(&mut self, tier: PruneTier, batch: &mut Batch<'_>) {
        if tier == PruneTier::TierC {
            self.flush_into(&mut batch.sketches);
            return;
        }
        let window_us = self.config.window_us.max(1);
        let frames = std::mem::take(&mut batch.frames);
        for frame in frames {
            let slice = frame.mono_us / window_us;
            if self
                .open
                .get(&frame.window_scope)
                .is_some_and(|(s, _)| *s != slice)
                && let Some((_, window)) = self.open.remove(&frame.window_scope)
            {
                batch.sketches.push(window);
            }
            if !self.open.contains_key(&frame.window_scope) && self.open.len() >= MAX_OPEN_WINDOWS {
                let oldest = self
                    .open
                    .iter()
                    .min_by_key(|(_, (_, window))| window.last_mono_us)
                    .map(|(scope, _)| *scope);
                if let Some(window) = oldest.and_then(|scope| self.open.remove(&scope)) {
                    batch.sketches.push(window.1);
                }
            }
            let (_, window) = self.open.entry(frame.window_scope).or_insert_with(|| {
                let window = SketchWindow {
                    window_scope: frame.window_scope,
                    ..SketchWindow::default()
                };
                (slice, window)
            });
            window.add(&frame);
            if self.is_outlier(&frame) {
                batch.frames.push(frame);
            }
            if frame.flags & FRAME_INTERACTION_EDGE != 0
                && let Some((_, window)) = self.open.remove(&frame.window_scope)
            {
                batch.sketches.push(window);
            }
        }
    }

    /// Closes every open window.
    pub fn flush_into(&mut self, sketches: &mut Vec<SketchWindow>) {
        sketches.extend(
            std::mem::take(&mut self.open)
                .into_values()
                .map(|(_, window)| window),
        );
    }
}

/// What the redactor does with one field.
#[derive(Clone, Debug, PartialEq)]
pub enum Redaction {
    Keep,
    /// Cut a string (at a `char` boundary) or a byte field to this many bytes.
    Truncate(usize),
    Drop,
    Custom(OwnedValue),
}

/// A field policy that the output stage applies before a sink sees a fact.
pub trait LegalRedactor: Send + 'static {
    fn redact(&self, schema: &SchemaDescriptor, tag: u16, value: FieldValue<'_>) -> Redaction;
}

/// The redaction slot. It is empty by default and then keeps every field.
#[derive(Default)]
pub struct LegalRedactSlot {
    redactor: Option<Box<dyn LegalRedactor>>,
}

impl LegalRedactSlot {
    pub fn new(redactor: Box<dyn LegalRedactor>) -> Self {
        Self {
            redactor: Some(redactor),
        }
    }

    pub fn apply(&self, fact: &mut FactRecord<'_>) {
        let Some(redactor) = &self.redactor else {
            return;
        };
        let schema = fact.schema;
        fact.fields.retain_mut(|field| {
            match redactor.redact(schema, field.tag, field.value.as_value()) {
                Redaction::Keep => true,
                Redaction::Drop => false,
                Redaction::Custom(value) => {
                    field.value = FieldData::Owned(value);
                    true
                }
                Redaction::Truncate(max) => {
                    field.value = truncate(
                        std::mem::replace(
                            &mut field.value,
                            FieldData::Borrowed(FieldValue::Bool(false)),
                        ),
                        max,
                    );
                    true
                }
            }
        });
    }
}

fn truncate(value: FieldData<'_>, max: usize) -> FieldData<'_> {
    let cut = |text: &str| {
        (0..=max.min(text.len()))
            .rev()
            .find(|i| text.is_char_boundary(*i))
            .unwrap_or(0)
    };
    match value {
        FieldData::Borrowed(FieldValue::Str(text)) => {
            FieldData::Borrowed(FieldValue::Str(&text[..cut(text)]))
        }
        FieldData::Borrowed(FieldValue::Bytes(bytes)) => {
            FieldData::Borrowed(FieldValue::Bytes(&bytes[..max.min(bytes.len())]))
        }
        FieldData::Owned(OwnedValue::Str(text)) => {
            FieldData::Owned(OwnedValue::Str(text[..cut(&text)].into()))
        }
        FieldData::Owned(OwnedValue::Bytes(bytes)) => {
            FieldData::Owned(OwnedValue::Bytes(bytes[..max.min(bytes.len())].into()))
        }
        other => other,
    }
}

/// A custom step of the output stage. It runs after the Tier-A pruner and before redaction.
pub trait Processor: Send + 'static {
    fn process(&mut self, batch: &mut Batch<'_>);
}

/// The output stage: Tier-A pruner, custom processors, then the redaction slot.
#[derive(Default)]
pub struct ProcessorChain {
    pub pruner: TierAPruner,
    pub processors: Vec<Box<dyn Processor>>,
    pub redact: LegalRedactSlot,
}

impl ProcessorChain {
    pub fn run(&mut self, batch: &mut Batch<'_>) {
        self.pruner.process(prune_tier(), batch);
        for processor in &mut self.processors {
            processor.process(batch);
        }
        for fact in &mut batch.facts {
            self.redact.apply(fact);
        }
    }

    /// Closes the open windows into `batch` and runs the custom processors on it.
    pub fn flush(&mut self, batch: &mut Batch<'_>) {
        self.pruner.flush_into(&mut batch.sketches);
        for processor in &mut self.processors {
            processor.process(batch);
        }
    }
}
