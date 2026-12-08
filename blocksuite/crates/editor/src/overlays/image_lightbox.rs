//! Fullscreen image preview Lightbox (`overlay.image_lightbox`) opened by double-clicking
//! an `affine:image` block, with uniform aspect-preserving zoom (`25%..400%`), viewport clipping
//! and pan, mouse-wheel zoom, modal key capture, and the AFFiNE `0.27.5` `ImagePreviewModal`
//! action bar: `‹ n/total ›` over the sibling images │ `Fit` `−` `scale%` `+` │ `Download`
//! `Copy` │ `Delete`, plus the peek view `Close` button.

use blocksuite_playground_doc::read::BlockContent;
use ui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PinchEvent, ScrollDelta, ScrollEvent, div, img, prelude::*, px,
};

use crate::{
    block_flow::{FlowRect, ImageSlot},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    ImageToolbarAction, OverlayEvent, OverlayHost, OverlayScene, Overlays, Presence, emit, icon,
    place,
};

/// `imagePreviewActionBarStyle`: a `36px` bar with `6px` side padding and `8px` gaps.
const ACTION_BAR_H: f32 = 36.0;
const ACTION_BTN: f32 = 24.0;
const ACTION_ICON: f32 = 20.0;
const CLOSE_BTN: f32 = 36.0;
const TOUCH_TARGET: f32 = 44.0;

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
    /// The previous and the next `affine:image` sibling, read at the last render.
    pub neighbors: (Option<String>, Option<String>),
    /// The scale that fits the image to the screen, read at the last render.
    pub fit: f32,
}

/// The `affine:image` siblings of `block_id` in document order, as AFFiNE `0.27.5` collects
/// them with `getPrevs` / `getNexts`, and the position of `block_id` among them.
fn sibling_images(scene: &OverlayScene<'_>, block_id: &str) -> (Vec<String>, usize) {
    let parent = scene
        .snapshot
        .root
        .iter()
        .flat_map(|root| root.walk())
        .find(|node| node.children.iter().any(|c| c.id == block_id));
    let ids: Vec<String> = parent
        .map(|p| {
            p.children
                .iter()
                .filter(|c| matches!(c.content, BlockContent::Image { .. }))
                .map(|c| c.id.clone())
                .collect()
        })
        .unwrap_or_else(|| vec![block_id.to_string()]);
    let index = ids.iter().position(|id| id == block_id).unwrap_or(0);
    (ids, index)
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
            neighbors: (None, None),
            fit: 1.0,
        });
    }

    /// Show the previous (`forward == false`) or the next sibling image; `false` at either end.
    pub fn step_image_lightbox(&mut self, forward: bool, now_ms: f64) -> bool {
        let target = self.image_lightbox().and_then(|lb| {
            if forward {
                lb.neighbors.1.clone()
            } else {
                lb.neighbors.0.clone()
            }
        });
        match target {
            Some(id) => {
                self.open_image_lightbox(id, now_ms);
                true
            }
            None => false,
        }
    }

    /// Before the Lightbox image `block_id` is deleted, move to the next sibling image, else the
    /// previous one, else close, as `ImagePreviewModalImpl.handleDelete` does.
    pub fn image_lightbox_after_delete(&mut self, block_id: &str, now_ms: f64) {
        let Some(lb) = self.image_lightbox().filter(|lb| lb.block_id == block_id) else {
            return;
        };
        match lb.neighbors.1.clone().or_else(|| lb.neighbors.0.clone()) {
            Some(next) => self.open_image_lightbox(next, now_ms),
            None => _ = self.close_image_lightbox(now_ms),
        }
    }

    /// Show the image at its natural size (`100%` scale) and center it.
    fn set_image_lightbox_actual_size(&mut self) -> bool {
        let Some(lb) = self
            .image_lightbox
            .as_mut()
            .filter(|lb| !lb.presence.closing)
        else {
            return false;
        };
        let next = 1.0 / lb.fit;
        let changed = (next - lb.zoom).abs() > 0.001 || lb.pan != (0.0, 0.0);
        lb.zoom = next;
        lb.pan = (0.0, 0.0);
        changed
    }

    /// Adjust zoom relative to Fit, up to 400% of natural size. A zero delta restores Fit.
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
            (lb.zoom + delta).clamp(0.25, 4.0 / lb.fit)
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
        let Some(BlockContent::Image {
            source_id, caption, ..
        }) = scene.snapshot.block(&block_id).map(|node| &node.content)
        else {
            self.image_lightbox = None;
            return None;
        };
        let slot = images.get(source_id);
        let image = match slot {
            Some(ImageSlot::Ready(image)) => Some(image),
            _ => None,
        };
        let (win_w, win_h) = scene.window;
        let touch = scene.is_touch || scene.form_factor.is_touch_form_factor();
        let wrap = touch && win_w < 540.0;
        let separate_navigation = wrap && win_w < 344.0;
        let target = if touch { TOUCH_TARGET } else { ACTION_BTN };
        let row_height = if touch { TOUCH_TARGET } else { ACTION_BAR_H };
        let extra_rows = usize::from(wrap) + usize::from(separate_navigation);
        let extra_bar_height = row_height - ACTION_BAR_H + extra_rows as f32 * (row_height + 4.0);
        let (nw, nh) = image.map_or((280.0, 96.0), |image| {
            let size = image.size(0);
            (
                (size.width.0 as f32).max(1.0),
                (size.height.0 as f32).max(1.0),
            )
        });
        let fit_max_w = (win_w - 96.0).max(120.0);
        let fit_max_h = (win_h - 140.0 - extra_bar_height).max(120.0);
        let fit = (fit_max_w / nw).min(fit_max_h / nh).min(1.0);
        let zoom = lb_mut.zoom.min(4.0 / fit);
        lb_mut.zoom = zoom;
        let scale = fit * zoom;
        let img_w = (nw * scale).round().max(1.0);
        let img_h = (nh * scale).round().max(1.0);
        let clip_max_w = (win_w - 24.0).max(120.0);
        let clip_max_h = (win_h - 108.0 - extra_bar_height).max(120.0);
        let viewport_w = img_w.clamp(48.0, clip_max_w);
        let viewport_h = img_h.clamp(48.0, clip_max_h);
        let max_pan_x = ((img_w - viewport_w).max(0.0)) * 0.5;
        let max_pan_y = ((img_h - viewport_h).max(0.0)) * 0.5;
        lb_mut.pan.0 = lb_mut.pan.0.clamp(-max_pan_x, max_pan_x);
        lb_mut.pan.1 = lb_mut.pan.1.clamp(-max_pan_y, max_pan_y);
        let (pan_x, pan_y) = lb_mut.pan;
        let img_left = ((viewport_w - img_w) * 0.5 + pan_x).round();
        let img_top = ((viewport_h - img_h) * 0.5 + pan_y).round();
        let (siblings, index) = sibling_images(scene, &block_id);
        lb_mut.fit = fit;
        lb_mut.neighbors = (
            index.checked_sub(1).and_then(|i| siblings.get(i)).cloned(),
            siblings.get(index + 1).cloned(),
        );
        let (prev, next) = lb_mut.neighbors.clone();
        let scale_label = format!("{}%", (scale * 100.0).round() as i32);
        let icon_ink = palette.icon;
        let hover = palette.hover;
        let button = |id: &'static str,
                      snap: ui::SnapshotId,
                      label: &'static str,
                      glyph: AnyElement,
                      ev: Option<OverlayEvent>,
                      cx: &mut Context<V>| {
            let mut el = div()
                .id(id)
                .flex_none()
                .w(px(target))
                .h(px(target))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .snapshot(snap, Some("overlay.image_lightbox"))
                .snapshot_focused(ev.is_some())
                .snapshot_text(label)
                .child(glyph);
            match ev {
                Some(ev) if interactive => {
                    el = el
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
                }
                Some(_) => {}
                None => el = el.opacity(0.4),
            }
            el.into_any_element()
        };
        let named = |name: &'static str, color| icon(name, ACTION_ICON, color).into_any_element();
        let image_action = |action| {
            Some(OverlayEvent::ImageToolbarAction {
                block_id: block_id.clone(),
                action,
            })
        };
        let divider = || {
            div()
                .flex_none()
                .w(px(0.5))
                .h(px(ACTION_BAR_H))
                .bg(palette.border)
                .into_any_element()
        };
        let mut navigation = vec![
            button(
                "lightbox-prev",
                ui::snap_id!("overlay.image_lightbox.prev"),
                "Previous",
                named("ArrowLeftSmallIcon", icon_ink),
                prev.map(OverlayEvent::OpenImageLightbox),
                cx,
            ),
            div()
                .flex_none()
                .min_w(px(34.0))
                .h(px(target))
                .px(px(2.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.0))
                .text_color(icon_ink)
                .snapshot(
                    "overlay.image_lightbox.cursor",
                    Some("overlay.image_lightbox"),
                )
                .child(format!("{}/{}", index + 1, siblings.len()))
                .into_any_element(),
            button(
                "lightbox-next",
                ui::snap_id!("overlay.image_lightbox.next"),
                "Next",
                named("ArrowRightSmallIcon", icon_ink),
                next.map(OverlayEvent::OpenImageLightbox),
                cx,
            ),
        ];
        let mut actions = Vec::new();
        if !separate_navigation {
            actions.append(&mut navigation);
            actions.push(divider());
        }
        actions.extend([
            button(
                "lightbox-fit",
                ui::snap_id!("overlay.image_lightbox.fit"),
                "Fit to screen",
                named(ui_tokens::icons::VIEW_BAR.name, icon_ink),
                image
                    .is_some()
                    .then_some(OverlayEvent::ImageLightboxZoom(0.0)),
                cx,
            ),
            button(
                "lightbox-zoom-out",
                ui::snap_id!("overlay.image_lightbox.zoom_out"),
                "Zoom out",
                named("MinusIcon", icon_ink),
                image
                    .is_some()
                    .then_some(OverlayEvent::ImageLightboxZoom(-0.25)),
                cx,
            ),
        ]);
        let mut reset = div()
            .id("lightbox-zoom-reset")
            .flex_none()
            .min_w(px(50.0))
            .h(px(target))
            .px(px(2.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.0))
            .text_color(icon_ink)
            .snapshot(
                "overlay.image_lightbox.zoom_reset",
                Some("overlay.image_lightbox"),
            )
            .snapshot_text(scale_label.clone())
            .child(scale_label);
        if interactive && image.is_some() {
            reset = reset
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, |_: &ClickEvent| {
                    OverlayEvent::ImageLightboxActualSize
                }));
        }
        actions.push(reset.into_any_element());
        actions.push(button(
            "lightbox-zoom-in",
            ui::snap_id!("overlay.image_lightbox.zoom_in"),
            "Zoom in",
            named("PlusIcon", icon_ink),
            image
                .is_some()
                .then_some(OverlayEvent::ImageLightboxZoom(0.25)),
            cx,
        ));
        let first_row = if wrap {
            std::mem::take(&mut actions)
        } else {
            actions.push(divider());
            Vec::new()
        };
        if image.is_some() && scene.can_download_blobs {
            actions.push(button(
                "lightbox-download",
                ui::snap_id!("overlay.image_lightbox.download"),
                "Download",
                named(ui_tokens::icons::DOWNLOAD.name, icon_ink),
                image_action(ImageToolbarAction::Download),
                cx,
            ));
        }
        actions.push(button(
            "lightbox-copy",
            ui::snap_id!("overlay.image_lightbox.copy"),
            "Copy to clipboard",
            named("CopyIcon", icon_ink),
            image.and_then(|_| image_action(ImageToolbarAction::Copy)),
            cx,
        ));
        if !scene.page_readonly {
            let danger = palette
                .theme
                .css_var("--affine-error-color")
                .unwrap_or(palette.error);
            actions.push(divider());
            actions.push(button(
                "lightbox-delete",
                ui::snap_id!("overlay.image_lightbox.delete"),
                "Delete",
                named("DeleteIcon", danger),
                image_action(ImageToolbarAction::Delete),
                cx,
            ));
        }
        let row = |actions: Vec<AnyElement>| {
            div()
                .flex()
                .items_center()
                .gap(px(if wrap || win_w < 400.0 { 2.0 } else { 8.0 }))
                .h(px(row_height))
                .children(actions)
        };
        let controls = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.0))
            .px(px(6.0))
            .rounded(px(4.0))
            .bg(palette
                .theme
                .css_var("--affine-white")
                .unwrap_or(palette.panel))
            .border(px(0.5))
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
            .snapshot(
                "overlay.image_lightbox.action_bar",
                Some("overlay.image_lightbox"),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(separate_navigation, |el| el.child(row(navigation)))
            .when(wrap, |el| el.child(row(first_row)))
            .child(row(actions));
        let close_target = if touch { TOUCH_TARGET } else { CLOSE_BTN };
        let inset = if win_w <= 640.0 { 16.0 } else { 46.0 };
        let close_padding = (close_target - CLOSE_BTN) * 0.5;
        let mut close = div()
            .id("lightbox-close")
            .absolute()
            .top(px(inset - close_padding))
            .right(px(inset - close_padding))
            .p(px(close_padding))
            .w(px(close_target))
            .h(px(close_target));
        let mut close_glyph = div()
            .w(px(CLOSE_BTN))
            .h(px(CLOSE_BTN))
            .rounded(px(10.0))
            .bg(palette
                .theme
                .css_var("--affine-v2-centerPeek-buttonBackground")
                .unwrap_or(palette.panel))
            .flex()
            .items_center()
            .justify_center()
            .child(icon(
                ui_tokens::icons::CLOSE.name,
                ACTION_ICON,
                palette
                    .theme
                    .css_var("--affine-v2-centerPeek-icon")
                    .unwrap_or(icon_ink),
            ));
        if interactive {
            close_glyph = close_glyph.hover(move |s| s.bg(hover));
            close = close
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::CloseImageLightbox));
        }
        let close = close
            .snapshot(
                "overlay.image_lightbox.close",
                Some("overlay.image_lightbox"),
            )
            .snapshot_text("Close")
            .child(close_glyph);
        let status = if matches!(slot, Some(ImageSlot::Unavailable)) {
            "Image loading failed."
        } else {
            "Loading image"
        };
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
                    .when_some(image, |el, image| {
                        el.child(img(image.clone()).w(px(img_w)).h(px(img_h)))
                    })
                    .when(image.is_none(), |el| {
                        el.flex()
                            .items_center()
                            .justify_center()
                            .text_color(palette.text_primary)
                            .child(status)
                    }),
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
            .bottom(px(28.0))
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
            .bg(palette
                .theme
                .css_var("--affine-v2-layer-background-modal")
                .unwrap_or(palette.background))
            .opacity(progress)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pb(px(56.0 + extra_bar_height))
            .snapshot("overlay.image_lightbox", Some("root.canvas"))
            .snapshot_focused(interactive)
            .child(image_el)
            .child(bottom_bar)
            .child(close);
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
            OverlayEvent::ImageLightboxActualSize => {
                effects.redraw = self.set_image_lightbox_actual_size();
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
