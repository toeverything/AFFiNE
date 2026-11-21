//! The paint side of an element snapshot: the window-space box through the
//! paint transformation, the composed opacity, and the style values that
//! the element sets.

use crate::{
    AbsoluteLength, Bounds, Hsla, Interactivity, Pixels, Rgba, Style, StyleRefinement,
    TransformationMatrix, Window, color::BackgroundTag, refineable::IsEmpty,
};
use frame_audit::{PaintSnapshot, SnapshotRect};

fn rgba(color: Hsla) -> [u8; 4] {
    let Rgba { r, g, b, a } = color.into();
    [r, g, b, a].map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8)
}

fn edges(e: crate::Edges<Pixels>) -> [f32; 4] {
    [e.top, e.right, e.bottom, e.left].map(f32::from)
}

/// The 2D transform `[a, b, c, d, tx, ty]` of `m`, or `None` for the identity.
fn transform_entries(m: TransformationMatrix) -> Option<[f32; 6]> {
    let [[a, c], [b, d]] = m.rotation_scale;
    let [tx, ty] = m.translation;
    (m != TransformationMatrix::unit()).then_some([a, b, c, d, tx, ty])
}

/// What `interactivity` paints in `bounds` with the computed `style`. An
/// edge, radius, or shadow value is `Some` only when a style refinement of
/// the element (base, hover, focus, or group hover) sets it; a color or a
/// text value only when the computed style carries it.
pub(crate) fn paint_snapshot(
    interactivity: &Interactivity,
    style: &Style,
    bounds: Bounds<Pixels>,
    window: &Window,
) -> PaintSnapshot {
    let rem = window.rem_size();
    let refinements: Vec<&StyleRefinement> = [&interactivity.base_style]
        .into_iter()
        .chain(interactivity.hover_style.as_deref())
        .chain(interactivity.focus_style.as_deref())
        .chain(interactivity.in_focus_style.as_deref())
        .chain(interactivity.focus_visible_style.as_deref())
        .chain(interactivity.group_hover_style.as_deref().map(|g| &g.style))
        .collect();
    let sets = |f: fn(&StyleRefinement) -> bool| refinements.iter().any(|r| f(r));
    let (width, height) = (bounds.size.width, bounds.size.height);
    let padding = sets(|r| !r.padding.is_empty()).then(|| {
        let p = &style.padding;
        let along = |len: crate::DefiniteLength, base: Pixels| {
            f32::from(len.to_pixels(AbsoluteLength::Pixels(base), rem))
        };
        [
            along(p.top, height),
            along(p.right, width),
            along(p.bottom, height),
            along(p.left, width),
        ]
    });
    let corners = style.corner_radii.clone().to_pixels(rem);
    let font_size = style.text.font_size.map(|size| size.to_pixels(rem));
    let line_height = style.text.line_height.map(|line| {
        let base = style
            .text
            .font_size
            .unwrap_or_else(|| window.text_style().font_size);
        f32::from(line.to_pixels(base, rem))
    });
    PaintSnapshot {
        padding,
        corner_radii: sets(|r| !r.corner_radii.is_empty()).then(|| {
            [
                corners.top_left,
                corners.top_right,
                corners.bottom_right,
                corners.bottom_left,
            ]
            .map(f32::from)
        }),
        border_widths: sets(|r| !r.border_widths.is_empty())
            .then(|| edges(style.border_widths.clone().to_pixels(rem))),
        bg_rgba: style
            .background
            .as_ref()
            .and_then(|fill| fill.color())
            .filter(|bg| bg.tag == BackgroundTag::Solid)
            .map(|bg| rgba(bg.solid)),
        border_rgba: style.border_color.map(rgba),
        fg_rgba: style.text.color.map(rgba),
        font_size: font_size.map(f32::from),
        font_weight: style.text.font_weight.map(|w| w.0.round() as u16),
        line_height,
        has_shadow: sets(|r| r.box_shadow.is_some()).then(|| !style.box_shadow.is_empty()),
        ..PaintSnapshot::new(
            SnapshotRect::from(bounds),
            transform_entries(window.paint_transformation()),
            style.opacity.unwrap_or(1.0) * window.element_opacity(),
        )
    }
}
