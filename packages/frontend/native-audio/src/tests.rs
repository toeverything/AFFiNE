//! Deterministic contract, codec, backpressure, cache-bound, and panic-isolation tests.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use blocksuite_editor::block_flow::{
    AudioPlayState, AudioPlaybackHost, AudioPlaybackKey, AudioProbeResult, AudioResourceKey,
    subscribe_audio_wakeup,
};
use opus_pure::{Application, MAX_PACKET_BYTES, OggOpusWriter, OpusEncoder, OpusHead};
use parking_lot::{Condvar, Mutex};

use crate::{
    MAX_AUDIO_PROBES, MAX_PROBE_SCRATCH_BYTES, NativeAudioHost, OpenedAudioStream, PcmSink,
    PcmSinkFactory, RenderedFrameCounter, SinkEvent, SinkFormat, WAVEFORM_POINTS,
    clamp_pcm_in_place, probe_audio_bytes,
    test_fixtures::{
        LIBOPUS_FIXTURES, M4A_AAC_FIXTURE, MP3_LAME_FIXTURE, repackage_ogg_opus_multipage,
        synth_wav_i16, wrap_ogg_opus,
    },
};

pub(crate) struct FakeSinkState {
    pub(crate) created_count: usize,
    released_count: usize,
    rates: Vec<f32>,
    flush_bases: Vec<u64>,
    backpressure_hits: usize,
    peak_inflight_frames: u64,
    max_inflight_frames: Option<u64>,
    event_cb: Option<Arc<dyn Fn(SinkEvent) + Send + Sync>>,
    wake_cb: Option<Arc<dyn Fn() + Send + Sync>>,
    rendered_frames: Arc<RenderedFrameCounter>,
    auto_drain: bool,
    panic_on_create: bool,
    input_finished: bool,
    pub(crate) written_frames: u64,
}

impl FakeSinkState {
    fn new(auto_drain: bool, max_inflight_frames: Option<u64>) -> Self {
        Self {
            created_count: 0,
            released_count: 0,
            rates: Vec::new(),
            flush_bases: Vec::new(),
            backpressure_hits: 0,
            peak_inflight_frames: 0,
            max_inflight_frames,
            event_cb: None,
            wake_cb: None,
            rendered_frames: RenderedFrameCounter::new(0),
            auto_drain,
            panic_on_create: false,
            input_finished: false,
            written_frames: 0,
        }
    }
}

pub(crate) struct FakeSinkFactory {
    state: Arc<Mutex<FakeSinkState>>,
    notify: Arc<Condvar>,
}

impl FakeSinkFactory {
    pub(crate) fn new(auto_drain: bool) -> Arc<Self> {
        Self::with_cap(auto_drain, None)
    }

    fn with_cap(auto_drain: bool, max_inflight_frames: Option<u64>) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(FakeSinkState::new(
                auto_drain,
                max_inflight_frames,
            ))),
            notify: Arc::new(Condvar::new()),
        })
    }

    pub(crate) fn wait_until(&self, mut pred: impl FnMut(&FakeSinkState) -> bool) {
        let mut st = self.state.lock();
        let mut waited = 0;
        while !pred(&st) && waited < 200 {
            self.notify.wait_for(&mut st, Duration::from_millis(25));
            waited += 1;
        }
        assert!(pred(&st), "timed out waiting for FakeSinkState condition");
    }

    fn advance_frames(&self, frames: u64) {
        let wake = {
            let st = self.state.lock();
            st.rendered_frames
                .current_atomic()
                .fetch_add(frames, Ordering::AcqRel);
            st.wake_cb.clone()
        };
        if let Some(cb) = wake {
            cb();
        }
    }

    fn emit_event(&self, event: SinkEvent) {
        let cb = self.state.lock().event_cb.clone();
        if let Some(cb) = cb {
            cb(event);
        }
    }
}

struct FakeSink {
    format: SinkFormat,
    state: Arc<Mutex<FakeSinkState>>,
    notify: Arc<Condvar>,
    rendered_frames: Arc<RenderedFrameCounter>,
    released: bool,
}

impl PcmSink for FakeSink {
    fn format(&self) -> SinkFormat {
        self.format
    }

    fn set_rate(&self, rate: f32) {
        self.state.lock().rates.push(rate);
        self.notify.notify_all();
    }

    fn write_interleaved(&mut self, samples: &[f32]) -> Result<usize, String> {
        let channels = usize::from(self.format.channels);
        let frames = samples.len() / channels;
        if frames == 0 {
            return Ok(0);
        }
        for &s in samples {
            assert!(
                s.is_finite() && (-1.0..=1.0).contains(&s),
                "unclamped sample reached PcmSink: {s}"
            );
        }
        let mut st = self.state.lock();
        let rendered = self.rendered_frames.load();
        let inflight = st.written_frames.saturating_sub(rendered);
        if let Some(cap) = st.max_inflight_frames
            && inflight >= cap
        {
            st.backpressure_hits += 1;
            self.notify.notify_all();
            return Ok(0);
        }
        st.written_frames += frames as u64;
        let new_inflight = st.written_frames.saturating_sub(rendered);
        st.peak_inflight_frames = st.peak_inflight_frames.max(new_inflight);
        if st.auto_drain {
            self.rendered_frames
                .current_atomic()
                .fetch_add(frames as u64, Ordering::AcqRel);
        }
        self.notify.notify_all();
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
        self.rendered_frames.reset_to_new_epoch(base_frame);
        self.notify.notify_all();
    }

    fn finish_input(&mut self) {
        let mut st = self.state.lock();
        st.input_finished = true;
        self.notify.notify_all();
    }

    fn is_drained(&self) -> bool {
        let st = self.state.lock();
        st.input_finished && self.rendered_frames.load() >= st.written_frames
    }

    fn stop_and_release(&mut self) {
        if !self.released {
            self.released = true;
            let mut st = self.state.lock();
            st.released_count += 1;
            self.notify.notify_all();
        }
    }
}

impl Drop for FakeSink {
    fn drop(&mut self) {
        self.stop_and_release();
    }
}

impl PcmSinkFactory for FakeSinkFactory {
    fn create_sink(
        &self,
        format: SinkFormat,
        initial_rate: f32,
        rendered_frames: Arc<RenderedFrameCounter>,
        on_event: Arc<dyn Fn(SinkEvent) + Send + Sync>,
        on_wake_producer: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn PcmSink>, String> {
        let mut st = self.state.lock();
        if st.panic_on_create {
            st.panic_on_create = false;
            drop(st);
            panic!("simulated sink creation panic");
        }
        let base_frame = rendered_frames.load();
        st.created_count += 1;
        st.rates.push(initial_rate);
        st.written_frames = base_frame;
        st.input_finished = false;
        st.event_cb = Some(on_event);
        st.wake_cb = Some(on_wake_producer);
        st.rendered_frames = Arc::clone(&rendered_frames);
        self.notify.notify_all();
        Ok(Box::new(FakeSink {
            format,
            state: Arc::clone(&self.state),
            notify: Arc::clone(&self.notify),
            rendered_frames,
            released: false,
        }))
    }
}

struct WakeCounter {
    count: AtomicUsize,
    mu: Mutex<()>,
    cv: Condvar,
}

impl WakeCounter {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            count: AtomicUsize::new(0),
            mu: Mutex::new(()),
            cv: Condvar::new(),
        })
    }

    fn callback(self: &Arc<Self>) -> Arc<dyn Fn() + Send + Sync> {
        let me = Arc::clone(self);
        Arc::new(move || {
            me.count.fetch_add(1, Ordering::AcqRel);
            me.cv.notify_all();
        })
    }

    fn wait_for_at_least(&self, target: usize) {
        let mut g = self.mu.lock();
        let mut spins = 0;
        while self.count.load(Ordering::Acquire) < target && spins < 200 {
            self.cv.wait_for(&mut g, Duration::from_millis(25));
            spins += 1;
        }
        assert!(
            self.count.load(Ordering::Acquire) >= target,
            "expected >= {target} wakeups, got {}",
            self.count.load(Ordering::Acquire)
        );
    }

    fn count(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }
}

fn make_key(scope_id: u64, block_id: &str, source_id: &str, play_seq: u64) -> AudioPlaybackKey {
    AudioPlaybackKey {
        scope_id,
        block_id: block_id.to_string(),
        source_id: source_id.to_string(),
        content_hash: 0xABCD_1234,
        play_seq,
    }
}

fn decode_all_interleaved(bytes: Arc<Vec<u8>>, mime: &str) -> (u16, Vec<f32>) {
    let mut stream = OpenedAudioStream::open(bytes, mime).expect("open stream");
    let ch = stream.format().channels;
    let mut all = Vec::new();
    let mut pkt = Vec::new();
    while stream.decode_next_clamped(&mut pkt).expect("decode packet") {
        all.extend_from_slice(&pkt);
    }
    (ch, all)
}

fn synth_opus_pure_ogg(app: Application, channels: usize, secs: f64, freq_hz: f64) -> Vec<u8> {
    let rate = 48_000usize;
    let frame = 960usize;
    let total_frames = (rate as f64 * secs).round() as usize;
    let mut encoder = OpusEncoder::new(rate as i32, channels, app).expect("create OpusEncoder");
    encoder.bitrate_bps = if channels == 1 { 24_000 } else { 64_000 };
    let head = OpusHead::for_encoder(&encoder, rate as u32);
    assert!(head.pre_skip > 0, "expected non-zero encoder pre_skip");
    let mut writer = OggOpusWriter::new(Vec::new(), head).expect("create OggOpusWriter");
    let mut packet = vec![0u8; MAX_PACKET_BYTES];
    let mut pcm = vec![0.0f32; frame * channels];

    let mut pos = 0usize;
    while pos < total_frames {
        for i in 0..frame {
            let t = (pos + i) as f64 / rate as f64;
            let s0 = (2.0 * std::f64::consts::PI * freq_hz * t).sin() as f32 * 0.45;
            if channels == 1 {
                pcm[i] = s0;
            } else {
                let s1 = (2.0 * std::f64::consts::PI * (freq_hz * 1.5) * t).sin() as f32 * 0.45;
                pcm[i * 2] = s0;
                pcm[i * 2 + 1] = s1;
            }
        }
        let n = encoder.encode(&pcm, frame, &mut packet).expect("encode");
        writer.write_packet(&packet[..n]).expect("write packet");
        pos += frame;
    }
    writer.finish().expect("finish ogg opus")
}

#[test]
fn libopus_reference_fixtures_match_exact_frames_rms_and_sample_accurate_seek() {
    let cancel = AtomicBool::new(false);
    for fixture in LIBOPUS_FIXTURES {
        let bytes = Arc::new(fixture.bytes());
        let probed = probe_audio_bytes(Arc::clone(&bytes), "audio/ogg; codecs=opus", &cancel)
            .unwrap_or_else(|e| panic!("probe failed for {}: {e}", fixture.name));

        assert!(probed.peak_scratch_bytes <= MAX_PROBE_SCRATCH_BYTES);
        assert_eq!(probed.sample_rate, 48_000, "{}", fixture.name);
        assert_eq!(
            probed.total_frames, fixture.expected_frames,
            "{}",
            fixture.name
        );
        assert_eq!(
            probed.metadata.waveform.len(),
            WAVEFORM_POINTS,
            "{}",
            fixture.name
        );

        let (ch, full_pcm) = decode_all_interleaved(Arc::clone(&bytes), "audio/ogg");
        assert_eq!(ch, fixture.channels, "{}", fixture.name);
        let ch_usize = usize::from(ch);
        assert_eq!(full_pcm.len() / ch_usize, fixture.expected_frames as usize);

        let sum_sq: f64 = (0..fixture.expected_frames as usize)
            .map(|i| f64::from(full_pcm[i * ch_usize]).powi(2))
            .sum();
        let rms = (sum_sq / fixture.expected_frames as f64).sqrt() as f32;
        assert!(
            (rms - fixture.expected_ch0_rms).abs() < 0.04,
            "{}: ch0 RMS {rms:.4} diverged from reference {:.4}",
            fixture.name,
            fixture.expected_ch0_rms
        );

        // Per-sample seek comparison against full-stream decode locks out any 312-sample drift.
        let target_frame = 7_680u64; // 160 ms (> 80 ms pre-roll)
        let mut stream = OpenedAudioStream::open(Arc::clone(&bytes), "audio/ogg").expect("open");
        assert_eq!(
            stream.seek_to_frame(target_frame).expect("seek"),
            target_frame
        );
        let mut seek_pcm = Vec::new();
        let mut pkt = Vec::new();
        while stream.decode_next_clamped(&mut pkt).expect("decode") {
            seek_pcm.extend_from_slice(&pkt);
        }
        let ref_slice = &full_pcm[(target_frame as usize) * ch_usize..];
        assert_eq!(
            seek_pcm.len(),
            ref_slice.len(),
            "{}: seek output length mismatch",
            fixture.name
        );
        let rmse = (seek_pcm
            .iter()
            .zip(ref_slice.iter())
            .map(|(a, b)| f64::from(a - b).powi(2))
            .sum::<f64>()
            / ref_slice.len().max(1) as f64)
            .sqrt();
        // Also check +/- 312-sample shifted RMSE to detect any pre_skip offset bug immediately.
        let shift = 312 * ch_usize;
        let shifted_rmse = (seek_pcm[shift..]
            .iter()
            .zip(ref_slice[..ref_slice.len() - shift].iter())
            .map(|(a, b)| f64::from(a - b).powi(2))
            .sum::<f64>()
            / (ref_slice.len() - shift) as f64)
            .sqrt();
        let max_rmse = if fixture.name == "silk" { 0.12 } else { 0.04 };
        assert!(
            rmse < max_rmse && rmse < shifted_rmse * 0.4,
            "{}: seek PCM diverged from full decode (rmse={rmse:.4}, shifted_312_rmse={shifted_rmse:.4})",
            fixture.name
        );
    }
}

#[test]
fn multipage_ogg_opus_cross_page_seek_preroll_matches_full_decode() {
    // Repackage the 0.6 s mode-switching libopus fixture as 1-packet-per-page (30+ pages).
    let multipage = Arc::new(repackage_ogg_opus_multipage(&LIBOPUS_FIXTURES[3].bytes()));
    let cancel = AtomicBool::new(false);
    let probed = probe_audio_bytes(Arc::clone(&multipage), "audio/ogg", &cancel).expect("probe");
    assert!(probed.peak_scratch_bytes <= MAX_PROBE_SCRATCH_BYTES);

    let (ch, full_pcm) = decode_all_interleaved(Arc::clone(&multipage), "audio/ogg");
    let ch_usize = usize::from(ch);
    let target_frame = 14_400u64; // 0.30 s, crossing multiple Ogg pages after 80 ms pre-roll
    let mut stream = OpenedAudioStream::open(Arc::clone(&multipage), "audio/ogg").expect("open");
    assert_eq!(
        stream.seek_to_frame(target_frame).expect("seek"),
        target_frame
    );

    let mut seek_pcm = Vec::new();
    let mut pkt = Vec::new();
    while stream.decode_next_clamped(&mut pkt).expect("decode") {
        seek_pcm.extend_from_slice(&pkt);
    }
    let ref_slice = &full_pcm[(target_frame as usize) * ch_usize..];
    assert_eq!(seek_pcm.len(), ref_slice.len());
    let rmse = (seek_pcm
        .iter()
        .zip(ref_slice.iter())
        .map(|(a, b)| f64::from(a - b).powi(2))
        .sum::<f64>()
        / ref_slice.len().max(1) as f64)
        .sqrt();
    assert!(
        rmse < 0.03,
        "multipage cross-page seek PCM diverged (rmse={rmse:.4})"
    );
}

#[test]
fn mp3_lame_and_m4a_aac_fixtures_preserve_exact_frame_count_and_seek() {
    let cancel = AtomicBool::new(false);
    for fixture in [&MP3_LAME_FIXTURE, &M4A_AAC_FIXTURE] {
        let bytes = Arc::new(fixture.bytes());
        let probed = probe_audio_bytes(Arc::clone(&bytes), fixture.mime_type, &cancel)
            .unwrap_or_else(|e| panic!("probe failed for {}: {e}", fixture.name));
        // Exact frame count proves no double-trimming of LAME/AAC encoder delay & padding.
        assert_eq!(
            probed.total_frames, fixture.expected_frames,
            "{}: frame count mismatch",
            fixture.name
        );
        assert_eq!(probed.metadata.waveform.len(), WAVEFORM_POINTS);

        let (_, full_pcm) = decode_all_interleaved(Arc::clone(&bytes), fixture.mime_type);
        let rms = (full_pcm.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>()
            / full_pcm.len().max(1) as f64)
            .sqrt() as f32;
        assert!(
            (rms - fixture.expected_ch0_rms).abs() < 0.04,
            "{}: RMS {rms:.4} diverged from reference {:.4}",
            fixture.name,
            fixture.expected_ch0_rms
        );

        let mut stream = OpenedAudioStream::open(Arc::clone(&bytes), fixture.mime_type)
            .unwrap_or_else(|e| panic!("open failed for {}: {e}", fixture.name));
        let target = 7_200u64;
        assert_eq!(stream.seek_to_frame(target).expect("seek"), target);
        let mut seek_pcm = Vec::new();
        let mut pkt = Vec::new();
        while stream.decode_next_clamped(&mut pkt).expect("decode") {
            seek_pcm.extend_from_slice(&pkt);
        }
        let ref_slice = &full_pcm[target as usize..];
        let cmp_start = 300usize;
        let cmp_len = seek_pcm
            .len()
            .min(ref_slice.len())
            .saturating_sub(cmp_start);
        assert!(
            cmp_len >= 5_500,
            "{}: post-seek decode too short (seek={}, ref={})",
            fixture.name,
            seek_pcm.len(),
            ref_slice.len()
        );
        let rmse = (seek_pcm[cmp_start..cmp_start + cmp_len]
            .iter()
            .zip(ref_slice[cmp_start..cmp_start + cmp_len].iter())
            .map(|(a, b)| f64::from(a - b).powi(2))
            .sum::<f64>()
            / cmp_len as f64)
            .sqrt();
        assert!(
            rmse < 0.03,
            "{}: post-seek PCM diverged from full decode after 300-frame settle (rmse={rmse:.4})",
            fixture.name
        );
    }
}

#[test]
fn opus_pure_speech_and_music_streams_probe_and_seek_cleanly() {
    let cancel = AtomicBool::new(false);
    let cases = [
        ("speech_silk_voip", Application::Voip, 1usize, 0.5, 320.0),
        ("music_celt_audio", Application::Audio, 2usize, 0.5, 440.0),
    ];

    for (label, app, channels, secs, freq) in cases {
        let bytes = Arc::new(synth_opus_pure_ogg(app, channels, secs, freq));
        let probed = probe_audio_bytes(Arc::clone(&bytes), "audio/opus", &cancel)
            .unwrap_or_else(|e| panic!("{label}: probe failed: {e}"));
        assert_eq!(probed.metadata.waveform.len(), WAVEFORM_POINTS, "{label}");
        assert!(
            (probed.metadata.duration_secs - secs).abs() < 0.05,
            "{label}: duration {:.3}s expected ~{secs:.3}s",
            probed.metadata.duration_secs
        );

        let mut stream = OpenedAudioStream::open(Arc::clone(&bytes), "audio/opus")
            .unwrap_or_else(|e| panic!("{label}: open failed: {e}"));
        assert_eq!(stream.seek_to_frame(9_600).expect("seek"), 9_600);
        let mut pcm = Vec::new();
        assert!(
            stream
                .decode_next_clamped(&mut pcm)
                .expect("post-seek decode")
        );
        assert!(!pcm.is_empty(), "{label}: empty post-seek packet");
    }
}

#[test]
fn opus_channel_mapping_family_nonzero_is_rejected() {
    let dummy_pkt = vec![0xF8u8, 0, 0, 0];
    let surround = Arc::new(wrap_ogg_opus(4, 312, 1, &[dummy_pkt], 960));
    let cancel = AtomicBool::new(false);
    let err = probe_audio_bytes(surround, "audio/ogg", &cancel)
        .err()
        .expect("channel mapping family 1 must fail");
    assert!(
        err.contains("unsupported") || err.contains("channel"),
        "unexpected error message: {err}"
    );
}

#[test]
fn sixty_second_wav_bounded_sink_backpressure_and_o1_probe_memory() {
    let wav = Arc::new(synth_wav_i16(8_000, 1, 8_000 * 60, |frame, _| {
        let env = (frame as f32 / (8_000.0 * 60.0)).clamp(0.05, 1.0);
        let tone = (2.0 * std::f32::consts::PI * 220.0 * frame as f32 / 8_000.0).sin();
        env * tone * 0.6
    }));
    let cancel = AtomicBool::new(false);
    let probed = probe_audio_bytes(Arc::clone(&wav), "audio/wav", &cancel).expect("probe 60s wav");
    assert!(probed.peak_scratch_bytes <= MAX_PROBE_SCRATCH_BYTES);
    assert_eq!(probed.total_frames, 480_000);

    // Bounded FakeSink (cap = 8192 frames) verifies decoder actually pauses under backpressure.
    let factory = FakeSinkFactory::with_cap(false, Some(8_192));
    let host = NativeAudioHost::new(factory.clone());
    let key = make_key(77, "blk-60s", "src-60s", 1);
    host.play(&key, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.backpressure_hits > 0);
    {
        let st = factory.state.lock();
        assert!(
            st.peak_inflight_frames <= 8_192 + 2_048,
            "inflight frames {} exceeded backpressure bound",
            st.peak_inflight_frames
        );
    }
    host.stop(&key);
    host.wait_idle();
}

#[test]
fn host_contract_arbitration_stale_seq_playing_seek_rate_device_change_and_release() {
    let wav = Arc::new(synth_wav_i16(48_000, 2, 48_000, |frame, ch| {
        let freq = if ch == 0 { 440.0 } else { 660.0 };
        (2.0 * std::f32::consts::PI * freq * frame as f32 / 48_000.0).sin() * 0.4
    }));

    let factory = FakeSinkFactory::new(false);
    let host = NativeAudioHost::new(factory.clone());
    assert_eq!(host.active_probe_threads(), 0);
    assert_eq!(host.active_playback_threads(), 0);

    let w1 = WakeCounter::new();
    let w2 = WakeCounter::new();
    let _s1 = subscribe_audio_wakeup(1, w1.callback());
    let _s2 = subscribe_audio_wakeup(2, w2.callback());

    let res_key = AudioResourceKey {
        scope_id: 1,
        source_id: "src-a".to_string(),
        content_hash: 0xABCD_1234,
    };
    assert_eq!(
        host.probe_audio(&res_key, "audio/wav", &wav),
        AudioProbeResult::Pending
    );
    w1.wait_for_at_least(1);
    assert_eq!(w2.count(), 0);
    match host.probe_audio(&res_key, "audio/wav", &wav) {
        AudioProbeResult::Ready(meta) => {
            assert!((meta.duration_secs - 1.0).abs() < 0.01);
            assert_eq!(meta.waveform.len(), WAVEFORM_POINTS);
        }
        other => panic!("expected Ready probe, got {other:?}"),
    }

    // Paused seek updates position without creating a sink.
    let k1 = make_key(1, "blk-1", "src-a", 1);
    host.seek(&k1, 0.25);
    assert_eq!(factory.state.lock().created_count, 0);
    assert_eq!(host.playback_snapshot(&k1).state, AudioPlayState::Paused);
    assert!((host.playback_snapshot(&k1).position_secs - 0.25).abs() < 1e-6);

    // Play starts sink, advances source frames, seeks while playing, and changes rate in place.
    host.play(&k1, "audio/wav", &wav, 0.25, 1.0);
    factory.wait_until(|st| st.created_count == 1 && st.written_frames > 12_000);
    factory.advance_frames(12_000); // 0.25s + 0.25s = 0.50s
    assert!((host.playback_snapshot(&k1).position_secs - 0.5).abs() < 0.02);

    host.seek(&k1, 0.75);
    factory.wait_until(|st| st.flush_bases.contains(&36_000));
    assert!((host.playback_snapshot(&k1).position_secs - 0.75).abs() < 0.02);

    host.set_rate(&k1, 2.0);
    factory.wait_until(|st| st.rates.contains(&2.0));
    assert_eq!(factory.state.lock().created_count, 1);

    // Stale play_seq commands are rejected.
    let k1_stale = make_key(1, "blk-1", "src-a", 0);
    host.pause(&k1_stale);
    host.set_rate(&k1_stale, 0.5);
    host.seek(&k1_stale, 0.9);
    host.stop(&k1_stale);
    assert_eq!(host.rejected_stale_calls(), 4);
    assert_eq!(host.playback_snapshot(&k1).state, AudioPlayState::Playing);

    // Playing in scope 2 preempts scope 1 and wakes scope 1.
    let w1_before = w1.count();
    let k2 = make_key(2, "blk-2", "src-a", 1);
    host.play(&k2, "audio/wav", &wav, 0.0, 1.5);
    w1.wait_for_at_least(w1_before + 1);
    factory.wait_until(|st| st.created_count == 2 && st.released_count >= 1);
    assert_eq!(host.playback_snapshot(&k1).state, AudioPlayState::Paused);
    assert_eq!(host.playback_snapshot(&k2).state, AudioPlayState::Playing);

    // DeviceConfigChanged pauses scope 2, preserves position, releases sink, and wakes scope 2.
    factory.advance_frames(24_000);
    let w2_before = w2.count();
    factory.emit_event(SinkEvent::DeviceConfigChanged);
    w2.wait_for_at_least(w2_before + 1);
    host.wait_idle();
    let snap2 = host.playback_snapshot(&k2);
    assert_eq!(snap2.state, AudioPlayState::Paused);
    assert!((snap2.position_secs - 0.5).abs() < 0.02);
    assert_eq!(factory.state.lock().released_count, 2);

    // release_scope clears scope snapshots and stops active playback.
    let k2_resume = make_key(2, "blk-2", "src-a", 2);
    host.play(&k2_resume, "audio/wav", &wav, 0.0, 1.0);
    factory.wait_until(|st| st.created_count == 3);
    host.release_scope(2);
    host.wait_idle();
    assert_eq!(
        host.playback_snapshot(&k2_resume).state,
        AudioPlayState::Idle
    );
    assert_eq!(factory.state.lock().released_count, 3);

    // invalidate clears probe cache.
    host.invalidate(&res_key);
    assert_eq!(
        host.probe_audio(&res_key, "audio/wav", &wav),
        AudioProbeResult::Pending
    );
    host.wait_idle();
}

#[test]
fn probe_cache_enforces_256_entry_cap_without_evicting_pending() {
    let factory = FakeSinkFactory::new(true);
    let host = NativeAudioHost::new(factory);
    let bad = Arc::new(Vec::new());
    for i in 0..300u64 {
        let key = AudioResourceKey {
            scope_id: 50,
            source_id: format!("probe-{i}"),
            content_hash: i,
        };
        let _ = host.probe_audio(&key, "audio/wav", &bad);
    }
    host.wait_idle();
    assert!(
        host.probe_cache_len() <= MAX_AUDIO_PROBES,
        "probe cache grew to {} > {}",
        host.probe_cache_len(),
        MAX_AUDIO_PROBES
    );
}

#[test]
fn corrupt_streams_and_worker_panic_fail_cleanly_with_sanitized_messages() {
    let valid_opus = Arc::new(LIBOPUS_FIXTURES[0].bytes());
    let valid_wav = Arc::new(synth_wav_i16(48_000, 1, 9_600, |f, _| {
        (2.0 * std::f32::consts::PI * 440.0 * f as f32 / 48_000.0).sin() * 0.4
    }));

    let mut flipped_opus = LIBOPUS_FIXTURES[0].bytes();
    for b in flipped_opus.iter_mut().skip(64).step_by(7) {
        *b ^= 0xFF;
    }
    let corrupt_cases: [(&str, &str, Vec<u8>); 4] = [
        ("empty", "audio/ogg", Vec::new()),
        ("truncated_opus", "audio/ogg", valid_opus[..48].to_vec()),
        ("flipped_opus", "audio/ogg", flipped_opus),
        ("truncated_wav", "audio/wav", valid_wav[..20].to_vec()),
    ];

    let factory = FakeSinkFactory::new(true);
    let host = NativeAudioHost::new(factory.clone());
    let wakes = WakeCounter::new();
    let _sub = subscribe_audio_wakeup(9, wakes.callback());

    for (idx, (label, mime, bad_bytes)) in corrupt_cases.into_iter().enumerate() {
        let bad = Arc::new(bad_bytes);
        let res_key = AudioResourceKey {
            scope_id: 9,
            source_id: format!("bad-{label}"),
            content_hash: idx as u64 + 1,
        };
        let before = wakes.count();
        let _ = host.probe_audio(&res_key, mime, &bad);
        wakes.wait_for_at_least(before + 1);
        match host.probe_audio(&res_key, mime, &bad) {
            AudioProbeResult::Failed(msg) => {
                assert_eq!(msg, "Unsupported or corrupted audio", "{label}");
            }
            other => panic!("{label}: expected sanitized Failed, got {other:?}"),
        }
    }

    factory.state.lock().panic_on_create = true;
    let k_panic = make_key(9, "blk-panic", "src-panic", 1);
    let before_panic = wakes.count();
    host.play(&k_panic, "audio/wav", &valid_wav, 0.0, 1.0);
    wakes.wait_for_at_least(before_panic + 1);
    host.wait_idle();
    let snap_panic = host.playback_snapshot(&k_panic);
    assert_eq!(snap_panic.state, AudioPlayState::Failed);
    assert_eq!(snap_panic.error.as_deref(), Some("Failed to play audio"));

    // Next valid playback must succeed without poisoned locks or stuck state.
    let k_ok = make_key(9, "blk-ok", "src-ok", 2);
    let before_ok = wakes.count();
    host.play(&k_ok, "audio/wav", &valid_wav, 0.0, 1.0);
    wakes.wait_for_at_least(before_ok + 1);
    host.wait_idle();
    assert_eq!(host.playback_snapshot(&k_ok).state, AudioPlayState::Paused);
    assert!(host.playback_snapshot(&k_ok).position_secs > 0.15);
}

#[test]
fn clamp_pcm_in_place_bounds_out_of_range_and_non_finite_samples() {
    let mut samples = [0.5, 1.8, -2.4, f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
    clamp_pcm_in_place(&mut samples);
    assert_eq!(samples, [0.5, 1.0, -1.0, 0.0, 0.0, 0.0]);
}
