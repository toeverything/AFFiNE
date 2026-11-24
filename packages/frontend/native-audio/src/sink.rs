//! Platform-neutral PCM audio output sink contract for deterministic testing and native backends.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use parking_lot::Mutex;

/// Epoch-isolated rendered frame counter shared between the UI snapshot reader and [`PcmSink`].
///
/// Each [`Self::reset_to_new_epoch`] allocates a brand-new `Arc<AtomicU64>` so late realtime
/// completion callbacks from pre-flush buffers can only mutate the orphaned counter from their
/// own epoch and can never pollute post-seek playback positions. Realtime callbacks only hold
/// the inner `Arc<AtomicU64>` and never touch the mutex.
#[derive(Debug)]
pub struct RenderedFrameCounter {
    current: Mutex<Arc<AtomicU64>>,
}

impl RenderedFrameCounter {
    pub fn new(initial: u64) -> Arc<Self> {
        Arc::new(Self {
            current: Mutex::new(Arc::new(AtomicU64::new(initial))),
        })
    }

    pub fn current_atomic(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.current.lock())
    }

    pub fn load(&self) -> u64 {
        self.current.lock().load(Ordering::Acquire)
    }

    pub fn reset_to_new_epoch(&self, base_frame: u64) -> Arc<AtomicU64> {
        let next = Arc::new(AtomicU64::new(base_frame));
        *self.current.lock() = Arc::clone(&next);
        next
    }
}

/// Audio stream format negotiated between the decoder and the output sink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SinkFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

/// Asynchronous lifecycle events emitted by a [`PcmSink`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SinkEvent {
    /// Output hardware route or configuration changed (e.g. headphones unplugged).
    DeviceConfigChanged,
    /// Output backend encountered an unrecoverable playback error.
    PlaybackError(String),
}

/// Abstract audio output sink driven by the playback decode thread.
///
/// Position truth comes from source-domain frames rendered upstream of any time-pitch scaling,
/// reported atomically via the shared `rendered_frames` counter passed to [`PcmSinkFactory::create_sink`].
pub trait PcmSink: Send {
    fn format(&self) -> SinkFormat;

    /// Update playback rate (`0.5..=3.0`) without restarting decode or clearing buffered PCM.
    fn set_rate(&self, rate: f32);

    /// Enqueue interleaved `f32` frames (`frames * channels` samples) without blocking.
    ///
    /// Returns the number of **frames** accepted (`0` when the sink's bounded in-flight queue is full).
    fn write_interleaved(&mut self, samples: &[f32]) -> Result<usize, String>;

    /// Source-domain frames rendered upstream of time-pitch scaling (atomic, non-blocking).
    fn rendered_source_frames(&self) -> u64;

    /// Flush queued output buffers (e.g. on seek) and reset the rendered frame counter to `base_frame`.
    fn flush_and_reset_frames(&mut self, base_frame: u64);

    /// Notify the sink that decoding reached EOF so it can drain queued buffers.
    fn finish_input(&mut self);

    /// Whether all queued frames up to EOF have been rendered.
    fn is_drained(&self) -> bool;

    /// Stop rendering and release the underlying audio device immediately.
    fn stop_and_release(&mut self);
}

/// Factory that creates a [`PcmSink`] when playback starts and releases it when idle.
pub trait PcmSinkFactory: Send + Sync {
    fn create_sink(
        &self,
        format: SinkFormat,
        initial_rate: f32,
        rendered_frames: Arc<RenderedFrameCounter>,
        on_event: Arc<dyn Fn(SinkEvent) + Send + Sync>,
        on_wake_producer: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn PcmSink>, String>;
}
