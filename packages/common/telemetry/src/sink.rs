//! Output records, the batch that a sink receives, and the default sinks.

use std::sync::Arc;

use crate::clock::EventId;
use crate::codec::Encoder;
use crate::fact::{FieldData, FieldValue, SchemaDescriptor};
use crate::frame::FrameRecord;
use crate::pruner::SketchWindow;
use crate::scope::{ScopeId, scopes};

/// The envelope of every fact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FactEnvelope {
    pub event_id: EventId,
    /// Monotonic for one device: the pipeline starts it at `PipelineConfig::seq_base`.
    pub device_seq: u64,
    pub mono_us: u64,
    pub wall_us: u64,
    pub scope: ScopeId,
}

/// One field of an output fact.
#[derive(Clone, Debug, PartialEq)]
pub struct FactField<'a> {
    pub tag: u16,
    pub value: FieldData<'a>,
}

/// One fact on its way to a sink.
#[derive(Clone, Debug, PartialEq)]
pub struct FactRecord<'a> {
    pub envelope: FactEnvelope,
    pub schema: &'static SchemaDescriptor,
    pub fields: Vec<FactField<'a>>,
}

impl FactRecord<'_> {
    pub fn field(&self, tag: u16) -> Option<FieldValue<'_>> {
        self.fields
            .iter()
            .find(|field| field.tag == tag)
            .map(|field| field.value.as_value())
    }
}

/// Facts and frames that the bounded ring dropped. The sequence range covers every dropped fact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GapNotice {
    pub first_lost_seq: u64,
    pub last_lost_seq: u64,
    pub dropped_facts: u64,
    pub dropped_frames: u64,
}

/// What a sink receives after the output stage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Batch<'a> {
    pub device_id: u64,
    pub facts: Vec<FactRecord<'a>>,
    pub frames: Vec<FrameRecord>,
    pub sketches: Vec<SketchWindow>,
    pub gaps: Vec<GapNotice>,
}

impl Batch<'_> {
    pub fn is_empty(&self) -> bool {
        self.facts.is_empty()
            && self.frames.is_empty()
            && self.sketches.is_empty()
            && self.gaps.is_empty()
    }
}

/// The output of best-effort facts and frames. The collector calls it off the hot path.
pub trait Sink: Send + 'static {
    fn accept(&mut self, batch: &Batch<'_>);

    /// Called by an explicit flush after the last batch.
    fn flush(&mut self) {}
}

/// Drops everything.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullSink;

impl Sink for NullSink {
    fn accept(&mut self, _batch: &Batch<'_>) {}
}

/// A durable sink refused or failed to store a fact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DurableError(pub &'static str);

/// The synchronous output of audit facts. They never go through the ring.
pub trait DurableSink: Send + Sync + 'static {
    fn write_durable(&self, fact: &FactRecord<'_>) -> Result<(), DurableError>;
}

/// Accepts and drops every audit fact.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullDurableSink;

impl DurableSink for NullDurableSink {
    fn write_durable(&self, _fact: &FactRecord<'_>) -> Result<(), DurableError> {
        Ok(())
    }
}

/// Encodes each batch as an `ATEL` stream chunk and gives the bytes to a callback.
///
/// The first chunk starts with the stream header. Each schema and scope goes into the stream
/// once, before its first use.
pub struct WireSink<F: FnMut(&[u8]) + Send + 'static> {
    encoder: Encoder,
    buffer: Vec<u8>,
    write: F,
}

impl<F: FnMut(&[u8]) + Send + 'static> WireSink<F> {
    pub fn new(write: F) -> Self {
        Self {
            encoder: Encoder::new(),
            buffer: Vec::new(),
            write,
        }
    }
}

impl<F: FnMut(&[u8]) + Send + 'static> Sink for WireSink<F> {
    fn accept(&mut self, batch: &Batch<'_>) {
        self.buffer.clear();
        self.encoder.encode_batch(batch, scopes(), &mut self.buffer);
        if !self.buffer.is_empty() {
            (self.write)(&self.buffer);
        }
    }
}

impl<S: Sink + ?Sized> Sink for Box<S> {
    fn accept(&mut self, batch: &Batch<'_>) {
        (**self).accept(batch);
    }

    fn flush(&mut self) {
        (**self).flush();
    }
}

impl<D: DurableSink + ?Sized> DurableSink for Arc<D> {
    fn write_durable(&self, fact: &FactRecord<'_>) -> Result<(), DurableError> {
        (**self).write_durable(fact)
    }
}
