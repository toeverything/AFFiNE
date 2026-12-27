//! Devanagari text falls back to a registered system font on Linux.

use std::{borrow::Cow, path::Path, sync::Arc};
use ui::{
    CaretAffinity, CosmicTextSystem, FontRun, PlatformTextSystem, TextSystem, TruncateFrom, font,
    px,
};

const LANGUAGE_NAME: &str = "हिन्दी";

fn read(path: &str) -> Cow<'static, [u8]> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    Cow::Owned(std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display())))
}

/// The bundled interface font, with a tracked font that has Devanagari glyphs if `devanagari`.
fn text_system(devanagari: bool) -> Arc<CosmicTextSystem> {
    let system = CosmicTextSystem::new_without_system_fonts("Inter");
    let mut fonts = vec![read(
        "../tokens/fonts/inter/Inter-VariableFont_slnt,wght.ttf",
    )];
    if devanagari {
        fonts.push(read(
            "../../frontend/component/src/fonts/kalam/Kalam-Regular.ttf",
        ));
    }
    system.add_fonts(fonts).unwrap();
    Arc::new(system)
}

#[test]
fn devanagari_shapes_with_a_registered_fallback_font() {
    for devanagari in [false, true] {
        let system = text_system(devanagari);
        let run = FontRun {
            len: LANGUAGE_NAME.len(),
            font_id: system.font_id(&font("Inter")).unwrap(),
        };
        let layout = system.layout_line(LANGUAGE_NAME, px(15.0), &[run]);
        let complete = layout
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .all(|glyph| glyph.id.0 != 0);
        assert_eq!(complete, devanagari);
        if devanagari {
            let second = LANGUAGE_NAME.find('न').unwrap();
            let caret = layout.caret_x_for_index(second, CaretAffinity::Downstream);
            assert!(px(0.0) < caret && caret < layout.width);
        }
    }
}

#[test]
fn a_font_that_arrives_later_shapes_text_that_was_missing() {
    let system = text_system(false);
    let run = FontRun {
        len: LANGUAGE_NAME.len(),
        font_id: system.font_id(&font("Inter")).unwrap(),
    };
    let layout = || system.layout_line(LANGUAGE_NAME, px(15.0), &[run]);
    let missing = |layout: ui::LineLayout| {
        (layout.runs.iter())
            .flat_map(|run| &run.glyphs)
            .filter(|glyph| glyph.id.0 == 0)
            .count()
    };
    assert_ne!(missing(layout()), 0);
    let kalam = read("../../frontend/component/src/fonts/kalam/Kalam-Regular.ttf");
    system.add_fonts(vec![kalam]).unwrap();
    assert_eq!(missing(layout()), 0);
}

#[test]
fn truncated_devanagari_fits_its_width() {
    let platform = text_system(true);
    let font_id = platform.font_id(&font("Inter")).unwrap();
    let system = Arc::new(TextSystem::new(platform.clone()));
    let text = "क्षेत्र राष्ट्रीय कार्यक्रम";
    for width in [40.0, 80.0, 120.0] {
        let (line, _) = system.line_wrapper(font("Inter"), px(15.0)).truncate_line(
            text.into(),
            px(width),
            "…",
            &[],
            TruncateFrom::End,
        );
        let kept = line.strip_suffix('…').expect("a truncated line");
        assert!(text.starts_with(kept), "{line}");
        let run = FontRun {
            len: line.len(),
            font_id,
        };
        let shaped = platform.layout_line(&line, px(15.0), &[run]);
        assert!(shaped.width <= px(width), "{line}: {:?}", shaped.width);
    }
}
