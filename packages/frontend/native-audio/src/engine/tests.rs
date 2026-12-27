use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, ThreadId},
    time::Duration,
};

use blocksuite_editor::block_flow::{
    AudioMetadata, AudioPlayState, AudioPlaybackHost, AudioPlaybackKey, AudioProbeResult,
    AudioResourceKey, fast_blob_content_hash, subscribe_audio_wakeup,
};
use parking_lot::{Condvar, Mutex};

use super::{MAX_AUDIO_PROBES, NativeAudioHost, probe_cache::AudioContentDigest};
use crate::{
    PcmSink, PcmSinkFactory, RenderedFrameCounter, SinkEvent, SinkFormat,
    test_fixtures::{LIBOPUS_FIXTURES, synth_wav_i16},
    tests::FakeSinkFactory,
};

fn key(scope_id: u64, play_seq: u64) -> AudioPlaybackKey {
    AudioPlaybackKey {
        scope_id,
        block_id: format!("blk-{scope_id}"),
        source_id: "src-lifecycle".to_string(),
        content_hash: 0x5EED,
        play_seq,
    }
}

fn sine_wav() -> Arc<Vec<u8>> {
    Arc::new(synth_wav_i16(48_000, 2, 48_000, |frame, _| {
        (frame as f32 * 0.05).sin() * 0.3
    }))
}

#[test]
fn invalidate_shared_audio_refuses_old_seek_and_play_sequences() {
    let wav = sine_wav();
    for (reload_seq, sibling_seq) in [(1, 2), (2, 1)] {
        let host = NativeAudioHost::new(FakeSinkFactory::new(true));
        let reload = key(9_404, reload_seq);
        let sibling = AudioPlaybackKey {
            block_id: "sibling".into(),
            play_seq: sibling_seq,
            ..reload.clone()
        };
        let resource = AudioResourceKey {
            scope_id: reload.scope_id,
            source_id: reload.source_id.clone(),
            content_hash: reload.content_hash,
        };
        let (first, last) = if reload_seq < sibling_seq {
            (&reload, &sibling)
        } else {
            (&sibling, &reload)
        };
        for playback in [first, last] {
            host.play(playback, "audio/wav", &wav, 0.0, 1.0);
            host.pause(playback);
            assert_eq!(
                host.playback_snapshot(playback).state,
                AudioPlayState::Paused
            );
        }
        host.stop(&reload);
        host.invalidate(&resource);
        assert_eq!(host.playback_snapshot(&sibling).state, AudioPlayState::Idle);

        host.seek(&sibling, 0.25);
        host.play(&sibling, "audio/wav", &wav, 0.25, 1.0);
        assert_eq!(host.rejected_stale_calls(), 2);
        assert_eq!(host.playback_snapshot(&sibling).state, AudioPlayState::Idle);

        let renewed = AudioPlaybackKey {
            play_seq: 3,
            ..sibling.clone()
        };
        host.seek(&renewed, 0.75);
        host.seek(&sibling, 0.5);
        host.play(last, "audio/wav", &wav, 0.0, 1.0);
        assert_eq!(host.rejected_stale_calls(), 4);
        let snapshot = host.playback_snapshot(&renewed);
        assert_eq!(snapshot.state, AudioPlayState::Paused);
        assert_eq!(snapshot.position_secs, 0.75);
        host.release_scope(reload.scope_id);
        host.wait_idle();
    }
}

#[test]
fn same_arc_reuses_settled_probe_and_duration_after_scope_release() {
    let host = NativeAudioHost::new(FakeSinkFactory::new(true));
    let playback = key(9_402, 1);
    let first = AudioResourceKey {
        scope_id: 9_401,
        source_id: playback.source_id.clone(),
        content_hash: playback.content_hash,
    };
    let reopened = AudioResourceKey {
        scope_id: playback.scope_id,
        ..first.clone()
    };
    let wav = sine_wav();
    assert_eq!(
        host.probe_audio(&first, "audio/wav", &wav),
        AudioProbeResult::Pending
    );
    host.wait_idle();
    let settled = host.probe_audio(&first, "audio/wav", &wav);
    let AudioProbeResult::Ready(meta) = &settled else {
        panic!("expected a settled probe, got {settled:?}");
    };
    host.release_scope(first.scope_id);
    assert_eq!(host.scope_probe_cache_len(), 0);

    assert_eq!(host.probe_audio(&reopened, "audio/wav", &wav), settled);
    assert_eq!(host.active_probe_threads(), 0);
    assert_eq!(host.probe_decode_count(), 1);
    assert_eq!(host.probe_cache_len(), 1);

    host.seek(&playback, 2.0);
    let snapshot = host.playback_snapshot(&playback);
    assert_eq!(snapshot.duration_secs, meta.duration_secs);
    assert_eq!(snapshot.position_secs, meta.duration_secs);
}

#[test]
fn new_arc_reuses_the_digest_without_redecoding() {
    let host = NativeAudioHost::new(FakeSinkFactory::new(true));
    let first = AudioResourceKey {
        scope_id: 9_411,
        source_id: "reloaded".to_string(),
        content_hash: 1,
    };
    let reopened = AudioResourceKey {
        scope_id: 9_412,
        ..first.clone()
    };
    let original = sine_wav();
    let _ = host.probe_audio(&first, "audio/wav", &original);
    host.wait_idle();
    let expected = host.probe_audio(&first, "audio/wav", &original);
    assert!(matches!(expected, AudioProbeResult::Ready(_)));
    host.release_scope(first.scope_id);
    let original_weak = Arc::downgrade(&original);
    let reopened_bytes = Arc::new((*original).clone());
    drop(original);
    assert!(original_weak.upgrade().is_none());

    assert_eq!(
        host.probe_audio(&reopened, "audio/wav", &reopened_bytes),
        AudioProbeResult::Pending
    );
    host.wait_idle();
    assert_eq!(
        host.probe_audio(&reopened, "audio/wav", &reopened_bytes),
        expected
    );
    assert_eq!(host.probe_decode_count(), 1);
    assert_eq!(host.probe_cache_len(), 1);
}

#[test]
fn invalidate_after_scope_release_reprobes_a_shared_result() {
    let host = NativeAudioHost::new(FakeSinkFactory::new(true));
    let first = AudioResourceKey {
        scope_id: 9_415,
        source_id: "reload-source".to_string(),
        content_hash: 1,
    };
    let reopened = AudioResourceKey {
        scope_id: 9_416,
        ..first.clone()
    };
    let wav = sine_wav();
    assert_eq!(
        host.probe_audio(&first, "audio/wav", &wav),
        AudioProbeResult::Pending
    );
    host.wait_idle();
    assert!(matches!(
        host.probe_audio(&first, "audio/wav", &wav),
        AudioProbeResult::Ready(_)
    ));
    host.release_scope(first.scope_id);
    assert_eq!(host.scope_probe_cache_len(), 0);
    assert_eq!(host.probe_cache_len(), 1);
    assert_eq!(host.probe_decode_count(), 1);

    host.invalidate(&reopened);
    assert_eq!(host.probe_cache_len(), 0);
    assert!(host.state.lock().digest_hints.is_empty());
    assert_eq!(
        host.probe_audio(&reopened, "audio/wav", &wav),
        AudioProbeResult::Pending
    );
    host.wait_idle();
    assert!(matches!(
        host.probe_audio(&reopened, "audio/wav", &wav),
        AudioProbeResult::Ready(_)
    ));
    assert_eq!(host.probe_decode_count(), 2);
}

#[test]
fn failed_probes_decode_again_after_reopen_and_eviction() {
    let host = NativeAudioHost::new(FakeSinkFactory::new(true));
    let original = AudioResourceKey {
        scope_id: 9_417,
        source_id: "corrupt-source".to_string(),
        content_hash: 1,
    };
    let alias = AudioResourceKey {
        source_id: "corrupt-alias".to_string(),
        ..original.clone()
    };
    let replacement = AudioResourceKey {
        content_hash: 2,
        ..original.clone()
    };
    let reopened = AudioResourceKey {
        scope_id: 9_418,
        ..original.clone()
    };
    let corrupt = Arc::new(b"not a wave file".to_vec());
    let decode_failure = |key: &AudioResourceKey| {
        let before = host.probe_decode_count();
        assert_eq!(
            host.probe_audio(key, "audio/wav", &corrupt),
            AudioProbeResult::Pending
        );
        host.wait_idle();
        assert!(matches!(
            host.probe_audio(key, "audio/wav", &corrupt),
            AudioProbeResult::Failed(_)
        ));
        assert_eq!(host.probe_decode_count(), before + 1);
    };

    for key in [&original, &alias, &replacement] {
        decode_failure(key);
    }
    host.release_scope(original.scope_id);
    decode_failure(&reopened);

    for index in 0..MAX_AUDIO_PROBES as u64 {
        decode_failure(&AudioResourceKey {
            source_id: "evict-corrupt".to_string(),
            content_hash: index,
            ..reopened.clone()
        });
    }
    assert_eq!(host.scope_probe_cache_len(), MAX_AUDIO_PROBES);
    assert!(
        host.state
            .lock()
            .cached_probe(&reopened, "audio/wav", &corrupt)
            .is_none()
    );
    host.invalidate(&reopened);
    decode_failure(&reopened);
    host.invalidate(&reopened);
    decode_failure(&reopened);
    assert_eq!(host.probe_cache_len(), 0);
    assert!(host.state.lock().digest_hints.is_empty());
}

#[test]
fn sampled_hash_collision_keeps_waveforms_separate() {
    let host = NativeAudioHost::new(FakeSinkFactory::new(true));
    const RATE: usize = 48_000;
    let tone_at = |start: usize| {
        Arc::new(synth_wav_i16(RATE as u32, 1, 8 * RATE, |frame, _| {
            if (start..start + RATE / 5).contains(&frame) {
                (std::f32::consts::TAU * 440.0 * frame as f32 / RATE as f32).sin() * 0.5
            } else {
                0.0
            }
        }))
    };
    let early = tone_at(RATE);
    let late = tone_at(5 * RATE);
    assert_eq!(early.len(), late.len());
    let hash = fast_blob_content_hash(&early);
    assert_eq!(hash, fast_blob_content_hash(&late));
    let mut key = AudioResourceKey {
        scope_id: 9_421,
        source_id: "same-source".to_string(),
        content_hash: hash,
    };

    for (bytes, expected_half) in [(early, 0), (late, 1)] {
        assert_eq!(
            host.probe_audio(&key, "audio/wav", &bytes),
            AudioProbeResult::Pending
        );
        host.wait_idle();
        let AudioProbeResult::Ready(meta) = host.probe_audio(&key, "audio/wav", &bytes) else {
            panic!("expected a waveform");
        };
        let first_sound = meta
            .waveform
            .iter()
            .position(|&peak| peak > 0.1)
            .expect("tone");
        assert_eq!(first_sound / (meta.waveform.len() / 2), expected_half);
        host.release_scope(key.scope_id);
        key.scope_id += 1;
    }
    assert_eq!(host.probe_decode_count(), 2);
    assert_eq!(host.probe_cache_len(), 2);
}

#[test]
fn probe_results_are_isolated_by_mime_type() {
    let host = NativeAudioHost::new(FakeSinkFactory::new(true));
    let key = AudioResourceKey {
        scope_id: 9_431,
        source_id: "mime-source".to_string(),
        content_hash: 1,
    };
    let bytes = Arc::new(LIBOPUS_FIXTURES[0].bytes());
    let mp4 = AudioProbeResult::Ready(AudioMetadata {
        duration_secs: 123.0,
        waveform: Arc::from([0.25]),
    });
    let mp4_digest = AudioContentDigest::compute("audio/mp4", &bytes);
    // The decoder can identify Ogg by its header. Seed an MP4 result with different metadata.
    {
        let mut inner = host.state.lock();
        inner.remember_shared_probe(&key, mp4_digest.clone(), &bytes, mp4.clone());
        inner.remember_scope_probe(&key, "audio/mp4", Some(mp4_digest), mp4.clone());
    }
    assert_eq!(host.probe_audio(&key, "audio/mp4", &bytes), mp4);
    assert_eq!(
        host.probe_audio(&key, "audio/ogg", &bytes),
        AudioProbeResult::Pending
    );
    host.wait_idle();
    let ogg = host.probe_audio(&key, "audio/ogg", &bytes);
    assert!(matches!(ogg, AudioProbeResult::Ready(_)));
    assert_ne!(ogg, mp4);
    assert_eq!(host.probe_decode_count(), 1);
    assert_eq!(host.probe_cache_len(), 2);
}

#[test]
fn transient_probe_failure_stays_in_its_scope() {
    let host = NativeAudioHost::new(FakeSinkFactory::new(true));
    let first = AudioResourceKey {
        scope_id: 9_441,
        source_id: "temporary-failure".to_string(),
        content_hash: 1,
    };
    let reopened = AudioResourceKey {
        scope_id: 9_442,
        ..first.clone()
    };
    let wav = sine_wav();
    let failure = AudioProbeResult::Failed(super::ERR_PLAYBACK_UNAVAILABLE.to_string());
    host.state
        .lock()
        .remember_scope_probe(&first, "audio/wav", None, failure.clone());
    assert_eq!(host.probe_audio(&first, "audio/wav", &wav), failure);
    assert_eq!(host.probe_cache_len(), 0);
    host.release_scope(first.scope_id);

    assert_eq!(
        host.probe_audio(&reopened, "audio/wav", &wav),
        AudioProbeResult::Pending
    );
    host.wait_idle();
    assert!(matches!(
        host.probe_audio(&reopened, "audio/wav", &wav),
        AudioProbeResult::Ready(_)
    ));
    assert_eq!(host.probe_decode_count(), 1);
}

#[test]
fn probe_hits_refresh_scope_and_shared_lru() {
    let host = NativeAudioHost::new(FakeSinkFactory::new(true));
    let resource = |scope_id, content_hash| AudioResourceKey {
        scope_id,
        source_id: "lru-source".to_string(),
        content_hash,
    };
    let media: Vec<_> = (0..=MAX_AUDIO_PROBES)
        .map(|i| Arc::new(synth_wav_i16(8_000, 1, 16, |_, _| i as f32 / 512.0)))
        .collect();
    let scope = 9_501;
    for (index, bytes) in media[..MAX_AUDIO_PROBES].iter().enumerate() {
        let _ = host.probe_audio(&resource(scope, index as u64), "audio/wav", bytes);
        host.wait_idle();
    }
    assert!(matches!(
        host.probe_audio(&resource(scope, 0), "audio/wav", &media[0]),
        AudioProbeResult::Ready(_)
    ));
    let _ = host.probe_audio(
        &resource(scope, MAX_AUDIO_PROBES as u64),
        "audio/wav",
        &media[MAX_AUDIO_PROBES],
    );
    host.wait_idle();
    assert_eq!(host.probe_cache_len(), MAX_AUDIO_PROBES);
    assert_eq!(host.scope_probe_cache_len(), MAX_AUDIO_PROBES);

    // A new buffer can hit the scope cache for the same resource key.
    assert!(matches!(
        host.probe_audio(
            &resource(scope, 0),
            "audio/wav",
            &Arc::new((*media[0]).clone())
        ),
        AudioProbeResult::Ready(_)
    ));
    // A new scope can use the live buffer for the same resource.
    assert!(matches!(
        host.probe_audio(&resource(9_502, 0), "audio/wav", &media[0]),
        AudioProbeResult::Ready(_)
    ));
    assert_eq!(host.active_probe_threads(), 0);
    assert_eq!(
        host.probe_audio(&resource(scope, 1), "audio/wav", &media[1]),
        AudioProbeResult::Pending
    );
    host.wait_idle();
    assert_eq!(host.probe_decode_count(), MAX_AUDIO_PROBES + 2);
    assert_eq!(host.state.lock().digest_hints.len(), MAX_AUDIO_PROBES);
}

#[derive(Default)]
struct ActivityLog {
    events: Mutex<Vec<(bool, ThreadId)>>,
    changed: Condvar,
}

impl ActivityLog {
    fn wait_for(&self, expected: &[bool]) -> Vec<ThreadId> {
        let mut events = self.events.lock();
        for _ in 0..200 {
            if events.iter().map(|(a, _)| *a).eq(expected.iter().copied()) {
                break;
            }
            self.changed
                .wait_for(&mut events, Duration::from_millis(25));
        }
        let seen: Vec<bool> = events.iter().map(|(a, _)| *a).collect();
        assert_eq!(seen, expected);
        events.iter().map(|(_, t)| *t).collect()
    }
}

#[test]
fn lifecycle_pause_and_active_listener_run_on_the_playback_worker() {
    let wav = sine_wav();
    let factory = FakeSinkFactory::new(false);
    let host = NativeAudioHost::new(factory.clone());
    let log = Arc::new(ActivityLog::default());
    let recorder = Arc::clone(&log);
    host.set_active_listener(Some(Arc::new(move |active| {
        recorder
            .events
            .lock()
            .push((active, thread::current().id()));
        recorder.changed.notify_all();
    })));
    let wakeups = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakeups);
    let _sub = subscribe_audio_wakeup(
        9_102,
        Arc::new(move || {
            counter.fetch_add(1, Ordering::AcqRel);
        }),
    );
    assert!(
        !host.pause_active_for_lifecycle(),
        "an idle engine pauses nothing"
    );

    let (first, second) = (key(9_101, 1), key(9_102, 1));
    host.play(&first, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.created_count == 1);
    // A block that takes over the device keeps the session active.
    host.play(&second, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.created_count == 2);
    log.wait_for(&[true]);

    let before = wakeups.load(Ordering::Acquire);
    assert!(host.pause_active_for_lifecycle());
    assert_eq!(wakeups.load(Ordering::Acquire), before + 1);
    host.wait_idle();
    assert_eq!(
        host.playback_snapshot(&second).state,
        AudioPlayState::Paused
    );
    // The normal worker exit reports `false` once, as often as it reported `true`.
    let threads = log.wait_for(&[true, false]);
    let ui_thread = thread::current().id();
    assert!(
        threads.iter().all(|t| *t != ui_thread),
        "the listener runs only on the playback worker"
    );
    assert!(!host.pause_active_for_lifecycle());

    host.play(&key(9_102, 2), "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.created_count == 3);
    log.wait_for(&[true, false, true]);
    host.set_active_listener(None);
    host.pause_active_for_lifecycle();
    host.wait_idle();
    log.wait_for(&[true, false, true]);
}

#[test]
fn panicking_listener_keeps_the_playback_queued_in_its_callback() {
    let wav = sine_wav();
    let factory = FakeSinkFactory::new(false);
    let host = NativeAudioHost::new(factory.clone());
    let (first, second) = (key(9_201, 1), key(9_202, 1));
    let weak = Arc::downgrade(&host);
    let (queued, queued_wav, queued_key) = (
        Arc::new(AtomicBool::new(false)),
        Arc::clone(&wav),
        second.clone(),
    );
    let queued_flag = Arc::clone(&queued);
    host.set_active_listener(Some(Arc::new(move |active| {
        if !active && !queued_flag.swap(true, Ordering::AcqRel) {
            if let Some(host) = weak.upgrade() {
                host.play(&queued_key, "audio/wav", &queued_wav, 0.0, 1.0);
            }
            panic!("listener panic after it queued a playback");
        }
    })));

    host.play(&first, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.created_count == 1);
    assert!(host.pause_active_for_lifecycle());
    factory.wait_until(|st| st.created_count == 2);
    assert!(queued.load(Ordering::Acquire));
    assert_eq!(host.active_playback_threads(), 1);
    assert_eq!(
        host.playback_snapshot(&second).state,
        AudioPlayState::Playing
    );
    host.set_active_listener(None);
    host.pause_active_for_lifecycle();
    host.wait_idle();
}

/// Holds each sink in `stop_and_release` until the test opens the gate.
#[derive(Default)]
struct ReleaseGate {
    /// Created sinks, whether a release waits, and whether the gate is open.
    state: Mutex<(usize, bool, bool)>,
    changed: Condvar,
}

impl ReleaseGate {
    fn wait(&self, mut pred: impl FnMut(&(usize, bool, bool)) -> bool) {
        let mut st = self.state.lock();
        for _ in 0..200 {
            if pred(&st) {
                return;
            }
            self.changed.wait_for(&mut st, Duration::from_millis(25));
        }
        assert!(pred(&st), "timed out waiting for the release gate");
    }

    fn set(&self, update: impl FnOnce(&mut (usize, bool, bool))) {
        update(&mut self.state.lock());
        self.changed.notify_all();
    }
}

struct GatedSink {
    format: SinkFormat,
    gate: Arc<ReleaseGate>,
}

impl PcmSink for GatedSink {
    fn format(&self) -> SinkFormat {
        self.format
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
    fn stop_and_release(&mut self) {
        self.gate.set(|st| st.1 = true);
        self.gate.wait(|st| st.2);
    }
}

struct GatedSinkFactory(Arc<ReleaseGate>);

impl PcmSinkFactory for GatedSinkFactory {
    fn create_sink(
        &self,
        format: SinkFormat,
        _initial_rate: f32,
        _rendered_frames: Arc<RenderedFrameCounter>,
        _on_event: Arc<dyn Fn(SinkEvent) + Send + Sync>,
        _on_wake_producer: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn PcmSink>, String> {
        self.0.set(|st| st.0 += 1);
        Ok(Box::new(GatedSink {
            format,
            gate: Arc::clone(&self.0),
        }))
    }
}

#[test]
fn playback_queued_during_a_lifecycle_release_reactivates_the_session() {
    let wav = sine_wav();
    let gate = Arc::new(ReleaseGate::default());
    let host = NativeAudioHost::new(Arc::new(GatedSinkFactory(Arc::clone(&gate))));
    let log = Arc::new(ActivityLog::default());
    let recorder = Arc::clone(&log);
    host.set_active_listener(Some(Arc::new(move |active| {
        recorder
            .events
            .lock()
            .push((active, thread::current().id()));
        recorder.changed.notify_all();
    })));
    let (first, second) = (key(9_301, 1), key(9_302, 1));

    host.play(&first, "audio/wav", &wav, 0.0, 1.0);
    gate.wait(|st| st.0 == 1);
    log.wait_for(&[true]);
    // The worker still releases the first sink when the next playback arrives.
    assert!(host.pause_active_for_lifecycle());
    gate.wait(|st| st.1);
    host.play(&second, "audio/wav", &wav, 0.0, 1.0);
    gate.set(|st| st.2 = true);

    gate.wait(|st| st.0 == 2);
    log.wait_for(&[true, false, true]);
    assert_eq!(
        host.playback_snapshot(&second).state,
        AudioPlayState::Playing
    );
    host.stop(&second);
    host.wait_idle();
    log.wait_for(&[true, false, true, false]);
}
