use std::{ops::Range, sync::Arc};

use ui::gpui_util::ResultExt as _;
use ui::{
    App, Bounds, FontId, Hsla, IntoElement, Pixels, Point, ShapedLine, Styled, TextAlign,
    TextSystem, UnderlineStyle, Window, canvas, fill, point, px, size,
};

use super::{CaretPosition, DecorationKind, IconPaint, LaidOutRichParagraph};

struct CommentColors {
    active: Option<Hsla>,
    default: Option<Hsla>,
    underline: Option<Hsla>,
}

impl LaidOutRichParagraph {
    /// Paint the paragraph with its top-left corner at `origin`: decorations, the given
    /// selection fills, glyphs, strokes, then the given carets.
    pub fn paint_at(
        &self,
        origin: Point<Pixels>,
        selections: &[(Range<u64>, Hsla)],
        carets: &[(CaretPosition, Hsla)],
        hovered_link: Option<&Range<u64>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.paint_with_comment_focus(
            origin,
            selections,
            carets,
            hovered_link,
            None,
            false,
            None,
            (window, cx),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_block_at(
        &self,
        origin: Point<Pixels>,
        clip: Option<Bounds<Pixels>>,
        hovered_link: Option<&Range<u64>>,
        text_selection: Option<&Range<u64>>,
        block_selected: bool,
        focused_comment: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut paint = |window: &mut Window| {
            self.paint_with_comment_focus(
                origin,
                &[],
                &[],
                hovered_link,
                text_selection,
                block_selected,
                focused_comment,
                (window, cx),
            );
        };
        match clip {
            Some(bounds) => window.with_local_paint_mask(ui::ContentMask { bounds }, paint),
            None => paint(window),
        }
    }

    /// Vertical span `(top, bottom)`, relative to the paragraph origin, outside which
    /// [`Self::paint_block_at`] draws nothing into a content mask: the reach of each glyph
    /// (see [`GlyphInkSpan`]), every decoration box, and every inline math image.
    pub(crate) fn ink_extent<const TRANSFORMED: bool>(
        &self,
        glyphs: &mut GlyphInkSpan<'_, TRANSFORMED>,
    ) -> (f32, f32) {
        let mut span = (f32::INFINITY, f32::NEG_INFINITY);
        for d in &self.decorations {
            glyphs.include(
                &mut span,
                f32::from(d.bounds.top()),
                f32::from(d.bounds.bottom()),
            );
        }
        for (line, fragments) in self.iter_lines_with_fragments() {
            if TRANSFORMED {
                // The hovered underline sits two pixels below the baseline.
                glyphs.include(
                    &mut span,
                    f32::from(line.top),
                    f32::from(line.baseline_y) + 2.0,
                );
            }
            for fragment in fragments {
                if let Some((_, img_size, ascent)) = &fragment.math {
                    let top = f32::from((line.baseline_y - *ascent).max(line.top));
                    glyphs.include(&mut span, top, top + f32::from(img_size.height));
                } else {
                    glyphs.widen(&fragment.shaped, f32::from(line.baseline_y), &mut span);
                }
            }
        }
        span
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_with_comment_focus(
        &self,
        origin: Point<Pixels>,
        selections: &[(Range<u64>, Hsla)],
        carets: &[(CaretPosition, Hsla)],
        hovered_link: Option<&Range<u64>>,
        text_selection: Option<&Range<u64>>,
        block_selected: bool,
        focused_comment: Option<&str>,
        (window, cx): (&mut Window, &mut App),
    ) {
        let translated = |b: Bounds<Pixels>| Bounds::new(origin + b.origin, b.size);
        let style = &self.style;
        let mut comment_colors: Option<CommentColors> = None;
        for d in &self.decorations {
            let bounds = translated(d.bounds);
            match &d.kind {
                DecorationKind::Highlight | DecorationKind::ReferenceChip(_) => {
                    window.paint_quad(fill(bounds, d.color));
                }
                DecorationKind::MentionChip(_, state) => {
                    let overlaps = |r: &Range<u64>| {
                        r.start < d.source_utf16.end && d.source_utf16.start < r.end
                    };
                    let active = block_selected
                        || hovered_link.is_some_and(overlaps)
                        || text_selection.is_some_and(overlaps)
                        || selections.iter().any(|(r, _)| overlaps(r));
                    if let Some(bg) = super::mention::mention_bg_color(style.theme, *state, active)
                    {
                        window.paint_quad(fill(bounds, bg).corner_radii(px(4.0)));
                    }
                }
                DecorationKind::CodePill => window.paint_quad(
                    fill(bounds, d.color)
                        .corner_radii(px(style.code_radius))
                        .border_widths(px(style.code_border_width))
                        .border_color(style.code_border),
                ),
                DecorationKind::LatexChip(_) => {}
                DecorationKind::DocGlyph(icon) => {
                    IconPaint::from_def(icon.def()).paint(bounds, d.color, window, cx)
                }
                DecorationKind::Comment(anchors) => {
                    let colors = comment_colors.get_or_insert_with(|| CommentColors {
                        active: style
                            .theme
                            .css_var("--affine-v2-block-comment-highlightActive"),
                        default: style
                            .theme
                            .css_var("--affine-v2-block-comment-highlightDefault"),
                        underline: style
                            .theme
                            .css_var("--affine-v2-block-comment-highlightUnderline"),
                    });
                    let open = anchors.iter().any(|(_, open)| *open);
                    let active = focused_comment.is_some_and(|focused| {
                        anchors.iter().any(|(id, _)| id.as_str() == focused)
                    });
                    let background = if active {
                        colors.active
                    } else if open {
                        colors.default
                    } else {
                        None
                    };
                    if let Some(color) = background {
                        window.paint_quad(fill(bounds, color));
                    }
                    if open && let Some(color) = colors.underline {
                        let underline = Bounds::new(
                            point(bounds.origin.x, bounds.bottom() - px(2.0)),
                            size(bounds.size.width, px(2.0)),
                        );
                        window.paint_quad(fill(underline, color));
                    }
                }
                _ => {}
            }
        }
        for (range, color) in selections {
            for rect in self.selection_rects(range.start, range.end) {
                window.paint_quad(fill(translated(rect), *color));
            }
        }
        for (line, fragments) in self.iter_lines_with_fragments() {
            for fragment in fragments {
                let frag_x = fragment.text_x(line.x);
                if let Some((image, img_size, ascent)) = &fragment.math {
                    let top_y = (line.baseline_y - *ascent).max(line.top);
                    let bounds = Bounds::new(origin + point(frag_x, top_y), *img_size);
                    let _ = window.paint_image(
                        bounds,
                        bounds,
                        ui::Corners::all(px(0.0)),
                        image.clone(),
                        0,
                        false,
                    );
                    continue;
                }
                let shaped = &fragment.shaped;
                let glyph_origin = origin + point(frag_x, line.baseline_y - shaped.ascent);
                shaped
                    .paint(
                        glyph_origin,
                        shaped.ascent + shaped.descent,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .log_err();
            }
        }
        for d in &self.decorations {
            if matches!(d.kind, DecorationKind::ReferenceDivider) {
                window.paint_underline(
                    origin + d.bounds.origin,
                    d.bounds.size.width,
                    &UnderlineStyle {
                        thickness: d.bounds.size.height,
                        color: Some(d.color),
                        wavy: false,
                    },
                );
            } else if matches!(
                d.kind,
                DecorationKind::Underline | DecorationKind::Strikethrough
            ) {
                window.paint_quad(fill(translated(d.bounds), d.color));
            } else if matches!(d.kind, DecorationKind::Link(_))
                && hovered_link
                    .is_some_and(|r| r.start < d.source_utf16.end && d.source_utf16.start < r.end)
            {
                let lines = self.lines();
                let line = &lines[lines.partition_point(|line| line.top < d.bounds.origin.y)];
                let stroke = Bounds::new(
                    point(d.bounds.origin.x, line.baseline_y + px(1.)),
                    size(d.bounds.size.width, px(1.)),
                );
                window.paint_quad(fill(translated(stroke), d.color));
            }
        }
        self.paint_carets(origin, carets, window);
    }

    /// Paint only the carets, for callers that clip the paragraph but not its carets.
    pub fn paint_carets(
        &self,
        origin: Point<Pixels>,
        carets: &[(CaretPosition, Hsla)],
        window: &mut Window,
    ) {
        for (position, color) in carets {
            let rect = self.caret_rect(*position);
            window.paint_quad(fill(Bounds::new(origin + rect.origin, rect.size), *color));
        }
    }
}

/// The vertical span of glyph baselines pushed out by the reach of the renderer's glyph
/// cull ([`ui::glyph_cull_reach`]), with the reach looked up once for each font and size.
pub(crate) struct GlyphInkSpan<'a, const TRANSFORMED: bool = false> {
    text_system: &'a TextSystem,
    reaches: Vec<(FontId, Pixels, f32)>,
}

impl<'a> GlyphInkSpan<'a> {
    pub(crate) fn new(text_system: &'a TextSystem) -> Self {
        Self::empty(text_system)
    }

    pub(crate) fn for_transformed_text(text_system: &'a TextSystem) -> GlyphInkSpan<'a, true> {
        GlyphInkSpan::empty(text_system)
    }
}

impl<'a, const TRANSFORMED: bool> GlyphInkSpan<'a, TRANSFORMED> {
    fn empty(text_system: &'a TextSystem) -> Self {
        Self {
            text_system,
            reaches: Vec::new(),
        }
    }

    fn include(&self, span: &mut (f32, f32), top: f32, bottom: f32) {
        if TRANSFORMED && !(top.is_finite() && bottom.is_finite() && top <= bottom) {
            *span = (f32::NEG_INFINITY, f32::INFINITY);
        } else {
            *span = (span.0.min(top), span.1.max(bottom));
        }
    }

    /// Widen `span` to the baselines of the glyphs of `shaped`, painted with its baseline
    /// at `baseline`, pushed out by the reach of their font. Outside this span the renderer
    /// skips every glyph, so a caller that skips the line draws the same pixels.
    pub(crate) fn widen(&mut self, shaped: &ShapedLine, baseline: f32, span: &mut (f32, f32)) {
        for run in &shaped.runs {
            let Some(first) = run.glyphs.first() else {
                continue;
            };
            // Bitmap strikes and color emoji have bounds independent of the outline box.
            if TRANSFORMED
                && run.glyphs.iter().any(|glyph| {
                    glyph.is_emoji
                        || !f32::from(glyph.position.y).is_finite()
                        || !f32::from(glyph.position.x).is_finite()
                })
            {
                *span = (f32::NEG_INFINITY, f32::INFINITY);
                return;
            }
            let (mut low, mut high) = (first.position.y, first.position.y);
            for glyph in &run.glyphs[1..] {
                if glyph.position.y < low {
                    low = glyph.position.y;
                } else if glyph.position.y > high {
                    high = glyph.position.y;
                }
            }
            let reach = self.reach(run.font_id, shaped.font_size);
            self.include(
                span,
                baseline + f32::from(low) - reach,
                baseline + f32::from(high) + reach,
            );
        }
    }

    fn reach(&mut self, font_id: FontId, font_size: Pixels) -> f32 {
        if let Some(&(_, _, reach)) = self
            .reaches
            .iter()
            .find(|(id, size, _)| *id == font_id && *size == font_size)
        {
            return reach;
        }
        let bounds = self.text_system.bounding_box(font_id, font_size);
        let reach = if TRANSFORMED {
            let [x, y, w, h] = [
                bounds.origin.x,
                bounds.origin.y,
                bounds.size.width,
                bounds.size.height,
            ]
            .map(f32::from);
            if [x, y, w, h].into_iter().all(f32::is_finite) && w > 0.0 && h > 0.0 {
                h.max(y.abs()).max((y + h).abs()) + 2.0
            } else {
                f32::INFINITY
            }
        } else {
            f32::from(ui::glyph_cull_reach(bounds.size.height))
        };
        self.reaches.push((font_id, font_size, reach));
        reach
    }
}

/// The caller can supply highlights and carets for any number of local or remote users.
pub struct RichParagraphElement {
    pub layout: Arc<LaidOutRichParagraph>,
    pub hovered_link: Option<Range<u64>>,
    pub selections: Vec<(Range<u64>, Hsla)>,
    pub carets: Vec<(CaretPosition, Hsla)>,
}

impl RichParagraphElement {
    pub fn new(layout: Arc<LaidOutRichParagraph>) -> Self {
        Self {
            layout,
            hovered_link: None,
            selections: Vec::new(),
            carets: Vec::new(),
        }
    }

    fn paint(self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let layout = &self.layout;
        // Glyphs and decorations stay inside the element; carets may sit on its edge.
        window.with_content_mask(Some(ui::ContentMask { bounds }), |window| {
            layout.paint_at(
                bounds.origin,
                &self.selections,
                &[],
                self.hovered_link.as_ref(),
                window,
                cx,
            );
        });
        layout.paint_carets(bounds.origin, &self.carets, window);
    }
}

impl IntoElement for RichParagraphElement {
    type Element = ui::Canvas<()>;

    fn into_element(self) -> Self::Element {
        let size = self.layout.size();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| self.paint(bounds, window, cx),
        )
        .w(size.width)
        .h(size.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_text::{RichParagraph, RichParagraphStyle, WrapAffinity};
    use ui::{
        AppContext as _, Application, FontStyle, HeadlessPlatform, Platform as _, WindowTextSystem,
    };
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    fn insert(text: &str, format: Option<TextAttributes>) -> TextDeltaOp {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(text.into()),
            format,
        }
    }

    struct InlineSample(Arc<LaidOutRichParagraph>);

    impl ui::Render for InlineSample {
        fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            let mut element = RichParagraphElement::new(self.0.clone());
            element.selections.push((0..1, ui::rgb(0xddffdd).into()));
            element.carets.push((
                CaretPosition {
                    utf16_offset: 0,
                    affinity: WrapAffinity::Downstream,
                },
                ui::rgb(0xff0000).into(),
            ));
            element
        }
    }

    #[test]
    fn inline_pills_reference_divider_links_selections_carets_and_italic_slant_paint_from_layout() {
        let platform = HeadlessPlatform::new(320, 64, 1.);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
            let reference = Any::Object(Box::new(
                [
                    ("type".into(), Any::String("Subpage".into())),
                    ("pageId".into(), Any::String("Home".into())),
                ]
                .into_iter()
                .collect(),
            ));
            let para = RichParagraph::from_delta(vec![
                insert("A ", None),
                insert(
                    "code",
                    Some([("code".into(), Any::True), ("strike".into(), Any::True)].into()),
                ),
                insert(
                    "link",
                    Some([("link".into(), Any::String("https://example.org".into()))].into()),
                ),
                insert(" ", Some([("reference".into(), reference)].into())),
            ])
            .unwrap();
            let ts = WindowTextSystem::new(cx.text_system().clone());
            let style = RichParagraphStyle::default();
            let layout = Arc::new(para.layout(&ts, &style, 320.));
            let decorations = layout.inline_decorations();
            let code = decorations
                .iter()
                .find(|d| d.kind == DecorationKind::CodePill)
                .unwrap();
            assert_eq!(code.source_utf16, 2..6);
            assert!(
                decorations
                    .iter()
                    .any(|d| d.kind == DecorationKind::Strikethrough)
            );
            assert!(decorations.iter().any(
                |d| matches!(d.kind, DecorationKind::Link(_)) && d.source_utf16 == (6..10)
            ));
            assert!(
                !decorations
                    .iter()
                    .any(|d| d.kind == DecorationKind::Underline)
            );
            let chip = decorations
                .iter()
                .find(|d| matches!(d.kind, DecorationKind::ReferenceChip(_)))
                .unwrap();
            assert_eq!(chip.source_utf16, 10..11);
            let rect = layout.selection_rects(10, 11)[0];
            assert_eq!(rect.origin.x, chip.bounds.origin.x);
            assert_eq!(rect.size.width, chip.bounds.size.width);
            assert_eq!(
                layout
                    .hit_test(rect.origin + point(rect.size.width * 0.75, px(1.)))
                    .utf16_offset,
                11
            );
            cx.open_window(
                ui::WindowOptions {
                    window_bounds: Some(ui::WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(320.), px(64.)),
                    ))),
                    ..Default::default()
                },
                |_, cx| cx.new(|_| InlineSample(layout)),
            )
            .unwrap();
        });
        platform.windows()[0].request_frame();
        app.update(|cx| {
            let view = cx.windows()[0].downcast::<InlineSample>().unwrap();
            view.update(cx, |_, window, _| {
                let scene = window.rendered_scene();
                assert!(scene.monochrome_sprites.len() >= 8);
                let [divider] = scene.underlines.as_slice() else {
                    panic!("expected one reference divider");
                };
                assert_eq!(divider.bounds.size.height.0, 1.0);
                assert!(divider.bounds.size.width.0 > 0.0);
                let image = window.render_to_image().unwrap();
                assert!(
                    image.pixels().any(|p| p.0 == [255, 0, 0, 255]),
                    "caret should paint over the selection"
                );
                assert!(
                    image.pixels().any(|p| p.0 == [221, 255, 221, 255]),
                    "selection fill should be visible"
                );
            })
            .unwrap();

            // Variable-font italic slants rasterized glyph ink.
            let system = platform.text_system();
            let measure = |style| {
                let mut font = ui::font("Inter");
                font.style = style;
                let font_id = cx.text_system().resolve_font(&font);
                let text = "Native BlockSuite";
                let font_size = px(24.);
                let line = system.layout_line(
                    text,
                    font_size,
                    &[ui::FontRun {
                        len: text.len(),
                        font_id,
                    }],
                );
                let mut moments = [0.; 2];
                let mut masses = [0.; 2];
                for run in line.runs {
                    for glyph in run.glyphs {
                        if text.as_bytes()[glyph.index] == b' ' {
                            continue;
                        }
                        let params = ui::RenderGlyphParams {
                            font_id: run.font_id,
                            glyph_id: glyph.id,
                            font_size,
                            subpixel_variant: point(0, 0),
                            scale_factor: 1.,
                            is_emoji: false,
                            subpixel_rendering: false,
                            dilation: 0,
                        };
                        let bounds = system.glyph_raster_bounds(&params).unwrap();
                        let (size, mask) = system.rasterize_glyph(&params, bounds).unwrap();
                        let w = size.width.0 as usize;
                        let h = size.height.0 as usize;
                        assert_eq!(mask.len(), w * h);
                        for (i, alpha) in mask.into_iter().enumerate() {
                            let half = usize::from(i / w >= h / 2);
                            let x = bounds.origin.x.0 as f64 + (i % w) as f64;
                            masses[half] += f64::from(alpha);
                            moments[half] += x * f64::from(alpha);
                        }
                    }
                }
                assert!(masses.into_iter().all(|m| m > 0.));
                moments[0] / masses[0] - moments[1] / masses[1]
            };
            let normal = measure(FontStyle::Normal);
            let italic = measure(FontStyle::Italic);
            assert!(
                italic > normal + 0.5,
                "top-minus-bottom ink centroids: italic {italic}, upright {normal}"
            );
        });
    }

    #[test]
    fn comment_decorations_paint_theme_tokens_across_light_and_dark_runs() {
        use crate::rich_text::ThemeMode;

        struct CommentSample {
            layout: Arc<LaidOutRichParagraph>,
            focused: Option<&'static str>,
        }

        impl ui::Render for CommentSample {
            fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
                let layout = self.layout.clone();
                let focused = self.focused;
                let size = layout.size();
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        layout.paint_block_at(
                            bounds.origin,
                            None,
                            None,
                            None,
                            false,
                            focused,
                            window,
                            cx,
                        );
                    },
                )
                .w(size.width)
                .h(size.height)
            }
        }

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let platform = HeadlessPlatform::new(320, 64, 1.);
            let style = RichParagraphStyle::from_theme(mode);
            let active_bg = ui::Background::from(
                style
                    .theme
                    .css_var("--affine-v2-block-comment-highlightActive")
                    .expect("active comment highlight"),
            );
            let default_bg = ui::Background::from(
                style
                    .theme
                    .css_var("--affine-v2-block-comment-highlightDefault")
                    .expect("default comment highlight"),
            );
            let underline_bg = ui::Background::from(
                style
                    .theme
                    .css_var("--affine-v2-block-comment-highlightUnderline")
                    .expect("comment underline"),
            );

            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_bundled_fonts(cx).unwrap();
                let para = RichParagraph::from_delta(vec![
                    insert("open", Some([("comment-c1".into(), Any::True)].into())),
                    insert(" ", None),
                    insert("focus", Some([("comment-c2".into(), Any::True)].into())),
                    insert(" ", None),
                    insert("closed", Some([("comment-c3".into(), Any::False)].into())),
                ])
                .unwrap();
                let ts = WindowTextSystem::new(cx.text_system().clone());
                let layout = Arc::new(para.layout(&ts, &style, 320.));
                cx.open_window(
                    ui::WindowOptions {
                        window_bounds: Some(ui::WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(320.), px(64.)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|_| CommentSample {
                            layout,
                            focused: Some("c2"),
                        })
                    },
                )
                .unwrap();
            });
            platform.windows()[0].request_frame();
            app.update(|cx| {
                let view = cx.windows()[0].downcast::<CommentSample>().unwrap();
                view.update(cx, |_, window, _| {
                    let scene = window.rendered_scene();
                    let active_quads = scene
                        .quads
                        .iter()
                        .filter(|q| q.background == active_bg)
                        .count();
                    let default_quads = scene
                        .quads
                        .iter()
                        .filter(|q| q.background == default_bg)
                        .count();
                    let underline_quads = scene
                        .quads
                        .iter()
                        .filter(|q| {
                            q.background == underline_bg
                                && (q.bounds.size.height.as_f32() - 2.0).abs() < 0.01
                        })
                        .count();
                    assert_eq!(active_quads, 1, "mode={mode:?} active highlight count");
                    assert_eq!(default_quads, 1, "mode={mode:?} open highlight count");
                    assert_eq!(
                        underline_quads, 2,
                        "mode={mode:?} underline count for open runs"
                    );
                })
                .unwrap();
            });
        }
    }
}
