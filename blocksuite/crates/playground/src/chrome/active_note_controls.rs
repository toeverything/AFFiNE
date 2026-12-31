//! Active Note controls for Code toolbars, Image selection/resize handles,
//! and block-level `+ |` drag handles.

use std::{cell::Cell, rc::Rc};

use blocksuite_editor::{
    block_flow::{FlowBlock, FlowKind, FlowLayout, FlowRect, FormFactor, PAGE_SURFACE_ID},
    i18n::Key,
    overlays::{
        ADD_BLOCK_BUTTON_GAP, ADD_BLOCK_BUTTON_SIZE, CONTROL_HIT_SIZE, DRAG_HANDLE_SIZE,
        DROP_INDICATOR_THICKNESS, ImageResizeSide, OverlayEvent, OverlayScreenTransform,
        ToolbarTooltip, TriggerKey,
    },
    theme::Palette,
};
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};
use ui::{
    AnyElement, ClickEvent, Context, JustifyContent, MouseButton, MouseDownEvent, MouseMoveEvent,
    SharedString, div, point, prelude::*, px,
};

use crate::PlaygroundView;

use super::active_note::{
    fully_visible_in_viewport, icon_el, intersects_viewport, place_rect, to_viewport,
};

const CODE_BUTTON_SIZE: f32 = 28.0;
const CODE_TOOLBAR_GAP: f32 = 4.0;
const CODE_LANG_MIN_WIDTH: f32 = 28.0;

fn active_note_copy_icon(copied: bool) -> &'static str {
    if copied { "DoneIcon" } else { "CopyIcon" }
}

fn active_note_code_toolbar_rect(
    block: FlowRect,
    scale: f32,
    viewport_width: f32,
    viewport_height: f32,
) -> FlowRect {
    let viewport_width = viewport_width.max(0.0);
    let pad_x = (12.0 * scale).clamp(6.0, 20.0);
    let width = (block.w - 2.0 * pad_x).max(120.0).min(viewport_width);
    let x = (block.x + pad_x).clamp(0.0, (viewport_width - width).max(0.0));
    let above = block.y - CODE_BUTTON_SIZE;
    let below = block.bottom() + 2.0;
    let y = if scale >= 1.0 {
        block.y + 4.0
    } else if above >= 0.0 {
        above
    } else if below + CODE_BUTTON_SIZE <= viewport_height {
        below
    } else {
        0.0
    };
    FlowRect::new(x, y, width, CODE_BUTTON_SIZE)
}

fn intersect_rect(a: FlowRect, b: FlowRect) -> Option<FlowRect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.right().min(b.right());
    let y1 = a.bottom().min(b.bottom());
    (x1 > x0 && y1 > y0).then(|| FlowRect::new(x0, y0, x1 - x0, y1 - y0))
}

impl PlaygroundView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_active_note_code_toolbar(
        &self,
        block: &FlowBlock,
        layout: &FlowLayout,
        snapshot: &PageSnapshot,
        transform: OverlayScreenTransform,
        vp_origin: (f32, f32),
        vp_w: f32,
        vp_h: f32,
        hovered: bool,
        readonly: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
        elements: &mut Vec<AnyElement>,
        code_toolbars: &mut Vec<(String, FlowRect)>,
    ) {
        let focused = self.focused_code_block_id(layout) == Some(block.block_id.as_str());
        let picker_open = self
            .overlays
            .code_lang_picker()
            .is_some_and(|p| p.block_id == block.block_id)
            || self
                .overlays
                .code_more_menu()
                .is_some_and(|m| m.block_id == block.block_id);
        let copied = self.overlays.copied_block() == Some(block.block_id.as_str());
        if !hovered && !focused && !picker_open && !copied {
            return;
        }
        let code_lang = snapshot
            .block(&block.block_id)
            .and_then(|n| match &n.content {
                BlockContent::Code { language, .. } => Some(language.as_str()),
                _ => None,
            })
            .unwrap_or("Plain Text");
        let lang_display = if code_lang.trim().is_empty() {
            "Plain Text".to_string()
        } else {
            code_lang.to_string()
        };
        let vp_rect = to_viewport(transform, vp_origin, &block.rect());
        let base_bar_rect = active_note_code_toolbar_rect(vp_rect, transform.scale, vp_w, vp_h);
        if !intersects_viewport(&base_bar_rect, vp_w, vp_h) {
            return;
        }
        let host_count = if readonly {
            0
        } else {
            self.host_actions.actions.code_block_toolbar.len()
        };
        let right_count = if readonly { 1 } else { host_count + 3 };
        let right_actions_w = right_count as f32 * CODE_BUTTON_SIZE
            + right_count.saturating_sub(1) as f32 * CODE_TOOLBAR_GAP;
        let min_bar_w = if readonly {
            right_actions_w
        } else {
            right_actions_w + CODE_TOOLBAR_GAP + CODE_LANG_MIN_WIDTH
        };
        let bar_w = base_bar_rect.w.max(min_bar_w).min(vp_w.max(0.0));
        let bar_x = base_bar_rect.x.clamp(0.0, (vp_w - bar_w).max(0.0));
        let bar_rect = FlowRect::new(bar_x, base_bar_rect.y, bar_w, base_bar_rect.h);
        let bid_lang = block.block_id.clone();
        let bid_copy = block.block_id.clone();
        let bid_cap = block.block_id.clone();
        let bid_more = block.block_id.clone();
        let hover_bg = palette.hover;
        let btn_bg = palette
            .theme
            .css_var("--affine-v2-button-secondary")
            .unwrap_or(palette.panel);
        let more_open = self
            .overlays
            .code_more_menu()
            .is_some_and(|m| m.block_id == block.block_id);
        let desktop_tooltips = self.pointer_kind != crate::PointerKind::Touch
            && self.form_factor == FormFactor::Desktop
            && !self.overlays.toolbar_tooltips_suppressed()
            && self.caption_editor.is_none();
        let pane_origin_pt = self.pane_origin();
        let attach_tooltip =
            |btn: ui::Stateful<ui::Div>, label: &'static str, cx: &mut Context<Self>| {
                let measured = Rc::new(Cell::new(None::<FlowRect>));
                let capture = Rc::clone(&measured);
                btn.relative()
                    .child(
                        ui::canvas(
                            move |bounds, _, _| {
                                capture.set(Some(FlowRect::new(
                                    f32::from(bounds.origin.x) - f32::from(pane_origin_pt.x),
                                    f32::from(bounds.origin.y) - f32::from(pane_origin_pt.y),
                                    f32::from(bounds.size.width),
                                    f32::from(bounds.size.height),
                                )));
                            },
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .on_mouse_move(
                        cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                            if event.pressed_button.is_none() {
                                cx.stop_propagation();
                            }
                            if let Some(anchor_screen) = measured.get() {
                                this.dispatch_overlay(
                                    OverlayEvent::SetToolbarTooltip(Some(ToolbarTooltip {
                                        label,
                                        anchor_screen,
                                    })),
                                    window,
                                    cx,
                                );
                            }
                        }),
                    )
            };

        let mut lang_btn = div()
            .id(SharedString::from(format!("an-code-lang-{bid_lang}")))
            .min_w(px(0.0))
            .overflow_hidden()
            .h(px(CODE_BUTTON_SIZE))
            .px(px(6.0))
            .rounded(px(4.0))
            .bg(btn_bg)
            .flex()
            .items_center()
            .gap(px(2.0))
            .text_size(px(12.0))
            .text_color(palette.text_secondary)
            .child(div().min_w(px(0.0)).truncate().child(lang_display));
        if !readonly {
            lang_btn = lang_btn
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                    this.dispatch_overlay(OverlayEvent::SetToolbarTooltip(None), w, cx);
                    this.dispatch_overlay(
                        OverlayEvent::OpenCodeLangPicker(bid_lang.clone()),
                        w,
                        cx,
                    );
                }))
                .child(icon_el("ArrowDownSmallIcon", 14.0, palette.icon));
        }
        if fully_visible_in_viewport(&bar_rect, vp_w, vp_h) {
            lang_btn = lang_btn.snapshot(
                ui::snap_id!("{}.toolbar.language", block.snapshot_id()),
                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
            );
        }

        let copy_label = if copied {
            Key::EditorCommonCopied
        } else {
            Key::EditorCodeToolbarCopyCode
        }
        .t(self.locale);
        let mut copy_btn = div()
            .id(SharedString::from(format!("an-code-copy-{bid_copy}")))
            .flex_none()
            .w(px(CODE_BUTTON_SIZE))
            .h(px(CODE_BUTTON_SIZE))
            .rounded(px(4.0))
            .bg(btn_bg)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                this.dispatch_overlay(OverlayEvent::SetToolbarTooltip(None), w, cx);
                this.dispatch_overlay(OverlayEvent::CopyCode(bid_copy.clone()), w, cx);
            }))
            .child(icon_el(active_note_copy_icon(copied), 16.0, palette.icon));
        if desktop_tooltips {
            copy_btn = attach_tooltip(copy_btn, copy_label, cx);
        }
        if fully_visible_in_viewport(&bar_rect, vp_w, vp_h) {
            copy_btn = copy_btn
                .snapshot(
                    ui::snap_id!("{}.toolbar.copy", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                )
                .snapshot_text(copy_label);
        }

        let cap_label = Key::EditorCommonCaption.t(self.locale);
        let mut cap_btn = div()
            .id(SharedString::from(format!("an-code-cap-{bid_cap}")))
            .flex_none()
            .w(px(CODE_BUTTON_SIZE))
            .h(px(CODE_BUTTON_SIZE))
            .rounded(px(4.0))
            .bg(btn_bg)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                this.dispatch_overlay(OverlayEvent::SetToolbarTooltip(None), w, cx);
                this.dispatch_overlay(
                    OverlayEvent::EditCaption {
                        block_id: bid_cap.clone(),
                    },
                    w,
                    cx,
                );
            }))
            .child(icon_el("CaptionIcon", 16.0, palette.icon));
        if desktop_tooltips {
            cap_btn = attach_tooltip(cap_btn, cap_label, cx);
        }
        if fully_visible_in_viewport(&bar_rect, vp_w, vp_h) {
            cap_btn = cap_btn
                .snapshot(
                    ui::snap_id!("{}.toolbar.caption_btn", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                )
                .snapshot_text(cap_label);
        }

        let more_label = Key::EditorCommonMore.t(self.locale);
        let mut more_btn = div()
            .id(SharedString::from(format!("an-code-more-{bid_more}")))
            .flex_none()
            .w(px(CODE_BUTTON_SIZE))
            .h(px(CODE_BUTTON_SIZE))
            .rounded(px(4.0))
            .bg(btn_bg)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                this.dispatch_overlay(OverlayEvent::SetToolbarTooltip(None), w, cx);
                this.dispatch_overlay(OverlayEvent::ToggleCodeMoreMenu(bid_more.clone()), w, cx);
            }))
            .child(icon_el("MoreVerticalIcon", 16.0, palette.icon));
        if desktop_tooltips && !more_open {
            more_btn = attach_tooltip(more_btn, more_label, cx);
        }
        if fully_visible_in_viewport(&bar_rect, vp_w, vp_h) {
            more_btn = more_btn
                .snapshot(
                    ui::snap_id!("{}.toolbar.more", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                )
                .snapshot_text(more_label);
        }
        let topbar_h = self.topbar_height();
        let pane_origin = (vp_origin.0, vp_origin.1 - topbar_h);
        let bar_clip_pane = intersect_rect(
            FlowRect::new(bar_rect.x, bar_rect.y + topbar_h, bar_rect.w, bar_rect.h),
            FlowRect::new(0.0, topbar_h, vp_w.max(0.0), vp_h.max(0.0)),
        );
        if desktop_tooltips && let Some(clip) = bar_clip_pane {
            code_toolbars.push((block.block_id.clone(), clip));
        }
        let more_el = if !readonly {
            self.overlays.probe_trigger_bounds(
                TriggerKey::ActiveNoteCodeMore(block.block_id.clone()),
                point(px(pane_origin.0), px(pane_origin.1)),
                bar_clip_pane,
                more_btn.into_any_element(),
            )
        } else {
            more_btn.into_any_element()
        };

        let hover_top = bar_rect.y.min(vp_rect.bottom());
        let hover_gap = bar_rect.y - hover_top;
        let hit_rect = FlowRect::new(bar_rect.x, hover_top, bar_rect.w, bar_rect.h + hover_gap);
        let mut right_actions = div().flex_none().flex().items_center().gap(px(4.0));
        if !readonly {
            for (index, action) in self
                .host_actions
                .actions
                .code_block_toolbar
                .iter()
                .enumerate()
            {
                let bid_host = block.block_id.clone();
                let mut host_btn = div()
                    .id(SharedString::from(format!(
                        "an-code-host-{}-{}",
                        action.id, bid_host
                    )))
                    .flex_none()
                    .w(px(CODE_BUTTON_SIZE))
                    .h(px(CODE_BUTTON_SIZE))
                    .rounded(px(4.0))
                    .bg(btn_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        this.dispatch_overlay(OverlayEvent::SetToolbarTooltip(None), w, cx);
                        this.dispatch_overlay(
                            OverlayEvent::CodeToolbarHostAction {
                                block_id: bid_host.clone(),
                                index,
                            },
                            w,
                            cx,
                        );
                    }))
                    .child(icon_el(action.icon, 16.0, palette.icon));
                if desktop_tooltips {
                    host_btn = attach_tooltip(host_btn, action.label, cx);
                }
                if fully_visible_in_viewport(&bar_rect, vp_w, vp_h) {
                    host_btn = host_btn
                        .snapshot(
                            ui::snap_id!("{}.toolbar.{}", block.snapshot_id(), action.id),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        )
                        .snapshot_text(action.label);
                }
                right_actions = right_actions.child(host_btn);
            }
        }
        right_actions = right_actions
            .child(copy_btn)
            .when(!readonly, |el| el.child(cap_btn).child(more_el));

        let mut bar = place_rect(hit_rect)
            .id(SharedString::from(format!(
                "an-code-toolbar-{}",
                block.block_id
            )))
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button.is_none() {
                    this.dispatch_overlay(OverlayEvent::SetToolbarTooltip(None), window, cx);
                    cx.stop_propagation();
                }
            }))
            .pt(px(hover_gap))
            .flex()
            .items_center()
            .gap(px(CODE_TOOLBAR_GAP))
            .child(lang_btn)
            .child(right_actions);
        bar.style().justify_content = Some(JustifyContent::SpaceBetween);
        if fully_visible_in_viewport(&bar_rect, vp_w, vp_h) {
            bar = bar.snapshot(
                ui::snap_id!("{}.toolbar", block.snapshot_id()),
                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
            );
        }
        elements.push(bar.into_any_element());
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_active_note_image_controls(
        &self,
        block: &FlowBlock,
        transform: OverlayScreenTransform,
        vp_origin: (f32, f32),
        vp_w: f32,
        vp_h: f32,
        selected: bool,
        readonly: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
        elements: &mut Vec<AnyElement>,
    ) {
        let Some(img_local) = block.body.image_box() else {
            return;
        };
        let rect = block.rect();
        let img_vp = to_viewport(transform, vp_origin, &img_local.translated(rect.x, rect.y));
        if !intersects_viewport(&img_vp, vp_w, vp_h) {
            return;
        }
        let show_frame = selected && block.body.is_resizable_image();
        let resizable = show_frame && !readonly;
        let bid = block.block_id.clone();
        let can_lightbox = block.body.is_resizable_image();
        let mut card = place_rect(img_vp)
            .id(SharedString::from(format!("an-img-{bid}")))
            .cursor_pointer()
            .when(show_frame, |el| el.border_2().border_color(palette.brand))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, ev: &ClickEvent, w, cx| {
                let event = if ev.click_count() >= 2 && can_lightbox {
                    OverlayEvent::OpenImageLightbox(bid.clone())
                } else {
                    OverlayEvent::SelectImageBlock(bid.clone())
                };
                this.dispatch_overlay(event, w, cx);
            }));
        if fully_visible_in_viewport(&img_vp, vp_w, vp_h) {
            card = card
                .snapshot(
                    ui::snap_id!("{}.image_card", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                )
                .snapshot_focused(selected);
        }
        elements.push(card.into_any_element());

        if resizable {
            for (suffix, cx_vp, cy_vp, side, cursor) in [
                (
                    "resize_nw",
                    img_vp.x,
                    img_vp.y,
                    ImageResizeSide::Left,
                    ui::CursorStyle::ResizeUpLeftDownRight,
                ),
                (
                    "resize_ne",
                    img_vp.right(),
                    img_vp.y,
                    ImageResizeSide::Right,
                    ui::CursorStyle::ResizeUpRightDownLeft,
                ),
                (
                    "resize_sw",
                    img_vp.x,
                    img_vp.bottom(),
                    ImageResizeSide::Left,
                    ui::CursorStyle::ResizeUpRightDownLeft,
                ),
                (
                    "resize_se",
                    img_vp.right(),
                    img_vp.bottom(),
                    ImageResizeSide::Right,
                    ui::CursorStyle::ResizeUpLeftDownRight,
                ),
            ] {
                let h_rect = FlowRect::new(
                    (cx_vp - CONTROL_HIT_SIZE * 0.5).round(),
                    (cy_vp - CONTROL_HIT_SIZE * 0.5).round(),
                    CONTROL_HIT_SIZE,
                    CONTROL_HIT_SIZE,
                );
                let bid = block.block_id.clone();
                let knob = div()
                    .flex_none()
                    .w(px(10.0))
                    .h(px(10.0))
                    .rounded(px(5.0))
                    .bg(palette.panel)
                    .border_2()
                    .border_color(palette.brand);
                let mut handle = place_rect(h_rect)
                    .id(SharedString::from(format!("an-{suffix}-{bid}")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor(cursor)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            this.dispatch_overlay(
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
                if fully_visible_in_viewport(&h_rect, vp_w, vp_h) {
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
    pub(super) fn push_active_note_drag_handle(
        &self,
        layout: &FlowLayout,
        transform: OverlayScreenTransform,
        vp_origin: (f32, f32),
        vp_w: f32,
        vp_h: f32,
        direction: ui::Direction,
        readonly: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
        elements: &mut Vec<AnyElement>,
    ) {
        if readonly {
            return;
        }
        let dragging = self.overlays.dragged_block().is_some();
        let handle_block = self
            .overlays
            .dragged_block()
            .or_else(|| self.overlays.hovered_block())
            .and_then(|id| layout.block(id));
        if let Some(block) = handle_block
            && block.body.kind != FlowKind::Title
        {
            let center_y = match &block.body.text {
                Some(text) if block.body.kind != FlowKind::Code => {
                    text.y + text.layout.line_height() * 0.5
                }
                _ => (block.body.height * 0.5).min(18.0),
            };
            let anchor_x = match direction {
                ui::Direction::Ltr => {
                    block.x
                        - if block.has_gutter_chevron {
                            CONTROL_HIT_SIZE
                        } else {
                            0.0
                        }
                }
                ui::Direction::Rtl => {
                    block.rect().right()
                        + if block.has_gutter_chevron {
                            CONTROL_HIT_SIZE
                        } else {
                            0.0
                        }
                }
            };
            let anchor_vp = to_viewport(
                transform,
                vp_origin,
                &FlowRect::new(anchor_x, block.y + center_y, 0.0, 0.0),
            );
            let handle_x = match direction {
                ui::Direction::Ltr => (anchor_vp.x - DRAG_HANDLE_SIZE).max(4.0),
                ui::Direction::Rtl => anchor_vp.x.min(vp_w - 4.0 - DRAG_HANDLE_SIZE),
            };
            let handle_rect = FlowRect::new(
                handle_x.round(),
                (anchor_vp.y - DRAG_HANDLE_SIZE * 0.5).round(),
                DRAG_HANDLE_SIZE,
                DRAG_HANDLE_SIZE,
            );
            if intersects_viewport(&handle_rect, vp_w, vp_h) {
                if !dragging {
                    let plus_x = match direction {
                        ui::Direction::Ltr => {
                            handle_rect.x - ADD_BLOCK_BUTTON_GAP - ADD_BLOCK_BUTTON_SIZE
                        }
                        ui::Direction::Rtl => handle_rect.right() + ADD_BLOCK_BUTTON_GAP,
                    };
                    if plus_x >= 4.0 && plus_x + ADD_BLOCK_BUTTON_SIZE <= vp_w - 4.0 {
                        let plus_rect = FlowRect::new(
                            plus_x.round(),
                            (handle_rect.y + (handle_rect.h - ADD_BLOCK_BUTTON_SIZE) * 0.5).round(),
                            ADD_BLOCK_BUTTON_SIZE,
                            ADD_BLOCK_BUTTON_SIZE,
                        );
                        let add_id = block.block_id.clone();
                        let hover_bg = palette.hover;
                        let mut plus = place_rect(plus_rect)
                            .id(SharedString::from(format!("an-add-block-{add_id}")))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                this.dispatch_overlay(
                                    OverlayEvent::AddBlockBelow(add_id.clone()),
                                    w,
                                    cx,
                                );
                            }))
                            .child(icon_el("PlusIcon", 14.0, palette.icon));
                        if fully_visible_in_viewport(&plus_rect, vp_w, vp_h) {
                            plus = plus
                                .snapshot(
                                    ui::snap_id!("overlay.add_block_button"),
                                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                                )
                                .snapshot_text(block.block_id.clone());
                        }
                        elements.push(plus.into_any_element());
                    }
                }
                let bid = block.block_id.clone();
                let grip_w = if dragging { 2.0_f32 } else { 4.0_f32 };
                let grip_color = if dragging {
                    palette.icon
                } else {
                    palette.placeholder
                };
                let mut handle = place_rect(handle_rect)
                    .id("an-drag-handle")
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_grab()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            this.dispatch_overlay(
                                OverlayEvent::DragHandlePress {
                                    block_id: bid.clone(),
                                    anchor: (f32::from(ev.position.x), f32::from(ev.position.y)),
                                },
                                w,
                                cx,
                            );
                        }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(grip_w))
                            .h(px(12.0))
                            .rounded(px(1.0))
                            .bg(grip_color),
                    );
                if fully_visible_in_viewport(&handle_rect, vp_w, vp_h) {
                    handle = handle
                        .snapshot(
                            ui::snap_id!("overlay.drag_handle"),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        )
                        .snapshot_focused(dragging)
                        .snapshot_text(block.block_id.clone());
                }
                elements.push(handle.into_any_element());
            }
        }

        if let Some(slot) = self.overlays.tree_drop_target()
            && dragging
        {
            let line_world = FlowRect::new(
                slot.indicator_world_x,
                slot.indicator_world_y - DROP_INDICATOR_THICKNESS * 0.5,
                slot.indicator_world_width.max(0.0),
                DROP_INDICATOR_THICKNESS,
            );
            let line_vp = to_viewport(transform, vp_origin, &line_world);
            if intersects_viewport(&line_vp, vp_w, vp_h) {
                elements.push(
                    place_rect(line_vp)
                        .bg(palette.brand)
                        .snapshot(
                            ui::snap_id!("overlay.drop_indicator"),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        )
                        .into_any_element(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, room_client::DocState,
    };
    use blocksuite_playground_doc::schema::{BlockSpec, ListType, ParagraphType};
    use ui::{
        AppContext, Application, HeadlessPlatform, Modifiers, PlatformInput, WindowOptions, point,
    };
    use y_octo::{Any, TextAttributes};

    #[test]
    fn code_toolbar_abuts_the_block_at_low_zoom_without_covering_text() {
        for (scale, block, top) in [
            (0.45, FlowRect::new(70.0, 100.0, 144.0, 80.0), 72.0),
            (0.45, FlowRect::new(-40.0, 100.0, 70.0, 80.0), 72.0),
            (0.45, FlowRect::new(70.0, -1.0, 144.0, 38.0), 39.0),
            (0.45, FlowRect::new(70.0, -1.0, 144.0, 400.0), 0.0),
            (1.0, FlowRect::new(70.0, 100.0, 320.0, 80.0), 104.0),
        ] {
            let rect = active_note_code_toolbar_rect(block, scale, 200.0, 300.0);
            assert_eq!(rect.y, top);
            assert_eq!(rect.h, 28.0);
            assert!(rect.x >= 0.0 && rect.right() <= 200.0);
        }
    }

    #[test]
    fn copy_icon_uses_the_page_confirmation_glyph() {
        assert_eq!(active_note_copy_icon(false), "CopyIcon");
        assert_eq!(active_note_copy_icon(true), "DoneIcon");
    }

    #[test]
    fn active_note_code_copy_works_at_the_canvas_top_edge() {
        let mut doc = DocState::new("active-note-zoom", 51).unwrap();
        doc.workspace
            .create_page(HOME_PAGE_ID, "Active Note Test", 1)
            .unwrap();
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Active Note Test".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.structural_edit(100, |page| {
            page.add_block(
                "note-1",
                BlockSpec::Note {
                    xywh: Some("[0,0,640,480]".into()),
                },
                Some("root"),
                None,
                100,
            )?;
            for (id, spec) in [
                (
                    "todo-1",
                    BlockSpec::List {
                        list_type: ListType::Todo,
                        text: "Ship Active Note".into(),
                        checked: false,
                        order: None,
                    },
                ),
                (
                    "code-1",
                    BlockSpec::Code {
                        language: Some("Rust".into()),
                        text: "fn main() {}".into(),
                        caption: String::new(),
                    },
                ),
                (
                    "link-p",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Visit AFFiNE".into(),
                    },
                ),
            ] {
                page.add_block(id, spec, Some("note-1"), None, 100)?;
            }
            let mut attrs = TextAttributes::new();
            attrs.insert("link".into(), Any::String("https://affine.pro".into()));
            page.format_text("link-p", "prop:text", 6, 6, attrs, 100)?;
            Ok(())
        })
        .unwrap();

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::with_options(
                            PlaygroundOptions {
                                theme: PlaygroundTheme::Light,
                                mode: PlaygroundMode::Edgeless,
                                ..Default::default()
                            },
                            cx,
                        );
                        view.set_document(doc, cx);
                        view
                    })
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        platform.run_until_parked();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                let layout = view.edgeless_note_layout("note-1").unwrap();
                let code = layout.block("code-1").unwrap().rect();
                let pan_y = crate::edgeless::NOTE_CARD_PADDING + code.y + code.h * 0.25;
                view.set_edgeless_camera(-80.0, pan_y, 0.45, cx);
                assert!(view.edgeless_begin_inline_edit("note-1", window, cx));
            })
            .unwrap()
        });
        platform.run_until_parked();
        hw.request_frame();

        let (code, canvas_top) = app.update(|cx| {
            win.update(cx, |view, window, _| {
                let (_, layout, transform) = view.active_overlay_target().unwrap();
                let code = transform
                    .unwrap()
                    .rect_to_screen(&layout.block("code-1").unwrap().rect());
                (code, f32::from(view.canvas_rect(window).0.y))
            })
            .unwrap()
        });
        let hover_y = code.y + code.h * 0.5;
        assert!(code.y < canvas_top && hover_y > canvas_top);
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(code.x + 40.0), px(hover_y)),
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        platform.run_until_parked();
        hw.request_frame();
        let copy = app.update(|cx| {
            win.update(cx, |_, window, _| {
                if let Ok(dir) = std::env::var("EDGELESS_EVIDENCE_DIR") {
                    window
                        .render_to_image()
                        .unwrap()
                        .save(std::path::Path::new(&dir).join("top-edge.png"))
                        .unwrap();
                }
                window.frame_snapshot().elements["page.block.code-1.toolbar.copy"].bounds
            })
            .unwrap()
        });
        assert!(copy.y >= code.bottom());
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(
                px(copy.x + copy.width * 0.5),
                px((code.bottom() + copy.y) * 0.5),
            ),
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        platform.run_until_parked();
        hw.request_frame();
        hw.simulate_click(point(
            px(copy.x + copy.width * 0.5),
            px(copy.y + copy.height * 0.5),
        ));
        platform.run_until_parked();
        assert_eq!(
            app.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
                .as_deref(),
            Some("fn main() {}"),
        );
    }
}
