//! Local profiling of a harness run: one [`TraceSession`] installs a telemetry pipeline that
//! keeps every fact and frame (`PruneTier::TierC`), records spans, and writes a Perfetto
//! (Chrome trace event) JSON file and Parquet tables when it finishes.
//!
//! A harness reads the configuration from an environment variable (comma-separated, any
//! combination): `perfetto:<file>`, `parquet:<dir>`, `steps` (a span for each script step), and
//! `alloc` (heap allocation counts for each span; the binary must install the counting
//! allocator). Without a session, collection stays on `telemetry::NullSink` and a span costs one
//! relaxed atomic load.
//!
//! The Parquet directory gets `session_dim`, `ev`, `span`, `frame_sample`, and `fault` tables.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use telemetry::{
    Batch, DrainMode, FieldValue, FrameRecord, GapNotice, Pipeline, PruneTier, Sink, TelemetryClock,
};

use crate::alloc::{AllocTotals, CountingScope};
use crate::parquet_v1::{Column, ColumnValues, write_table};

/// What a session collects and writes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TraceConfig {
    pub perfetto: Option<PathBuf>,
    pub parquet: Option<PathBuf>,
    pub steps: bool,
    pub alloc: bool,
}

impl TraceConfig {
    /// Reads `perfetto:<file>,parquet:<dir>,steps,alloc` (any combination, any order).
    pub fn parse(spec: &str) -> Result<Self> {
        let mut config = Self::default();
        for item in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            match item.split_once(':') {
                Some(("perfetto", path)) if !path.is_empty() => config.perfetto = Some(path.into()),
                Some(("parquet", dir)) if !dir.is_empty() => config.parquet = Some(dir.into()),
                None if item == "steps" => config.steps = true,
                None if item == "alloc" => config.alloc = true,
                _ => bail!(
                    "unknown trace item {item:?}; use perfetto:<file>, parquet:<dir>, steps, or alloc"
                ),
            }
        }
        Ok(config)
    }
}

/// One fact as the `ev` table keeps it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EvRow {
    pub(crate) event_id: String,
    pub(crate) device_seq: u64,
    pub(crate) mono_us: u64,
    pub(crate) wall_ms: u64,
    pub(crate) scope_id: u32,
    pub(crate) name: &'static str,
    pub(crate) attrs: serde_json::Map<String, serde_json::Value>,
}

/// One closed span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SpanRow {
    pub(crate) span_id: u64,
    pub(crate) parent_span_id: Option<u64>,
    pub(crate) name: String,
    pub(crate) step_index: Option<u32>,
    pub(crate) start_mono_us: u64,
    pub(crate) dur_us: u64,
    pub(crate) cpu_us: Option<u64>,
    pub(crate) alloc: Option<AllocTotals>,
}

/// Everything that one session collected.
#[derive(Debug, Default)]
pub(crate) struct Recorder {
    pub(crate) harness: String,
    pub(crate) start_wall_ms: u64,
    pub(crate) facts: Vec<EvRow>,
    pub(crate) frames: Vec<FrameRecord>,
    pub(crate) gaps: Vec<GapNotice>,
    pub(crate) spans: Vec<SpanRow>,
    pub(crate) drops: Vec<(&'static str, u64)>,
    next_span_id: u64,
    origin: Option<Instant>,
    alloc: bool,
}

impl Recorder {
    fn mono_us(&self) -> u64 {
        self.origin
            .map_or(0, |origin| micros(ui::clock_now() - origin))
    }
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

fn lock(recorder: &Mutex<Recorder>) -> MutexGuard<'_, Recorder> {
    recorder.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The host clock of the pipeline: monotonic time since the session started and the wall clock,
/// both read through `ui`.
struct HostClock {
    origin: Instant,
}

impl TelemetryClock for HostClock {
    fn mono_us(&self) -> u64 {
        micros(ui::clock_now() - self.origin)
    }

    fn wall_us(&self) -> u64 {
        ui::system_now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, micros)
    }
}

/// Keeps what the pipeline outputs.
struct RecorderSink(Arc<Mutex<Recorder>>);

impl Sink for RecorderSink {
    fn accept(&mut self, batch: &Batch<'_>) {
        let mut recorder = lock(&self.0);
        for fact in &batch.facts {
            let attrs = fact
                .fields
                .iter()
                .map(|field| {
                    let name = fact.schema.field(field.tag).map_or("?", |spec| spec.name);
                    (name.to_owned(), json_of(field.value.as_value()))
                })
                .collect();
            let id = fact.envelope.event_id.0;
            recorder.facts.push(EvRow {
                event_id: id.iter().map(|b| format!("{b:02x}")).collect(),
                device_seq: fact.envelope.device_seq,
                mono_us: fact.envelope.mono_us,
                wall_ms: fact.envelope.wall_us / 1_000,
                scope_id: fact.envelope.scope.0,
                name: fact.schema.name,
                attrs,
            });
        }
        recorder.frames.extend_from_slice(&batch.frames);
        recorder.gaps.extend_from_slice(&batch.gaps);
    }
}

fn json_of(value: FieldValue<'_>) -> serde_json::Value {
    match value {
        FieldValue::U64(v) => v.into(),
        FieldValue::I64(v) => v.into(),
        FieldValue::F64(v) => {
            serde_json::Number::from_f64(v).map_or(serde_json::Value::Null, Into::into)
        }
        FieldValue::Bool(v) => v.into(),
        FieldValue::Str(v) => v.into(),
        FieldValue::Bytes(v) => v
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            .into(),
    }
}

telemetry::define_fact! {
    /// A point in a harness run (session start and end).
    pub struct HarnessMark<'a> = "harness.mark" (Product, BestEffort) {
        1 => name: str,
    }
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static CURRENT: Mutex<Option<Arc<Mutex<Recorder>>>> = Mutex::new(None);

fn current() -> Option<Arc<Mutex<Recorder>>> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    CURRENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// `true` while a session runs.
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// How much a session collected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceSummary {
    pub facts: usize,
    pub frames: usize,
    pub spans: usize,
    pub faults: usize,
}

/// The counts of the running session, after it flushes the pipeline.
pub fn summary() -> Option<TraceSummary> {
    let recorder = current()?;
    telemetry::flush();
    let recorder = lock(&recorder);
    Some(TraceSummary {
        facts: recorder.facts.len(),
        frames: recorder.frames.len(),
        spans: recorder.spans.len(),
        faults: recorder.gaps.len() + recorder.drops.len(),
    })
}

/// Keeps frames that no present followed (see `ui::Window::drain_frame_records`).
pub fn record_frames(frames: &[FrameRecord]) {
    if let Some(recorder) = current() {
        lock(&recorder).frames.extend_from_slice(frames);
    }
}

/// The CPU time of the calling thread (`CLOCK_THREAD_CPUTIME_ID`), from the first field of
/// `/proc/thread-self/schedstat` (nanoseconds on the CPU). `None` where Linux procfs is missing.
fn thread_cpu_ns() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
    text.split_whitespace().next()?.parse().ok()
}

/// A span. It records its duration, CPU time, and allocations when it drops.
#[must_use = "a span records when it drops"]
pub struct Span(Option<OpenSpan>);

struct OpenSpan {
    recorder: Arc<Mutex<Recorder>>,
    id: u64,
    parent: Option<u64>,
    name: String,
    step_index: Option<u32>,
    start_mono_us: u64,
    start_cpu_ns: Option<u64>,
    start_alloc: Option<AllocTotals>,
}

/// Opens a span in the running session. Without a session it records nothing.
pub fn span(name: &str) -> Span {
    open_span(name, None)
}

/// Opens the span of script step `index` when the session traces steps.
pub fn step_span(index: usize, name: &str) -> Span {
    if !STEPS.load(Ordering::Relaxed) {
        return Span(None);
    }
    open_span(name, u32::try_from(index).ok())
}

static STEPS: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The open spans of this thread, innermost last: the parent of a new span.
    static OPEN_SPANS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

fn open_span(name: &str, step_index: Option<u32>) -> Span {
    let Some(recorder) = current() else {
        return Span(None);
    };
    let start_cpu_ns = thread_cpu_ns();
    let mut guard = lock(&recorder);
    guard.next_span_id += 1;
    let id = guard.next_span_id;
    let start_mono_us = guard.mono_us();
    let alloc = guard.alloc;
    drop(guard);
    let parent = OPEN_SPANS.with_borrow_mut(|open| {
        let parent = open.last().copied();
        open.push(id);
        parent
    });
    Span(Some(OpenSpan {
        recorder,
        id,
        parent,
        name: name.to_owned(),
        step_index,
        start_mono_us,
        start_cpu_ns,
        start_alloc: alloc.then(crate::alloc::thread_totals),
    }))
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some(span) = self.0.take() else {
            return;
        };
        let alloc = span
            .start_alloc
            .map(|start| crate::alloc::thread_totals().since(start));
        let cpu_ns = thread_cpu_ns();
        let _ = OPEN_SPANS.try_with(|open| open.borrow_mut().retain(|&id| id != span.id));
        let mut recorder = lock(&span.recorder);
        let dur_us = recorder.mono_us().saturating_sub(span.start_mono_us);
        recorder.spans.push(SpanRow {
            span_id: span.id,
            parent_span_id: span.parent,
            name: span.name,
            step_index: span.step_index,
            start_mono_us: span.start_mono_us,
            dur_us,
            cpu_us: span
                .start_cpu_ns
                .zip(cpu_ns)
                .map(|(a, b)| b.saturating_sub(a) / 1_000),
            alloc,
        });
    }
}

/// A running profiling session. Finish it with [`TraceSession::finish`] to see write errors;
/// a drop finishes it and prints them.
pub struct TraceSession {
    config: TraceConfig,
    recorder: Arc<Mutex<Recorder>>,
    tier: PruneTier,
    /// The process-wide drop counters when the session started.
    start_stats: telemetry::Stats,
    _alloc: Option<CountingScope>,
    finished: bool,
}

impl TraceSession {
    /// Starts a session when the environment variable `var` holds a configuration.
    pub fn from_env(var: &str, harness: &str) -> Result<Option<Self>> {
        match std::env::var(var) {
            Ok(spec) if !spec.trim().is_empty() => {
                let config = TraceConfig::parse(&spec).with_context(|| format!("reading {var}"))?;
                Self::start(config, harness).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Installs the collecting pipeline. Only one session can run.
    pub fn start(config: TraceConfig, harness: &str) -> Result<Self> {
        let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
        if current.is_some() {
            bail!("a trace session already runs");
        }
        let origin = ui::clock_now();
        let clock = Arc::new(HostClock { origin });
        let recorder = Arc::new(Mutex::new(Recorder {
            harness: harness.to_owned(),
            start_wall_ms: clock.wall_us() / 1_000,
            origin: Some(origin),
            alloc: config.alloc,
            ..Recorder::default()
        }));
        let start_stats = telemetry::stats();
        let mut pipeline = Pipeline::new(clock, RecorderSink(recorder.clone()));
        pipeline.drain = DrainMode::Manual;
        telemetry::install(pipeline);
        let tier = telemetry::prune_tier();
        telemetry::set_prune_tier(PruneTier::TierC);
        *current = Some(recorder.clone());
        STEPS.store(config.steps, Ordering::Relaxed);
        ACTIVE.store(true, Ordering::Relaxed);
        drop(current);
        telemetry::emit(&HarnessMark { name: "start" });
        Ok(Self {
            _alloc: config.alloc.then(CountingScope::open),
            config,
            recorder,
            tier,
            start_stats,
            finished: false,
        })
    }

    /// Flushes the pipeline, puts collection back on `NullSink`, and writes the outputs.
    pub fn finish(mut self) -> Result<TraceSummary> {
        self.finish_inner()
    }

    fn finish_inner(&mut self) -> Result<TraceSummary> {
        if std::mem::replace(&mut self.finished, true) {
            return Ok(TraceSummary::default());
        }
        telemetry::emit(&HarnessMark { name: "finish" });
        telemetry::flush();
        telemetry::shutdown();
        telemetry::set_prune_tier(self.tier);
        ACTIVE.store(false, Ordering::Relaxed);
        STEPS.store(false, Ordering::Relaxed);
        *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let mut recorder = lock(&self.recorder);
        let (before, after) = (self.start_stats, telemetry::stats());
        let drops = [
            (
                "overflow",
                after
                    .dropped_overflow
                    .saturating_sub(before.dropped_overflow),
            ),
            (
                "reentrant",
                after.reentrant_drops.saturating_sub(before.reentrant_drops),
            ),
            (
                "oversize",
                after.oversize_drops.saturating_sub(before.oversize_drops),
            ),
        ];
        recorder
            .drops
            .extend(drops.into_iter().filter(|(_, n)| *n > 0));
        if let Some(path) = &self.config.perfetto {
            crate::perfetto::write_trace(path, &recorder)
                .with_context(|| format!("writing {}", path.display()))?;
        }
        if let Some(dir) = &self.config.parquet {
            write_tables(dir, &recorder).with_context(|| format!("writing {}", dir.display()))?;
        }
        Ok(TraceSummary {
            facts: recorder.facts.len(),
            frames: recorder.frames.len(),
            spans: recorder.spans.len(),
            faults: recorder.gaps.len() + recorder.drops.len(),
        })
    }
}

impl Drop for TraceSession {
    fn drop(&mut self) {
        if let Err(error) = self.finish_inner() {
            eprintln!("trace session: {error:#}");
        }
    }
}

fn opt_i64(values: impl Iterator<Item = Option<u64>>) -> ColumnValues {
    ColumnValues::I64(
        values
            .map(|v| v.and_then(|v| i64::try_from(v).ok()))
            .collect(),
    )
}

fn req_i64(values: impl Iterator<Item = u64>) -> ColumnValues {
    opt_i64(values.map(Some))
}

fn utf8(values: impl Iterator<Item = Option<String>>) -> ColumnValues {
    ColumnValues::Utf8(values.collect())
}

/// Writes the five Parquet tables of `recorder` into `dir`.
fn write_tables(dir: &Path, recorder: &Recorder) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let session = vec![
        Column::required("session_scope_id", req_i64([0].into_iter())),
        Column::required(
            "harness",
            utf8([Some(recorder.harness.clone())].into_iter()),
        ),
        Column::required(
            "os",
            utf8([Some(std::env::consts::OS.to_owned())].into_iter()),
        ),
        Column::required(
            "arch",
            utf8([Some(std::env::consts::ARCH.to_owned())].into_iter()),
        ),
        Column::required(
            "start_wall_ms",
            req_i64([recorder.start_wall_ms].into_iter()),
        ),
    ];
    let f = &recorder.facts;
    let ev = vec![
        Column::required("event_id", utf8(f.iter().map(|r| Some(r.event_id.clone())))),
        Column::required("device_seq", req_i64(f.iter().map(|r| r.device_seq))),
        Column::required("mono_us", req_i64(f.iter().map(|r| r.mono_us))),
        Column::required("wall_ms", req_i64(f.iter().map(|r| r.wall_ms))),
        Column::required("scope_id", req_i64(f.iter().map(|r| u64::from(r.scope_id)))),
        Column::required("name", utf8(f.iter().map(|r| Some(r.name.to_owned())))),
        Column::required(
            "attrs_json",
            utf8(
                f.iter()
                    .map(|r| Some(serde_json::Value::Object(r.attrs.clone()).to_string())),
            ),
        ),
    ];
    let s = &recorder.spans;
    let span = vec![
        Column::required("span_id", req_i64(s.iter().map(|r| r.span_id))),
        Column::optional(
            "parent_span_id",
            opt_i64(s.iter().map(|r| r.parent_span_id)),
        ),
        Column::required("name", utf8(s.iter().map(|r| Some(r.name.clone())))),
        Column::required("start_mono_us", req_i64(s.iter().map(|r| r.start_mono_us))),
        Column::required("dur_us", req_i64(s.iter().map(|r| r.dur_us))),
        Column::optional("cpu_us", opt_i64(s.iter().map(|r| r.cpu_us))),
        Column::optional(
            "alloc_calls",
            opt_i64(s.iter().map(|r| r.alloc.map(|a| a.alloc_calls))),
        ),
        Column::optional(
            "alloc_bytes",
            opt_i64(s.iter().map(|r| r.alloc.map(|a| a.alloc_bytes))),
        ),
        Column::optional(
            "step_index",
            ColumnValues::I32(
                s.iter()
                    .map(|r| r.step_index.and_then(|i| i32::try_from(i).ok()))
                    .collect(),
            ),
        ),
    ];
    let fr = &recorder.frames;
    let u32s = |field: fn(&FrameRecord) -> u32| req_i64(fr.iter().map(|r| u64::from(field(r))));
    let frame_sample = vec![
        Column::required("frame_seq", u32s(|r| r.frame_seq)),
        Column::required("window_scope", u32s(|r| r.window_scope)),
        Column::required("mono_us", req_i64(fr.iter().map(|r| r.mono_us))),
        Column::required("virtual_us", req_i64(fr.iter().map(|r| r.virtual_us))),
        Column::required("input_to_frame_us", u32s(|r| r.input_to_frame_us)),
        Column::required("total_us", u32s(|r| r.total_us)),
        Column::required("build_us", u32s(|r| r.build_us)),
        Column::required("prepaint_us", u32s(|r| r.prepaint_us)),
        Column::required("paint_us", u32s(|r| r.paint_us)),
        Column::required("present_us", u32s(|r| r.present_us)),
        Column::required("nodes_created", u32s(|r| r.nodes_created)),
        Column::required("nodes_reused", u32s(|r| r.nodes_reused)),
        Column::required("lines_shaped", u32s(|r| r.lines_shaped)),
        Column::required(
            "layers_demoted",
            ColumnValues::I32(
                fr.iter()
                    .map(|r| Some(i32::from(r.layers_demoted)))
                    .collect(),
            ),
        ),
        Column::required(
            "flags",
            ColumnValues::I32(fr.iter().map(|r| Some(i32::from(r.flags))).collect()),
        ),
        Column::required(
            "presented",
            ColumnValues::Bool(
                fr.iter()
                    .map(|r| Some(r.flags & telemetry::FRAME_PRESENTED != 0))
                    .collect(),
            ),
        ),
    ];
    let mut faults: Vec<(&str, Option<GapNotice>, u64)> = recorder
        .gaps
        .iter()
        .map(|g| ("gap", Some(*g), g.dropped_facts + g.dropped_frames))
        .collect();
    faults.extend(recorder.drops.iter().map(|&(kind, n)| (kind, None, n)));
    let fault = vec![
        Column::required("kind", utf8(faults.iter().map(|f| Some(f.0.to_owned())))),
        Column::optional(
            "lost_from_seq",
            opt_i64(faults.iter().map(|f| f.1.map(|g| g.first_lost_seq))),
        ),
        Column::optional(
            "lost_to_seq",
            opt_i64(faults.iter().map(|f| f.1.map(|g| g.last_lost_seq))),
        ),
        Column::required("dropped_count", req_i64(faults.iter().map(|f| f.2))),
        Column::optional(
            "detail",
            utf8(faults.iter().map(|f| {
                f.1.map(|g| format!("facts={} frames={}", g.dropped_facts, g.dropped_frames))
            })),
        ),
    ];
    let tables = [
        ("session_dim", session),
        ("ev", ev),
        ("span", span),
        ("frame_sample", frame_sample),
        ("fault", fault),
    ];
    for (name, columns) in tables {
        write_table(&dir.join(format!("{name}.parquet")), &columns)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_config_parses_items_in_any_order() {
        let cases = [
            ("", Ok(TraceConfig::default())),
            (
                "steps, parquet:/tmp/p ,perfetto:/tmp/t.json,alloc",
                Ok(TraceConfig {
                    perfetto: Some("/tmp/t.json".into()),
                    parquet: Some("/tmp/p".into()),
                    steps: true,
                    alloc: true,
                }),
            ),
            ("perfetto:", Err(())),
            ("frames", Err(())),
        ];
        for (spec, expected) in cases {
            assert_eq!(
                TraceConfig::parse(spec).map_err(|_| ()),
                expected,
                "{spec:?}"
            );
        }
    }

    /// Only one session runs at a time: the session tests take turns.
    static SESSION_TESTS: Mutex<()> = Mutex::new(());

    telemetry::define_fact! {
        struct Oversize<'a> = "test.oversize" (Product, BestEffort) {
            1 => a: str,
            2 => b: str,
            3 => c: str,
            4 => d: str,
            5 => e: str,
        }
    }

    #[test]
    fn trace_session_reports_drops_during_the_session_as_faults() {
        let _turn = SESSION_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("ui-harness-faults-{}", std::process::id()));
        let config = TraceConfig {
            parquet: Some(dir.clone()),
            ..TraceConfig::default()
        };
        let session = TraceSession::start(config, "test").unwrap();
        // Five fields at the 4 KiB field limit do not fit in one 16 KiB slab.
        let text = "x".repeat(4096);
        telemetry::emit(&Oversize {
            a: &text,
            b: &text,
            c: &text,
            d: &text,
            e: &text,
        });
        let summary = session.finish().unwrap();
        assert!(summary.faults >= 1, "{summary:?}");
        let fault = std::fs::read(dir.join("fault.parquet")).unwrap();
        assert!(
            fault.windows(8).any(|w| w == b"oversize"),
            "fault.parquet has the drop row"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trace_session_records_spans_facts_and_writes_outputs() {
        let _turn = SESSION_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("ui-harness-trace-{}", std::process::id()));
        let config = TraceConfig {
            perfetto: Some(dir.join("trace.json")),
            parquet: Some(dir.join("tables")),
            steps: true,
            alloc: false,
        };
        assert!(!is_active());
        let session = TraceSession::start(config.clone(), "test").unwrap();
        assert!(TraceSession::start(config, "again").is_err());
        {
            let _outer = span("outer");
            let _step = step_span(3, "click");
            record_frames(&[FrameRecord {
                frame_seq: 9,
                ..FrameRecord::default()
            }]);
        }
        let summary = session.finish().unwrap();
        // Other tests of this binary can add frames and step spans while the session runs.
        assert_eq!(summary.facts, 2, "the start and finish marks");
        assert!(summary.frames >= 1 && summary.spans >= 2, "{summary:?}");
        assert!(!is_active() && !telemetry::frame_probe_enabled());
        assert_eq!(telemetry::prune_tier(), PruneTier::TierA);
        let trace: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("trace.json")).unwrap()).unwrap();
        let names: Vec<_> = trace["traceEvents"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["name"].as_str())
            .collect();
        for name in ["outer", "click", "frame", "harness.mark"] {
            assert!(names.contains(&name), "{name} in {names:?}");
        }
        for table in ["session_dim", "ev", "span", "frame_sample", "fault"] {
            let bytes = std::fs::read(dir.join("tables").join(format!("{table}.parquet"))).unwrap();
            assert_eq!(
                (&bytes[..4], &bytes[bytes.len() - 4..]),
                (&b"PAR1"[..], &b"PAR1"[..])
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
