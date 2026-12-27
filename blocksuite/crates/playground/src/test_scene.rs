//! Shared headless scene, cursor, and scale-conversion helpers for playground tests.

use ui::{
    ApplicationHandle, Bounds, CursorStyle, FrameSnapshot, HeadlessPlatform, HeadlessWindow, Hsla,
    Modifiers, MouseMoveEvent, Pixels, PlatformInput, Point, ScaledPixels, Scene, WindowHandle,
};

use crate::block_flow::FlowRect;

/// Snapshot bounds of `id` as a logical [`FlowRect`].
pub(crate) fn snapshot_rect(frame: &FrameSnapshot, id: &str) -> FlowRect {
    let b = &frame.elements[id].bounds;
    FlowRect::new(b.x, b.y, b.width, b.height)
}

/// Converts device-space scene bounds to a logical [`FlowRect`] using `scale`.
pub(crate) fn logical_rect(bounds: &Bounds<ScaledPixels>, scale: f32) -> FlowRect {
    let inv = if scale > 0.0 { 1.0 / scale } else { 1.0 };
    FlowRect::new(
        bounds.origin.x.as_f32() * inv,
        bounds.origin.y.as_f32() * inv,
        bounds.size.width.as_f32() * inv,
        bounds.size.height.as_f32() * inv,
    )
}

/// Converts a logical [`FlowRect`] to device-space `[x, y, w, h]` using `scale`.
pub(crate) fn scaled_rect(rect: FlowRect, scale: f32) -> [f32; 4] {
    [rect.x, rect.y, rect.w, rect.h].map(|v| v * scale)
}

/// Reads the cursor style requested by the hovered elements of `window`'s last rendered frame.
pub(crate) fn cursor_style<V: 'static>(
    app: &ApplicationHandle,
    window: WindowHandle<V>,
) -> Option<CursorStyle> {
    app.update(|cx| window.update(cx, |_, w, _| w.cursor_style()))
        .expect("window")
}

/// Moves the pointer to `position`, pumps tasks, renders one frame, and returns the cursor style.
pub(crate) fn move_pointer_and_cursor<V: 'static>(
    headless: &HeadlessWindow,
    platform: &HeadlessPlatform,
    app: &ApplicationHandle,
    window: WindowHandle<V>,
    position: Point<Pixels>,
) -> Option<CursorStyle> {
    headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    platform.run_until_parked();
    headless.request_frame();
    cursor_style(app, window)
}

/// Runs `f` with the last rendered [`Scene`] and its device `scale_factor`.
pub(crate) fn with_scene<V: 'static, R>(
    app: &ApplicationHandle,
    window: WindowHandle<V>,
    f: impl FnOnce(&Scene, f32) -> R,
) -> R {
    app.update(|cx| window.update(cx, |_, w, _| f(w.rendered_scene(), w.scale_factor())))
        .expect("window")
}

/// Whether `window`'s last rendered scene contains a quad matching `rect` (within `tolerance`
/// logical pixels) with background `fill`.
pub(crate) fn has_quad_fill<V: 'static>(
    app: &ApplicationHandle,
    window: WindowHandle<V>,
    rect: FlowRect,
    fill: Hsla,
    tolerance: f32,
) -> bool {
    with_scene(app, window, |scene, scale| {
        scene.quads.iter().any(|q| {
            let b = logical_rect(&q.bounds, scale);
            (b.x - rect.x).abs() <= tolerance
                && (b.y - rect.y).abs() <= tolerance
                && (b.w - rect.w).abs() <= tolerance
                && (b.h - rect.h).abs() <= tolerance
                && q.background == fill.into()
        })
    })
}
