use std::{ops::Range, rc::Rc};

use blocksuite_playground_doc::read::{
    ColorValue, RichText, SurfaceConnector, SurfaceShape, TextAlign, VerticalAlign,
};
use y_octo::{Any, TextDeltaOp};

use crate::{
    PlaygroundTheme,
    block_flow::{InlineAlign, InlineBaseline, InlineLayout, InlineStyle, layout_inline},
    edgeless::WorldRect,
    rich_text::{LaidOutRichParagraph, RichParagraph, RichParagraphStyle},
    theme::FONT_SANS,
};

use super::{
    P, WorldBounds,
    connector::Route,
    paint::{Item, Label, SurfaceLayout},
    parse_css_font_stack,
};

impl SurfaceLayout {
    /// Get the world bounds of a UTF-16 range in a painted label.
    pub fn label_range_bounds(
        &self,
        id: &str,
        range: Range<usize>,
    ) -> Option<ui::Bounds<ui::Pixels>> {
        let item = self.painted_item(id)?;
        let label = item.label.as_ref()?;
        let origin = label.origin.ui();
        let clip = item.label_clip.map(WorldBounds::ui);
        label
            .layout
            .selection_rects(range.start as u64, range.end as u64)
            .into_iter()
            .filter_map(|rect| {
                let mut rect = ui::Bounds::new(rect.origin + origin, rect.size);
                if let Some(clip) = &clip {
                    rect = rect.intersect(clip);
                }
                (rect.size.width > ui::px(0.0) && rect.size.height > ui::px(0.0))
                    .then(|| item.transform.map_bounds_pixels(rect))
            })
            .reduce(|bounds, rect| bounds.union(&rect))
    }
}

pub(super) struct TextStyle<'a> {
    pub color: &'a ColorValue,
    pub font: &'a str,
    pub size: f64,
    pub weight: &'a str,
    pub slant: &'a str,
    pub align: TextAlign,
}
impl TextStyle<'_> {
    pub fn layout(
        &self,
        text: &RichText,
        width: f64,
        theme: PlaygroundTheme,
        ts: &ui::WindowTextSystem,
    ) -> Option<(LaidOutRichParagraph, f64)> {
        if text.is_empty() {
            return None;
        }
        let mut delta = text.delta.clone();
        if matches!(self.slant, "italic" | "oblique") {
            for op in &mut delta {
                if let TextDeltaOp::Insert { format, .. } = op {
                    format
                        .get_or_insert_with(Default::default)
                        .entry("italic".into())
                        .or_insert(Any::True);
                }
            }
        }
        let (primary, extra_fallbacks) = parse_css_font_stack(self.font);
        let resolved_family =
            if primary == crate::theme::FONT_SANS || primary == crate::theme::FONT_CODE {
                primary
            } else {
                let available = ts.all_font_names();
                std::iter::once(primary.as_str())
                    .chain(extra_fallbacks.iter().map(String::as_str))
                    .find(|fam| available.iter().any(|a| a.eq_ignore_ascii_case(fam)))
                    .unwrap_or(crate::theme::FONT_SANS)
                    .to_string()
            };
        let mut fallbacks = extra_fallbacks;
        if !fallbacks.iter().any(|f| f == crate::theme::FONT_SANS) {
            fallbacks.push(crate::theme::FONT_SANS.to_string());
        }
        fallbacks.extend(
            crate::default_font_fallbacks()
                .fallback_list()
                .iter()
                .cloned(),
        );
        let mut style = RichParagraphStyle {
            font_family: resolved_family.into(),
            font_size: self.size as f32,
            base_weight: ui::FontWeight(self.weight.parse().unwrap_or(if self.weight == "bold" {
                700.
            } else {
                400.
            })),
            align: match self.align {
                TextAlign::Left => ui::TextAlign::Left,
                TextAlign::Center => ui::TextAlign::Center,
                TextAlign::Right => ui::TextAlign::Right,
            },
            text_color: super::paint::resolve(theme, self.color),
            gfx_per_delta_rtl: true,
            ..RichParagraphStyle::from_theme(theme.mode())
        };
        let mut face = ui::font(style.font_family.clone());
        face.weight = style.base_weight;
        face.fallbacks = Some(ui::FontFallbacks(std::sync::Arc::new(fallbacks)));
        let id = ts.resolve_font(&face);
        let size = ui::px(style.font_size);
        let ascent = f32::from(ts.ascent(id, size));
        let descent = f32::from(ts.descent(id, size)).abs();
        let gap = f32::from(ts.line_gap(id, size));
        style.line_height = ascent + descent;
        style.baseline_offset = Some(ascent);
        Some((
            RichParagraph::from_delta(delta)
                .ok()?
                .layout(ts, &style, width.max(1.) as f32),
            f64::from(gap),
        ))
    }
}
pub(super) fn shape(
    item: &mut Item,
    s: &SurfaceShape,
    theme: PlaygroundTheme,
    ts: &ui::WindowTextSystem,
) {
    let [x, y, w, h] = s.xywh;
    let [py, px] = s.padding;
    let style = TextStyle {
        color: &s.color,
        font: &s.font_family,
        size: s.font_size,
        weight: &s.font_weight,
        slant: &s.font_style,
        align: s.text_align,
    };
    if s.text_display
        && let Some((layout, gap)) = style.layout(&s.text, w - 2. * px, theme, ts)
    {
        let lh = f64::from(f32::from(layout.size().height)) + layout.lines().len() as f64 * gap;
        let top = match s.text_vertical_align {
            VerticalAlign::Top => py,
            VerticalAlign::Center => ((h - lh) / 2.).max(py),
            VerticalAlign::Bottom => h - py - lh,
        };
        item.label_clip = Some(WorldBounds {
            xywh: [x + px, y, (w - 2. * px).max(0.), h],
            rotate: 0.,
        });
        item.label(Label {
            layout: Rc::new(layout),
            origin: P(x + px, y + top + gap / 2.),
            pill: None,
        });
    }
}

pub(super) fn connector(
    item: &mut Item,
    c: &SurfaceConnector,
    route: &Route,
    theme: PlaygroundTheme,
    window: &ui::Window,
) {
    if c.label_display {
        let l = &c.label_style;
        let style = TextStyle {
            color: &l.color,
            font: &l.font_family,
            size: l.font_size,
            weight: &l.font_weight,
            slant: &l.font_style,
            align: l.text_align,
        };
        let limit = c
            .label_xywh
            .map(|b| b[2])
            .unwrap_or(if c.label_constraints.has_max_width {
                c.label_constraints.max_width
            } else {
                1e6
            });
        if let Some((measured, _)) = style.layout(&c.text, limit, theme, window.text_system()) {
            let width = measured
                .lines()
                .iter()
                .map(|l| f32::from(l.width))
                .fold(0., f32::max)
                .ceil() as f64;
            let width = c.label_xywh.map_or(width, |b| b[2]).max(1.);
            let Some((layout, _)) = style.layout(&c.text, width, theme, window.text_system())
            else {
                return;
            };
            let h = f64::from(f32::from(layout.size().height));
            let p = route.point_at_distance(c.mode, c.label_offset.distance);
            let top = if c.label_xywh.is_some() {
                p.1 - h / 2.
            } else {
                match c.label_offset.anchor.as_str() {
                    "top" => p.1 - h,
                    "bottom" => p.1,
                    _ => p.1 - h / 2.,
                }
            };
            let origin = P(p.0 - width / 2., top);
            item.path_cutout = Some(
                WorldBounds {
                    xywh: c
                        .label_xywh
                        .map_or([origin.0, origin.1, width, h], |[_, _, w, h]| {
                            [p.0 - w / 2., p.1 - h / 2., w, h]
                        }),
                    rotate: 0.,
                }
                .expand(3.5),
            );
            item.label(Label {
                layout: Rc::new(layout),
                origin,
                pill: None,
            });
        }
    }
}

/// BlockSuite `0.27.5` `gfx/group/src/renderer/consts.ts` (`GROUP_TITLE_*`).
pub(crate) const GROUP_TITLE_FONT_SIZE: f32 = 12.0;
pub(crate) const GROUP_TITLE_PADDING_X: f32 = 2.0;
pub(crate) const GROUP_TITLE_OFFSET: f32 = 4.0;

pub(crate) fn group_title_color(theme: PlaygroundTheme) -> ui::Hsla {
    super::paint::resolve(theme, &ColorValue::Single("--affine-blue".into()))
}

fn group_title_line_height(window: &ui::Window) -> f32 {
    let ts = window.text_system();
    let mut face = ui::font(FONT_SANS);
    face.weight = ui::FontWeight(400.0);
    let id = ts.resolve_font(&face);
    let size = ui::px(GROUP_TITLE_FONT_SIZE);
    let ascent = f32::from(ts.ascent(id, size));
    let descent = f32::from(ts.descent(id, size)).abs();
    (ascent + descent).max(GROUP_TITLE_FONT_SIZE)
}

/// Collapse hard line breaks (`\r` / `\n`) into spaces so single-line group title measurement,
/// hit-testing, and painting stay aligned (`gfx/group/src/renderer/utils.ts:18-41`).
pub(crate) fn normalize_group_title(title: &str) -> String {
    let trimmed = title.trim();
    if !trimmed.contains(['\r', '\n']) {
        return trimmed.to_owned();
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_break = false;
    for ch in trimmed.chars() {
        if matches!(ch, '\r' | '\n') {
            if !prev_break {
                out.push(' ');
                prev_break = true;
            }
        } else {
            out.push(ch);
            prev_break = false;
        }
    }
    out
}

fn is_normalized_group_title(title: &str) -> bool {
    title == title.trim() && !title.contains(['\r', '\n'])
}

/// Measure screen-space `(untruncated_width_with_padding, line_height)` for a group title at
/// `12 px` Inter `400` (`gfx/group/src/renderer/utils.ts:18-35`). Returns `None` for empty titles.
/// Callers must pass a title normalized once via [`normalize_group_title`].
pub(crate) fn measure_group_title_metrics(
    normalized_title: &str,
    theme: PlaygroundTheme,
    window: &ui::Window,
) -> Option<(f32, f32)> {
    debug_assert!(
        is_normalized_group_title(normalized_title),
        "measure_group_title_metrics expects input normalized via normalize_group_title"
    );
    if normalized_title.is_empty() {
        return None;
    }
    let style = InlineStyle::new(
        FONT_SANS,
        GROUP_TITLE_FONT_SIZE,
        400.0,
        group_title_color(theme),
    );
    let shaped =
        crate::block_flow::truncate_to_width(window, normalized_title, &style, f32::INFINITY);
    let screen_w = f32::from(shaped.width()) + GROUP_TITLE_PADDING_X * 2.0;
    let screen_h = group_title_line_height(window);
    Some((screen_w, screen_h))
}

/// Single-source world-space title bound for a group at `zoom`
/// (`gfx/group/src/renderer/utils.ts:29-56`), shared by painting, hit-testing, and avoidance.
pub(crate) fn group_title_world_rect(
    group_rect: WorldRect,
    untruncated_screen_w: f32,
    screen_h: f32,
    zoom: f32,
) -> WorldRect {
    let inv_zoom = 1.0 / zoom.max(0.1);
    let world_w = (untruncated_screen_w * inv_zoom).min(group_rect.w.max(0.0));
    let world_h = screen_h * inv_zoom;
    let world_gap = GROUP_TITLE_OFFSET * inv_zoom;
    WorldRect::new(
        group_rect.x,
        group_rect.y - world_h - world_gap,
        world_w,
        world_h,
    )
}

pub(crate) struct GroupTitleLayout {
    pub(crate) inline: InlineLayout,
    pub(crate) world_rect: WorldRect,
}

/// Shape a zoom-invariant single-line group title reusing cached `(untruncated_screen_w, screen_h)`
/// and normalized text from `GroupTitleMeta` (`12 px` Inter `400`, `--affine-blue`, `4 px / zoom`
/// above top edge, single-line ellipsis when wider than `group_rect.w * zoom`).
/// Callers must pass a title normalized once via [`normalize_group_title`].
pub(crate) fn layout_group_title(
    normalized_title: &str,
    group_rect: WorldRect,
    untruncated_screen_w: f32,
    screen_h: f32,
    zoom: f32,
    theme: PlaygroundTheme,
    window: &ui::Window,
) -> Option<GroupTitleLayout> {
    debug_assert!(
        is_normalized_group_title(normalized_title),
        "layout_group_title expects input normalized via normalize_group_title"
    );
    if normalized_title.is_empty() || untruncated_screen_w <= 0.0 || screen_h <= 0.0 {
        return None;
    }
    let zoom = zoom.max(0.1);
    let style = InlineStyle::new(
        FONT_SANS,
        GROUP_TITLE_FONT_SIZE,
        400.0,
        group_title_color(theme),
    );
    let max_screen_w = (group_rect.w * zoom).max(0.0);
    let truncated;
    let display = if untruncated_screen_w > max_screen_w {
        let inner_w = (max_screen_w - GROUP_TITLE_PADDING_X * 2.0).max(0.0);
        truncated =
            crate::block_flow::truncate_to_width(window, normalized_title, &style, inner_w).text;
        truncated.as_ref()
    } else {
        normalized_title
    };
    let inline = layout_inline(
        display,
        &style,
        max_screen_w.max(1.0),
        screen_h,
        InlineBaseline::Of(&style),
        InlineAlign::Left,
        window,
    );
    let world_rect = group_title_world_rect(group_rect, untruncated_screen_w, screen_h, zoom);
    Some(GroupTitleLayout { inline, world_rect })
}

#[cfg(test)]
mod tests {
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, IntoElement, Render, WindowBounds,
        WindowOptions, canvas, div, point, prelude::*, px,
    };

    use crate::{PlaygroundTheme, edgeless::WorldRect, theme::register_bundled_fonts};

    struct GroupTitlePreviewView {
        group_rect: WorldRect,
        theme: PlaygroundTheme,
        bg: ui::Hsla,
        last_rect: WorldRect,
    }

    impl Render for GroupTitlePreviewView {
        fn render(
            &mut self,
            window: &mut ui::Window,
            _: &mut ui::Context<Self>,
        ) -> impl IntoElement {
            let (untrunc_w, screen_h) =
                super::measure_group_title_metrics("Research workflow", self.theme, window)
                    .expect("metrics");
            let title = super::layout_group_title(
                "Research workflow",
                self.group_rect,
                untrunc_w,
                screen_h,
                1.0,
                self.theme,
                window,
            )
            .expect("group title layout");
            let inline = title.inline;
            let rect = title.world_rect;
            self.last_rect = rect;
            div().size_full().bg(self.bg).child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, cx| {
                        inline.paint(
                            point(px(rect.x + super::GROUP_TITLE_PADDING_X), px(rect.y)),
                            window,
                            cx,
                        );
                    },
                )
                .size_full(),
            )
        }
    }

    #[test]
    fn group_title_sits_4px_above_top_edge_in_affine_blue_without_pill_fill() {
        let group_rect = WorldRect::new(40.0, 80.0, 220.0, 90.0);
        let mut failures = Vec::new();
        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let platform = HeadlessPlatform::new(320, 210, 2.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                register_bundled_fonts(cx).unwrap();
            });
            let win = app.update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::from_corners(
                            point(px(0.0), px(0.0)),
                            point(px(320.0), px(210.0)),
                        ))),
                        ..Default::default()
                    },
                    |_window, cx| {
                        cx.new(|_| GroupTitlePreviewView {
                            group_rect,
                            theme,
                            bg: theme.palette().background,
                            last_rect: WorldRect::new(0.0, 0.0, 0.0, 0.0),
                        })
                    },
                )
                .unwrap()
            });
            let hw = platform.windows().pop().unwrap();
            hw.request_frame();
            let (image, pill) = app.update(|cx| {
                win.update(cx, |v, w, _| (w.render_to_image().unwrap(), v.last_rect))
                    .unwrap()
            });
            if (pill.bottom() - (group_rect.y - super::GROUP_TITLE_OFFSET)).abs() >= 0.01 {
                failures.push(format!(
                    "{theme:?}: expected bottom {}, got {}",
                    group_rect.y - super::GROUP_TITLE_OFFSET,
                    pill.bottom()
                ));
            }
            if (pill.x - group_rect.x).abs() >= 0.01 {
                failures.push(format!(
                    "{theme:?}: expected left {}, got {}",
                    group_rect.x, pill.x
                ));
            }
            let bg_rgba = ui::Rgba::from(theme.palette().background);
            let blue_rgba = ui::Rgba::from(super::group_title_color(theme));
            let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as i32;
            let (bg_r, bg_g, bg_b) = (to_u8(bg_rgba.r), to_u8(bg_rgba.g), to_u8(bg_rgba.b));
            let (bl_r, bl_g, bl_b) = (to_u8(blue_rgba.r), to_u8(blue_rgba.g), to_u8(blue_rgba.b));
            let scale = 2.0_f32;
            let x0 = (pill.x * scale).floor().max(0.0) as u32;
            let y0 = (pill.y * scale).floor().max(0.0) as u32;
            let x1 = ((pill.right() * scale).ceil() as u32).min(image.width());
            let y1 = ((pill.bottom() * scale).ceil() as u32).min(image.height());
            let mut best_blue_dist = i32::MAX;
            let mut bg_matches = 0usize;
            for py in y0..y1 {
                for px_x in x0..x1 {
                    let [r, g, b, _] = image.get_pixel(px_x, py).0;
                    let bg_dist =
                        (r as i32 - bg_r).abs() + (g as i32 - bg_g).abs() + (b as i32 - bg_b).abs();
                    if bg_dist <= 3 {
                        bg_matches += 1;
                    } else {
                        let dist = (r as i32 - bl_r).abs()
                            + (g as i32 - bl_g).abs()
                            + (b as i32 - bl_b).abs();
                        best_blue_dist = best_blue_dist.min(dist);
                    }
                }
            }
            if best_blue_dist > 30 {
                failures.push(format!(
                    "{theme:?}: expected rendered glyph pixels near --affine-blue ({bl_r},{bl_g},{bl_b}), min L1 dist={best_blue_dist}"
                ));
            }
            if bg_matches == 0 {
                failures.push(format!(
                    "{theme:?}: expected transparent background pixels matching canvas bg ({bg_r},{bg_g},{bg_b})"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn group_title_zoom_invariance_and_single_line_truncation() {
        let platform = HeadlessPlatform::new(320, 210, 2.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        let narrow = WorldRect::new(40.0, 120.0, 120.0, 80.0);
        let long_title = "Very long narrow group title that must truncate on one line";
        app.update(|cx| {
            let win = cx
                .open_window(Default::default(), |_, cx| cx.new(|_| ui::Empty))
                .unwrap();
            win.update(cx, |_, window, _| {
                let (untrunc_w, screen_h) =
                    super::measure_group_title_metrics(long_title, PlaygroundTheme::Light, window)
                        .expect("metrics");
                let mut baseline_screen_h = None;
                for zoom in [0.5_f32, 1.0, 2.0] {
                    let layout = super::layout_group_title(
                        long_title,
                        narrow,
                        untrunc_w,
                        screen_h,
                        zoom,
                        PlaygroundTheme::Light,
                        window,
                    )
                    .expect("non-empty group title");
                    let actual_h = layout.world_rect.h * zoom;
                    let expected_h = *baseline_screen_h.get_or_insert(actual_h);
                    assert!(
                        (actual_h - expected_h).abs() < 0.05,
                        "zoom={zoom}: screen height {actual_h} != {expected_h}"
                    );
                    let world_gap = narrow.y - layout.world_rect.bottom();
                    assert!(
                        (world_gap - super::GROUP_TITLE_OFFSET / zoom).abs() < 0.05,
                        "zoom={zoom}: gap {world_gap} != {}",
                        super::GROUP_TITLE_OFFSET / zoom
                    );
                    assert!(
                        layout.world_rect.w <= narrow.w + 0.01,
                        "zoom={zoom}: title width {} exceeds group width {}",
                        layout.world_rect.w,
                        narrow.w
                    );
                    assert_eq!(
                        layout.inline.line_count, 1,
                        "zoom={zoom}: group title must stay single-line"
                    );
                }
                let wide = WorldRect::new(40.0, 120.0, 480.0, 80.0);
                let nl_title = super::normalize_group_title("  A\nB\r\n\nC  ");
                assert_eq!(nl_title, "A B C");
                let (nl_w, nl_h) =
                    super::measure_group_title_metrics(&nl_title, PlaygroundTheme::Light, window)
                        .expect("newline metrics");
                let nl_layout = super::layout_group_title(
                    &nl_title,
                    wide,
                    nl_w,
                    nl_h,
                    1.0,
                    PlaygroundTheme::Light,
                    window,
                )
                .expect("newline group title");
                assert_eq!(
                    nl_layout.inline.line_count, 1,
                    "hard newline in wide group title must collapse to a single line"
                );
                let blank = super::normalize_group_title("  \r\n  ");
                assert!(blank.is_empty());
                assert!(
                    super::measure_group_title_metrics(&blank, PlaygroundTheme::Light, window)
                        .is_none(),
                    "blank title must produce None"
                );
                assert!(
                    super::layout_group_title(
                        &blank,
                        wide,
                        nl_w,
                        nl_h,
                        1.0,
                        PlaygroundTheme::Light,
                        window,
                    )
                    .is_none(),
                    "blank title must skip layout"
                );
            })
            .unwrap();
        });
    }
}
