use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};

use playground::block_flow::{
    AudioMetadata, AudioPlayState, AudioPlaybackHost, AudioPlaybackKey, AudioPlaybackSnapshot,
    AudioProbeResult, AudioResourceKey, notify_audio_wakeup, register_audio_playback_host,
};

use crate::audio_cache::{Cache, Probe, admissible};
pub(crate) const WAVEFORM_LIMIT: usize = 1000;
const UNSUPPORTED: &str = "Unsupported or corrupted audio";
const UNAVAILABLE: &str = "Audio playback unavailable";
const PLAY_FAILED: &str = "Failed to play audio";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AudioToken {
    pub scope: u64,
    pub resource: u64,
    pub play: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i64)]
pub(crate) enum CommandKind {
    Probe = 1,
    Play,
    Pause,
    Stop,
    Seek,
    SetRate,
    Invalidate,
    ReleaseScope,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AudioHostCommand {
    pub kind: CommandKind,
    pub token: AudioToken,
    pub position_secs: f64,
    pub rate: f32,
}

impl AudioHostCommand {
    fn new(kind: CommandKind, token: AudioToken) -> Self {
        Self {
            kind,
            token,
            position_secs: 0.0,
            rate: 1.0,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PlaybackEvent {
    Playing,
    Paused,
    Ended,
    Failed,
    Unavailable,
    Progress,
}

struct Playback {
    key: AudioPlaybackKey,
    token: AudioToken,
    snapshot: AudioPlaybackSnapshot,
    needs_pause_position: bool,
}

#[derive(Default)]
struct Scope {
    latest_seq: u64,
    blocks: HashMap<String, Playback>,
}

#[derive(Default)]
struct State {
    cache: Cache,
    scopes: HashMap<u64, Scope>,
    active: Option<AudioToken>,
    commands: VecDeque<AudioHostCommand>,
    retry_scopes: BTreeSet<u64>,
}

#[derive(Default)]
pub(crate) struct AndroidAudioPlaybackHost {
    state: Mutex<State>,
}

pub(crate) fn install() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| register_audio_playback_host(Some(global().clone())));
}

pub(crate) fn global() -> &'static Arc<AndroidAudioPlaybackHost> {
    static HOST: OnceLock<Arc<AndroidAudioPlaybackHost>> = OnceLock::new();
    HOST.get_or_init(Arc::default)
}

fn resource_key(key: &AudioPlaybackKey) -> AudioResourceKey {
    AudioResourceKey {
        scope_id: key.scope_id,
        source_id: key.source_id.clone(),
        content_hash: key.content_hash,
    }
}

fn position(seconds: f64, duration: f64) -> f64 {
    if !seconds.is_finite() {
        return 0.0;
    }
    let end = if duration > 0.0 { duration } else { f64::MAX };
    seconds.clamp(0.0, end)
}

fn playback_rate(rate: f32) -> f32 {
    if rate.is_finite() {
        rate.clamp(0.5, 3.0)
    } else {
        1.0
    }
}

impl State {
    fn playback_mut(&mut self, key: &AudioPlaybackKey) -> Option<&mut Playback> {
        self.scopes
            .get_mut(&key.scope_id)?
            .blocks
            .get_mut(&key.block_id)
            .filter(|play| play.key == *key)
    }

    fn token_mut(&mut self, token: AudioToken) -> Option<&mut Playback> {
        self.scopes
            .get_mut(&token.scope)?
            .blocks
            .values_mut()
            .find(|play| play.token == token)
    }

    fn add_playback(
        &mut self,
        key: &AudioPlaybackKey,
        resource: u64,
        snapshot: AudioPlaybackSnapshot,
    ) {
        let scope = self.scopes.entry(key.scope_id).or_default();
        scope.latest_seq = key.play_seq;
        scope.blocks.insert(
            key.block_id.clone(),
            Playback {
                key: key.clone(),
                token: AudioToken {
                    scope: key.scope_id,
                    resource,
                    play: key.play_seq,
                },
                snapshot,
                needs_pause_position: false,
            },
        );
    }

    fn is_new_playback(&self, key: &AudioPlaybackKey) -> bool {
        let latest = self
            .scopes
            .get(&key.scope_id)
            .map_or(0, |scope| scope.latest_seq);
        key.play_seq > latest
    }

    fn pause(&mut self, token: AudioToken, sampled: Option<f64>, await_position: bool) -> bool {
        let Some(play) = self.token_mut(token) else {
            return false;
        };
        if play.snapshot.state != AudioPlayState::Playing {
            return false;
        }
        if let Some(seconds) = sampled {
            play.snapshot.position_secs = position(seconds, play.snapshot.duration_secs);
        }
        play.snapshot.state = AudioPlayState::Paused;
        play.needs_pause_position = await_position;
        self.active = None;
        self.commands.retain(|cmd| cmd.token != token);
        true
    }

    fn enqueue(&mut self, command: AudioHostCommand) {
        if matches!(command.kind, CommandKind::Seek | CommandKind::SetRate)
            && self
                .commands
                .back()
                .is_some_and(|cmd| cmd.kind == command.kind && cmd.token == command.token)
        {
            self.commands.pop_back();
        }
        self.commands.push_back(command);
    }

    fn invalidate_token(&mut self, resource: u64, scope: u64) {
        self.commands.retain(|cmd| cmd.token.resource != resource);
        let token = AudioToken {
            scope,
            resource,
            play: 0,
        };
        self.enqueue(AudioHostCommand::new(CommandKind::Invalidate, token));
    }

    fn command_index(&self, probes_allowed: bool) -> Option<usize> {
        self.commands
            .iter()
            .position(|cmd| cmd.kind != CommandKind::Probe)
            .or_else(|| (probes_allowed && !self.commands.is_empty()).then_some(0))
    }
}

impl AndroidAudioPlaybackHost {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake(&self, scope: u64, retry: bool) {
        let mut scopes = if retry {
            std::mem::take(&mut self.lock().retry_scopes)
        } else {
            BTreeSet::new()
        };
        scopes.remove(&scope);
        notify_audio_wakeup(Some(scope));
        for scope in scopes {
            notify_audio_wakeup(Some(scope));
        }
    }

    pub(crate) fn has_commands(&self, probes_allowed: bool) -> bool {
        self.lock().command_index(probes_allowed).is_some()
    }

    pub(crate) fn next_command(&self, probes_allowed: bool) -> Option<AudioHostCommand> {
        let mut state = self.lock();
        let index = state.command_index(probes_allowed)?;
        state.commands.remove(index)
    }

    pub(crate) fn resource_bytes(&self, token: AudioToken) -> Option<Arc<Vec<u8>>> {
        let state = self.lock();
        let item = if token.play == 0 {
            let probe = state.cache.probes.iter().find(|probe| {
                probe.key.scope_id == token.scope
                    && probe.id == token.resource
                    && probe.result == AudioProbeResult::Pending
            })?;
            state
                .cache
                .resources
                .iter()
                .find(|item| item.key == probe.key)
        } else if state.active == Some(token) {
            state
                .cache
                .resources
                .iter()
                .find(|item| item.id == token.resource)
        } else {
            None
        };
        item.map(|item| Arc::clone(&item.bytes))
    }

    pub(crate) fn deliver_probe(&self, token: AudioToken, result: Option<AudioMetadata>) -> bool {
        let mut state = self.lock();
        let Some(probe) = state.cache.probes.iter_mut().find(|probe| {
            token.play == 0
                && probe.key.scope_id == token.scope
                && probe.id == token.resource
                && probe.result == AudioProbeResult::Pending
        }) else {
            return false;
        };
        probe.result = result.map_or_else(
            || AudioProbeResult::Failed(UNSUPPORTED.into()),
            AudioProbeResult::Ready,
        );
        drop(state);
        self.wake(token.scope, true);
        true
    }

    pub(crate) fn deliver_playback(
        &self,
        token: AudioToken,
        event: PlaybackEvent,
        position_secs: f64,
        duration_secs: f64,
        rate: f32,
    ) -> bool {
        let mut state = self.lock();
        let active = state.active == Some(token);
        let Some(play) = state.token_mut(token) else {
            return false;
        };
        let pause_ack = matches!(event, PlaybackEvent::Paused) && play.needs_pause_position;
        if !(active || pause_ack) {
            return false;
        }
        let snap = &mut play.snapshot;
        if matches!(event, PlaybackEvent::Progress) {
            snap.position_secs = position(position_secs, snap.duration_secs);
            return false;
        }
        play.needs_pause_position = false;
        if snap.duration_secs <= 0.0 && duration_secs.is_finite() && duration_secs > 0.0 {
            snap.duration_secs = duration_secs;
        }
        snap.position_secs = position(position_secs, snap.duration_secs);
        snap.rate = playback_rate(rate);
        let error = match event {
            PlaybackEvent::Playing | PlaybackEvent::Progress => {
                snap.state = AudioPlayState::Playing;
                None
            }
            PlaybackEvent::Paused => {
                snap.state = AudioPlayState::Paused;
                None
            }
            PlaybackEvent::Ended => {
                snap.state = AudioPlayState::Stopped;
                snap.position_secs = snap.duration_secs;
                None
            }
            PlaybackEvent::Failed => {
                snap.state = AudioPlayState::Failed;
                Some(PLAY_FAILED)
            }
            PlaybackEvent::Unavailable => {
                snap.state = AudioPlayState::Failed;
                Some(UNAVAILABLE)
            }
        };
        snap.error = error.map(Arc::from);
        let ended = active && snap.state != AudioPlayState::Playing;
        if ended {
            state.active = None;
            state.commands.retain(|cmd| cmd.token != token);
        }
        drop(state);
        self.wake(token.scope, ended);
        true
    }

    pub(crate) fn pause_active_for_lifecycle(&self, sampled: Option<(AudioToken, f64)>) -> bool {
        let mut state = self.lock();
        let Some(token) = state.active else {
            return false;
        };
        let exact = sampled
            .filter(|(current, _)| *current == token)
            .map(|(_, secs)| secs);
        if !state.pause(token, exact, false) {
            return false;
        }
        drop(state);
        self.wake(token.scope, true);
        true
    }
}

impl AudioPlaybackHost for AndroidAudioPlaybackHost {
    fn probe_audio(
        &self,
        key: &AudioResourceKey,
        _mime_type: &str,
        bytes: &Arc<Vec<u8>>,
    ) -> AudioProbeResult {
        let mut state = self.lock();
        if let Some(probe) = state.cache.probes.iter().find(|probe| probe.key == *key) {
            return probe.result.clone();
        }
        if !admissible(bytes) {
            return AudioProbeResult::Failed(UNAVAILABLE.into());
        }
        if !state.cache.make_probe_room() {
            state.retry_scopes.insert(key.scope_id);
            return AudioProbeResult::Pending;
        }
        let active_resource = state.active.map(|token| token.resource);
        if state.cache.admit(key, bytes, active_resource).is_none() {
            state.retry_scopes.insert(key.scope_id);
            return AudioProbeResult::Pending;
        }
        let resource = state.cache.new_id();
        state.cache.probes.push_back(Probe {
            key: key.clone(),
            id: resource,
            result: AudioProbeResult::Pending,
        });
        state.enqueue(AudioHostCommand::new(
            CommandKind::Probe,
            AudioToken {
                scope: key.scope_id,
                resource,
                play: 0,
            },
        ));
        AudioProbeResult::Pending
    }

    fn play(
        &self,
        key: &AudioPlaybackKey,
        _mime_type: &str,
        bytes: &Arc<Vec<u8>>,
        position_secs: f64,
        rate: f32,
    ) {
        let mut state = self.lock();
        if !state.is_new_playback(key) {
            return;
        }
        let resource_key = resource_key(key);
        let duration_secs = state.cache.duration(&resource_key);
        let rate = playback_rate(rate);
        let position_secs = position(position_secs, duration_secs);
        let mut snap = AudioPlaybackSnapshot {
            state: AudioPlayState::Playing,
            position_secs,
            duration_secs,
            rate,
            error: None,
        };
        let Some((resource, displaced)) = state.cache.admit_playback(&resource_key, bytes) else {
            let occupied = state
                .scopes
                .get(&key.scope_id)
                .and_then(|scope| scope.blocks.get(&key.block_id))
                .is_some_and(|play| state.active == Some(play.token));
            if !occupied {
                snap.state = AudioPlayState::Failed;
                snap.error = Some(UNAVAILABLE.into());
                state.add_playback(key, 0, snap);
            }
            return;
        };
        for probe in displaced {
            state.invalidate_token(probe.id, probe.key.scope_id);
            state.retry_scopes.insert(probe.key.scope_id);
        }
        let previous = state.active;
        if let Some(token) = previous
            && state.pause(token, None, true)
        {
            state.enqueue(AudioHostCommand::new(CommandKind::Pause, token));
        }
        let token = AudioToken {
            scope: key.scope_id,
            resource,
            play: key.play_seq,
        };
        state.active = Some(token);
        state.enqueue(AudioHostCommand {
            kind: CommandKind::Play,
            token,
            position_secs,
            rate,
        });
        state.add_playback(key, resource, snap);
        drop(state);
        if let Some(token) = previous {
            self.wake(token.scope, true);
        }
    }

    fn pause(&self, key: &AudioPlaybackKey) {
        let mut state = self.lock();
        let Some(token) = state.playback_mut(key).map(|play| play.token) else {
            return;
        };
        if state.pause(token, None, true) {
            state.enqueue(AudioHostCommand::new(CommandKind::Pause, token));
            drop(state);
            self.wake(token.scope, true);
        }
    }

    fn stop(&self, key: &AudioPlaybackKey) {
        let mut state = self.lock();
        let Some(token) = state.playback_mut(key).map(|play| play.token) else {
            return;
        };
        if let Some(scope) = state.scopes.get_mut(&token.scope) {
            scope.blocks.remove(&key.block_id);
        }
        if state.active == Some(token) {
            state.active = None;
        }
        state.commands.retain(|cmd| cmd.token != token);
        state.enqueue(AudioHostCommand::new(CommandKind::Stop, token));
        drop(state);
        self.wake(token.scope, true);
    }

    fn seek(&self, key: &AudioPlaybackKey, position_secs: f64) {
        let mut state = self.lock();
        if state.is_new_playback(key) {
            let duration_secs = state.cache.duration(&resource_key(key));
            state.add_playback(
                key,
                0,
                AudioPlaybackSnapshot {
                    state: AudioPlayState::Paused,
                    duration_secs,
                    ..Default::default()
                },
            );
        }
        let Some(play) = state.playback_mut(key) else {
            return;
        };
        let position_secs = position(position_secs, play.snapshot.duration_secs);
        play.snapshot.position_secs = position_secs;
        play.needs_pause_position = false;
        let token = play.token;
        if state.active == Some(token) {
            state.enqueue(AudioHostCommand {
                position_secs,
                ..AudioHostCommand::new(CommandKind::Seek, token)
            });
        }
    }

    fn set_rate(&self, key: &AudioPlaybackKey, rate: f32) {
        let mut state = self.lock();
        let Some(play) = state.playback_mut(key) else {
            return;
        };
        let rate = playback_rate(rate);
        play.snapshot.rate = rate;
        let token = play.token;
        if state.active == Some(token) {
            state.enqueue(AudioHostCommand {
                rate,
                ..AudioHostCommand::new(CommandKind::SetRate, token)
            });
        }
    }

    fn playback_snapshot(&self, key: &AudioPlaybackKey) -> AudioPlaybackSnapshot {
        self.lock()
            .playback_mut(key)
            .map(|play| play.snapshot.clone())
            .unwrap_or_default()
    }

    fn invalidate(&self, key: &AudioResourceKey) {
        let mut state = self.lock();
        for resource in state.cache.invalidate(key).into_iter().flatten() {
            state.invalidate_token(resource, key.scope_id);
            if state.active.is_some_and(|token| token.resource == resource) {
                state.active = None;
            }
        }
        if let Some(scope) = state.scopes.get_mut(&key.scope_id) {
            scope.blocks.retain(|_, play| {
                play.key.source_id != key.source_id || play.key.content_hash != key.content_hash
            });
        }
        drop(state);
        self.wake(key.scope_id, true);
    }

    fn release_scope(&self, scope_id: u64) {
        let mut state = self.lock();
        if state.active.is_some_and(|token| token.scope == scope_id) {
            state.active = None;
        }
        let had_resources = state.cache.release_scope(scope_id);
        let had_playback = state.scopes.remove(&scope_id).is_some();
        if had_resources || had_playback {
            state.commands.retain(|cmd| cmd.token.scope != scope_id);
            let token = AudioToken {
                scope: scope_id,
                resource: 0,
                play: 0,
            };
            state.enqueue(AudioHostCommand::new(CommandKind::ReleaseScope, token));
        }
        state.retry_scopes.remove(&scope_id);
        let retries = std::mem::take(&mut state.retry_scopes);
        drop(state);
        for scope in retries {
            notify_audio_wakeup(Some(scope));
        }
    }
}
