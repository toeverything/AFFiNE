//! Native tests of the browser font fallback on shaped lines without the glyphs.

mod canvas_fallback {
    //! Stands in for the emoji and CJK rules, whose Unicode tables only the Web build links.
    pub(super) struct Fallback {
        pub(super) is_emoji: bool,
        pub(super) emoji_presentation: bool,
    }

    pub(super) fn classify_single_grapheme(grapheme: &str) -> Option<Fallback> {
        if grapheme.is_ascii() {
            return None;
        }
        let mut chars = grapheme.chars();
        let first = chars.next()?;
        let is_single = chars.next().is_none();
        let code = first as u32;
        if is_single
            && matches!(
                code,
                0x3000..=0x303F
                    | 0x3040..=0x30FF
                    | 0x3400..=0x9FFF
                    | 0xAC00..=0xD7AF
                    | 0xFF01..=0xFF60
            )
        {
            return Some(Fallback {
                is_emoji: false,
                emoji_presentation: false,
            });
        }
        if is_single && matches!(code, 0x1F300..=0x1FAFF | 0x2600..=0x27BF) {
            return Some(Fallback {
                is_emoji: true,
                emoji_presentation: true,
            });
        }
        super::script_fallback::draws_alone(grapheme).then_some(Fallback {
            is_emoji: false,
            emoji_presentation: false,
        })
    }
}
#[path = "web/run_replacements.rs"]
mod run_replacements;
#[path = "web/script_fallback.rs"]
mod script_fallback;

use crate::{
    BaseDirection, CaretAffinity, FontId, FontRun, GlyphId, LineLayout, Pixels, ShapedGlyph,
    ShapedRun, point, px,
};
use run_replacements::{
    CANVAS_FONT_BIT, Replacement, apply_replacements, collect_candidates, layout_direct_line,
    next_canvas_size, plan_direct_line,
};
use smallvec::smallvec;
use unicode_segmentation::UnicodeSegmentation;

const TEXT_FONT: FontId = FontId(1);
const BOLD_FONT: FontId = FontId(2);
const CANVAS_FONT: FontId = FontId(9);
const BOX_WIDTH: f32 = 6.0;
const CANVAS_WIDTH: f32 = 20.0;

/// A line on which every character is a missing glyph.
fn missing_line(text: &str) -> LineLayout {
    let glyphs: Vec<_> = text
        .char_indices()
        .enumerate()
        .map(|(position, (index, _))| ShapedGlyph {
            id: GlyphId(0),
            position: point(px(position as f32 * BOX_WIDTH), px(0.0)),
            index,
            is_emoji: false,
        })
        .collect();
    LineLayout {
        font_size: px(16.0),
        width: px(glyphs.len() as f32 * BOX_WIDTH),
        ascent: px(12.0),
        descent: px(4.0),
        len: text.len(),
        runs: vec![ShapedRun {
            font_id: TEXT_FONT,
            glyphs,
            bidi_level: 0,
        }],
        ..LineLayout::default()
    }
}

fn units<'a>(text: &'a str, runs: &[FontRun]) -> Vec<&'a str> {
    collect_candidates(text, runs, &missing_line(text))
        .into_iter()
        .map(|candidate| {
            let glyphs = candidate.glyphs.expect("glyphs of the candidate");
            assert!(glyphs.contiguous && glyphs.missing, "{text}");
            &text[candidate.source]
        })
        .collect()
}

fn one_run(text: &str) -> [FontRun; 1] {
    [FontRun {
        len: text.len(),
        font_id: TEXT_FONT,
    }]
}

/// Replaces each candidate of `text` with one glyph of `CANVAS_WIDTH`.
fn replaced_line(text: &str) -> LineLayout {
    let mut layout = missing_line(text);
    let replacements = collect_candidates(text, &one_run(text), &layout)
        .into_iter()
        .map(|candidate| {
            let glyphs = candidate.glyphs.expect("glyphs of the candidate");
            Replacement {
                glyph_range: glyphs.range,
                font_id: CANVAS_FONT,
                glyph: ShapedGlyph {
                    id: GlyphId(7),
                    position: glyphs.position,
                    index: candidate.source.start,
                    is_emoji: false,
                },
                width_delta: px(CANVAS_WIDTH) - (glyphs.end_x - glyphs.position.x),
            }
        })
        .collect();
    apply_replacements(&mut layout, replacements);
    layout
}

#[test]
fn missing_text_splits_into_units_that_draw_alone() {
    for (text, expected) in [
        // One grapheme for each unit.
        ("हिन्दी।", &["हि", "न्दी", "।"][..]),
        ("ক্ষেত্র", &["ক্ষে", "ত্র"]),
        ("ગુજરાતી", &["ગુ", "જ", "રા", "તી"]),
        ("ରାଷ୍ଟ୍ର", &["ରା", "ଷ୍ଟ୍ର"]),
        ("క్షేత్రం", &["క్షే", "త్రం"]),
        ("ക്ഷേത്രം", &["ക്ഷേ", "ത്രം"]),
        ("ที่นี่", &["ที่", "นี่"]),
        ("ນ້ຳ", &["ນ້ຳ"]),
        ("ខ្មែរ", &["ខ្មែ", "រ"]),
        ("སྐད", &["སྐ", "ད"]),
        ("ენა", &["ე", "ნ", "ა"]),
        ("ᲔᲜᲐ", &["Ე", "Ნ", "Ა"]),
        ("Հայ", &["Հ", "ա", "յ"]),
        ("ቋንቋ", &["ቋ", "ን", "ቋ"]),
        // Conjuncts that Unicode splits after the virama.
        ("ಕನ್ನಡ", &["ಕ", "ನ್ನ", "ಡ"]),
        ("ರಾಷ್ಟ್ರ", &["ರಾ", "ಷ್ಟ್ರ"]),
        ("অ্যাপ", &["অ্যা", "প"]),
        ("ব্যাংক", &["ব্যাং", "ক"]),
        ("എൻ്റെ", &["എ", "ൻ്റെ"]),
        ("ਪ੍ਰੇਮ", &["ਪ੍ਰੇ", "ਮ"]),
        ("க்ஷே", &["க்ஷே"]),
        ("ஸ்ரீ", &["ஸ்ரீ"]),
        ("ශ්\u{200d}රී", &["ශ්\u{200d}රී"]),
        ("ස\u{200d}්ස", &["ස\u{200d}්ස"]),
        // RA with a virama is a sign on the independent vowel or KHANDA TA after it.
        ("नैर्ऋत्य", &["नै", "र्ऋ", "त्य"]),
        ("र्ऄ", &["र्ऄ"]),
        ("र्अ", &["र्अ"]),
        ("र्औ", &["र्औ"]),
        ("र्ॠ", &["र्ॠ"]),
        ("र्ॷ", &["र्ॷ"]),
        ("र्ॲ", &["र्ॲ"]),
        ("নৈর্ঋত", &["নৈ", "র্ঋ", "ত"]),
        ("ভর্ৎসনা", &["ভ", "র্ৎ", "স", "না"]),
        ("ভৰ্ৎসনা", &["ভ", "ৰ্ৎ", "স", "না"]),
        ("નૈર્ઋત્ય", &["નૈ", "ર્ઋ", "ત્ય"]),
        ("ନୈର୍ଋତ", &["ନୈ", "ର୍ଋ", "ତ"]),
        ("ನೈರ್ಋತ್ಯ", &["ನೈ", "ರ್ಋ", "ತ್ಯ"]),
        // A virama that shows as a sign joins nothing.
        ("பக்கம்", &["ப", "க்", "க", "ம்"]),
        ("අම්මා", &["අ", "ම්", "මා"]),
        ("ನ್\u{200c}ನ", &["ನ್\u{200c}", "ನ"]),
        ("क्ऋ", &["क्", "ऋ"]),
        ("ऱ्ऋ", &["ऱ्", "ऋ"]),
        ("ক্ঋ", &["ক্", "ঋ"]),
        ("ত্ৎ", &["ত্", "ৎ"]),
        ("ક્ઋ", &["ક્", "ઋ"]),
        ("କ୍ଋ", &["କ୍", "ଋ"]),
        ("ಕ್ಋ", &["ಕ್", "ಋ"]),
        ("ਰ੍ਅ", &["ਰ੍", "ਅ"]),
        // Scripts that a glyph for each grapheme draws wrong.
        ("မြန်မာ", &[]),
        ("العربية", &[]),
        ("עברית", &[]),
        ("ܣܘܪܝܝܐ", &[]),
        ("ᠮᠣᠩᠭᠣᠯ", &[]),
        ("ߒߞߏ", &[]),
        ("ދިވެހި", &[]),
        ("Latin", &[]),
    ] {
        assert_eq!(units(text, &one_run(text)), expected, "{text}");
    }
}

#[test]
fn a_font_change_inside_a_conjunct_keeps_two_units() {
    let text = "ನ್ನ";
    let split = "ನ್".len();
    let runs = |second| {
        [
            FontRun {
                len: split,
                font_id: TEXT_FONT,
            },
            FontRun {
                len: text.len() - split,
                font_id: second,
            },
        ]
    };
    assert_eq!(units(text, &runs(BOLD_FONT)), ["ನ್", "ನ"]);
    assert_eq!(units(text, &runs(TEXT_FONT)), ["ನ್ನ"]);
}

#[test]
fn caret_hits_and_selection_of_replaced_text_stay_on_grapheme_boundaries() {
    for (text, unit_count) in [("हिन्दी", 2), ("க்ஷேமம்", 3), ("ಕನ್ನಡ", 3)]
    {
        let layout = replaced_line(text);
        let width = px(unit_count as f32 * CANVAS_WIDTH);
        assert_eq!(layout.width, width, "{text}");
        let boundaries: Vec<usize> = text
            .grapheme_indices(true)
            .map(|(index, _)| index)
            .chain([text.len()])
            .collect();

        // Left and Right move by grapheme. Their caret never goes back and never leaves the line.
        for affinity in [CaretAffinity::Downstream, CaretAffinity::Upstream] {
            let carets: Vec<Pixels> = boundaries
                .iter()
                .map(|&index| layout.caret_x_for_index(index, affinity))
                .collect();
            assert!(carets.is_sorted(), "{text}: {carets:?}");
            assert_eq!(
                (carets[0], carets[carets.len() - 1]),
                (px(0.0), width),
                "{text}"
            );
        }

        for step in -1..=(unit_count * CANVAS_WIDTH as i32 + 1) {
            let (index, _) = layout.index_for_x(px(step as f32));
            assert!(boundaries.contains(&index), "{text}: {step} hits {index}");
        }

        // Backspace takes the grapheme before the caret, so each such range has a visible box.
        for range in boundaries.windows(2) {
            let rects = layout.selection_rects_for_range(range[0]..range[1]);
            assert_eq!(rects.len(), 1, "{text}: {range:?}");
            assert_eq!(rects[0].size.width, px(CANVAS_WIDTH), "{text}: {range:?}");
            assert!(rects[0].right() <= width, "{text}: {range:?}");
        }
    }
}

#[test]
fn next_canvas_size_keeps_bounded_high_water_mark() {
    assert_eq!(next_canvas_size((1, 1), (24, 32)), (24, 32));
    assert_eq!(next_canvas_size((24, 32), (18, 28)), (24, 32));
    assert_eq!(next_canvas_size((24, 32), (320, 40)), (320, 40));
    assert_eq!(next_canvas_size((320, 40), (24, 32)), (24, 40));
    assert_eq!(next_canvas_size((320, 400), (24, 32)), (24, 32));
    assert_eq!(next_canvas_size((256, 256), (128, 128)), (256, 256));
    assert_eq!(next_canvas_size((256, 256), (257, 128)), (257, 256));
}

#[test]
fn layout_direct_line_enforces_all_guards_and_assembles_runs() {
    let run = |text: &str, font_id: FontId| {
        vec![FontRun {
            len: text.len(),
            font_id,
        }]
    };
    let resolve = |font_id: FontId, grapheme: &str, is_emoji: bool| {
        let canvas_id = FontId(CANVAS_FONT_BIT | font_id.0);
        let code = grapheme.chars().next()? as u32 + if is_emoji { 100_000 } else { 0 };
        Some((canvas_id, GlyphId(code), 16.0))
    };
    let call_direct = |enabled: bool,
                       text: &str,
                       font_size: Pixels,
                       runs: &[FontRun],
                       direction: BaseDirection,
                       allows: fn(bool) -> bool| {
        let metrics = runs.iter().map(|_| (px(12.0), px(4.0))).collect();
        layout_direct_line(
            text,
            font_size,
            runs,
            direction,
            enabled.then_some(!allows(false)),
            |plan| plan(&|_| true, metrics),
            resolve,
        )
    };

    // Happy path across two FontRuns produces merged/split ShapedRuns with exact metrics.
    let multi_runs = [
        FontRun {
            len: "中文".len(),
            font_id: TEXT_FONT,
        },
        FontRun {
            len: "粗体".len(),
            font_id: BOLD_FONT,
        },
    ];
    let ok = call_direct(
        true,
        "中文粗体",
        px(16.0),
        &multi_runs,
        BaseDirection::Ltr,
        |_| true,
    )
    .expect("pure CJK line across two runs takes direct path");
    assert_eq!(ok.runs.len(), 2);
    assert_eq!(ok.runs[0].font_id, FontId(CANVAS_FONT_BIT | TEXT_FONT.0));
    assert_eq!(ok.runs[1].font_id, FontId(CANVAS_FONT_BIT | BOLD_FONT.0));
    assert_eq!(ok.width, px(64.0));
    assert_eq!(ok.ascent, px(12.0));
    assert_eq!(ok.descent, px(4.0));

    // Disabled guard.
    assert!(
        call_direct(
            false,
            "中文",
            px(16.0),
            &run("中文", TEXT_FONT),
            BaseDirection::Ltr,
            |_| true
        )
        .is_none()
    );

    // Invalid font sizes: zero, negative, NaN, infinity.
    for bad_size in [px(0.0), px(-1.0), px(f32::NAN), px(f32::INFINITY)] {
        assert!(
            call_direct(
                true,
                "中文",
                bad_size,
                &run("中文", TEXT_FONT),
                BaseDirection::Ltr,
                |_| true
            )
            .is_none(),
            "expected None for font_size={bad_size:?}"
        );
    }

    // RTL base direction.
    assert!(
        call_direct(
            true,
            "中文",
            px(16.0),
            &run("中文", TEXT_FONT),
            BaseDirection::Rtl,
            |_| true
        )
        .is_none()
    );

    // Any ASCII byte (space, punctuation, Latin) rejected before context lock.
    for with_ascii in ["中 A", "中文 ", "中,"] {
        assert!(
            layout_direct_line(
                with_ascii,
                px(16.0),
                &run(with_ascii, TEXT_FONT),
                BaseDirection::Ltr,
                Some(false),
                |_| panic!("with_context must not run for ASCII line {with_ascii:?}"),
                resolve,
            )
            .is_none(),
            "expected None for ASCII line {with_ascii:?}"
        );
    }

    // Pre-existing CANVAS_FONT_BIT in runs.
    let canvas_runs = run("中文", FontId(CANVAS_FONT_BIT | TEXT_FONT.0));
    assert!(
        call_direct(
            true,
            "中文",
            px(16.0),
            &canvas_runs,
            BaseDirection::Ltr,
            |_| true
        )
        .is_none()
    );

    // Run length sum mismatch and usize::MAX overflow.
    assert!(
        call_direct(
            true,
            "中文",
            px(16.0),
            &[FontRun {
                len: 3,
                font_id: TEXT_FONT
            }],
            BaseDirection::Ltr,
            |_| true
        )
        .is_none()
    );
    assert!(
        call_direct(
            true,
            "中文",
            px(16.0),
            &[
                FontRun {
                    len: usize::MAX,
                    font_id: TEXT_FONT
                },
                FontRun {
                    len: 1,
                    font_id: TEXT_FONT
                },
            ],
            BaseDirection::Ltr,
            |_| true,
        )
        .is_none()
    );

    // Emoji-only allows(is_emoji) rejects CJK.
    assert!(
        call_direct(
            true,
            "中文",
            px(16.0),
            &run("中文", TEXT_FONT),
            BaseDirection::Ltr,
            |is_emoji| is_emoji
        )
        .is_none()
    );

    // Multi-codepoint grapheme (kana + combining voiced mark) rejected.
    let combining = "か\u{3099}";
    assert!(
        call_direct(
            true,
            combining,
            px(16.0),
            &run(combining, TEXT_FONT),
            BaseDirection::Ltr,
            |_| true
        )
        .is_none()
    );

    // Grapheme crossing different FontId run boundary rejected.
    let split_runs = [
        FontRun {
            len: 2,
            font_id: TEXT_FONT,
        },
        FontRun {
            len: 1,
            font_id: BOLD_FONT,
        },
    ];
    assert!(plan_direct_line("中", &split_runs, |_, _| true).is_none());
    assert!(
        layout_direct_line(
            "中",
            px(16.0),
            &split_runs,
            BaseDirection::Ltr,
            Some(false),
            |plan| plan(
                &|_| true,
                smallvec![(px(12.0), px(4.0)), (px(12.0), px(4.0))]
            ),
            resolve,
        )
        .is_none()
    );
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn direct_layout_matches_cosmic_with_fallback_and_rejects_edge_cases() {
    use crate::platform::wgpu::CosmicTextSystem;
    use crate::{Font, FontFallbacks, FontWeight, PlatformTextSystem};
    use std::borrow::Cow;
    use std::sync::Arc;

    let system = CosmicTextSystem::new_without_system_fonts("Inter");
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let load_bytes = |rel: &str| Cow::Owned(std::fs::read(manifest.join(rel)).unwrap());
    system
        .add_fonts(vec![
            load_bytes("../tokens/fonts/inter/Inter-VariableFont_slnt,wght.ttf"),
            load_bytes("../tokens/fonts/ibm-plex-mono/IBMPlexMono-Regular.ttf"),
            load_bytes("../tokens/fonts/ibm-plex-mono/IBMPlexMono-Bold.ttf"),
        ])
        .unwrap();
    let inter = system.font_id(&crate::font("Inter")).unwrap();
    let inter_bold = system
        .font_id(&Font {
            weight: FontWeight::BOLD,
            ..crate::font("Inter")
        })
        .unwrap();
    let mono_regular = system.font_id(&crate::font("IBM Plex Mono")).unwrap();
    let mono_mid = system
        .font_id(&Font {
            weight: FontWeight(550.0),
            ..crate::font("IBM Plex Mono")
        })
        .unwrap();
    let inter_with_fallback = system
        .font_id(&Font {
            fallbacks: Some(FontFallbacks(Arc::new(vec!["IBM Plex Mono".to_owned()]))),
            ..crate::font("Inter")
        })
        .unwrap();

    // Static multi-weight family (400 + 700) queried at Weight(550) must match cosmic-text metrics.
    let mid_runs = [FontRun {
        len: "中".len(),
        font_id: mono_mid,
    }];
    let (mid_asc, mid_desc) = system
        .direct_layout_context(&mid_runs, px(16.0), |_, m| Some(m[0]))
        .expect("static multi-weight face matches fontdb::query");
    let ref_mid = system.layout_line_with_direction("中", px(16.0), &mid_runs, BaseDirection::Ltr);
    assert_eq!(mid_asc.0.to_bits(), ref_mid.ascent.0.to_bits());
    assert_eq!(mid_desc.0.to_bits(), ref_mid.descent.0.to_bits());

    // Non-empty user fallback chain must bail out of direct_layout_context.
    let fb_runs = [FontRun {
        len: "中".len(),
        font_id: inter_with_fallback,
    }];
    assert!(
        system
            .direct_layout_context(&fb_runs, px(16.0), |_, m| Some(m))
            .is_none()
    );

    let mock_glyph = |fid: FontId, g: &str, color: bool, width: f32| {
        let cid = FontId(CANVAS_FONT_BIT | fid.0);
        let gid = GlyphId(g.chars().next().unwrap() as u32 + if color { 100_000 } else { 0 });
        (cid, gid, width)
    };

    let build_direct = |text: &str, font_size: Pixels, runs: &[FontRun], width: f32| {
        layout_direct_line(
            text,
            font_size,
            runs,
            BaseDirection::Ltr,
            Some(false),
            |plan| system.direct_layout_context(runs, font_size, plan),
            |fid, g, is_emoji| Some(mock_glyph(fid, g, is_emoji, width)),
        )
    };

    let build_reference = |text: &str, font_size: Pixels, runs: &[FontRun], width: f32| {
        let mut layout =
            system.layout_line_with_direction(text, font_size, runs, BaseDirection::Ltr);
        let replacements: Vec<_> = collect_candidates(text, runs, &layout)
            .into_iter()
            .filter_map(|c| {
                let glyphs = c.glyphs?;
                if !glyphs.contiguous || !(glyphs.missing || (c.color && !glyphs.native_color)) {
                    return None;
                }
                let (font_id, id, adv) =
                    mock_glyph(c.font_id, &text[c.source.clone()], c.color, width);
                Some(Replacement {
                    glyph_range: glyphs.range,
                    font_id,
                    glyph: ShapedGlyph {
                        id,
                        position: glyphs.position,
                        index: c.source.start,
                        is_emoji: c.color,
                    },
                    width_delta: px(adv) - (glyphs.end_x - glyphs.position.x),
                })
            })
            .collect();
        apply_replacements(&mut layout, replacements);
        layout
    };

    let unreplaced_missing = |text: &str, runs: &[FontRun], layout: &LineLayout| {
        let missing_indices = layout
            .runs
            .iter()
            .filter(|r| r.font_id.0 & CANVAS_FONT_BIT == 0)
            .flat_map(|r| &r.glyphs)
            .filter(|g| g.id.0 == 0)
            .map(|g| g.index);
        system.missing_glyphs(text, runs, missing_indices)
    };

    // Pure direct cases: CJK, JA, KO, single char, and multi-FontRun.
    let direct_cases: Vec<(&str, Vec<FontRun>)> = vec![
        (
            "中",
            vec![FontRun {
                len: "中".len(),
                font_id: inter,
            }],
        ),
        (
            "中文测试，你好。",
            vec![FontRun {
                len: "中文测试，你好。".len(),
                font_id: inter,
            }],
        ),
        (
            "日本語のテスト",
            vec![FontRun {
                len: "日本語のテスト".len(),
                font_id: inter,
            }],
        ),
        (
            "한국어테스트",
            vec![FontRun {
                len: "한국어테스트".len(),
                font_id: inter,
            }],
        ),
        (
            "中文粗体",
            vec![
                FontRun {
                    len: "中文".len(),
                    font_id: inter,
                },
                FontRun {
                    len: "粗体".len(),
                    font_id: inter_bold,
                },
            ],
        ),
        (
            "中文等宽",
            vec![
                FontRun {
                    len: "中文".len(),
                    font_id: inter,
                },
                FontRun {
                    len: "等宽".len(),
                    font_id: mono_regular,
                },
            ],
        ),
    ];

    for width in [16.0_f32, 15.3_f32] {
        for (text, runs) in &direct_cases {
            let direct = build_direct(text, px(16.0), runs, width)
                .unwrap_or_else(|| panic!("expected direct path for {text:?}"));
            let reference = build_reference(text, px(16.0), runs, width);
            assert_eq!(
                direct.ascent.0.to_bits(),
                reference.ascent.0.to_bits(),
                "{text}"
            );
            assert_eq!(
                direct.descent.0.to_bits(),
                reference.descent.0.to_bits(),
                "{text}"
            );
            assert_eq!(direct.runs.len(), reference.runs.len(), "{text}");
            if width == 16.0 {
                assert_eq!(
                    direct.width.0.to_bits(),
                    reference.width.0.to_bits(),
                    "{text}"
                );
            } else {
                assert!((f32::from(direct.width) - f32::from(reference.width)).abs() <= 1e-3);
            }
            for (dr, rr) in direct.runs.iter().zip(&reference.runs) {
                assert_eq!(dr.font_id, rr.font_id, "{text}");
                assert_eq!(dr.bidi_level, rr.bidi_level, "{text}");
                assert_eq!(dr.glyphs.len(), rr.glyphs.len(), "{text}");
                for (dg, rg) in dr.glyphs.iter().zip(&rr.glyphs) {
                    assert_eq!(dg.id, rg.id, "{text}");
                    assert_eq!(dg.index, rg.index, "{text}");
                    assert_eq!(dg.is_emoji, rg.is_emoji, "{text}");
                    if width == 16.0 {
                        assert_eq!(
                            dg.position.x.0.to_bits(),
                            rg.position.x.0.to_bits(),
                            "{text}"
                        );
                    } else {
                        assert!(
                            (f32::from(dg.position.x) - f32::from(rg.position.x)).abs() <= 1e-3
                        );
                    }
                }
            }
            // Both direct and reference lines leave zero unreplaced missing glyphs.
            assert!(unreplaced_missing(text, runs, &direct).is_empty());
            assert!(unreplaced_missing(text, runs, &reference).is_empty());
        }
    }

    // Non-direct missing-glyph control (Myanmar joins across graphemes, not replaced by Canvas).
    let myanmar = "မြန်မာ";
    let myanmar_runs = [FontRun {
        len: myanmar.len(),
        font_id: inter,
    }];
    assert!(build_direct(myanmar, px(16.0), &myanmar_runs, 16.0).is_none());
    let myanmar_ref = build_reference(myanmar, px(16.0), &myanmar_runs, 16.0);
    assert!(!unreplaced_missing(myanmar, &myanmar_runs, &myanmar_ref).is_empty());

    // `plan_direct_line` itself handles single-codepoint emoji, while
    // `has_rtl_or_bidi_controls` conservatively routes SMP emoji to the fallback path.
    let emoji_runs = [FontRun {
        len: "😀🚀".len(),
        font_id: inter,
    }];
    let emoji_plan = system
        .direct_layout_context(&emoji_runs, px(16.0), |is_missing, _| {
            plan_direct_line("😀🚀", &emoji_runs, |tail, _| is_missing(tail))
        })
        .expect("plan_direct_line handles single-codepoint emoji");
    assert_eq!(emoji_plan, vec![(0, 4, 0, true), (4, 8, 0, true)]);

    // Mixed, covered/whitespace bypassing bidi gate, joining, ZWJ, tab, SMP, and RTL lines fall back.
    for fallback_text in [
        "这是 Rust 2026 测试，包含 3 个模块。",
        "中\u{3000}文",
        "“中文”",
        "中,",
        "中\tA",
        "😀🚀",
        "កfi",
        "12:34\u{00A0}한",
        "कfi",
        "中\u{2060}fi",
        "क्\u{0937}",
        "্\u{09AF}",
        "“”——…",
        "👨‍👩‍👧‍👦",
        "العربية",
        "中\u{200F}文",
    ] {
        let runs = [FontRun {
            len: fallback_text.len(),
            font_id: inter,
        }];
        assert!(
            build_direct(fallback_text, px(16.0), &runs, 16.0).is_none(),
            "expected fallback for {fallback_text:?}"
        );
    }
}
