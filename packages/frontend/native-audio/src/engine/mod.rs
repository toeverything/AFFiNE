//! Shared streaming `AudioPlaybackHost` engine with O(1) UI methods, bounded probe caching,
//! single-worker serialized playback, generation/sequence guards, zero idle threads, and panic isolation.

mod playback_worker;
mod probe_cache;
mod probe_worker;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use blocksuite_editor::block_flow::{
    AudioPlayState, AudioPlaybackHost, AudioPlaybackKey, AudioPlaybackSnapshot, AudioProbeResult,
    AudioResourceKey, notify_audio_wakeup,
};
use parking_lot::{Condvar, Mutex};

use crate::sink::{PcmSinkFactory, RenderedFrameCounter};
pub use playback_worker::ActiveListener;
use playback_worker::{
    PlaybackActivity, PlaybackWorkerContext, run_playback_worker_loop, transition_active_to_failed,
};
use probe_cache::{AudioContentDigest, ProbeHintKey, ScopeProbeCache, SharedProbeEntry};
use probe_worker::{ProbeJob, spawn_probe_worker_if_needed};

/// Maximum settled probe entries (`Ready` / `Failed`) retained in cache.
pub const MAX_AUDIO_PROBES: usize = 256;
/// Maximum in-flight probe jobs allowed concurrently. Excess requests return `Pending` without
/// retaining new `Arc<Vec<u8>>` handles and wake via `retry_scopes` as slots free up.
pub const MAX_INFLIGHT_PROBES: usize = 32;

const MIN_PLAYBACK_RATE: f32 = 0.5;
const MAX_PLAYBACK_RATE: f32 = 3.0;
pub(super) const SINK_FEED_CHUNK_FRAMES: usize = 2048;

pub(super) const ERR_UNSUPPORTED_OR_CORRUPT: &str = "Unsupported or corrupted audio";
pub(super) const ERR_PLAYBACK_UNAVAILABLE: &str = "Audio playback unavailable";
pub(super) const ERR_PLAYBACK_FAILED: &str = "Failed to play audio";

pub(super) fn playback_matches_resource(play: &AudioPlaybackKey, res: &AudioResourceKey) -> bool {
    play.scope_id == res.scope_id
        && play.source_id == res.source_id
        && play.content_hash == res.content_hash
}

pub(super) enum PlaybackCmd {
    Seek { seq: u64, pos_secs: f64 },
    SetRate(f32),
    Stop,
}

pub(super) struct PlaybackWake {
    mu: Mutex<VecDeque<PlaybackCmd>>,
    cv: Condvar,
}

impl PlaybackWake {
    fn new() -> Self {
        Self {
            mu: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
        }
    }

    fn push(&self, cmd: PlaybackCmd) {
        self.mu.lock().push_back(cmd);
        self.cv.notify_one();
    }

    pub(super) fn notify(&self) {
        self.cv.notify_one();
    }

    pub(super) fn drain_into(&self, out: &mut Vec<PlaybackCmd>) {
        let mut q = self.mu.lock();
        while let Some(cmd) = q.pop_front() {
            out.push(cmd);
        }
    }

    pub(super) fn wait_briefly(&self, timeout: Duration) {
        let mut q = self.mu.lock();
        if q.is_empty() {
            self.cv.wait_for(&mut q, timeout);
        }
    }
}

pub(super) struct IdleNotifier {
    mu: Mutex<()>,
    cv: Condvar,
}

impl IdleNotifier {
    fn new() -> Self {
        Self {
            mu: Mutex::new(()),
            cv: Condvar::new(),
        }
    }

    pub(super) fn notify_all(&self) {
        let _g = self.mu.lock();
        self.cv.notify_all();
    }

    #[cfg(test)]
    fn wait_until(&self, mut pred: impl FnMut() -> bool) {
        let mut g = self.mu.lock();
        let mut spins = 0;
        while !pred() && spins < 200 {
            self.cv.wait_for(&mut g, Duration::from_millis(25));
            spins += 1;
        }
        assert!(pred(), "timed out waiting for audio workers to go idle");
    }
}

pub(super) struct ActivePlayback {
    pub(super) generation: u64,
    pub(super) key: AudioPlaybackKey,
    pub(super) sample_rate: Arc<AtomicU32>,
    pub(super) rendered_frames: Arc<RenderedFrameCounter>,
    pub(super) latest_seek_seq: u64,
    pub(super) pending_seek: Option<(u64, f64)>,
    pub(super) wake: Arc<PlaybackWake>,
    pub(super) stop_flag: Arc<AtomicBool>,
}

impl ActivePlayback {
    pub(super) fn current_position_secs(&self, fallback: f64, duration_secs: f64) -> f64 {
        if let Some((_, target_secs)) = self.pending_seek {
            return target_secs;
        }
        let sr = self.sample_rate.load(Ordering::Acquire);
        if sr == 0 {
            return fallback;
        }
        let pos = self.rendered_frames.load() as f64 / f64::from(sr);
        if duration_secs > 0.0 {
            pos.clamp(0.0, duration_secs)
        } else {
            pos.max(0.0)
        }
    }

    fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
        self.wake.push(PlaybackCmd::Stop);
    }
}

pub(super) struct SnapshotEntry {
    pub(super) key: AudioPlaybackKey,
    pub(super) snapshot: AudioPlaybackSnapshot,
    /// True only when created by a paused `seek()` and never yet played. Allows at most one
    /// matching `play()` with the same `play_seq` before requiring strictly greater `play_seq`.
    pub(super) prepositioned_only: bool,
}

struct EngineInner {
    scope_settled: ScopeProbeCache,
    settled_by_digest: HashMap<AudioContentDigest, SharedProbeEntry>,
    digest_hints: HashMap<ProbeHintKey, AudioContentDigest>,
    #[cfg(test)]
    probe_decode_count: usize,
    probe_access_seq: u64,
    inflight_probes: HashMap<AudioResourceKey, Arc<AtomicBool>>,
    probe_queue: VecDeque<ProbeJob>,
    retry_scopes: BTreeSet<u64>,
    probe_worker_running: bool,
    snapshots: HashMap<(u64, String), SnapshotEntry>,
    latest_play_seq: HashMap<u64, u64>,
    active: Option<ActivePlayback>,
    pending_play: Option<PlaybackWorkerContext>,
    playback_worker_running: bool,
    /// A lifecycle pause asks the worker to report `false` before its next playback, so the host
    /// sets its audio session up again after a reset.
    force_session_reset: bool,
    rejected_stale_calls: usize,
}

impl EngineInner {
    fn new() -> Self {
        Self {
            scope_settled: ScopeProbeCache::default(),
            settled_by_digest: HashMap::new(),
            digest_hints: HashMap::new(),
            #[cfg(test)]
            probe_decode_count: 0,
            probe_access_seq: 0,
            inflight_probes: HashMap::new(),
            probe_queue: VecDeque::new(),
            retry_scopes: BTreeSet::new(),
            probe_worker_running: false,
            snapshots: HashMap::new(),
            latest_play_seq: HashMap::new(),
            active: None,
            pending_play: None,
            playback_worker_running: false,
            force_session_reset: false,
            rejected_stale_calls: 0,
        }
    }

    pub(super) fn drain_retry_scopes(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.retry_scopes).into_iter().collect()
    }

    fn freeze_active_position(&mut self) -> Option<u64> {
        let active = self.active.take()?;
        active.request_stop();
        let scope_id = active.key.scope_id;
        if let Some(entry) = self
            .snapshots
            .get_mut(&(active.key.scope_id, active.key.block_id.clone()))
            && entry.key == active.key
            && entry.snapshot.state == AudioPlayState::Playing
        {
            entry.snapshot.position_secs = active
                .current_position_secs(entry.snapshot.position_secs, entry.snapshot.duration_secs);
            entry.snapshot.state = AudioPlayState::Paused;
            entry.prepositioned_only = false;
            return Some(scope_id);
        }
        None
    }
}

/// Shared native [`AudioPlaybackHost`] backed by `symphonia`, `opus-pure`, and a [`PcmSinkFactory`].
pub struct NativeAudioHost {
    state: Arc<Mutex<EngineInner>>,
    sink_factory: Arc<dyn PcmSinkFactory>,
    next_generation: AtomicU64,
    active_probe_threads: Arc<AtomicUsize>,
    active_playback_threads: Arc<AtomicUsize>,
    idle_notify: Arc<IdleNotifier>,
    playback_activity: Arc<PlaybackActivity>,
}

impl NativeAudioHost {
    pub fn new(sink_factory: Arc<dyn PcmSinkFactory>) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(EngineInner::new())),
            sink_factory,
            next_generation: AtomicU64::new(1),
            active_probe_threads: Arc::new(AtomicUsize::new(0)),
            active_playback_threads: Arc::new(AtomicUsize::new(0)),
            idle_notify: Arc::new(IdleNotifier::new()),
            playback_activity: Arc::new(PlaybackActivity::new()),
        })
    }

    /// Reports from the playback worker thread when playback starts to hold the output device and
    /// after it released it, so a host holds a system audio session only while sound plays.
    ///
    /// Do not call this method from inside the listener: the call waits for the lock that the
    /// listener runs under. Replace a listener only after its callback returned.
    pub fn set_active_listener(&self, listener: Option<ActiveListener>) {
        self.playback_activity.set_listener(listener);
    }

    /// Pauses the active playback for a system interruption, a lost output route, or a move to
    /// the background. Returns `true` when a playing block paused.
    ///
    /// A playback that starts before the worker released the paused sink still gets `false` and
    /// then `true`, so the host activates its session again.
    pub fn pause_active_for_lifecycle(&self) -> bool {
        let paused_scope = {
            let mut inner = self.state.lock();
            if inner.playback_worker_running {
                inner.force_session_reset = true;
            }
            inner.freeze_active_position()
        };
        if let Some(scope_id) = paused_scope {
            notify_audio_wakeup(Some(scope_id));
        }
        paused_scope.is_some()
    }

    pub fn active_probe_threads(&self) -> usize {
        self.active_probe_threads.load(Ordering::Acquire)
    }

    pub fn active_playback_threads(&self) -> usize {
        self.active_playback_threads.load(Ordering::Acquire)
    }

    pub fn rejected_stale_calls(&self) -> usize {
        self.state.lock().rejected_stale_calls
    }

    #[cfg(test)]
    pub(crate) fn probe_cache_len(&self) -> usize {
        self.state.lock().settled_by_digest.len()
    }

    #[cfg(test)]
    pub(crate) fn probe_decode_count(&self) -> usize {
        self.state.lock().probe_decode_count
    }

    #[cfg(test)]
    pub(crate) fn scope_probe_cache_len(&self) -> usize {
        self.state.lock().scope_settled.len()
    }

    #[cfg(test)]
    pub(crate) fn inflight_probe_len(&self) -> usize {
        self.state.lock().inflight_probes.len()
    }

    #[cfg(test)]
    pub(crate) fn wait_idle(&self) {
        self.idle_notify.wait_until(|| {
            self.active_playback_threads.load(Ordering::Acquire) == 0
                && self.active_probe_threads.load(Ordering::Acquire) == 0
        });
    }

    fn spawn_probe_worker_if_needed(&self) {
        spawn_probe_worker_if_needed(&self.state, &self.active_probe_threads, &self.idle_notify);
    }

    fn spawn_playback_worker_if_needed(&self) {
        let state = Arc::clone(&self.state);
        let counter = Arc::clone(&self.active_playback_threads);
        let idle_notify = Arc::clone(&self.idle_notify);
        let activity = Arc::clone(&self.playback_activity);
        {
            let mut inner = state.lock();
            if inner.playback_worker_running || inner.pending_play.is_none() {
                return;
            }
            inner.playback_worker_running = true;
        }
        counter.fetch_add(1, Ordering::AcqRel);
        let spawn_res = thread::Builder::new()
            .name("affine-audio-play".to_string())
            .spawn(move || run_playback_worker_loop(state, counter, idle_notify, activity));

        if let Err(err) = spawn_res {
            log::warn!("failed to spawn audio playback thread: {err}");
            self.active_playback_threads.fetch_sub(1, Ordering::AcqRel);
            let failed_req = {
                let mut inner = self.state.lock();
                inner.playback_worker_running = false;
                inner.pending_play.take()
            };
            self.idle_notify.notify_all();
            if let Some(req) = failed_req {
                transition_active_to_failed(
                    &self.state,
                    req.generation,
                    &req.key,
                    ERR_PLAYBACK_UNAVAILABLE.to_string(),
                );
            }
        }
    }
}

impl AudioPlaybackHost for NativeAudioHost {
    fn probe_audio(
        &self,
        key: &AudioResourceKey,
        mime_type: &str,
        bytes: &Arc<Vec<u8>>,
    ) -> AudioProbeResult {
        let need_spawn = {
            let mut inner = self.state.lock();
            if let Some(result) = inner.cached_probe(key, mime_type, bytes) {
                return result;
            }
            if inner.inflight_probes.contains_key(key) {
                return AudioProbeResult::Pending;
            }
            if inner.inflight_probes.len() >= MAX_INFLIGHT_PROBES {
                inner.retry_scopes.insert(key.scope_id);
                return AudioProbeResult::Pending;
            }
            let cancel = Arc::new(AtomicBool::new(false));
            inner
                .inflight_probes
                .insert(key.clone(), Arc::clone(&cancel));
            inner.probe_queue.push_back(ProbeJob {
                key: key.clone(),
                mime_type: mime_type.to_string(),
                bytes: Arc::clone(bytes),
                cancel,
            });
            !inner.probe_worker_running
        };
        if need_spawn {
            self.spawn_probe_worker_if_needed();
        }
        AudioProbeResult::Pending
    }

    fn play(
        &self,
        key: &AudioPlaybackKey,
        mime_type: &str,
        bytes: &Arc<Vec<u8>>,
        position_secs: f64,
        rate: f32,
    ) {
        let clamped_rate = sanitize_rate(rate);
        let generation = self.next_generation.fetch_add(1, Ordering::AcqRel);
        let sample_rate = Arc::new(AtomicU32::new(0));
        let rendered_frames = RenderedFrameCounter::new(0);
        let wake = Arc::new(PlaybackWake::new());
        let stop_flag = Arc::new(AtomicBool::new(false));

        let (preempted_scope, need_spawn) = {
            let mut inner = self.state.lock();
            let latest = inner
                .latest_play_seq
                .get(&key.scope_id)
                .copied()
                .unwrap_or(0);
            let slot_key = (key.scope_id, key.block_id.clone());
            let allowed_prepositioned = key.play_seq == latest
                && inner
                    .snapshots
                    .get(&slot_key)
                    .is_some_and(|e| e.key == *key && e.prepositioned_only);
            if key.play_seq <= latest && !allowed_prepositioned {
                inner.rejected_stale_calls += 1;
                return;
            }
            inner.latest_play_seq.insert(key.scope_id, key.play_seq);

            let preempted = if inner.active.as_ref().is_some_and(|a| a.key != *key) {
                inner.freeze_active_position()
            } else {
                if let Some(prev) = inner.active.take() {
                    prev.request_stop();
                }
                None
            };

            let duration_secs = inner.known_duration(key);
            let clamped_pos = clamp_position(position_secs, duration_secs);

            inner.snapshots.insert(
                slot_key,
                SnapshotEntry {
                    key: key.clone(),
                    snapshot: AudioPlaybackSnapshot {
                        state: AudioPlayState::Playing,
                        position_secs: clamped_pos,
                        duration_secs,
                        rate: clamped_rate,
                        error: None,
                    },
                    prepositioned_only: false,
                },
            );
            inner.active = Some(ActivePlayback {
                generation,
                key: key.clone(),
                sample_rate: Arc::clone(&sample_rate),
                rendered_frames: Arc::clone(&rendered_frames),
                latest_seek_seq: 0,
                pending_seek: None,
                wake: Arc::clone(&wake),
                stop_flag: Arc::clone(&stop_flag),
            });
            inner.pending_play = Some(PlaybackWorkerContext {
                state: Arc::clone(&self.state),
                sink_factory: Arc::clone(&self.sink_factory),
                generation,
                key: key.clone(),
                mime_type: mime_type.to_string(),
                bytes: Arc::clone(bytes),
                start_pos: clamped_pos,
                initial_rate: clamped_rate,
                sample_rate,
                rendered_frames,
                wake,
                stop_flag,
            });
            (preempted, !inner.playback_worker_running)
        };

        if let Some(scope_id) = preempted_scope {
            notify_audio_wakeup(Some(scope_id));
        }
        if need_spawn {
            self.spawn_playback_worker_if_needed();
        }
    }

    fn pause(&self, key: &AudioPlaybackKey) {
        let mut inner = self.state.lock();
        let active_matches = inner.active.as_ref().is_some_and(|a| a.key == *key);
        let active_pos = if active_matches {
            let active = inner.active.take().unwrap();
            active.request_stop();
            Some(active)
        } else {
            None
        };
        if inner.pending_play.as_ref().is_some_and(|p| p.key == *key) {
            inner.pending_play = None;
        }

        if let Some(entry) = inner
            .snapshots
            .get_mut(&(key.scope_id, key.block_id.clone()))
        {
            if entry.key != *key {
                inner.rejected_stale_calls += 1;
                return;
            }
            if let Some(active) = active_pos {
                entry.snapshot.position_secs = active.current_position_secs(
                    entry.snapshot.position_secs,
                    entry.snapshot.duration_secs,
                );
            }
            entry.snapshot.state = AudioPlayState::Paused;
            entry.prepositioned_only = false;
        }
    }

    fn stop(&self, key: &AudioPlaybackKey) {
        let mut inner = self.state.lock();
        if let Some(entry) = inner.snapshots.get(&(key.scope_id, key.block_id.clone()))
            && entry.key != *key
        {
            inner.rejected_stale_calls += 1;
            return;
        }
        inner
            .snapshots
            .remove(&(key.scope_id, key.block_id.clone()));
        if inner.active.as_ref().is_some_and(|a| a.key == *key)
            && let Some(active) = inner.active.take()
        {
            active.request_stop();
        }
        if inner.pending_play.as_ref().is_some_and(|p| p.key == *key) {
            inner.pending_play = None;
        }
    }

    fn seek(&self, key: &AudioPlaybackKey, position_secs: f64) {
        let mut inner = self.state.lock();
        let slot_key = (key.scope_id, key.block_id.clone());
        let duration_secs = inner.known_duration(key);
        if !inner.snapshots.contains_key(&slot_key) {
            let latest = inner
                .latest_play_seq
                .get(&key.scope_id)
                .copied()
                .unwrap_or(0);
            if key.play_seq <= latest {
                inner.rejected_stale_calls += 1;
                return;
            }
            inner.latest_play_seq.insert(key.scope_id, key.play_seq);
            inner.snapshots.insert(
                slot_key.clone(),
                SnapshotEntry {
                    key: key.clone(),
                    snapshot: AudioPlaybackSnapshot {
                        state: AudioPlayState::Paused,
                        position_secs: 0.0,
                        duration_secs,
                        rate: 1.0,
                        error: None,
                    },
                    prepositioned_only: true,
                },
            );
        }
        let Some(entry) = inner.snapshots.get_mut(&slot_key) else {
            return;
        };
        if entry.key != *key {
            inner.rejected_stale_calls += 1;
            return;
        }
        let clamped = clamp_position(position_secs, entry.snapshot.duration_secs);
        entry.snapshot.position_secs = clamped;
        let is_playing = entry.snapshot.state == AudioPlayState::Playing;
        if is_playing && let Some(active) = inner.active.as_mut().filter(|a| a.key == *key) {
            active.latest_seek_seq = active.latest_seek_seq.saturating_add(1);
            let seq = active.latest_seek_seq;
            active.pending_seek = Some((seq, clamped));
            active.wake.push(PlaybackCmd::Seek {
                seq,
                pos_secs: clamped,
            });
        }
    }

    fn set_rate(&self, key: &AudioPlaybackKey, rate: f32) {
        let clamped = sanitize_rate(rate);
        let mut inner = self.state.lock();
        if let Some(entry) = inner
            .snapshots
            .get_mut(&(key.scope_id, key.block_id.clone()))
        {
            if entry.key != *key {
                inner.rejected_stale_calls += 1;
                return;
            }
            entry.snapshot.rate = clamped;
            if entry.snapshot.state == AudioPlayState::Playing
                && let Some(active) = inner.active.as_ref().filter(|a| a.key == *key)
            {
                active.wake.push(PlaybackCmd::SetRate(clamped));
            }
        }
    }

    fn playback_snapshot(&self, key: &AudioPlaybackKey) -> AudioPlaybackSnapshot {
        let inner = self.state.lock();
        let Some(entry) = inner.snapshots.get(&(key.scope_id, key.block_id.clone())) else {
            return AudioPlaybackSnapshot::default();
        };
        if entry.key != *key {
            return AudioPlaybackSnapshot::default();
        }
        let mut out = entry.snapshot.clone();
        if out.state == AudioPlayState::Playing
            && let Some(active) = inner.active.as_ref().filter(|a| a.key == *key)
        {
            out.position_secs = active.current_position_secs(out.position_secs, out.duration_secs);
        }
        out
    }

    fn invalidate(&self, key: &AudioResourceKey) {
        let (wake_scopes, notify_self) = {
            let mut inner = self.state.lock();
            inner.invalidate_settled(key);
            let freed_slot = if let Some(cancel) = inner.inflight_probes.remove(key) {
                cancel.store(true, Ordering::Release);
                inner.probe_queue.retain(|j| j.key != *key);
                true
            } else {
                false
            };

            let mut cleared_playback = false;
            if inner
                .active
                .as_ref()
                .is_some_and(|a| playback_matches_resource(&a.key, key))
                && let Some(active) = inner.active.take()
            {
                active.request_stop();
                cleared_playback = true;
            }
            if inner
                .pending_play
                .as_ref()
                .is_some_and(|p| playback_matches_resource(&p.key, key))
            {
                inner.pending_play = None;
                cleared_playback = true;
            }
            let prev_len = inner.snapshots.len();
            inner
                .snapshots
                .retain(|_, entry| !playback_matches_resource(&entry.key, key));
            if inner.snapshots.len() != prev_len {
                cleared_playback = true;
            }

            let scopes = if freed_slot {
                inner.drain_retry_scopes()
            } else {
                Vec::new()
            };
            (scopes, cleared_playback)
        };

        for scope_id in &wake_scopes {
            notify_audio_wakeup(Some(*scope_id));
        }
        if notify_self && !wake_scopes.contains(&key.scope_id) {
            notify_audio_wakeup(Some(key.scope_id));
        }
    }

    fn release_scope(&self, scope_id: u64) {
        let wake_scopes = {
            let mut inner = self.state.lock();
            inner.snapshots.retain(|(sid, _), _| *sid != scope_id);
            inner.latest_play_seq.remove(&scope_id);
            inner.retry_scopes.remove(&scope_id);
            inner.scope_settled.release_scope(scope_id);

            let mut freed_slot = false;
            let mut to_cancel = Vec::new();
            for (k, cancel) in &inner.inflight_probes {
                if k.scope_id == scope_id {
                    to_cancel.push((k.clone(), Arc::clone(cancel)));
                }
            }
            for (k, cancel) in to_cancel {
                inner.inflight_probes.remove(&k);
                cancel.store(true, Ordering::Release);
                freed_slot = true;
            }
            if freed_slot {
                inner.probe_queue.retain(|j| j.key.scope_id != scope_id);
            }

            if inner
                .active
                .as_ref()
                .is_some_and(|a| a.key.scope_id == scope_id)
                && let Some(active) = inner.active.take()
            {
                active.request_stop();
            }
            if inner
                .pending_play
                .as_ref()
                .is_some_and(|p| p.key.scope_id == scope_id)
            {
                inner.pending_play = None;
            }

            if freed_slot {
                inner.drain_retry_scopes()
            } else {
                Vec::new()
            }
        };

        for sid in wake_scopes {
            notify_audio_wakeup(Some(sid));
        }
    }
}

fn sanitize_rate(rate: f32) -> f32 {
    if rate.is_finite() {
        rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)
    } else {
        1.0
    }
}

fn clamp_position(pos: f64, duration_secs: f64) -> f64 {
    if !pos.is_finite() || pos <= 0.0 {
        return 0.0;
    }
    if duration_secs > 0.0 {
        pos.clamp(0.0, duration_secs)
    } else {
        pos
    }
}
