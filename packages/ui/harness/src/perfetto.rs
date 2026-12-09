//! The Chrome trace event JSON (`traceEvents`) of a trace session, which Perfetto opens.
//!
//! - Thread 1 holds the spans (`X` events) and an `alloc_bytes` counter.
//! - Thread 2 holds the frames: one `frame` event with nested `build`, `prepaint`, `paint`, and
//!   `present` events, and a `frame_total_us` counter.
//! - Facts and dropped-data notices are instant (`i`) events.

use std::path::Path;

use serde_json::{Value, json};

use crate::trace::Recorder;

const PID: u32 = 1;
const SPAN_TID: u32 = 1;
const FRAME_TID: u32 = 2;

fn metadata(name: &str, tid: Option<u32>, value: &str) -> Value {
    match tid {
        Some(tid) => {
            json!({"ph": "M", "name": name, "pid": PID, "tid": tid, "args": {"name": value}})
        }
        None => json!({"ph": "M", "name": name, "pid": PID, "args": {"name": value}}),
    }
}

fn slice(name: &str, tid: u32, ts: u64, dur: u64, args: Value) -> Value {
    json!({"ph": "X", "name": name, "cat": "harness", "pid": PID, "tid": tid, "ts": ts, "dur": dur, "args": args})
}

fn counter(name: &str, tid: u32, ts: u64, value: u64) -> Value {
    json!({"ph": "C", "name": name, "pid": PID, "tid": tid, "ts": ts, "args": {"value": value}})
}

/// The trace events of `recorder`, ordered by thread and time.
pub(crate) fn trace_events(recorder: &Recorder) -> Vec<Value> {
    let mut events = vec![
        metadata("process_name", None, &recorder.harness),
        metadata("thread_name", Some(SPAN_TID), "spans"),
        metadata("thread_name", Some(FRAME_TID), "frames"),
    ];
    let mut spans: Vec<_> = recorder.spans.iter().collect();
    spans.sort_by_key(|span| (span.start_mono_us, std::cmp::Reverse(span.dur_us)));
    for span in spans {
        let mut args = json!({"span_id": span.span_id, "parent_span_id": span.parent_span_id});
        if let Some(index) = span.step_index {
            args["step_index"] = index.into();
        }
        if let Some(cpu_us) = span.cpu_us {
            args["cpu_us"] = cpu_us.into();
        }
        if let Some(alloc) = span.alloc {
            args["alloc_calls"] = alloc.alloc_calls.into();
            args["alloc_bytes"] = alloc.alloc_bytes.into();
            let end = span.start_mono_us + span.dur_us;
            events.push(counter("alloc_bytes", SPAN_TID, end, alloc.alloc_bytes));
        }
        events.push(slice(
            &span.name,
            SPAN_TID,
            span.start_mono_us,
            span.dur_us,
            args,
        ));
    }
    for frame in &recorder.frames {
        let drawn =
            u64::from(frame.build_us) + u64::from(frame.prepaint_us) + u64::from(frame.paint_us);
        // `mono_us` is the end of the draw. The present follows it.
        let start = frame.mono_us.saturating_sub(drawn);
        let args = json!({
            "frame_seq": frame.frame_seq,
            "input_to_frame_us": frame.input_to_frame_us,
            "nodes_created": frame.nodes_created,
            "nodes_reused": frame.nodes_reused,
            "lines_shaped": frame.lines_shaped,
            "layers_demoted": frame.layers_demoted,
            "flags": frame.flags,
        });
        events.push(slice(
            "frame",
            FRAME_TID,
            start,
            u64::from(frame.total_us),
            args,
        ));
        let mut at = start;
        let phases = [
            ("build", frame.build_us),
            ("prepaint", frame.prepaint_us),
            ("paint", frame.paint_us),
            ("present", frame.present_us),
        ];
        for (name, dur) in phases.into_iter().filter(|(_, dur)| *dur > 0) {
            events.push(slice(name, FRAME_TID, at, u64::from(dur), json!({})));
            at += u64::from(dur);
        }
        events.push(counter(
            "frame_total_us",
            FRAME_TID,
            start,
            u64::from(frame.total_us),
        ));
    }
    for fact in &recorder.facts {
        events.push(json!({
            "ph": "i", "s": "p", "name": fact.name, "pid": PID, "tid": SPAN_TID, "ts": fact.mono_us,
            "args": {"event_id": fact.event_id, "device_seq": fact.device_seq, "attrs": fact.attrs},
        }));
    }
    for gap in &recorder.gaps {
        events.push(json!({
            "ph": "i", "s": "g", "name": "gap", "pid": PID, "tid": SPAN_TID, "ts": 0,
            "args": {
                "first_lost_seq": gap.first_lost_seq, "last_lost_seq": gap.last_lost_seq,
                "dropped_facts": gap.dropped_facts, "dropped_frames": gap.dropped_frames,
            },
        }));
    }
    events
}

/// Writes the trace of `recorder` to `path`.
pub(crate) fn write_trace(path: &Path, recorder: &Recorder) -> anyhow::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let trace = json!({
        "traceEvents": trace_events(recorder),
        "displayTimeUnit": "ms",
        "otherData": {"harness": recorder.harness, "start_wall_ms": recorder.start_wall_ms},
    });
    std::fs::write(path, serde_json::to_vec(&trace)?)?;
    Ok(())
}
