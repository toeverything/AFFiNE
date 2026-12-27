//! End-to-end tests of the installed pipeline. The pipeline is process-wide, so each test holds
//! `SERIAL` while it runs.

use std::sync::{Arc, Mutex, MutexGuard};

use telemetry::{
    Batch, Decoder, DrainMode, DurableError, DurableSink, FRAME_INTERACTION_EDGE, FactEnvelope,
    FactRecord, FieldValue, FrameRecord, GapNotice, Interest, LegalRedactSlot, LegalRedactor,
    ManualClock, OwnedValue, Pipeline, PipelineConfig, PruneTier, QUEUE_SLABS, Redaction,
    SchemaDescriptor, ScopeId, ScopeKey, Sink, SketchWindow, WireFrame, WireSink,
};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    telemetry::shutdown();
    telemetry::set_prune_tier(PruneTier::TierA);
    guard
}

telemetry::define_fact! {
    pub struct DocOpened<'a> = "test.doc_open" (Product, BestEffort) {
        1 => doc: str,
        2 => blocks: u64,
        3 => ok: bool,
    }
}

telemetry::define_fact! {
    pub struct SpanDone = "test.span" (Perf, BestEffort) {
        1 => dur_us: u64,
    }
}

telemetry::define_fact! {
    pub struct MemberRemoved<'a> = "test.audit.member_removed" (Audit, Durable) {
        1 => member: str,
    }
}

type OwnedFact = (FactEnvelope, &'static str, Vec<(u16, OwnedValue)>);

#[derive(Default)]
struct Captured {
    facts: Vec<OwnedFact>,
    frames: Vec<FrameRecord>,
    sketches: Vec<SketchWindow>,
    gaps: Vec<GapNotice>,
    device_ids: Vec<u64>,
    flushes: usize,
}

#[derive(Clone, Default)]
struct CaptureSink(Arc<Mutex<Captured>>);

impl CaptureSink {
    fn take(&self) -> Captured {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

fn owned(record: &FactRecord<'_>) -> OwnedFact {
    let fields = record
        .fields
        .iter()
        .map(|field| (field.tag, field.value.as_value().to_owned_value()))
        .collect();
    (record.envelope, record.schema.name, fields)
}

impl Sink for CaptureSink {
    fn accept(&mut self, batch: &Batch<'_>) {
        let mut captured = self.0.lock().unwrap();
        captured.facts.extend(batch.facts.iter().map(owned));
        captured.frames.extend_from_slice(&batch.frames);
        captured.sketches.extend(batch.sketches.iter().cloned());
        captured.gaps.extend_from_slice(&batch.gaps);
        captured.device_ids.push(batch.device_id);
    }

    fn flush(&mut self) {
        self.0.lock().unwrap().flushes += 1;
    }
}

fn manual_pipeline(clock: &Arc<ManualClock>, sink: impl Sink) -> Pipeline {
    let mut pipeline = Pipeline::new(clock.clone(), sink);
    pipeline.drain = DrainMode::Manual;
    pipeline.config = PipelineConfig {
        device_id: 77,
        seq_base: 1_000,
    };
    pipeline
}

fn frame(mono_us: u64, total_us: u32) -> FrameRecord {
    FrameRecord {
        mono_us,
        window_scope: 9,
        total_us,
        build_us: total_us / 2,
        ..FrameRecord::default()
    }
}

#[test]
fn null_sink_by_default_collects_nothing() {
    let _serial = serial();
    let before = telemetry::stats();
    assert!(!telemetry::is_class_enabled(telemetry::FactClass::Product));
    assert!(!telemetry::frame_probe_enabled());
    let mut evaluated = false;
    telemetry::emit!({
        evaluated = true;
        SpanDone { dur_us: 1 }
    });
    assert!(!evaluated, "emit! must not build the fact without interest");
    telemetry::emit(&SpanDone { dur_us: 1 });
    telemetry::emit_frame(&frame(1, 1));
    telemetry::flush();
    assert_eq!(telemetry::drain_batch(usize::MAX), 0);
    assert_eq!(telemetry::stats(), before);
}

#[test]
fn manual_pipeline_delivers_envelopes_fields_scopes_and_folded_frames() {
    let _serial = serial();
    let clock = Arc::new(ManualClock::new(5_000_000, 1_700_000_000_000_000));
    let sink = CaptureSink::default();
    telemetry::install(manual_pipeline(&clock, sink.clone()));
    let scope = telemetry::scopes().intern(ScopeId::ROOT, [(ScopeKey::Doc, "doc-1".into())]);
    {
        let _scope = telemetry::enter_scope(scope);
        telemetry::emit!(DocOpened {
            doc: "doc-1",
            blocks: 12,
            ok: true
        });
    }
    clock.advance_us(10);
    telemetry::emit_in(ScopeId(3), &SpanDone { dur_us: 250 });
    for (index, total) in [1_000u32, 2_000, 40_000, 1_500].into_iter().enumerate() {
        telemetry::emit_frame(&frame(5_000_000 + index as u64 * 1_000, total));
    }
    telemetry::flush();
    let captured = sink.take();

    assert_eq!(captured.facts.len(), 2);
    let (envelope, name, fields) = &captured.facts[0];
    assert_eq!(*name, "test.doc_open");
    assert_eq!(
        (
            envelope.device_seq,
            envelope.mono_us,
            envelope.wall_us,
            envelope.scope
        ),
        (1_000, 5_000_000, 1_700_000_000_000_000, scope)
    );
    assert_eq!(
        (envelope.event_id.version(), envelope.event_id.unix_ms()),
        (7, 1_700_000_000_000)
    );
    assert_eq!(
        fields,
        &[
            (1, OwnedValue::Str("doc-1".into())),
            (2, OwnedValue::U64(12)),
            (3, OwnedValue::Bool(true))
        ]
    );
    let (second, _, _) = &captured.facts[1];
    assert_eq!(
        (second.device_seq, second.scope, second.mono_us),
        (1_001, ScopeId(3), 5_000_010)
    );
    assert!(second.event_id > envelope.event_id);

    // Tier-A keeps the slow frame and folds all four frames into one window at flush.
    assert_eq!(
        captured
            .frames
            .iter()
            .map(|f| f.total_us)
            .collect::<Vec<_>>(),
        [40_000]
    );
    assert_eq!(captured.sketches.len(), 1);
    assert_eq!(captured.sketches[0].frames, 4);
    assert_eq!(captured.sketches[0].metrics[0].max(), 40_000);
    assert!(captured.device_ids.iter().all(|id| *id == 77));
    assert_eq!(captured.flushes, 1);
    telemetry::shutdown();
}

#[test]
fn tier_c_switch_keeps_every_frame_and_interaction_edges_close_windows() {
    let _serial = serial();
    let clock = Arc::new(ManualClock::new(0, 0));
    let sink = CaptureSink::default();
    telemetry::install(manual_pipeline(&clock, sink.clone()));

    let mut edge = frame(2_000, 1_000);
    edge.flags = FRAME_INTERACTION_EDGE;
    for record in [frame(1_000, 1_000), edge, frame(3_000, 1_000)] {
        telemetry::emit_frame(&record);
    }
    telemetry::flush();
    let tier_a = sink.take();
    assert_eq!(tier_a.frames.len(), 1, "only the edge frame stays raw");
    assert_eq!(
        tier_a.sketches.iter().map(|s| s.frames).collect::<Vec<_>>(),
        [2, 1]
    );

    telemetry::set_prune_tier(PruneTier::TierC);
    for index in 0..3 {
        telemetry::emit_frame(&frame(10_000 + index, 1_000));
    }
    telemetry::flush();
    let tier_c = sink.take();
    assert_eq!(tier_c.frames.len(), 3);
    assert!(tier_c.sketches.is_empty());
    telemetry::set_prune_tier(PruneTier::TierA);
    telemetry::shutdown();
}

#[derive(Clone, Default)]
struct CaptureDurable(Arc<Mutex<Vec<OwnedFact>>>);

impl DurableSink for CaptureDurable {
    fn write_durable(&self, fact: &FactRecord<'_>) -> Result<(), DurableError> {
        self.0.lock().unwrap().push(owned(fact));
        Err(DurableError("disk full"))
    }
}

#[test]
fn audit_facts_bypass_the_ring_and_reach_the_durable_sink_synchronously() {
    let _serial = serial();
    let clock = Arc::new(ManualClock::new(1, 2_000));
    let sink = CaptureSink::default();
    let durable = CaptureDurable::default();
    let mut pipeline = manual_pipeline(&clock, sink.clone());
    pipeline.durable = Box::new(durable.clone());
    telemetry::install(pipeline);
    let failures = telemetry::stats().durable_failures;

    telemetry::emit(&MemberRemoved { member: "m-1" });
    // Synchronous: the durable sink has the fact before any drain.
    let written = durable.0.lock().unwrap().clone();
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].1, "test.audit.member_removed");
    assert_eq!(written[0].2, [(1, OwnedValue::Str("m-1".into()))]);
    assert_eq!(telemetry::stats().durable_failures, failures + 1);
    telemetry::flush();
    assert!(sink.take().facts.is_empty());
    telemetry::shutdown();
}

#[test]
fn full_queue_drops_slabs_fail_open_with_an_exact_gap_notice() {
    let _serial = serial();
    let clock = Arc::new(ManualClock::new(0, 0));
    let sink = CaptureSink::default();
    telemetry::install(manual_pipeline(&clock, sink.clone()));
    let before = telemetry::stats().dropped_overflow;
    let label = "x".repeat(4_000);
    // About four facts fill a slab: this fills the queue many times over without a drain.
    let total = (QUEUE_SLABS as u64 + 20) * 4;
    for _ in 0..total {
        telemetry::emit(&DocOpened {
            doc: &label,
            blocks: 0,
            ok: false,
        });
    }
    telemetry::flush();
    let captured = sink.take();
    let dropped = telemetry::stats().dropped_overflow - before;
    assert!(dropped > 0);
    assert_eq!(captured.facts.len() as u64 + dropped, total);
    let gap: GapNotice = captured
        .gaps
        .iter()
        .copied()
        .fold(GapNotice::default(), |acc, gap| GapNotice {
            first_lost_seq: if acc.dropped_facts == 0 {
                gap.first_lost_seq
            } else {
                acc.first_lost_seq.min(gap.first_lost_seq)
            },
            last_lost_seq: acc.last_lost_seq.max(gap.last_lost_seq),
            dropped_facts: acc.dropped_facts + gap.dropped_facts,
            dropped_frames: acc.dropped_frames + gap.dropped_frames,
        });
    assert_eq!(gap.dropped_facts, dropped);
    let delivered: std::collections::BTreeSet<u64> =
        captured.facts.iter().map(|f| f.0.device_seq).collect();
    let lost: Vec<u64> = (1_000..1_000 + total)
        .filter(|seq| !delivered.contains(seq))
        .collect();
    assert_eq!(
        (gap.first_lost_seq, gap.last_lost_seq),
        (lost[0], *lost.last().unwrap())
    );
    assert_eq!(lost.len() as u64, dropped);
    telemetry::shutdown();
}

struct ReentrantSink(Arc<Mutex<usize>>);

impl Sink for ReentrantSink {
    fn accept(&mut self, _batch: &Batch<'_>) {
        *self.0.lock().unwrap() += 1;
        telemetry::emit(&SpanDone { dur_us: 1 });
        assert_eq!(telemetry::drain_batch(usize::MAX), 0);
        telemetry::flush();
        telemetry::shutdown();
        telemetry::install(Pipeline::new(
            Arc::new(ManualClock::new(0, 0)),
            telemetry::NullSink,
        ));
    }
}

#[test]
fn sinks_that_call_back_into_telemetry_neither_recurse_nor_deadlock() {
    let _serial = serial();
    for drain in [DrainMode::Manual, DrainMode::Background] {
        let clock = Arc::new(ManualClock::new(0, 0));
        let calls = Arc::new(Mutex::new(0));
        let mut pipeline = Pipeline::new(clock, ReentrantSink(calls.clone()));
        pipeline.drain = drain;
        telemetry::install(pipeline);
        let before = telemetry::stats().reentrant_drops;
        telemetry::emit(&SpanDone { dur_us: 1 });
        telemetry::flush();
        assert_eq!(*calls.lock().unwrap(), 1, "{drain:?}");
        assert_eq!(telemetry::stats().reentrant_drops, before + 1, "{drain:?}");
        assert!(
            telemetry::is_class_enabled(telemetry::FactClass::Perf),
            "{drain:?}"
        );
        telemetry::shutdown();
    }
}

#[test]
fn repeated_install_cycles_return_every_slab_to_the_pool() {
    let _serial = serial();
    let label = "y".repeat(4_000);
    for _ in 0..(telemetry::MAX_SLABS * 2) {
        let clock = Arc::new(ManualClock::new(0, 0));
        let sink = CaptureSink::default();
        telemetry::install(manual_pipeline(&clock, sink.clone()));
        for _ in 0..8 {
            telemetry::emit(&DocOpened {
                doc: &label,
                blocks: 0,
                ok: true,
            });
        }
        telemetry::shutdown();
        assert_eq!(sink.take().facts.len(), 8);
        assert!(telemetry::stats().live_slabs <= telemetry::MAX_SLABS);
    }
}

struct DropDocs;

impl LegalRedactor for DropDocs {
    fn redact(&self, schema: &SchemaDescriptor, tag: u16, value: FieldValue<'_>) -> Redaction {
        match (schema.name, tag, value) {
            ("test.doc_open", 1, _) => Redaction::Truncate(3),
            ("test.doc_open", 2, _) => Redaction::Drop,
            ("test.doc_open", 3, FieldValue::Bool(ok)) => {
                Redaction::Custom(OwnedValue::U64(u64::from(ok)))
            }
            _ => Redaction::Keep,
        }
    }
}

#[test]
fn legal_redact_slot_truncates_drops_and_replaces_fields_before_the_sink() {
    let _serial = serial();
    let clock = Arc::new(ManualClock::new(0, 0));
    let sink = CaptureSink::default();
    let mut pipeline = manual_pipeline(&clock, sink.clone());
    pipeline.chain.redact = LegalRedactSlot::new(Box::new(DropDocs));
    telemetry::install(pipeline);
    telemetry::emit(&DocOpened {
        doc: "ééé",
        blocks: 4,
        ok: true,
    });
    telemetry::emit(&SpanDone { dur_us: 9 });
    telemetry::flush();
    let captured = sink.take();
    assert_eq!(
        captured.facts[0].2,
        [(1, OwnedValue::Str("é".into())), (3, OwnedValue::U64(1))]
    );
    assert_eq!(captured.facts[1].2, [(1, OwnedValue::U64(9))]);
    telemetry::shutdown();
}

#[test]
fn background_collector_receives_facts_from_many_threads_and_the_wire_decodes() {
    let _serial = serial();
    let clock = Arc::new(ManualClock::new(0, 1_000_000));
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let out = bytes.clone();
    let mut pipeline = Pipeline::new(
        clock.clone(),
        WireSink::new(move |chunk: &[u8]| out.lock().unwrap().extend_from_slice(chunk)),
    );
    pipeline.interest = Interest::PRODUCT.union(Interest::PERF);
    telemetry::install(pipeline);
    let handles: Vec<_> = (0..4u64)
        .map(|thread| {
            std::thread::spawn(move || {
                for index in 0..500 {
                    telemetry::emit(&SpanDone {
                        dur_us: thread * 1_000 + index,
                    });
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    telemetry::flush();
    telemetry::shutdown();

    let bytes = bytes.lock().unwrap();
    let mut decoder = Decoder::new(&bytes).unwrap();
    let mut seqs = Vec::new();
    let mut values = std::collections::BTreeSet::new();
    while let Some(frame) = decoder.next_frame().unwrap() {
        if let WireFrame::Facts { facts, .. } = frame {
            for fact in facts {
                seqs.push(fact.envelope.device_seq);
                if let [(1, OwnedValue::U64(value))] = fact.fields[..] {
                    values.insert(value);
                }
            }
        }
    }
    seqs.sort_unstable();
    assert_eq!(seqs, (0..2_000).collect::<Vec<_>>());
    assert_eq!(values.len(), 2_000);
    assert_eq!(
        decoder
            .schema(telemetry::fnv1a32("test.span"))
            .unwrap()
            .name,
        "test.span"
    );
}
