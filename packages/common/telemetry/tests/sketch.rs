//! Log-linear sketch accuracy and merge laws, and the Tier-A frame fold.

use telemetry::{
    BUCKETS, Batch, FRAME_INTERACTION_EDGE, FrameRecord, LogLinearSketch, MAX_OPEN_WINDOWS,
    MAX_RELATIVE_ERROR_PPM, PruneConfig, PruneTier, TierAPruner, bucket_bounds, bucket_midpoint,
    bucket_of, splitmix64,
};

#[test]
fn buckets_are_exact_below_128_and_log_linear_above() {
    for (value, bucket) in [
        (0u32, 0u16),
        (127, 127),
        (128, 128),
        (129, 128),
        (130, 129),
        (255, 191),
        (256, 192),
        ((1 << 26) - 1, 1343),
        (1 << 26, 1344),
        (u32::MAX, 1344),
    ] {
        assert_eq!(bucket_of(value), bucket, "value {value}");
    }
    assert_eq!(BUCKETS, 1345);
    assert_eq!(MAX_RELATIVE_ERROR_PPM, 7_812);
}

#[test]
fn bucket_midpoints_stay_within_0_78125_percent() {
    let check = |value: u32| {
        let bucket = bucket_of(value);
        let (low, high) = bucket_bounds(bucket);
        assert!(
            low <= value && value < high,
            "value {value} outside bucket {bucket}"
        );
        let error = u64::from(bucket_midpoint(bucket).abs_diff(value));
        // error / value <= 1 / 128
        assert!(
            error * 128 <= u64::from(value),
            "value {value} error {error}"
        );
    };
    (0..(1u32 << 20)).for_each(check);
    let mut value = 1u32 << 20;
    while value < (1 << 26) {
        check(value);
        check(value - 1);
        value += 997;
    }
}

fn samples(seed: u64, n: usize) -> Vec<u32> {
    let mut state = seed;
    (0..n)
        .map(|_| {
            state = splitmix64(state);
            // A long-tailed spread from 1 µs to about 16 s.
            let exponent = (state % 24) as u32;
            let mantissa = (state >> 32) as u32 & ((1 << exponent) - 1).max(1);
            (1u32 << exponent).saturating_add(mantissa)
        })
        .collect()
}

fn sketch_of(values: &[u32]) -> LogLinearSketch {
    let mut sketch = LogLinearSketch::default();
    values.iter().for_each(|value| sketch.record(*value));
    sketch
}

#[test]
fn quantiles_match_exact_ranks_within_0_8_percent() {
    let mut values = samples(7, 100_000);
    let sketch = sketch_of(&values);
    values.sort_unstable();
    for ppm in [1, 500_000, 900_000, 950_000, 990_000, 999_000, 1_000_000] {
        let rank = (values.len() as u64 * ppm as u64)
            .div_ceil(1_000_000)
            .max(1) as usize;
        let exact = values[rank - 1];
        let estimate = sketch.quantile_ppm(ppm).unwrap();
        let error = u64::from(estimate.abs_diff(exact));
        assert!(
            error * 1000 <= u64::from(exact) * 8,
            "ppm {ppm}: exact {exact} estimate {estimate}"
        );
    }
    assert_eq!(sketch.count(), 100_000);
    assert_eq!(sketch.min(), values[0]);
    assert_eq!(sketch.max(), *values.last().unwrap());
    assert_eq!(
        sketch.sum(),
        values.iter().map(|v| u64::from(*v)).sum::<u64>()
    );
}

#[test]
fn merge_is_commutative_associative_and_equals_one_sketch_of_all_values() {
    let parts = [samples(1, 3_000), samples(2, 10), samples(3, 7_000)];
    let [a, b, c] = parts.each_ref().map(|values| sketch_of(values));
    let merged = |order: [&LogLinearSketch; 3]| {
        let mut out = LogLinearSketch::default();
        order.iter().for_each(|sketch| out.merge(sketch));
        out
    };
    let left = {
        let mut ab = a.clone();
        ab.merge(&b);
        ab.merge(&c);
        ab
    };
    let right = {
        let mut bc = b.clone();
        bc.merge(&c);
        let mut out = a.clone();
        out.merge(&bc);
        out
    };
    let all: Vec<u32> = parts.concat();
    assert_eq!(left, right);
    assert_eq!(left, merged([&c, &a, &b]));
    assert_eq!(left, sketch_of(&all));
    let mut with_empty = left.clone();
    with_empty.merge(&LogLinearSketch::default());
    assert_eq!(with_empty, left);
}

#[test]
fn empty_overflow_and_decoded_sketches() {
    let empty = LogLinearSketch::default();
    assert_eq!(empty.quantile_ppm(500_000), None);
    let sketch = sketch_of(&[5, u32::MAX]);
    assert_eq!(sketch.quantile_ppm(1_000_000), Some(u32::MAX));
    assert_eq!(sketch.quantile_ppm(1), Some(5));
    let rebuilt = LogLinearSketch::from_parts(2, sketch.sum(), 5, u32::MAX, sketch.bins().to_vec());
    assert_eq!(rebuilt.as_ref(), Some(&sketch));
    for bins in [
        vec![(5, 1), (5, 1)],
        vec![(9, 1), (5, 1)],
        vec![(5, 1)],
        vec![(5, 1), (2_000, 1)],
    ] {
        assert_eq!(LogLinearSketch::from_parts(2, 0, 0, 1, bins), None);
    }
}

fn frame(scope: u32, mono_us: u64, total_us: u32) -> FrameRecord {
    FrameRecord {
        mono_us,
        window_scope: scope,
        total_us,
        ..FrameRecord::default()
    }
}

#[test]
fn tier_a_keeps_outliers_and_folds_regular_frames() {
    let pruner = TierAPruner::new(PruneConfig::default());
    for (frame, outlier) in [
        (frame(1, 0, 16_666), false),
        (frame(1, 0, 16_667), true),
        (
            FrameRecord {
                input_to_frame_us: 33_334,
                ..frame(1, 0, 1)
            },
            true,
        ),
        (
            FrameRecord {
                input_to_frame_us: 33_333,
                ..frame(1, 0, 1)
            },
            false,
        ),
        (
            FrameRecord {
                layers_demoted: 1,
                ..frame(1, 0, 1)
            },
            true,
        ),
        (
            FrameRecord {
                flags: FRAME_INTERACTION_EDGE,
                ..frame(1, 0, 1)
            },
            true,
        ),
    ] {
        assert_eq!(pruner.is_outlier(&frame), outlier, "{frame:?}");
    }
}

#[test]
fn tier_a_windows_close_on_slice_change_on_the_window_limit_and_on_flush() {
    let mut pruner = TierAPruner::new(PruneConfig {
        slow_frame_budget_us: 16_667,
        window_us: 10_000_000,
    });
    let mut batch = Batch {
        frames: vec![
            frame(1, 1_000, 900),
            frame(1, 9_999_999, 20_000),
            frame(1, 10_000_000, 800),
        ],
        ..Batch::default()
    };
    pruner.process(PruneTier::TierA, &mut batch);
    assert_eq!(batch.frames.len(), 1);
    assert_eq!(batch.sketches.len(), 1);
    let first = &batch.sketches[0];
    assert_eq!(
        (first.frames, first.first_mono_us, first.last_mono_us),
        (2, 1_000, 9_999_999)
    );
    assert_eq!(first.metrics[0].quantile_ppm(1_000_000), Some(20_000));

    let mut batch = Batch {
        frames: (2..2 + MAX_OPEN_WINDOWS as u32)
            .map(|scope| frame(scope, 10_000_001, 100))
            .collect(),
        ..Batch::default()
    };
    pruner.process(PruneTier::TierA, &mut batch);
    // Window 1 is the oldest when the fifth window opens.
    assert_eq!(
        batch
            .sketches
            .iter()
            .map(|s| s.window_scope)
            .collect::<Vec<_>>(),
        [1]
    );
    assert!(batch.frames.is_empty());

    let mut tail = Vec::new();
    pruner.flush_into(&mut tail);
    assert_eq!(tail.len(), MAX_OPEN_WINDOWS);
    assert_eq!(
        tail.iter().map(|s| s.frames).sum::<u64>(),
        MAX_OPEN_WINDOWS as u64
    );
}
