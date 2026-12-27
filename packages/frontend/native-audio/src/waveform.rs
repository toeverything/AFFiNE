//! Streaming O(1)-memory channel-0 waveform accumulator matching AFFiNE `0.27.5` `audio-media.ts`.

use std::sync::Arc;

/// Output point count matching `audio-media.ts:434`.
pub const WAVEFORM_POINTS: usize = 1000;
/// Maximum fine bins kept in memory (`8192 * 16 B = 128 KiB <= 256 KiB`).
pub const MAX_FINE_BINS: usize = 8192;
/// Hard ceiling for temporary waveform scratch memory during probe.
pub const MAX_PROBE_SCRATCH_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Default)]
struct FineBin {
    abs_sum: f64,
    count: u64,
}

/// Single-pass streaming waveform accumulator with strictly O(1) memory (`<= 128 KiB`).
///
/// Only channel 0 samples are folded (`|x|` mean per bucket, then normalized by max to `[0.0, 1.0]`),
/// matching `packages/frontend/core/src/modules/media/entities/audio-media.ts:431-460`.
pub struct StreamingWaveform {
    bins: Vec<FineBin>,
    bin_width: u64,
    cur_sum: f64,
    cur_count: u64,
    total_frames: u64,
}

impl Default for StreamingWaveform {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamingWaveform {
    pub fn new() -> Self {
        Self {
            bins: Vec::with_capacity(MAX_FINE_BINS),
            bin_width: 1,
            cur_sum: 0.0,
            cur_count: 0,
            total_frames: 0,
        }
    }

    /// Peak scratch buffer memory allocated by this accumulator, in bytes.
    pub fn scratch_bytes(&self) -> usize {
        self.bins.capacity() * std::mem::size_of::<FineBin>()
    }

    /// Stream a chunk of channel-0 `f32` samples without materializing full PCM.
    pub fn push_channel0(&mut self, samples: &[f32]) {
        for &sample in samples {
            let amp = if sample.is_finite() {
                f64::from(sample.abs())
            } else {
                0.0
            };
            self.cur_sum += amp;
            self.cur_count += 1;
            self.total_frames += 1;

            if self.cur_count == self.bin_width {
                self.flush_current_bin();
            }
        }
    }

    fn flush_current_bin(&mut self) {
        if self.cur_count == 0 {
            return;
        }
        if self.bins.len() == MAX_FINE_BINS {
            self.compact_bins();
        }
        self.bins.push(FineBin {
            abs_sum: self.cur_sum,
            count: self.cur_count,
        });
        self.cur_sum = 0.0;
        self.cur_count = 0;
    }

    fn compact_bins(&mut self) {
        let pairs = self.bins.len() / 2;
        for i in 0..pairs {
            let a = self.bins[2 * i];
            let b = self.bins[2 * i + 1];
            self.bins[i] = FineBin {
                abs_sum: a.abs_sum + b.abs_sum,
                count: a.count + b.count,
            };
        }
        self.bins.truncate(pairs);
        self.bin_width = self.bin_width.saturating_mul(2);
    }

    /// Finalize into `(total_frames, normalized_1000_points)` in `[0.0, 1.0]`.
    pub fn finish(mut self) -> (u64, Arc<[f32]>) {
        if self.cur_count > 0 {
            if self.bins.len() == MAX_FINE_BINS {
                self.compact_bins();
            }
            self.bins.push(FineBin {
                abs_sum: self.cur_sum,
                count: self.cur_count,
            });
            self.cur_sum = 0.0;
            self.cur_count = 0;
        }

        let total = self.total_frames;
        if total == 0 || self.bins.is_empty() {
            return (0, Arc::from([]));
        }

        let mut raw = vec![0.0f32; WAVEFORM_POINTS];
        if total < WAVEFORM_POINTS as u64 {
            let n = self.bins.len();
            for (i, slot) in raw.iter_mut().enumerate() {
                let idx = (i * n) / WAVEFORM_POINTS;
                let bin = self.bins[idx.min(n - 1)];
                *slot = if bin.count > 0 {
                    (bin.abs_sum / bin.count as f64) as f32
                } else {
                    0.0
                };
            }
        } else {
            let mut sums = [0.0f64; WAVEFORM_POINTS];
            let mut counts = [0.0f64; WAVEFORM_POINTS];
            let bucket_span = total as f64 / WAVEFORM_POINTS as f64;
            let mut cursor = 0u64;

            for bin in &self.bins {
                if bin.count == 0 {
                    continue;
                }
                let bin_start = cursor as f64;
                let bin_end = (cursor + bin.count) as f64;
                let bin_len = bin.count as f64;
                let first_b = ((bin_start / bucket_span).floor() as usize).min(WAVEFORM_POINTS - 1);
                let last_b =
                    (((bin_end - 1e-9) / bucket_span).floor() as usize).min(WAVEFORM_POINTS - 1);

                for b in first_b..=last_b {
                    let b_start = b as f64 * bucket_span;
                    let b_end = (b + 1) as f64 * bucket_span;
                    let overlap = (bin_end.min(b_end) - bin_start.max(b_start)).max(0.0);
                    if overlap > 0.0 {
                        let frac = overlap / bin_len;
                        sums[b] += bin.abs_sum * frac;
                        counts[b] += overlap;
                    }
                }
                cursor += bin.count;
            }

            for i in 0..WAVEFORM_POINTS {
                raw[i] = if counts[i] > 0.0 {
                    (sums[i] / counts[i]) as f32
                } else {
                    0.0
                };
            }
        }

        let max_val = raw.iter().copied().fold(0.0f32, f32::max);
        if max_val > 0.0 {
            for v in &mut raw {
                *v = (*v / max_val).clamp(0.0, 1.0);
            }
        }

        (total, Arc::from(raw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Direct reference implementation of `audio-media.ts:431-460`.
    fn js_reference_waveform(channel0: &[f32]) -> Vec<f32> {
        let block_size = channel0.len() / WAVEFORM_POINTS;
        let mut out = Vec::with_capacity(WAVEFORM_POINTS);
        for i in 0..WAVEFORM_POINTS {
            let start = i * block_size;
            let end = start + block_size;
            let mut sum = 0.0f64;
            for &s in &channel0[start..end] {
                sum += f64::from(s.abs());
            }
            out.push((sum / block_size as f64) as f32);
        }
        let max_val = out.iter().copied().fold(0.0f32, f32::max);
        if max_val > 0.0 {
            for v in &mut out {
                *v /= max_val;
            }
        }
        out
    }

    #[test]
    fn streaming_waveform_matches_js_0275_algorithm_on_non_smooth_signal_within_o1_memory() {
        // 100,000 samples (~2.08 s @ 48 kHz) mixing silence, sharp impulses, and a chirp sweep.
        let total = 100_000usize;
        let mut signal = vec![0.0f32; total];
        for (i, slot) in signal.iter_mut().enumerate() {
            if i < 15_000 {
                *slot = 0.0; // leading silence
            } else if (20_000..22_000).contains(&i) {
                *slot = if i.is_multiple_of(2) { 0.95 } else { -0.95 }; // sharp burst
            } else if i == 35_000 || i == 35_001 {
                *slot = 1.0; // narrow impulse
            } else if i >= 50_000 {
                let t = (i - 50_000) as f32 / 50_000.0;
                let phase = 2.0 * std::f32::consts::PI * (120.0 + 1800.0 * t) * t;
                *slot = (0.2 + 0.6 * t) * phase.sin(); // amplitude + frequency sweep
            }
        }

        let reference = js_reference_waveform(&signal);
        let mut wf = StreamingWaveform::new();
        for chunk in signal.chunks(1024) {
            wf.push_channel0(chunk);
        }
        assert!(wf.scratch_bytes() <= MAX_PROBE_SCRATCH_BYTES);
        let (frames, streaming) = wf.finish();
        assert_eq!(frames, total as u64);
        assert_eq!(streaming.len(), WAVEFORM_POINTS);

        let max_diff = reference
            .iter()
            .zip(streaming.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_diff < 0.05,
            "streaming waveform diverged from JS 0.27.5 reference (max_diff={max_diff:.4})"
        );
    }

    #[test]
    fn streaming_waveform_stays_o1_memory_for_60s_at_48khz() {
        let mut wf = StreamingWaveform::new();
        assert!(wf.scratch_bytes() <= MAX_PROBE_SCRATCH_BYTES);

        let total_samples = 48_000 * 60;
        let mut chunk = vec![0.0f32; 4096];
        let mut written = 0usize;
        while written < total_samples {
            let n = (total_samples - written).min(chunk.len());
            for (j, slot) in chunk[..n].iter_mut().enumerate() {
                let idx = written + j;
                let ramp = idx as f32 / total_samples as f32;
                *slot = if idx.is_multiple_of(2) { ramp } else { -ramp };
            }
            wf.push_channel0(&chunk[..n]);
            written += n;
        }
        assert!(wf.scratch_bytes() <= MAX_PROBE_SCRATCH_BYTES);

        let (frames, points) = wf.finish();
        assert_eq!(frames, total_samples as u64);
        assert_eq!(points.len(), WAVEFORM_POINTS);
        assert!(points[0] < 0.01);
        assert!((points[WAVEFORM_POINTS - 1] - 1.0).abs() < 1e-4);
        assert!((points[WAVEFORM_POINTS / 2] - 0.5).abs() < 0.02);
    }
}
