//! The `ATEL` decoder. Every count and length is checked against a limit and against the
//! remaining bytes before the decoder allocates for it.

use std::collections::BTreeMap;

use super::{
    FRAME_FACTS, FRAME_GAP, FRAME_SAMPLES, FRAME_SCHEMA, FRAME_SCOPE, FRAME_SKETCH, MAGIC,
    MAX_FIELDS_PER_RECORD, MAX_FRAME_PAYLOAD, MAX_RECORDS, MAX_SCOPE_ATTRS, MAX_SKETCH_METRICS,
    MAX_STRINGS, WIRE_VERSION, WT_FIXED32, WT_FIXED64, WT_LEN, WT_STR_REF, WT_VARINT, unzigzag,
};
use crate::clock::EventId;
use crate::fact::{Delivery, FactClass, FieldType, OwnedValue};
use crate::frame::FrameRecord;
use crate::pruner::{BUCKETS, LogLinearSketch, SketchWindow};
use crate::scope::{ScopeEntry, ScopeId, ScopeKey, ScopeValue};
use crate::sink::{FactEnvelope, GapNotice};

/// Why a stream did not decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    BadMagic,
    UnsupportedVersion(u8),
    Truncated,
    VarintOverflow,
    UnknownWireType(u8),
    BadUtf8,
    /// A count or a length is above a decoder limit or above the remaining bytes.
    Limit(&'static str),
    Invalid(&'static str),
}

/// A schema as the stream describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaInfo {
    pub id: u32,
    pub name: String,
    pub class: Option<FactClass>,
    pub delivery: Option<Delivery>,
    pub fields: Vec<(u16, Option<FieldType>, String)>,
}

/// A decoded fact.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedFact {
    pub envelope: FactEnvelope,
    pub schema_id: u32,
    pub fields: Vec<(u16, OwnedValue)>,
}

/// One decoded frame of the stream.
#[derive(Clone, Debug, PartialEq)]
pub enum WireFrame {
    Schema(SchemaInfo),
    Scope(ScopeEntry),
    Facts {
        device_id: u64,
        facts: Vec<DecodedFact>,
    },
    Samples(Vec<FrameRecord>),
    Sketch(SketchWindow),
    Gap(GapNotice),
    Unknown {
        kind: u8,
        len: usize,
    },
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn bytes(&mut self, len: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.pos.checked_add(len).ok_or(DecodeError::Truncated)?;
        let out = self.buf.get(self.pos..end).ok_or(DecodeError::Truncated)?;
        self.pos = end;
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.bytes(1)?[0])
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.bytes(N)?);
        Ok(out)
    }

    fn uleb(&mut self) -> Result<u64, DecodeError> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            if shift == 63 && byte > 1 {
                return Err(DecodeError::VarintOverflow);
            }
            value |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(DecodeError::VarintOverflow)
    }

    fn delta(&mut self, previous: u64) -> Result<u64, DecodeError> {
        Ok(previous.wrapping_add(unzigzag(self.uleb()?) as u64))
    }

    fn u32_value(&mut self) -> Result<u32, DecodeError> {
        u32::try_from(self.uleb()?).map_err(|_| DecodeError::Invalid("u32 field out of range"))
    }

    /// A count that is at most `limit` and that fits the remaining bytes at `min_item` each.
    fn count(
        &mut self,
        limit: usize,
        min_item: usize,
        what: &'static str,
    ) -> Result<usize, DecodeError> {
        let count = usize::try_from(self.uleb()?).map_err(|_| DecodeError::Limit(what))?;
        if count > limit || count.saturating_mul(min_item) > self.remaining() {
            return Err(DecodeError::Limit(what));
        }
        Ok(count)
    }

    fn str(&mut self) -> Result<&'a str, DecodeError> {
        let len = self.count(MAX_FRAME_PAYLOAD, 1, "string length")?;
        std::str::from_utf8(self.bytes(len)?).map_err(|_| DecodeError::BadUtf8)
    }
}

/// Decodes an `ATEL` stream frame by frame.
pub struct Decoder<'a> {
    reader: Reader<'a>,
    schemas: BTreeMap<u32, SchemaInfo>,
}

impl<'a> Decoder<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader { buf: bytes, pos: 0 };
        if reader.fixed::<4>().map_err(|_| DecodeError::BadMagic)? != MAGIC {
            return Err(DecodeError::BadMagic);
        }
        let version = reader.u8()?;
        if version != WIRE_VERSION {
            return Err(DecodeError::UnsupportedVersion(version));
        }
        reader.bytes(3)?;
        Ok(Self {
            reader,
            schemas: BTreeMap::new(),
        })
    }

    pub fn schema(&self, id: u32) -> Option<&SchemaInfo> {
        self.schemas.get(&id)
    }

    pub fn next_frame(&mut self) -> Result<Option<WireFrame>, DecodeError> {
        if self.reader.remaining() == 0 {
            return Ok(None);
        }
        let kind = self.reader.u8()?;
        let len = self.reader.count(MAX_FRAME_PAYLOAD, 1, "frame payload")?;
        let mut p = Reader {
            buf: self.reader.bytes(len)?,
            pos: 0,
        };
        let frame = match kind {
            FRAME_SCHEMA => {
                let schema = decode_schema(&mut p)?;
                self.schemas.insert(schema.id, schema.clone());
                WireFrame::Schema(schema)
            }
            FRAME_SCOPE => WireFrame::Scope(decode_scope(&mut p)?),
            FRAME_FACTS => self.decode_facts(&mut p)?,
            FRAME_SAMPLES => {
                let count = p.count(MAX_RECORDS, 15, "frame samples")?;
                let mut frames = Vec::with_capacity(count);
                let mut previous = 0u64;
                for _ in 0..count {
                    let mono_us = p.delta(previous)?;
                    previous = mono_us;
                    let virtual_us = p.uleb()?;
                    let mut v = [0u32; 11];
                    for slot in &mut v {
                        *slot = p.u32_value()?;
                    }
                    let small = |value: u64| {
                        u16::try_from(value)
                            .map_err(|_| DecodeError::Invalid("u16 field out of range"))
                    };
                    frames.push(FrameRecord {
                        mono_us,
                        virtual_us,
                        frame_seq: v[0],
                        window_scope: v[1],
                        input_to_frame_us: v[2],
                        total_us: v[3],
                        build_us: v[4],
                        prepaint_us: v[5],
                        paint_us: v[6],
                        present_us: v[7],
                        nodes_created: v[8],
                        nodes_reused: v[9],
                        lines_shaped: v[10],
                        layers_demoted: small(p.uleb()?)?,
                        flags: small(p.uleb()?)?,
                    });
                }
                WireFrame::Samples(frames)
            }
            FRAME_SKETCH => WireFrame::Sketch(decode_sketch_window(&mut p)?),
            FRAME_GAP => WireFrame::Gap(GapNotice {
                first_lost_seq: p.uleb()?,
                last_lost_seq: p.uleb()?,
                dropped_facts: p.uleb()?,
                dropped_frames: p.uleb()?,
            }),
            _ => WireFrame::Unknown { kind, len },
        };
        Ok(Some(frame))
    }

    fn decode_facts(&self, p: &mut Reader<'_>) -> Result<WireFrame, DecodeError> {
        let device_id = p.uleb()?;
        let str_count = p.count(MAX_STRINGS, 1, "string table")?;
        let mut strings = Vec::with_capacity(str_count);
        for _ in 0..str_count {
            strings.push(p.str()?);
        }
        let mut previous = FactEnvelope {
            mono_us: p.uleb()?,
            wall_us: p.uleb()?,
            device_seq: p.uleb()?,
            ..FactEnvelope::default()
        };
        let count = p.count(MAX_RECORDS, 26, "fact records")?;
        let mut facts = Vec::with_capacity(count);
        for _ in 0..count {
            let event_id = EventId(p.fixed::<16>()?);
            let envelope = FactEnvelope {
                event_id,
                device_seq: p.delta(previous.device_seq)?,
                mono_us: p.delta(previous.mono_us)?,
                wall_us: p.delta(previous.wall_us)?,
                scope: ScopeId(p.u32_value()?),
            };
            previous = envelope;
            let schema_id = u32::from_le_bytes(p.fixed::<4>()?);
            let schema = self.schemas.get(&schema_id);
            let field_count = p.count(MAX_FIELDS_PER_RECORD, 1, "fact fields")?;
            let mut fields = Vec::with_capacity(field_count);
            for _ in 0..field_count {
                let key = p.uleb()?;
                let wire_type = (key & 7) as u8;
                let tag = u16::try_from(key >> 3)
                    .map_err(|_| DecodeError::Invalid("field tag out of range"))?;
                let declared = schema
                    .and_then(|s| s.fields.iter().find(|f| f.0 == tag))
                    .and_then(|f| f.1);
                let value = match wire_type {
                    WT_VARINT => {
                        let raw = p.uleb()?;
                        match declared {
                            Some(FieldType::I64) => OwnedValue::I64(unzigzag(raw)),
                            Some(FieldType::Bool) => OwnedValue::Bool(raw != 0),
                            _ => OwnedValue::U64(raw),
                        }
                    }
                    WT_FIXED64 => {
                        OwnedValue::F64(f64::from_bits(u64::from_le_bytes(p.fixed::<8>()?)))
                    }
                    WT_FIXED32 => OwnedValue::U64(u64::from(u32::from_le_bytes(p.fixed::<4>()?))),
                    WT_LEN => {
                        let len = p.count(MAX_FRAME_PAYLOAD, 1, "field length")?;
                        let bytes = p.bytes(len)?;
                        match (declared, std::str::from_utf8(bytes)) {
                            (Some(FieldType::Str), Ok(text)) => OwnedValue::Str(text.into()),
                            _ => OwnedValue::Bytes(bytes.into()),
                        }
                    }
                    WT_STR_REF => {
                        let index = usize::try_from(p.uleb()?).unwrap_or(usize::MAX);
                        let text = strings
                            .get(index)
                            .ok_or(DecodeError::Invalid("string index out of range"))?;
                        OwnedValue::Str((*text).into())
                    }
                    other => return Err(DecodeError::UnknownWireType(other)),
                };
                // A tag that the schema does not declare is a field of a newer writer: skip it.
                if schema.is_none() || declared.is_some() {
                    fields.push((tag, value));
                }
            }
            facts.push(DecodedFact {
                envelope,
                schema_id,
                fields,
            });
        }
        Ok(WireFrame::Facts { device_id, facts })
    }
}

fn decode_schema(p: &mut Reader<'_>) -> Result<SchemaInfo, DecodeError> {
    let id = u32::from_le_bytes(p.fixed::<4>()?);
    let class = FactClass::from_u8(p.u8()?);
    let delivery = Delivery::from_u8(p.u8()?);
    let name = p.str()?.to_owned();
    let count = p.count(MAX_FIELDS_PER_RECORD, 3, "schema fields")?;
    let mut fields = Vec::with_capacity(count);
    for _ in 0..count {
        let tag =
            u16::try_from(p.uleb()?).map_err(|_| DecodeError::Invalid("field tag out of range"))?;
        let ty = FieldType::from_u8(p.u8()?);
        fields.push((tag, ty, p.str()?.to_owned()));
    }
    Ok(SchemaInfo {
        id,
        name,
        class,
        delivery,
        fields,
    })
}

fn decode_scope(p: &mut Reader<'_>) -> Result<ScopeEntry, DecodeError> {
    let id = ScopeId(p.u32_value()?);
    let parent = ScopeId(p.u32_value()?);
    let count = p.count(MAX_SCOPE_ATTRS, 3, "scope attributes")?;
    let mut attrs = Vec::with_capacity(count);
    for _ in 0..count {
        let key = ScopeKey::from_u8(p.u8()?);
        let value = match p.u8()? {
            0 => ScopeValue::Str(p.str()?.into()),
            1 => ScopeValue::U64(p.uleb()?),
            _ => return Err(DecodeError::Invalid("unknown scope value type")),
        };
        if let Some(key) = key {
            attrs.push((key, value));
        }
    }
    Ok(ScopeEntry {
        id,
        parent,
        attrs: attrs.into(),
    })
}

fn decode_sketch(p: &mut Reader<'_>) -> Result<LogLinearSketch, DecodeError> {
    let count = p.uleb()?;
    let sum = p.uleb()?;
    let min = p.u32_value()?;
    let max = p.u32_value()?;
    let bin_count = p.count(BUCKETS, 2, "sketch bins")?;
    let mut bins = Vec::with_capacity(bin_count);
    let mut bucket = 0u64;
    for index in 0..bin_count {
        let delta = p.uleb()?;
        if index > 0 && delta == 0 {
            return Err(DecodeError::Invalid("sketch bins not increasing"));
        }
        bucket = bucket.saturating_add(delta);
        let bucket = u16::try_from(bucket)
            .map_err(|_| DecodeError::Invalid("sketch bucket out of range"))?;
        bins.push((bucket, p.u32_value()?));
    }
    LogLinearSketch::from_parts(count, sum, min, max, bins)
        .ok_or(DecodeError::Invalid("inconsistent sketch"))
}

fn decode_sketch_window(p: &mut Reader<'_>) -> Result<SketchWindow, DecodeError> {
    let mut window = SketchWindow {
        window_scope: p.u32_value()?,
        first_mono_us: p.uleb()?,
        last_mono_us: p.uleb()?,
        frames: p.uleb()?,
        ..SketchWindow::default()
    };
    let metrics = p.count(MAX_SKETCH_METRICS, 5, "sketch metrics")?;
    for index in 0..metrics {
        let sketch = decode_sketch(p)?;
        if let Some(slot) = window.metrics.get_mut(index) {
            *slot = sketch;
        }
    }
    let counters = p.count(MAX_SKETCH_METRICS, 1, "sketch counters")?;
    for index in 0..counters {
        let value = p.uleb()?;
        if let Some(slot) = window.counters.get_mut(index) {
            *slot = value;
        }
    }
    Ok(window)
}
