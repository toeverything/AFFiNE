#![cfg(any(target_os = "linux", target_os = "android"))]

use std::{borrow::Cow, sync::Arc};
use ui::{
    BaseDirection, CosmicTextSystem, DevicePixels, FontFallbacks, FontId, FontRun, FontStyle,
    LineLayout, PlatformTextSystem, RenderGlyphParams, ShapedGlyph, font, point, px, size,
};

const INTER: &[u8] = include_bytes!("../../tokens/fonts/inter/Inter-VariableFont_slnt,wght.ttf");
const ARABIC: &[u8] = include_bytes!("../../tokens/fonts/noto/NotoSansArabic-Regular.ttf");
const HEBREW: &[u8] = include_bytes!("../../tokens/fonts/noto/NotoSansHebrew-Regular.ttf");
const MONO: &[u8] = include_bytes!("../../tokens/fonts/ibm-plex-mono/IBMPlexMono-Regular.ttf");
const MASK: [u8; 6] = [17, 93, 255, 0, 127, 42];

fn test_system() -> CosmicTextSystem {
    let system = CosmicTextSystem::new_without_system_fonts("Inter");
    system
        .add_fonts(vec![
            Cow::Borrowed(INTER),
            Cow::Borrowed(HEBREW),
            Cow::Owned(bitmap_font()),
        ])
        .unwrap();
    system
}

fn shape(system: &CosmicTextSystem, text: &str, font_id: FontId, ppem: f32) -> LineLayout {
    system.layout_line(
        text,
        px(ppem),
        &[FontRun {
            len: text.len(),
            font_id,
        }],
    )
}

fn glyphs(layout: &LineLayout) -> impl Iterator<Item = (FontId, u8, &ShapedGlyph)> {
    layout.runs.iter().flat_map(|run| {
        run.glyphs
            .iter()
            .map(|glyph| (run.font_id, run.bidi_level, glyph))
    })
}

fn snapshot(layout: &LineLayout) -> impl std::fmt::Debug + PartialEq + use<> {
    (
        layout.len,
        layout.base_direction,
        layout.font_size,
        layout.width,
        layout.ascent,
        layout.descent,
        layout
            .runs
            .iter()
            .map(|run| {
                (
                    run.font_id,
                    run.bidi_level,
                    run.glyphs
                        .iter()
                        .map(|glyph| (glyph.id, glyph.index, glyph.position, glyph.is_emoji))
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>(),
    )
}

#[test]
fn latin_layout_matches_cosmic_text() {
    use cosmic_text::{Attrs, AttrsList, Family, FontSystem, Hinting, ShapeLine, Shaping, Wrap};

    let text = "Quick office type";
    let system = test_system();
    let font_id = system.font_id(&font("Inter")).unwrap();
    let mut db = cosmic_text::fontdb::Database::new();
    db.load_font_data(INTER.to_vec());
    let mut reference = FontSystem::new_with_locale_and_db("en-US".to_string(), db);
    let attrs = AttrsList::new(&Attrs::new().family(Family::Name("Inter")));
    let expected = ShapeLine::new(&mut reference, text, &attrs, Shaping::Advanced, 4).layout(
        19.,
        None,
        Wrap::None,
        None,
        None,
        Hinting::Disabled,
    );
    let expected = &expected[0];
    let actual = shape(&system, text, font_id, 19.);
    assert_eq!(actual.len, text.len());
    assert_eq!(actual.base_direction, BaseDirection::Ltr);
    assert_eq!(actual.width, px(expected.w));
    assert_eq!(actual.ascent, px(expected.max_ascent));
    assert_eq!(actual.descent, px(expected.max_descent));
    assert_eq!(actual.runs.len(), 1);
    assert_eq!(actual.runs[0].glyphs.len(), expected.glyphs.len());
    for ((id, level, glyph), reference) in glyphs(&actual).zip(&expected.glyphs) {
        assert_eq!(
            (id, level, glyph.id.0, glyph.index),
            (font_id, 0, u32::from(reference.glyph_id), reference.start)
        );
        assert_eq!(
            glyph.position,
            point(
                px(reference.x + reference.x_offset * 19.),
                px(reference.y - reference.y_offset * 19.)
            )
        );
    }
}

#[test]
fn slant_advances_match_glyph_metrics_across_fallback_runs() {
    let system = test_system();
    for explicit_fallback in [false, true] {
        let mut upright = font("Inter");
        if explicit_fallback {
            upright.fallbacks = Some(FontFallbacks(Arc::new(vec!["IBM Plex Mono".into()])));
        }
        let normal = system.font_id(&upright).unwrap();
        let slanted = system.font_id(&upright.italic()).unwrap();
        assert_eq!(
            system.font_weight_and_style(slanted).unwrap().1,
            FontStyle::Oblique
        );

        for (text, ppem, fallback_runs) in [("QdQQer", 19., 0), ("Qd中Q中er", 37., 2)] {
            let plain = shape(&system, text, normal, ppem);
            let italic = shape(&system, text, slanted, ppem);
            assert_eq!(plain.runs.len(), 1 + 2 * fallback_runs);
            assert_eq!(italic.runs.len(), plain.runs.len());
            assert_eq!(glyphs(&italic).count(), glyphs(&plain).count());

            let scale = ppem / system.font_metrics(normal).units_per_em as f32;
            let mut shift = 0.;
            for ((plain_font, _, a), (italic_font, _, b)) in glyphs(&plain).zip(glyphs(&italic)) {
                assert_eq!((a.id, a.index, a.position.y), (b.id, b.index, b.position.y));
                assert_ne!(a.id.0, 0);
                assert!((f32::from(b.position.x - a.position.x) - shift).abs() < 0.001);
                if text[a.index..].starts_with('中') {
                    assert_ne!(plain_font, normal);
                    assert_eq!(italic_font, plain_font);
                } else {
                    assert_eq!((plain_font, italic_font), (normal, slanted));
                    shift += system.advance(slanted, b.id).unwrap().width * scale
                        - system.advance(normal, a.id).unwrap().width * scale;
                }
            }
            assert!(shift.abs() > 0.01);
            assert!((f32::from(italic.width - plain.width) - shift).abs() < 0.001);
            assert_eq!(
                snapshot(&shape(&system, text, slanted, ppem)),
                snapshot(&italic)
            );
        }
    }
}

#[test]
fn mixed_bidi_runs_keep_visual_order_after_separator_and_empty_layouts() {
    let system = test_system();
    let primary = system.font_id(&font("Inter")).unwrap();
    let mixed = "QאבQאבQ";
    let expected = shape(&system, mixed, primary, 19.);
    let indices = glyphs(&expected)
        .map(|(_, level, glyph)| (glyph.index, level))
        .collect::<Vec<_>>();
    assert_eq!(
        indices,
        [(0, 0), (3, 1), (1, 1), (5, 0), (8, 1), (6, 1), (10, 0)]
    );
    assert_eq!(expected.runs.len(), 5);
    assert_ne!(expected.runs[1].font_id, primary);
    for (index, run) in expected.runs.iter().enumerate() {
        assert_eq!(
            run.font_id,
            if index % 2 == 0 {
                primary
            } else {
                expected.runs[1].font_id
            }
        );
        assert!(run.glyphs.iter().all(|glyph| glyph.id.0 != 0));
    }
    let separated = "Quick\r\n\u{2029}QאבQאבQ\nQ";
    let fresh = test_system();
    let fresh_id = fresh.font_id(&font("Inter")).unwrap();
    let separate_layout = shape(&fresh, separated, fresh_id, 23.);
    for _ in 0..3 {
        let empty = shape(&system, "", primary, 12.);
        assert!(empty.runs.is_empty());
        assert_eq!(empty.width, px(0.));
        assert_eq!(
            snapshot(&shape(&system, separated, primary, 23.)),
            snapshot(&separate_layout)
        );
        assert_eq!(
            snapshot(&shape(&system, mixed, primary, 19.)),
            snapshot(&expected)
        );
    }
}

#[test]
fn reused_layout_matches_fresh_layout_across_directions_empty_lines_and_font_spans() {
    let system = test_system();
    let long = "Quick office type with spaces and ligatures. ".repeat(12);
    let cases = [
        (
            long.as_str(),
            BaseDirection::Ltr,
            &[(long.len(), false)][..],
        ),
        ("", BaseDirection::Ltr, &[]),
        (long.as_str(), BaseDirection::Ltr, &[(long.len(), false)]),
        (
            "אבג Quick אבג",
            BaseDirection::Rtl,
            &[("אבג Quick אבג".len(), false)],
        ),
        ("Quick office", BaseDirection::Ltr, &[(6, true), (6, false)]),
        (
            "אבג Quick אבג",
            BaseDirection::Rtl,
            &[("אבג Quick אבג".len(), true)],
        ),
        ("Quick office", BaseDirection::Ltr, &[(6, false), (6, true)]),
        ("Quick office", BaseDirection::Ltr, &[(6, false)]),
    ];
    let layout = |system: &CosmicTextSystem, text, direction, spans: &[(usize, bool)]| {
        let normal = system.font_id(&font("Inter")).unwrap();
        let slanted = system.font_id(&font("Inter").italic()).unwrap();
        let runs = spans
            .iter()
            .map(|&(len, italic)| FontRun {
                len,
                font_id: if italic { slanted } else { normal },
            })
            .collect::<Vec<_>>();
        system.layout_line_with_direction(text, px(19.), &runs, direction)
    };

    for _ in 0..2 {
        for (text, direction, spans) in cases {
            let expected = layout(&test_system(), text, direction, spans);
            let actual = layout(&system, text, direction, spans);
            assert_eq!(snapshot(&actual), snapshot(&expected), "{text:?} {spans:?}");
            assert_eq!(actual.base_direction, direction);
            if text.is_empty() {
                assert_eq!(
                    snapshot(&actual),
                    snapshot(&LineLayout {
                        font_size: px(19.),
                        ..Default::default()
                    })
                );
            }
        }
    }
}

#[test]
fn fallback_chain_spans_and_char_lookups_match_primary_and_charmap() {
    let system = test_system();
    let plain = system.font_id(&font("Inter")).unwrap();
    let mut chained = font("Inter");
    chained.fallbacks = Some(FontFallbacks(Arc::new(vec!["IBM Plex Mono".into()])));
    let primary = system.font_id(&chained).unwrap();
    let normalize = |layout: &LineLayout, id: FontId| {
        let mut layout = layout.clone();
        for run in &mut layout.runs {
            run.font_id = if run.font_id == id {
                plain
            } else {
                run.font_id
            };
        }
        snapshot(&layout)
    };
    for text in ["Quick office type", "\t a\u{7f}!~{|}", "\u{1}x\u{1f} 09"] {
        let expected = shape(&system, text, plain, 19.);
        assert_eq!(
            normalize(&shape(&system, text, primary, 19.), primary),
            snapshot(&expected)
        );
    }
    let mut fallback = None;
    for (text, cuts) in [("ab 中 cd", &[3, 6][..]), ("中x😀中 y", &[3, 4, 8, 11])] {
        let whole = shape(&system, text, primary, 19.);
        let mut runs = Vec::new();
        let mut start = 0;
        for end in cuts.iter().copied().chain([text.len()]) {
            runs.push(FontRun {
                len: end - start,
                font_id: primary,
            });
            start = end;
        }
        assert_eq!(
            snapshot(&system.layout_line(text, px(19.), &runs)),
            snapshot(&whole)
        );
        for (font_id, _, glyph) in glyphs(&whole) {
            if text[glyph.index..].starts_with('中') {
                assert_ne!(font_id, primary, "{text:?}");
                fallback = Some(font_id);
            } else if text.as_bytes()[glyph.index].is_ascii() {
                assert_eq!(font_id, primary, "{text:?}");
            }
        }
    }
    let slanted = system.font_id(&chained.italic()).unwrap();
    let bitmap = bitmap_font();
    for (font_id, bytes) in [
        (primary, INTER),
        (slanted, INTER),
        (fallback.unwrap(), &bitmap[..]),
    ] {
        let charmap = swash::FontRef::from_index(bytes, 0).unwrap().charmap();
        for ch in ['A', 'm', '\t', '\u{7f}', '中', 'א', '😀', '\u{10ffff}'] {
            let expected = Some(charmap.map(ch)).filter(|&id| id != 0);
            let actual = system.glyph_for_char(font_id, ch).map(|id| id.0 as u16);
            assert_eq!(actual, expected, "{font_id:?} {ch:?}");
        }
    }
}

#[test]
fn subpixel_bitmap_mask_matches_padded_alpha_bytes() {
    let system = test_system();
    let font_id = system.font_id(&font("IBM Plex Mono")).unwrap();
    let glyph_id = system.glyph_for_char(font_id, 'm').unwrap();
    let params = RenderGlyphParams {
        font_id,
        glyph_id,
        font_size: px(19.),
        subpixel_variant: point(0, 0),
        scale_factor: 1.,
        is_emoji: false,
        subpixel_rendering: true,
        dilation: 0,
    };
    for (width, height) in [(5, 4), (4, 3), (7, 6), (1, 4), (5, 1)] {
        let mut bounds = system.glyph_raster_bounds(&params).unwrap();
        assert_eq!(bounds.size, size(DevicePixels(5), DevicePixels(4)));
        assert_eq!(bounds.origin, point(DevicePixels(-1), DevicePixels(-3)));
        bounds.size = size(DevicePixels(width), DevicePixels(height));

        let expanded = MASK
            .into_iter()
            .flat_map(|alpha| [alpha; 4])
            .collect::<Vec<_>>();
        let (w, h) = (width as usize, height as usize);
        let mut expected = vec![0; w * h * 4];
        let row_bytes = 3.min(w.saturating_sub(2)) * 4;
        for y in 0..2.min(h.saturating_sub(2)) {
            let start = ((y + 1) * w + 1) * 4;
            expected[start..start + row_bytes]
                .copy_from_slice(&expanded[y * 12..y * 12 + row_bytes]);
        }
        let (actual_size, actual) = system.rasterize_glyph(&params, bounds).unwrap();
        assert_eq!(actual_size, bounds.size);
        assert_eq!(actual, expected, "{width} by {height}");
    }
}

#[test]
fn rtl_leading_digits_and_bidi_isolate_preserve_glyphs_and_visual_order() {
    let system = CosmicTextSystem::new_without_system_fonts("Inter");
    system
        .add_fonts(vec![Cow::Borrowed(INTER), Cow::Borrowed(ARABIC)])
        .unwrap();
    let font_id = system.font_id(&font("Inter")).unwrap();
    let layout_rtl = |text: &str, size_px: f32| {
        system.layout_line_with_direction(
            text,
            px(size_px),
            &[FontRun {
                len: text.len(),
                font_id,
            }],
            BaseDirection::Rtl,
        )
    };

    // Leading European digits in RTL lines must stay present at the right edge
    // and never disappear when laid out with CosmicTextSystem.
    for (text, size_px) in [("1 مستند", 11.0), ("3 مستندات", 11.0), ("3 اسناد", 11.0)]
    {
        let layout = layout_rtl(text, size_px);
        let all: Vec<_> = glyphs(&layout).collect();
        let digit = all
            .iter()
            .find(|(_, _, g)| g.index == 0)
            .unwrap_or_else(|| panic!("missing leading digit glyph for {text:?}"));
        assert_ne!(digit.2.id.0, 0, "leading digit must resolve for {text:?}");
        let max_other_x = all
            .iter()
            .filter(|(_, _, g)| g.index > 0)
            .map(|(_, _, g)| f32::from(g.position.x))
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            f32::from(digit.2.position.x) > max_other_x,
            "{text:?}: leading digit x ({:?}) must sit right of Arabic ({max_other_x})",
            digit.2.position.x
        );
        for pair in all.windows(2) {
            assert!(
                pair[1].2.position.x >= pair[0].2.position.x,
                "{text:?}: glyphs must be ordered left-to-right: {:?} -> {:?}",
                pair[0].2,
                pair[1].2
            );
        }
        // Wrapping at a wide budget must keep the leading digit and non-overlapping x positions.
        let rows = layout.compute_bidi_wrapped_rows(text, px(240.0), None);
        assert_eq!(rows.len(), 1, "{text:?} must fit on one row");
        assert!(
            glyphs(&rows[0].layout).any(|(_, _, g)| g.index == 0),
            "{text:?}: wrapped row must keep leading digit"
        );
    }

    // Isolated RTL values (`FSI`..`PDI`) must keep zero-width controls before the
    // visible glyph at the same x so wrapped bidi rows do not overlap at the left edge.
    for text in [
        "\u{2068}Offline\u{2069}",
        "\u{2068}دون اتصال\u{2069}",
        "ا\u{2068}b\u{2069}ت",
    ] {
        let layout = layout_rtl(text, 12.0);
        let rows = layout.compute_bidi_wrapped_rows(text, px(240.0), None);
        assert_eq!(rows.len(), 1, "{text:?} must fit on one row");
        let visible_xs: Vec<(usize, f32)> = glyphs(&rows[0].layout)
            .filter(|(_, _, g)| {
                text[g.index..].chars().next().is_some_and(|ch| {
                    !matches!(ch, '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}')
                })
            })
            .map(|(_, _, g)| (g.index, f32::from(g.position.x)))
            .collect();
        assert!(
            visible_xs.len() >= 3,
            "{text:?}: expected visible glyphs, got {visible_xs:?}"
        );
        for pair in visible_xs.windows(2) {
            if pair[0].0 != pair[1].0 {
                assert!(
                    pair[1].1 > pair[0].1 + 0.5,
                    "{text:?}: adjacent visible clusters overlapped: {:?} vs {:?}",
                    pair[0],
                    pair[1]
                );
            }
        }
    }
}

// Add one 3 by 2 grayscale strike to a real face. Also map a CJK code point
// to the same glyph so fallback tests can run without system fonts.
fn bitmap_font() -> Vec<u8> {
    let glyph_id = swash::FontRef::from_index(MONO, 0)
        .unwrap()
        .charmap()
        .map('m');
    let mut cmap = Vec::new();
    for value in [0_u16, 1, 3, 10] {
        cmap.extend(value.to_be_bytes());
    }
    cmap.extend(12_u32.to_be_bytes());
    for value in [12_u16, 0] {
        cmap.extend(value.to_be_bytes());
    }
    for value in [
        40_u32,
        0,
        2,
        109,
        109,
        u32::from(glyph_id),
        0x4e2d,
        0x4e2d,
        u32::from(glyph_id),
    ] {
        cmap.extend(value.to_be_bytes());
    }

    // One EBLC strike and one index subtable. Index format 1 locates an
    // EBDT format 1 glyph with small metrics and byte-aligned rows.
    let mut eblc = vec![0; 80];
    eblc[..20].copy_from_slice(&[0, 2, 0, 0, 0, 0, 0, 1, 0, 0, 0, 56, 0, 0, 0, 24, 0, 0, 0, 1]);
    for offset in [48, 50, 56, 58] {
        eblc[offset..offset + 2].copy_from_slice(&glyph_id.to_be_bytes());
    }
    eblc[52..56].copy_from_slice(&[19, 19, 8, 1]);
    eblc[60..].copy_from_slice(&[0, 0, 0, 8, 0, 1, 0, 1, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 11]);
    let mut ebdt = vec![0, 2, 0, 0, 2, 3, 0, 2, 3];
    ebdt.extend(MASK);
    with_tables(&[(*b"cmap", &cmap), (*b"EBLC", &eblc), (*b"EBDT", &ebdt)])
}

fn with_tables(replacements: &[([u8; 4], &[u8])]) -> Vec<u8> {
    let original_count = u16::from_be_bytes(MONO[4..6].try_into().unwrap()) as usize;
    let mut tables = replacements.to_vec();
    for record in MONO[12..12 + 16 * original_count].chunks_exact(16) {
        let tag = record[..4].try_into().unwrap();
        if tables.iter().any(|(name, _)| *name == tag) {
            continue;
        }
        let offset = u32::from_be_bytes(record[8..12].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(record[12..16].try_into().unwrap()) as usize;
        tables.push((tag, &MONO[offset..offset + length]));
    }
    tables.sort_by_key(|(tag, _)| *tag);
    let mut result = vec![0; 12 + 16 * tables.len()];
    result[..4].copy_from_slice(&MONO[..4]);
    result[4..6].copy_from_slice(&(tables.len() as u16).to_be_bytes());
    for (index, (tag, bytes)) in tables.into_iter().enumerate() {
        let offset = result.len();
        let record = 12 + 16 * index;
        result[record..record + 4].copy_from_slice(&tag);
        result[record + 8..record + 12].copy_from_slice(&(offset as u32).to_be_bytes());
        result[record + 12..record + 16].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
        result.extend(bytes);
        result.resize(result.len().next_multiple_of(4), 0);
    }
    result
}
