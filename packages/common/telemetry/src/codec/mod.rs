//! `ATEL` v1: the deterministic binary wire format, with no dependencies.
//!
//! A stream is an 8-byte header (`ATEL`, version, flags, reserved) and frames. Each frame is
//! `kind: u8`, `payload_len: uleb128`, and the payload, so a decoder skips an unknown kind. Inside
//! payloads, integers are unsigned LEB128, signed values and deltas are ZigZag LEB128, and each
//! fact field starts with the key `(u32::from(tag) << 3) | wire_type`, so a decoder skips an
//! unknown field by its wire type.

use std::collections::{BTreeMap, BTreeSet};

use crate::fact::{FieldType, FieldValue};
use crate::frame::FrameRecord;
use crate::pruner::{LogLinearSketch, PruneTier, prune_tier};
use crate::scope::{ScopeId, ScopeTable, ScopeValue};
use crate::sink::Batch;

mod decode;

pub use decode::{DecodeError, DecodedFact, Decoder, SchemaInfo, WireFrame};

pub const MAGIC: [u8; 4] = *b"ATEL";
pub const WIRE_VERSION: u8 = 1;
/// Stream flag: the stream started under [`PruneTier::TierA`].
pub const FLAG_TIER_A: u8 = 1;

pub const FRAME_SCHEMA: u8 = 0x01;
pub const FRAME_SCOPE: u8 = 0x02;
pub const FRAME_FACTS: u8 = 0x03;
pub const FRAME_SKETCH: u8 = 0x04;
pub const FRAME_GAP: u8 = 0x05;
pub const FRAME_SAMPLES: u8 = 0x06;

pub const WT_VARINT: u8 = 0;
pub const WT_FIXED64: u8 = 1;
pub const WT_LEN: u8 = 2;
pub const WT_FIXED32: u8 = 3;
pub const WT_STR_REF: u8 = 4;

/// Decoder limits against malformed input.
pub const MAX_FRAME_PAYLOAD: usize = 64 << 20;
pub const MAX_RECORDS: usize = 1 << 20;
pub const MAX_STRINGS: usize = 1 << 20;
pub const MAX_FIELDS_PER_RECORD: usize = 1024;
pub const MAX_SCOPE_ATTRS: usize = 64;
pub const MAX_SKETCH_METRICS: usize = 16;

/// The wire type of a field type.
pub const fn wire_type_of(ty: FieldType) -> u8 {
    match ty {
        FieldType::U64 | FieldType::I64 | FieldType::Bool => WT_VARINT,
        FieldType::F64 => WT_FIXED64,
        FieldType::Bytes => WT_LEN,
        FieldType::Str => WT_STR_REF,
    }
}

pub fn put_uleb(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

pub const fn zigzag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

pub const fn unzigzag(value: u64) -> i64 {
    ((value >> 1) as i64) ^ -((value & 1) as i64)
}

fn put_delta(out: &mut Vec<u8>, current: u64, previous: u64) {
    put_uleb(out, zigzag(current.wrapping_sub(previous) as i64));
}

fn put_str(out: &mut Vec<u8>, text: &str) {
    put_uleb(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

/// The encoder of one stream.
#[derive(Debug, Default)]
pub struct Encoder {
    started: bool,
    schemas: BTreeSet<u32>,
    scopes: BTreeSet<u32>,
    payload: Vec<u8>,
}

impl Encoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends the frames of `batch` to `out`, with the stream header first on the first call.
    pub fn encode_batch(&mut self, batch: &Batch<'_>, table: &ScopeTable, out: &mut Vec<u8>) {
        if batch.is_empty() {
            return;
        }
        if !self.started {
            self.started = true;
            let flags = if prune_tier() == PruneTier::TierA {
                FLAG_TIER_A
            } else {
                0
            };
            out.extend_from_slice(&MAGIC);
            out.extend_from_slice(&[WIRE_VERSION, flags, 0, 0]);
        }
        for fact in &batch.facts {
            let schema = fact.schema;
            if self.schemas.insert(schema.id) {
                let p = &mut self.payload;
                p.clear();
                p.extend_from_slice(&schema.id.to_le_bytes());
                p.extend_from_slice(&[schema.class as u8, schema.delivery as u8]);
                put_str(p, schema.name);
                put_uleb(p, schema.fields.len() as u64);
                for field in schema.fields {
                    put_uleb(p, u64::from(field.tag));
                    p.push(field.ty as u8);
                    put_str(p, field.name);
                }
                self.flush_frame(FRAME_SCHEMA, out);
            }
        }
        let scope_ids = batch
            .facts
            .iter()
            .map(|fact| fact.envelope.scope.0)
            .chain(batch.frames.iter().map(|frame| frame.window_scope))
            .chain(batch.sketches.iter().map(|sketch| sketch.window_scope));
        for id in scope_ids.collect::<BTreeSet<_>>() {
            self.encode_scope(ScopeId(id), table, out, 0);
        }
        if !batch.facts.is_empty() {
            self.encode_facts(batch, out);
        }
        if !batch.frames.is_empty() {
            let p = &mut self.payload;
            p.clear();
            put_uleb(p, batch.frames.len() as u64);
            let mut previous = 0u64;
            for frame in &batch.frames {
                put_delta(p, frame.mono_us, previous);
                previous = frame.mono_us;
                put_uleb(p, frame.virtual_us);
                for value in frame_u32_fields(frame) {
                    put_uleb(p, u64::from(value));
                }
                put_uleb(p, u64::from(frame.layers_demoted));
                put_uleb(p, u64::from(frame.flags));
            }
            self.flush_frame(FRAME_SAMPLES, out);
        }
        for sketch in &batch.sketches {
            let p = &mut self.payload;
            p.clear();
            for value in [
                u64::from(sketch.window_scope),
                sketch.first_mono_us,
                sketch.last_mono_us,
                sketch.frames,
                sketch.metrics.len() as u64,
            ] {
                put_uleb(p, value);
            }
            for metric in &sketch.metrics {
                encode_sketch(p, metric);
            }
            put_uleb(p, sketch.counters.len() as u64);
            for counter in sketch.counters {
                put_uleb(p, counter);
            }
            self.flush_frame(FRAME_SKETCH, out);
        }
        for gap in &batch.gaps {
            let p = &mut self.payload;
            p.clear();
            for value in [
                gap.first_lost_seq,
                gap.last_lost_seq,
                gap.dropped_facts,
                gap.dropped_frames,
            ] {
                put_uleb(p, value);
            }
            self.flush_frame(FRAME_GAP, out);
        }
    }

    fn encode_scope(&mut self, id: ScopeId, table: &ScopeTable, out: &mut Vec<u8>, depth: usize) {
        if id == ScopeId::ROOT || depth > 32 || self.scopes.contains(&id.0) {
            return;
        }
        let Some(entry) = table.get(id) else {
            return;
        };
        self.encode_scope(entry.parent, table, out, depth + 1);
        self.scopes.insert(id.0);
        let p = &mut self.payload;
        p.clear();
        put_uleb(p, u64::from(entry.id.0));
        put_uleb(p, u64::from(entry.parent.0));
        put_uleb(p, entry.attrs.len() as u64);
        for (key, value) in &entry.attrs {
            p.push(*key as u8);
            match value {
                ScopeValue::Str(text) => {
                    p.push(0);
                    put_str(p, text);
                }
                ScopeValue::U64(number) => {
                    p.push(1);
                    put_uleb(p, *number);
                }
            }
        }
        self.flush_frame(FRAME_SCOPE, out);
    }

    fn encode_facts(&mut self, batch: &Batch<'_>, out: &mut Vec<u8>) {
        let mut strings: Vec<&str> = Vec::new();
        let mut string_index: BTreeMap<&str, u64> = BTreeMap::new();
        for fact in &batch.facts {
            for field in &fact.fields {
                if let FieldValue::Str(text) = field.value.as_value()
                    && !string_index.contains_key(text)
                {
                    string_index.insert(text, strings.len() as u64);
                    strings.push(text);
                }
            }
        }
        let p = &mut self.payload;
        p.clear();
        put_uleb(p, batch.device_id);
        put_uleb(p, strings.len() as u64);
        for text in &strings {
            put_str(p, text);
        }
        let base = batch
            .facts
            .first()
            .map(|fact| fact.envelope)
            .unwrap_or_default();
        put_uleb(p, base.mono_us);
        put_uleb(p, base.wall_us);
        put_uleb(p, base.device_seq);
        put_uleb(p, batch.facts.len() as u64);
        let mut previous = base;
        for fact in &batch.facts {
            let envelope = fact.envelope;
            p.extend_from_slice(&envelope.event_id.0);
            put_delta(p, envelope.device_seq, previous.device_seq);
            put_delta(p, envelope.mono_us, previous.mono_us);
            put_delta(p, envelope.wall_us, previous.wall_us);
            previous = envelope;
            put_uleb(p, u64::from(envelope.scope.0));
            p.extend_from_slice(&fact.schema.id.to_le_bytes());
            put_uleb(p, fact.fields.len() as u64);
            for field in &fact.fields {
                let value = field.value.as_value();
                let wire_type = wire_type_of(value.field_type());
                put_uleb(
                    p,
                    (u64::from(u32::from(field.tag) << 3)) | u64::from(wire_type),
                );
                match value {
                    FieldValue::U64(v) => put_uleb(p, v),
                    FieldValue::I64(v) => put_uleb(p, zigzag(v)),
                    FieldValue::Bool(v) => put_uleb(p, u64::from(v)),
                    FieldValue::F64(v) => p.extend_from_slice(&v.to_bits().to_le_bytes()),
                    FieldValue::Bytes(v) => {
                        put_uleb(p, v.len() as u64);
                        p.extend_from_slice(v);
                    }
                    FieldValue::Str(v) => put_uleb(p, string_index.get(v).copied().unwrap_or(0)),
                }
            }
        }
        self.flush_frame(FRAME_FACTS, out);
    }

    fn flush_frame(&mut self, kind: u8, out: &mut Vec<u8>) {
        out.push(kind);
        put_uleb(out, self.payload.len() as u64);
        out.extend_from_slice(&self.payload);
    }
}

fn frame_u32_fields(frame: &FrameRecord) -> [u32; 11] {
    [
        frame.frame_seq,
        frame.window_scope,
        frame.input_to_frame_us,
        frame.total_us,
        frame.build_us,
        frame.prepaint_us,
        frame.paint_us,
        frame.present_us,
        frame.nodes_created,
        frame.nodes_reused,
        frame.lines_shaped,
    ]
}

fn encode_sketch(p: &mut Vec<u8>, sketch: &LogLinearSketch) {
    for value in [
        sketch.count(),
        sketch.sum(),
        u64::from(sketch.min()),
        u64::from(sketch.max()),
        sketch.bins().len() as u64,
    ] {
        put_uleb(p, value);
    }
    let mut previous = 0u16;
    for &(bucket, count) in sketch.bins() {
        put_uleb(p, u64::from(bucket - previous));
        put_uleb(p, u64::from(count));
        previous = bucket;
    }
}
