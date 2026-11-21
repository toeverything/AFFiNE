//! Deterministic mock `AudioPlaybackHost` for tests and offscreen `bs-harness` evidence capture.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use blocksuite_editor::block_flow::{
    AudioMetadata, AudioPlayState, AudioPlaybackHost, AudioPlaybackKey, AudioPlaybackSnapshot,
    AudioProbeResult, AudioResourceKey, notify_audio_wakeup,
};

#[derive(Default)]
struct MockAudioInner {
    probes: HashMap<String, AudioProbeResult>,
    probe_waiters: HashMap<String, HashSet<u64>>,
    probe_calls: Vec<AudioResourceKey>,
    active_key: Option<AudioPlaybackKey>,
    snapshots: HashMap<(u64, String), (AudioPlaybackKey, AudioPlaybackSnapshot)>,
    stop_calls: Vec<AudioPlaybackKey>,
    release_scope_calls: Vec<u64>,
    invalidate_calls: Vec<AudioResourceKey>,
    rejected_stale_calls: usize,
}

/// In-memory `AudioPlaybackHost` for unit tests.
///
/// This mock enforces single-active-player exclusivity and rejects stale `play_seq` commands.
/// It snaps natural end to `Paused` at `duration` and emits `WAKEUP_AUDIO` on state changes.
#[derive(Default)]
pub struct MockAudioPlaybackHost {
    inner: Mutex<MockAudioInner>,
}

impl MockAudioPlaybackHost {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Configure the probe result returned for `source_id`.
    pub fn set_probe(&self, source_id: impl Into<String>, result: AudioProbeResult) {
        self.inner
            .lock()
            .unwrap()
            .probes
            .insert(source_id.into(), result);
    }

    /// Resolve a pending probe and wake only scopes waiting on `source_id`.
    pub fn resolve_probe(&self, source_id: impl Into<String>, result: AudioProbeResult) {
        let src = source_id.into();
        let waiters = {
            let mut inner = self.inner.lock().unwrap();
            inner.probes.insert(src.clone(), result);
            inner.probe_waiters.remove(&src).unwrap_or_default()
        };
        for scope_id in waiters {
            notify_audio_wakeup(Some(scope_id));
        }
    }

    /// Advance the currently playing audio by `delta_secs`.
    /// When playback reaches `duration`, transitions to `Paused` at `duration` and emits `WAKEUP_AUDIO`.
    pub fn advance_playing(&self, delta_secs: f64) {
        let mut inner = self.inner.lock().unwrap();
        let Some(active) = inner.active_key.clone() else {
            return;
        };
        let mut ended = false;
        if let Some((stored_key, snap)) = inner
            .snapshots
            .get_mut(&(active.scope_id, active.block_id.clone()))
            && *stored_key == active
            && snap.state == AudioPlayState::Playing
        {
            snap.position_secs += delta_secs * (snap.rate as f64);
            if snap.duration_secs > 0.0 && snap.position_secs >= snap.duration_secs {
                snap.position_secs = snap.duration_secs;
                snap.state = AudioPlayState::Paused;
                ended = true;
            }
        }
        if ended {
            let scope_id = active.scope_id;
            inner.active_key = None;
            drop(inner);
            notify_audio_wakeup(Some(scope_id));
        }
    }

    /// Simulate a host natural-completion callback for `key`, rejecting stale `play_seq`.
    pub fn complete_play(&self, key: &AudioPlaybackKey) {
        let mut inner = self.inner.lock().unwrap();
        let Some((stored, snap)) = inner
            .snapshots
            .get_mut(&(key.scope_id, key.block_id.clone()))
        else {
            inner.rejected_stale_calls += 1;
            return;
        };
        if *stored != *key {
            inner.rejected_stale_calls += 1;
            return;
        }
        snap.position_secs = snap.duration_secs;
        snap.state = AudioPlayState::Paused;
        if inner.active_key.as_ref() == Some(key) {
            inner.active_key = None;
        }
        drop(inner);
        notify_audio_wakeup(Some(key.scope_id));
    }

    /// Simulate an async host playback failure for `key`, rejecting stale `play_seq`.
    pub fn fail_play(&self, key: &AudioPlaybackKey, msg: impl Into<String>) {
        let mut inner = self.inner.lock().unwrap();
        let Some((stored, snap)) = inner
            .snapshots
            .get_mut(&(key.scope_id, key.block_id.clone()))
        else {
            inner.rejected_stale_calls += 1;
            return;
        };
        if *stored != *key {
            inner.rejected_stale_calls += 1;
            return;
        }
        snap.state = AudioPlayState::Failed;
        snap.error = Some(Arc::from(msg.into()));
        if inner.active_key.as_ref() == Some(key) {
            inner.active_key = None;
        }
        drop(inner);
        notify_audio_wakeup(Some(key.scope_id));
    }

    /// Directly seed a snapshot for deterministic harness screenshot rendering (e.g. mid-playback).
    pub fn seed_snapshot(&self, key: AudioPlaybackKey, snapshot: AudioPlaybackSnapshot) {
        let mut inner = self.inner.lock().unwrap();
        if snapshot.state == AudioPlayState::Playing {
            inner.active_key = Some(key.clone());
        }
        inner
            .snapshots
            .insert((key.scope_id, key.block_id.clone()), (key, snapshot));
    }

    pub fn stop_calls(&self) -> Vec<AudioPlaybackKey> {
        self.inner.lock().unwrap().stop_calls.clone()
    }

    pub fn release_scope_calls(&self) -> Vec<u64> {
        self.inner.lock().unwrap().release_scope_calls.clone()
    }

    pub fn invalidate_calls(&self) -> Vec<AudioResourceKey> {
        self.inner.lock().unwrap().invalidate_calls.clone()
    }

    pub fn probe_calls(&self) -> Vec<AudioResourceKey> {
        self.inner.lock().unwrap().probe_calls.clone()
    }

    pub fn rejected_stale_calls(&self) -> usize {
        self.inner.lock().unwrap().rejected_stale_calls
    }

    /// Deterministic demo metadata (42s duration + realistic speech waveform) for harness captures.
    pub fn demo_metadata() -> AudioMetadata {
        let waveform = (0..120)
            .map(|i| {
                let t = i as f32 / 120.0;
                let env = (t * std::f32::consts::PI).sin().abs();
                let mod1 =
                    ((i as f32 * 0.43).sin().abs() * 0.65) + ((i as f32 * 1.17).cos().abs() * 0.35);
                (0.12 + 0.85 * env * mod1).clamp(0.08, 1.0)
            })
            .collect();
        AudioMetadata {
            duration_secs: 42.0,
            waveform,
        }
    }
}

impl AudioPlaybackHost for MockAudioPlaybackHost {
    fn probe_audio(
        &self,
        key: &AudioResourceKey,
        _mime_type: &str,
        _bytes: &Arc<Vec<u8>>,
    ) -> AudioProbeResult {
        let mut inner = self.inner.lock().unwrap();
        inner.probe_calls.push(key.clone());
        let res = inner
            .probes
            .get(&key.source_id)
            .cloned()
            .unwrap_or_else(|| AudioProbeResult::Ready(Self::demo_metadata()));
        if matches!(res, AudioProbeResult::Pending) {
            inner
                .probe_waiters
                .entry(key.source_id.clone())
                .or_default()
                .insert(key.scope_id);
        }
        res
    }

    fn play(
        &self,
        key: &AudioPlaybackKey,
        _mime_type: &str,
        _bytes: &Arc<Vec<u8>>,
        start_secs: f64,
        rate: f32,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let mut preempted_scope = None;
        if let Some(prev) = inner.active_key.clone()
            && prev != *key
        {
            if let Some((_, prev_snap)) = inner
                .snapshots
                .get_mut(&(prev.scope_id, prev.block_id.clone()))
            {
                if prev_snap.state == AudioPlayState::Playing {
                    prev_snap.state = AudioPlayState::Paused;
                    preempted_scope = Some(prev.scope_id);
                }
            }
        }
        let duration_secs = match inner.probes.get(&key.source_id) {
            Some(AudioProbeResult::Ready(meta)) => meta.duration_secs,
            _ => Self::demo_metadata().duration_secs,
        };
        inner.active_key = Some(key.clone());
        inner.snapshots.insert(
            (key.scope_id, key.block_id.clone()),
            (
                key.clone(),
                AudioPlaybackSnapshot {
                    state: AudioPlayState::Playing,
                    position_secs: start_secs.clamp(0.0, duration_secs.max(0.0)),
                    duration_secs,
                    rate,
                    error: None,
                },
            ),
        );
        drop(inner);
        if let Some(scope_id) = preempted_scope {
            notify_audio_wakeup(Some(scope_id));
        }
    }

    fn pause(&self, key: &AudioPlaybackKey) {
        let mut inner = self.inner.lock().unwrap();
        if let Some((stored, snap)) = inner
            .snapshots
            .get_mut(&(key.scope_id, key.block_id.clone()))
        {
            if *stored != *key {
                inner.rejected_stale_calls += 1;
                return;
            }
            snap.state = AudioPlayState::Paused;
        }
        if inner.active_key.as_ref() == Some(key) {
            inner.active_key = None;
        }
    }

    fn stop(&self, key: &AudioPlaybackKey) {
        let mut inner = self.inner.lock().unwrap();
        if let Some((stored, _)) = inner.snapshots.get(&(key.scope_id, key.block_id.clone()))
            && *stored != *key
        {
            inner.rejected_stale_calls += 1;
            return;
        }
        inner.stop_calls.push(key.clone());
        inner
            .snapshots
            .remove(&(key.scope_id, key.block_id.clone()));
        if inner.active_key.as_ref() == Some(key) {
            inner.active_key = None;
        }
    }

    fn seek(&self, key: &AudioPlaybackKey, position_secs: f64) {
        let mut inner = self.inner.lock().unwrap();
        let duration_secs = match inner.probes.get(&key.source_id) {
            Some(AudioProbeResult::Ready(meta)) => meta.duration_secs,
            _ => Self::demo_metadata().duration_secs,
        };
        let entry = inner
            .snapshots
            .entry((key.scope_id, key.block_id.clone()))
            .or_insert_with(|| {
                (
                    key.clone(),
                    AudioPlaybackSnapshot {
                        state: AudioPlayState::Paused,
                        position_secs: 0.0,
                        duration_secs,
                        rate: 1.0,
                        error: None,
                    },
                )
            });
        if entry.0 != *key {
            inner.rejected_stale_calls += 1;
            return;
        }
        entry.1.position_secs = position_secs.clamp(0.0, entry.1.duration_secs.max(0.0));
    }

    fn set_rate(&self, key: &AudioPlaybackKey, rate: f32) {
        let mut inner = self.inner.lock().unwrap();
        if let Some((stored, snap)) = inner
            .snapshots
            .get_mut(&(key.scope_id, key.block_id.clone()))
        {
            if *stored != *key {
                inner.rejected_stale_calls += 1;
                return;
            }
            snap.rate = rate;
        }
    }

    fn playback_snapshot(&self, key: &AudioPlaybackKey) -> AudioPlaybackSnapshot {
        let inner = self.inner.lock().unwrap();
        inner
            .snapshots
            .get(&(key.scope_id, key.block_id.clone()))
            .filter(|(stored, _)| *stored == *key)
            .map(|(_, snap)| snap.clone())
            .unwrap_or_default()
    }

    fn invalidate(&self, key: &AudioResourceKey) {
        self.inner
            .lock()
            .unwrap()
            .invalidate_calls
            .push(key.clone());
    }

    fn release_scope(&self, scope_id: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.release_scope_calls.push(scope_id);
        inner.snapshots.retain(|(sid, _), _| *sid != scope_id);
        if inner
            .active_key
            .as_ref()
            .is_some_and(|k| k.scope_id == scope_id)
        {
            inner.active_key = None;
        }
    }
}
