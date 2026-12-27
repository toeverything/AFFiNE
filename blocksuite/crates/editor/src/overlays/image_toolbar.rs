//! Floating selection toolbar and resize handle types for Page-mode `affine:image` blocks,
//! matching BlockSuite `0.27.5` `blocks/image/src/configs/toolbar.ts` and `image-selected-rect.ts`.

use blocksuite_playground_doc::read::{BlockContent, TextAlign as BlockAlign};
use ui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, ScrollEvent, SharedString, div,
    prelude::*, px,
};

use crate::{i18n::Key, theme::Palette};

use super::{
    BlockCopyRow, BlockToolbarSubmenu, ChromeIcon, MENU_ICON_SIZE, MeasuredOverlayRect,
    MenuActionVariant, OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_BORDER,
    POPOVER_EDGE_MARGIN, TOOLBAR_CHROME_BTN, TOOLBAR_CHROME_BTN_RADIUS, TOOLBAR_MENU_MIN_W,
    TOOLBAR_PADDING, TOOLBAR_RADIUS, ToolbarTooltip, TriggerKey, block_copy_rows, chrome_icon,
    chrome_panel_bg, dismiss_submenu_outside, emit_bar_scroll, emit_val, icon, intersect_flow_rect,
    measured_toolbar_dropdown_body, menu_horizontal_separator, mount_measured_dropdown, place,
    text_align_icon, toolbar_menu_icon, toolbar_menu_row,
};

/// Horizontal side of an `affine:image` corner resize handle (`nw`/`sw` = `Left`, `ne`/`se` = `Right`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageResizeSide {
    Left,
    Right,
}

/// Actions offered by `overlay.image_toolbar` on a selected or hovered `affine:image` block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageToolbarAction {
    Download,
    Caption,
    Align(BlockAlign),
    Copy,
    CopyAsMarkdown,
    CopyLinkToBlock,
    Duplicate,
    TurnIntoCardView,
    Delete,
}

impl Overlays {
    /// Synchronize and clamp the horizontal scroll offset of the active touch bottom context bar.
    pub(super) fn sync_touch_bar_scroll(&mut self, key: &str, max_scroll: f32) -> f32 {
        if self.touch_bar_block_id.as_deref() != Some(key) {
            self.touch_bar_block_id = Some(key.to_string());
            self.touch_bar_scroll_x = 0.0;
        }
        self.touch_bar_scroll_x = self.touch_bar_scroll_x.clamp(0.0, max_scroll.max(0.0));
        self.touch_bar_scroll_x
    }

    /// Build a horizontally clipped scroll strip with soft left/right edge fades when scrollable.
    pub(super) fn build_touch_scroll_strip(
        avail_w: f32,
        height: f32,
        gap: f32,
        scroll_x: f32,
        palette: &Palette,
        items: Vec<(f32, Box<dyn FnOnce(bool) -> AnyElement + '_>)>,
    ) -> AnyElement {
        let mut content_w = 0.0_f32;
        for (i, (w, _)) in items.iter().enumerate() {
            if i > 0 {
                content_w += gap;
            }
            content_w += *w;
        }
        let mut strip = div()
            .relative()
            .flex_none()
            .w(px(avail_w))
            .h(px(height))
            .overflow_hidden();
        let mut cursor = 0.0_f32;
        for (item_w, builder) in items {
            let item_x = (cursor - scroll_x).round();
            cursor += item_w + gap;
            if item_x + item_w <= 0.0 || item_x >= avail_w {
                continue;
            }
            let fully_visible = item_x >= -0.5 && item_x + item_w <= avail_w + 0.5;
            let el = builder(fully_visible);
            strip = strip.child(
                div()
                    .absolute()
                    .left(px(item_x))
                    .top(px(0.0))
                    .w(px(item_w))
                    .h(px(height))
                    .child(el),
            );
        }
        if scroll_x > 0.5 {
            for (step_x, alpha) in [(0.0, 0.92), (4.0, 0.65), (8.0, 0.35), (12.0, 0.12)] {
                strip = strip.child(
                    div()
                        .absolute()
                        .left(px(step_x))
                        .top(px(0.0))
                        .w(px(4.0))
                        .h(px(height))
                        .bg(palette.panel.opacity(alpha)),
                );
            }
        }
        if scroll_x + avail_w < content_w - 0.5 {
            for (offset_r, alpha) in [(4.0, 0.92), (8.0, 0.65), (12.0, 0.35), (16.0, 0.12)] {
                strip = strip.child(
                    div()
                        .absolute()
                        .left(px((avail_w - offset_r).max(0.0)))
                        .top(px(0.0))
                        .w(px(4.0))
                        .h(px(height))
                        .bg(palette.panel.opacity(alpha)),
                );
            }
        }
        strip.into_any_element()
    }

    pub(super) fn render_image_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        self.image_toolbar_rect = None;
        let close_if_image = |overlays: &mut Overlays| {
            if matches!(
                overlays.block_submenu,
                Some(BlockToolbarSubmenu::ImageMore(_))
            ) {
                overlays.close_block_submenu();
            }
        };
        if self.image_lightbox().is_some() {
            close_if_image(self);
            return Vec::new();
        }
        let touch = scene.is_touch || scene.form_factor != crate::block_flow::FormFactor::Desktop;
        let Some(block_id_owned) = scene.selected_image_block.map(str::to_string).or_else(|| {
            (!touch)
                .then(|| self.image_hover.active_target().cloned())
                .flatten()
        }) else {
            close_if_image(self);
            return Vec::new();
        };
        let block_id = block_id_owned.as_str();
        if self
            .bookmark_prompt()
            .is_some_and(|p| p.block_id == block_id)
        {
            close_if_image(self);
            return Vec::new();
        }
        let Some(flow_block) = scene.layout.block(block_id) else {
            close_if_image(self);
            return Vec::new();
        };
        let Some(img_local) = flow_block.body.image_box() else {
            close_if_image(self);
            return Vec::new();
        };
        let img_world = img_local.translated(flow_block.x, flow_block.y);
        if !scene.anchor_visible(&img_world) {
            close_if_image(self);
            return Vec::new();
        }
        let Some((current_align, has_blob)) = scene.snapshot.block(block_id).and_then(|n| match &n
            .content
        {
            BlockContent::Image {
                text_align,
                source_id,
                ..
            } => Some((
                text_align.unwrap_or(BlockAlign::Center),
                !source_id.is_empty() && flow_block.body.is_resizable_image(),
            )),
            _ => None,
        }) else {
            close_if_image(self);
            return Vec::new();
        };

        let vp = scene.popover_viewport();
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(200.0);
        let chrome = 2.0 * (TOOLBAR_PADDING + POPOVER_BORDER);
        let hover_bg = palette.hover;
        let danger = palette
            .theme
            .css_var("--affine-error-color")
            .unwrap_or(palette.icon);

        let readonly = scene.page_readonly;
        let can_download = has_blob && scene.can_download_blobs;
        let can_convert = has_blob && !readonly;
        let host_actions = if readonly {
            Vec::new()
        } else {
            self.host_image_toolbar_actions().to_vec()
        };
        if touch {
            close_if_image(self);
            let btn = 44.0_f32;
            let gap = 2.0_f32;
            let sep_slot = 9.0_f32;
            let make_touch_ev_btn = |id_suffix: &'static str,
                                     btn_w: f32,
                                     active: bool,
                                     ev: OverlayEvent,
                                     glyph: AnyElement,
                                     cx: &mut Context<V>|
             -> Box<dyn FnOnce(bool) -> AnyElement> {
                let click_handler = emit_val(cx, ev);
                let brand_bg = palette.brand.opacity(0.14);
                Box::new(move |fully_visible| {
                    let mut el = div()
                        .id(SharedString::from(format!("img-tb-{id_suffix}")))
                        .w(px(btn_w))
                        .h(px(btn))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if active {
                            brand_bg
                        } else {
                            ui::transparent_black()
                        })
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(click_handler)
                        .child(glyph);
                    if fully_visible {
                        el = el
                            .snapshot(
                                ui::snap_id!("overlay.image_toolbar.{id_suffix}"),
                                Some(ui::snap_id!("overlay.image_toolbar")),
                            )
                            .snapshot_focused(active);
                    }
                    el.into_any_element()
                })
            };
            let make_touch_btn = |id_suffix: &'static str,
                                  active: bool,
                                  action: ImageToolbarAction,
                                  glyph: AnyElement,
                                  cx: &mut Context<V>|
             -> Box<dyn FnOnce(bool) -> AnyElement> {
                make_touch_ev_btn(
                    id_suffix,
                    btn,
                    active,
                    OverlayEvent::ImageToolbarAction {
                        block_id: block_id.to_string(),
                        action,
                    },
                    glyph,
                    cx,
                )
            };

            let mut items: Vec<(f32, Box<dyn FnOnce(bool) -> AnyElement>)> = Vec::new();
            if !readonly {
                for (index, action) in host_actions.iter().enumerate() {
                    let btn_w = action.toolbar_button_width(btn, 16.0, 13.0);
                    items.push((
                        btn_w,
                        make_touch_ev_btn(
                            action.id,
                            btn_w,
                            false,
                            OverlayEvent::ImageToolbarHostAction {
                                block_id: block_id.to_string(),
                                index,
                            },
                            action.render_toolbar_content(16.0, 13.0, palette),
                            cx,
                        ),
                    ));
                }
            }
            if can_download {
                items.push((
                    btn,
                    make_touch_btn(
                        "download",
                        false,
                        ImageToolbarAction::Download,
                        chrome_icon(ChromeIcon::Download, 16.0, palette.icon),
                        cx,
                    ),
                ));
            }
            if !readonly {
                items.push((
                    btn,
                    make_touch_btn(
                        "caption",
                        false,
                        ImageToolbarAction::Caption,
                        icon("CaptionIcon", 16.0, palette.icon).into_any_element(),
                        cx,
                    ),
                ));
                for (id_suffix, align) in [
                    ("align_left", BlockAlign::Left),
                    ("align_center", BlockAlign::Center),
                    ("align_right", BlockAlign::Right),
                ] {
                    let active = current_align == align;
                    items.push((
                        btn,
                        make_touch_btn(
                            id_suffix,
                            active,
                            ImageToolbarAction::Align(align),
                            text_align_icon(
                                align,
                                if active { palette.brand } else { palette.icon },
                            )
                            .into_any_element(),
                            cx,
                        ),
                    ));
                }
            }
            items.push((
                btn,
                make_touch_btn(
                    "copy",
                    false,
                    ImageToolbarAction::Copy,
                    icon("CopyIcon", 16.0, palette.icon).into_any_element(),
                    cx,
                ),
            ));
            if !readonly {
                items.push((
                    btn,
                    make_touch_btn(
                        "duplicate",
                        false,
                        ImageToolbarAction::Duplicate,
                        icon("DuplicateIcon", 16.0, palette.icon).into_any_element(),
                        cx,
                    ),
                ));
            }
            if can_convert {
                items.push((
                    btn,
                    make_touch_btn(
                        "card_view",
                        false,
                        ImageToolbarAction::TurnIntoCardView,
                        chrome_icon(ChromeIcon::Bookmark, 16.0, palette.icon),
                        cx,
                    ),
                ));
            }

            let scroll_btn_count = items.len();
            let content_w = items.iter().map(|(w, _)| *w).sum::<f32>()
                + scroll_btn_count.saturating_sub(1) as f32 * gap;
            let pinned_right_w = if readonly {
                0.0
            } else {
                sep_slot + btn + 2.0 * gap
            };
            let width = (content_w + pinned_right_w + chrome).min(max_w).round();
            let height = (btn + chrome).round();
            let avail_w = (width - chrome - pinned_right_w).max(btn);
            let max_scroll = (content_w - avail_w).max(0.0).ceil();
            let scroll_x = self.sync_touch_bar_scroll(&format!("img:{block_id}"), max_scroll);

            let rect = super::helpers::place_touch_docked_toolbar(vp, width, height);
            self.image_toolbar_rect = Some(rect);

            let strip = Self::build_touch_scroll_strip(avail_w, btn, gap, scroll_x, palette, items);
            let del_btn = (!readonly).then(|| {
                make_touch_btn(
                    "delete",
                    false,
                    ImageToolbarAction::Delete,
                    icon("DeleteIcon", 16.0, danger).into_any_element(),
                    cx,
                )(true)
            });

            let root = place(rect)
                .id("image-toolbar")
                .block_mouse_except_scroll()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(|_: &MouseDownEvent, _, _| {})
                .on_scroll(emit_bar_scroll(cx, |event: &ScrollEvent| {
                    OverlayEvent::TouchContextBarScroll(crate::scroll::strip_delta(event))
                }))
                .p(px(TOOLBAR_PADDING))
                .rounded(px(TOOLBAR_RADIUS))
                .bg(palette.panel)
                .border_1()
                .border_color(palette.border)
                .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
                .flex()
                .items_center()
                .gap(px(gap))
                .snapshot(
                    ui::snap_id!("overlay.image_toolbar"),
                    Some(ui::snap_id!("root.canvas")),
                )
                .child(strip)
                .when_some(del_btn, |root, delete| {
                    root.child(
                        div()
                            .flex_none()
                            .w(px(sep_slot))
                            .h(px(btn))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().w(px(1.0)).h(px(16.0)).bg(palette.divider)),
                    )
                    .child(delete)
                });
            return vec![root.into_any_element()];
        }

        // Desktop `placement: 'inner'`: transparent container inside top-right of the image with
        // white `24 × 24` `buttonShadow` card chips (`16px` icons, `gap = 4px`, `radius = 4px`).
        if matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::ImageMore(id)) if id == block_id
        ) {
            self.dismiss_hidden_block_submenu();
        }
        let more_open = matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::ImageMore(id)) if id == block_id
        );
        let chip = TOOLBAR_CHROME_BTN;
        let chip_gap = 4.0_f32;
        let host_widths: Vec<f32> = host_actions
            .iter()
            .map(|action| action.toolbar_button_width(chip, 16.0, 12.0))
            .collect();
        let builtin_count = 1 + usize::from(can_download) + 4 * usize::from(!readonly);
        let chip_count = host_actions.len() + builtin_count;
        let width = host_widths.iter().sum::<f32>()
            + builtin_count as f32 * chip
            + (chip_count - 1) as f32 * chip_gap;
        let height = chip;
        let img_screen = scene.world_to_screen(&img_world);
        let inset = 8.0_f32;
        let x = (img_screen.right() - width - inset)
            .max(img_screen.x + inset)
            .clamp(
                vp.x + POPOVER_EDGE_MARGIN,
                (vp.right() - POPOVER_EDGE_MARGIN - width).max(vp.x + POPOVER_EDGE_MARGIN),
            )
            .round();
        let y = (img_screen.y + inset)
            .clamp(
                vp.y + POPOVER_EDGE_MARGIN,
                (vp.bottom() - POPOVER_EDGE_MARGIN - height).max(vp.y + POPOVER_EDGE_MARGIN),
            )
            .round();
        let bar_rect = crate::block_flow::FlowRect::new(x, y, width, height);
        self.image_toolbar_rect = Some(bar_rect);

        let chip_bg = chrome_panel_bg(palette);
        let chip_shadow = palette.theme.shadows("--affine-button-shadow");
        let make_chip = |id_suffix: &'static str,
                         tooltip: &'static str,
                         cx_pos: f32,
                         chip_w: f32,
                         active: bool,
                         event: OverlayEvent,
                         glyph: AnyElement,
                         cx: &mut Context<V>| {
            let tip = ToolbarTooltip {
                label: tooltip,
                anchor_screen: crate::block_flow::FlowRect::new(cx_pos, y, chip_w, chip),
            };
            div()
                .id(SharedString::from(format!("img-tb-{id_suffix}")))
                .flex_none()
                .w(px(chip_w))
                .h(px(chip))
                .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
                .bg(chip_bg)
                .shadow(chip_shadow.clone().into())
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_move(emit_val(cx, OverlayEvent::SetToolbarTooltip(Some(tip))))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    view.dispatch_overlay(OverlayEvent::SetToolbarTooltip(None), window, cx);
                    view.dispatch_overlay(event.clone(), window, cx);
                }))
                .snapshot(
                    ui::snap_id!("overlay.image_toolbar.{id_suffix}"),
                    Some(ui::snap_id!("overlay.image_toolbar")),
                )
                .snapshot_focused(active)
                .snapshot_text(tooltip)
                .child(glyph)
                .into_any_element()
        };

        let mut row = place(bar_rect)
            .id("image-toolbar")
            .block_mouse_except_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .items_center()
            .gap(px(chip_gap))
            .snapshot(
                ui::snap_id!("overlay.image_toolbar"),
                Some(ui::snap_id!("root.canvas")),
            );
        let mut cursor_x = x;
        for (index, (action, &btn_w)) in host_actions.iter().zip(&host_widths).enumerate() {
            row = row.child(make_chip(
                action.id,
                action.label,
                cursor_x,
                btn_w,
                false,
                OverlayEvent::ImageToolbarHostAction {
                    block_id: block_id_owned.clone(),
                    index,
                },
                action.render_toolbar_content(16.0, 12.0, palette),
                cx,
            ));
            cursor_x += btn_w + chip_gap;
        }
        if can_download {
            row = row.child(make_chip(
                "download",
                Key::EditorCommonDownload.t(scene.locale),
                cursor_x,
                chip,
                false,
                OverlayEvent::ImageToolbarAction {
                    block_id: block_id_owned.clone(),
                    action: ImageToolbarAction::Download,
                },
                chrome_icon(ChromeIcon::Download, 16.0, palette.icon),
                cx,
            ));
            cursor_x += chip + chip_gap;
        }
        if !readonly {
            row = row.child(make_chip(
                "caption",
                Key::EditorCommonCaption.t(scene.locale),
                cursor_x,
                chip,
                false,
                OverlayEvent::ImageToolbarAction {
                    block_id: block_id_owned.clone(),
                    action: ImageToolbarAction::Caption,
                },
                chrome_icon(ChromeIcon::Caption, 16.0, palette.icon),
                cx,
            ));
            cursor_x += chip + chip_gap;
            for (id_suffix, label, align) in [
                (
                    "align_left",
                    Key::EditorImageToolbarAlignLeft,
                    BlockAlign::Left,
                ),
                (
                    "align_center",
                    Key::EditorImageToolbarAlignCenter,
                    BlockAlign::Center,
                ),
                (
                    "align_right",
                    Key::EditorImageToolbarAlignRight,
                    BlockAlign::Right,
                ),
            ] {
                let label = label.t(scene.locale);
                let active = current_align == align;
                row = row.child(make_chip(
                    id_suffix,
                    label,
                    cursor_x,
                    chip,
                    active,
                    OverlayEvent::ImageToolbarAction {
                        block_id: block_id_owned.clone(),
                        action: ImageToolbarAction::Align(align),
                    },
                    text_align_icon(align, if active { palette.brand } else { palette.icon })
                        .into_any_element(),
                    cx,
                ));
                cursor_x += chip + chip_gap;
            }
        }
        let bar_clip = intersect_flow_rect(bar_rect, vp);
        row = row.child(self.trigger_bounds.probe(
            TriggerKey::ToolbarButton("image", "img-tb-more"),
            scene.pane_origin,
            bar_clip,
            make_chip(
                "more",
                Key::EditorCommonMore.t(scene.locale),
                cursor_x,
                chip,
                more_open,
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::ImageMore(
                    block_id_owned.clone(),
                )),
                chrome_icon(
                    ChromeIcon::MoreVertical,
                    16.0,
                    if more_open {
                        palette.brand
                    } else {
                        palette.icon
                    },
                ),
                cx,
            ),
        ));

        let mut out = vec![row.into_any_element()];
        if more_open {
            let Some(trigger) = self
                .trigger_bounds
                .take(&TriggerKey::ToolbarButton("image", "img-tb-more"))
            else {
                self.close_block_submenu();
                return out;
            };
            self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
            let rows = block_copy_rows(scene)
                .into_iter()
                .filter(|row| !readonly || matches!(row, BlockCopyRow::Copy))
                .collect::<Vec<_>>();
            let mut panel = measured_toolbar_dropdown_body(
                "image-more-menu",
                TOOLBAR_MENU_MIN_W,
                vp,
                1.0,
                true,
                ui::snap_id!("overlay.image_toolbar.more_menu"),
                ui::snap_id!("overlay.image_toolbar"),
                palette,
            );
            for row in rows {
                let (suffix, label, icon_name) = row.label(scene.locale);
                let action = match row {
                    BlockCopyRow::Copy => ImageToolbarAction::Copy,
                    BlockCopyRow::CopyAsMarkdown => ImageToolbarAction::CopyAsMarkdown,
                    BlockCopyRow::CopyLinkToBlock => ImageToolbarAction::CopyLinkToBlock,
                    BlockCopyRow::Duplicate => ImageToolbarAction::Duplicate,
                };
                panel = panel.child(toolbar_menu_row(
                    format!("img-more-{suffix}"),
                    ui::snap_id!("overlay.image_toolbar.{suffix}"),
                    ui::snap_id!("overlay.image_toolbar.more_menu"),
                    label,
                    icon(icon_name, MENU_ICON_SIZE, palette.icon).into_any_element(),
                    false,
                    MenuActionVariant::Normal,
                    true,
                    OverlayEvent::ImageToolbarAction {
                        block_id: block_id_owned.clone(),
                        action,
                    },
                    palette,
                    cx,
                ));
            }
            if can_convert {
                panel = panel.child(menu_horizontal_separator(palette));
                panel = panel.child(toolbar_menu_row(
                    "img-more-card-view",
                    ui::snap_id!("overlay.image_toolbar.card_view"),
                    ui::snap_id!("overlay.image_toolbar.more_menu"),
                    Key::EditorImageToolbarTurnIntoCardView.t(scene.locale),
                    chrome_icon(ChromeIcon::Bookmark, MENU_ICON_SIZE, palette.icon),
                    false,
                    MenuActionVariant::Normal,
                    true,
                    OverlayEvent::ImageToolbarAction {
                        block_id: block_id_owned.clone(),
                        action: ImageToolbarAction::TurnIntoCardView,
                    },
                    palette,
                    cx,
                ));
            }
            if !readonly {
                panel = panel.child(menu_horizontal_separator(palette));
                panel = panel.child(toolbar_menu_row(
                    "img-more-delete",
                    ui::snap_id!("overlay.image_toolbar.delete"),
                    ui::snap_id!("overlay.image_toolbar.more_menu"),
                    Key::EditorCommonDelete.t(scene.locale),
                    toolbar_menu_icon(
                        &ui_tokens::icons::DELETE,
                        MenuActionVariant::Destructive,
                        palette,
                    ),
                    false,
                    MenuActionVariant::Destructive,
                    true,
                    OverlayEvent::ImageToolbarAction {
                        block_id: block_id_owned,
                        action: ImageToolbarAction::Delete,
                    },
                    palette,
                    cx,
                ));
            }
            out.push(mount_measured_dropdown(
                dismiss_submenu_outside(panel, bar_rect, cx),
                trigger,
                TOOLBAR_MENU_MIN_W,
                vp,
                scene.direction,
                true,
                std::rc::Rc::clone(&self.block_submenu_measure),
            ));
        }
        out
    }
}
