use std::{cell::RefCell, rc::Rc, sync::Arc};

use ui::{
    AppleTextSystem, Application, Bounds, Context, FontId, FontRun, GlyphId, HeadlessPlatform,
    IntoElement, PlatformTextSystem, Render, RenderGlyphParams, Window, WindowBounds, WindowHandle,
    WindowOptions, div, font, point, prelude::*, px, size,
};

const TEXT_FONT: &str = "Helvetica";
const EMOJI_FONT: &str = "Apple Color Emoji";

fn params(font_id: FontId, glyph_id: GlyphId, is_emoji: bool, x: u8) -> RenderGlyphParams {
    RenderGlyphParams {
        font_id,
        glyph_id,
        font_size: px(14.0),
        subpixel_variant: point(x, 0),
        scale_factor: 2.0,
        is_emoji,
        subpixel_rendering: false,
        dilation: 0,
    }
}

#[test]
fn coretext_raster_bounds_are_empty_only_for_glyphs_without_ink() {
    let text_system = AppleTextSystem::new();
    let text_font = text_system.font_id(&font(TEXT_FONT)).expect("text font");
    let emoji_font = text_system.font_id(&font(EMOJI_FONT)).expect("emoji font");

    for font_id in [text_font, emoji_font] {
        let deleted = params(font_id, GlyphId(0xFFFF), font_id == emoji_font, 0);
        let bounds = text_system.glyph_raster_bounds(&deleted).expect("bounds");
        assert!(
            bounds.is_empty(),
            "deleted glyph in {font_id:?}: {bounds:?}"
        );
    }

    // (font, text, glyphs with ink)
    let cases: &[(FontId, &str, usize)] = &[
        (text_font, " ", 0),
        (text_font, "\u{a0}", 0),
        (text_font, "\u{3000}", 0),
        (text_font, "\u{200b}", 0),
        (text_font, "\u{2066}a b\u{2069}", 2),
        (text_font, "\u{2067}a b\u{2069}", 2),
        (text_font, "\u{2068}a\u{200d}b\u{2069}", 2),
        (text_font, ".", 1),
        (text_font, "_", 1),
        (text_font, "'", 1),
        (text_font, "-", 1),
        // CoreText composes "e\u{301}" to one glyph; "x\u{301}" keeps the zero-advance mark.
        (text_font, "x\u{301}", 2),
        (emoji_font, " ", 0),
        (emoji_font, "\u{200d}", 0),
        (emoji_font, "\u{1f600}", 1),
        (emoji_font, "\u{1f600} \u{1f600}", 2),
    ];
    for &(font_id, text, expected_ink) in cases {
        let runs = [FontRun {
            len: text.len(),
            font_id,
        }];
        let layout = text_system.layout_line(text, px(14.0), &runs);
        let mut ink = 0;
        for run in &layout.runs {
            for glyph in &run.glyphs {
                for x in 0..4 {
                    let params = params(run.font_id, glyph.id, glyph.is_emoji, x);
                    let bounds = text_system.glyph_raster_bounds(&params).expect("bounds");
                    if bounds.is_empty() {
                        assert_eq!(bounds, Bounds::default(), "{text:?} {glyph:?}");
                        continue;
                    }
                    let (bitmap_size, bytes) = text_system
                        .rasterize_glyph(&params, bounds)
                        .expect("rasterize");
                    assert!(
                        bitmap_size.width >= bounds.size.width && bytes.iter().any(|&b| b != 0),
                        "{text:?} {glyph:?}: glyph has bounds {bounds:?} but no ink"
                    );
                    if x == 0 {
                        ink += 1;
                    }
                }
            }
        }
        assert_eq!(ink, expected_ink, "{text:?}: glyphs with ink");
    }
}

struct TextLine(&'static str);

impl Render for TextLine {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .font_family(TEXT_FONT)
            .text_size(px(14.0))
            .child(self.0)
    }
}

#[test]
fn coretext_line_paints_no_sprite_for_spaces_and_bidi_controls() {
    const TEXT: &str =
        "\u{2066}The quick brown fox jumps over the lazy dog\u{2069} 2026/12/09 18:30";
    let platform =
        HeadlessPlatform::new_with_text_system(800, 100, 2.0, Arc::new(AppleTextSystem::new()));
    let handle_cell: Rc<RefCell<Option<WindowHandle<TextLine>>>> = Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(800.0), px(100.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|_| TextLine(TEXT)),
            )
            .expect("open headless window");
        *handle_out.borrow_mut() = Some(window);
    });
    let window = handle_cell.borrow_mut().take().expect("window handle");
    platform
        .windows()
        .into_iter()
        .next()
        .expect("headless window")
        .request_frame();

    let sprites = app.update(|cx| {
        window
            .update(cx, |_, window, _| {
                let scene = window.rendered_scene();
                scene.monochrome_sprites.len() + scene.subpixel_sprites.len()
            })
            .expect("window")
    });
    let visible = TEXT
        .chars()
        .filter(|c| !c.is_whitespace() && !('\u{2066}'..='\u{2069}').contains(c))
        .count();
    assert_eq!(sprites, visible);
}
