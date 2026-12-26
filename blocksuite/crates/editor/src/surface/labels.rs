use std::{ops::Range, rc::Rc};

use blocksuite_playground_doc::read::{
    ColorValue, RichText, SurfaceConnector, SurfaceShape, TextAlign, VerticalAlign,
};
use y_octo::{Any, TextDeltaOp};

use crate::{
    PlaygroundTheme,
    rich_text::{LaidOutRichParagraph, RichParagraph, RichParagraphStyle},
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
const GROUP_TITLE_FONT_SIZE: f64 = 12.0;
const GROUP_TITLE_PADDING_X: f64 = 2.0;
const GROUP_TITLE_OFFSET: f64 = 4.0;

pub(super) fn group(
    item: &mut Item,
    title: &RichText,
    b: WorldBounds,
    theme: PlaygroundTheme,
    window: &ui::Window,
) {
    let style = TextStyle {
        color: &ColorValue::Single("--affine-blue".into()),
        font: "Inter",
        size: GROUP_TITLE_FONT_SIZE,
        weight: "400",
        slant: "normal",
        align: TextAlign::Left,
    };
    let [x, y, w, _] = b.xywh;
    if let Some((layout, _)) = style.layout(title, w, theme, window.text_system()) {
        let width = f64::from(f32::from(layout.size().width));
        let h = f64::from(f32::from(layout.size().height));
        let top = y - h - GROUP_TITLE_OFFSET;
        let title_bound = WorldBounds {
            xywh: [x, top, width + GROUP_TITLE_PADDING_X * 2.0, h],
            rotate: 0.,
        };
        item.label(Label {
            layout: Rc::new(layout),
            origin: P(x + GROUP_TITLE_PADDING_X, top),
            pill: Some((title_bound, ui::Hsla::transparent_black())),
        });
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::read::{
        ColorValue, RichText, ShapeStyle, ShapeType, StrokeStyle, SurfaceElement,
        SurfaceElementKind, SurfaceShape, TextAlign, VerticalAlign,
    };
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, IntoElement, Render, WindowBounds,
        WindowOptions, canvas, div, point, prelude::*, px,
    };

    use crate::{
        PlaygroundTheme,
        surface::{SurfaceLayout, layout_surface, paint_surface},
        theme::register_bundled_fonts,
    };

    fn plain_text(s: &str) -> RichText {
        RichText {
            plain: s.to_owned(),
            delta: vec![y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(s.to_owned()),
                format: None,
            }],
        }
    }

    struct GroupPreviewView {
        layout: std::rc::Rc<SurfaceLayout>,
        bg: ui::Hsla,
    }

    impl Render for GroupPreviewView {
        fn render(&mut self, _: &mut ui::Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            let layout = std::rc::Rc::clone(&self.layout);
            div().size_full().bg(self.bg).child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        paint_surface(&layout, bounds, point(px(0.0), px(0.0)), window, cx);
                    },
                )
                .size_full(),
            )
        }
    }

    #[test]
    fn group_title_sits_4px_above_top_edge_in_affine_blue_without_pill_fill() {
        let child = SurfaceElement {
            id: "s1".into(),
            index: "a0".into(),
            hidden: false,
            locked_by_self: false,
            seed: 1,
            rotate: 0.0,
            props: Default::default(),
            kind: SurfaceElementKind::Shape(SurfaceShape {
                shape_type: ShapeType::Rect,
                shape_style: ShapeStyle::General,
                xywh: [40.0, 80.0, 220.0, 90.0],
                radius: 0.1,
                filled: true,
                fill_color: ColorValue::Single("--affine-palette-shape-blue".into()),
                stroke_color: ColorValue::Single("--affine-palette-line-blue".into()),
                stroke_width: 2.0,
                stroke_style: StrokeStyle::Solid,
                roughness: 0.0,
                text: plain_text("Collect"),
                color: ColorValue::Single("--affine-text-primary-color".into()),
                font_family: "Inter".into(),
                font_size: 16.0,
                font_weight: "400".into(),
                font_style: "normal".into(),
                text_align: TextAlign::Center,
                text_vertical_align: VerticalAlign::Center,
                text_display: true,
                padding: [10.0, 10.0],
            }),
        };
        let grp = SurfaceElement {
            id: "g1".into(),
            index: "a1".into(),
            hidden: false,
            locked_by_self: false,
            seed: 2,
            rotate: 0.0,
            props: Default::default(),
            kind: SurfaceElementKind::Group {
                title: plain_text("Research workflow"),
                children: vec!["s1".into()],
            },
        };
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
                    |window, cx| {
                        let layout = std::rc::Rc::new(layout_surface(
                            &[child.clone(), grp.clone()],
                            &Default::default(),
                            theme,
                            window,
                        ));
                        cx.new(|_| GroupPreviewView {
                            layout,
                            bg: theme.palette().background,
                        })
                    },
                )
                .unwrap()
            });
            let hw = platform.windows().pop().unwrap();
            hw.request_frame();
            app.update(|cx| {
                win.read_with(cx, |v, _| {
                    let layout = &v.layout;
                    let grp_idx = layout
                        .item_ids()
                        .position(|id| id == "g1")
                        .expect("group item");
                    let painted = layout.painted_item("g1").expect("painted group");
                    let [gx, gy, _, _] = painted.local_xywh;
                    let pill = layout.group_pill(grp_idx).expect("group title hit rect");
                    // Title must sit completely above the group top edge (`gy`) with a 4 px gap.
                    if (f64::from(f32::from(pill.bottom())) - (gy - 4.0)).abs() >= 0.01 {
                        failures.push(format!(
                            "{theme:?}: expected group title bottom at {} (gy - 4), got {}",
                            gy - 4.0,
                            f32::from(pill.bottom())
                        ));
                    }
                    if (f64::from(f32::from(pill.left())) - gx).abs() >= 0.01 {
                        failures.push(format!(
                            "{theme:?}: expected group title left at {gx}, got {}",
                            f32::from(pill.left())
                        ));
                    }
                    let label = painted.label.as_ref().expect("group label");
                    let (_, pill_color) = label.pill.expect("group title hit bound");
                    if !pill_color.is_transparent() {
                        failures.push(format!(
                            "{theme:?}: JS 0.27.5 group title has no background pill fill"
                        ));
                    }
                    if (label.origin.0 - (gx + 2.0)).abs() >= 0.01 {
                        failures.push(format!(
                            "{theme:?}: expected 2 px left padding ({}), got {}",
                            gx + 2.0,
                            label.origin.0
                        ));
                    }
                    if (label.origin.1 - f64::from(f32::from(pill.top()))).abs() >= 0.01 {
                        failures.push(format!(
                            "{theme:?}: origin.y ({}) must align with title_bound top ({})",
                            label.origin.1,
                            f32::from(pill.top())
                        ));
                    }
                })
                .unwrap();
            });
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
