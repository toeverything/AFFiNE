use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ops::Range;
use std::sync::Arc;

use smallvec::SmallVec;
use ui::{
    BaseDirection, Bounds, CaretAffinity, FontId, GlyphId, LineLayout, Pixels, ShapedGlyph,
    ShapedRun, WrapBoundary, WrappedLineLayout, point, px, reorder_line_visual_runs,
    resolve_paragraph_bidi_levels, size,
};
use unicode_segmentation::UnicodeSegmentation;

thread_local! {
    static THREAD_ALLOCS: Cell<usize> = const { Cell::new(0) };
}

struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL_ALLOC: CountingAlloc = CountingAlloc;

fn measure_allocs<R>(f: impl FnOnce() -> R) -> (R, usize) {
    let before = THREAD_ALLOCS.with(Cell::get);
    let result = f();
    let after = THREAD_ALLOCS.with(Cell::get);
    (result, after - before)
}

/// Builds a synthetic `LineLayout` with whole-paragraph UAX #9 reordering and
/// fixed per-grapheme width so bidi geometry tests are deterministic across platforms.
fn build_bidi_layout(text: &str, base: BaseDirection, glyph_w: f32) -> LineLayout {
    let visual_runs = reorder_line_visual_runs(text, base, 0..text.len());
    let mut runs = Vec::new();
    let mut x = 0.0_f32;
    for vrun in visual_runs {
        let slice = &text[vrun.byte_range.clone()];
        let mut graphemes: Vec<usize> = slice
            .grapheme_indices(true)
            .map(|(rel, _)| vrun.byte_range.start + rel)
            .collect();
        if vrun.bidi_level % 2 == 1 {
            graphemes.reverse();
        }
        let mut glyphs = Vec::with_capacity(graphemes.len());
        for byte_ix in graphemes {
            glyphs.push(ShapedGlyph {
                id: GlyphId(1),
                position: point(px(x), px(0.0)),
                index: byte_ix,
                is_emoji: false,
            });
            x += glyph_w;
        }
        runs.push(ShapedRun {
            font_id: FontId(0),
            glyphs,
            bidi_level: vrun.bidi_level,
        });
    }
    LineLayout {
        font_size: px(16.0),
        width: px(x),
        ascent: px(12.0),
        descent: px(4.0),
        runs,
        len: text.len(),
        base_direction: base,
    }
}

#[test]
fn bidi_line_layout_caret_hit_test_and_selection_rects() {
    let glyph_w = 10.0_f32;
    let cases: &[(&str, BaseDirection, bool)] = &[
        ("Hello world", BaseDirection::Ltr, false),
        ("مرحبا بالعالم", BaseDirection::Rtl, true),
        ("שלום עולם", BaseDirection::AutoFirstStrong, true),
        ("Hello سلام 123 world", BaseDirection::Ltr, false),
        ("A 👨‍👩‍👧‍👦 B", BaseDirection::Ltr, false),
    ];

    for &(text, base, expect_rtl_base) in cases {
        let (resolved_dir, levels) = resolve_paragraph_bidi_levels(text, base);
        assert_eq!(resolved_dir.is_rtl(), expect_rtl_base, "case={text:?}");
        assert_eq!(levels.len(), text.len(), "case={text:?}");

        let layout = build_bidi_layout(text, base, glyph_w);
        let grapheme_starts: Vec<usize> = text.grapheme_indices(true).map(|(ix, _)| ix).collect();

        // Round-trip caret_x_for_index <-> index_for_x on every grapheme cluster.
        for (g_ix, &byte_start) in grapheme_starts.iter().enumerate() {
            let byte_end = grapheme_starts.get(g_ix + 1).copied().unwrap_or(text.len());
            let lead_x = layout.caret_x_for_index(byte_start, CaretAffinity::Downstream);
            let trail_x = layout.caret_x_for_index(byte_end, CaretAffinity::Upstream);
            let is_rtl_cluster = (levels[byte_start] % 2) == 1;
            if is_rtl_cluster {
                assert!(
                    lead_x > trail_x,
                    "RTL cluster must place leading edge to the right of trailing edge: {text:?} @ {byte_start}"
                );
            } else {
                assert!(
                    trail_x > lead_x,
                    "LTR cluster must place trailing edge to the right of leading edge: {text:?} @ {byte_start}"
                );
            }
            let probe_lead = if is_rtl_cluster {
                lead_x - px(1.0)
            } else {
                lead_x + px(1.0)
            };
            assert_eq!(
                layout.index_for_x(probe_lead),
                (byte_start, CaretAffinity::Downstream),
                "lead hit-test mismatch for {text:?} @ {byte_start}"
            );
            let probe_trail = if is_rtl_cluster {
                trail_x + px(1.0)
            } else {
                trail_x - px(1.0)
            };
            assert_eq!(
                layout.index_for_x(probe_trail),
                (byte_end, CaretAffinity::Upstream),
                "trail hit-test mismatch for {text:?} @ {byte_end}"
            );
        }
    }

    // Cross-direction selection in "Hello سلام 123 world" produces disjoint visual rects.
    let mixed = "Hello سلام 123 world";
    let mixed_layout = build_bidi_layout(mixed, BaseDirection::Ltr, glyph_w);
    // Select "lo " (3..6) + first two Arabic letters "سل" (6..10):
    // Visual order is "Hello " | "123" | " " | "مالس" | " world", so "lo " and "سل" are disjoint.
    let rects = mixed_layout.selection_rects_for_range(3..10);
    assert_eq!(
        rects.len(),
        2,
        "mixed LTR/RTL selection should return 2 disjoint rectangles, got {rects:?}"
    );
    assert!((f32::from(rects[0].size.width) - 30.0).abs() < 1e-3);
    assert!((f32::from(rects[1].size.width) - 20.0).abs() < 1e-3);

    // Same-direction contiguous selection merges into a single rectangle.
    let ltr_rects = mixed_layout.selection_rects_for_range(0..5);
    assert_eq!(ltr_rects.len(), 1);
    assert!((f32::from(ltr_rects[0].size.width) - 50.0).abs() < 1e-3);

    // Emoji ZWJ interior byte offset snaps to the grapheme cluster boundary.
    let emoji = "A 👨‍👩‍👧‍👦 B";
    let emoji_layout = build_bidi_layout(emoji, BaseDirection::Ltr, glyph_w);
    let emoji_start = emoji.find('👨').unwrap();
    let x_start = emoji_layout.caret_x_for_index(emoji_start, CaretAffinity::Downstream);
    let x_interior = emoji_layout.caret_x_for_index(emoji_start + 4, CaretAffinity::Downstream);
    assert_eq!(x_start, x_interior);

    // Soft-wrap boundary round-trip on WrappedLineLayout (including Row 0 x==0 Upstream).
    let wrapped = WrappedLineLayout {
        unwrapped_layout: Arc::new(mixed_layout),
        wrap_boundaries: smallvec::smallvec![WrapBoundary {
            run_ix: 1,
            glyph_ix: 0,
        }],
        wrap_width: Some(px(100.0)),
        visual_rows: SmallVec::new(),
    };
    let pos_row0 = wrapped
        .position_for_index_with_affinity(0, CaretAffinity::Downstream, px(20.0))
        .expect("row 0 pos");
    assert_eq!(pos_row0.y, px(0.0));
    let pos_row0_up = wrapped
        .position_for_index_with_affinity(0, CaretAffinity::Upstream, px(20.0))
        .expect("row 0 upstream pos");
    assert_eq!(
        pos_row0_up.y,
        px(0.0),
        "row 0 x==0 with Upstream affinity must stay on row 0"
    );
    let pos_row1 = wrapped
        .position_for_index_with_affinity(mixed.len(), CaretAffinity::Upstream, px(20.0))
        .expect("row 1 pos");
    assert_eq!(pos_row1.y, px(20.0));

    // Multi-line bidi soft-wrap: logical line breaking + per-row UAX #9 L1/L2 reordering.
    let ar_para = "مرحبا بالعالم";
    let ar_unwrapped = build_bidi_layout(ar_para, BaseDirection::Rtl, glyph_w);
    let ar_rows = ar_unwrapped.compute_bidi_wrapped_rows(ar_para, px(70.0), None);
    assert_eq!(ar_rows.len(), 2, "expected 2 wrapped Arabic rows");
    assert!(
        ar_para[ar_rows[0].byte_range.clone()].starts_with("مرحبا"),
        "row 0 must hold logical first word"
    );
    assert!(
        ar_para[ar_rows[1].byte_range.clone()].starts_with("بالعالم"),
        "row 1 must hold logical continuation word"
    );
    let ar_wrapped = WrappedLineLayout {
        unwrapped_layout: Arc::new(ar_unwrapped),
        wrap_boundaries: SmallVec::new(),
        wrap_width: Some(px(70.0)),
        visual_rows: ar_rows,
    };
    assert_eq!(ar_wrapped.size(px(20.0)).height, px(40.0));
    let row0_lead = ar_wrapped
        .position_for_index_with_affinity(0, CaretAffinity::Downstream, px(20.0))
        .expect("row 0 lead");
    assert_eq!(row0_lead.y, px(0.0));
    assert!(row0_lead.x > px(0.0), "RTL row 0 start sits on right edge");
    let split_byte = ar_wrapped.visual_rows[1].byte_range.start;
    let row0_end = ar_wrapped
        .position_for_index_with_affinity(split_byte, CaretAffinity::Upstream, px(20.0))
        .expect("row 0 end");
    assert_eq!(row0_end.y, px(0.0));
    let row1_start = ar_wrapped
        .position_for_index_with_affinity(split_byte, CaretAffinity::Downstream, px(20.0))
        .expect("row 1 start");
    assert_eq!(row1_start.y, px(20.0));
    assert_eq!(
        ar_wrapped.closest_index_for_position(point(px(1.0), px(25.0)), px(20.0)),
        Ok(ar_para.len())
    );

    // 7. Pure-LTR multi-row soft-wrap selection_rects_for_range splits across rows.
    let ltr_wrapped = WrappedLineLayout {
        unwrapped_layout: Arc::new(build_bidi_layout("abcdefgh", BaseDirection::Ltr, 10.0)),
        wrap_boundaries: smallvec::smallvec![WrapBoundary {
            run_ix: 0,
            glyph_ix: 4,
        }],
        wrap_width: Some(px(40.0)),
        visual_rows: SmallVec::new(),
    };
    let ltr_sel = ltr_wrapped.selection_rects_for_range(2..6, px(20.0));
    assert_eq!(ltr_sel.len(), 2);
    assert_eq!(ltr_sel[0].origin, point(px(20.0), px(0.0)));
    assert_eq!(ltr_sel[0].size.width, px(20.0));
    assert_eq!(ltr_sel[1].origin, point(px(0.0), px(20.0)));
    assert_eq!(ltr_sel[1].size.width, px(20.0));
}

#[derive(Clone, Copy, Debug)]
struct RefCluster {
    byte_start: usize,
    byte_end: usize,
    x_start: Pixels,
    x_end: Pixels,
    bidi_level: u8,
}

impl RefCluster {
    fn is_rtl(self) -> bool {
        self.bidi_level % 2 == 1
    }

    fn leading_x(self) -> Pixels {
        if self.is_rtl() {
            self.x_end
        } else {
            self.x_start
        }
    }

    fn trailing_x(self) -> Pixels {
        if self.is_rtl() {
            self.x_start
        } else {
            self.x_end
        }
    }
}

fn ref_visual_clusters(layout: &LineLayout) -> Vec<RefCluster> {
    let mut unique_indices: Vec<usize> = layout
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter().map(|g| g.index))
        .collect();
    if unique_indices.is_empty() {
        return Vec::new();
    }
    unique_indices.sort_unstable();
    unique_indices.dedup();

    let byte_end_for = |start: usize| -> usize {
        match unique_indices.binary_search(&start) {
            Ok(pos) => unique_indices.get(pos + 1).copied().unwrap_or(layout.len),
            Err(pos) => unique_indices.get(pos).copied().unwrap_or(layout.len),
        }
        .max(start)
    };

    let mut clusters: Vec<RefCluster> = Vec::with_capacity(unique_indices.len());
    for run in &layout.runs {
        for glyph in &run.glyphs {
            if let Some(last) = clusters.last_mut()
                && last.byte_start == glyph.index
                && last.bidi_level == run.bidi_level
            {
                if glyph.position.x < last.x_start {
                    last.x_start = glyph.position.x;
                }
                continue;
            }
            let byte_end = byte_end_for(glyph.index);
            clusters.push(RefCluster {
                byte_start: glyph.index,
                byte_end,
                x_start: glyph.position.x,
                x_end: glyph.position.x,
                bidi_level: run.bidi_level,
            });
        }
    }

    clusters.sort_by(|a, b| {
        a.x_start
            .partial_cmp(&b.x_start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let count = clusters.len();
    for i in 0..count {
        let next_x = if i + 1 < count {
            clusters[i + 1].x_start
        } else {
            layout.width
        };
        clusters[i].x_end = next_x.max(clusters[i].x_start);
    }
    clusters
}

fn ref_caret_x_for_index(layout: &LineLayout, offset: usize, affinity: CaretAffinity) -> Pixels {
    let clusters = ref_visual_clusters(layout);
    if clusters.is_empty() {
        return Pixels::ZERO;
    }
    let clamped = offset.min(layout.len);

    if affinity == CaretAffinity::Upstream && clamped > 0 {
        if let Some(cluster) = clusters.iter().find(|c| c.byte_end == clamped) {
            return cluster.trailing_x();
        }
        if let Some(cluster) = clusters
            .iter()
            .find(|c| clamped > c.byte_start && clamped <= c.byte_end)
        {
            return cluster.trailing_x();
        }
    }

    if let Some(cluster) = clusters
        .iter()
        .find(|c| clamped >= c.byte_start && clamped < c.byte_end)
    {
        return cluster.leading_x();
    }

    if let Some(cluster) = clusters.iter().find(|c| c.byte_end == layout.len) {
        return cluster.trailing_x();
    }

    match layout.base_direction {
        BaseDirection::Rtl => Pixels::ZERO,
        BaseDirection::Ltr | BaseDirection::AutoFirstStrong => layout.width,
    }
}

fn ref_index_for_x(layout: &LineLayout, x: Pixels) -> (usize, CaretAffinity) {
    let clusters = ref_visual_clusters(layout);
    if clusters.is_empty() {
        return (0, CaretAffinity::Downstream);
    }

    if x <= clusters[0].x_start {
        let first = clusters[0];
        return if first.is_rtl() {
            (first.byte_end, CaretAffinity::Upstream)
        } else {
            (first.byte_start, CaretAffinity::Downstream)
        };
    }

    if x >= layout.width {
        let last = *clusters.last().unwrap();
        return if last.is_rtl() {
            (last.byte_start, CaretAffinity::Downstream)
        } else {
            (last.byte_end, CaretAffinity::Upstream)
        };
    }

    for cluster in &clusters {
        if x >= cluster.x_start && x <= cluster.x_end {
            let mid = (cluster.x_start + cluster.x_end) / 2.0;
            return if x < mid {
                if cluster.is_rtl() {
                    (cluster.byte_end, CaretAffinity::Upstream)
                } else {
                    (cluster.byte_start, CaretAffinity::Downstream)
                }
            } else if cluster.is_rtl() {
                (cluster.byte_start, CaretAffinity::Downstream)
            } else {
                (cluster.byte_end, CaretAffinity::Upstream)
            };
        }
    }

    let nearest = clusters
        .iter()
        .min_by(|a, b| {
            let da = ((a.x_start + a.x_end) / 2.0 - x).abs();
            let db = ((b.x_start + b.x_end) / 2.0 - x).abs();
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .copied()
        .unwrap();
    let mid = (nearest.x_start + nearest.x_end) / 2.0;
    if x < mid {
        if nearest.is_rtl() {
            (nearest.byte_end, CaretAffinity::Upstream)
        } else {
            (nearest.byte_start, CaretAffinity::Downstream)
        }
    } else if nearest.is_rtl() {
        (nearest.byte_start, CaretAffinity::Downstream)
    } else {
        (nearest.byte_end, CaretAffinity::Upstream)
    }
}

fn ref_legacy_index_for_x(layout: &LineLayout, x: Pixels) -> Option<usize> {
    if x >= layout.width {
        return None;
    }
    let clusters = ref_visual_clusters(layout);
    for cluster in clusters.iter().rev() {
        if cluster.x_start <= x {
            return Some(cluster.byte_start);
        }
    }
    Some(0)
}

fn ref_selection_rects_for_range(
    layout: &LineLayout,
    range: Range<usize>,
) -> SmallVec<[Bounds<Pixels>; 4]> {
    let mut rects: SmallVec<[Bounds<Pixels>; 4]> = SmallVec::new();
    if range.start >= range.end {
        return rects;
    }
    let clusters = ref_visual_clusters(layout);
    if clusters.is_empty() {
        return rects;
    }
    let height = (layout.ascent + layout.descent).max(layout.font_size);
    let mut last_rtl: Option<bool> = None;

    for cluster in clusters {
        if cluster.byte_start < range.end && cluster.byte_end > range.start {
            let width = (cluster.x_end - cluster.x_start).max(Pixels::ZERO);
            if let Some(prev) = rects.last_mut()
                && last_rtl == Some(cluster.is_rtl())
                && (prev.origin.x + prev.size.width - cluster.x_start).abs() <= px(0.5)
            {
                prev.size.width = (cluster.x_end - prev.origin.x).max(Pixels::ZERO);
            } else {
                rects.push(Bounds::new(
                    point(cluster.x_start, Pixels::ZERO),
                    size(width, height),
                ));
                last_rtl = Some(cluster.is_rtl());
            }
        } else {
            last_rtl = None;
        }
    }
    rects
}

fn glyph(index: usize, x: f32) -> ShapedGlyph {
    ShapedGlyph {
        id: GlyphId(1),
        position: point(px(x), px(0.0)),
        index,
        is_emoji: false,
    }
}

fn run(bidi_level: u8, glyphs: Vec<ShapedGlyph>) -> ShapedRun {
    ShapedRun {
        font_id: FontId(0),
        glyphs,
        bidi_level,
    }
}

fn layout_from(
    len: usize,
    width: f32,
    base_direction: BaseDirection,
    runs: Vec<ShapedRun>,
) -> LineLayout {
    LineLayout {
        font_size: px(16.0),
        width: px(width),
        ascent: px(12.0),
        descent: px(4.0),
        runs,
        len,
        base_direction,
    }
}

fn assert_pixels_bit_eq(actual: Pixels, expected: Pixels, ctx: &str) {
    assert_eq!(
        actual.as_f32().to_bits(),
        expected.as_f32().to_bits(),
        "pixel mismatch ({ctx}): actual={actual:?} expected={expected:?}"
    );
}

fn assert_rects_bit_eq(actual: &[Bounds<Pixels>], expected: &[Bounds<Pixels>], ctx: &str) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "rect count mismatch ({ctx}): actual={actual:?} expected={expected:?}"
    );
    for (i, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        assert_pixels_bit_eq(a.origin.x, e.origin.x, &format!("{ctx}[{i}].origin.x"));
        assert_pixels_bit_eq(a.origin.y, e.origin.y, &format!("{ctx}[{i}].origin.y"));
        assert_pixels_bit_eq(
            a.size.width,
            e.size.width,
            &format!("{ctx}[{i}].size.width"),
        );
        assert_pixels_bit_eq(
            a.size.height,
            e.size.height,
            &format!("{ctx}[{i}].size.height"),
        );
    }
}

fn dense_x_probes(layout: &LineLayout) -> Vec<Pixels> {
    let mut xs = vec![
        -100.0,
        -1.0,
        -0.001,
        -0.0,
        0.0,
        0.001,
        layout.width.as_f32() - 0.001,
        layout.width.as_f32(),
        layout.width.as_f32() + 0.001,
        layout.width.as_f32() + 50.0,
    ];
    let mut anchors: Vec<f32> = layout
        .runs
        .iter()
        .flat_map(|r| r.glyphs.iter().map(|g| g.position.x.as_f32()))
        .filter(|x| x.is_finite())
        .collect();
    if layout.width.as_f32().is_finite() {
        anchors.push(layout.width.as_f32());
    }
    anchors.sort_by(f32::total_cmp);
    anchors.dedup_by(|a, b| a.to_bits() == b.to_bits());
    for &a in &anchors {
        xs.extend([a - 0.5, a - 0.001, a, a + 0.001, a + 0.5]);
    }
    for pair in anchors.windows(2) {
        let mid = (pair[0] + pair[1]) * 0.5;
        xs.extend([mid - 0.01, mid, mid + 0.01]);
    }
    xs.into_iter().map(px).collect()
}

#[test]
fn line_layout_ltr_fast_path_bit_exact_parity_and_alloc_gate() {
    struct Case {
        name: &'static str,
        layout: LineLayout,
        expect_fast_zero_alloc: bool,
        expect_fallback_alloc: bool,
    }

    let cases = vec![
        Case {
            name: "ascii_single_run",
            layout: build_bidi_layout("Hello world", BaseDirection::Ltr, 8.5),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "ascii_multi_run_with_empty_runs",
            layout: layout_from(
                6,
                60.0,
                BaseDirection::Ltr,
                vec![
                    run(0, vec![]),
                    run(0, vec![glyph(0, 0.0), glyph(1, 10.0)]),
                    run(0, vec![]),
                    run(0, vec![glyph(2, 20.0), glyph(4, 40.0), glyph(5, 50.0)]),
                    run(0, vec![]),
                ],
            ),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "cjk_multibyte",
            layout: build_bidi_layout("你好世界，测试", BaseDirection::Ltr, 16.0),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "combining_marks_left_and_right_overhang_monotonic",
            layout: layout_from(
                8,
                38.0,
                BaseDirection::Ltr,
                vec![run(
                    0,
                    vec![
                        glyph(0, 0.0),
                        glyph(0, 2.5),
                        glyph(2, 12.0),
                        glyph(2, 8.5),
                        glyph(5, 20.0),
                        glyph(5, 23.0),
                        glyph(5, 19.0),
                    ],
                )],
            ),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "combining_marks_spanning_same_level_run_boundary",
            layout: layout_from(
                6,
                30.0,
                BaseDirection::Ltr,
                vec![
                    run(0, vec![glyph(0, 0.0), glyph(2, 12.0)]),
                    run(0, vec![glyph(2, 9.0), glyph(4, 22.0)]),
                ],
            ),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "combining_mark_overhang_crosses_previous_cluster_fallback",
            layout: layout_from(
                6,
                30.0,
                BaseDirection::Ltr,
                vec![run(
                    0,
                    vec![
                        glyph(0, 10.0),
                        glyph(2, 20.0),
                        glyph(2, 5.0),
                        glyph(4, 25.0),
                    ],
                )],
            ),
            expect_fast_zero_alloc: false,
            expect_fallback_alloc: true,
        },
        Case {
            name: "same_index_different_even_bidi_level_fallback",
            layout: layout_from(
                4,
                20.0,
                BaseDirection::Ltr,
                vec![
                    run(0, vec![glyph(0, 0.0), glyph(2, 10.0)]),
                    run(2, vec![glyph(2, 10.0), glyph(3, 15.0)]),
                ],
            ),
            expect_fast_zero_alloc: false,
            expect_fallback_alloc: true,
        },
        Case {
            name: "ligature_multi_glyph_and_byte_span",
            layout: layout_from(
                7,
                42.0,
                BaseDirection::Ltr,
                vec![run(
                    0,
                    vec![
                        glyph(0, 0.0),
                        glyph(1, 8.0),
                        glyph(1, 14.0),
                        glyph(4, 22.0),
                        glyph(6, 34.0),
                    ],
                )],
            ),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "zero_width_clusters_start_middle_end",
            layout: layout_from(
                10,
                30.0,
                BaseDirection::Ltr,
                vec![run(
                    0,
                    vec![
                        glyph(0, 0.0),
                        glyph(1, 0.0),
                        glyph(2, 10.0),
                        glyph(5, 10.0),
                        glyph(8, 10.0),
                        glyph(9, 20.0),
                    ],
                )],
            ),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "empty_line_ltr",
            layout: layout_from(0, 0.0, BaseDirection::Ltr, vec![]),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "empty_line_rtl_nonzero_len",
            layout: layout_from(4, 20.0, BaseDirection::Rtl, vec![run(0, vec![])]),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "first_glyph_index_nonzero_fallback",
            layout: layout_from(
                6,
                30.0,
                BaseDirection::Ltr,
                vec![run(0, vec![glyph(2, 10.0), glyph(4, 20.0)])],
            ),
            expect_fast_zero_alloc: false,
            expect_fallback_alloc: true,
        },
        Case {
            name: "trailing_glyph_at_len",
            layout: layout_from(
                5,
                30.0,
                BaseDirection::Ltr,
                vec![run(0, vec![glyph(0, 0.0), glyph(2, 10.0), glyph(5, 20.0)])],
            ),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "single_glyph_zero_len",
            layout: layout_from(
                0,
                10.0,
                BaseDirection::Ltr,
                vec![run(0, vec![glyph(0, 0.0)])],
            ),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "glyph_index_past_len_fallback",
            layout: layout_from(
                4,
                30.0,
                BaseDirection::Ltr,
                vec![run(0, vec![glyph(0, 0.0), glyph(2, 10.0), glyph(6, 20.0)])],
            ),
            expect_fast_zero_alloc: false,
            expect_fallback_alloc: true,
        },
        Case {
            name: "mixed_rtl_fallback",
            layout: build_bidi_layout("Hello سلام 123 world", BaseDirection::Ltr, 10.0),
            expect_fast_zero_alloc: false,
            expect_fallback_alloc: true,
        },
        Case {
            name: "single_run_out_of_order_indices_fallback",
            layout: layout_from(
                4,
                40.0,
                BaseDirection::Ltr,
                vec![run(
                    0,
                    vec![
                        glyph(0, 0.0),
                        glyph(3, 10.0),
                        glyph(1, 20.0),
                        glyph(2, 30.0),
                    ],
                )],
            ),
            expect_fast_zero_alloc: false,
            expect_fallback_alloc: true,
        },
        Case {
            name: "non_monotonic_x_fallback",
            layout: layout_from(
                3,
                30.0,
                BaseDirection::Ltr,
                vec![run(0, vec![glyph(0, 0.0), glyph(1, 20.0), glyph(2, 10.0)])],
            ),
            expect_fast_zero_alloc: false,
            expect_fallback_alloc: true,
        },
        Case {
            name: "width_less_than_last_x_and_negative_start",
            layout: layout_from(
                4,
                5.0,
                BaseDirection::Ltr,
                vec![run(0, vec![glyph(0, -4.0), glyph(2, 12.0)])],
            ),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "signed_zero_order_monotonic",
            layout: layout_from(
                2,
                10.0,
                BaseDirection::Ltr,
                vec![run(0, vec![glyph(0, -0.0), glyph(1, 0.0)])],
            ),
            expect_fast_zero_alloc: true,
            expect_fallback_alloc: false,
        },
        Case {
            name: "signed_zero_order_reversed_fallback",
            layout: layout_from(
                2,
                10.0,
                BaseDirection::Ltr,
                vec![run(0, vec![glyph(0, 0.0), glyph(1, -0.0)])],
            ),
            expect_fast_zero_alloc: false,
            expect_fallback_alloc: true,
        },
        Case {
            name: "nan_glyph_x_fallback",
            layout: layout_from(
                2,
                10.0,
                BaseDirection::Ltr,
                vec![run(0, vec![glyph(0, 0.0), glyph(1, f32::NAN)])],
            ),
            expect_fast_zero_alloc: false,
            expect_fallback_alloc: true,
        },
        Case {
            name: "nan_width_fallback",
            layout: layout_from(
                2,
                f32::NAN,
                BaseDirection::Ltr,
                vec![run(0, vec![glyph(0, 0.0), glyph(1, 5.0)])],
            ),
            expect_fast_zero_alloc: false,
            expect_fallback_alloc: true,
        },
    ];

    for case in &cases {
        let layout = &case.layout;
        let mut fallback_saw_alloc = false;

        for offset in 0..=(layout.len + 2) {
            for affinity in [CaretAffinity::Downstream, CaretAffinity::Upstream] {
                let expected = ref_caret_x_for_index(layout, offset, affinity);
                let (actual, allocs) =
                    measure_allocs(|| layout.caret_x_for_index(offset, affinity));
                assert_pixels_bit_eq(
                    actual,
                    expected,
                    &format!("{}: caret_x({offset}, {affinity:?})", case.name),
                );
                if case.expect_fast_zero_alloc {
                    assert_eq!(
                        allocs, 0,
                        "{}: caret_x({offset}, {affinity:?}) allocated {allocs} times",
                        case.name
                    );
                } else if allocs > 0 {
                    fallback_saw_alloc = true;
                }
            }
        }

        let probes = dense_x_probes(layout);
        for &x in &probes {
            let expected_idx = ref_index_for_x(layout, x);
            let (actual_idx, allocs_idx) = measure_allocs(|| layout.index_for_x(x));
            assert_eq!(
                actual_idx, expected_idx,
                "{}: index_for_x({x:?})",
                case.name
            );
            if case.expect_fast_zero_alloc {
                assert_eq!(
                    allocs_idx, 0,
                    "{}: index_for_x({x:?}) allocated {allocs_idx} times",
                    case.name
                );
            } else if allocs_idx > 0 {
                fallback_saw_alloc = true;
            }

            let expected_legacy = ref_legacy_index_for_x(layout, x);
            let (actual_legacy, allocs_legacy) = measure_allocs(|| layout.legacy_index_for_x(x));
            assert_eq!(
                actual_legacy, expected_legacy,
                "{}: legacy_index_for_x({x:?})",
                case.name
            );
            if case.expect_fast_zero_alloc {
                assert_eq!(
                    allocs_legacy, 0,
                    "{}: legacy_index_for_x({x:?}) allocated {allocs_legacy} times",
                    case.name
                );
            } else if allocs_legacy > 0 {
                fallback_saw_alloc = true;
            }
        }

        // Test every (start, end) selection range including empty and inverted intervals.
        let max_bound = (layout.len + 1).min(24);
        for start in 0..=max_bound {
            for end in 0..=max_bound {
                let expected = ref_selection_rects_for_range(layout, start..end);
                let (actual, allocs) =
                    measure_allocs(|| layout.selection_rects_for_range(start..end));
                assert_rects_bit_eq(
                    &actual,
                    &expected,
                    &format!("{}: selection_rects({start}..{end})", case.name),
                );
                if case.expect_fast_zero_alloc && actual.len() <= 4 {
                    assert_eq!(
                        allocs, 0,
                        "{}: selection_rects({start}..{end}) allocated {allocs} times",
                        case.name
                    );
                } else if allocs > 0 {
                    fallback_saw_alloc = true;
                }
            }
        }

        if case.expect_fallback_alloc {
            assert!(
                fallback_saw_alloc,
                "{}: expected fallback path to allocate via visual_clusters",
                case.name
            );
        }
    }
}

fn build_200_char_ltr_line() -> LineLayout {
    let mut glyphs_a = Vec::with_capacity(110);
    let mut glyphs_b = Vec::with_capacity(110);
    let mut x = 0.0_f32;
    for i in 0..200_usize {
        let target = if i < 100 {
            &mut glyphs_a
        } else {
            &mut glyphs_b
        };
        target.push(glyph(i, x));
        if i % 25 == 5 {
            // Left-overhanging combining mark on the same byte index.
            target.push(glyph(i, x - 1.5));
        }
        if i % 40 != 10 {
            x += 8.0;
        }
    }
    layout_from(
        200,
        x,
        BaseDirection::Ltr,
        vec![run(0, glyphs_a), run(0, glyphs_b)],
    )
}

#[test]
fn line_layout_200_char_ltr_queries_are_zero_alloc_and_bit_exact() {
    let layout = build_200_char_ltr_line();
    let wrapped = WrappedLineLayout {
        unwrapped_layout: Arc::new(layout.clone()),
        wrap_boundaries: SmallVec::new(),
        wrap_width: None,
        visual_rows: SmallVec::new(),
    };

    let ((), allocs) = measure_allocs(|| {
        for i in 0..200_usize {
            let x = layout.x_for_index(i);
            let up = layout.caret_x_for_index(i + 1, CaretAffinity::Upstream);
            let probe = px((i as f32) * 7.8 + 1.0);
            let hit = layout.index_for_x(probe);
            let legacy = layout.legacy_index_for_x(probe);
            let rects = layout.selection_rects_for_range(i..(i + 10).min(200));
            let w_rects = wrapped.selection_rects_for_range(i..(i + 10).min(200), px(20.0));
            std::hint::black_box((x, up, hit, legacy, rects, w_rects));
        }
    });
    assert_eq!(
        allocs, 0,
        "200-char LTR hot queries must perform zero heap allocations"
    );

    for i in 0..=200_usize {
        assert_pixels_bit_eq(
            layout.x_for_index(i),
            ref_caret_x_for_index(&layout, i, CaretAffinity::Downstream),
            "200-char x_for_index",
        );
        assert_pixels_bit_eq(
            layout.caret_x_for_index(i, CaretAffinity::Upstream),
            ref_caret_x_for_index(&layout, i, CaretAffinity::Upstream),
            "200-char caret_x_upstream",
        );
    }
    for step in 0..200_usize {
        let probe = px((step as f32) * 8.1 - 2.0);
        assert_eq!(layout.index_for_x(probe), ref_index_for_x(&layout, probe));
        assert_eq!(
            layout.legacy_index_for_x(probe),
            ref_legacy_index_for_x(&layout, probe)
        );
    }
    for i in (0..200).step_by(7) {
        let range = i..(i + 19).min(200);
        assert_rects_bit_eq(
            &layout.selection_rects_for_range(range.clone()),
            &ref_selection_rects_for_range(&layout, range),
            "200-char selection_rects",
        );
    }
}

#[test]
#[ignore]
fn bench_ltr_fast_path_200_char_line() {
    use std::time::Instant;

    let layout = build_200_char_ltr_line();
    let iters = 200_usize;

    let run_bench = |label: &str, mut f: Box<dyn FnMut()>| {
        for _ in 0..10 {
            f();
        }
        let (_, one_allocs) = measure_allocs(&mut f);
        let t0 = Instant::now();
        for _ in 0..iters {
            f();
        }
        let elapsed = t0.elapsed();
        let per_batch_us = elapsed.as_secs_f64() * 1e6 / (iters as f64);
        println!("{label}: {per_batch_us:.2} us / 200-query batch, allocs/batch={one_allocs}");
    };

    run_bench(
        "ref_x_for_index_200",
        Box::new(|| {
            for i in 0..200 {
                std::hint::black_box(ref_caret_x_for_index(&layout, i, CaretAffinity::Downstream));
            }
        }),
    );
    run_bench(
        "fast_x_for_index_200",
        Box::new(|| {
            for i in 0..200 {
                std::hint::black_box(layout.x_for_index(i));
            }
        }),
    );
    run_bench(
        "ref_index_for_x_200",
        Box::new(|| {
            for i in 0..200 {
                std::hint::black_box(ref_index_for_x(&layout, px((i as f32) * 7.8 + 1.0)));
            }
        }),
    );
    run_bench(
        "fast_index_for_x_200",
        Box::new(|| {
            for i in 0..200 {
                std::hint::black_box(layout.index_for_x(px((i as f32) * 7.8 + 1.0)));
            }
        }),
    );
    run_bench(
        "ref_selection_rects_200",
        Box::new(|| {
            for i in 0..200 {
                std::hint::black_box(ref_selection_rects_for_range(&layout, i..(i + 15).min(200)));
            }
        }),
    );
    run_bench(
        "fast_selection_rects_200",
        Box::new(|| {
            for i in 0..200 {
                std::hint::black_box(layout.selection_rects_for_range(i..(i + 15).min(200)));
            }
        }),
    );
}

#[test]
fn bidi_run_stamping_matches_reference() {
    for text in [
        "",
        "Hello 123!",
        "123?!",
        "纯中文",
        "中 English 文",
        "שלום 123 hello",
        "مرحبا ١٢٣ world",
        "abc \u{10800} def \u{1E900}",
        "a\u{200E}\u{200F}b",
        "a\u{202A}שלום\u{202C}\u{202B}abc\u{202C}",
        "a\u{202D}שלום\u{202C}\u{202E}abc\u{202C}",
        "a\u{2066}abc\u{2069}\u{2067}שלום\u{2069}\u{2068}مرحبا\u{2069}",
        "123\r\nשלום",
        "１２３中\u{00AD}abc",
    ] {
        for base in [
            BaseDirection::Ltr,
            BaseDirection::AutoFirstStrong,
            BaseDirection::Rtl,
        ] {
            let mut glyphs: Vec<_> = text
                .char_indices()
                .enumerate()
                .map(|(i, (index, ch))| ShapedGlyph {
                    id: GlyphId(ch as u32),
                    position: point(px(i as f32), px(-(i as f32))),
                    index,
                    is_emoji: i % 2 == 0,
                })
                .collect();
            let tail = glyphs.split_off(glyphs.len() / 2);
            let sentinel = ShapedRun {
                font_id: FontId(1),
                ..run(7, vec![glyph(text.len() + 1, 50.0)])
            };
            let mut layout = layout_from(
                text.len(),
                50.0,
                BaseDirection::AutoFirstStrong,
                vec![run(5, glyphs), run(9, vec![]), run(3, tail), sentinel],
            );

            let mut expected = layout.clone();
            expected.base_direction = base;
            if !text.is_empty() {
                let bidi = unicode_bidi::BidiInfo::new(text, base.to_bidi_level());
                let mut runs: Vec<ShapedRun> = Vec::new();
                for input in expected.runs {
                    for glyph in input.glyphs {
                        let level = bidi.levels.get(glyph.index).map_or(0, |l| l.number());
                        let same_run = runs.last_mut().filter(|last| {
                            last.font_id == input.font_id && last.bidi_level == level
                        });
                        if let Some(last) = same_run {
                            last.glyphs.push(glyph);
                        } else {
                            runs.push(ShapedRun {
                                font_id: input.font_id,
                                bidi_level: level,
                                glyphs: vec![glyph],
                            });
                        }
                    }
                }
                expected.runs = runs;
            }

            layout.apply_bidi_levels(text, base);
            let context = format!("{text:?} {base:?}");
            assert_eq!(layout.base_direction, expected.base_direction, "{context}");
            assert_eq!(layout.len, expected.len, "{context}");
            assert_pixels_bit_eq(layout.font_size, expected.font_size, &context);
            assert_pixels_bit_eq(layout.width, expected.width, &context);
            assert_pixels_bit_eq(layout.ascent, expected.ascent, &context);
            assert_pixels_bit_eq(layout.descent, expected.descent, &context);
            assert_eq!(layout.runs.len(), expected.runs.len(), "{context}");
            for (actual, expected) in layout.runs.iter().zip(&expected.runs) {
                assert_eq!(actual.font_id, expected.font_id, "{context}");
                assert_eq!(actual.bidi_level, expected.bidi_level, "{context}");
                assert_eq!(actual.glyphs.len(), expected.glyphs.len(), "{context}");
                for (actual, expected) in actual.glyphs.iter().zip(&expected.glyphs) {
                    assert_eq!(actual.id, expected.id, "{context}");
                    assert_eq!(actual.index, expected.index, "{context}");
                    assert_eq!(actual.is_emoji, expected.is_emoji, "{context}");
                    assert_pixels_bit_eq(actual.position.x, expected.position.x, &context);
                    assert_pixels_bit_eq(actual.position.y, expected.position.y, &context);
                }
            }
        }
    }
}

#[test]
fn ltr_bidi_run_stamping_merges_without_allocating_when_capacity_is_available() {
    for text in ["a1!?bc", "中abc文", "全中文"] {
        let indices: Vec<_> = text.char_indices().map(|(index, _)| index).collect();
        let mut head = Vec::with_capacity(indices.len());
        head.push(glyph(indices[0], 0.0));
        let tail = indices[1..]
            .iter()
            .map(|&index| glyph(index, 5.0))
            .collect();
        let mut layout = layout_from(
            text.len(),
            10.0,
            BaseDirection::Rtl,
            vec![run(3, head), run(5, vec![]), run(7, tail)],
        );
        let ((), allocs) =
            measure_allocs(|| layout.apply_bidi_levels(text, BaseDirection::AutoFirstStrong));
        assert_eq!(allocs, 0, "{text:?}");
        assert_eq!(layout.runs.len(), 1, "{text:?}");
        assert_eq!(layout.runs[0].bidi_level, 0, "{text:?}");
        assert!(layout.runs[0].glyphs.iter().map(|g| g.index).eq(indices));
    }
}
