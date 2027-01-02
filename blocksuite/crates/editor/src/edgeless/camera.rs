//! Spatial camera, coordinate conversion, and BlockSuite dot-grid spacing for Edgeless mode.

use ui::{Motion, MotionCurve, Pixels, Point, Size, TransformationMatrix, point, px};

/// Minimum allowed Edgeless zoom factor (10%).
pub const MIN_ZOOM: f32 = 0.1;
/// Maximum allowed Edgeless zoom factor (600%).
pub const MAX_ZOOM: f32 = 6.0;
/// Additive step applied by zoom-in / zoom-out controls (`±0.25`).
const ZOOM_STEP: f32 = 0.25;
/// Duration of smooth Edgeless camera zoom/fit transitions in milliseconds.
pub const CAMERA_TRANSITION_MS: f64 = 170.0;
/// Duration of the Edgeless Shape tool subpanel slide-out transition in milliseconds.
pub const SHAPE_PICKER_MOTION_MS: f64 = 230.0;

/// Axis-aligned rectangle in Edgeless world coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl WorldRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn center(self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    pub fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    pub fn contains_rect(self, inner: Self) -> bool {
        inner.x >= self.x
            && inner.y >= self.y
            && inner.right() <= self.right()
            && inner.bottom() <= self.bottom()
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let min_x = self.x.min(other.x);
        let min_y = self.y.min(other.y);
        let max_x = self.right().max(other.right());
        let max_y = self.bottom().max(other.bottom());
        Self::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }

    pub fn dilate(self, margin: f32) -> Self {
        Self::new(
            self.x - margin,
            self.y - margin,
            self.w + 2.0 * margin,
            self.h + 2.0 * margin,
        )
    }
}

/// Parse a BlockSuite `"[x,y,w,h]"` string into a [`WorldRect`].
pub fn parse_xywh(xywh: &str) -> Option<WorldRect> {
    let trimmed = xywh.trim();
    let inner = trimmed.strip_prefix('[')?.strip_suffix(']')?;
    let mut parts = inner.split(',').map(|s| s.trim().parse::<f32>().ok());
    let x = parts.next()??;
    let y = parts.next()??;
    let w = parts.next()??;
    let h = parts.next()??;
    if parts.next().is_some()
        || !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
    {
        return None;
    }
    Some(WorldRect::new(x, y, w.max(0.0), h.max(0.0)))
}

/// World-to-screen camera for the infinite Edgeless canvas.
///
/// Mapping: `screen = viewport_origin + (world - pan) * zoom`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgelessCamera {
    /// World X coordinate at the top-left of the viewport.
    pub pan_x: f32,
    /// World Y coordinate at the top-left of the viewport.
    pub pan_y: f32,
    /// Positive zoom factor. Interactive zoom stays in `[MIN_ZOOM, MAX_ZOOM]`.
    pub zoom: f32,
}

impl Default for EdgelessCamera {
    fn default() -> Self {
        Self {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 1.0,
        }
    }
}

impl EdgelessCamera {
    pub fn new(pan_x: f32, pan_y: f32, zoom: f32) -> Self {
        let pan_x = if pan_x.is_finite() { pan_x } else { 0.0 };
        let pan_y = if pan_y.is_finite() { pan_y } else { 0.0 };
        let zoom = if zoom.is_finite() && zoom > 0.0 {
            zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            1.0
        };
        Self { pan_x, pan_y, zoom }
    }

    /// Map a world-space point into window screen coordinates.
    pub fn world_to_screen(
        &self,
        world: Point<Pixels>,
        viewport_origin: Point<Pixels>,
    ) -> Point<Pixels> {
        point(
            px(f32::from(viewport_origin.x) + (f32::from(world.x) - self.pan_x) * self.zoom),
            px(f32::from(viewport_origin.y) + (f32::from(world.y) - self.pan_y) * self.zoom),
        )
    }

    /// Map a window screen-space point into world coordinates.
    pub fn screen_to_world(
        &self,
        screen: Point<Pixels>,
        viewport_origin: Point<Pixels>,
    ) -> Point<Pixels> {
        let z = self.zoom.max(f32::MIN_POSITIVE);
        point(
            px((f32::from(screen.x) - f32::from(viewport_origin.x)) / z + self.pan_x),
            px((f32::from(screen.y) - f32::from(viewport_origin.y)) / z + self.pan_y),
        )
    }

    /// Build the 2D GPU transformation matrix mapping logical world pixels to logical screen pixels.
    pub fn to_transformation_matrix(&self, viewport_origin: Point<Pixels>) -> TransformationMatrix {
        TransformationMatrix {
            rotation_scale: [[self.zoom, 0.0], [0.0, self.zoom]],
            translation: [
                f32::from(viewport_origin.x) - self.pan_x * self.zoom,
                f32::from(viewport_origin.y) - self.pan_y * self.zoom,
            ],
        }
    }

    /// Visible world-space rectangle covered by a viewport of `viewport_size`.
    pub fn visible_world_bounds(&self, viewport_size: Size<Pixels>) -> WorldRect {
        let z = self.zoom.max(f32::MIN_POSITIVE);
        WorldRect::new(
            self.pan_x,
            self.pan_y,
            f32::from(viewport_size.width) / z,
            f32::from(viewport_size.height) / z,
        )
    }

    /// Translate the camera by a screen-space delta (positive `dx`/`dy` drags content right/down).
    pub fn pan_by_screen_delta(&mut self, dx: f32, dy: f32) {
        if !dx.is_finite() || !dy.is_finite() || !self.zoom.is_finite() || self.zoom <= 0.0 {
            return;
        }
        let z = self.zoom.max(MIN_ZOOM);
        let next_x = self.pan_x - dx / z;
        let next_y = self.pan_y - dy / z;
        if next_x.is_finite() && next_y.is_finite() {
            self.pan_x = next_x;
            self.pan_y = next_y;
        }
    }

    /// Normalize a DOM-convention wheel `deltaY` (negative = zoom in, positive = zoom out) into
    /// the next Edgeless zoom factor, matching `@blocksuite/affine-block-surface`
    /// `normalizeWheelDeltaY` (`ZOOM_WHEEL_STEP = 0.1`, `maxStep = 10`).
    pub fn normalize_wheel_delta_y(delta: f32, zoom: f32) -> f32 {
        if !zoom.is_finite() || zoom <= 0.0 {
            return 1.0;
        }
        if delta == 0.0 || !delta.is_finite() {
            return zoom;
        }
        const MAX_STEP: f32 = 10.0;
        let sign = delta.signum();
        let abs = delta.abs();
        let clamped = if abs > MAX_STEP {
            MAX_STEP * sign
        } else {
            delta
        };
        let mut new_zoom = zoom - clamped / 100.0;
        new_zoom += zoom.max(1.0).log10() * (-sign) * (abs / 20.0).min(1.0);
        if !new_zoom.is_finite() {
            return zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        }
        new_zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    }

    /// Change zoom to `new_zoom` while keeping the world point under `anchor_screen` fixed.
    pub fn zoom_at(
        &mut self,
        new_zoom: f32,
        anchor_screen: Point<Pixels>,
        viewport_origin: Point<Pixels>,
    ) {
        let ax = f32::from(anchor_screen.x);
        let ay = f32::from(anchor_screen.y);
        let vx = f32::from(viewport_origin.x);
        let vy = f32::from(viewport_origin.y);
        if !new_zoom.is_finite()
            || new_zoom <= 0.0
            || !ax.is_finite()
            || !ay.is_finite()
            || !vx.is_finite()
            || !vy.is_finite()
        {
            return;
        }
        let world_before = self.screen_to_world(anchor_screen, viewport_origin);
        let next_zoom = new_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let next_pan_x = f32::from(world_before.x) - (ax - vx) / next_zoom;
        let next_pan_y = f32::from(world_before.y) - (ay - vy) / next_zoom;
        if next_pan_x.is_finite() && next_pan_y.is_finite() {
            self.zoom = next_zoom;
            self.pan_x = next_pan_x;
            self.pan_y = next_pan_y;
        }
    }

    /// Zoom in one `+0.25` step anchored at the viewport center.
    pub fn zoom_in(&mut self, viewport_origin: Point<Pixels>, viewport_size: Size<Pixels>) {
        let center = point(
            px(f32::from(viewport_origin.x) + f32::from(viewport_size.width) * 0.5),
            px(f32::from(viewport_origin.y) + f32::from(viewport_size.height) * 0.5),
        );
        self.zoom_at(self.zoom + ZOOM_STEP, center, viewport_origin);
    }

    /// Zoom out one `-0.25` step anchored at the viewport center.
    pub fn zoom_out(&mut self, viewport_origin: Point<Pixels>, viewport_size: Size<Pixels>) {
        let center = point(
            px(f32::from(viewport_origin.x) + f32::from(viewport_size.width) * 0.5),
            px(f32::from(viewport_origin.y) + f32::from(viewport_size.height) * 0.5),
        );
        self.zoom_at(
            (self.zoom - ZOOM_STEP).max(MIN_ZOOM),
            center,
            viewport_origin,
        );
    }

    /// Reset zoom to `1.0` anchored at the viewport center.
    pub fn reset_zoom(&mut self, viewport_origin: Point<Pixels>, viewport_size: Size<Pixels>) {
        let center = point(
            px(f32::from(viewport_origin.x) + f32::from(viewport_size.width) * 0.5),
            px(f32::from(viewport_origin.y) + f32::from(viewport_size.height) * 0.5),
        );
        self.zoom_at(1.0, center, viewport_origin);
    }

    /// Frame `world_bounds` inside `viewport_size` with `padding` screen pixels on all sides.
    pub fn fit_to_bounds(
        &mut self,
        world_bounds: WorldRect,
        viewport_size: Size<Pixels>,
        padding: f32,
    ) {
        let raw_vw = f32::from(viewport_size.width);
        let raw_vh = f32::from(viewport_size.height);
        if !raw_vw.is_finite()
            || !raw_vh.is_finite()
            || !padding.is_finite()
            || !world_bounds.x.is_finite()
            || !world_bounds.y.is_finite()
            || !world_bounds.w.is_finite()
            || !world_bounds.h.is_finite()
        {
            return;
        }
        let vw = raw_vw.max(1.0);
        let vh = raw_vh.max(1.0);
        if world_bounds.is_empty() {
            self.zoom = 1.0;
            self.pan_x = -vw * 0.5;
            self.pan_y = -vh * 0.5;
            return;
        }
        let avail_w = (vw - 2.0 * padding).max(1.0);
        let avail_h = (vh - 2.0 * padding).max(1.0);
        let fit_zoom = (avail_w / world_bounds.w)
            .min(avail_h / world_bounds.h)
            .min(1.0)
            .clamp(MIN_ZOOM, MAX_ZOOM);
        if !fit_zoom.is_finite() || fit_zoom <= 0.0 {
            return;
        }
        let cx = world_bounds.x as f64 + world_bounds.w as f64 * 0.5;
        let cy = world_bounds.y as f64 + world_bounds.h as f64 * 0.5;
        let next_pan_x = (cx - vw as f64 / (2.0 * fit_zoom as f64)) as f32;
        let next_pan_y = (cy - vh as f64 / (2.0 * fit_zoom as f64)) as f32;
        if next_pan_x.is_finite() && next_pan_y.is_finite() {
            self.zoom = fit_zoom;
            self.pan_x = next_pan_x;
            self.pan_y = next_pan_y;
        }
    }

    /// Screen-space phase offset `(phase_x, phase_y)` in `[0, gap)` centering each dot inside
    /// its `gap × gap` tile and anchoring the dot-grid to world `(0, 0)` during panning.
    pub fn dot_grid_phase(&self, gap: f32) -> (f32, f32) {
        let gap = gap.max(1.0);
        let px = -self.pan_x * self.zoom + gap * 0.5;
        let py = -self.pan_y * self.zoom + gap * 0.5;
        (
            if px.is_finite() {
                px.rem_euclid(gap)
            } else {
                0.0
            },
            if py.is_finite() {
                py.rem_euclid(gap)
            } else {
                0.0
            },
        )
    }

    /// World coordinate at the center of `viewport_size`.
    pub fn viewport_center_world(&self, viewport_size: Size<Pixels>) -> (f32, f32) {
        let z = self.zoom.max(f32::MIN_POSITIVE);
        (
            self.pan_x + f32::from(viewport_size.width) / (2.0 * z),
            self.pan_y + f32::from(viewport_size.height) / (2.0 * z),
        )
    }
}

fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Closed-form scheduler-clock transition between two [`EdgelessCamera`] states.
///
/// Interpolates world-space viewport center and zoom with ease-out cubic over
/// [`CAMERA_TRANSITION_MS`] so center-anchored zooms keep the center rock-solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraTransition {
    from_center: (f64, f64),
    to_center: (f64, f64),
    from_zoom: f64,
    to_zoom: f64,
    target: EdgelessCamera,
    clock: Motion,
}

impl CameraTransition {
    fn center_world_f64(cam: EdgelessCamera, viewport_size: Size<Pixels>) -> (f64, f64) {
        let z = (cam.zoom as f64).clamp(MIN_ZOOM as f64, MAX_ZOOM as f64);
        let vw = f32::from(viewport_size.width).max(1.0) as f64;
        let vh = f32::from(viewport_size.height).max(1.0) as f64;
        (
            cam.pan_x as f64 + vw / (2.0 * z),
            cam.pan_y as f64 + vh / (2.0 * z),
        )
    }

    pub fn new(
        from: EdgelessCamera,
        to: EdgelessCamera,
        viewport_size: Size<Pixels>,
        start_ms: f64,
    ) -> Self {
        let from_zoom = if from.zoom.is_finite() {
            (from.zoom as f64).clamp(MIN_ZOOM as f64, MAX_ZOOM as f64)
        } else {
            1.0
        };
        let to_zoom = if to.zoom.is_finite() {
            (to.zoom as f64).clamp(MIN_ZOOM as f64, MAX_ZOOM as f64)
        } else {
            1.0
        };
        Self {
            from_center: Self::center_world_f64(from, viewport_size),
            to_center: Self::center_world_f64(to, viewport_size),
            from_zoom,
            to_zoom,
            target: to,
            clock: Motion::new(
                0.0,
                1.0,
                MotionCurve::Linear,
                start_ms,
                CAMERA_TRANSITION_MS,
            ),
        }
    }

    /// Target camera once the transition finishes (used for smooth mid-flight retargeting).
    pub fn target_camera(&self) -> EdgelessCamera {
        self.target
    }

    pub fn is_finished(&self, now_ms: f64) -> bool {
        self.clock.is_finished(now_ms)
    }

    pub fn camera_at(&self, now_ms: f64, viewport_size: Size<Pixels>) -> EdgelessCamera {
        if self.clock.is_finished(now_ms) {
            return self.target;
        }
        let t = ease_out_cubic(self.clock.value_at(now_ms));
        let zoom_f64 = (self.from_zoom + (self.to_zoom - self.from_zoom) * t)
            .clamp(MIN_ZOOM as f64, MAX_ZOOM as f64);
        let cx = self.from_center.0 * (1.0 - t) + self.to_center.0 * t;
        let cy = self.from_center.1 * (1.0 - t) + self.to_center.1 * t;
        let vw = f32::from(viewport_size.width).max(1.0) as f64;
        let vh = f32::from(viewport_size.height).max(1.0) as f64;
        let pan_x = (cx - vw / (2.0 * zoom_f64)) as f32;
        let pan_y = (cy - vh / (2.0 * zoom_f64)) as f32;
        let zoom = zoom_f64 as f32;
        if !pan_x.is_finite() || !pan_y.is_finite() || !zoom.is_finite() || zoom <= 0.0 {
            return self.target;
        }
        EdgelessCamera { pan_x, pan_y, zoom }
    }
}

/// Closed-form `230ms` ease-out presence for the Edgeless Shape tool subpanel slide-out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapePickerPresence {
    from: f64,
    to: f64,
    clock: Motion,
    pub closing: bool,
}

impl ShapePickerPresence {
    pub fn opening(now_ms: f64) -> Self {
        Self {
            from: 0.0,
            to: 1.0,
            clock: Motion::new(
                0.0,
                1.0,
                MotionCurve::Linear,
                now_ms,
                SHAPE_PICKER_MOTION_MS,
            ),
            closing: false,
        }
    }

    pub fn reopened(self, now_ms: f64) -> Self {
        if self.closing {
            Self {
                from: self.progress(now_ms) as f64,
                to: 1.0,
                clock: Motion::new(
                    0.0,
                    1.0,
                    MotionCurve::Linear,
                    now_ms,
                    SHAPE_PICKER_MOTION_MS,
                ),
                closing: false,
            }
        } else {
            self
        }
    }

    pub fn close(&mut self, now_ms: f64) {
        if !self.closing {
            *self = Self {
                from: self.progress(now_ms) as f64,
                to: 0.0,
                clock: Motion::new(
                    0.0,
                    1.0,
                    MotionCurve::Linear,
                    now_ms,
                    SHAPE_PICKER_MOTION_MS,
                ),
                closing: true,
            };
        }
    }

    pub fn progress(&self, now_ms: f64) -> f32 {
        if self.clock.is_finished(now_ms) {
            return self.to as f32;
        }
        let eased = ease_out_cubic(self.clock.value_at(now_ms));
        (self.from + (self.to - self.from) * eased).clamp(0.0, 1.0) as f32
    }

    pub fn in_flight(&self, now_ms: f64) -> bool {
        !self.clock.is_finished(now_ms)
    }

    pub fn gone(&self, now_ms: f64) -> bool {
        self.closing && self.clock.is_finished(now_ms)
    }
}

/// Exact BlockSuite dot-grid screen spacing (`getBgGridGap` in `get-bg-grip-gap.ts`).
pub fn bg_grid_gap(zoom: f32) -> f32 {
    let step = if zoom < 0.5 {
        2.0
    } else {
        1.0 / zoom.floor().max(1.0)
    };
    (20.0 * step * zoom).clamp(10.0, 50.0).round()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::size;

    #[test]
    fn world_screen_roundtrip_and_matrix_match() {
        let cam = EdgelessCamera::new(-120.0, 45.0, 1.75);
        let origin = point(px(0.0), px(52.0));
        let world = point(px(340.0), px(-80.0));
        let screen = cam.world_to_screen(world, origin);
        let back = cam.screen_to_world(screen, origin);
        assert!((f32::from(back.x) - f32::from(world.x)).abs() < 1e-4);
        assert!((f32::from(back.y) - f32::from(world.y)).abs() < 1e-4);

        let mat = cam.to_transformation_matrix(origin);
        let mapped = mat.apply(world);
        assert!((f32::from(mapped.x) - f32::from(screen.x)).abs() < 1e-4);
        assert!((f32::from(mapped.y) - f32::from(screen.y)).abs() < 1e-4);
    }

    #[test]
    fn cursor_anchored_zoom_preserves_world_point() {
        let mut cam = EdgelessCamera::new(100.0, 200.0, 1.0);
        let origin = point(px(0.0), px(52.0));
        let cursor = point(px(420.0), px(310.0));
        let before = cam.screen_to_world(cursor, origin);
        cam.zoom_at(2.5, cursor, origin);
        let after = cam.screen_to_world(cursor, origin);
        assert!((f32::from(before.x) - f32::from(after.x)).abs() < 1e-3);
        assert!((f32::from(before.y) - f32::from(after.y)).abs() < 1e-3);
    }

    #[test]
    fn bg_grid_gap_clamps_across_zoom_range() {
        for zoom in [0.1, 0.25, 0.5, 1.0, 1.5, 2.0, 4.0, 6.0] {
            let gap = bg_grid_gap(zoom);
            assert!((10.0..=50.0).contains(&gap), "zoom={zoom} gap={gap}");
        }
        assert_eq!(bg_grid_gap(1.0), 20.0);
    }

    #[test]
    fn fit_to_bounds_centers_content() {
        let mut cam = EdgelessCamera::default();
        let bounds = WorldRect::new(0.0, 0.0, 800.0, 600.0);
        let viewport = size(px(1280.0), px(748.0));
        cam.fit_to_bounds(bounds, viewport, 48.0);
        assert!((cam.zoom - 1.0).abs() < 1e-4);
        let center = cam.world_to_screen(point(px(400.0), px(300.0)), point(px(0.0), px(0.0)));
        assert!((f32::from(center.x) - 640.0).abs() < 1e-3);
        assert!((f32::from(center.y) - 374.0).abs() < 1e-3);
    }

    #[test]
    fn parse_xywh_handles_valid_and_invalid() {
        assert_eq!(
            parse_xywh("[-40, 20.5, 800, 600]"),
            Some(WorldRect::new(-40.0, 20.5, 800.0, 600.0))
        );
        assert_eq!(parse_xywh("[1,2,3]"), None);
        assert_eq!(parse_xywh("bad"), None);
    }

    #[test]
    fn camera_transition_interpolates_monotonically_and_anchors_center() {
        let vp = size(px(1280.0), px(748.0));
        let origin = point(px(0.0), px(52.0));
        let from = EdgelessCamera::new(100.0, 50.0, 1.0);
        let mut to = from;
        to.zoom_in(origin, vp);
        let tr = CameraTransition::new(from, to, vp, 100.0);

        let mid = tr.camera_at(185.0, vp);
        assert!(mid.zoom > from.zoom && mid.zoom < to.zoom);
        let (fcx, fcy) = from.viewport_center_world(vp);
        let (mcx, mcy) = mid.viewport_center_world(vp);
        assert!((fcx - mcx).abs() < 1e-3);
        assert!((fcy - mcy).abs() < 1e-3);
        assert!(!tr.is_finished(185.0));

        let end = tr.camera_at(100.0 + CAMERA_TRANSITION_MS, vp);
        assert_eq!(end, to);
        assert!(tr.is_finished(100.0 + CAMERA_TRANSITION_MS));
    }

    #[test]
    fn shape_picker_presence_opens_and_closes_over_230ms() {
        let mut p = ShapePickerPresence::opening(10.0);
        assert_eq!(p.progress(10.0), 0.0);
        let mid = p.progress(125.0);
        assert!(mid > 0.5 && mid < 1.0);
        assert_eq!(p.progress(10.0 + SHAPE_PICKER_MOTION_MS), 1.0);
        assert!(!p.in_flight(10.0 + SHAPE_PICKER_MOTION_MS));

        p.close(300.0);
        assert!(p.closing);
        assert!(p.progress(415.0) < 0.5);
        assert!(p.gone(300.0 + SHAPE_PICKER_MOTION_MS));
    }

    #[test]
    fn normalize_wheel_delta_y_matches_blocksuite_surface_across_trackpad_and_mouse_wheel() {
        // Trackpad small pinch-out (`dom_delta_y = -5.0`) at low (0.25x), 1.0x, and high (3.0x) zoom:
        assert!((EdgelessCamera::normalize_wheel_delta_y(-5.0, 0.25) - 0.30).abs() < 1e-5);
        assert!((EdgelessCamera::normalize_wheel_delta_y(-5.0, 1.0) - 1.05).abs() < 1e-5);
        let expected_3x = 3.05 + 3.0_f32.log10() * 0.25;
        assert!((EdgelessCamera::normalize_wheel_delta_y(-5.0, 3.0) - expected_3x).abs() < 1e-5);

        // Discrete mouse Ctrl+Wheel notch (`dom_delta_y = ±120.0`) clamps linear step to `±0.10`:
        assert!((EdgelessCamera::normalize_wheel_delta_y(-120.0, 0.25) - 0.35).abs() < 1e-5);
        assert!((EdgelessCamera::normalize_wheel_delta_y(-120.0, 1.0) - 1.10).abs() < 1e-5);
        assert!((EdgelessCamera::normalize_wheel_delta_y(120.0, 1.0) - 0.90).abs() < 1e-5);
        let expected_wheel_3x = 3.10 + 3.0_f32.log10();
        assert!(
            (EdgelessCamera::normalize_wheel_delta_y(-120.0, 3.0) - expected_wheel_3x).abs() < 1e-5
        );
        assert_eq!(EdgelessCamera::normalize_wheel_delta_y(0.0, 2.0), 2.0);
    }

    #[test]
    fn non_finite_and_non_positive_inputs_never_corrupt_camera() {
        let bad_vals = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.5];
        for bad in bad_vals {
            let constructed = EdgelessCamera::new(bad, bad, bad);
            assert!(
                constructed.pan_x.is_finite()
                    && constructed.pan_y.is_finite()
                    && constructed.zoom.is_finite()
                    && constructed.zoom >= MIN_ZOOM,
                "new({bad}) produced invalid camera: {constructed:?}"
            );

            let mut cam = EdgelessCamera::new(120.0, -40.0, 1.5);
            let snapshot = cam;
            cam.zoom_at(bad, point(px(300.0), px(200.0)), point(px(0.0), px(0.0)));
            assert_eq!(cam, snapshot, "zoom_at({bad}) must fail closed");

            if !bad.is_finite() {
                cam.pan_by_screen_delta(bad, 10.0);
                cam.pan_by_screen_delta(10.0, bad);
                assert_eq!(cam, snapshot, "pan_by_screen_delta({bad}) must fail closed");

                cam.fit_to_bounds(
                    WorldRect::new(bad, 0.0, 100.0, 100.0),
                    size(px(800.0), px(600.0)),
                    48.0,
                );
                assert_eq!(cam, snapshot, "fit_to_bounds({bad}) must fail closed");
            }

            let normalized = EdgelessCamera::normalize_wheel_delta_y(10.0, bad);
            assert!(
                normalized.is_finite() && normalized >= MIN_ZOOM,
                "normalize_wheel_delta_y(10.0, {bad}) = {normalized}"
            );
        }

        // 1.0 -> 0.75 -> 0.50 -> 0.25 -> 0.10 (MIN_ZOOM): four zoom_out steps must reach MIN_ZOOM.
        let origin = point(px(0.0), px(0.0));
        let vp = size(px(800.0), px(600.0));
        let mut cam = EdgelessCamera::new(0.0, 0.0, 1.0);
        for expected in [0.75, 0.50, 0.25, MIN_ZOOM] {
            cam.zoom_out(origin, vp);
            assert!(
                (cam.zoom - expected).abs() < 1e-5,
                "expected zoom {expected}, got {}",
                cam.zoom
            );
        }

        // Legal MIN_ZOOM + max positive wheel delta must clamp to MIN_ZOOM (never <= 0.0).
        let wheel_at_min = EdgelessCamera::normalize_wheel_delta_y(10.0, MIN_ZOOM);
        assert!(
            wheel_at_min.is_finite() && wheel_at_min >= MIN_ZOOM,
            "normalize_wheel_delta_y(10.0, MIN_ZOOM) = {wheel_at_min}"
        );

        // Large finite bounds whose f32 center would overflow must fail closed without Inf/NaN.
        let mut big_cam = EdgelessCamera::new(42.0, -17.0, 1.0);
        let big_before = big_cam;
        big_cam.fit_to_bounds(WorldRect::new(3e38, 0.0, 1e38, 100.0), vp, 48.0);
        assert_eq!(
            big_cam, big_before,
            "overflowing fit_to_bounds must fail closed"
        );

        // CameraTransition between opposite-sign large finite cameras at t=0.0 must stay finite.
        let from = EdgelessCamera::new(-3e38, -2e38, 1.0);
        let to = EdgelessCamera::new(3e38, 2e38, 2.0);
        let tr = CameraTransition::new(from, to, vp, 100.0);
        let at_start = tr.camera_at(100.0, vp);
        assert!(
            at_start.pan_x.is_finite() && at_start.pan_y.is_finite() && at_start.zoom.is_finite(),
            "CameraTransition at t=0.0 produced non-finite camera: {at_start:?}"
        );
        let at_mid = tr.camera_at(100.0 + CAMERA_TRANSITION_MS * 0.5, vp);
        assert!(
            at_mid.pan_x.is_finite() && at_mid.pan_y.is_finite() && at_mid.zoom.is_finite(),
            "CameraTransition at midpoint produced non-finite camera: {at_mid:?}"
        );
    }
}
