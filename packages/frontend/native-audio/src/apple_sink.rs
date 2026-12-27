//! Shared Apple audio output sink (`AVAudioEngine` -> `AVAudioPlayerNode` -> `AVAudioUnitTimePitch`).
//!
//! All Objective-C FFI and `unsafe` blocks for macOS and iOS audio playback are isolated here,
//! wrapped in `objc2::rc::autoreleasepool` so long-running playback threads maintain O(1) memory.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};

use block2::RcBlock;
use objc2::{
    AnyThread,
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_avf_audio::{
    AVAudioEngine, AVAudioEngineConfigurationChangeNotification, AVAudioFormat, AVAudioPCMBuffer,
    AVAudioPlayerNode, AVAudioPlayerNodeCompletionCallbackType, AVAudioUnitTimePitch,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol};

use crate::sink::{PcmSink, PcmSinkFactory, RenderedFrameCounter, SinkEvent, SinkFormat};

/// Maximum source PCM duration allowed in flight (`2 * sample_rate` source frames).
///
/// At 48 kHz stereo `f32`, 96,000 frames use ~750 KiB (~2.0 s at 1x, ~667 ms at 3x),
/// preventing `AVAudioUnitTimePitch` and Bluetooth IO latency from starving the graph.
pub(crate) const MAX_INFLIGHT_SOURCE_SECS: usize = 2;

/// Factory creating [`AppleAudioSink`] instances on macOS and iOS.
pub struct AppleSinkFactory;

impl PcmSinkFactory for AppleSinkFactory {
    fn create_sink(
        &self,
        format: SinkFormat,
        initial_rate: f32,
        rendered_frames: Arc<RenderedFrameCounter>,
        on_event: Arc<dyn Fn(SinkEvent) + Send + Sync>,
        on_wake_producer: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn PcmSink>, String> {
        let sink = AppleAudioSink::new(
            format,
            initial_rate,
            rendered_frames,
            on_event,
            on_wake_producer,
        )?;
        Ok(Box::new(sink))
    }
}

/// Apple `AVAudioEngine` output sink with pitch-preserving time scaling and route-change detection.
pub struct AppleAudioSink {
    format: SinkFormat,
    engine: Retained<AVAudioEngine>,
    player: Retained<AVAudioPlayerNode>,
    time_pitch: Retained<AVAudioUnitTimePitch>,
    av_format: Retained<AVAudioFormat>,
    config_observer: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    rendered_frames: Arc<RenderedFrameCounter>,
    current_epoch_frames: Arc<AtomicU64>,
    inflight_frames: Arc<AtomicUsize>,
    max_inflight_frames: usize,
    on_wake_producer: Arc<dyn Fn() + Send + Sync>,
    completion_type: AVAudioPlayerNodeCompletionCallbackType,
    released: bool,
    input_finished: bool,
}

// SAFETY: The single playback worker owns `AppleAudioSink`. Shared counters
// (`current_epoch_frames`, `inflight_frames`) use atomics, and AVAudioEngine calls stay serialized.
unsafe impl Send for AppleAudioSink {}

impl AppleAudioSink {
    fn new(
        format: SinkFormat,
        initial_rate: f32,
        rendered_frames: Arc<RenderedFrameCounter>,
        on_event: Arc<dyn Fn(SinkEvent) + Send + Sync>,
        on_wake_producer: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        autoreleasepool(|_| {
            // SAFETY: `AVAudioEngine`, `AVAudioPlayerNode`, `AVAudioUnitTimePitch`, and
            // `AVAudioFormat` are standard AVFAudio classes initialized with valid non-zero
            // sample rate and channel count (`1..=2`).
            unsafe {
                let engine = AVAudioEngine::new();
                let player = AVAudioPlayerNode::new();
                let time_pitch = AVAudioUnitTimePitch::new();
                time_pitch.setRate(initial_rate.clamp(0.5, 3.0));
                time_pitch.setPitch(0.0);

                let av_format = AVAudioFormat::initStandardFormatWithSampleRate_channels(
                    AVAudioFormat::alloc(),
                    f64::from(format.sample_rate),
                    u32::from(format.channels),
                )
                .ok_or_else(|| "failed to create AVAudioFormat".to_string())?;

                engine.attachNode(&player);
                engine.attachNode(&time_pitch);

                let main_mixer = engine.mainMixerNode();
                engine.connect_to_format(&player, &time_pitch, Some(&av_format));
                engine.connect_to_format(&time_pitch, &main_mixer, Some(&av_format));

                let notified_once = Arc::new(AtomicBool::new(false));
                let event_cb = Arc::clone(&on_event);
                let observer_block =
                    RcBlock::new(move |_notif: std::ptr::NonNull<NSNotification>| {
                        if !notified_once.swap(true, Ordering::AcqRel) {
                            event_cb(SinkEvent::DeviceConfigChanged);
                        }
                    });
                let center = NSNotificationCenter::defaultCenter();
                let config_observer = center.addObserverForName_object_queue_usingBlock(
                    Some(AVAudioEngineConfigurationChangeNotification),
                    Some(&engine),
                    None,
                    &observer_block,
                );

                engine.prepare();
                if let Err(err) = engine.startAndReturnError() {
                    center.removeObserver(config_observer.as_ref());
                    return Err(format!("AVAudioEngine start failed: {err}"));
                }
                player.play();

                let current_epoch_frames = rendered_frames.current_atomic();
                Ok(Self {
                    format,
                    engine,
                    player,
                    time_pitch,
                    av_format,
                    config_observer: Some(config_observer),
                    rendered_frames,
                    current_epoch_frames,
                    inflight_frames: Arc::new(AtomicUsize::new(0)),
                    max_inflight_frames: (format.sample_rate as usize)
                        .saturating_mul(MAX_INFLIGHT_SOURCE_SECS)
                        .max(4_096),
                    on_wake_producer,
                    completion_type: AVAudioPlayerNodeCompletionCallbackType::DataPlayedBack,
                    released: false,
                    input_finished: false,
                })
            }
        })
    }

    /// Construct a real `AppleAudioSink` in offline manual rendering mode for deterministic CI tests.
    #[cfg(test)]
    pub(crate) fn new_manual_rendering(
        format: SinkFormat,
        initial_rate: f32,
        max_chunk_frames: u32,
        rendered_frames: Arc<RenderedFrameCounter>,
        on_wake_producer: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        use objc2_avf_audio::AVAudioEngineManualRenderingMode;

        autoreleasepool(|_| {
            // SAFETY: Offline manual rendering uses no physical audio hardware. All AVFAudio
            // objects receive validated non-zero format parameters.
            unsafe {
                let engine = AVAudioEngine::new();
                let player = AVAudioPlayerNode::new();
                let time_pitch = AVAudioUnitTimePitch::new();
                time_pitch.setRate(initial_rate.clamp(0.5, 3.0));
                time_pitch.setPitch(0.0);

                let av_format = AVAudioFormat::initStandardFormatWithSampleRate_channels(
                    AVAudioFormat::alloc(),
                    f64::from(format.sample_rate),
                    u32::from(format.channels),
                )
                .ok_or_else(|| "failed to create AVAudioFormat".to_string())?;

                engine.attachNode(&player);
                engine.attachNode(&time_pitch);
                let main_mixer = engine.mainMixerNode();
                engine.connect_to_format(&player, &time_pitch, Some(&av_format));
                engine.connect_to_format(&time_pitch, &main_mixer, Some(&av_format));

                engine
                    .enableManualRenderingMode_format_maximumFrameCount_error(
                        AVAudioEngineManualRenderingMode::Offline,
                        &av_format,
                        max_chunk_frames,
                    )
                    .map_err(|err| format!("enableManualRenderingMode failed: {err}"))?;
                engine
                    .startAndReturnError()
                    .map_err(|err| format!("AVAudioEngine offline start failed: {err}"))?;

                let current_epoch_frames = rendered_frames.current_atomic();
                Ok(Self {
                    format,
                    engine,
                    player,
                    time_pitch,
                    av_format,
                    config_observer: None,
                    rendered_frames,
                    current_epoch_frames,
                    inflight_frames: Arc::new(AtomicUsize::new(0)),
                    max_inflight_frames: (format.sample_rate as usize)
                        .saturating_mul(MAX_INFLIGHT_SOURCE_SECS)
                        .max(4_096),
                    on_wake_producer,
                    // Manual rendering mode has no physical output device, so DataRendered fires.
                    completion_type: AVAudioPlayerNodeCompletionCallbackType::DataRendered,
                    released: false,
                    input_finished: false,
                })
            }
        })
    }

    #[cfg(test)]
    fn start_manual_playback(&self) {
        autoreleasepool(|_| {
            // SAFETY: The offline constructor starts the engine and connects the player.
            unsafe { self.player.play() };
        });
    }

    /// Render one offline chunk of channel-0 samples when running in manual rendering mode.
    #[cfg(test)]
    pub(crate) fn render_offline_chunk(&self, frames: u32) -> Option<Vec<f32>> {
        use objc2_avf_audio::AVAudioEngineManualRenderingStatus;

        autoreleasepool(|_| {
            // SAFETY: `av_format` is non-interleaved float32. `out_buf` has capacity `frames` and
            // `floatChannelData()` is checked non-null before slicing `got <= frames`.
            unsafe {
                let out_buf = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                    AVAudioPCMBuffer::alloc(),
                    &self.av_format,
                    frames,
                )?;
                let mut err: *mut objc2_foundation::NSError = std::ptr::null_mut();
                let status: AVAudioEngineManualRenderingStatus = objc2::msg_send![
                    &*self.engine,
                    renderOffline: frames,
                    toBuffer: &*out_buf,
                    error: &mut err
                ];
                assert!(
                    err.is_null(),
                    "renderOffline:toBuffer:error: returned NSError"
                );
                if status != AVAudioEngineManualRenderingStatus::Success {
                    return None;
                }
                let got = out_buf.frameLength() as usize;
                if got == 0 {
                    return Some(Vec::new());
                }
                let out_ptrs = out_buf.floatChannelData();
                assert!(!out_ptrs.is_null());
                let ch0 = std::slice::from_raw_parts((*out_ptrs).as_ptr(), got);
                Some(ch0.to_vec())
            }
        })
    }
}

impl PcmSink for AppleAudioSink {
    fn format(&self) -> SinkFormat {
        self.format
    }

    fn set_rate(&self, rate: f32) {
        if self.released {
            return;
        }
        // SAFETY: `AVAudioUnitTimePitch::setRate` updates the AU parameter thread-safely without
        // restarting the audio graph or flushing queued player buffers.
        unsafe {
            self.time_pitch.setRate(rate.clamp(0.5, 3.0));
        }
    }

    fn write_interleaved(&mut self, samples: &[f32]) -> Result<usize, String> {
        if self.released || samples.is_empty() {
            return Ok(0);
        }
        let channels = usize::from(self.format.channels);
        let available_frames = samples.len() / channels;
        if available_frames == 0 {
            return Ok(0);
        }
        let inflight = self.inflight_frames.load(Ordering::Acquire);
        let remaining_cap = self.max_inflight_frames.saturating_sub(inflight);
        if remaining_cap == 0 {
            return Ok(0);
        }
        let frames = available_frames.min(remaining_cap);

        autoreleasepool(|_| {
            // SAFETY: `av_format` is non-interleaved float32 with `self.format.channels` planes.
            // We allocate `frames` capacity, verify `floatChannelData()` is non-null, and write
            // strictly within `0..frames` for each channel `0..channels`.
            unsafe {
                let pcm_buf = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                    AVAudioPCMBuffer::alloc(),
                    &self.av_format,
                    frames as u32,
                )
                .ok_or_else(|| "failed to allocate AVAudioPCMBuffer".to_string())?;
                pcm_buf.setFrameLength(frames as u32);

                let ch_ptrs = pcm_buf.floatChannelData();
                if ch_ptrs.is_null() {
                    return Err("AVAudioPCMBuffer missing floatChannelData".to_string());
                }
                for ch in 0..channels {
                    let plane_ptr = (*ch_ptrs.add(ch)).as_ptr();
                    let plane = std::slice::from_raw_parts_mut(plane_ptr, frames);
                    for (f, slot) in plane.iter_mut().enumerate() {
                        *slot = samples[f * channels + ch];
                    }
                }

                let cb_epoch_frames = Arc::clone(&self.current_epoch_frames);
                let cb_inflight = Arc::clone(&self.inflight_frames);
                let cb_wake = Arc::clone(&self.on_wake_producer);
                let frames_u64 = frames as u64;

                self.inflight_frames.fetch_add(frames, Ordering::AcqRel);
                let completion =
                    RcBlock::new(move |_cb_type: AVAudioPlayerNodeCompletionCallbackType| {
                        // Realtime-safe: atomics only, zero heap allocation, zero mutexes.
                        // Capturing this epoch's dedicated `Arc<AtomicU64>` physically isolates
                        // late post-flush completions from mutating any newer seek epoch.
                        cb_epoch_frames.fetch_add(frames_u64, Ordering::Release);
                        cb_inflight.fetch_sub(frames, Ordering::AcqRel);
                        cb_wake();
                    });

                self.player
                    .scheduleBuffer_completionCallbackType_completionHandler(
                        &pcm_buf,
                        self.completion_type,
                        RcBlock::as_ptr(&completion),
                    );
                Ok(frames)
            }
        })
    }

    fn rendered_source_frames(&self) -> u64 {
        self.current_epoch_frames.load(Ordering::Acquire)
    }

    fn flush_and_reset_frames(&mut self, base_frame: u64) {
        if self.released {
            return;
        }
        self.current_epoch_frames = self.rendered_frames.reset_to_new_epoch(base_frame);
        self.input_finished = false;
        autoreleasepool(|_| {
            // SAFETY: `player.stop()` cancels scheduled buffers. Swapping in a new
            // `Arc<AtomicU64>` first ensures cancelled completions only mutate the old counter.
            unsafe {
                self.player.stop();
                self.player.play();
            }
        });
    }

    fn finish_input(&mut self) {
        self.input_finished = true;
    }

    fn is_drained(&self) -> bool {
        self.input_finished && self.inflight_frames.load(Ordering::Acquire) == 0
    }

    fn stop_and_release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let frozen = self.current_epoch_frames.load(Ordering::Acquire);
        self.current_epoch_frames = self.rendered_frames.reset_to_new_epoch(frozen);
        autoreleasepool(|_| {
            // SAFETY: Unregister observer and stop/reset engine to release the OS audio device.
            unsafe {
                if let Some(observer) = self.config_observer.take() {
                    NSNotificationCenter::defaultCenter().removeObserver(observer.as_ref());
                }
                self.player.stop();
                self.engine.stop();
                self.engine.reset();
            }
        });
    }
}

impl Drop for AppleAudioSink {
    fn drop(&mut self) {
        self.stop_and_release();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use parking_lot::{Condvar, Mutex};

    use super::*;

    struct OfflineRenderSummary {
        peak: f32,
        active_span: usize,
        callback_frames: u64,
        estimated_hz: f64,
    }

    fn estimate_zero_crossing_hz(samples: &[f32], sample_rate: u32) -> f64 {
        if samples.len() < 4 {
            return 0.0;
        }
        let mut upward = 0usize;
        for w in samples.windows(2) {
            if w[0] <= 0.0 && w[1] > 0.0 {
                upward += 1;
            }
        }
        upward as f64 * f64::from(sample_rate) / samples.len() as f64
    }

    fn run_real_apple_sink_offline(source_frames: usize, rate: f32) -> OfflineRenderSummary {
        const SAMPLE_RATE: u32 = 48_000;
        const CHANNELS: u16 = 2;
        const CHUNK_FRAMES: usize = 2048;

        let rendered_frames = RenderedFrameCounter::new(0);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let drain_sync = Arc::new((Mutex::new(false), Condvar::new()));
        let drain_sync_cb = Arc::clone(&drain_sync);
        let mut sink = AppleAudioSink::new_manual_rendering(
            SinkFormat {
                sample_rate: SAMPLE_RATE,
                channels: CHANNELS,
            },
            rate,
            1024,
            Arc::clone(&rendered_frames),
            Arc::new(move || {
                wakes_cb.fetch_add(1, Ordering::AcqRel);
                let (lock, cvar) = &*drain_sync_cb;
                *lock.lock() = true;
                cvar.notify_all();
            }),
        )
        .expect("create offline AppleAudioSink");

        let mut interleaved = Vec::with_capacity(source_frames * usize::from(CHANNELS));
        for i in 0..source_frames {
            let phase = 2.0 * std::f64::consts::PI * 440.0 * (i as f64) / f64::from(SAMPLE_RATE);
            let s = (phase.sin() * 0.5) as f32;
            interleaved.push(s);
            interleaved.push(s);
        }

        // Queue the input before playback so the first buffer starts at sample zero.
        let channels = usize::from(CHANNELS);
        for chunk in interleaved.chunks(CHUNK_FRAMES * channels) {
            let written = sink.write_interleaved(chunk).expect("write_interleaved");
            assert_eq!(written, chunk.len() / channels);
        }
        sink.finish_input();
        sink.start_manual_playback();

        let max_render_frames = ((source_frames as f64 / f64::from(rate)) as usize) + 12_288;
        let mut rendered_samples = Vec::with_capacity(max_render_frames);
        let mut peak = 0.0f32;
        let mut first_active: Option<usize> = None;
        let mut last_active: usize = 0;

        while rendered_samples.len() < max_render_frames {
            let Some(ch0) = sink.render_offline_chunk(1024) else {
                break;
            };
            let base = rendered_samples.len();
            for (i, &s) in ch0.iter().enumerate() {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
                if a > 0.05 {
                    let idx = base + i;
                    first_active.get_or_insert(idx);
                    last_active = idx;
                }
            }
            rendered_samples.extend_from_slice(&ch0);
        }

        // Wait deterministically for all asynchronous AVAudioPlayerNode completion callbacks
        // via the `on_wake_producer` Condvar rather than guessing with extra rendered frames.
        let (lock, cvar) = &*drain_sync;
        let mut waited_slices = 0usize;
        while !sink.is_drained() {
            let mut signaled = lock.lock();
            if sink.is_drained() {
                break;
            }
            if !*signaled {
                let res = cvar.wait_for(&mut signaled, Duration::from_millis(200));
                if res.timed_out() {
                    waited_slices += 1;
                    assert!(
                        waited_slices < 10 || sink.is_drained(),
                        "AppleAudioSink offline drain timed out waiting for completion callbacks"
                    );
                }
            }
            *signaled = false;
        }

        let callback_frames = sink.rendered_source_frames();
        assert!(wakes.load(Ordering::Acquire) > 0);
        sink.stop_and_release();

        let (active_span, estimated_hz) = match first_active {
            Some(start) if last_active > start + 200 => {
                let span = last_active - start + 1;
                let margin = span / 6;
                let interior = &rendered_samples[start + margin..=last_active - margin];
                (span, estimate_zero_crossing_hz(interior, SAMPLE_RATE))
            }
            _ => (0, 0.0),
        };
        OfflineRenderSummary {
            peak,
            active_span,
            callback_frames,
            estimated_hz,
        }
    }

    #[test]
    fn real_apple_audio_sink_offline_scales_duration_preserves_pitch_and_handles_flush() {
        let source_frames = 24_000; // 0.5 s @ 48 kHz
        let r1 = run_real_apple_sink_offline(source_frames, 1.0);
        let r2 = run_real_apple_sink_offline(source_frames, 2.0);

        assert!(
            r1.peak > 0.15,
            "1.0x offline render was silent (peak={})",
            r1.peak
        );
        assert!(
            r2.peak > 0.15,
            "2.0x offline render was silent (peak={})",
            r2.peak
        );
        assert_eq!(r1.callback_frames, source_frames as u64);
        assert_eq!(r2.callback_frames, source_frames as u64);

        let ratio = r1.active_span as f64 / r2.active_span.max(1) as f64;
        assert!(
            (1.7..=2.3).contains(&ratio),
            "expected ~2.0x frame span ratio between 1.0x ({}) and 2.0x ({}), got {ratio:.2}",
            r1.active_span,
            r2.active_span
        );
        assert!(
            (410.0..=470.0).contains(&r1.estimated_hz),
            "1.0x output frequency expected ~440 Hz, got {:.1} Hz",
            r1.estimated_hz
        );
        assert!(
            (410.0..=470.0).contains(&r2.estimated_hz),
            "2.0x pitch-preserved output frequency expected ~440 Hz (not 880 Hz), got {:.1} Hz",
            r2.estimated_hz
        );

        // Verify flush_and_reset_frames invalidates stale in-flight buffer completions.
        let rendered_frames = RenderedFrameCounter::new(0);
        let mut sink = AppleAudioSink::new_manual_rendering(
            SinkFormat {
                sample_rate: 48_000,
                channels: 2,
            },
            1.0,
            1024,
            Arc::clone(&rendered_frames),
            Arc::new(|| {}),
        )
        .expect("create offline sink for flush test");
        sink.start_manual_playback();
        let chunk = vec![0.25f32; 2048 * 2];
        assert_eq!(sink.write_interleaved(&chunk).expect("write"), 2048);
        sink.flush_and_reset_frames(9_600);
        let _ = sink.render_offline_chunk(1024);
        assert_eq!(sink.rendered_source_frames(), 9_600);
        sink.stop_and_release();
    }

    #[test]
    fn real_apple_audio_sink_accepts_two_seconds_of_small_packets_before_backpressure() {
        const SAMPLE_RATE: u32 = 48_000;
        let rendered_frames = RenderedFrameCounter::new(0);
        let mut sink = AppleAudioSink::new_manual_rendering(
            SinkFormat {
                sample_rate: SAMPLE_RATE,
                channels: 2,
            },
            3.0,
            1024,
            rendered_frames,
            Arc::new(|| {}),
        )
        .expect("create offline sink for backpressure cap test");
        sink.start_manual_playback();

        // Feed 960-frame Opus-sized chunks without rendering until backpressure triggers.
        let small_pkt = vec![0.1f32; 960 * 2];
        let mut accepted_frames = 0usize;
        for _ in 0..200 {
            let wrote = sink.write_interleaved(&small_pkt).expect("write");
            if wrote == 0 {
                break;
            }
            accepted_frames += wrote;
        }
        let cap = (SAMPLE_RATE as usize) * MAX_INFLIGHT_SOURCE_SECS;
        assert_eq!(
            accepted_frames, cap,
            "expected exact {cap} source frames buffered before backpressure (never exceeding 2s cap), got {accepted_frames}"
        );
        sink.stop_and_release();
    }
}
