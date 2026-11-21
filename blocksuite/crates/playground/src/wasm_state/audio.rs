//! Main-thread state of the WebAssembly (`wasm32`) audio bridge (`WasmAudioPlaybackHost`).
//!
//! The browser audio client (`hosts/web/src/audio-client.js`) knows only the numeric IDs that
//! this state assigns:
//! - A `resource_id` names one open Blob URL of one view scope (`AudioResourceKey`). IDs
//!   increase and are never reused, so an answer for a closed resource changes nothing.
//! - A `play_id` names one playback of one block. Each new `play_seq` of a block gets a new
//!   `play_id`, so a report for an older playback is refused.
//!
//! Decoded metadata and open Blob URLs have budgets of their own:
//! - Up to `MAX_AUDIO_PROBES` settled probe results (duration and waveform) stay cached after
//!   their Blob URL closes, so two large blobs on one page do not decode again and again.
//! - At most `MAX_AUDIO_RESOURCES` Blob URLs and `MAX_AUDIO_RESOURCE_BYTES` source bytes are
//!   open. The least recently used idle URLs close first. A URL of the playing block or of a
//!   probe on its way never closes. When idle URLs cannot make room, nothing opens: a probe
//!   stays `Pending` and its scope wakes when room comes free, and a playback fails.
//! - One playback plays at a time. A new playback pauses the playing one of any scope.
//! - The client is the clock: while a block plays, its position comes from the audio element,
//!   and this state never reads a wall clock.

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use blocksuite_editor::block_flow::{
    AudioMetadata, AudioPlayState, AudioPlaybackKey, AudioPlaybackSnapshot, AudioProbeResult,
    AudioResourceKey,
};

pub(crate) const MAX_AUDIO_RESOURCES: usize = 32;
pub(crate) const MAX_AUDIO_RESOURCE_BYTES: usize = 256 * 1024 * 1024;
pub(crate) const MAX_AUDIO_PROBES: usize = 256;
pub(crate) const LOAD_FAILED: &str = "Failed to load audio";
pub(crate) const PLAY_FAILED: &str = "Failed to play audio";

/// Outcome of a probe query.
#[derive(Debug, PartialEq)]
pub(crate) enum ProbeStep {
    Known(AudioProbeResult),
    /// Close the `evict` resources, then send the bytes of `resource_id` to the client.
    Request {
        resource_id: u32,
        evict: Vec<u32>,
    },
}

/// What the caller sends to the client to start a playback.
#[derive(Debug, PartialEq)]
pub(crate) struct PlayPlan {
    pub(crate) play_id: u32,
    /// `None` when the source cannot open: the playback failed and needs no client call.
    pub(crate) resource_id: Option<u32>,
    pub(crate) evict: Vec<u32>,
    /// The scope and the playback ID of the playback that this one paused.
    pub(crate) preempted: Option<(u64, u32)>,
}

/// A playback report of the client.
#[derive(Debug, PartialEq)]
pub(crate) enum PlaybackReport {
    Playing,
    Paused(f64),
    /// The position and the duration that the element had at its end.
    Ended(f64, f64),
    Failed(String),
    Duration(f64),
}

impl PlaybackReport {
    /// Reads the report that `deliver_audio_playback_state` receives.
    pub(crate) fn parse(
        state: &str,
        position_secs: f64,
        duration_secs: f64,
        message: String,
    ) -> Option<Self> {
        match state {
            "playing" => Some(Self::Playing),
            "paused" => Some(Self::Paused(position_secs)),
            "ended" => Some(Self::Ended(position_secs, duration_secs)),
            "failed" => Some(Self::Failed(message)),
            "duration" => Some(Self::Duration(duration_secs)),
            _ => None,
        }
    }
}

struct OpenUrl {
    id: u32,
    bytes: usize,
    last_used: u64,
}

struct Probe {
    result: AudioProbeResult,
    last_used: u64,
}

struct Playback {
    play_id: u32,
    resource: AudioResourceKey,
    key: AudioPlaybackKey,
    snap: AudioPlaybackSnapshot,
}

type BlockKey = (u64, String);

#[derive(Default)]
pub(crate) struct WasmAudioState {
    probes: HashMap<AudioResourceKey, Probe>,
    open: HashMap<AudioResourceKey, OpenUrl>,
    resource_ids: HashMap<u32, AudioResourceKey>,
    playbacks: HashMap<BlockKey, Playback>,
    play_ids: HashMap<u32, BlockKey>,
    active: Option<BlockKey>,
    /// Scopes whose probe found no room. They wake when room comes free.
    starved: BTreeSet<u64>,
    next_id: u32,
    clock: u64,
    rejected_stale: usize,
}

fn block_key(key: &AudioPlaybackKey) -> BlockKey {
    (key.scope_id, key.block_id.clone())
}

fn resource_of(key: &AudioPlaybackKey) -> AudioResourceKey {
    AudioResourceKey {
        scope_id: key.scope_id,
        source_id: key.source_id.clone(),
        content_hash: key.content_hash,
    }
}

fn finite_secs(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn valid_secs(value: f64) -> Option<f64> {
    (value.is_finite() && value > 0.0).then_some(value)
}

fn fits(bytes: usize) -> bool {
    bytes > 0 && bytes <= MAX_AUDIO_RESOURCE_BYTES
}

impl WasmAudioState {
    fn alloc_id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn probe_in_flight(&self, key: &AudioResourceKey) -> bool {
        self.probes
            .get(key)
            .is_some_and(|p| matches!(p.result, AudioProbeResult::Pending))
    }

    fn playing_resource(&self) -> Option<&AudioResourceKey> {
        let bk = self.active.as_ref()?;
        self.playbacks.get(bk).map(|p| &p.resource)
    }

    /// Opens a Blob URL for `key`, closing least recently used idle URLs to make room. Returns
    /// the resource ID and the closed IDs, or `None` when idle URLs cannot make room.
    fn open_resource(&mut self, key: &AudioResourceKey, bytes: usize) -> Option<(u32, Vec<u32>)> {
        let now = self.tick();
        if let Some(url) = self.open.get_mut(key) {
            url.last_used = now;
            return Some((url.id, Vec::new()));
        }
        let mut idle: Vec<(u64, AudioResourceKey, usize)> = self
            .open
            .iter()
            .filter(|(k, _)| self.playing_resource() != Some(k) && !self.probe_in_flight(k))
            .map(|(k, url)| (url.last_used, k.clone(), url.bytes))
            .collect();
        idle.sort_by_key(|(last_used, _, _)| *last_used);
        let mut count = self.open.len();
        let mut used = self
            .open
            .values()
            .fold(0usize, |sum, url| sum.saturating_add(url.bytes));
        let mut close = Vec::new();
        for (_, k, size) in idle {
            if count < MAX_AUDIO_RESOURCES && used.saturating_add(bytes) <= MAX_AUDIO_RESOURCE_BYTES
            {
                break;
            }
            count -= 1;
            used -= size;
            close.push(k);
        }
        if count >= MAX_AUDIO_RESOURCES || used.saturating_add(bytes) > MAX_AUDIO_RESOURCE_BYTES {
            return None;
        }
        let evict = close.iter().filter_map(|k| self.close_url(k)).collect();
        let id = self.alloc_id();
        self.open.insert(
            key.clone(),
            OpenUrl {
                id,
                bytes,
                last_used: now,
            },
        );
        self.resource_ids.insert(id, key.clone());
        Some((id, evict))
    }

    fn close_url(&mut self, key: &AudioResourceKey) -> Option<u32> {
        let url = self.open.remove(key)?;
        self.resource_ids.remove(&url.id);
        Some(url.id)
    }

    fn cache_probe(&mut self, key: &AudioResourceKey, result: AudioProbeResult) {
        let now = self.tick();
        if !self.probes.contains_key(key) && self.probes.len() >= MAX_AUDIO_PROBES {
            let oldest = self
                .probes
                .iter()
                .filter(|(_, p)| !matches!(p.result, AudioProbeResult::Pending))
                .min_by_key(|(_, p)| p.last_used)
                .map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                self.probes.remove(&oldest);
            }
        }
        self.probes.insert(
            key.clone(),
            Probe {
                result,
                last_used: now,
            },
        );
    }

    /// The scopes to wake because room came free.
    pub(crate) fn take_starved(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.starved).into_iter().collect()
    }

    pub(crate) fn probe(&mut self, key: &AudioResourceKey, bytes: usize) -> ProbeStep {
        let now = self.tick();
        if let Some(probe) = self.probes.get_mut(key) {
            probe.last_used = now;
            return ProbeStep::Known(probe.result.clone());
        }
        if !fits(bytes) {
            let failed = AudioProbeResult::Failed(LOAD_FAILED.to_string());
            self.cache_probe(key, failed.clone());
            return ProbeStep::Known(failed);
        }
        let Some((resource_id, evict)) = self.open_resource(key, bytes) else {
            self.starved.insert(key.scope_id);
            return ProbeStep::Known(AudioProbeResult::Pending);
        };
        self.cache_probe(key, AudioProbeResult::Pending);
        ProbeStep::Request { resource_id, evict }
    }

    /// Marks the probe of `resource_id` failed when the client refused the request.
    pub(crate) fn fail_probe(&mut self, resource_id: u32, message: &str) -> AudioProbeResult {
        let result = AudioProbeResult::Failed(message.to_string());
        if let Some(key) = self.resource_ids.get(&resource_id).cloned() {
            self.cache_probe(&key, result.clone());
        }
        result
    }

    /// Records the decoded metadata of `resource_id` and fills in the duration of its
    /// playbacks that have none. Returns the scope to wake.
    pub(crate) fn deliver_probe(
        &mut self,
        resource_id: u32,
        result: Result<(f64, &[f32]), String>,
    ) -> Option<u64> {
        let key = self.resource_ids.get(&resource_id)?.clone();
        if !self.probe_in_flight(&key) {
            return None;
        }
        let result = match result {
            Ok((duration, waveform)) => match valid_secs(duration) {
                Some(duration_secs) => {
                    for p in self.playbacks.values_mut() {
                        if p.resource == key && p.snap.duration_secs <= 0.0 {
                            p.snap.duration_secs = duration_secs;
                        }
                    }
                    AudioProbeResult::Ready(AudioMetadata {
                        duration_secs,
                        waveform: Arc::from(waveform),
                    })
                }
                None => AudioProbeResult::Failed(LOAD_FAILED.to_string()),
            },
            Err(message) => AudioProbeResult::Failed(message),
        };
        self.cache_probe(&key, result);
        Some(key.scope_id)
    }

    fn duration_of(&self, key: &AudioResourceKey) -> f64 {
        match self.probes.get(key).map(|p| &p.result) {
            Some(AudioProbeResult::Ready(meta)) => meta.duration_secs,
            _ => 0.0,
        }
    }

    /// Starts the playback `key` at `start_secs` and pauses the playing one. Returns `None` for
    /// a `play_seq` older than the stored playback of the block.
    pub(crate) fn begin_play(
        &mut self,
        key: &AudioPlaybackKey,
        bytes: usize,
        start_secs: f64,
        rate: f32,
    ) -> Option<PlayPlan> {
        let bk = block_key(key);
        if self
            .playbacks
            .get(&bk)
            .is_some_and(|p| p.key.play_seq > key.play_seq)
        {
            self.rejected_stale += 1;
            return None;
        }
        let mut preempted = None;
        if let Some(prev) = self.active.take()
            && prev != bk
            && let Some(p) = self.playbacks.get_mut(&prev)
            && p.snap.state == AudioPlayState::Playing
        {
            p.snap.state = AudioPlayState::Paused;
            preempted = Some((prev.0, p.play_id));
        }
        if let Some(old) = self.playbacks.remove(&bk) {
            self.play_ids.remove(&old.play_id);
        }
        let resource = resource_of(key);
        let opened = fits(bytes)
            .then(|| self.open_resource(&resource, bytes))
            .flatten();
        let duration_secs = self.duration_of(&resource);
        let play_id = self.alloc_id();
        self.play_ids.insert(play_id, bk.clone());
        let mut snap = AudioPlaybackSnapshot {
            state: AudioPlayState::Playing,
            position_secs: finite_secs(start_secs),
            duration_secs,
            rate,
            error: None,
        };
        let (resource_id, evict) = match opened {
            Some((id, evict)) => {
                self.active = Some(bk.clone());
                (Some(id), evict)
            }
            None => {
                snap.state = AudioPlayState::Failed;
                snap.error = Some(Arc::from(PLAY_FAILED));
                (None, Vec::new())
            }
        };
        self.playbacks.insert(
            bk,
            Playback {
                play_id,
                resource,
                key: key.clone(),
                snap,
            },
        );
        Some(PlayPlan {
            play_id,
            resource_id,
            evict,
            preempted,
        })
    }

    fn current_mut(&mut self, key: &AudioPlaybackKey) -> Option<&mut Playback> {
        let bk = block_key(key);
        match self.playbacks.get_mut(&bk) {
            Some(p) if p.key == *key => Some(p),
            Some(_) => {
                self.rejected_stale += 1;
                None
            }
            None => None,
        }
    }

    fn is_active(&self, key: &AudioPlaybackKey) -> bool {
        self.active.as_ref().is_some_and(|bk| *bk == block_key(key))
    }

    /// Pauses `key`. Returns the playback that the client pauses. The caller records the
    /// position that the client returns with `note_position`.
    pub(crate) fn pause(&mut self, key: &AudioPlaybackKey) -> Option<u32> {
        let active = self.is_active(key);
        let p = self.current_mut(key)?;
        p.snap.state = AudioPlayState::Paused;
        let play_id = p.play_id;
        if active {
            self.active = None;
        }
        active.then_some(play_id)
    }

    /// Drops `key`. Returns its playback ID for the client to stop.
    pub(crate) fn stop(&mut self, key: &AudioPlaybackKey) -> Option<u32> {
        let play_id = self.current_mut(key)?.play_id;
        if self.is_active(key) {
            self.active = None;
        }
        self.playbacks.remove(&block_key(key));
        self.play_ids.remove(&play_id);
        Some(play_id)
    }

    /// Moves `key` to `position_secs`, and keeps a paused entry for a block that has not played.
    /// Returns the playing playback that the client seeks.
    pub(crate) fn seek(&mut self, key: &AudioPlaybackKey, position_secs: f64) -> Option<u32> {
        let bk = block_key(key);
        if !self.playbacks.contains_key(&bk) {
            let resource = resource_of(key);
            let duration_secs = self.duration_of(&resource);
            let play_id = self.alloc_id();
            self.play_ids.insert(play_id, bk.clone());
            self.playbacks.insert(
                bk,
                Playback {
                    play_id,
                    resource,
                    key: key.clone(),
                    snap: AudioPlaybackSnapshot {
                        state: AudioPlayState::Paused,
                        duration_secs,
                        ..AudioPlaybackSnapshot::default()
                    },
                },
            );
        }
        let active = self.is_active(key);
        let p = self.current_mut(key)?;
        let end = valid_secs(p.snap.duration_secs).unwrap_or(f64::MAX);
        p.snap.position_secs = finite_secs(position_secs).min(end);
        active.then_some(p.play_id)
    }

    /// Sets the rate of `key`. Returns the playing playback that the client changes.
    pub(crate) fn set_rate(&mut self, key: &AudioPlaybackKey, rate: f32) -> Option<u32> {
        let active = self.is_active(key);
        let p = self.current_mut(key)?;
        p.snap.rate = rate;
        active.then_some(p.play_id)
    }

    /// The snapshot of `key`, and the playback ID to read the live position from while it plays.
    pub(crate) fn snapshot(&self, key: &AudioPlaybackKey) -> (AudioPlaybackSnapshot, Option<u32>) {
        match self.playbacks.get(&block_key(key)) {
            Some(p) if p.key == *key => {
                let live = (p.snap.state == AudioPlayState::Playing).then_some(p.play_id);
                (p.snap.clone(), live)
            }
            _ => (AudioPlaybackSnapshot::default(), None),
        }
    }

    /// Records a position that the client read for `play_id`.
    pub(crate) fn note_position(&mut self, play_id: u32, position_secs: f64) -> Option<f64> {
        let bk = self.play_ids.get(&play_id)?.clone();
        let p = self.playbacks.get_mut(&bk)?;
        if !position_secs.is_finite() || p.play_id != play_id {
            return None;
        }
        let end = valid_secs(p.snap.duration_secs).unwrap_or(f64::MAX);
        p.snap.position_secs = position_secs.max(0.0).min(end);
        Some(p.snap.position_secs)
    }

    /// Applies a client report for `play_id`. Returns the scope to wake, or `None` for a report of
    /// a playback that a newer one replaced.
    pub(crate) fn deliver_playback(&mut self, play_id: u32, report: PlaybackReport) -> Option<u64> {
        let Some(bk) = self.play_ids.get(&play_id).cloned() else {
            self.rejected_stale += 1;
            return None;
        };
        let p = self.playbacks.get_mut(&bk)?;
        let mut ends = true;
        match report {
            PlaybackReport::Playing => ends = false,
            PlaybackReport::Paused(pos) => {
                p.snap.state = AudioPlayState::Paused;
                if pos.is_finite() {
                    p.snap.position_secs = pos.max(0.0);
                }
            }
            PlaybackReport::Ended(pos, dur) => {
                p.snap.state = AudioPlayState::Paused;
                if let Some(d) = valid_secs(dur).or_else(|| valid_secs(pos)) {
                    p.snap.duration_secs = d;
                }
                p.snap.position_secs = p.snap.duration_secs.max(finite_secs(pos));
            }
            PlaybackReport::Failed(message) => {
                p.snap.state = AudioPlayState::Failed;
                p.snap.error = Some(Arc::from(message));
            }
            PlaybackReport::Duration(d) => {
                ends = false;
                if let Some(d) = valid_secs(d) {
                    p.snap.duration_secs = d;
                }
            }
        }
        if ends && self.active.as_ref() == Some(&bk) {
            self.active = None;
        }
        Some(bk.0)
    }

    /// Drops the metadata and the Blob URL of `key`, pauses a playback of it, and refuses the
    /// reports of its playbacks. Returns the ID for the client to close.
    pub(crate) fn invalidate(&mut self, key: &AudioResourceKey) -> Option<u32> {
        self.probes.remove(key);
        if let Some(bk) = self.active.clone()
            && self.playbacks.get(&bk).is_some_and(|p| p.resource == *key)
        {
            self.active = None;
        }
        for p in self.playbacks.values_mut() {
            if p.resource == *key {
                if p.snap.state == AudioPlayState::Playing {
                    p.snap.state = AudioPlayState::Paused;
                }
                self.play_ids.remove(&p.play_id);
            }
        }
        self.close_url(key)
    }

    /// Drops every resource and playback of `scope_id`.
    pub(crate) fn release_scope(&mut self, scope_id: u64) {
        self.probes.retain(|k, _| k.scope_id != scope_id);
        self.open.retain(|k, _| k.scope_id != scope_id);
        self.resource_ids.retain(|_, k| k.scope_id != scope_id);
        self.playbacks.retain(|bk, _| bk.0 != scope_id);
        self.play_ids.retain(|_, bk| bk.0 != scope_id);
        self.starved.remove(&scope_id);
        if self.active.as_ref().is_some_and(|bk| bk.0 == scope_id) {
            self.active = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1024 * 1024;

    fn res(scope: u64, src: &str) -> AudioResourceKey {
        AudioResourceKey {
            scope_id: scope,
            source_id: src.to_string(),
            content_hash: 7,
        }
    }

    fn play_key(scope: u64, block: &str, src: &str, seq: u64) -> AudioPlaybackKey {
        AudioPlaybackKey {
            scope_id: scope,
            block_id: block.to_string(),
            source_id: src.to_string(),
            content_hash: 7,
            play_seq: seq,
        }
    }

    fn request(
        state: &mut WasmAudioState,
        key: &AudioResourceKey,
        bytes: usize,
    ) -> (u32, Vec<u32>) {
        match state.probe(key, bytes) {
            ProbeStep::Request { resource_id, evict } => (resource_id, evict),
            other => panic!("{key:?} must go to the client, got {other:?}"),
        }
    }

    fn ready_sized(
        state: &mut WasmAudioState,
        key: &AudioResourceKey,
        bytes: usize,
        secs: f64,
    ) -> u32 {
        let (id, _) = request(state, key, bytes);
        assert_eq!(
            state.deliver_probe(id, Ok((secs, &[0.5, 1.0]))),
            Some(key.scope_id)
        );
        id
    }

    fn ready(state: &mut WasmAudioState, key: &AudioResourceKey, secs: f64) -> u32 {
        ready_sized(state, key, 1024, secs)
    }

    fn play(state: &mut WasmAudioState, key: &AudioPlaybackKey, bytes: usize) -> PlayPlan {
        state
            .begin_play(key, bytes, 0.0, 1.0)
            .expect("a newer play_seq starts")
    }

    fn ready_meta(duration_secs: f64) -> AudioProbeResult {
        AudioProbeResult::Ready(AudioMetadata {
            duration_secs,
            waveform: Arc::from(&[0.5f32, 1.0][..]),
        })
    }

    #[test]
    fn probes_go_to_the_client_once_and_answers_after_invalidate_change_nothing() {
        let mut state = WasmAudioState::default();
        let a = res(1, "a");
        let (id, evict) = request(&mut state, &a, 1024);
        assert!(evict.is_empty());
        assert_eq!(
            state.probe(&a, 1024),
            ProbeStep::Known(AudioProbeResult::Pending)
        );

        let cases: [(Result<(f64, &[f32]), String>, Option<&str>); 4] = [
            (Ok((f64::INFINITY, &[0.5])), Some(LOAD_FAILED)),
            (Ok((0.0, &[0.5])), Some(LOAD_FAILED)),
            (Err("decode refused".to_string()), Some("decode refused")),
            (Ok((12.5, &[0.25, 1.0])), None),
        ];
        for (n, (answer, failure)) in cases.into_iter().enumerate() {
            let key = res(1, &format!("case{n}"));
            let (case_id, _) = request(&mut state, &key, 16);
            assert_eq!(state.deliver_probe(case_id, answer), Some(1));
            match (state.probe(&key, 16), failure) {
                (ProbeStep::Known(AudioProbeResult::Failed(msg)), Some(want)) => {
                    assert_eq!(msg, want)
                }
                (ProbeStep::Known(AudioProbeResult::Ready(meta)), None) => {
                    assert_eq!(meta.duration_secs, 12.5);
                    assert_eq!(&*meta.waveform, &[0.25, 1.0]);
                }
                (other, _) => panic!("case {n}: unexpected {other:?}"),
            }
        }
        // Empty and oversized blobs fail before they reach the client.
        for (src, bytes) in [("empty", 0), ("huge", MAX_AUDIO_RESOURCE_BYTES + 1)] {
            assert_eq!(
                state.probe(&res(1, src), bytes),
                ProbeStep::Known(AudioProbeResult::Failed(LOAD_FAILED.into())),
                "{src}"
            );
        }

        assert_eq!(state.invalidate(&a), Some(id));
        assert_eq!(
            state.deliver_probe(id, Ok((3.0, &[1.0]))),
            None,
            "a closed resource takes no answer"
        );
        let (again, _) = request(&mut state, &a, 1024);
        assert_ne!(again, id, "resource IDs are never reused");
        assert_eq!(
            state.fail_probe(again, "bridge refused"),
            AudioProbeResult::Failed("bridge refused".into())
        );
        assert_eq!(
            state.deliver_probe(again, Ok((3.0, &[1.0]))),
            None,
            "only a waiting probe takes an answer"
        );
    }

    #[test]
    fn one_playback_plays_across_scopes_and_old_play_seq_reports_are_refused() {
        let mut state = WasmAudioState::default();
        let res_a = ready(&mut state, &res(1, "a"), 10.0);
        ready(&mut state, &res(2, "b"), 20.0);
        let a1 = play_key(1, "blk-a", "a", 1);
        let plan_a = state.begin_play(&a1, 1024, 2.0, 1.5).unwrap();
        assert_eq!(
            (
                plan_a.resource_id,
                plan_a.evict.as_slice(),
                plan_a.preempted
            ),
            (Some(res_a), &[][..], None)
        );
        assert_eq!(state.snapshot(&a1).0.duration_secs, 10.0);
        assert_eq!(state.note_position(plan_a.play_id, 4.0), Some(4.0));

        let b1 = play_key(2, "blk-b", "b", 1);
        let plan_b = play(&mut state, &b1, 1024);
        assert_eq!(
            plan_b.preempted,
            Some((1, plan_a.play_id)),
            "scope 2 pauses scope 1"
        );
        let (snap_a, live_a) = state.snapshot(&a1);
        assert_eq!(
            (snap_a.state, snap_a.position_secs, live_a),
            (AudioPlayState::Paused, 4.0, None)
        );
        assert_eq!(state.snapshot(&b1).1, Some(plan_b.play_id));
        // The client reports the exact position where it paused the element of scope 1.
        assert_eq!(
            state.deliver_playback(plan_a.play_id, PlaybackReport::Paused(4.25)),
            Some(1)
        );
        assert_eq!(state.snapshot(&a1).0.position_secs, 4.25);

        // A restart of block A gets a new play_seq. Reports and commands for the old one fail.
        let a2 = play_key(1, "blk-a", "a", 2);
        let plan_a2 = state.begin_play(&a2, 1024, 4.25, 1.5).unwrap();
        assert_ne!(plan_a2.play_id, plan_a.play_id);
        assert_eq!(
            state.deliver_playback(plan_a.play_id, PlaybackReport::Ended(10.0, 10.0)),
            None
        );
        assert_eq!(state.pause(&a1), None);
        assert_eq!(
            state.begin_play(&a1, 1024, 0.0, 1.0),
            None,
            "an older play_seq never takes over"
        );
        assert_eq!(state.rejected_stale, 3);
        assert_eq!(state.snapshot(&a1).0, AudioPlaybackSnapshot::default());
        assert_eq!(state.snapshot(&a2).0.state, AudioPlayState::Playing);

        // An explicit pause returns the playback for the client and keeps its ID for the position.
        assert_eq!(state.pause(&a2), Some(plan_a2.play_id));
        assert_eq!(state.note_position(plan_a2.play_id, 6.5), Some(6.5));
        assert_eq!(state.snapshot(&a2).0.state, AudioPlayState::Paused);
        assert_eq!(
            state.stop(&a2),
            Some(plan_a2.play_id),
            "a stop always reaches the client"
        );
    }

    #[test]
    fn seek_rate_end_failure_and_duration_reports_update_the_snapshot() {
        let mut state = WasmAudioState::default();
        ready(&mut state, &res(1, "a"), 10.0);
        let k = play_key(1, "blk", "a", 1);
        assert_eq!(
            state.seek(&k, 25.0),
            None,
            "a block that never played keeps a paused entry"
        );
        let (snap, live) = state.snapshot(&k);
        assert_eq!(
            (snap.state, snap.position_secs, live),
            (AudioPlayState::Paused, 10.0, None)
        );
        assert_eq!(state.set_rate(&k, 2.0), None);

        let k2 = play_key(1, "blk", "a", 2);
        let plan = state.begin_play(&k2, 1024, 3.0, 2.0).unwrap();
        assert_eq!(state.seek(&k2, 6.0), Some(plan.play_id));
        assert_eq!(state.set_rate(&k2, 0.75), Some(plan.play_id));
        assert_eq!(
            state.deliver_playback(plan.play_id, PlaybackReport::Duration(12.0)),
            Some(1)
        );
        assert_eq!(state.note_position(plan.play_id, f64::NAN), None);
        let snap = state.snapshot(&k2).0;
        assert_eq!(
            (snap.position_secs, snap.rate, snap.duration_secs),
            (6.0, 0.75, 12.0)
        );

        // The end takes the element duration, else the end position, else the probe duration.
        for (seq, pos, dur, want) in [
            (3, 11.9, 12.5, 12.5),
            (4, 13.0, f64::NAN, 13.0),
            (5, f64::NAN, f64::NAN, 10.0),
        ] {
            let key = play_key(1, "blk", "a", seq);
            let plan = play(&mut state, &key, 1024);
            assert_eq!(
                state.deliver_playback(plan.play_id, PlaybackReport::Ended(pos, dur)),
                Some(1)
            );
            let snap = state.snapshot(&key).0;
            assert_eq!(
                (snap.state, snap.position_secs, snap.duration_secs),
                (AudioPlayState::Paused, want, want),
                "seq {seq}"
            );
            assert_eq!(
                state.seek(&key, 1.0),
                None,
                "an ended playback is no longer playing"
            );
        }

        let k3 = play_key(1, "blk", "a", 6);
        let plan = play(&mut state, &k3, 1024);
        assert_eq!(
            state.deliver_playback(plan.play_id, PlaybackReport::Failed("no codec".into())),
            Some(1)
        );
        let snap = state.snapshot(&k3).0;
        assert_eq!(
            (snap.state, snap.error.as_deref()),
            (AudioPlayState::Failed, Some("no codec"))
        );
        assert_eq!(
            PlaybackReport::parse("bogus", 0.0, 0.0, String::new()),
            None
        );

        // A playback that starts before its probe answers takes the duration of the answer.
        let (id, _) = request(&mut state, &res(1, "late"), 1024);
        let late = play_key(1, "blk-late", "late", 1);
        play(&mut state, &late, 1024);
        assert_eq!(state.snapshot(&late).0.duration_secs, 0.0);
        state.deliver_probe(id, Ok((8.0, &[1.0])));
        assert_eq!(state.snapshot(&late).0.duration_secs, 8.0);
    }

    #[test]
    fn blob_urls_keep_their_budget_and_metadata_outlives_them() {
        // Count: the least recently used idle URL closes, never the playing one.
        let mut state = WasmAudioState::default();
        let first = ready(&mut state, &res(1, "r0"), 5.0);
        let playing = play_key(1, "blk", "r0", 1);
        play(&mut state, &playing, 1024);
        let mut ids = vec![first];
        for n in 1..MAX_AUDIO_RESOURCES {
            ids.push(ready(&mut state, &res(1, &format!("r{n}")), 5.0));
        }
        let (_, evict) = request(&mut state, &res(1, "over"), 1024);
        assert_eq!(evict, vec![ids[1]]);
        assert_eq!(state.open.len(), MAX_AUDIO_RESOURCES);
        assert_eq!(
            state.probe(&res(1, "r1"), 1024),
            ProbeStep::Known(ready_meta(5.0)),
            "metadata stays cached"
        );

        // Two 130 MiB blobs on one page: each closes the other's URL once and never decodes again.
        let mut state = WasmAudioState::default();
        let (a, b) = (res(1, "a"), res(1, "b"));
        let id_a = ready_sized(&mut state, &a, 130 * MIB, 5.0);
        let (_, evict) = request(&mut state, &b, 130 * MIB);
        assert_eq!(evict, vec![id_a]);
        for _ in 0..3 {
            assert_eq!(
                state.probe(&a, 130 * MIB),
                ProbeStep::Known(ready_meta(5.0))
            );
            assert_eq!(
                state.probe(&b, 130 * MIB),
                ProbeStep::Known(AudioProbeResult::Pending)
            );
        }

        // 200 MiB plays: a 100 MiB probe waits without passing 256 MiB, then wakes on the stop.
        let mut state = WasmAudioState::default();
        ready_sized(&mut state, &res(1, "big"), 200 * MIB, 5.0);
        let big = play_key(1, "blk", "big", 1);
        play(&mut state, &big, 200 * MIB);
        assert_eq!(
            state.probe(&res(2, "more"), 100 * MIB),
            ProbeStep::Known(AudioProbeResult::Pending)
        );
        assert_eq!(state.open.len(), 1, "nothing opens past the budget");
        assert!(state.stop(&big).is_some());
        assert_eq!(state.take_starved(), vec![2]);
        let (_, evict) = request(&mut state, &res(2, "more"), 100 * MIB);
        assert_eq!(evict.len(), 1, "the stopped URL is idle now");

        // A playback that cannot fit beside a probe on its way fails without a client call.
        let k = play_key(3, "blk", "small", 1);
        let plan = state.begin_play(&k, 200 * MIB, 0.0, 1.0).unwrap();
        assert_eq!(plan.resource_id, None);
        let snap = state.snapshot(&k).0;
        assert_eq!(
            (snap.state, snap.error.as_deref()),
            (AudioPlayState::Failed, Some(PLAY_FAILED))
        );
        let zero = play_key(3, "blk-zero", "zero", 1);
        assert_eq!(
            state.begin_play(&zero, 0, 0.0, 1.0).unwrap().resource_id,
            None
        );
    }

    #[test]
    fn invalidate_and_release_scope_drop_only_their_own_state() {
        let mut state = WasmAudioState::default();
        ready(&mut state, &res(1, "a"), 5.0);
        ready(&mut state, &res(2, "b"), 5.0);
        let a = play_key(1, "blk", "a", 1);
        let b = play_key(2, "blk", "b", 1);
        let plan_a = play(&mut state, &a, 1024);
        state.seek(&b, 1.0);

        assert!(state.invalidate(&res(1, "a")).is_some());
        assert_eq!(
            state.snapshot(&a).0.state,
            AudioPlayState::Paused,
            "closing a resource pauses its playback"
        );
        assert_eq!(
            state.deliver_playback(plan_a.play_id, PlaybackReport::Paused(3.0)),
            None,
            "its reports are refused"
        );
        assert_eq!(state.invalidate(&res(1, "a")), None);

        state.release_scope(1);
        assert_eq!(state.snapshot(&a).0, AudioPlaybackSnapshot::default());
        assert_eq!(
            state.snapshot(&b).0.position_secs,
            1.0,
            "scope 2 keeps its state"
        );
        assert_eq!(
            state.probe(&res(2, "b"), 1024),
            ProbeStep::Known(ready_meta(5.0))
        );
    }
}
