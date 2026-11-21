//! Rounded overflow clips keep their own padding-edge geometry. Intersecting
//! rectangular culling bounds must never move a corner or give a descendant
//! its ancestor's radius (zed#37480).
//!
//! Clip markers live in the unsorted paint operation stream, rather than in
//! GPU batch indices: batching can reorder non-overlapping primitives.
//! Replaying a view replays its markers under the caller's open clips.

use crate::{
    App, Bounds, Corners, Overflow, Pixels, ScaledPixels, Scene, Size, Style, Window, point, size,
};

/// The curved padding edge, in device pixels. Adjacent borders can have
/// different widths, so the inner corner is generally an ellipse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shape {
    pub(crate) bounds: Bounds<ScaledPixels>,
    pub(crate) radii: Corners<Size<ScaledPixels>>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ClipOperation {
    Begin(Shape),
    End,
}

impl Shape {
    fn for_style(style: &Style, bounds: Bounds<Pixels>, rem: Pixels, scale: f32) -> Option<Self> {
        // CSS curves overflow's padding edge only when both axes clip.
        if style.overflow.x == Overflow::Visible || style.overflow.y == Overflow::Visible {
            return None;
        }
        // Match the radii used to paint this element's background and border.
        let radii = style
            .corner_radii
            .to_pixels(rem)
            .clamp_radii_for_quad_size(bounds.size);
        if radii.max() <= Pixels::ZERO {
            return None;
        }
        let widths = style.border_widths.to_pixels(rem);
        let inner = |radius: Pixels, horizontal: Pixels, vertical: Pixels| {
            size(
                ScaledPixels(f32::from((radius - horizontal).max(Pixels::ZERO)) * scale),
                ScaledPixels(f32::from((radius - vertical).max(Pixels::ZERO)) * scale),
            )
        };
        Some(Self {
            bounds: Bounds {
                origin: (bounds.origin + point(widths.left, widths.top)).scale(scale),
                size: size(
                    (bounds.size.width - widths.left - widths.right).max(Pixels::ZERO),
                    (bounds.size.height - widths.top - widths.bottom).max(Pixels::ZERO),
                )
                .scale(scale),
            },
            radii: Corners {
                top_left: inner(radii.top_left, widths.left, widths.top),
                top_right: inner(radii.top_right, widths.right, widths.top),
                bottom_right: inner(radii.bottom_right, widths.right, widths.bottom),
                bottom_left: inner(radii.bottom_left, widths.left, widths.bottom),
            },
        })
    }
}

/// Group scenes. A box moves into its layer, and back, without a new
/// allocation.
pub(crate) type Scenes = Vec<Box<Scene>>;

/// Private scene data; ContentMask and all public primitive layouts stay
/// unchanged. An ordinary rectangular scene never allocates any clip data.
#[derive(Default)]
pub(crate) struct SceneClips {
    /// The open clips, innermost last, each with whether an outer open clip
    /// has the same shape and so already holds its paint.
    pub(crate) shapes: Vec<(Shape, bool)>,
    /// The group scenes of the open clips that hold their own paint,
    /// innermost last. Paint goes to the last one, or to the root without one.
    pub(crate) stack: Scenes,
    /// Whether this frame opened a clip.
    opened: bool,
    /// Cleared group scenes, the next to open on top: a frame that opens its
    /// clips in the same order as the last one gets the same scenes again.
    pub(crate) pool: Scenes,
}

/// Pools the group scenes of the last frame. A frame without clips empties
/// the pool.
pub(crate) fn clear(scene: &mut Scene) {
    let clips = &mut scene.fast_rounded_clip;
    clips.shapes.clear();
    if !std::mem::take(&mut clips.opened) {
        clips.stack.clear();
        return clips.pool.clear();
    }
    for child in clips.stack.drain(..) {
        crate::fast::rounded_clip_scene::recycle(child, &mut clips.pool);
    }
    crate::fast::rounded_clip_scene::recycle_frames(&mut scene.layers.frames, &mut clips.pool);
}

/// The continuation paints descendants; the element's own border and drop
/// shadow remain outside this scope. The shape uses the original element
/// bounds, never the already-intersected rectangular content mask.
pub(crate) fn paint_children(
    style: &Style,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
    paint: impl FnOnce(&mut Window, &mut App),
) {
    let Some(shape) = Shape::for_style(style, bounds, window.rem_size(), window.scale_factor())
    else {
        return paint(window, cx);
    };
    record(&mut window.next_frame.scene, ClipOperation::Begin(shape));
    paint(window, cx);
    record(&mut window.next_frame.scene, ClipOperation::End);
}

/// Explicit operation markers distinguish scope ownership even when a parent
/// and its only child paint exactly the same primitive range. A clip that is
/// not redundant paints into a group scene of its own, which its end finishes
/// and puts into the enclosing scene as one sprite; the root stream records
/// every operation, so a replay opens the same clips again.
pub(crate) fn record(scene: &mut Scene, operation: ClipOperation) {
    let clips = &mut scene.fast_rounded_clip;
    match operation {
        ClipOperation::Begin(shape) => {
            let redundant = clips.shapes.iter().any(|(open, _)| *open == shape);
            clips.shapes.push((shape, redundant));
            if !redundant {
                let mut child = clips.pool.pop().unwrap_or_default();
                child.skip_paint_operations = true;
                clips.stack.push(child);
                clips.opened = true;
            }
        }
        ClipOperation::End => {
            if let Some((shape, false)) = clips.shapes.pop() {
                crate::fast::rounded_clip_scene::close(scene, shape);
            }
        }
    }
    scene
        .paint_operations
        .push(crate::scene::PaintOperation::FastRoundedClip(operation));
}
