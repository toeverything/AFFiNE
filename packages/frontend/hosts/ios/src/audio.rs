#![allow(unsafe_code)]

//! Native playback of audio attachments and its C-ABI hooks for `AVAudioSession`.
//!
//! On iOS the host registers one `affine-native-audio` engine as the process
//! `AudioPlaybackHost`. The engine is the single source of the playback state: Swift only
//! activates the audio session when the engine reports activity and asks the engine to pause
//! on system lifecycle events.

use std::{
    ffi::c_void,
    sync::{Arc, OnceLock},
};

use affine_native_audio::{ActiveListener, NativeAudioHost};

static ENGINE: OnceLock<Arc<NativeAudioHost>> = OnceLock::new();

/// Registers the native engine as the process `AudioPlaybackHost` once and returns it.
///
/// Only iOS builds register it. Other builds of this crate (the tests) return `None`, so audio
/// attachments show file cards there.
pub(crate) fn install_playback_host() -> Option<&'static Arc<NativeAudioHost>> {
    #[cfg(target_os = "ios")]
    {
        let mut created = false;
        let engine = ENGINE.get_or_init(|| {
            created = true;
            affine_native_audio::apple_audio_host()
        });
        if created {
            let host: Arc<dyn affine_native_audio::AudioPlaybackHost> = engine.clone();
            affine_native_audio::register_audio_playback_host(Some(host));
        }
        Some(engine)
    }
    #[cfg(not(target_os = "ios"))]
    {
        ENGINE.get()
    }
}

/// Called with `true` when playback starts to hold the output device and with `false` after it
/// released the device. The playback worker thread calls it, never under the engine lock. Only a
/// new callback set while playback runs gets its first `true` on the thread that sets it.
pub type AffineAudioSessionCallback = Option<unsafe extern "C" fn(bool, *mut c_void)>;

fn session_listener(
    callback: AffineAudioSessionCallback,
    user_data: *mut c_void,
) -> Option<ActiveListener> {
    let callback = callback?;
    let raw = user_data as usize;
    Some(Arc::new(move |active| {
        // SAFETY: the caller of `affine_ios_host_audio_set_session_callback` keeps `user_data`
        // valid until it replaces the callback, and the engine calls no replaced listener.
        unsafe { callback(active, raw as *mut c_void) }
    }))
}

/// Sets the audio session callback. A `NULL` callback removes it. When playback runs already,
/// the new callback gets `true` at once.
///
/// # Safety
/// `user_data` must stay valid until a later call replaces the callback. After that call
/// returns, the engine never calls the earlier callback again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_audio_set_session_callback(
    callback: AffineAudioSessionCallback,
    user_data: *mut c_void,
) {
    if let Some(engine) = install_playback_host() {
        engine.set_active_listener(session_listener(callback, user_data));
    }
}

/// Pauses the playing audio attachment for an audio interruption, a lost output route, or a
/// move to the background. Returns `true` when a block paused. The paused block keeps its
/// position and draws again through its audio wakeup.
#[unsafe(no_mangle)]
pub extern "C" fn affine_ios_host_audio_pause_active() -> bool {
    ENGINE
        .get()
        .is_some_and(|engine| engine.pause_active_for_lifecycle())
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use affine_native_audio::{
        NativeAudioHost, PcmSink, PcmSinkFactory, RenderedFrameCounter, SinkEvent, SinkFormat,
    };
    use parking_lot::{Condvar, Mutex};
    use playground::block_flow::{AudioPlayState, AudioPlaybackHost, AudioPlaybackKey};

    use super::{affine_ios_host_audio_pause_active, session_listener};

    /// A sink whose queue is always full, so a playback thread runs until the engine stops it.
    struct HeldSink(SinkFormat);

    impl PcmSink for HeldSink {
        fn format(&self) -> SinkFormat {
            self.0
        }
        fn set_rate(&self, _rate: f32) {}
        fn write_interleaved(&mut self, _samples: &[f32]) -> Result<usize, String> {
            Ok(0)
        }
        fn rendered_source_frames(&self) -> u64 {
            0
        }
        fn flush_and_reset_frames(&mut self, _base_frame: u64) {}
        fn finish_input(&mut self) {}
        fn is_drained(&self) -> bool {
            false
        }
        fn stop_and_release(&mut self) {}
    }

    struct HeldSinkFactory;

    impl PcmSinkFactory for HeldSinkFactory {
        fn create_sink(
            &self,
            format: SinkFormat,
            _initial_rate: f32,
            _rendered_frames: Arc<RenderedFrameCounter>,
            _on_event: Arc<dyn Fn(SinkEvent) + Send + Sync>,
            _on_wake_producer: Arc<dyn Fn() + Send + Sync>,
        ) -> Result<Box<dyn PcmSink>, String> {
            Ok(Box::new(HeldSink(format)))
        }
    }

    /// One second of 16-bit mono silence at 8 kHz.
    fn silent_wav() -> Arc<Vec<u8>> {
        let data_len: u32 = 16_000;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        for field in [16u32, 0x0001_0001, 8_000, 16_000, 0x0010_0002] {
            wav.extend_from_slice(&field.to_le_bytes());
        }
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(44 + data_len as usize, 0);
        Arc::new(wav)
    }

    #[derive(Default)]
    struct SessionLog {
        events: Mutex<Vec<bool>>,
        changed: Condvar,
    }

    impl SessionLog {
        fn wait_for(&self, expected: &[bool]) {
            let mut events = self.events.lock();
            for _ in 0..200 {
                if events.as_slice() == expected {
                    return;
                }
                self.changed
                    .wait_for(&mut events, Duration::from_millis(25));
            }
            assert_eq!(events.as_slice(), expected);
        }
    }

    unsafe extern "C" fn record_session(active: bool, user_data: *mut std::ffi::c_void) {
        // SAFETY: the test keeps the `SessionLog` alive until it removes the listener.
        let log = unsafe { &*(user_data as *const SessionLog) };
        log.events.lock().push(active);
        log.changed.notify_all();
    }

    #[test]
    fn session_callback_follows_playback_and_lifecycle_pause() {
        // No iOS engine runs in tests, so the exported pause has nothing to pause.
        assert!(!affine_ios_host_audio_pause_active());
        assert!(session_listener(None, std::ptr::null_mut()).is_none());

        let engine = NativeAudioHost::new(Arc::new(HeldSinkFactory));
        let log = Arc::new(SessionLog::default());
        let user_data = Arc::as_ptr(&log) as *mut std::ffi::c_void;
        engine.set_active_listener(session_listener(Some(record_session), user_data));
        let wav = silent_wav();
        let mut expected = Vec::new();
        for round in 1..=2 {
            let key = AudioPlaybackKey {
                scope_id: 41_001,
                block_id: "audio".to_string(),
                source_id: "silence".to_string(),
                content_hash: 7,
                play_seq: round,
            };
            engine.play(&key, "audio/wav", &wav, 0.0, 1.0);
            assert_eq!(
                engine.playback_snapshot(&key).state,
                AudioPlayState::Playing
            );
            // The playback worker activates the session before it opens the sink.
            expected.push(true);
            log.wait_for(&expected);
            assert!(engine.pause_active_for_lifecycle(), "round {round} pauses");
            assert_eq!(engine.playback_snapshot(&key).state, AudioPlayState::Paused);
            expected.push(false);
            log.wait_for(&expected);
        }
        assert!(!engine.pause_active_for_lifecycle());
        engine.set_active_listener(None);
    }
}
