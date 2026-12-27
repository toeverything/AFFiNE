//! Device-pixel-aligned `0.5 px` hairline divider primitive.
//!
//! At `1x` DPR, a `0.5 px` solid background rectangle can round to zero device pixels under
//! edge-snapped layout bounds. This module provides [`snap_hairline_span`] and the [`Hairline`]
//! element ([`hairline_h`], [`hairline_v`]) so dividers keep a `0.5 px` layout footprint while
//! painting a crisp, full-color stroke of at least one device pixel at every DPR.

use ui::{Bounds, Canvas, Hsla, IntoElement, Pixels, Styled, canvas, point, px, relative, size};

/// Logical CSS thickness of a hairline divider (`0.5 px`).
pub const HAIRLINE_LOGICAL_PX: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HairlineAxis {
    Horizontal,
    Vertical,
}

/// Alignment of the snapped stroke within its logical slot along the thin axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HairlineAlign {
    /// Center on the logical slot (default for standalone separators).
    #[default]
    Center,
    /// Align to the trailing edge (bottom for horizontal, end for vertical).
    End,
}

/// Device-pixel thickness of a `0.5 px` hairline at `scale_factor`.
///
/// Mirrors half-toward-zero stroke rounding with a minimum of one device pixel (`1` dp at `1x`,
/// `1.5x`, `2x`, and `3x`; `2` dp at `4x`).
#[inline]
fn hairline_device_pixels(scale_factor: f32) -> f32 {
    ((HAIRLINE_LOGICAL_PX * scale_factor + 0.5).ceil() - 1.0).max(1.0)
}

/// Snaps a 1D hairline span `[start, end]` onto exact integer device-pixel edges.
///
/// Returns `(snapped_start, snapped_thickness)` in logical pixels so edge-snapped painting always
/// rasterizes to at least one device pixel without disappearing at `1x` DPR.
#[inline]
pub fn snap_hairline_span(
    start: f32,
    end: f32,
    scale_factor: f32,
    align: HairlineAlign,
) -> (f32, f32) {
    let dp = hairline_device_pixels(scale_factor);
    let start_dp = match align {
        HairlineAlign::Center => (0.5 * (start + end) * scale_factor - 0.5 * dp).round(),
        HairlineAlign::End => (end * scale_factor).round() - dp,
    };
    let start_px = start_dp / scale_factor;
    let end_px = (start_dp + dp) / scale_factor;
    (start_px, end_px - start_px)
}

fn hairline_paint_bounds(
    bounds: Bounds<Pixels>,
    axis: HairlineAxis,
    align: HairlineAlign,
    scale_factor: f32,
) -> Option<Bounds<Pixels>> {
    let origin_x = f32::from(bounds.origin.x);
    let origin_y = f32::from(bounds.origin.y);
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    match axis {
        HairlineAxis::Horizontal => {
            if width <= 0.0 {
                return None;
            }
            let (y, h) = snap_hairline_span(origin_y, origin_y + height, scale_factor, align);
            Some(Bounds::new(
                point(bounds.origin.x, px(y)),
                size(bounds.size.width, px(h)),
            ))
        }
        HairlineAxis::Vertical => {
            if height <= 0.0 {
                return None;
            }
            let (x, w) = snap_hairline_span(origin_x, origin_x + width, scale_factor, align);
            Some(Bounds::new(
                point(px(x), bounds.origin.y),
                size(px(w), bounds.size.height),
            ))
        }
    }
}

/// A `0.5 px` hairline divider element that renders at least one device pixel at every DPR.
#[derive(Clone, Copy, Debug)]
pub struct Hairline {
    axis: HairlineAxis,
    align: HairlineAlign,
    length: Option<Pixels>,
    color: Hsla,
}

impl Hairline {
    fn horizontal(color: Hsla) -> Self {
        Self {
            axis: HairlineAxis::Horizontal,
            align: HairlineAlign::Center,
            length: None,
            color,
        }
    }

    fn vertical(color: Hsla) -> Self {
        Self {
            axis: HairlineAxis::Vertical,
            align: HairlineAlign::Center,
            length: None,
            color,
        }
    }

    /// Sets an explicit length along the long axis instead of filling the parent.
    pub fn length(mut self, length: Pixels) -> Self {
        self.length = Some(length);
        self
    }

    /// Aligns the snapped stroke to the trailing edge (bottom for horizontal, end for vertical).
    pub fn align_end(mut self) -> Self {
        self.align = HairlineAlign::End;
        self
    }
}

/// Creates a horizontal `0.5 px` [`Hairline`] that fills its parent width unless
/// [`Hairline::length`] is set.
pub fn hairline_h(color: Hsla) -> Hairline {
    Hairline::horizontal(color)
}

/// Creates a vertical `0.5 px` [`Hairline`] that fills its parent height unless
/// [`Hairline::length`] is set.
pub fn hairline_v(color: Hsla) -> Hairline {
    Hairline::vertical(color)
}

impl IntoElement for Hairline {
    type Element = Canvas<()>;

    fn into_element(self) -> Self::Element {
        let axis = self.axis;
        let align = self.align;
        let color = self.color;
        let el = canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if let Some(rect) =
                    hairline_paint_bounds(bounds, axis, align, window.scale_factor())
                {
                    window.paint_quad(ui::fill(rect, color));
                }
            },
        )
        .flex_none();
        match (axis, self.length) {
            (HairlineAxis::Horizontal, Some(len)) => el.w(len).h(px(HAIRLINE_LOGICAL_PX)),
            (HairlineAxis::Horizontal, None) => el.w_full().h(px(HAIRLINE_LOGICAL_PX)),
            (HairlineAxis::Vertical, Some(len)) => el.w(px(HAIRLINE_LOGICAL_PX)).h(len),
            (HairlineAxis::Vertical, None) => el.w(px(HAIRLINE_LOGICAL_PX)).h(relative(1.0)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_half_toward_zero(v: f32) -> f32 {
        if v >= 0.0 {
            (v + 0.5).ceil() - 1.0
        } else {
            (v - 0.5).floor() + 1.0
        }
    }

    #[test]
    fn hairline_thickness_across_scale_factors() {
        let cases = [
            (0.5, 1.0),
            (1.0, 1.0),
            (1.5, 1.0),
            (2.0, 1.0),
            (2.625, 1.0),
            (3.0, 1.0),
            (4.0, 2.0),
        ];
        for (scale, expected_dp) in cases {
            assert_eq!(hairline_device_pixels(scale), expected_dp, "scale={scale}");
        }
    }

    #[test]
    fn snapped_span_survives_edge_rounding_at_all_dprs_and_alignments() {
        let scales = [1.0_f32, 1.25, 1.5, 2.0, 2.625, 2.75, 3.0, 4.0];
        let positions = [0.0_f32, 0.25, 0.5, 13.3, 47.5, 48.0, 137.5, 999.7];
        let heights = [0.0_f32, 0.5];
        let aligns = [HairlineAlign::Center, HairlineAlign::End];
        for scale in scales {
            let expected_dp = hairline_device_pixels(scale);
            for pos in positions {
                for h in heights {
                    for align in aligns {
                        let (start, thickness) = snap_hairline_span(pos, pos + h, scale, align);
                        let top_dp = round_half_toward_zero(start * scale);
                        let bottom_dp = round_half_toward_zero((start + thickness) * scale);
                        assert_eq!(
                            bottom_dp - top_dp,
                            expected_dp,
                            "scale={scale} pos={pos} h={h} align={align:?} start={start} thickness={thickness}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn paint_bounds_handles_horizontal_vertical_and_empty_long_axis() {
        // Horizontal bottom-aligned hairline whose layout height rounded to 0 at 1x stays inside [0, 48].
        let collapsed = Bounds::new(point(px(8.0), px(48.0)), size(px(300.0), px(0.0)));
        let painted =
            hairline_paint_bounds(collapsed, HairlineAxis::Horizontal, HairlineAlign::End, 1.0)
                .expect("non-empty width paints");
        assert_eq!(f32::from(painted.origin.x), 8.0);
        assert_eq!(f32::from(painted.size.width), 300.0);
        assert_eq!(f32::from(painted.origin.y), 47.0);
        assert_eq!(f32::from(painted.size.height), 1.0);

        // At 2x DPR, the same bottom-aligned hairline is 0.5 logical px (1 dp) at [47.5, 48.0].
        let painted_2x =
            hairline_paint_bounds(collapsed, HairlineAxis::Horizontal, HairlineAlign::End, 2.0)
                .expect("non-empty width paints at 2x");
        assert_eq!(f32::from(painted_2x.origin.y), 47.5);
        assert_eq!(f32::from(painted_2x.size.height), 0.5);

        // Vertical centered hairline at 1x and 2x.
        let v_slot = Bounds::new(point(px(120.0), px(6.0)), size(px(0.5), px(24.0)));
        let v_1x =
            hairline_paint_bounds(v_slot, HairlineAxis::Vertical, HairlineAlign::Center, 1.0)
                .expect("non-empty height paints at 1x");
        assert_eq!(f32::from(v_1x.size.width), 1.0);
        assert_eq!(f32::from(v_1x.origin.y), 6.0);
        assert_eq!(f32::from(v_1x.size.height), 24.0);

        let v_2x =
            hairline_paint_bounds(v_slot, HairlineAxis::Vertical, HairlineAlign::Center, 2.0)
                .expect("non-empty height paints at 2x");
        assert_eq!(f32::from(v_2x.origin.x), 120.0);
        assert_eq!(f32::from(v_2x.size.width), 0.5);

        // Zero long axis produces None.
        let empty_h = Bounds::new(point(px(0.0), px(10.0)), size(px(0.0), px(0.5)));
        assert!(
            hairline_paint_bounds(
                empty_h,
                HairlineAxis::Horizontal,
                HairlineAlign::Center,
                1.0
            )
            .is_none()
        );
        let empty_v = Bounds::new(point(px(10.0), px(0.0)), size(px(0.5), px(0.0)));
        assert!(
            hairline_paint_bounds(empty_v, HairlineAxis::Vertical, HairlineAlign::Center, 1.0)
                .is_none()
        );
    }
}
