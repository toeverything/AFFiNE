//! Fullscreen image preview Lightbox (`overlay.image_lightbox`) opened by double-clicking
//! an `affine:image` block, with uniform aspect-preserving zoom (`25%..400%`), viewport clipping
//! and pan, mouse-wheel zoom, caption bar, and modal key capture.

use blocksuite_playground_doc::read::BlockContent;
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PinchEvent, ScrollDelta, ScrollEvent, div, img, prelude::*, px,
};

use crate::{
    block_flow::{FlowRect, ImageSlot},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    OverlayEvent, OverlayHost, OverlayScene, Overlays, Presence, emit, icon_rotated, place,
};

/// Active fullscreen image Lightbox state.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageLightboxState {
    pub block_id: String,
    pub zoom: f32,
    pub pan: (f32, f32),
    pub drag_origin: Option<(f32, f32)>,
    pub drag_last: Option<(f32, f32)>,
    pub dragged: bool,
    pub presence: Presence,
}

impl Overlays {
    /// Active (non-closing) image Lightbox, if open.
    pub fn image_lightbox(&self) -> Option<&ImageLightboxState> {
        self.image_lightbox
            .as_ref()
            .filter(|lb| !lb.presence.closing)
    }

    /// Open the fullscreen image Lightbox for `block_id` at `1.0x` zoom.
    pub fn open_image_lightbox(&mut self, block_id: String, now_ms: f64) {
        self.close_slash(now_ms);
        self.close_linked_doc(now_ms);
        self.close_link_popup(now_ms);
        self.close_context_menu(now_ms);
        let presence = match self.image_lightbox.take() {
            Some(prev) => prev.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        self.image_lightbox = Some(ImageLightboxState {
            block_id,
            zoom: 1.0,
            pan: (0.0, 0.0),
            drag_origin: None,
            drag_last: None,
            dragged: false,
            presence,
        });
    }

    /// Adjust the Lightbox zoom factor (clamped to `[0.25, 4.0]`; `0.0` resets to `1.0` and clears pan).
    pub fn set_image_lightbox_zoom(&mut self, delta: f32) -> bool {
        let Some(lb) = self
            .image_lightbox
            .as_mut()
            .filter(|lb| !lb.presence.closing)
        else {
            return false;
        };
        let next = if delta == 0.0 {
            1.0
        } else {
            (lb.zoom + delta).clamp(0.25, 4.0)
        };
        let reset_pan = delta == 0.0 || next <= 1.0;
        let changed = (next - lb.zoom).abs() > 0.001 || (reset_pan && lb.pan != (0.0, 0.0));
        lb.zoom = next;
        if reset_pan {
            lb.pan = (0.0, 0.0);
        }
        changed
    }

    /// Pan the zoomed Lightbox image by `(dx, dy)` in logical px.
    pub fn pan_image_lightbox(&mut self, dx: f32, dy: f32) -> bool {
        let Some(lb) = self
            .image_lightbox
            .as_mut()
            .filter(|lb| !lb.presence.closing)
        else {
            return false;
        };
        if (dx.abs() + dy.abs()) < 0.01 {
            return false;
        }
        lb.pan.0 += dx;
        lb.pan.1 += dy;
        true
    }

    /// Close the image Lightbox with a fade-out transition.
    pub fn close_image_lightbox(&mut self, now_ms: f64) -> bool {
        match self
            .image_lightbox
            .as_mut()
            .filter(|lb| !lb.presence.closing)
        {
            Some(lb) => {
                lb.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    pub(super) fn render_image_lightbox<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        images: &std::collections::HashMap<String, ImageSlot>,
        palette: &Palette,
        now_ms: f64,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let lb_mut = self.image_lightbox.as_mut()?;
        let progress = lb_mut.presence.progress(now_ms);
        if lb_mut.presence.closing && progress <= 0.0 {
            return None;
        }
        let interactive = !lb_mut.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        let block_id = lb_mut.block_id.clone();
        let zoom = lb_mut.zoom;
        let (source_id, caption) =
            scene
                .snapshot
                .block(&block_id)
                .and_then(|n| match &n.content {
                    BlockContent::Image {
                        source_id, caption, ..
                    } => Some((source_id.as_str(), caption.as_str())),
                    _ => None,
                })?;
        let Some(ImageSlot::Ready(render_img)) = images.get(source_id) else {
            return None;
        };
        let (win_w, win_h) = scene.window;
        let touch = scene.is_touch || scene.form_factor != crate::block_flow::FormFactor::Desktop;
        let ctrl_h = if touch { 44.0 } else { 30.0 };
        let ctrl_min_w = if touch { 44.0 } else { 30.0 };
        let natural = render_img.size(0);
        let nw = (natural.width.0 as f32).max(1.0);
        let nh = (natural.height.0 as f32).max(1.0);
        let fit_max_w = (win_w - 96.0).max(120.0);
        let fit_max_h = (win_h - 140.0).max(120.0);
        let fit = (fit_max_w / nw).min(fit_max_h / nh).min(1.0);
        // Single uniform scale factor preserves exact aspect ratio across all zoom levels.
        let min_scale = 48.0 / nw.max(nh);
        let scale = (fit * zoom).max(min_scale);
        let img_w = (nw * scale).round().max(1.0);
        let img_h = (nh * scale).round().max(1.0);
        let clip_max_w = (win_w - 24.0).max(120.0);
        let clip_max_h = (win_h - 108.0).max(120.0);
        let viewport_w = img_w.min(clip_max_w).round();
        let viewport_h = img_h.min(clip_max_h).round();
        let max_pan_x = ((img_w - viewport_w).max(0.0)) * 0.5;
        let max_pan_y = ((img_h - viewport_h).max(0.0)) * 0.5;
        lb_mut.pan.0 = lb_mut.pan.0.clamp(-max_pan_x, max_pan_x);
        lb_mut.pan.1 = lb_mut.pan.1.clamp(-max_pan_y, max_pan_y);
        let (pan_x, pan_y) = lb_mut.pan;
        let img_left = ((viewport_w - img_w) * 0.5 + pan_x).round();
        let img_top = ((viewport_h - img_h) * 0.5 + pan_y).round();
        let pct_label = format!("{}%", (zoom * 100.0).round() as i32);

        let make_ctrl = |id: &'static str,
                         snap_id: ui::SnapshotId,
                         label: String,
                         ev: OverlayEvent,
                         cx: &mut Context<V>| {
            let mut el = div()
                .id(id)
                .flex_none()
                .min_w(px(ctrl_min_w))
                .px(px(10.0))
                .h(px(ctrl_h))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .snapshot(snap_id, Some("overlay.image_lightbox"))
                .snapshot_text(label.clone())
                .child(label);
            if interactive {
                let hover = palette.hover;
                el = el
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
            }
            el
        };

        let controls = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .p(px(4.0))
            .rounded(px(8.0))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(make_ctrl(
                "lightbox-zoom-out",
                ui::snap_id!("overlay.image_lightbox.zoom_out"),
                "\u{2212}".into(),
                OverlayEvent::ImageLightboxZoom(-0.25),
                cx,
            ))
            .child(make_ctrl(
                "lightbox-zoom-reset",
                ui::snap_id!("overlay.image_lightbox.zoom_reset"),
                pct_label,
                OverlayEvent::ImageLightboxZoom(0.0),
                cx,
            ))
            .child(make_ctrl(
                "lightbox-zoom-in",
                ui::snap_id!("overlay.image_lightbox.zoom_in"),
                "+".into(),
                OverlayEvent::ImageLightboxZoom(0.25),
                cx,
            ))
            .child(
                div()
                    .id("lightbox-close")
                    .flex_none()
                    .w(px(ctrl_min_w))
                    .h(px(ctrl_h))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover({
                        let hover = palette.hover;
                        move |s| s.bg(hover)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::CloseImageLightbox))
                    .snapshot(
                        "overlay.image_lightbox.close",
                        Some("overlay.image_lightbox"),
                    )
                    .snapshot_text("Close")
                    .child(icon_rotated(
                        "PlusIcon",
                        16.0,
                        std::f32::consts::FRAC_PI_4,
                        palette.icon,
                    )),
            );

        let mut image_el = div()
            .id("image-lightbox-viewport")
            .relative()
            .w(px(viewport_w))
            .h(px(viewport_h))
            .rounded(px(6.0))
            .overflow_hidden()
            .snapshot(
                "overlay.image_lightbox.viewport",
                Some("overlay.image_lightbox"),
            )
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(
                div()
                    .absolute()
                    .left(px(img_left))
                    .top(px(img_top))
                    .w(px(img_w))
                    .h(px(img_h))
                    .snapshot(
                        "overlay.image_lightbox.image",
                        Some("overlay.image_lightbox.viewport"),
                    )
                    .child(img(render_img.clone()).w(px(img_w)).h(px(img_h))),
            );
        if interactive {
            image_el = image_el.on_mouse_down(
                MouseButton::Left,
                cx.listener(|view: &mut V, ev: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    view.dispatch_overlay(
                        OverlayEvent::ImageLightboxDragStart {
                            x: f32::from(ev.position.x),
                            y: f32::from(ev.position.y),
                        },
                        w,
                        cx,
                    );
                }),
            );
        }

        let bottom_bar = div()
            .absolute()
            .left(px(0.0))
            .right(px(0.0))
            .bottom(px(18.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .when(!caption.is_empty(), |el| {
                el.child(
                    div()
                        .px(px(12.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(palette.panel.opacity(0.92))
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .text_color(palette.text_primary)
                        .child(caption.to_string()),
                )
            })
            .child(controls);

        let mut backdrop = place(FlowRect::new(0.0, 0.0, win_w, win_h))
            .id("image-lightbox")
            .bg(ui::hsla(0.0, 0.0, 0.0, 0.72 * progress))
            .opacity(progress)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pb(px(56.0))
            .snapshot("overlay.image_lightbox", Some("root.canvas"))
            .snapshot_focused(interactive)
            .child(image_el)
            .child(bottom_bar);
        if interactive {
            backdrop = backdrop
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view: &mut V, ev: &MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        view.dispatch_overlay(
                            OverlayEvent::ImageLightboxDragStart {
                                x: f32::from(ev.position.x),
                                y: f32::from(ev.position.y),
                            },
                            w,
                            cx,
                        );
                    }),
                )
                .on_mouse_move(cx.listener(|view: &mut V, ev: &MouseMoveEvent, w, cx| {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        cx.stop_propagation();
                        view.dispatch_overlay(
                            OverlayEvent::ImageLightboxDragMove {
                                x: f32::from(ev.position.x),
                                y: f32::from(ev.position.y),
                            },
                            w,
                            cx,
                        );
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|view: &mut V, _ev: &MouseUpEvent, w, cx| {
                        view.dispatch_overlay(OverlayEvent::ImageLightboxDragEnd, w, cx);
                    }),
                )
                .on_pinch(cx.listener(move |view: &mut V, ev: &PinchEvent, w, cx| {
                    cx.stop_propagation();
                    let step = (ev.delta * zoom).clamp(-0.5, 0.5);
                    if step.abs() > 0.001 {
                        view.dispatch_overlay(OverlayEvent::ImageLightboxZoom(step), w, cx);
                    }
                }))
                .on_scroll(cx.listener(|view: &mut V, ev: &ScrollEvent, w, cx| {
                    cx.stop_propagation();
                    if ev.source == ui::ScrollSource::Touch {
                        return;
                    }
                    let step = match ev.delta {
                        ScrollDelta::Pixels(p) => (f32::from(p.y) / 320.0).clamp(-0.25, 0.25),
                        ScrollDelta::Lines(l) => (l.y * 0.25).clamp(-0.5, 0.5),
                    };
                    if step.abs() > 0.001 {
                        view.dispatch_overlay(OverlayEvent::ImageLightboxZoom(step), w, cx);
                    }
                }))
                .on_click(emit(cx, |_: &ClickEvent| {
                    OverlayEvent::ImageLightboxBackdropClick
                }));
        }
        Some(backdrop.into_any_element())
    }

    /// Close the topmost transient overlay for a platform Back action.
    /// Returns `Some(true)` when text-input focus changed, `Some(false)` when a non-input
    /// overlay closed, or `None` when no transient overlay was open.
    pub fn dismiss_transient_for_back(&mut self, now_ms: f64) -> Option<bool> {
        if self.close_image_lightbox(now_ms) || self.close_callout_icon_picker() {
            return Some(false);
        }
        if self.close_code_lang_picker(now_ms) {
            return Some(true);
        }
        if self.bookmark_prompt().is_some() {
            self.close_bookmark_prompt_at(now_ms);
            return Some(true);
        }
        if self.link_field().is_some() {
            self.close_link_field();
            return Some(true);
        }
        if self.close_toolbar_submenu() || self.close_link_popup(now_ms) {
            return Some(false);
        }
        if self.keyboard_toolbar_active_panel().is_some() {
            self.close_keyboard_toolbar_panel();
            return Some(false);
        }
        if self.close_slash(now_ms)
            | self.close_linked_doc(now_ms)
            | self.close_context_menu(now_ms)
        {
            return Some(false);
        }
        None
    }

    pub(super) fn handle_image_lightbox_event(
        &mut self,
        event: &OverlayEvent,
        now_ms: f64,
        effects: &mut super::OverlayEffects,
    ) -> bool {
        match event {
            OverlayEvent::OpenImageLightbox(block_id) => {
                self.open_image_lightbox(block_id.clone(), now_ms);
                effects.redraw = true;
            }
            OverlayEvent::ImageLightboxZoom(delta) => {
                effects.redraw = self.set_image_lightbox_zoom(*delta);
            }
            OverlayEvent::ImageLightboxPan { dx, dy } => {
                effects.redraw = self.pan_image_lightbox(*dx, *dy);
            }
            OverlayEvent::ImageLightboxDragStart { x, y } => {
                if let Some(lb) = self
                    .image_lightbox
                    .as_mut()
                    .filter(|lb| !lb.presence.closing)
                {
                    lb.drag_origin = Some((*x, *y));
                    lb.drag_last = Some((*x, *y));
                    lb.dragged = false;
                }
            }
            OverlayEvent::ImageLightboxDragMove { x, y } => {
                let delta = self
                    .image_lightbox
                    .as_mut()
                    .filter(|lb| !lb.presence.closing)
                    .and_then(|lb| {
                        let (ox, oy) = lb.drag_origin?;
                        if !lb.dragged {
                            if lb.zoom <= 1.001 || (*x - ox).hypot(*y - oy) < 4.0 {
                                return None;
                            }
                            lb.dragged = true;
                            lb.drag_last = Some((*x, *y));
                            return Some((*x - ox, *y - oy));
                        }
                        let (lx, ly) = lb.drag_last?;
                        let (dx, dy) = (*x - lx, *y - ly);
                        if dx.hypot(dy) < 0.5 {
                            return None;
                        }
                        lb.drag_last = Some((*x, *y));
                        Some((dx, dy))
                    });
                if let Some((dx, dy)) = delta {
                    effects.redraw = self.pan_image_lightbox(dx, dy);
                }
            }
            OverlayEvent::ImageLightboxDragEnd => {
                if let Some(lb) = self.image_lightbox.as_mut() {
                    lb.drag_origin = None;
                    lb.drag_last = None;
                }
            }
            OverlayEvent::ImageLightboxBackdropClick => {
                let was_dragged = self.image_lightbox.as_mut().is_some_and(|lb| {
                    let d = lb.dragged;
                    lb.dragged = false;
                    lb.drag_origin = None;
                    lb.drag_last = None;
                    d
                });
                if !was_dragged {
                    effects.redraw = self.close_image_lightbox(now_ms);
                }
            }
            OverlayEvent::CloseImageLightbox => {
                effects.redraw = self.close_image_lightbox(now_ms);
            }
            _ => return false,
        }
        true
    }
}
