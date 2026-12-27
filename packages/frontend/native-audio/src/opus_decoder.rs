//! Custom `symphonia` Opus decoder backed by C-free, FFI-free `opus-pure` (`=0.2.6`).
//!
//! Enforces RFC 7845 channel mapping family 0 (mono or stereo), `OpusHead.pre_skip` front trimming
//! (ignoring `symphonia-format-ogg` single-page `trim_start` artifacts), `packet.trim_end()`
//! tail trimming, and explicit `reset_state()` for 80 ms seek pre-roll.

use std::borrow::Cow;

use opus_pure::{MAX_PACKET_SAMPLES, OpusDecoder};
use symphonia::core::{
    audio::{AudioBuffer, AudioBufferRef, Channels, Signal, SignalSpec},
    codecs::{
        CODEC_TYPE_OPUS, CodecDescriptor, CodecParameters, Decoder, DecoderOptions, FinalizeResult,
    },
    errors::{Error as SymphoniaError, Result as SymphoniaResult},
    formats::Packet,
};

/// Opus always decodes internally at 48 kHz (RFC 6716 / RFC 7845).
pub const OPUS_SAMPLE_RATE: u32 = 48_000;
/// Minimum seek pre-roll required by RFC 7845 §4.6 (80 ms at 48 kHz = 3,840 samples).
pub const OPUS_SEEK_PREROLL_FRAMES: u64 = 3_840;

#[derive(Clone, Copy, Debug)]
struct OpusHeaderInfo {
    channels: usize,
    pre_skip: usize,
    output_gain: f32,
}

fn parse_opus_header(params: &CodecParameters) -> SymphoniaResult<OpusHeaderInfo> {
    if let Some(extra) = params.extra_data.as_deref()
        && extra.len() >= 19
        && &extra[..8] == b"OpusHead"
    {
        let version = extra[8];
        if (version & 0xF0) != 0 {
            return Err(SymphoniaError::Unsupported(
                "unsupported OpusHead major version",
            ));
        }
        let channels = usize::from(extra[9]);
        let pre_skip = usize::from(u16::from_le_bytes([extra[10], extra[11]]));
        let output_gain_q8 = i16::from_le_bytes([extra[16], extra[17]]);
        let mapping_family = extra[18];
        if mapping_family != 0 || !(1..=2).contains(&channels) {
            return Err(SymphoniaError::Unsupported(
                "only Opus channel mapping family 0 (mono or stereo) is supported",
            ));
        }
        let output_gain = if output_gain_q8 == 0 {
            1.0
        } else {
            10.0f32.powf(f32::from(output_gain_q8) / (20.0 * 256.0))
        };
        return Ok(OpusHeaderInfo {
            channels,
            pre_skip,
            output_gain,
        });
    }

    let channels = params.channels.map(|c| c.count()).unwrap_or(2);
    if !(1..=2).contains(&channels) {
        return Err(SymphoniaError::Unsupported(
            "only mono or stereo Opus streams are supported",
        ));
    }
    Ok(OpusHeaderInfo {
        channels,
        pre_skip: params.delay.unwrap_or(0) as usize,
        output_gain: 1.0,
    })
}

/// Single-pipeline `symphonia` decoder for `CODEC_TYPE_OPUS` packets.
pub struct OpusSymphoniaDecoder {
    params: CodecParameters,
    decoder: OpusDecoder,
    channels: usize,
    pre_skip: usize,
    output_gain: f32,
    remaining_initial_skip: usize,
    consumed_zero_ts_skip: bool,
    interleaved_scratch: Vec<f32>,
    output_buf: AudioBuffer<f32>,
}

impl Decoder for OpusSymphoniaDecoder {
    fn try_new(params: &CodecParameters, _options: &DecoderOptions) -> SymphoniaResult<Self> {
        if params.codec != CODEC_TYPE_OPUS {
            return Err(SymphoniaError::Unsupported("not an Opus stream"));
        }
        let info = parse_opus_header(params)?;
        let decoder = OpusDecoder::new(OPUS_SAMPLE_RATE as i32, info.channels)
            .map_err(|_| SymphoniaError::DecodeError("failed to initialize Opus decoder"))?;

        let channel_mask = if info.channels == 1 {
            Channels::FRONT_LEFT
        } else {
            Channels::FRONT_LEFT | Channels::FRONT_RIGHT
        };
        let spec = SignalSpec::new(OPUS_SAMPLE_RATE, channel_mask);
        let output_buf = AudioBuffer::new(MAX_PACKET_SAMPLES as u64, spec);

        let mut normalized_params = params.clone();
        normalized_params.sample_rate = Some(OPUS_SAMPLE_RATE);
        normalized_params.channels = Some(channel_mask);

        Ok(Self {
            params: normalized_params,
            decoder,
            channels: info.channels,
            pre_skip: info.pre_skip,
            output_gain: info.output_gain,
            remaining_initial_skip: info.pre_skip,
            consumed_zero_ts_skip: true,
            interleaved_scratch: vec![0.0f32; MAX_PACKET_SAMPLES * info.channels],
            output_buf,
        })
    }

    fn supported_codecs() -> &'static [CodecDescriptor] {
        &[CodecDescriptor {
            codec: CODEC_TYPE_OPUS,
            short_name: "opus",
            long_name: "Opus (opus-pure)",
            inst_func: |params, opts| Ok(Box::new(Self::try_new(params, opts)?)),
        }]
    }

    fn reset(&mut self) {
        let _ = self.decoder.reset_state();
        self.remaining_initial_skip = 0;
        self.consumed_zero_ts_skip = false;
        self.output_buf.clear();
    }

    fn codec_params(&self) -> &CodecParameters {
        &self.params
    }

    fn decode(&mut self, packet: &Packet) -> SymphoniaResult<AudioBufferRef<'_>> {
        let data = packet.buf();
        if data.is_empty() {
            self.output_buf.clear();
            return Ok(AudioBufferRef::F32(Cow::Borrowed(&self.output_buf)));
        }

        let frames = self
            .decoder
            .decode(data, MAX_PACKET_SAMPLES, &mut self.interleaved_scratch)
            .map_err(|_| SymphoniaError::DecodeError("Opus packet decode failed"))?;

        // Ignore `packet.trim_start()` for Opus: on single-page Ogg streams, `symphonia-format-ogg`
        // populates `trim_start` with `page_dur - absgp` on re-read after seek instead of `pre_skip`.
        // Always trim strictly by `OpusHead.pre_skip` at stream start (`ts == 0`).
        if packet.ts() == 0 && !self.consumed_zero_ts_skip {
            self.remaining_initial_skip = self.pre_skip;
            self.consumed_zero_ts_skip = true;
        }
        let front_trim = if self.remaining_initial_skip > 0 {
            let skip = self.remaining_initial_skip.min(frames);
            self.remaining_initial_skip -= skip;
            skip
        } else {
            0
        };
        let end_trim = (packet.trim_end() as usize).min(frames.saturating_sub(front_trim));
        let keep = frames.saturating_sub(front_trim + end_trim);

        self.output_buf.clear();
        if keep == 0 {
            return Ok(AudioBufferRef::F32(Cow::Borrowed(&self.output_buf)));
        }
        self.output_buf.render_reserved(Some(keep));

        let gain = self.output_gain;
        if self.channels == 1 {
            let dst = self.output_buf.chan_mut(0);
            let src = &self.interleaved_scratch[front_trim..front_trim + keep];
            if (gain - 1.0).abs() < f32::EPSILON {
                dst[..keep].copy_from_slice(src);
            } else {
                for (d, &s) in dst[..keep].iter_mut().zip(src) {
                    *d = s * gain;
                }
            }
        } else {
            let mut planes = self.output_buf.planes_mut();
            let chans = planes.planes();
            let (left_slice, rest) = chans.split_at_mut(1);
            let left = &mut left_slice[0];
            let right = &mut rest[0];
            for i in 0..keep {
                let src_idx = (front_trim + i) * 2;
                let l = self.interleaved_scratch[src_idx];
                let r = self.interleaved_scratch[src_idx + 1];
                if (gain - 1.0).abs() < f32::EPSILON {
                    left[i] = l;
                    right[i] = r;
                } else {
                    left[i] = l * gain;
                    right[i] = r * gain;
                }
            }
        }

        Ok(AudioBufferRef::F32(Cow::Borrowed(&self.output_buf)))
    }

    fn finalize(&mut self) -> FinalizeResult {
        FinalizeResult::default()
    }

    fn last_decoded(&self) -> AudioBufferRef<'_> {
        AudioBufferRef::F32(Cow::Borrowed(&self.output_buf))
    }
}
