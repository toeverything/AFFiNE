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

pub(super) fn group(
    item: &mut Item,
    title: &RichText,
    b: WorldBounds,
    theme: PlaygroundTheme,
    window: &ui::Window,
) {
    let style = TextStyle {
        color: &ColorValue::Single("--affine-text-secondary-color".into()),
        font: "Inter",
        size: 14.,
        weight: "500",
        slant: "normal",
        align: TextAlign::Left,
    };
    let [x, y, w, _] = b.xywh;
    if let Some((layout, _)) = style.layout(title, w, theme, window.text_system()) {
        let width = f64::from(f32::from(layout.size().width));
        let h = f64::from(f32::from(layout.size().height));
        let pill = WorldBounds {
            xywh: [x + 8., y - h / 2. - 2., width + 10., h + 4.],
            rotate: 0.,
        };
        item.label(Label {
            layout: Rc::new(layout),
            origin: P(x + 13., y - h / 2.),
            pill: Some((pill, theme.palette().background_secondary)),
        });
    }
}
