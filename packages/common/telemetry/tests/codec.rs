//! `ATEL` encoder and decoder: round trips, forward compatibility, and malformed input.

use telemetry::{
    Batch, DecodeError, Decoder, Encoder, FactEnvelope, FactField, FactRecord, FactSchema,
    FieldData, FieldValue, FrameRecord, GapNotice, LogLinearSketch, OwnedValue, ScopeId, ScopeKey,
    ScopeTable, SketchWindow, WireFrame, put_uleb, splitmix64, zigzag,
};

telemetry::define_fact! {
    pub struct Wide<'a> = "codec.wide" (Product, BestEffort) {
        1 => count: u64,
        2 => delta: i64,
        3 => ratio: f64,
        4 => ok: bool,
        5 => label: str,
        6 => blob: bytes,
        65535 => last: str,
    }
}

fn record<'a>(
    seq: u64,
    mono_us: u64,
    wall_us: u64,
    scope: ScopeId,
    fact: &'a Wide<'a>,
) -> FactRecord<'a> {
    let schema = Wide::schema();
    FactRecord {
        envelope: FactEnvelope {
            event_id: telemetry::EventId([seq as u8; 16]),
            device_seq: seq,
            mono_us,
            wall_us,
            scope,
        },
        schema,
        fields: schema
            .fields
            .iter()
            .enumerate()
            .map(|(index, spec)| FactField {
                tag: spec.tag,
                value: FieldData::Borrowed(fact.field(index)),
            })
            .collect(),
    }
}

fn decode_all(bytes: &[u8]) -> Result<Vec<WireFrame>, DecodeError> {
    let mut decoder = Decoder::new(bytes)?;
    let mut frames = Vec::new();
    while let Some(frame) = decoder.next_frame()? {
        frames.push(frame);
    }
    Ok(frames)
}

fn sample_stream(table: &ScopeTable) -> (Vec<u8>, Vec<FactRecord<'static>>) {
    static A: Wide<'static> = Wide {
        count: u64::MAX,
        delta: i64::MIN,
        ratio: -0.25,
        ok: true,
        label: "same",
        blob: &[0, 255],
        last: "same",
    };
    static B: Wide<'static> = Wide {
        count: 0,
        delta: 7,
        ratio: f64::MAX,
        ok: false,
        label: "other",
        blob: &[],
        last: "é",
    };
    let parent = table.intern(ScopeId::ROOT, [(ScopeKey::Workspace, "w".into())]);
    let scope = table.intern(
        parent,
        [(ScopeKey::Doc, "d".into()), (ScopeKey::Blocks, 3u64.into())],
    );
    // Out-of-order sequence numbers and a monotonic clock that goes back: deltas are signed.
    let facts = vec![
        record(10, 500, 1_000, scope, &A),
        record(5, 400, 900, ScopeId::ROOT, &B),
        record(u64::MAX, 0, u64::MAX, scope, &A),
    ];
    let mut sketch = LogLinearSketch::default();
    for value in [1, 200, 70_000_000] {
        sketch.record(value);
    }
    let window = SketchWindow {
        window_scope: scope.0,
        first_mono_us: 1,
        last_mono_us: 9,
        frames: 3,
        metrics: std::array::from_fn(|_| sketch.clone()),
        counters: [1, 2, 3, 4],
    };
    let frames = vec![
        FrameRecord {
            mono_us: 900,
            window_scope: scope.0,
            total_us: 40_000,
            flags: 3,
            layers_demoted: 2,
            ..FrameRecord::default()
        },
        FrameRecord {
            mono_us: 100,
            frame_seq: u32::MAX,
            ..FrameRecord::default()
        },
    ];
    let gap = GapNotice {
        first_lost_seq: 4,
        last_lost_seq: 9,
        dropped_facts: 6,
        dropped_frames: 1,
    };
    let mut encoder = Encoder::new();
    let mut bytes = Vec::new();
    encoder.encode_batch(
        &Batch {
            device_id: 42,
            facts: facts[..2].to_vec(),
            frames,
            sketches: vec![window],
            gaps: vec![gap],
        },
        table,
        &mut bytes,
    );
    encoder.encode_batch(
        &Batch {
            device_id: 42,
            facts: facts[2..].to_vec(),
            ..Batch::default()
        },
        table,
        &mut bytes,
    );
    (bytes, facts)
}

#[test]
fn round_trip_keeps_every_frame_kind_and_sends_schemas_and_scopes_once() {
    let table = ScopeTable::new();
    let (bytes, facts) = sample_stream(&table);
    assert_eq!(&bytes[..5], b"ATEL\x01");
    let frames = decode_all(&bytes).unwrap();
    let kinds: Vec<&str> = frames
        .iter()
        .map(|frame| match frame {
            WireFrame::Schema(_) => "schema",
            WireFrame::Scope(_) => "scope",
            WireFrame::Facts { .. } => "facts",
            WireFrame::Samples(_) => "samples",
            WireFrame::Sketch(_) => "sketch",
            WireFrame::Gap(_) => "gap",
            WireFrame::Unknown { .. } => "unknown",
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "schema", "scope", "scope", "facts", "samples", "sketch", "gap", "facts"
        ]
    );

    let mut decoded = Vec::new();
    for frame in &frames {
        match frame {
            WireFrame::Facts { device_id, facts } => {
                assert_eq!(*device_id, 42);
                decoded.extend(facts.iter().cloned());
            }
            WireFrame::Scope(entry) => assert_eq!(Some(entry), table.get(entry.id).as_deref()),
            WireFrame::Samples(samples) => {
                assert_eq!(samples[0].total_us, 40_000);
                assert_eq!(samples[1].frame_seq, u32::MAX);
                assert_eq!(samples[1].mono_us, 100);
            }
            WireFrame::Sketch(window) => {
                assert_eq!(window.metrics[0].count(), 3);
                assert_eq!(window.metrics[5].max(), 70_000_000);
                assert_eq!(window.counters, [1, 2, 3, 4]);
            }
            WireFrame::Gap(gap) => assert_eq!((gap.first_lost_seq, gap.dropped_facts), (4, 6)),
            _ => {}
        }
    }
    assert_eq!(decoded.len(), facts.len());
    for (decoded, original) in decoded.iter().zip(&facts) {
        assert_eq!(decoded.envelope, original.envelope);
        assert_eq!(decoded.schema_id, telemetry::fnv1a32("codec.wide"));
        let expected: Vec<(u16, OwnedValue)> = original
            .fields
            .iter()
            .map(|field| (field.tag, field.value.as_value().to_owned_value()))
            .collect();
        assert_eq!(decoded.fields, expected);
    }
}

fn header() -> Vec<u8> {
    b"ATEL\x01\x00\x00\x00".to_vec()
}

fn frame(out: &mut Vec<u8>, kind: u8, payload: &[u8]) {
    out.push(kind);
    put_uleb(out, payload.len() as u64);
    out.extend_from_slice(payload);
}

/// A schema `s` with one `u64` field (tag 1).
fn schema_payload() -> Vec<u8> {
    let mut p = 7u32.to_le_bytes().to_vec();
    p.extend_from_slice(&[0, 0, 1, b's', 1, 1, 0, 1, b'n']);
    p
}

/// One fact of schema 7 with the given raw field bytes.
fn facts_payload(field_count: u64, fields: &[u8]) -> Vec<u8> {
    let mut p = Vec::new();
    for value in [0u64, 0, 0, 0, 0, 1] {
        put_uleb(&mut p, value);
    }
    p.extend_from_slice(&[0u8; 16]);
    for value in [0u64, zigzag(0) + 2, 0, 0] {
        put_uleb(&mut p, value);
    }
    p.extend_from_slice(&7u32.to_le_bytes());
    put_uleb(&mut p, field_count);
    p.extend_from_slice(fields);
    p
}

#[test]
fn decoder_skips_unknown_frames_and_undeclared_fields() {
    let mut bytes = header();
    frame(&mut bytes, 0x7F, b"future");
    frame(&mut bytes, 0x01, &schema_payload());
    // Tag 1 (declared varint), tag 2 fixed64, tag 3 len-delimited, tag 4 fixed32.
    let mut fields = vec![1 << 3, 9, (2 << 3) | 1];
    fields.extend_from_slice(&[0xAA; 8]);
    fields.extend_from_slice(&[(3 << 3) | 2, 2, b'x', b'y', (4 << 3) | 3, 1, 2, 3, 4]);
    frame(&mut bytes, 0x03, &facts_payload(4, &fields));
    let frames = decode_all(&bytes).unwrap();
    assert_eq!(frames[0], WireFrame::Unknown { kind: 0x7F, len: 6 });
    let WireFrame::Facts { facts, .. } = &frames[2] else {
        panic!("third frame holds facts");
    };
    assert_eq!(facts[0].fields, [(1, OwnedValue::U64(9))]);
    assert_eq!(facts[0].envelope.mono_us, 1);
}

#[test]
fn decoder_rejects_undefined_wire_types_and_bad_headers() {
    for wire_type in 5u8..=7 {
        let mut bytes = header();
        frame(
            &mut bytes,
            0x03,
            &facts_payload(1, &[(1 << 3) | wire_type, 0]),
        );
        assert_eq!(
            decode_all(&bytes),
            Err(DecodeError::UnknownWireType(wire_type))
        );
    }
    for (bytes, error) in [
        (b"XTEL\x01\x00\x00\x00".to_vec(), DecodeError::BadMagic),
        (
            b"ATEL\x02\x00\x00\x00".to_vec(),
            DecodeError::UnsupportedVersion(2),
        ),
        (b"AT".to_vec(), DecodeError::BadMagic),
    ] {
        assert_eq!(decode_all(&bytes).err(), Some(error));
    }
}

#[test]
fn decoder_bounds_counts_before_it_allocates() {
    for (kind, payload) in [
        // A string table that claims u32::MAX strings.
        (0x03u8, {
            let mut p = vec![0];
            put_uleb(&mut p, u64::from(u32::MAX));
            p
        }),
        // A schema that claims 1_000 fields in 3 bytes.
        (0x01, {
            let mut p = 7u32.to_le_bytes().to_vec();
            p.extend_from_slice(&[0, 0, 0]);
            put_uleb(&mut p, 1_000);
            p
        }),
        // A frame sample count above the remaining bytes.
        (0x06, {
            let mut p = Vec::new();
            put_uleb(&mut p, 1 << 40);
            p
        }),
    ] {
        let mut bytes = header();
        frame(&mut bytes, kind, &payload);
        assert!(
            matches!(decode_all(&bytes), Err(DecodeError::Limit(_))),
            "kind {kind}"
        );
    }
    // A frame length above the remaining bytes.
    let mut bytes = header();
    bytes.push(0x03);
    put_uleb(&mut bytes, 1 << 30);
    assert!(decode_all(&bytes).is_err());
    // An over-long varint.
    let mut bytes = header();
    bytes.extend_from_slice(&[0x05, 11]);
    bytes.extend_from_slice(&[0xFF; 11]);
    assert_eq!(decode_all(&bytes), Err(DecodeError::VarintOverflow));
}

#[test]
fn malformed_streams_never_panic() {
    let table = ScopeTable::new();
    let (bytes, _) = sample_stream(&table);
    for len in 0..bytes.len() {
        let _ = decode_all(&bytes[..len]);
    }
    let mut state = 1u64;
    for _ in 0..4_000 {
        let mut mutated = bytes.clone();
        for _ in 0..3 {
            state = splitmix64(state);
            let at = 8 + (state as usize) % (mutated.len() - 8);
            mutated[at] = (state >> 32) as u8;
        }
        let _ = decode_all(&mutated);
    }
}

#[test]
fn field_keys_widen_tags_before_the_shift() {
    let fact = Wide {
        count: 1,
        delta: 0,
        ratio: 0.0,
        ok: false,
        label: "",
        blob: &[],
        last: "z",
    };
    let table = ScopeTable::new();
    let mut bytes = Vec::new();
    Encoder::new().encode_batch(
        &Batch {
            facts: vec![record(0, 0, 0, ScopeId::ROOT, &fact)],
            ..Batch::default()
        },
        &table,
        &mut bytes,
    );
    // Key of tag 65535 with wire type 4: 524_284 as LEB128.
    let mut key = Vec::new();
    put_uleb(&mut key, (65_535u64 << 3) | 4);
    assert!(bytes.windows(key.len()).any(|window| window == key));
    let frames = decode_all(&bytes).unwrap();
    let Some(WireFrame::Facts { facts, .. }) = frames.last() else {
        panic!("last frame holds facts");
    };
    assert_eq!(
        facts[0].fields.last(),
        Some(&(65_535, OwnedValue::Str("z".into())))
    );
    assert_eq!(
        FieldValue::Str("z").to_owned_value(),
        OwnedValue::Str("z".into())
    );
}
