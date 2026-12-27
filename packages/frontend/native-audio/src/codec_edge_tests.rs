//! Edge-case codec tests for WebM/Opus millisecond time bases, single-page Opus early seeks,
//! and `Error::DecodeError` skip-and-cap recovery.

use std::sync::{Arc, atomic::AtomicBool};

use opus_pure::{Application, OpusEncoder};

use crate::{
    WAVEFORM_POINTS,
    decode_stream::{OpenedAudioStream, probe_audio_bytes},
    test_fixtures::{LIBOPUS_FIXTURES, WEBM_OPUS_FIXTURE, webm_opus_two_tone_bytes, wrap_ogg_opus},
};

fn decode_all_interleaved(bytes: Arc<Vec<u8>>, mime_type: &str) -> (u16, Vec<f32>) {
    let mut stream = OpenedAudioStream::open(bytes, mime_type).expect("open stream");
    let channels = stream.format().channels;
    let mut out = Vec::new();
    let mut pkt = Vec::new();
    while stream.decode_next_clamped(&mut pkt).expect("decode packet") {
        out.extend_from_slice(&pkt);
    }
    (channels, out)
}

fn encode_opus_packets(packet_count: usize, freq_hz: f64) -> Vec<Vec<u8>> {
    const SR: usize = 48_000;
    const FRAME: usize = 960;
    let mut enc = OpusEncoder::new(SR as i32, 1, Application::Voip).expect("opus encoder");
    let mut pcm = vec![0.0f32; FRAME];
    let mut encoded = vec![0u8; 4000];
    let mut packets = Vec::with_capacity(packet_count);
    for p in 0..packet_count {
        for (i, slot) in pcm.iter_mut().enumerate() {
            let t = (p * FRAME + i) as f64 / SR as f64;
            *slot = (2.0 * std::f64::consts::PI * freq_hz * t).sin() as f32 * 0.45;
        }
        let n = enc
            .encode(&pcm, FRAME, &mut encoded)
            .expect("encode opus packet");
        packets.push(encoded[..n].to_vec());
    }
    packets
}

/// WebM/Opus uses a 1/1000 (ms) container time_base. Verify probe decodes the full 0.6 s
/// stream (no 56 ms truncation) and mid-stream seek lands accurately on the 48 kHz timeline.
#[test]
fn webm_opus_probe_full_duration_and_midstream_seek() {
    let bytes = Arc::new(WEBM_OPUS_FIXTURE.bytes());
    let cancel = AtomicBool::new(false);
    let probed = probe_audio_bytes(Arc::clone(&bytes), WEBM_OPUS_FIXTURE.mime_type, &cancel)
        .expect("probe webm opus");
    assert_eq!(probed.metadata.waveform.len(), WAVEFORM_POINTS);
    assert!(
        probed.total_frames >= WEBM_OPUS_FIXTURE.expected_frames,
        "WebM/Opus truncated: got {} frames, expected >= {}",
        probed.total_frames,
        WEBM_OPUS_FIXTURE.expected_frames
    );
    assert!(
        (probed.metadata.duration_secs - 0.6).abs() < 0.05,
        "WebM/Opus duration {:.3}s expected ~0.600s",
        probed.metadata.duration_secs
    );

    let (ch, full_pcm) = decode_all_interleaved(Arc::clone(&bytes), WEBM_OPUS_FIXTURE.mime_type);
    assert_eq!(ch, 1);
    let rms = (full_pcm.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>()
        / full_pcm.len().max(1) as f64)
        .sqrt() as f32;
    assert!(
        (rms - WEBM_OPUS_FIXTURE.expected_ch0_rms).abs() < 0.04,
        "WebM/Opus RMS {rms:.4} diverged from reference {:.4}",
        WEBM_OPUS_FIXTURE.expected_ch0_rms
    );

    let target_frame = 14_400u64; // 0.30 s (> 80 ms pre-roll)
    let mut stream =
        OpenedAudioStream::open(Arc::clone(&bytes), WEBM_OPUS_FIXTURE.mime_type).expect("open");
    assert_eq!(
        stream.seek_to_frame(target_frame).expect("seek"),
        target_frame
    );
    let mut seek_pcm = Vec::new();
    let mut pkt = Vec::new();
    while stream.decode_next_clamped(&mut pkt).expect("decode") {
        seek_pcm.extend_from_slice(&pkt);
    }
    let ref_slice = &full_pcm[target_frame as usize..];
    // WebM/Matroska stores block timestamps at 1 ms resolution (48 samples @ 48 kHz), so
    // mid-stream seek lands within +/- 1 ms (+/- 48 samples) of the full-decode timeline.
    let len_diff = seek_pcm.len().abs_diff(ref_slice.len());
    assert!(
        len_diff <= 96 && seek_pcm.len() >= 14_000,
        "WebM/Opus post-seek length off by {len_diff} samples (seek={}, ref={})",
        seek_pcm.len(),
        ref_slice.len()
    );
    let mut best_rmse = f64::MAX;
    let mut best_lag = 0isize;
    for lag in -64isize..=64isize {
        let (s_start, r_start) = if lag >= 0 {
            (lag as usize, 0usize)
        } else {
            (0usize, (-lag) as usize)
        };
        let cmp_len = (seek_pcm.len() - s_start).min(ref_slice.len() - r_start);
        let rmse = (seek_pcm[s_start..s_start + cmp_len]
            .iter()
            .zip(ref_slice[r_start..r_start + cmp_len].iter())
            .map(|(a, b)| f64::from(a - b).powi(2))
            .sum::<f64>()
            / cmp_len as f64)
            .sqrt();
        if rmse < best_rmse {
            best_rmse = rmse;
            best_lag = lag;
        }
    }
    assert!(
        best_rmse < 0.08 && best_lag.abs() <= 64,
        "WebM/Opus mid-stream seek diverged beyond 1 ms container precision (best_rmse={best_rmse:.4}, best_lag={best_lag})"
    );
}

#[test]
fn webm_opus_seek_decodes_the_tone_at_the_requested_position() {
    let bytes = Arc::new(webm_opus_two_tone_bytes());
    let mut stream = OpenedAudioStream::open(bytes, "audio/webm").expect("open WebM");
    let format = stream.format();
    assert_eq!(format.channels, 1);
    assert_eq!(format.sample_rate, 48_000);
    let window = format.sample_rate as usize / 10;

    for (target_frame, expected_hz) in [(12_000, 300.0), (64_800, 1_200.0)] {
        assert_eq!(
            stream.seek_to_frame(target_frame).expect("seek"),
            target_frame
        );
        let mut pcm = Vec::new();
        let mut packet = Vec::new();
        while pcm.len() < window {
            assert!(stream.decode_next_clamped(&mut packet).expect("decode"));
            pcm.extend_from_slice(&packet);
        }
        let (cos_sum, sin_sum, energy) = pcm[..window].iter().enumerate().fold(
            (0.0, 0.0, 0.0),
            |(cos_sum, sin_sum, energy), (index, &sample)| {
                let angle = std::f64::consts::TAU * expected_hz * index as f64
                    / f64::from(format.sample_rate);
                let (sin, cos) = angle.sin_cos();
                let sample = f64::from(sample);
                (
                    cos_sum + cos * sample,
                    sin_sum + sin * sample,
                    energy + sample * sample,
                )
            },
        );
        // The expected tone must account for more than half the signal energy.
        let tone_fraction =
            2.0 * (cos_sum * cos_sum + sin_sum * sin_sum) / (window as f64 * energy);
        assert!(
            tone_fraction > 0.5,
            "seek to frame {target_frame}: {expected_hz} Hz accounts for {tone_fraction:.3} of the signal"
        );
    }
}

/// Seeking early (`2400` < 80 ms pre-roll) on a single-page Ogg Opus stream re-reads the page
/// from `ts == 0` and trims strictly `OpusHead.pre_skip` (312), avoiding the 336-sample offset
/// caused by `symphonia-format-ogg` populating `packet.trim_start()` with `page_dur - absgp`.
#[test]
fn single_page_ogg_opus_early_seek_2400_avoids_336_sample_offset() {
    let fixture = &LIBOPUS_FIXTURES[2]; // celt stereo single-page fixture (440/660 Hz)
    let bytes = Arc::new(fixture.bytes());
    let (ch, full_pcm) = decode_all_interleaved(Arc::clone(&bytes), "audio/ogg");
    let ch_usize = usize::from(ch);

    let target_frame = 2_400u64;
    let mut stream = OpenedAudioStream::open(Arc::clone(&bytes), "audio/ogg").expect("open");
    assert_eq!(
        stream.seek_to_frame(target_frame).expect("seek 2400"),
        target_frame
    );
    let mut seek_pcm = Vec::new();
    let mut pkt = Vec::new();
    while stream.decode_next_clamped(&mut pkt).expect("decode") {
        seek_pcm.extend_from_slice(&pkt);
    }

    let ref_slice = &full_pcm[target_frame as usize * ch_usize..];
    assert_eq!(
        seek_pcm.len(),
        ref_slice.len(),
        "early seek 2400 length mismatch"
    );
    let rmse = (seek_pcm
        .iter()
        .zip(ref_slice.iter())
        .map(|(a, b)| f64::from(a - b).powi(2))
        .sum::<f64>()
        / ref_slice.len() as f64)
        .sqrt();
    let shift = 336 * ch_usize;
    let shifted_rmse = (seek_pcm[shift..]
        .iter()
        .zip(ref_slice[..ref_slice.len() - shift].iter())
        .map(|(a, b)| f64::from(a - b).powi(2))
        .sum::<f64>()
        / (ref_slice.len() - shift) as f64)
        .sqrt();
    assert!(
        rmse < 0.02 && rmse < shifted_rmse * 0.2,
        "single-page seek(2400) regressed (rmse={rmse:.4}, shifted_336_rmse={shifted_rmse:.4})"
    );
}

/// A single corrupt Opus packet inside a valid multi-page stream is skipped via
/// `Error::DecodeError`, yielding a successful probe with 960 fewer decoded frames.
#[test]
fn corrupt_single_opus_packet_is_skipped_without_failing_stream() {
    let clean_packets = encode_opus_packets(25, 440.0);
    let clean_ogg = Arc::new(wrap_ogg_opus(1, 312, 0, &clean_packets, 960));
    let cancel = AtomicBool::new(false);
    let clean_probed = probe_audio_bytes(clean_ogg, "audio/ogg", &cancel).expect("clean probe");

    let mut damaged_packets = clean_packets;
    // Invalid Opus code-3 packet (0x03 with 0 frame count / malformed TOC) triggers DecodeError.
    damaged_packets[10] = vec![0xFFu8, 0x00];
    let damaged_ogg = Arc::new(wrap_ogg_opus(1, 312, 0, &damaged_packets, 960));
    let damaged_probed =
        probe_audio_bytes(damaged_ogg, "audio/ogg", &cancel).expect("single bad packet skipped");

    assert_eq!(
        damaged_probed.total_frames + 960,
        clean_probed.total_frames,
        "expected exactly one 960-frame packet skipped (clean={}, damaged={})",
        clean_probed.total_frames,
        damaged_probed.total_frames
    );
}

/// Twenty consecutive corrupt Opus packets exceed `MAX_CONSECUTIVE_DECODE_ERRORS` (16) and
/// fail the stream cleanly.
#[test]
fn twenty_consecutive_corrupt_opus_packets_fail_stream() {
    let mut packets = encode_opus_packets(30, 440.0);
    for pkt in &mut packets[5..25] {
        *pkt = vec![0xFFu8, 0x00];
    }
    let ogg = Arc::new(wrap_ogg_opus(1, 312, 0, &packets, 960));
    let cancel = AtomicBool::new(false);
    let err = probe_audio_bytes(ogg, "audio/ogg", &cancel)
        .err()
        .expect("20 consecutive bad packets must fail");
    assert!(
        err.contains("consecutive decode errors"),
        "unexpected error: {err}"
    );
}
