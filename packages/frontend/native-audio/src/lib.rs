//! Shared native streaming audio playback and waveform probing crate (`affine-native-audio`).
//!
//! Designed exclusively for native app hosts (`hosts/desktop` on macOS and `hosts/ios`) so
//! Web Wasm, Linux desktop, and Android builds incur zero audio codec dependency bloat.

#![cfg(not(target_arch = "wasm32"))]

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple_sink;
#[cfg(test)]
mod codec_edge_tests;
#[cfg(test)]
mod concurrency_tests;
mod decode_stream;
mod engine;
mod opus_decoder;
mod sink;
#[cfg(test)]
mod test_fixtures;
#[cfg(test)]
mod tests;
mod waveform;

#[cfg(any(target_os = "macos", target_os = "ios"))]
use std::sync::Arc;

pub use blocksuite_editor::block_flow::{AudioPlaybackHost, register_audio_playback_host};
pub use decode_stream::{OpenedAudioStream, ProbeOutput, clamp_pcm_in_place, probe_audio_bytes};
pub use engine::{ActiveListener, MAX_AUDIO_PROBES, MAX_INFLIGHT_PROBES, NativeAudioHost};
pub use opus_decoder::{OPUS_SAMPLE_RATE, OPUS_SEEK_PREROLL_FRAMES};
pub use sink::{PcmSink, PcmSinkFactory, RenderedFrameCounter, SinkEvent, SinkFormat};
pub use waveform::{MAX_PROBE_SCRATCH_BYTES, StreamingWaveform, WAVEFORM_POINTS};

/// Construct the native Apple (`AVAudioEngine`) [`AudioPlaybackHost`] for macOS and iOS hosts.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn desktop_audio_host() -> Arc<dyn AudioPlaybackHost> {
    apple_audio_host()
}

/// Construct the native Apple engine with its session hooks for hosts that use them (iOS).
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn apple_audio_host() -> Arc<NativeAudioHost> {
    NativeAudioHost::new(Arc::new(apple_sink::AppleSinkFactory))
}
