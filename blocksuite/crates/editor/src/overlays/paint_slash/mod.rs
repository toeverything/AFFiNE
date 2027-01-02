//! Desktop Slash menu painting (`overlay.slash_menu`), including `Other Headings ▸`
//! nested submenu popover (`overlay.slash_menu.submenu`) when unfiltered and flat matching
//! when filtering, capped at 390 px max container height with internal scroll. The scene context and the
//! pointer and key actions live in `actions`.

mod actions;

use actions::slash_context_for_scene;

use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseDownEvent, MouseMoveEvent, ScrollEvent,
    SharedString, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::Key,
    theme::{Palette, TYPOGRAPHY},
};

use super::{keyboard_toolbar::toolbar_icon, *};

impl Overlays {
    pub(super) fn render_slash<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let Some(menu) = self.slash.as_mut() else {
            return out;
        };
        let was_visible = menu.rect.is_some();
        menu.rect = None;
        menu.submenu_rect = None;
        menu.preview_rect = None;
        let progress = menu.presence.progress(now_ms);
        if menu.presence.closing && progress <= 0.0 {
            return out;
        }
        let interactive = !menu.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        let Some(anchor_world) = caret_world_rect(scene.layout, &menu.block_id, menu.utf16_offset)
        else {
            self.slash = None;
            return out;
        };
        if !scene.anchor_visible(&anchor_world) {
            if was_visible {
                self.slash = None;
            }
            return out;
        }
        let anchor = scene.world_to_screen(&anchor_world);
        let viewport = scene.popover_viewport();
        let locale = scene.locale;

        menu.context = slash_context_for_scene(
            scene,
            &menu.block_id,
            menu.context.calendar_now,
            &self.host_slash_actions,
        );
        let caps = self.keyboard_toolbar.capabilities;
        let entries = slash_entries_in_context(
            &menu.query,
            !self.database_readonly,
            caps.can_pick_images,
            caps.can_pick_attachments,
            menu.context.clone(),
        );
        if entries.is_empty() {
            return out;
        }
        menu.selected = menu.selected.min(entries.len().saturating_sub(1));
        if !menu.query.trim().is_empty() {
            menu.submenu_open = false;
        }
        let (rows, content_height) = slash_rows_for_entries(&entries, &menu.query);
        let show_query = !menu.query_in_document;
        let chrome = 2.0 * SLASH_MENU_PADDING + if show_query { SLASH_QUERY_HEIGHT } else { 0.0 };

        // Cap container at SLASH_MENU_MAX_HEIGHT (390 px), shrinking when neither side fits.
        let max_list_h = (SLASH_MENU_MAX_HEIGHT - chrome).max(SLASH_ITEM_HEIGHT);
        let desired = chrome + content_height.min(max_list_h);
        let room = |edge: f32| (edge - POPOVER_GAP - POPOVER_EDGE_MARGIN).floor();
        let room_below = room(viewport.bottom() - anchor.bottom());
        let room_above = room(anchor.y - viewport.y);
        let height = if desired <= room_below || desired <= room_above {
            desired
        } else {
            desired
                .min(room_below.max(room_above))
                .max(chrome + SLASH_ITEM_HEIGHT)
        };
        let width = SLASH_MENU_WIDTH
            .min(viewport.w - 2.0 * POPOVER_EDGE_MARGIN)
            .max(0.0)
            .floor();
        let placed = place_popover(
            anchor,
            (width, height),
            viewport,
            Placement::BelowStart,
            scene.direction,
            POPOVER_GAP,
            POPOVER_EDGE_MARGIN,
        );
        menu.rect = Some(placed.rect);

        let list_width = width - 2.0 * SLASH_MENU_PADDING;
        let list_height = height - chrome;
        let max_scroll = (content_height - list_height).max(0.0);
        if std::mem::take(&mut menu.reveal_selected)
            && let Some((_, y, row_height)) = rows
                .iter()
                .find(|(row, _, _)| *row == SlashRow::Item(menu.selected))
        {
            if menu.selected == 0 {
                menu.scroll = 0.0;
            } else if *y < menu.scroll {
                menu.scroll = *y;
            } else if y + row_height > menu.scroll + list_height {
                menu.scroll = y + row_height - list_height;
            }
        }
        menu.scroll = menu.scroll.clamp(0.0, max_scroll);
        let scroll = menu.scroll;
        let selected = menu.selected;
        let submenu_open = menu.submenu_open && menu.query.trim().is_empty();
        let submenu_selected = menu.submenu_selected;

        let row_width = if max_scroll > 0.0 {
            list_width - SLASH_SCROLL_GUTTER
        } else {
            list_width
        };
        let mut list = div()
            .relative()
            .flex_none()
            .w(px(list_width))
            .h(px(list_height))
            .overflow_hidden();
        let mut submenu_row_screen_y: Option<f32> = None;
        let mut selected_row_screen_y: Option<f32> = None;
        let list_screen_top =
            placed.rect.y + SLASH_MENU_PADDING + if show_query { SLASH_QUERY_HEIGHT } else { 0.0 };

        for (row, y, row_height) in rows {
            let top = y - scroll;
            if top + row_height <= 0.0 || top >= list_height {
                continue;
            }
            let fully_visible = top >= 0.0 && top + row_height <= list_height;
            let base = div()
                .absolute()
                .left(px(0.0))
                .top(px(top))
                .w(px(row_width))
                .h(px(row_height))
                .px(px(8.0))
                .flex()
                .items_center();
            match row {
                SlashRow::Header(group) => {
                    let group_title = slash_group_title(group, locale);
                    let mut header = base
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_secondary);
                    if fully_visible {
                        header = header
                            .snapshot(
                                ui::snap_id!(
                                    "overlay.slash_menu.group.{group_id}",
                                    group_id = group.to_lowercase()
                                ),
                                Some(ui::snap_id!("overlay.slash_menu")),
                            )
                            .snapshot_text(group_title);
                    }
                    list = list.child(header.child(group_title));
                }
                SlashRow::Item(index) => {
                    let entry = &entries[index];
                    let title: SharedString = match entry {
                        SlashEntry::Item(item) => SharedString::new_static(item.title.t(locale)),
                        SlashEntry::Submenu { title, .. } => {
                            SharedString::new_static(title.t(locale))
                        }
                        SlashEntry::SurfaceRef(target) => SharedString::from(target.title.clone()),
                        SlashEntry::Host(action) => SharedString::new_static(action.label),
                    };
                    let is_submenu = matches!(entry, SlashEntry::Submenu { .. });
                    if is_submenu {
                        submenu_row_screen_y = Some(list_screen_top + top);
                    }
                    let active = index == selected;
                    if active {
                        selected_row_screen_y = Some(list_screen_top + top);
                    }
                    let mut element = base
                        .id(("slash-item", index))
                        .rounded(px(SLASH_MENU_RADIUS - SLASH_MENU_PADDING))
                        .gap(px(SLASH_ICON_GAP))
                        .text_size(px(TYPOGRAPHY.font_sm_px))
                        .text_color(palette.text_primary)
                        .when(active, |row| row.bg(palette.hover));
                    if interactive {
                        element = element
                            .cursor_pointer()
                            .on_mouse_move(emit(cx, move |_: &MouseMoveEvent| {
                                OverlayEvent::SlashHover(index)
                            }))
                            .on_click(emit(cx, move |_: &ClickEvent| {
                                OverlayEvent::SlashExecute(index)
                            }));
                    }
                    if fully_visible {
                        element = element
                            .snapshot(
                                ui::snap_id!(
                                    "overlay.slash_menu.item.{registry_id}",
                                    registry_id = entry.id()
                                ),
                                Some(ui::snap_id!("overlay.slash_menu")),
                            )
                            .snapshot_focused(active)
                            .snapshot_text(title.clone());
                    }
                    let description = entry.description(&menu.context);
                    let icon_child = slash_entry_icon(entry, 20.0, palette.icon);
                    let mut row_el = element
                        .child(
                            div()
                                .flex_none()
                                .w(px(SLASH_ICON_BOX))
                                .h(px(SLASH_ICON_BOX))
                                .rounded(px(4.0))
                                .bg(palette.panel)
                                .border_1()
                                .border_color(palette.border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon_child),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .justify_center()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_size(px(TYPOGRAPHY.font_sm_px))
                                        .line_height(px(18.0))
                                        .text_color(palette.text_primary)
                                        .child(title),
                                )
                                .when(!description.is_empty(), |text| {
                                    text.child(
                                        div()
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_size(px(TYPOGRAPHY.font_xs_px))
                                            .line_height(px(15.0))
                                            .text_color(palette.text_secondary)
                                            .child(SharedString::from(description.into_owned())),
                                    )
                                }),
                        );
                    if is_submenu {
                        let glyph = ui_tokens::icons::ARROW_RIGHT_SMALL;
                        row_el = row_el.child(
                            div()
                                .flex_none()
                                .size(px(16.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(fully_visible, |suffix| {
                                    suffix
                                        .snapshot(
                                            ui::snap_id!(
                                                "overlay.slash_menu.item.{}.chevron",
                                                entry.id()
                                            ),
                                            Some(ui::snap_id!("overlay.slash_menu")),
                                        )
                                        .snapshot_text(glyph.name)
                                })
                                .child(icon(glyph.name, 14.0, palette.text_secondary)),
                        );
                    }
                    list = list.child(row_el);
                }
            }
        }

        if max_scroll > 0.0 {
            // Smooth top/bottom edge fades when rows continue beyond the scroll viewport.
            if scroll < max_scroll - 1.0 {
                const FADE_STEPS: usize = 4;
                const FADE_ALPHAS: [f32; FADE_STEPS] = [0.14, 0.38, 0.68, 0.94];
                let fade_h = 20.0_f32.min(list_height * 0.25);
                let step_h = (fade_h / FADE_STEPS as f32).max(1.0);
                for (i, alpha) in FADE_ALPHAS.into_iter().enumerate() {
                    list = list.child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(list_height - fade_h + i as f32 * step_h))
                            .w(px(list_width))
                            .h(px(step_h + 0.5))
                            .bg(palette.panel.opacity(alpha)),
                    );
                }
            }
            if scroll > 1.0 {
                const FADE_STEPS: usize = 4;
                const FADE_ALPHAS: [f32; FADE_STEPS] = [0.94, 0.68, 0.38, 0.14];
                let fade_h = 16.0_f32.min(list_height * 0.2);
                let step_h = (fade_h / FADE_STEPS as f32).max(1.0);
                for (i, alpha) in FADE_ALPHAS.into_iter().enumerate() {
                    list = list.child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(i as f32 * step_h))
                            .w(px(list_width))
                            .h(px(step_h + 0.5))
                            .bg(palette.panel.opacity(alpha)),
                    );
                }
            }
            let thumb_height = (list_height * list_height / content_height)
                .max(24.0)
                .round();
            let thumb_top = ((list_height - thumb_height) * scroll / max_scroll).round();
            list = list.child(
                div()
                    .absolute()
                    .left(px(list_width - 4.0))
                    .top(px(thumb_top))
                    .w(px(3.0))
                    .h(px(thumb_height))
                    .rounded(px(1.5))
                    .bg(palette.text_secondary.opacity(0.48)),
            );
        }

        let submenu_rect = if submenu_open {
            let sub_items = slash_submenu_items(OTHER_HEADINGS_SUBMENU_ID);
            if !sub_items.is_empty() {
                let sub_w = 228.0_f32.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(120.0));
                let sub_h = 2.0 * SLASH_MENU_PADDING + sub_items.len() as f32 * SLASH_ITEM_HEIGHT;
                let right_x = placed.rect.right() + 4.0;
                let left_x = placed.rect.x - 4.0 - sub_w;
                let sub_x = if right_x + sub_w <= viewport.right() - POPOVER_EDGE_MARGIN {
                    right_x
                } else if left_x >= viewport.x + POPOVER_EDGE_MARGIN {
                    left_x
                } else {
                    (viewport.right() - POPOVER_EDGE_MARGIN - sub_w)
                        .max(viewport.x + POPOVER_EDGE_MARGIN)
                }
                .round();
                let anchor_y = submenu_row_screen_y.unwrap_or(placed.rect.y);
                let sub_y = anchor_y
                    .min(viewport.bottom() - POPOVER_EDGE_MARGIN - sub_h)
                    .max(viewport.y + POPOVER_EDGE_MARGIN)
                    .round();
                let sub_rect = FlowRect::new(sub_x, sub_y, sub_w, sub_h);
                menu.submenu_rect = Some(sub_rect);
                Some(sub_rect)
            } else {
                None
            }
        } else {
            None
        };

        let mut root = placed_overlay_panel(
            "slash-menu",
            placed.rect,
            SLASH_MENU_RADIUS,
            SLASH_MENU_PADDING,
            palette,
        )
        .opacity(progress)
        .snapshot(
            ui::snap_id!("overlay.slash_menu"),
            Some(ui::snap_id!("root.canvas")),
        )
        .snapshot_focused(interactive)
        .snapshot_text(menu.query.as_str());
        if interactive {
            let submenu_in_window =
                submenu_rect.map(|rect| OverlayScene::rect_to_window(rect, scene.pane_origin));
            root = root
                .occlude()
                .on_scroll(emit(cx, move |event: &ScrollEvent| {
                    OverlayEvent::SlashScroll(crate::scroll::wheel_delta(event, viewport.h).1)
                }))
                .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    let (mx, my) = (f32::from(ev.position.x), f32::from(ev.position.y));
                    if submenu_in_window.is_some_and(|r| r.contains(mx, my)) {
                        return;
                    }
                    this.dispatch_overlay(OverlayEvent::CloseSlashMenu, window, cx);
                }));
        }
        if show_query {
            let (text, color) = if menu.query.is_empty() {
                (
                    SharedString::new_static(Key::EditorSlashMenuQueryPlaceholder.t(locale)),
                    palette.placeholder,
                )
            } else {
                (
                    SharedString::from(format!("/{}", menu.query)),
                    palette.text_primary,
                )
            };
            root = root.child(
                div()
                    .flex_none()
                    .w(px(list_width))
                    .h(px(SLASH_QUERY_HEIGHT))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .text_color(color)
                    .snapshot(
                        ui::snap_id!("overlay.slash_menu.query"),
                        Some(ui::snap_id!("overlay.slash_menu")),
                    )
                    .snapshot_text(menu.query.as_str())
                    .child(text),
            );
        }
        out.push(root.child(list).into_any_element());

        if let Some(sub_rect) = submenu_rect {
            let sub_items = slash_submenu_items(OTHER_HEADINGS_SUBMENU_ID);
            let sub_inner_w = sub_rect.w - 2.0 * SLASH_MENU_PADDING;
            let mut sub_panel = placed_overlay_panel(
                "slash-submenu",
                sub_rect,
                SLASH_MENU_RADIUS,
                SLASH_MENU_PADDING,
                palette,
            )
            .opacity(progress)
            .snapshot(
                ui::snap_id!("overlay.slash_menu.submenu"),
                Some(ui::snap_id!("overlay.slash_menu")),
            )
            .snapshot_focused(interactive);
            if interactive {
                sub_panel = sub_panel
                    .occlude()
                    .on_mouse_down(ui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
            }
            let sel = submenu_selected.min(sub_items.len().saturating_sub(1));
            for (sub_idx, item) in sub_items.iter().enumerate() {
                let active = sub_idx == sel;
                let mut row = div()
                    .id(("slash-sub-item", sub_idx))
                    .flex_none()
                    .w(px(sub_inner_w))
                    .h(px(SLASH_ITEM_HEIGHT))
                    .px(px(8.0))
                    .rounded(px(SLASH_MENU_RADIUS - SLASH_MENU_PADDING))
                    .flex()
                    .items_center()
                    .gap(px(SLASH_ICON_GAP))
                    .when(active, |el| el.bg(palette.hover))
                    .snapshot(
                        ui::snap_id!("overlay.slash_menu.item.{}", item.id),
                        Some(ui::snap_id!("overlay.slash_menu.submenu")),
                    )
                    .snapshot_focused(active)
                    .snapshot_text(item.title.t(locale));
                if interactive {
                    row = row
                        .cursor_pointer()
                        .on_mouse_down(ui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_move(emit(cx, move |_: &MouseMoveEvent| {
                            OverlayEvent::SlashSubmenuHover(sub_idx)
                        }))
                        .on_click(emit(cx, move |_: &ClickEvent| {
                            OverlayEvent::SlashSubmenuExecute(sub_idx)
                        }));
                }
                sub_panel = sub_panel.child(
                    row.child(
                        div()
                            .flex_none()
                            .w(px(SLASH_ICON_BOX))
                            .h(px(SLASH_ICON_BOX))
                            .rounded(px(4.0))
                            .bg(palette.panel)
                            .border_1()
                            .border_color(palette.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(toolbar_icon(item.icon, 20.0, palette.icon, None)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .justify_center()
                            .overflow_hidden()
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_size(px(TYPOGRAPHY.font_sm_px))
                                    .line_height(px(18.0))
                                    .text_color(palette.text_primary)
                                    .child(item.title.t(locale)),
                            )
                            .when_some(item.description, |text, desc| {
                                text.child(
                                    div()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_size(px(TYPOGRAPHY.font_xs_px))
                                        .line_height(px(15.0))
                                        .text_color(palette.text_secondary)
                                        .child(desc.t(locale)),
                                )
                            }),
                    ),
                );
            }
            out.push(sub_panel.into_any_element());
        } else if interactive
            && !scene.form_factor.is_touch_form_factor()
            && now_ms - menu.hover_since_ms >= SLASH_PREVIEW_DELAY_MS
            && let Some(selected_y) = selected_row_screen_y
            && let Some(entry) = entries.get(selected)
            && let Some((preview_el, preview_rect)) = slash_preview::render_slash_preview_card(
                entry,
                FlowRect::new(placed.rect.x, selected_y, placed.rect.w, SLASH_ITEM_HEIGHT),
                viewport,
                locale,
                palette,
                progress,
            )
        {
            menu.preview_rect = Some(preview_rect);
            out.push(preview_el);
        }
        out
    }
}

fn slash_entry_inline_svg(entry: &SlashEntry) -> Option<crate::theme::IconPaint> {
    match entry {
        SlashEntry::Host(action) if action.icon_svg.is_some_and(|svg| !svg.is_empty()) => {
            Some(action.icon_paint())
        }
        _ => None,
    }
}

fn slash_entry_icon(entry: &SlashEntry, size: f32, ink: ui::Hsla) -> AnyElement {
    if let Some(paint) = slash_entry_inline_svg(entry) {
        return ui::canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                paint.paint(bounds, ink, window, cx);
            },
        )
        .size(px(size))
        .into_any_element();
    }
    toolbar_icon(entry.icon(), size, ink, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_slash_entry_prefers_non_empty_inline_svg_and_falls_back_to_token_icon() {
        let inline_svg = "<svg viewBox=\"0 0 16 16\"><circle cx=\"8\" cy=\"8\" r=\"6\"/></svg>";
        let with_svg = SlashEntry::Host(HostAction {
            id: "contrib.custom",
            label: "Custom",
            icon: "TextIcon",
            icon_svg: Some(inline_svg),
            ..HostAction::default()
        });
        let paint = slash_entry_inline_svg(&with_svg).expect("non-empty icon_svg should be used");
        assert_eq!(paint.svg_str(), inline_svg);

        for (name, icon_svg) in [("empty", Some("")), ("none", None)] {
            let entry = SlashEntry::Host(HostAction {
                id: "contrib.fallback",
                label: "Fallback",
                icon: "TextIcon",
                icon_svg,
                ..HostAction::default()
            });
            assert!(
                slash_entry_inline_svg(&entry).is_none(),
                "{name} icon_svg must fall back to token icon"
            );
            assert_eq!(entry.icon(), "TextIcon", "{name}");
        }

        let builtin = SlashEntry::Item(&SLASH_ITEMS[0]);
        assert!(slash_entry_inline_svg(&builtin).is_none());
    }
}
