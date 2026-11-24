# Working in `packages/frontend/native-audio/` (for agents)

`affine-native-audio` provides shared native streaming audio probing, waveform extraction, and playback for native app hosts (`hosts/desktop` on macOS and `hosts/ios`).

## Hard boundaries

- **Zero bloat in Wasm, Linux desktop, and mobile Android builds**: Only native app hosts depend on `affine-native-audio` (`hosts/desktop` under `cfg(target_os = "macos")`, and `hosts/ios`, which registers the engine only on iOS). The crate compiles empty on `wasm32` (`#![cfg(not(target_arch = "wasm32"))]`) and stays out of `default-members` in `packages/frontend/Cargo.toml`. `packages/frontend/scripts/check-invariants.sh` enforces zero references in `affine-web-desktop-host`, `affine-web-search-worker`, `playground`, `affine-desktop`, `affine-mobile`, and `affine-android-host`.

- **Single-pipeline decode**: All container demuxing (including Ogg and WebM) and seeking go through `symphonia` (`default-features = false`, explicit allowlist features `mp3`, `aac`, `isomp4`, `flac`, `wav`, `pcm`, `ogg`, `vorbis`, `mkv`, `opt-simd`). Opus decoding uses a single custom `CODEC_TYPE_OPUS` `symphonia::core::codecs::Decoder` backed by C-free, FFI-free `opus-pure` (`=0.2.6`, BSD-3-Clause, derived from Xiph.Org `libopus`), restricted to channel mapping family 0 (mono or stereo) with 80 ms seek pre-roll, `OpusHead.pre_skip` trimming inside the decoder, container `time_base` conversion for seeking (handling both Ogg `1/48000` and WebM `1/1000`), and unified `[-1.0, 1.0]` output clamping before `PcmSink`. Known minor `symphonia` codec-boundary differences vs browsers: M4A/AAC keeps 1024 leading priming frames (no `elst` edit-list trim), WebM/Opus keeps up to one trailing packet and seeks at +/- 1 ms container precision, Ogg Vorbis post-seek first packet varies by 120-1024 frames, and MP3 seek-to-0 drops 47 leading audio frames.

- **Bounded O(1) memory**: Never materialize full-track PCM. Waveform probing extracts channel 0 only in a single streaming pass with 128 KiB fixed waveform bins plus single-packet decode scratch (typically `<= 256 KiB`, and `<= 512 KiB` for full 8192-frame stereo FLAC packets) into 1000 normalized points. Playback coalesces small decoded packets to `>= 2048` frames (except at EOF) and streams them into `PcmSink` under bounded in-flight backpressure (`2 * sample_rate` source frames, ~750 KiB at 48 kHz stereo) while holding only `Arc<Vec<u8>>` clones with zero byte copies. In-flight probes are capped at `MAX_INFLIGHT_PROBES = 32` (excess requests wake via `retry_scopes` without retaining source bytes).

- **Settled probe caches**. Each cache keeps up to `MAX_AUDIO_PROBES = 256` entries in least recently used order.
  The scope cache checks the resource key and MIME type.
  On a scope miss, the engine can reuse a shared result for the same live buffer and MIME type.

  The probe worker hashes all bytes outside the engine lock with two 64-bit hash states.
  The shared cache key includes both hashes, the byte length, and the MIME type.
  The shared cache keeps only a `Weak` reference to the audio bytes.
  The worker checks the shared cache before it decodes. The shared cache holds only `Ready` results.

  Scope release clears local entries and cancels local probes.
  The scope cache holds all `Failed` results. Reopening the document or invalidating the resource retries a failed probe.
  Invalidation removes the shared digest of a local entry and shared hints for its source ID and content hash.
  Call `invalidate` before replacing bytes under the same resource key in a scope.

- **UI thread non-blocking, zero idle threads, and panic isolation**: All `AudioPlaybackHost` methods return in O(1) without waiting on decode locks. At most one serialized playback worker thread (guaranteeing peak live sinks `<= 1`) and one serial cancellable probe thread run when active. When idle or paused, the engine stops the audio sink and releases the audio device. Both worker threads isolate panics with `catch_unwind` and RAII exit guards using non-poisoning `parking_lot::Mutex` locks, mapping internal errors to fixed short UI messages while logging details.
- **Host session hooks**: The playback worker thread calls the listener of `NativeAudioHost::set_active_listener` with `true` before it opens its first sink. It calls the listener with `false` after it released its last sink and found no queued playback. A switch between blocks reports nothing. The listener never runs under the engine lock. Only a new listener that a host sets while playback runs gets one `true` on the thread that sets it.
- **Listener safety and lifecycle pauses**: The engine catches a panic of the listener and logs it. A listener never calls `set_active_listener`, because that call waits for the lock that the listener runs under. The method `NativeAudioHost::pause_active_for_lifecycle` pauses the playing block for system lifecycle events and wakes its scope. A playback that arrives before the worker released the paused sink still gets `false` and then `true`. Thus the host configures its session again.
- **Generation and position invariants**: Every async callback (completion, device configuration change, decode error) checks the active generation and `AudioPlaybackKey`. Playback position comes from source-domain rendered frames reported upstream of time-pitch scaling via a shared atomic counter, never wall-clock multiplication. Directed `notify_audio_wakeup(Some(scope_id))` fires only on state transitions.
- **Unsafe isolation**: All Objective-C `AVAudioEngine` calls stay in `src/apple_sink.rs` (`cfg(any(target_os = "macos", target_os = "ios"))`) with explicit `// SAFETY:` comments and `objc2::rc::autoreleasepool` wrappers. Never leak `unsafe` into `hosts/desktop`.
- **Deterministic synthetic test fixtures**: `src/test_fixtures.rs` contains programmatic WAV synthesis plus tiny lowercase-hex fixtures generated from pure mathematical sine and chord signals via `ffmpeg` (`libopus`, `libmp3lame`, `aac`) with full reproduction commands in comments. Never commit real audio recordings.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo clippy --locked -p affine-native-audio --all-targets -- -D warnings
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p affine-native-audio --lib
```
