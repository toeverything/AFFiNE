//! Interactive Page-layer controls for `affine:image` (selection, double-click Lightbox,
//! caption click, corner resize handles), `affine:bookmark` (selection, double-click open),
//! and `affine:callout` (icon picker trigger).

use blocksuite_playground_doc::read::BlockContent;
use ui::{AnyElement, ClickEvent, Context, MouseButton, SharedString, prelude::*, px};

use crate::{
    block_flow::{FlowBlock, FlowRect, PAGE_SURFACE_ID, PageViewport},
    theme::Palette,
};

use super::{
    CONTROL_HIT_SIZE, ImageResizeSide, OverlayEvent, OverlayHost, OverlayScene, Overlays, emit,
    place,
};

impl Overlays {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_image_controls<V: OverlayHost>(
        &self,
        block: &FlowBlock,
        rect: FlowRect,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        palette: &Palette,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        let Some(img_local) = block.body.image_box() else {
            return;
        };
        let img_world = img_local.translated(rect.x, rect.y);
        let selected = scene.selected_image_block == Some(block.block_id.as_str());
        let show_frame = selected && block.body.is_resizable_image();
        let resizable = show_frame && !scene.page_readonly;

        if viewport.intersects(&img_world) {
            let card_rect = FlowRect::new(
                img_world.x.round(),
                img_world.y.round(),
                img_world.w.round().max(CONTROL_HIT_SIZE),
                img_world.h.round().max(CONTROL_HIT_SIZE),
            );
            let select_ev = OverlayEvent::SelectImageBlock(block.block_id.clone());
            let lightbox_ev = OverlayEvent::OpenImageLightbox(block.block_id.clone());
            let can_lightbox = block.body.is_resizable_image();
            let mut card = place(viewport.to_local(&card_rect))
                .id(SharedString::from(format!("image-card-{}", block.block_id)))
                .cursor_pointer()
                .when(show_frame, |el| el.border_2().border_color(palette.brand))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |ev: &ClickEvent| {
                    if ev.click_count() >= 2 && can_lightbox {
                        lightbox_ev.clone()
                    } else {
                        select_ev.clone()
                    }
                }));
            if viewport.fully_visible(&card_rect) {
                card = card
                    .snapshot(
                        ui::snap_id!("{}.image_card", block.snapshot_id()),
                        Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                    )
                    .snapshot_focused(selected);
            }
            elements.push(card.into_any_element());
        }

        if resizable {
            for (suffix, corner_x, corner_y, side, cursor) in [
                (
                    "resize_nw",
                    img_world.x,
                    img_world.y,
                    ImageResizeSide::Left,
                    ui::CursorStyle::ResizeUpLeftDownRight,
                ),
                (
                    "resize_ne",
                    img_world.right(),
                    img_world.y,
                    ImageResizeSide::Right,
                    ui::CursorStyle::ResizeUpRightDownLeft,
                ),
                (
                    "resize_sw",
                    img_world.x,
                    img_world.bottom(),
                    ImageResizeSide::Left,
                    ui::CursorStyle::ResizeUpRightDownLeft,
                ),
                (
                    "resize_se",
                    img_world.right(),
                    img_world.bottom(),
                    ImageResizeSide::Right,
                    ui::CursorStyle::ResizeUpLeftDownRight,
                ),
            ] {
                let h_rect = FlowRect::new(
                    (corner_x - CONTROL_HIT_SIZE * 0.5).round(),
                    (corner_y - CONTROL_HIT_SIZE * 0.5).round(),
                    CONTROL_HIT_SIZE,
                    CONTROL_HIT_SIZE,
                );
                if !viewport.intersects(&h_rect) {
                    continue;
                }
                let bid = block.block_id.clone();
                let knob = ui::div()
                    .flex_none()
                    .w(px(10.0))
                    .h(px(10.0))
                    .rounded(px(5.0))
                    .bg(palette.panel)
                    .border_2()
                    .border_color(palette.brand);
                let mut handle = place(viewport.to_local(&h_rect))
                    .id(SharedString::from(format!("{suffix}-{}", block.block_id)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor(cursor)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view: &mut V, ev: &ui::MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            view.dispatch_overlay(
                                OverlayEvent::ImageResizeStart {
                                    block_id: bid.clone(),
                                    side,
                                    start_x: f32::from(ev.position.x),
                                },
                                w,
                                cx,
                            );
                        }),
                    )
                    .child(knob);
                if viewport.fully_visible(&h_rect) {
                    handle = handle.snapshot(
                        ui::snap_id!("{}.{suffix}", block.snapshot_id()),
                        Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                    );
                }
                elements.push(handle.into_any_element());
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_bookmark_controls<V: OverlayHost>(
        &self,
        block: &FlowBlock,
        rect: FlowRect,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        palette: &Palette,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        let Some(url) = scene
            .snapshot
            .block(&block.block_id)
            .and_then(|n| match &n.content {
                BlockContent::Bookmark { url, .. } => Some(url.clone()),
                _ => None,
            })
        else {
            return;
        };
        let selected = scene.selected_bookmark_block == Some(block.block_id.as_str());
        let select_ev = OverlayEvent::SelectBlock(block.block_id.clone());
        let open_ev = OverlayEvent::OpenBookmarkUrl(url);
        let readonly = scene.page_readonly;
        let ring = super::chrome_primary_border(palette);
        let mut card = place(viewport.to_local(&rect))
            .id(SharedString::from(format!(
                "bookmark-card-{}",
                block.block_id
            )))
            .rounded(px(8.0))
            .cursor_pointer()
            .when(selected, |el| el.border_1().border_color(ring))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit(cx, move |ev: &ClickEvent| {
                if ev.click_count() >= 2 || readonly {
                    open_ev.clone()
                } else {
                    select_ev.clone()
                }
            }));
        if viewport.fully_visible(&rect) {
            card = card
                .snapshot(
                    ui::snap_id!("{}.bookmark_card", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                )
                .snapshot_focused(selected);
        }
        elements.push(card.into_any_element());
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_callout_controls<V: OverlayHost>(
        &self,
        block: &FlowBlock,
        rect: FlowRect,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        _palette: &Palette,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        if scene.page_readonly {
            return;
        }
        let touch = scene.form_factor != crate::block_flow::FormFactor::Desktop;
        let icon_rect = if touch {
            FlowRect::new(rect.x, rect.y, 44.0, 44.0)
        } else {
            FlowRect::new(rect.x + 8.0, rect.y + 8.0, 28.0, 28.0)
        };
        if viewport.intersects(&icon_rect) {
            let icon_ev = OverlayEvent::CalloutAction {
                block_id: block.block_id.clone(),
                action: super::CalloutAction::ToggleIconPicker,
            };
            let mut btn = place(viewport.to_local(&icon_rect))
                .id(SharedString::from(format!(
                    "callout-icon-{}",
                    block.block_id
                )))
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|s| s.opacity(0.7))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| icon_ev.clone()));
            if viewport.fully_visible(&icon_rect) {
                btn = btn.snapshot(
                    ui::snap_id!("{}.callout_icon", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                );
            }
            elements.push(btn.into_any_element());
        }
    }
}
