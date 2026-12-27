//! Deterministic concurrency, ownership, sequence-guard, and epoch-isolation tests for
//! [`NativeAudioHost`].

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use blocksuite_editor::block_flow::{
    AudioPlayState, AudioPlaybackHost, AudioPlaybackKey, AudioProbeResult, AudioResourceKey,
    subscribe_audio_wakeup,
};
use parking_lot::{Condvar, Mutex};

use crate::{
    MAX_AUDIO_PROBES, MAX_INFLIGHT_PROBES, NativeAudioHost, PcmSink, PcmSinkFactory,
    RenderedFrameCounter, SinkEvent, SinkFormat, test_fixtures::synth_wav_i16,
};

fn short_wav(secs: f64, sr: u32) -> Arc<Vec<u8>> {
    let frames = (secs * f64::from(sr)).round() as usize;
    Arc::new(synth_wav_i16(sr, 1, frames, |i, _| {
        (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.4
    }))
}

struct BarrierSinkState {
    live_sinks: usize,
    peak_live_sinks: usize,
    total_writes: usize,
    writes_after_mark: usize,
    mark_stop: bool,
    flush_bases: Vec<u64>,
    saved_epoch_atomics: Vec<Arc<AtomicU64>>,
    rendered_frames: Arc<RenderedFrameCounter>,
    wake_cb: Option<Arc<dyn Fn() + Send + Sync>>,
    written_frames: u64,
    input_finished: bool,
    block_first_write: bool,
    in_first_write: bool,
    allow_first_write_finish: bool,
    gate_is_drained: bool,
    in_is_drained: bool,
    allow_is_drained_finish: bool,
}

struct BarrierSinkFactory {
    state: Arc<Mutex<BarrierSinkState>>,
    cv: Arc<Condvar>,
}

impl BarrierSinkFactory {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(BarrierSinkState {
                live_sinks: 0,
                peak_live_sinks: 0,
                total_writes: 0,
                writes_after_mark: 0,
                mark_stop: false,
                flush_bases: Vec::new(),
                saved_epoch_atomics: Vec::new(),
                rendered_frames: RenderedFrameCounter::new(0),
                wake_cb: None,
                written_frames: 0,
                input_finished: false,
                block_first_write: false,
                in_first_write: false,
                allow_first_write_finish: false,
                gate_is_drained: false,
                in_is_drained: false,
                allow_is_drained_finish: false,
            })),
            cv: Arc::new(Condvar::new()),
        })
    }

    fn wait_until(&self, mut pred: impl FnMut(&BarrierSinkState) -> bool) {
        let mut st = self.state.lock();
        let mut spins = 0;
        while !pred(&st) && spins < 200 {
            self.cv.wait_for(&mut st, Duration::from_millis(25));
            spins += 1;
        }
        assert!(pred(&st), "timed out waiting for BarrierSinkState");
    }
}

struct BarrierSink {
    format: SinkFormat,
    state: Arc<Mutex<BarrierSinkState>>,
    cv: Arc<Condvar>,
    rendered_frames: Arc<RenderedFrameCounter>,
    released: bool,
}

impl PcmSink for BarrierSink {
    fn format(&self) -> SinkFormat {
        self.format
    }

    fn set_rate(&self, _rate: f32) {}

    fn write_interleaved(&mut self, samples: &[f32]) -> Result<usize, String> {
        let frames = samples.len() / usize::from(self.format.channels);
        if frames == 0 {
            return Ok(0);
        }
        let mut st = self.state.lock();
        st.total_writes += 1;
        if st.mark_stop {
            st.writes_after_mark += 1;
        }
        st.written_frames += frames as u64;
        if st.block_first_write && !st.allow_first_write_finish {
            st.in_first_write = true;
            self.cv.notify_all();
            let mut spins = 0;
            while !st.allow_first_write_finish && spins < 200 {
                self.cv.wait_for(&mut st, Duration::from_millis(25));
                spins += 1;
            }
        }
        self.cv.notify_all();
        Ok(frames)
    }

    fn rendered_source_frames(&self) -> u64 {
        self.rendered_frames.load()
    }

    fn flush_and_reset_frames(&mut self, base_frame: u64) {
        let mut st = self.state.lock();
        st.flush_bases.push(base_frame);
        st.written_frames = base_frame;
        st.input_finished = false;
        let next = self.rendered_frames.reset_to_new_epoch(base_frame);
        st.saved_epoch_atomics.push(next);
        self.cv.notify_all();
    }

    fn finish_input(&mut self) {
        let mut st = self.state.lock();
        st.input_finished = true;
        self.cv.notify_all();
    }

    fn is_drained(&self) -> bool {
        let mut st = self.state.lock();
        if !st.input_finished {
            return false;
        }
        if st.gate_is_drained && !st.allow_is_drained_finish {
            st.in_is_drained = true;
            self.cv.notify_all();
            let mut spins = 0;
            while !st.allow_is_drained_finish && spins < 200 {
                self.cv.wait_for(&mut st, Duration::from_millis(25));
                spins += 1;
            }
        }
        st.input_finished && st.allow_is_drained_finish
    }

    fn stop_and_release(&mut self) {
        if !self.released {
            self.released = true;
            let mut st = self.state.lock();
            st.live_sinks = st.live_sinks.saturating_sub(1);
            self.cv.notify_all();
        }
    }
}

impl Drop for BarrierSink {
    fn drop(&mut self) {
        self.stop_and_release();
    }
}

impl PcmSinkFactory for BarrierSinkFactory {
    fn create_sink(
        &self,
        format: SinkFormat,
        _initial_rate: f32,
        rendered_frames: Arc<RenderedFrameCounter>,
        _on_event: Arc<dyn Fn(SinkEvent) + Send + Sync>,
        on_wake_producer: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn PcmSink>, String> {
        let mut st = self.state.lock();
        st.live_sinks += 1;
        st.peak_live_sinks = st.peak_live_sinks.max(st.live_sinks);
        st.rendered_frames = Arc::clone(&rendered_frames);
        st.saved_epoch_atomics
            .push(rendered_frames.current_atomic());
        st.wake_cb = Some(on_wake_producer);
        st.written_frames = rendered_frames.load();
        st.input_finished = false;
        self.cv.notify_all();
        Ok(Box::new(BarrierSink {
            format,
            state: Arc::clone(&self.state),
            cv: Arc::clone(&self.cv),
            rendered_frames,
            released: false,
        }))
    }
}

#[test]
fn cross_window_invalidate_isolates_probes_and_queued_windows_decode_once() {
    let factory = BarrierSinkFactory::new();
    let host = NativeAudioHost::new(factory.clone());
    let wav = short_wav(0.25, 8_000);

    let res_a = AudioResourceKey {
        scope_id: 101,
        source_id: "shared-src".to_string(),
        content_hash: 42,
    };
    let res_b = AudioResourceKey {
        scope_id: 202,
        ..res_a.clone()
    };
    let res_c = AudioResourceKey {
        scope_id: 104,
        ..res_a.clone()
    };
    let copy = Arc::new((*wav).clone());
    // Hold the worker at a wakeup while the three windows queue probes.
    let blocker = AudioResourceKey {
        scope_id: 103,
        source_id: "probe-blocker".to_string(),
        content_hash: 42,
    };
    let (entered_tx, entered_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let resume_rx = Mutex::new(resume_rx);
    let _subscription = subscribe_audio_wakeup(
        blocker.scope_id,
        Arc::new(move || {
            let _ = entered_tx.send(());
            let _ = resume_rx.lock().recv();
        }),
    );
    assert_eq!(
        host.probe_audio(&blocker, "audio/wav", &short_wav(0.1, 8_000)),
        AudioProbeResult::Pending
    );
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("probe worker wakeup");
    let before = host.probe_decode_count();
    for (key, bytes) in [(&res_a, &wav), (&res_b, &wav), (&res_c, &copy)] {
        assert_eq!(
            host.probe_audio(key, "audio/wav", bytes),
            AudioProbeResult::Pending
        );
    }
    assert_eq!(host.inflight_probe_len(), 3);
    host.invalidate(&res_a);
    assert_eq!(host.inflight_probe_len(), 2);
    resume_tx.send(()).expect("resume probe worker");
    host.wait_idle();

    for (key, bytes) in [(&res_b, &wav), (&res_c, &copy), (&res_a, &copy)] {
        assert!(matches!(
            host.probe_audio(key, "audio/wav", bytes),
            AudioProbeResult::Ready(_)
        ));
    }
    assert_eq!(host.probe_decode_count(), before + 1);

    let block1 = AudioPlaybackKey {
        scope_id: 101,
        block_id: "blk-1".to_string(),
        source_id: "shared-src".to_string(),
        content_hash: 42,
        play_seq: 2,
    };
    let block2 = AudioPlaybackKey {
        scope_id: 101,
        block_id: "blk-2".to_string(),
        source_id: "shared-src".to_string(),
        content_hash: 42,
        play_seq: 1,
    };
    factory.state.lock().gate_is_drained = true;
    host.seek(&block2, 0.1);
    host.play(&block1, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.in_is_drained);
    assert_eq!(
        host.playback_snapshot(&block1).state,
        AudioPlayState::Playing
    );

    host.invalidate(&res_a);
    assert_eq!(host.probe_cache_len(), 1); // Only the blocker stays cached.
    assert_eq!(host.playback_snapshot(&block1).state, AudioPlayState::Idle);
    assert_eq!(host.playback_snapshot(&block2).state, AudioPlayState::Idle);
    {
        let mut st = factory.state.lock();
        st.allow_is_drained_finish = true;
        factory.cv.notify_all();
    }
    host.wait_idle();
    assert!(matches!(
        host.probe_audio(&res_b, "audio/wav", &wav),
        AudioProbeResult::Ready(_)
    ));
    assert_eq!(
        host.probe_audio(&res_a, "audio/wav", &copy),
        AudioProbeResult::Pending
    );
    host.wait_idle();
    assert_eq!(host.probe_decode_count(), before + 2);
}

#[test]
fn three_hundred_concurrent_probes_respect_inflight_cap_and_all_converge_to_ready() {
    let factory = BarrierSinkFactory::new();
    let host = NativeAudioHost::new(factory);
    let wavs: Vec<_> = (0..300)
        .map(|i| Arc::new(synth_wav_i16(8_000, 1, 400, |_, _| i as f32 / 400.0)))
        .collect();

    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_count_cb = Arc::clone(&wake_count);
    let _sub = subscribe_audio_wakeup(
        77,
        Arc::new(move || {
            wake_count_cb.fetch_add(1, Ordering::AcqRel);
        }),
    );

    let keys: Vec<AudioResourceKey> = (0..300u64)
        .map(|i| AudioResourceKey {
            scope_id: 77,
            source_id: format!("batch-{}", i / 2),
            content_hash: i % 2,
        })
        .collect();

    let mut ready = vec![false; keys.len()];
    for _round in 0..50 {
        for ((key, wav), ready) in keys.iter().zip(&wavs).zip(&mut ready) {
            if *ready {
                continue;
            }
            *ready = matches!(
                host.probe_audio(key, "audio/wav", wav),
                AudioProbeResult::Ready(_)
            );
            assert!(host.inflight_probe_len() <= MAX_INFLIGHT_PROBES);
            assert!(host.probe_cache_len() <= MAX_AUDIO_PROBES);
        }
        if ready.iter().all(|&r| r) {
            break;
        }
        host.wait_idle();
    }

    assert!(
        ready.iter().all(|&r| r),
        "all 300 probes must converge to Ready without eviction livelock (ready={}/{})",
        ready.iter().filter(|&&r| r).count(),
        keys.len()
    );
    host.wait_idle();
    assert_eq!(host.probe_cache_len(), MAX_AUDIO_PROBES);
    assert_eq!(host.scope_probe_cache_len(), MAX_AUDIO_PROBES);
    assert_eq!(host.inflight_probe_len(), 0);
    assert_eq!(host.active_probe_threads(), 0);
    assert!(wake_count.load(Ordering::Acquire) > 0);
}

#[test]
fn stale_play_seq_cannot_preempt_newer_play_or_replay_after_stop() {
    let factory = BarrierSinkFactory::new();
    factory.state.lock().block_first_write = true;
    let host = NativeAudioHost::new(factory.clone());
    let wav = short_wav(0.5, 8_000);

    let k2 = AudioPlaybackKey {
        scope_id: 55,
        block_id: "blk-a".to_string(),
        source_id: "src-a".to_string(),
        content_hash: 1,
        play_seq: 2,
    };
    let k1_same = AudioPlaybackKey {
        play_seq: 1,
        ..k2.clone()
    };
    let k1_other = AudioPlaybackKey {
        scope_id: 55,
        block_id: "blk-b".to_string(),
        source_id: "src-b".to_string(),
        content_hash: 2,
        play_seq: 1,
    };

    host.play(&k2, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.in_first_write);

    host.play(&k1_same, "audio/wav", &wav, 0.0, 1.0);
    host.play(&k1_other, "audio/wav", &wav, 0.0, 1.0);
    assert_eq!(host.playback_snapshot(&k2).state, AudioPlayState::Playing);
    assert_eq!(
        host.playback_snapshot(&k1_other).state,
        AudioPlayState::Idle
    );
    assert!(host.rejected_stale_calls() >= 2);

    host.stop(&k2);
    {
        let mut st = factory.state.lock();
        st.block_first_write = false;
        st.allow_first_write_finish = true;
        factory.cv.notify_all();
    }
    host.wait_idle();
    host.play(&k1_same, "audio/wav", &wav, 0.0, 1.0);
    assert_eq!(host.playback_snapshot(&k1_same).state, AudioPlayState::Idle);
    assert!(host.rejected_stale_calls() >= 3);
}

#[test]
fn serialized_playback_switch_keeps_single_live_sink_and_stop_halts_writes() {
    let factory = BarrierSinkFactory::new();
    factory.state.lock().block_first_write = true;
    let host = NativeAudioHost::new(factory.clone());
    let wav = short_wav(1.0, 8_000);

    let k1 = AudioPlaybackKey {
        scope_id: 66,
        block_id: "blk-1".to_string(),
        source_id: "s1".to_string(),
        content_hash: 1,
        play_seq: 1,
    };
    let k2 = AudioPlaybackKey {
        scope_id: 66,
        block_id: "blk-2".to_string(),
        source_id: "s2".to_string(),
        content_hash: 2,
        play_seq: 2,
    };

    host.play(&k1, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.in_first_write);
    assert_eq!(host.active_playback_threads(), 1);

    // Switch to k2 while k1 is still blocked inside its first sink write.
    host.play(&k2, "audio/wav", &wav, 0.0, 1.0);
    assert_eq!(host.active_playback_threads(), 1);
    {
        let mut st = factory.state.lock();
        st.block_first_write = false;
        st.allow_first_write_finish = true;
        factory.cv.notify_all();
    }
    factory.wait_until(|st| st.total_writes >= 2);
    assert_eq!(
        factory.state.lock().peak_live_sinks,
        1,
        "serialized worker must release old sink before creating new sink"
    );

    // Stop while blocked inside write: zero further writes may occur after unblock.
    host.stop(&k2);
    host.wait_idle();
    {
        let mut st = factory.state.lock();
        st.block_first_write = true;
        st.in_first_write = false;
        st.allow_first_write_finish = false;
        st.mark_stop = false;
        st.writes_after_mark = 0;
    }
    let k3 = AudioPlaybackKey { play_seq: 3, ..k2 };
    host.play(&k3, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.in_first_write);
    {
        let mut st = factory.state.lock();
        st.mark_stop = true;
    }
    host.stop(&k3);
    {
        let mut st = factory.state.lock();
        st.allow_first_write_finish = true;
        factory.cv.notify_all();
    }
    host.wait_idle();
    assert_eq!(
        factory.state.lock().writes_after_mark,
        0,
        "stop must prevent any further writes to PcmSink"
    );
}

#[test]
fn seek_isolates_late_old_epoch_callbacks_and_coalesces_rapid_seeks() {
    let factory = BarrierSinkFactory::new();
    factory.state.lock().block_first_write = true;
    let host = NativeAudioHost::new(factory.clone());
    let wav = short_wav(8.0, 8_000);

    let key = AudioPlaybackKey {
        scope_id: 88,
        block_id: "blk-seek".to_string(),
        source_id: "s-seek".to_string(),
        content_hash: 9,
        play_seq: 1,
    };

    host.play(&key, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.in_first_write);
    let old_epoch_atomic = factory.state.lock().saved_epoch_atomics[0].clone();

    // Seek to 4.0 s while locked in first write, then unlock, wait for flush, and simulate a
    // late pre-flush DataPlayedBack callback.
    host.seek(&key, 4.0);
    {
        let mut st = factory.state.lock();
        st.block_first_write = false;
        st.allow_first_write_finish = true;
        factory.cv.notify_all();
    }
    factory.wait_until(|st| !st.flush_bases.is_empty());
    old_epoch_atomic.fetch_add(2048, Ordering::AcqRel);

    host.pause(&key);
    let paused = host.playback_snapshot(&key);
    assert_eq!(paused.state, AudioPlayState::Paused);
    assert!(
        (paused.position_secs - 4.0).abs() < 1e-6,
        "late old-epoch callback polluted post-seek pause position: {}",
        paused.position_secs
    );
    host.wait_idle();

    // Rapid consecutive seeks (2.0 s then 6.0 s): UI must stay at 6.0 s and ignore stale 2.0 s.
    factory.state.lock().block_first_write = true;
    factory.state.lock().in_first_write = false;
    factory.state.lock().allow_first_write_finish = false;
    factory.state.lock().flush_bases.clear();

    let key2 = AudioPlaybackKey { play_seq: 2, ..key };
    host.play(&key2, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.in_first_write);
    host.seek(&key2, 2.0);
    host.seek(&key2, 6.0);
    assert!((host.playback_snapshot(&key2).position_secs - 6.0).abs() < 1e-6);
    {
        let mut st = factory.state.lock();
        st.block_first_write = false;
        st.allow_first_write_finish = true;
        factory.cv.notify_all();
    }
    factory.wait_until(|st| !st.flush_bases.is_empty());
    let snap = host.playback_snapshot(&key2);
    assert!(
        (snap.position_secs - 6.0).abs() < 0.02,
        "rapid seek coalescing expected 6.0 s, got {}",
        snap.position_secs
    );
    host.stop(&key2);
    host.wait_idle();
}

#[test]
fn seek_during_eof_drain_is_not_swallowed_by_stale_completion() {
    let factory = BarrierSinkFactory::new();
    factory.state.lock().gate_is_drained = true;
    let host = NativeAudioHost::new(factory.clone());
    let wav = short_wav(0.1, 8_000);

    let key = AudioPlaybackKey {
        scope_id: 99,
        block_id: "blk-eof".to_string(),
        source_id: "s-eof".to_string(),
        content_hash: 11,
        play_seq: 1,
    };

    host.play(&key, "audio/wav", &wav, 0.0, 1.0);
    // Wait until worker finished decoding to EOF and is right inside `is_drained()`.
    factory.wait_until(|st| st.in_is_drained);

    // Issue a seek while the worker is about to commit EOF.
    host.seek(&key, 0.025);
    assert_eq!(host.playback_snapshot(&key).state, AudioPlayState::Playing);
    {
        let mut st = factory.state.lock();
        st.gate_is_drained = false;
        st.allow_is_drained_finish = true;
        factory.cv.notify_all();
    }

    // The seek must execute (flush_bases recorded) rather than being swallowed by stale EOF.
    factory.wait_until(|st| !st.flush_bases.is_empty());
    assert_eq!(factory.state.lock().flush_bases[0], 200); // 0.025 s * 8000 Hz = 200 frames
    host.stop(&key);
    host.wait_idle();
}

#[test]
fn resume_play_preserves_start_position_during_initial_seek_pause_and_preemption() {
    let factory = BarrierSinkFactory::new();
    factory.state.lock().block_first_write = true;
    let host = NativeAudioHost::new(factory.clone());
    let wav = short_wav(8.0, 8_000);

    let res = AudioResourceKey {
        scope_id: 120,
        source_id: "resume-src".to_string(),
        content_hash: 55,
    };
    let _ = host.probe_audio(&res, "audio/wav", &wav);
    host.wait_idle();
    assert!(matches!(
        host.probe_audio(&res, "audio/wav", &wav),
        AudioProbeResult::Ready(_)
    ));

    // Hold the single playback worker inside a blocker session so the resumed session stays in
    // its pre-sample_rate startup/initial-seek window deterministically.
    let blocker = AudioPlaybackKey {
        scope_id: 121,
        block_id: "blk-blocker".to_string(),
        source_id: "blocker-src".to_string(),
        content_hash: 1,
        play_seq: 1,
    };
    host.play(&blocker, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.in_first_write);

    let k_resume = AudioPlaybackKey {
        scope_id: 120,
        block_id: "blk-resume".to_string(),
        source_id: "resume-src".to_string(),
        content_hash: 55,
        play_seq: 1,
    };
    host.play(&k_resume, "audio/wav", &wav, 4.0, 1.0);
    let playing = host.playback_snapshot(&k_resume);
    assert_eq!(playing.state, AudioPlayState::Playing);
    assert!((playing.position_secs - 4.0).abs() < 1e-6);

    // Pause before initial seek finishes must retain 4.0 s rather than resetting to 0.0 s.
    host.pause(&k_resume);
    let paused = host.playback_snapshot(&k_resume);
    assert_eq!(paused.state, AudioPlayState::Paused);
    assert!((paused.position_secs - 4.0).abs() < 1e-6);

    // Preemption before initial seek finishes must also retain 4.0 s.
    let k_resume2 = AudioPlaybackKey {
        play_seq: 2,
        ..k_resume.clone()
    };
    host.play(&k_resume2, "audio/wav", &wav, 4.0, 1.0);
    let k_preempt = AudioPlaybackKey {
        scope_id: 122,
        block_id: "blk-other".to_string(),
        source_id: "other-src".to_string(),
        content_hash: 2,
        play_seq: 1,
    };
    host.play(&k_preempt, "audio/wav", &wav, 0.0, 1.0);
    let preempted = host.playback_snapshot(&k_resume2);
    assert_eq!(preempted.state, AudioPlayState::Paused);
    assert!((preempted.position_secs - 4.0).abs() < 1e-6);

    // Unblock and verify that once initial seek completes and enters first write, pausing still
    // reports 4.0 s (sample_rate is published only after rendered_frames holds start_frame).
    {
        let mut st = factory.state.lock();
        st.block_first_write = false;
        st.allow_first_write_finish = true;
        factory.cv.notify_all();
    }
    host.stop(&k_preempt);
    host.wait_idle();

    {
        let mut st = factory.state.lock();
        st.block_first_write = true;
        st.in_first_write = false;
        st.allow_first_write_finish = false;
    }
    let k_resume3 = AudioPlaybackKey {
        play_seq: 3,
        ..k_resume
    };
    host.play(&k_resume3, "audio/wav", &wav, 4.0, 1.0);
    factory.wait_until(|st| st.in_first_write);
    host.pause(&k_resume3);
    let paused3 = host.playback_snapshot(&k_resume3);
    assert_eq!(paused3.state, AudioPlayState::Paused);
    assert!((paused3.position_secs - 4.0).abs() < 1e-6);
    {
        let mut st = factory.state.lock();
        st.allow_first_write_finish = true;
        factory.cv.notify_all();
    }
    host.wait_idle();
}

#[test]
fn same_play_seq_replay_after_stop_and_seek_watermark_are_enforced() {
    let factory = BarrierSinkFactory::new();
    let host = NativeAudioHost::new(factory.clone());
    let wav = short_wav(1.0, 8_000);

    // Cross-window replay: A.play(7) -> A.stop(7) -> B.play(1) -> A.play(7) must be rejected.
    let key_a7 = AudioPlaybackKey {
        scope_id: 201,
        block_id: "blk-a".to_string(),
        source_id: "src-a".to_string(),
        content_hash: 1,
        play_seq: 7,
    };
    let key_b1 = AudioPlaybackKey {
        scope_id: 202,
        block_id: "blk-b".to_string(),
        source_id: "src-b".to_string(),
        content_hash: 2,
        play_seq: 1,
    };

    host.play(&key_a7, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.total_writes > 0);
    host.stop(&key_a7);
    host.wait_idle();

    host.play(&key_b1, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.total_writes >= 2);
    let rejected_before = host.rejected_stale_calls();
    host.play(&key_a7, "audio/wav", &wav, 0.0, 1.0);
    assert_eq!(host.rejected_stale_calls(), rejected_before + 1);
    assert_eq!(
        host.playback_snapshot(&key_b1).state,
        AudioPlayState::Playing
    );
    assert_eq!(host.playback_snapshot(&key_a7).state, AudioPlayState::Idle);
    host.stop(&key_b1);
    host.wait_idle();

    // First seek raises scope watermark: seek(8) -> play(7) must be rejected, and stale seek(6)
    // into an empty slot in the same scope must also be rejected.
    let key_c8 = AudioPlaybackKey {
        scope_id: 203,
        block_id: "blk-c".to_string(),
        source_id: "src-c".to_string(),
        content_hash: 3,
        play_seq: 8,
    };
    let key_c7 = AudioPlaybackKey {
        play_seq: 7,
        ..key_c8.clone()
    };
    let key_d6 = AudioPlaybackKey {
        scope_id: 203,
        block_id: "blk-d".to_string(),
        source_id: "src-d".to_string(),
        content_hash: 4,
        play_seq: 6,
    };
    host.seek(&key_c8, 0.4);
    assert_eq!(
        host.playback_snapshot(&key_c8).state,
        AudioPlayState::Paused
    );
    let rej = host.rejected_stale_calls();
    host.play(&key_c7, "audio/wav", &wav, 0.0, 1.0);
    host.seek(&key_d6, 0.2);
    assert_eq!(host.rejected_stale_calls(), rej + 2);
    assert_eq!(host.playback_snapshot(&key_d6).state, AudioPlayState::Idle);

    // Pre-positioned seek(8) may start play(8) at most once. Replay after pause fails.
    host.play(&key_c8, "audio/wav", &wav, 0.4, 1.0);
    assert_eq!(
        host.playback_snapshot(&key_c8).state,
        AudioPlayState::Playing
    );
    host.pause(&key_c8);
    host.wait_idle();
    let rej2 = host.rejected_stale_calls();
    host.play(&key_c8, "audio/wav", &wav, 0.4, 1.0);
    assert_eq!(host.rejected_stale_calls(), rej2 + 1);
    assert_eq!(
        host.playback_snapshot(&key_c8).state,
        AudioPlayState::Paused
    );
}
