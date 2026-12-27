//! Single-pipeline `symphonia` demuxer, decoder, streaming waveform prober, and Opus seek pre-roll.

use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use blocksuite_editor::block_flow::AudioMetadata;
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{CODEC_TYPE_NULL, CODEC_TYPE_OPUS, CodecRegistry, Decoder, DecoderOptions},
    errors::Error as SymphoniaError,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    probe::Hint,
    units::{Time, TimeBase},
};

use crate::{
    opus_decoder::{OPUS_SAMPLE_RATE, OPUS_SEEK_PREROLL_FRAMES, OpusSymphoniaDecoder},
    sink::SinkFormat,
    waveform::StreamingWaveform,
};

/// Maximum consecutive packet `DecodeError`s tolerated before failing a stream.
const MAX_CONSECUTIVE_DECODE_ERRORS: usize = 16;

/// Zero-copy `MediaSource` backed directly by a shared `Arc<Vec<u8>>`.
struct ArcMediaSource {
    bytes: Arc<Vec<u8>>,
    pos: usize,
}

impl ArcMediaSource {
    fn new(bytes: Arc<Vec<u8>>) -> Self {
        Self { bytes, pos: 0 }
    }
}

impl Read for ArcMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.bytes.len() {
            return Ok(0);
        }
        let avail = &self.bytes[self.pos..];
        let n = avail.len().min(buf.len());
        buf[..n].copy_from_slice(&avail[..n]);
        self.pos += n;
        Ok(n)
    }
}

impl Seek for ArcMediaSource {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let len = self.bytes.len() as i64;
        let next = match style {
            SeekFrom::Start(offset) => offset as i64,
            SeekFrom::End(offset) => len.saturating_add(offset),
            SeekFrom::Current(offset) => (self.pos as i64).saturating_add(offset),
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start of audio stream",
            ));
        }
        self.pos = (next as usize).min(self.bytes.len());
        Ok(self.pos as u64)
    }
}

impl MediaSource for ArcMediaSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.bytes.len() as u64)
    }
}

fn build_codec_registry() -> CodecRegistry {
    let mut registry = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut registry);
    registry.register_all::<OpusSymphoniaDecoder>();
    registry
}

fn hint_from_mime(mime_type: &str) -> Hint {
    let mut hint = Hint::new();
    let lower = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let ext = match lower.as_str() {
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        "audio/ogg" | "audio/opus" | "application/ogg" => Some("ogg"),
        "audio/webm" | "video/webm" => Some("webm"),
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" | "audio/aac" => Some("m4a"),
        "audio/flac" | "audio/x-flac" => Some("flac"),
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
        _ => None,
    };
    if let Some(ext) = ext {
        hint.with_extension(ext);
    }
    if !lower.is_empty() {
        hint.mime_type(&lower);
    }
    hint
}

/// Extract `pre_skip` from an RFC 7845 `OpusHead` extra-data block, if present.
fn opus_preskip_from_extra(extra: Option<&[u8]>, fallback_delay: Option<u32>) -> u64 {
    if let Some(data) = extra
        && data.len() >= 19
        && &data[..8] == b"OpusHead"
    {
        return u64::from(u16::from_le_bytes([data[10], data[11]]));
    }
    u64::from(fallback_delay.unwrap_or(0))
}

/// Active single-pipeline audio decoder for streaming playback or probing.
pub struct OpenedAudioStream {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    sink_format: SinkFormat,
    time_base: Option<TimeBase>,
    is_opus: bool,
    is_opus_48k_timebase: bool,
    opus_pre_skip: u64,
    opus_container_delay_shift: u64,
    opus_exact_frames: Option<u64>,
    opus_emitted_frames: u64,
    consecutive_decode_errors: usize,
    sample_buf: Option<SampleBuffer<f32>>,
    pending_interleaved: Vec<f32>,
}

impl OpenedAudioStream {
    pub fn open(bytes: Arc<Vec<u8>>, mime_type: &str) -> Result<Self, String> {
        if bytes.is_empty() {
            return Err("empty audio blob".to_string());
        }
        let mss = MediaSourceStream::new(Box::new(ArcMediaSource::new(bytes)), Default::default());
        let hint = hint_from_mime(mime_type);
        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )
            .map_err(|err| format!("unsupported or corrupt audio container: {err}"))?;

        let format = probed.format;
        let track = format
            .default_track()
            .or_else(|| {
                format
                    .tracks()
                    .iter()
                    .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            })
            .ok_or_else(|| "no playable audio track found".to_string())?;

        let track_id = track.id;
        let codec_params = track.codec_params.clone();
        let time_base = codec_params.time_base;
        let is_opus = codec_params.codec == CODEC_TYPE_OPUS;
        // Ogg Opus uses a 1/48000 sample-domain time base. WebM/MKV Opus uses milliseconds (1/1000).
        // Only apply Ogg-specific `n_frames - pre_skip` truncation and delay shift at 1/48000.
        let is_opus_48k_timebase =
            is_opus && time_base.is_some_and(|tb| tb.numer == 1 && tb.denom == OPUS_SAMPLE_RATE);
        let opus_pre_skip = if is_opus {
            opus_preskip_from_extra(codec_params.extra_data.as_deref(), codec_params.delay)
        } else {
            0
        };
        // On single-page Ogg Opus streams, `symphonia-format-ogg` overwrites `codec_params.delay`
        // with `page_dur - absgp` and shifts packet timestamps left by that amount.
        let opus_container_delay_shift = if is_opus_48k_timebase {
            match codec_params.delay.map(u64::from) {
                Some(d) if d != opus_pre_skip => d,
                _ => 0,
            }
        } else {
            0
        };
        let opus_exact_frames = if is_opus_48k_timebase {
            codec_params
                .n_frames
                .map(|n| n.saturating_sub(opus_pre_skip))
        } else {
            None
        };

        let registry = build_codec_registry();
        let decoder = registry
            .make(&codec_params, &DecoderOptions::default())
            .map_err(|err| format!("unsupported audio codec: {err}"))?;

        let resolved_params = decoder.codec_params();
        let header_sample_rate = if is_opus {
            Some(OPUS_SAMPLE_RATE)
        } else {
            resolved_params
                .sample_rate
                .or(codec_params.sample_rate)
                .filter(|&r| r > 0)
        };
        let header_channels = resolved_params
            .channels
            .or(codec_params.channels)
            .map(|c| c.count());

        if let Some(ch) = header_channels
            && !(1..=2).contains(&ch)
        {
            return Err("unsupported audio channel layout".to_string());
        }

        let mut stream = Self {
            format,
            decoder,
            track_id,
            sink_format: SinkFormat {
                sample_rate: header_sample_rate.unwrap_or(0),
                channels: header_channels.unwrap_or(0) as u16,
            },
            time_base,
            is_opus,
            is_opus_48k_timebase,
            opus_pre_skip,
            opus_container_delay_shift,
            opus_exact_frames,
            opus_emitted_frames: 0,
            consecutive_decode_errors: 0,
            sample_buf: None,
            pending_interleaved: Vec::new(),
        };

        // Containers such as M4A/AAC may omit channel layout or sample rate until the first frame.
        if stream.sink_format.sample_rate == 0 || stream.sink_format.channels == 0 {
            let mut first_pkt = Vec::new();
            let decoded_any = stream.decode_one_packet_raw(&mut first_pkt)?;
            if decoded_any.is_none()
                || stream.sink_format.sample_rate == 0
                || !(1..=2).contains(&stream.sink_format.channels)
            {
                return Err("unsupported audio stream format".to_string());
            }
            stream.pending_interleaved = first_pkt;
        }

        Ok(stream)
    }

    pub fn format(&self) -> SinkFormat {
        self.sink_format
    }

    /// Convert a decoded sample-domain frame index into the container's `time_base` units.
    fn frame_to_container_ts(&self, frame: u64) -> u64 {
        let sr = u64::from(self.sink_format.sample_rate.max(1));
        match self.time_base {
            Some(tb) if tb.numer == 1 && u64::from(tb.denom) == sr => frame,
            Some(tb) => {
                let secs = frame / sr;
                let frac = (frame % sr) as f64 / sr as f64;
                tb.calc_timestamp(Time::new(secs, frac))
            }
            None => frame,
        }
    }

    /// Convert a container timestamp in `time_base` units into the decoded output-frame timeline.
    fn container_ts_to_output_frame(&self, ts: u64) -> u64 {
        if self.is_opus_48k_timebase {
            return if ts == 0 {
                0
            } else {
                ts.saturating_add(self.opus_container_delay_shift)
                    .saturating_sub(self.opus_pre_skip)
            };
        }
        let sr = u64::from(self.sink_format.sample_rate.max(1));
        let raw_frame = match self.time_base {
            Some(tb) if tb.numer == 1 && u64::from(tb.denom) == sr => ts,
            Some(tb) => {
                let t = tb.calc_time(ts);
                ((t.seconds as f64 + t.frac) * sr as f64).round().max(0.0) as u64
            }
            None => ts,
        };
        if self.is_opus && ts > 0 {
            raw_frame.saturating_sub(self.opus_pre_skip)
        } else {
            raw_frame
        }
    }

    /// Seek to `target_frame` on the unified gapless output-frame timeline, applying at least
    /// 80 ms Opus pre-roll and explicit `decoder.reset()` before emitting PCM.
    pub fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, String> {
        let never_cancelled = AtomicBool::new(false);
        self.seek_to_frame_cancellable(target_frame, &never_cancelled)
    }

    /// Cancellable variant of [`Self::seek_to_frame`] that aborts pre-roll discard immediately
    /// when `cancel` is set.
    pub fn seek_to_frame_cancellable(
        &mut self,
        target_frame: u64,
        cancel: &AtomicBool,
    ) -> Result<u64, String> {
        self.pending_interleaved.clear();
        if cancel.load(Ordering::Acquire) {
            return Ok(target_frame);
        }

        let seek_ts = if self.is_opus_48k_timebase {
            target_frame
                .saturating_add(self.opus_pre_skip)
                .saturating_sub(self.opus_container_delay_shift)
                .saturating_sub(OPUS_SEEK_PREROLL_FRAMES)
        } else if self.is_opus {
            let preroll_frame = target_frame
                .saturating_add(self.opus_pre_skip)
                .saturating_sub(OPUS_SEEK_PREROLL_FRAMES);
            self.frame_to_container_ts(preroll_frame)
        } else {
            self.frame_to_container_ts(target_frame)
        };

        let seek_res = self.format.seek(
            SeekMode::Coarse,
            SeekTo::TimeStamp {
                ts: seek_ts,
                track_id: self.track_id,
            },
        );
        let actual_ts = match seek_res {
            Ok(seeked) => seeked.actual_ts,
            Err(_) => {
                let start = self
                    .format
                    .seek(
                        SeekMode::Coarse,
                        SeekTo::TimeStamp {
                            ts: 0,
                            track_id: self.track_id,
                        },
                    )
                    .map_err(|err| format!("seek failed: {err}"))?;
                start.actual_ts
            }
        };

        self.decoder.reset();

        let mut cursor = self.container_ts_to_output_frame(actual_ts);
        self.opus_emitted_frames = cursor;
        let channels = usize::from(self.sink_format.channels);
        let mut discard_buf = Vec::new();

        while cursor < target_frame {
            if cancel.load(Ordering::Acquire) {
                return Ok(target_frame);
            }
            discard_buf.clear();
            let Some((pkt_ts, frames)) = self.decode_one_packet_raw(&mut discard_buf)? else {
                self.opus_emitted_frames = target_frame;
                return Ok(target_frame);
            };
            if frames == 0 {
                continue;
            }
            let pkt_out_ts = self.container_ts_to_output_frame(pkt_ts);
            let pkt_start = if actual_ts > 0 && pkt_out_ts > cursor {
                pkt_out_ts
            } else {
                cursor
            };
            let pkt_end = pkt_start.saturating_add(frames as u64);
            if pkt_end <= target_frame {
                cursor = pkt_end;
                self.opus_emitted_frames = cursor;
                continue;
            }
            let skip_frames = target_frame.saturating_sub(pkt_start) as usize;
            let keep_start = skip_frames.saturating_mul(channels);
            if keep_start < discard_buf.len() {
                self.pending_interleaved
                    .extend_from_slice(&discard_buf[keep_start..]);
            }
            cursor = target_frame;
            self.opus_emitted_frames = pkt_end;
        }

        Ok(target_frame)
    }

    /// Decode the next chunk of interleaved `f32` PCM frames, clamped to `[-1.0, 1.0]`.
    ///
    /// Returns `Ok(true)` when `out` has samples, or `Ok(false)` at clean EOF.
    pub fn decode_next_clamped(&mut self, out: &mut Vec<f32>) -> Result<bool, String> {
        out.clear();
        if !self.pending_interleaved.is_empty() {
            std::mem::swap(out, &mut self.pending_interleaved);
            clamp_pcm_in_place(out);
            return Ok(true);
        }

        loop {
            match self.decode_one_packet_raw(out)? {
                Some((_, 0)) => continue,
                Some((_, _)) => {
                    clamp_pcm_in_place(out);
                    return Ok(true);
                }
                None => return Ok(false),
            }
        }
    }

    fn decode_one_packet_raw(
        &mut self,
        out: &mut Vec<f32>,
    ) -> Result<Option<(u64, usize)>, String> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(pkt) => pkt,
                Err(SymphoniaError::IoError(err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(SymphoniaError::ResetRequired) => {
                    return Err("unsupported chained or reset-required audio stream".to_string());
                }
                Err(err) => return Err(format!("audio demux error: {err}")),
            };

            if packet.track_id() != self.track_id {
                continue;
            }

            let pkt_ts = packet.ts();
            let decoded = match self.decoder.decode(&packet) {
                Ok(buf) => {
                    self.consecutive_decode_errors = 0;
                    buf
                }
                Err(SymphoniaError::DecodeError(msg)) => {
                    self.consecutive_decode_errors += 1;
                    log::warn!(
                        "skipping corrupt audio packet ({}/{}): {msg}",
                        self.consecutive_decode_errors,
                        MAX_CONSECUTIVE_DECODE_ERRORS
                    );
                    if self.consecutive_decode_errors >= MAX_CONSECUTIVE_DECODE_ERRORS {
                        return Err(format!("too many consecutive decode errors: {msg}"));
                    }
                    continue;
                }
                Err(SymphoniaError::IoError(err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(SymphoniaError::ResetRequired) => {
                    return Err("unsupported chained or reset-required audio stream".to_string());
                }
                Err(err) => return Err(format!("audio decode error: {err}")),
            };

            let mut frames = decoded.frames();
            if frames == 0 {
                return Ok(Some((pkt_ts, 0)));
            }

            let spec = *decoded.spec();
            let src_channels = spec.channels.count();
            if self.sink_format.sample_rate == 0 {
                self.sink_format.sample_rate = spec.rate;
            }
            if self.sink_format.channels == 0 {
                if !(1..=2).contains(&src_channels) {
                    return Err("unsupported audio channel layout".to_string());
                }
                self.sink_format.channels = src_channels as u16;
            }

            // Enforce RFC 7845 §4.4 exact end-trim on single-page Ogg Opus streams where
            // `symphonia-format-ogg` does not populate `packet.trim_end`.
            if let Some(exact_total) = self.opus_exact_frames {
                let remaining = exact_total.saturating_sub(self.opus_emitted_frames) as usize;
                if remaining == 0 {
                    return Ok(None);
                }
                frames = frames.min(remaining);
                self.opus_emitted_frames += frames as u64;
            }

            let channels = usize::from(self.sink_format.channels);
            let capacity = decoded.capacity() as u64;
            let sbuf = self
                .sample_buf
                .get_or_insert_with(|| SampleBuffer::new(capacity, spec));
            if sbuf.capacity() < decoded.frames() * src_channels {
                *sbuf = SampleBuffer::new(capacity.max(decoded.frames() as u64), spec);
            }
            sbuf.copy_interleaved_ref(decoded);
            let src = sbuf.samples();

            out.reserve(frames * channels);
            for frame_idx in 0..frames {
                let base = frame_idx * src_channels;
                for ch in 0..channels {
                    let s = src
                        .get(base + ch.min(src_channels.saturating_sub(1)))
                        .copied()
                        .unwrap_or(0.0);
                    out.push(s);
                }
            }
            return Ok(Some((pkt_ts, frames)));
        }
    }
    pub(crate) fn scratch_bytes(&self) -> usize {
        let sample_buf_bytes = self
            .sample_buf
            .as_ref()
            .map_or(0, |b| b.capacity() * std::mem::size_of::<f32>());
        sample_buf_bytes + self.pending_interleaved.capacity() * std::mem::size_of::<f32>()
    }
}

/// Unified PCM safety clamp right before samples enter the playback sink.
#[inline]
pub fn clamp_pcm_in_place(samples: &mut [f32]) {
    for s in samples.iter_mut() {
        *s = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }
}

/// Probe result with scratch memory diagnostics for testing O(1) bounds.
pub struct ProbeOutput {
    pub metadata: AudioMetadata,
    pub peak_scratch_bytes: usize,
    pub sample_rate: u32,
    pub total_frames: u64,
}

/// Single-pass streaming probe extracting exact decoded duration and 1000-point channel-0 waveform.
pub fn probe_audio_bytes(
    bytes: Arc<Vec<u8>>,
    mime_type: &str,
    cancel: &AtomicBool,
) -> Result<ProbeOutput, String> {
    let mut stream = OpenedAudioStream::open(bytes, mime_type)?;
    let sample_rate = stream.format().sample_rate;
    let channels = usize::from(stream.format().channels);
    let mut waveform = StreamingWaveform::new();
    let mut ch0_scratch = Vec::new();
    let mut packet_pcm = Vec::new();
    let mut peak_scratch_bytes = waveform.scratch_bytes() + stream.scratch_bytes();

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("audio probe cancelled".to_string());
        }
        packet_pcm.clear();
        let frames = if !stream.pending_interleaved.is_empty() {
            std::mem::swap(&mut packet_pcm, &mut stream.pending_interleaved);
            packet_pcm.len() / channels
        } else {
            let Some((_, f)) = stream.decode_one_packet_raw(&mut packet_pcm)? else {
                break;
            };
            f
        };
        if frames == 0 {
            continue;
        }
        ch0_scratch.clear();
        ch0_scratch.reserve(frames);
        if channels == 1 {
            ch0_scratch.extend_from_slice(&packet_pcm[..frames]);
        } else {
            for f in 0..frames {
                ch0_scratch.push(packet_pcm[f * channels]);
            }
        }
        waveform.push_channel0(&ch0_scratch);
        let current_scratch = waveform.scratch_bytes()
            + stream.scratch_bytes()
            + ch0_scratch.capacity() * std::mem::size_of::<f32>()
            + packet_pcm.capacity() * std::mem::size_of::<f32>();
        peak_scratch_bytes = peak_scratch_bytes.max(current_scratch);
    }

    let (total_frames, points) = waveform.finish();
    if total_frames == 0 {
        return Err("audio stream decoded zero frames".to_string());
    }
    let duration_secs = total_frames as f64 / f64::from(sample_rate);
    Ok(ProbeOutput {
        metadata: AudioMetadata {
            duration_secs,
            waveform: points,
        },
        peak_scratch_bytes,
        sample_rate,
        total_frames,
    })
}
