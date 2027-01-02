use blocksuite_playground_doc::read::BlockContent;
use ui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PinchEvent, ScrollDelta, ScrollEvent, div, img, prelude::*, px,
};

use crate::{
    block_flow::{FlowRect, ImageSlot},
    i18n::{Key, editor_image_lightbox_position, editor_image_lightbox_scale},
    theme::{Palette, TYPOGRAPHY},
};

use super::*;

impl Overlays {
    pub(in crate::overlays) fn render_image_lightbox<V: OverlayHost>(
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
        let siblings = sibling_image_window(scene.snapshot.root.as_ref(), &block_id);
        lb_mut.fit = fit;
        if lb_mut.neighbors.0.as_deref() != siblings.prev {
            lb_mut.neighbors.0 = siblings.prev.map(str::to_owned);
        }
        if lb_mut.neighbors.1.as_deref() != siblings.next {
            lb_mut.neighbors.1 = siblings.next.map(str::to_owned);
        }
        let (prev, next) = lb_mut.neighbors.clone();
        let scale_label =
            editor_image_lightbox_scale(scene.locale, &((scale * 100.0).round() as i32));
        let icon_ink = palette.icon;
        let hover = palette.hover;
        let button = |id: &'static str,
                      snap: ui::SnapshotId,
                      tip_snap: ui::SnapshotId,
                      label: &'static str,
                      glyph: AnyElement,
                      ev: Option<OverlayEvent>,
                      cx: &mut Context<V>| {
            let enabled = ev.is_some();
            let show_tooltip = interactive && enabled && image.is_some() && !touch;
            let mut el = div()
                .id((id, usize::from(show_tooltip)))
                .flex_none()
                .w(px(target))
                .h(px(target))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .snapshot(snap, Some(ui::snap_id!("overlay.image_lightbox")))
                .snapshot_focused(enabled)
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
            if show_tooltip {
                el = anchored_tooltip_above(
                    el,
                    label,
                    None,
                    palette,
                    tip_snap,
                    Some(ui::snap_id!("overlay.image_lightbox")),
                );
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
            ui_kit::hairline_v(palette.border)
                .length(px(ACTION_BAR_H))
                .into_any_element()
        };
        let mut navigation = vec![
            button(
                "lightbox-prev",
                ui::snap_id!("overlay.image_lightbox.prev"),
                ui::snap_id!("overlay.image_lightbox.prev.tooltip"),
                Key::EditorCommonPrevious.t(scene.locale),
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
                    ui::snap_id!("overlay.image_lightbox.cursor"),
                    Some(ui::snap_id!("overlay.image_lightbox")),
                )
                .child(editor_image_lightbox_position(
                    scene.locale,
                    &(siblings.index + 1),
                    &siblings.total,
                ))
                .into_any_element(),
            button(
                "lightbox-next",
                ui::snap_id!("overlay.image_lightbox.next"),
                ui::snap_id!("overlay.image_lightbox.next.tooltip"),
                Key::EditorCommonNext.t(scene.locale),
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
                ui::snap_id!("overlay.image_lightbox.fit.tooltip"),
                Key::EditorImageLightboxFit.t(scene.locale),
                named(ui_tokens::icons::VIEW_BAR.name, icon_ink),
                image
                    .is_some()
                    .then_some(OverlayEvent::ImageLightboxZoom(0.0)),
                cx,
            ),
            button(
                "lightbox-zoom-out",
                ui::snap_id!("overlay.image_lightbox.zoom_out"),
                ui::snap_id!("overlay.image_lightbox.zoom_out.tooltip"),
                Key::EditorImageLightboxZoomOut.t(scene.locale),
                named("MinusIcon", icon_ink),
                image
                    .is_some()
                    .then_some(OverlayEvent::ImageLightboxZoom(-0.25)),
                cx,
            ),
        ]);
        let show_reset_tooltip = interactive && image.is_some() && !touch;
        let mut reset = div()
            .id(("lightbox-zoom-reset", usize::from(show_reset_tooltip)))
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
                ui::snap_id!("overlay.image_lightbox.zoom_reset"),
                Some(ui::snap_id!("overlay.image_lightbox")),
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
        if show_reset_tooltip {
            reset = anchored_tooltip_above(
                reset,
                Key::EditorImageLightboxResetScale.t(scene.locale),
                None,
                palette,
                ui::snap_id!("overlay.image_lightbox.zoom_reset.tooltip"),
                Some(ui::snap_id!("overlay.image_lightbox")),
            );
        }
        actions.push(reset.into_any_element());
        actions.push(button(
            "lightbox-zoom-in",
            ui::snap_id!("overlay.image_lightbox.zoom_in"),
            ui::snap_id!("overlay.image_lightbox.zoom_in.tooltip"),
            Key::EditorImageLightboxZoomIn.t(scene.locale),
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
                ui::snap_id!("overlay.image_lightbox.download.tooltip"),
                Key::EditorCommonDownload.t(scene.locale),
                named(ui_tokens::icons::DOWNLOAD.name, icon_ink),
                image_action(ImageToolbarAction::Download),
                cx,
            ));
        }
        actions.push(button(
            "lightbox-copy",
            ui::snap_id!("overlay.image_lightbox.copy"),
            ui::snap_id!("overlay.image_lightbox.copy.tooltip"),
            Key::EditorImageLightboxCopy.t(scene.locale),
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
                ui::snap_id!("overlay.image_lightbox.delete.tooltip"),
                Key::EditorCommonDelete.t(scene.locale),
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
                ui::snap_id!("overlay.image_lightbox.action_bar"),
                Some(ui::snap_id!("overlay.image_lightbox")),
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
                ui::snap_id!("overlay.image_lightbox.close"),
                Some(ui::snap_id!("overlay.image_lightbox")),
            )
            .snapshot_text(Key::EditorCommonClose.t(scene.locale))
            .child(close_glyph);
        let status_key = lightbox_status_key(slot);
        let status = status_key.map(|key| key.t(scene.locale));
        let mut image_el = div()
            .id("image-lightbox-viewport")
            .relative()
            .w(px(viewport_w))
            .h(px(viewport_h))
            .rounded(px(6.0))
            .overflow_hidden()
            .snapshot(
                ui::snap_id!("overlay.image_lightbox.viewport"),
                Some(ui::snap_id!("overlay.image_lightbox")),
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
                        ui::snap_id!("overlay.image_lightbox.image"),
                        Some(ui::snap_id!("overlay.image_lightbox.viewport")),
                    )
                    .when_some(image, |el, image| {
                        el.child(img(image.clone()).w(px(img_w)).h(px(img_h)))
                    })
                    .when_some(status.filter(|_| image.is_none()), |el, status| {
                        el.flex().items_center().justify_center().child(
                            div()
                                .bg(palette.panel)
                                .border_1()
                                .border_color(palette.border)
                                .rounded(px(8.0))
                                .px(px(16.0))
                                .py(px(10.0))
                                .text_color(palette.text_primary)
                                .snapshot(
                                    ui::snap_id!("overlay.image_lightbox.status"),
                                    Some(ui::snap_id!("overlay.image_lightbox.image")),
                                )
                                .snapshot_text(status)
                                .child(status),
                        )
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
            .bg(ui::Hsla::black().opacity(0.88))
            .opacity(progress)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pb(px(56.0 + extra_bar_height))
            .snapshot(
                ui::snap_id!("overlay.image_lightbox"),
                Some(ui::snap_id!("root.canvas")),
            )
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
}

fn lightbox_status_key(slot: Option<&ImageSlot>) -> Option<Key> {
    match slot {
        Some(ImageSlot::Ready(_)) => None,
        Some(ImageSlot::Unavailable) => Some(Key::EditorImageLightboxLoadingFailed),
        Some(ImageSlot::Loading(_)) | None => Some(Key::EditorImageLightboxLoading),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use ui::RenderImage;

    fn dummy_render_image() -> Arc<RenderImage> {
        let mut img_buf = image::RgbaImage::new(2, 2);
        for pixel in img_buf.pixels_mut() {
            *pixel = image::Rgba([0x40, 0x80, 0xc0, 0xff]);
        }
        Arc::new(RenderImage::new(vec![image::Frame::new(img_buf)]))
    }

    #[test]
    fn lightbox_status_key_transitions_ready_loading_unavailable() {
        let ready = ImageSlot::Ready(dummy_render_image());
        assert_eq!(lightbox_status_key(Some(&ready)), None);

        let loading = ImageSlot::Loading(Some((640, 480)));
        assert_eq!(
            lightbox_status_key(Some(&loading)),
            Some(Key::EditorImageLightboxLoading)
        );
        assert_eq!(
            lightbox_status_key(None),
            Some(Key::EditorImageLightboxLoading)
        );

        let unavailable = ImageSlot::Unavailable;
        assert_eq!(
            lightbox_status_key(Some(&unavailable)),
            Some(Key::EditorImageLightboxLoadingFailed)
        );
    }
}
