//! Single serialized playback worker thread loop and generation-guarded state transitions.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
    time::Duration,
};

use blocksuite_editor::block_flow::{AudioPlayState, AudioPlaybackKey, notify_audio_wakeup};
use parking_lot::Mutex;

use crate::{
    decode_stream::OpenedAudioStream,
    sink::{PcmSink, PcmSinkFactory, RenderedFrameCounter, SinkEvent},
};

use super::{
    ERR_PLAYBACK_FAILED, ERR_PLAYBACK_UNAVAILABLE, EngineInner, IdleNotifier, PlaybackCmd,
    PlaybackWake, SINK_FEED_CHUNK_FRAMES,
};

/// Host callback that hears `true` before the playback worker opens its first sink and `false`
/// after it released its last sink. It must not call `set_active_listener` itself, because that
/// call waits for the lock that the callback runs under.
pub type ActiveListener = Arc<dyn Fn(bool) + Send + Sync>;

/// Whether the playback worker holds the output device, and the host listener for changes. The
/// worker reports changes under this lock only, never under the `EngineInner` lock.
pub(super) struct PlaybackActivity {
    slot: Mutex<(bool, Option<ActiveListener>)>,
}

impl PlaybackActivity {
    pub(super) fn new() -> Self {
        Self {
            slot: Mutex::new((false, None)),
        }
    }

    /// Replaces the listener. After this returns, the engine never calls the earlier one. A new
    /// listener set while playback runs gets one `true` on the calling thread. Never call this
    /// from inside a listener.
    pub(super) fn set_listener(&self, listener: Option<ActiveListener>) {
        let mut slot = self.slot.lock();
        if slot.0
            && let Some(cb) = listener.as_ref()
        {
            call_listener(cb, true);
        }
        slot.1 = listener;
    }

    fn is_active(&self) -> bool {
        self.slot.lock().0
    }

    fn report(&self, active: bool) {
        let mut slot = self.slot.lock();
        if slot.0 != active {
            slot.0 = active;
            if let Some(cb) = slot.1.as_ref() {
                call_listener(cb, active);
            }
        }
    }
}

/// A panic in the host listener must not stop the playback worker or unwind into the host.
fn call_listener(cb: &ActiveListener, active: bool) {
    if catch_unwind(AssertUnwindSafe(|| cb(active))).is_err() {
        log::warn!("audio activity listener panicked (active={active})");
    }
}

pub(super) struct PlaybackWorkerContext {
    pub(super) state: Arc<Mutex<EngineInner>>,
    pub(super) sink_factory: Arc<dyn PcmSinkFactory>,
    pub(super) generation: u64,
    pub(super) key: AudioPlaybackKey,
    pub(super) mime_type: String,
    pub(super) bytes: Arc<Vec<u8>>,
    pub(super) start_pos: f64,
    pub(super) initial_rate: f32,
    pub(super) sample_rate: Arc<AtomicU32>,
    pub(super) rendered_frames: Arc<RenderedFrameCounter>,
    pub(super) wake: Arc<PlaybackWake>,
    pub(super) stop_flag: Arc<AtomicBool>,
}

/// Runs a single serialized playback worker thread that processes `pending_play` sessions one at
/// a time, guaranteeing each previous [`PcmSink`] is completely stopped and released before the
/// next session opens a new sink, and exiting cleanly under lock when idle.
pub(super) fn run_playback_worker_loop(
    state: Arc<Mutex<EngineInner>>,
    counter: Arc<AtomicUsize>,
    idle_notify: Arc<IdleNotifier>,
    activity: Arc<PlaybackActivity>,
) {
    struct PlaybackThreadGuard {
        state: Arc<Mutex<EngineInner>>,
        counter: Arc<AtomicUsize>,
        idle_notify: Arc<IdleNotifier>,
        activity: Arc<PlaybackActivity>,
        cleared_running: bool,
    }
    impl Drop for PlaybackThreadGuard {
        fn drop(&mut self) {
            // A normal exit reported `false` before it cleared the running flag. After a panic,
            // report it before a new worker can take the flag and report `true`.
            if !self.cleared_running {
                self.activity.report(false);
                let mut inner = self.state.lock();
                inner.playback_worker_running = false;
                inner.force_session_reset = false;
            }
            self.counter.fetch_sub(1, Ordering::AcqRel);
            self.idle_notify.notify_all();
        }
    }

    let mut thread_guard = PlaybackThreadGuard {
        state: Arc::clone(&state),
        counter,
        idle_notify,
        activity: Arc::clone(&activity),
        cleared_running: false,
    };

    loop {
        // Only this thread changes the activity, so reading it before the engine lock is exact.
        let holds_device = activity.is_active();
        let next = {
            let mut inner = state.lock();
            // After a lifecycle pause, report `false` before a playback that already waits, so
            // the next `true` reaches the host. A pause before the activation needs no reset.
            let reset = std::mem::take(&mut inner.force_session_reset) && holds_device;
            match inner.pending_play.take() {
                Some(req) if reset => {
                    inner.pending_play = Some(req);
                    None
                }
                Some(req) => Some(req),
                None if holds_device => None,
                None => {
                    inner.playback_worker_running = false;
                    thread_guard.cleared_running = true;
                    break;
                }
            }
        };
        let Some(ctx) = next else {
            // Release the host session outside the engine lock while this worker still owns
            // the running flag, then look for a playback that arrived in the meantime.
            activity.report(false);
            continue;
        };

        let result = catch_unwind(AssertUnwindSafe(|| run_playback_session(&ctx, &activity)));
        match result {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                log::warn!("audio playback failed: {err}");
                transition_active_to_failed(
                    &ctx.state,
                    ctx.generation,
                    &ctx.key,
                    ERR_PLAYBACK_FAILED.to_string(),
                );
            }
            Err(_) => {
                log::warn!("audio playback worker panicked");
                transition_active_to_failed(
                    &ctx.state,
                    ctx.generation,
                    &ctx.key,
                    ERR_PLAYBACK_FAILED.to_string(),
                );
            }
        }
    }
}

fn run_playback_session(
    ctx: &PlaybackWorkerContext,
    activity: &PlaybackActivity,
) -> Result<(), String> {
    if ctx.stop_flag.load(Ordering::Acquire) {
        return Ok(());
    }

    let mut stream = OpenedAudioStream::open(Arc::clone(&ctx.bytes), &ctx.mime_type)?;
    if ctx.stop_flag.load(Ordering::Acquire) {
        return Ok(());
    }
    let format = stream.format();

    let start_frame = if ctx.start_pos > 0.0 {
        let target = (ctx.start_pos * f64::from(format.sample_rate))
            .round()
            .max(0.0) as u64;
        stream.seek_to_frame_cancellable(target, &ctx.stop_flag)?
    } else {
        0
    };
    if ctx.stop_flag.load(Ordering::Acquire) {
        return Ok(());
    }
    ctx.rendered_frames.reset_to_new_epoch(start_frame);
    // Publish `sample_rate` only after `rendered_frames` holds `start_frame` so `pause()` or
    // preemption during initial seek keeps `start_pos` instead of reading `0 / sample_rate`.
    ctx.sample_rate.store(format.sample_rate, Ordering::Release);

    let event_state = Arc::clone(&ctx.state);
    let event_stop = Arc::clone(&ctx.stop_flag);
    let event_wake = Arc::clone(&ctx.wake);
    let event_key = ctx.key.clone();
    let event_gen = ctx.generation;
    let on_event: Arc<dyn Fn(SinkEvent) + Send + Sync> = Arc::new(move |event| {
        event_stop.store(true, Ordering::Release);
        event_wake.notify();
        match event {
            SinkEvent::DeviceConfigChanged => {
                transition_active_to_paused_on_device_change(&event_state, event_gen, &event_key);
            }
            SinkEvent::PlaybackError(msg) => {
                log::warn!("audio sink reported error: {msg}");
                transition_active_to_failed(
                    &event_state,
                    event_gen,
                    &event_key,
                    ERR_PLAYBACK_UNAVAILABLE.to_string(),
                );
            }
        }
    });

    let producer_wake = Arc::clone(&ctx.wake);
    let on_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || producer_wake.notify());

    // The host activates its audio session here, on this thread, before the sink starts.
    activity.report(true);
    if ctx.stop_flag.load(Ordering::Acquire) {
        return Ok(());
    }
    let mut sink: Box<dyn PcmSink> = ctx.sink_factory.create_sink(
        format,
        ctx.initial_rate,
        Arc::clone(&ctx.rendered_frames),
        on_event,
        on_wake,
    )?;

    struct SinkReleaseGuard<'a> {
        sink: &'a mut Box<dyn PcmSink>,
    }
    impl Drop for SinkReleaseGuard<'_> {
        fn drop(&mut self) {
            self.sink.stop_and_release();
        }
    }
    let sink_guard = SinkReleaseGuard { sink: &mut sink };

    let channels = usize::from(format.channels);
    let chunk_samples = SINK_FEED_CHUNK_FRAMES * channels;
    let mut pending_pcm: Vec<f32> = Vec::with_capacity(chunk_samples * 2);
    let mut decode_scratch: Vec<f32> = Vec::with_capacity(chunk_samples);
    let mut pending_pos = 0usize;
    let mut cmds = Vec::new();
    let mut eof = false;
    let mut finished_signaled = false;
    let mut last_executed_seek_seq = 0u64;

    loop {
        if ctx.stop_flag.load(Ordering::Acquire) {
            break;
        }

        cmds.clear();
        ctx.wake.drain_into(&mut cmds);
        let mut latest_seek: Option<(u64, f64)> = None;
        for cmd in cmds.drain(..) {
            match cmd {
                PlaybackCmd::Stop => {
                    ctx.stop_flag.store(true, Ordering::Release);
                    break;
                }
                PlaybackCmd::SetRate(rate) => {
                    sink_guard.sink.set_rate(rate);
                }
                PlaybackCmd::Seek { seq, pos_secs } => {
                    latest_seek = Some((seq, pos_secs));
                }
            }
        }
        if ctx.stop_flag.load(Ordering::Acquire) {
            break;
        }

        if let Some((seek_seq, pos_secs)) = latest_seek {
            let target_frame = (pos_secs * f64::from(format.sample_rate)).round().max(0.0) as u64;
            let actual_frame = stream.seek_to_frame_cancellable(target_frame, &ctx.stop_flag)?;
            if ctx.stop_flag.load(Ordering::Acquire) {
                break;
            }
            pending_pcm.clear();
            pending_pos = 0;
            eof = false;
            finished_signaled = false;
            sink_guard.sink.flush_and_reset_frames(actual_frame);
            last_executed_seek_seq = seek_seq;
            confirm_seek_if_latest(&ctx.state, ctx.generation, seek_seq);
        }

        // Coalesce small decoded packets (e.g. 960-frame Opus packets) to at least
        // `SINK_FEED_CHUNK_FRAMES` (2048) before scheduling on `PcmSink` (except at EOF),
        // checking cancellation before every decode and sink write.
        let mut made_progress = false;
        loop {
            if ctx.stop_flag.load(Ordering::Acquire) {
                break;
            }
            while !eof && pending_pcm.len().saturating_sub(pending_pos) < chunk_samples {
                if ctx.stop_flag.load(Ordering::Acquire) {
                    break;
                }
                if pending_pos > 0 {
                    pending_pcm.drain(..pending_pos);
                    pending_pos = 0;
                }
                if stream.decode_next_clamped(&mut decode_scratch)? {
                    if ctx.stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    pending_pcm.extend_from_slice(&decode_scratch);
                    made_progress = true;
                } else {
                    eof = true;
                    break;
                }
            }
            if ctx.stop_flag.load(Ordering::Acquire) {
                break;
            }

            let avail = pending_pcm.len().saturating_sub(pending_pos);
            if avail == 0 {
                break;
            }
            let end = (pending_pos + chunk_samples).min(pending_pcm.len());
            if ctx.stop_flag.load(Ordering::Acquire) {
                break;
            }
            let written_frames = sink_guard
                .sink
                .write_interleaved(&pending_pcm[pending_pos..end])?;
            if written_frames == 0 {
                break;
            }
            pending_pos += written_frames * channels;
            made_progress = true;
            if pending_pos >= pending_pcm.len() {
                pending_pcm.clear();
                pending_pos = 0;
            }
        }

        if ctx.stop_flag.load(Ordering::Acquire) {
            break;
        }

        if eof && pending_pos >= pending_pcm.len() {
            if !finished_signaled {
                sink_guard.sink.finish_input();
                finished_signaled = true;
            }
            if sink_guard.sink.is_drained() {
                let final_frames = sink_guard.sink.rendered_source_frames();
                if transition_active_to_completed(
                    &ctx.state,
                    ctx.generation,
                    &ctx.key,
                    last_executed_seek_seq,
                    final_frames,
                    format.sample_rate,
                ) {
                    break;
                }
                // A newer seek arrived before EOF could commit. Loop to execute it.
                continue;
            }
        }

        if !made_progress {
            ctx.wake.wait_briefly(Duration::from_millis(10));
        }
    }

    drop(sink_guard);
    Ok(())
}

fn confirm_seek_if_latest(state: &Arc<Mutex<EngineInner>>, generation: u64, seek_seq: u64) {
    let mut inner = state.lock();
    if let Some(active) = inner.active.as_mut()
        && active.generation == generation
        && active.pending_seek.is_some_and(|(seq, _)| seq == seek_seq)
    {
        active.pending_seek = None;
    }
}

/// Commits EOF completion atomically under `EngineInner` lock only if no newer `seek` arrived
/// after `last_executed_seek_seq`. Returns `true` when playback ended (or was superseded), or
/// `false` when a pending seek must be executed instead of ending at EOF.
fn transition_active_to_completed(
    state: &Arc<Mutex<EngineInner>>,
    generation: u64,
    key: &AudioPlaybackKey,
    last_executed_seek_seq: u64,
    final_frames: u64,
    sample_rate: u32,
) -> bool {
    let should_wake = {
        let mut inner = state.lock();
        let Some(active) = inner.active.as_ref() else {
            return true;
        };
        if active.generation != generation || active.key != *key {
            return true;
        }
        if active.latest_seek_seq != last_executed_seek_seq || active.pending_seek.is_some() {
            return false;
        }
        inner.active = None;
        if let Some(entry) = inner
            .snapshots
            .get_mut(&(key.scope_id, key.block_id.clone()))
            && entry.key == *key
        {
            let snap = &mut entry.snapshot;
            if snap.duration_secs <= 0.0 && sample_rate > 0 {
                snap.duration_secs = final_frames as f64 / f64::from(sample_rate);
            }
            snap.position_secs = snap.duration_secs;
            snap.state = AudioPlayState::Paused;
            true
        } else {
            false
        }
    };
    if should_wake {
        notify_audio_wakeup(Some(key.scope_id));
    }
    true
}

fn transition_active_to_paused_on_device_change(
    state: &Arc<Mutex<EngineInner>>,
    generation: u64,
    key: &AudioPlaybackKey,
) {
    let should_wake = {
        let mut inner = state.lock();
        if !inner
            .active
            .as_ref()
            .is_some_and(|a| a.generation == generation && a.key == *key)
        {
            return;
        }
        let active = inner.active.take().unwrap();
        if let Some(entry) = inner
            .snapshots
            .get_mut(&(key.scope_id, key.block_id.clone()))
            && entry.key == *key
        {
            let snap = &mut entry.snapshot;
            snap.position_secs =
                active.current_position_secs(snap.position_secs, snap.duration_secs);
            snap.state = AudioPlayState::Paused;
            true
        } else {
            false
        }
    };
    if should_wake {
        notify_audio_wakeup(Some(key.scope_id));
    }
}

pub(super) fn transition_active_to_failed(
    state: &Arc<Mutex<EngineInner>>,
    generation: u64,
    key: &AudioPlaybackKey,
    msg: String,
) {
    let should_wake = {
        let mut inner = state.lock();
        if !inner
            .active
            .as_ref()
            .is_some_and(|a| a.generation == generation && a.key == *key)
        {
            return;
        }
        inner.active = None;
        if let Some(entry) = inner
            .snapshots
            .get_mut(&(key.scope_id, key.block_id.clone()))
            && entry.key == *key
        {
            let snap = &mut entry.snapshot;
            snap.state = AudioPlayState::Failed;
            snap.error = Some(Arc::from(msg));
            true
        } else {
            false
        }
    };
    if should_wake {
        notify_audio_wakeup(Some(key.scope_id));
    }
}
