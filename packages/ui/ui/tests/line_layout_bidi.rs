use std::sync::Arc;

use smallvec::SmallVec;
use ui::{
    BaseDirection, CaretAffinity, FontId, GlyphId, LineLayout, ShapedGlyph, ShapedRun,
    WrapBoundary, WrappedLineLayout, point, px, reorder_line_visual_runs,
    resolve_paragraph_bidi_levels,
};
use unicode_segmentation::UnicodeSegmentation;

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
