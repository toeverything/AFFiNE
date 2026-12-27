//! `AudioPlaybackHost` of the Web hosts. The browser audio client that a host installs as
//! `globalThis.__affineAudioHost` (`hosts/web/src/audio-client.js`) plays and decodes. The
//! state (`wasm_state/audio.rs`) assigns its IDs and refuses stale reports.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use wasm_bindgen::prelude::*;

use crate::{
    block_flow::{
        AudioPlaybackHost, AudioPlaybackKey, AudioPlaybackSnapshot, AudioProbeResult,
        AudioResourceKey, notify_audio_wakeup, register_audio_playback_host,
    },
    wasm_state::audio::{LOAD_FAILED, PLAY_FAILED, PlaybackReport, ProbeStep, WasmAudioState},
};

const BRIDGE_GLOBAL: &str = "__affineAudioHost";

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["globalThis", "__affineAudioHost"], js_name = probe, catch)]
    fn js_probe(
        scope_id: f64,
        resource_id: u32,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__affineAudioHost"], js_name = play, catch)]
    fn js_play(
        scope_id: f64,
        play_id: u32,
        resource_id: u32,
        mime_type: &str,
        bytes: &[u8],
        start_secs: f64,
        rate: f32,
    ) -> Result<(), JsValue>;

    /// Pauses `play_id` and returns its position, `NaN` unless it plays.
    #[wasm_bindgen(js_namespace = ["globalThis", "__affineAudioHost"], js_name = pause, catch)]
    fn js_pause(play_id: u32) -> Result<f64, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__affineAudioHost"], js_name = stop, catch)]
    fn js_stop(play_id: u32) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__affineAudioHost"], js_name = seek, catch)]
    fn js_seek(play_id: u32, position_secs: f64) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__affineAudioHost"], js_name = setRate, catch)]
    fn js_set_rate(play_id: u32, rate: f32) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__affineAudioHost"], js_name = position, catch)]
    fn js_position(play_id: u32) -> Result<f64, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__affineAudioHost"], js_name = invalidate, catch)]
    fn js_invalidate(resource_id: u32) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__affineAudioHost"], js_name = releaseScope, catch)]
    fn js_release_scope(scope_id: f64) -> Result<(), JsValue>;
}

fn audio_state() -> MutexGuard<'static, WasmAudioState> {
    static STATE: OnceLock<Mutex<WasmAudioState>> = OnceLock::new();
    STATE
        .get_or_init(|| Mutex::new(WasmAudioState::default()))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

/// Closes resources in the client. Runs without the state lock, like every bridge call.
fn close_resources(ids: &[u32]) {
    for &id in ids {
        let _ = js_invalidate(id);
    }
}

fn wake(scope_id: Option<u64>) {
    if let Some(scope_id) = scope_id {
        notify_audio_wakeup(Some(scope_id));
    }
}

/// Wakes the scopes whose probes waited for room.
fn wake_starved() {
    let scopes = audio_state().take_starved();
    for scope_id in scopes {
        notify_audio_wakeup(Some(scope_id));
    }
}

/// Pauses `play_id` in the client and records the position where it stopped.
fn pause_in_client(play_id: u32) {
    if let Ok(position_secs) = js_pause(play_id) {
        let _ = audio_state().note_position(play_id, position_secs);
    }
}

struct WasmAudioPlaybackHost;

impl AudioPlaybackHost for WasmAudioPlaybackHost {
    fn probe_audio(
        &self,
        key: &AudioResourceKey,
        mime_type: &str,
        bytes: &Arc<Vec<u8>>,
    ) -> AudioProbeResult {
        let step = audio_state().probe(key, bytes.len());
        let (resource_id, evict) = match step {
            ProbeStep::Known(result) => return result,
            ProbeStep::Request { resource_id, evict } => (resource_id, evict),
        };
        close_resources(&evict);
        if js_probe(key.scope_id as f64, resource_id, mime_type, bytes).is_err() {
            return audio_state().fail_probe(resource_id, LOAD_FAILED);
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
        let plan = audio_state().begin_play(key, bytes.len(), position_secs, rate);
        let Some(plan) = plan else {
            return;
        };
        close_resources(&plan.evict);
        let Some(resource_id) = plan.resource_id else {
            // Nothing opens, so the client keeps the old element until it is told to pause it.
            if let Some((scope_id, play_id)) = plan.preempted {
                pause_in_client(play_id);
                wake(Some(scope_id));
            }
            wake(Some(key.scope_id));
            return;
        };
        wake(plan.preempted.map(|(scope_id, _)| scope_id));
        let sent = js_play(
            key.scope_id as f64,
            plan.play_id,
            resource_id,
            mime_type,
            bytes,
            position_secs,
            rate,
        );
        if sent.is_err() {
            let report = PlaybackReport::Failed(PLAY_FAILED.to_string());
            let scope_id = audio_state().deliver_playback(plan.play_id, report);
            wake(scope_id);
        }
    }

    fn pause(&self, key: &AudioPlaybackKey) {
        let play_id = audio_state().pause(key);
        if let Some(play_id) = play_id {
            pause_in_client(play_id);
            wake_starved();
        }
    }

    fn stop(&self, key: &AudioPlaybackKey) {
        let play_id = audio_state().stop(key);
        if let Some(play_id) = play_id {
            let _ = js_stop(play_id);
            wake_starved();
        }
    }

    fn seek(&self, key: &AudioPlaybackKey, position_secs: f64) {
        let play_id = audio_state().seek(key, position_secs);
        if let Some(play_id) = play_id {
            let _ = js_seek(play_id, position_secs);
        }
    }

    fn set_rate(&self, key: &AudioPlaybackKey, rate: f32) {
        let play_id = audio_state().set_rate(key, rate);
        if let Some(play_id) = play_id {
            let _ = js_set_rate(play_id, rate);
        }
    }

    fn playback_snapshot(&self, key: &AudioPlaybackKey) -> AudioPlaybackSnapshot {
        let (mut snap, live) = audio_state().snapshot(key);
        if let Some(play_id) = live
            && let Ok(position_secs) = js_position(play_id)
        {
            let noted = audio_state().note_position(play_id, position_secs);
            snap.position_secs = noted.unwrap_or(snap.position_secs);
        }
        snap
    }

    fn invalidate(&self, key: &AudioResourceKey) {
        let resource_id = audio_state().invalidate(key);
        if let Some(resource_id) = resource_id {
            let _ = js_invalidate(resource_id);
        }
        wake_starved();
    }

    fn release_scope(&self, scope_id: u64) {
        audio_state().release_scope(scope_id);
        let _ = js_release_scope(scope_id as f64);
        wake_starved();
    }
}

/// Registers the Web `AudioPlaybackHost` once when the host page installed the audio client.
/// Without the client, audio attachments stay normal file cards.
pub(crate) fn install_audio_playback_host() {
    if !js_sys::Reflect::get(&js_sys::global(), &BRIDGE_GLOBAL.into())
        .is_ok_and(|bridge| bridge.is_object())
    {
        return;
    }
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| register_audio_playback_host(Some(Arc::new(WasmAudioPlaybackHost))));
}

/// Callback of the audio client with the duration and normalized waveform of `resource_id`.
#[wasm_bindgen]
pub fn deliver_audio_probe(resource_id: u32, duration_secs: f64, waveform: &[f32]) {
    let scope_id = audio_state().deliver_probe(resource_id, Ok((duration_secs, waveform)));
    wake(scope_id);
    wake_starved();
}

/// Callback of the audio client when it can neither decode nor load `resource_id`.
#[wasm_bindgen]
pub fn deliver_audio_probe_error(resource_id: u32, message: String) {
    let scope_id = audio_state().deliver_probe(resource_id, Err(message));
    wake(scope_id);
    wake_starved();
}

/// Callback of the audio client with a state change of the playback `play_id`: `playing`,
/// `paused` (at `position_secs`), `ended` (at `position_secs` of `duration_secs`), `failed`
/// (with `message`), or `duration`.
#[wasm_bindgen]
pub fn deliver_audio_playback_state(
    play_id: u32,
    state: &str,
    position_secs: f64,
    duration_secs: f64,
    message: String,
) {
    let Some(report) = PlaybackReport::parse(state, position_secs, duration_secs, message) else {
        return;
    };
    let scope_id = audio_state().deliver_playback(play_id, report);
    wake(scope_id);
    wake_starved();
}
