//! Desktop Slash menu painting (`overlay.slash_menu`), including `Other Headings ▸`
//! nested submenu popover (`overlay.slash_menu.submenu`) when unfiltered and flat matching
//! when filtering, capped at 390 px max container height with internal scroll.

use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseDownEvent, MouseMoveEvent, ScrollEvent,
    SharedString, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    theme::{Palette, TYPOGRAPHY},
};

use super::{keyboard_toolbar::toolbar_icon, *};

fn slash_context_for_scene(
    scene: &OverlayScene<'_>,
    block_id: &str,
    calendar_now: Option<(i64, i32)>,
    host_actions: &[HostAction],
) -> SlashContext {
    let in_edgeless_canvas = scene.screen_transform.is_some();
    let mut in_edgeless_text = false;
    if let Some(root) = scene.snapshot.root.as_ref() {
        let mut cur = block_id.to_string();
        loop {
            if let Some(node) = scene.snapshot.block(&cur)
                && node.flavour == "affine:edgeless-text"
            {
                in_edgeless_text = true;
                break;
            }
            let Some((parent, _)) = find_parent(root, &cur) else {
                break;
            };
            cur = parent.id.clone();
        }
    }
    SlashContext {
        in_edgeless_text,
        in_edgeless_canvas,
        flatten_submenus: scene.is_touch || scene.form_factor.is_touch_form_factor(),
        surface_refs: slash_surface_refs(scene.snapshot),
        calendar_now,
        host_actions: host_actions.to_vec(),
    }
}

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
        let Some(anchor_world) = menu
            .anchor_world
            .or_else(|| caret_world_rect(scene.layout, &menu.block_id, menu.utf16_offset))
        else {
            return out;
        };
        if !scene.anchor_visible(&anchor_world) {
            return out;
        }
        let anchor = scene.world_to_screen(&anchor_world);
        let viewport = scene.popover_viewport();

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
                    let mut header = base
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_secondary);
                    if fully_visible {
                        header = header
                            .snapshot(
                                format_args!(
                                    "overlay.slash_menu.group.{group_id}",
                                    group_id = group.to_lowercase()
                                ),
                                Some("overlay.slash_menu"),
                            )
                            .snapshot_text(group);
                    }
                    list = list.child(header.child(group));
                }
                SlashRow::Item(index) => {
                    let entry = &entries[index];
                    let is_submenu = matches!(entry, SlashEntry::Submenu { .. });
                    if is_submenu {
                        submenu_row_screen_y = Some(list_screen_top + top);
                    }
                    let active = index == selected;
                    if active {
                        selected_row_screen_y = Some(list_screen_top + top);
                    }
                    let mut element = base
                        .id(SharedString::from(format!("slash-item-{}", entry.id())))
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
                                format_args!(
                                    "overlay.slash_menu.item.{registry_id}",
                                    registry_id = entry.id()
                                ),
                                Some("overlay.slash_menu"),
                            )
                            .snapshot_focused(active)
                            .snapshot_text(SharedString::from(entry.title().to_owned()));
                    }
                    let description = entry.description(&menu.context);
                    let icon_child = toolbar_icon(entry.icon(), 20.0, palette.icon, None);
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
                                        .child(SharedString::from(entry.title().to_owned())),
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
                                            Some("overlay.slash_menu"),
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
                    .bg(palette.text_secondary.opacity(0.35)),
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

        let mut root = place(placed.rect)
            .id("slash-menu")
            .flex()
            .flex_col()
            .p(px(SLASH_MENU_PADDING))
            .rounded(px(SLASH_MENU_RADIUS))
            .bg(palette.panel)
            .shadow(
                palette
                    .theme
                    .shadows("--affine-overlay-panel-shadow")
                    .into(),
            )
            .opacity(progress)
            .snapshot("overlay.slash_menu", Some("root.canvas"))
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
                ("Type to filter".to_string(), palette.placeholder)
            } else {
                (format!("/{}", menu.query), palette.text_primary)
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
                    .snapshot("overlay.slash_menu.query", Some("overlay.slash_menu"))
                    .snapshot_text(menu.query.as_str())
                    .child(text),
            );
        }
        out.push(root.child(list).into_any_element());

        if let Some(sub_rect) = submenu_rect {
            let sub_items = slash_submenu_items(OTHER_HEADINGS_SUBMENU_ID);
            let sub_inner_w = sub_rect.w - 2.0 * SLASH_MENU_PADDING;
            let mut sub_panel = place(sub_rect)
                .id("slash-submenu")
                .flex()
                .flex_col()
                .p(px(SLASH_MENU_PADDING))
                .rounded(px(SLASH_MENU_RADIUS))
                .bg(palette.panel)
                .shadow(
                    palette
                        .theme
                        .shadows("--affine-overlay-panel-shadow")
                        .into(),
                )
                .opacity(progress)
                .snapshot("overlay.slash_menu.submenu", Some("overlay.slash_menu"))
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
                    .id(SharedString::from(format!("slash-sub-item-{}", item.id)))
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
                        format_args!("overlay.slash_menu.item.{}", item.id),
                        Some("overlay.slash_menu.submenu"),
                    )
                    .snapshot_focused(active)
                    .snapshot_text(item.title);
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
                                    .child(item.title),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_size(px(TYPOGRAPHY.font_xs_px))
                                    .line_height(px(15.0))
                                    .text_color(palette.text_secondary)
                                    .child(item.description),
                            ),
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
                palette,
                progress,
            )
        {
            menu.preview_rect = Some(preview_rect);
            out.push(preview_el);
        }
        out
    }

    fn current_slash_entries(&self, query: &str, mut context: SlashContext) -> Vec<SlashEntry> {
        context.host_actions = self.host_slash_actions().to_vec();
        let caps = self.keyboard_toolbar.capabilities;
        slash_entries_in_context(
            query,
            !self.database_readonly,
            caps.can_pick_images,
            caps.can_pick_attachments,
            context,
        )
    }

    pub(super) fn slash_hover(&mut self, index: usize, now_ms: f64, effects: &mut OverlayEffects) {
        let Some((q, ctx)) = self
            .slash_menu()
            .map(|m| (m.query.clone(), m.context.clone()))
        else {
            return;
        };
        let entries = self.current_slash_entries(&q, ctx);
        let Some(menu) = self.open_slash_mut() else {
            return;
        };
        let Some(entry) = entries.get(index) else {
            return;
        };
        let want_sub = matches!(entry, SlashEntry::Submenu { .. }) && menu.query.trim().is_empty();
        if menu.selected != index || menu.submenu_open != want_sub {
            menu.selected = index;
            menu.submenu_open = want_sub;
            menu.hover_since_ms = now_ms;
            if want_sub {
                menu.submenu_selected = 0;
            }
            effects.slash_preview_timer = true;
            effects.redraw = true;
        }
    }

    pub(super) fn slash_submenu_hover(
        &mut self,
        index: usize,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        if let Some(menu) = self.open_slash_mut()
            && menu.submenu_open
            && menu.submenu_selected != index
        {
            menu.submenu_selected = index;
            menu.hover_since_ms = now_ms;
            effects.slash_preview_timer = true;
            effects.redraw = true;
        }
    }

    pub(super) fn execute_slash(
        &mut self,
        index: Option<usize>,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        let Some((q, ctx)) = self
            .slash_menu()
            .map(|m| (m.query.clone(), m.context.clone()))
        else {
            return;
        };
        let entries = self.current_slash_entries(&q, ctx);
        let Some(menu) = self.open_slash_mut() else {
            return;
        };
        let idx = index.unwrap_or(menu.selected);
        let Some(entry) = entries.get(idx) else {
            return;
        };
        match entry.command() {
            Some(command) => {
                effects.edits.push(DocEdit::Slash {
                    block_id: menu.block_id.clone(),
                    command,
                    typed: menu.query_in_document,
                });
                self.close_slash(now_ms);
            }
            None => {
                menu.selected = idx;
                menu.submenu_open = true;
                menu.submenu_selected = 0;
            }
        }
        effects.redraw = true;
    }

    pub(super) fn execute_slash_submenu(
        &mut self,
        index: Option<usize>,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        let Some(menu) = self.slash_menu() else {
            return;
        };
        let sub_items = slash_submenu_items(OTHER_HEADINGS_SUBMENU_ID);
        let Some(item) = sub_items.get(index.unwrap_or(menu.submenu_selected)) else {
            return;
        };
        effects.edits.push(DocEdit::Slash {
            block_id: menu.block_id.clone(),
            command: item.command,
            typed: menu.query_in_document,
        });
        self.close_slash(now_ms);
        effects.redraw = true;
    }

    pub(super) fn slash_key_down(
        &mut self,
        keystroke: &ui::Keystroke,
        secondary: bool,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        let key = keystroke.key.as_str();
        let shift = keystroke.modifiers.shift;
        let ctrl_nav = keystroke.modifiers.control && !keystroke.modifiers.alt;
        let nav_down = key == "down" || (ctrl_nav && key == "n");
        let nav_up = key == "up" || (ctrl_nav && key == "p");
        let Some((q, ctx)) = self
            .slash_menu()
            .map(|m| (m.query.clone(), m.context.clone()))
        else {
            return;
        };
        let entries = self.current_slash_entries(&q, ctx);
        let Some(menu) = self.open_slash_mut() else {
            return;
        };
        if menu.submenu_open && menu.query.trim().is_empty() {
            let sub_count = slash_submenu_items(OTHER_HEADINGS_SUBMENU_ID).len();
            effects.handled = true;
            effects.redraw = true;
            match key {
                _ if (nav_down || nav_up || key == "tab") && sub_count > 0 => {
                    let back = nav_up || (key == "tab" && shift);
                    menu.submenu_selected =
                        (menu.submenu_selected + if back { sub_count - 1 } else { 1 }) % sub_count;
                    menu.hover_since_ms = now_ms;
                    effects.slash_preview_timer = true;
                }
                "left" | "escape" => {
                    menu.submenu_open = false;
                    menu.hover_since_ms = now_ms;
                    effects.slash_preview_timer = true;
                }
                "enter" if sub_count > 0 => self.execute_slash_submenu(None, now_ms, effects),
                _ => {
                    effects.handled = false;
                    effects.redraw = false;
                }
            }
            return;
        }
        let count = entries.len();
        effects.handled = true;
        effects.redraw = true;
        match key {
            _ if (nav_down || nav_up || key == "tab") && count > 0 => {
                let back = nav_up || (key == "tab" && shift);
                menu.selected = (menu.selected + if back { count - 1 } else { 1 }) % count;
                menu.submenu_open = false;
                menu.hover_since_ms = now_ms;
                menu.reveal_selected = true;
                effects.slash_preview_timer = true;
            }
            "right"
                if count > 0
                    && menu.query.trim().is_empty()
                    && matches!(entries.get(menu.selected), Some(SlashEntry::Submenu { .. })) =>
            {
                menu.submenu_open = true;
                menu.submenu_selected = 0;
                menu.hover_since_ms = now_ms;
                effects.slash_preview_timer = true;
            }
            "enter" | "up" | "down" if count == 0 && menu.query_in_document => {
                self.close_slash(now_ms);
                effects.handled = false;
            }
            "tab" => {}
            "enter" if count > 0 => self.execute_slash(None, now_ms, effects),
            "enter" | "escape" => {
                self.close_slash(now_ms);
            }
            _ if menu.query_in_document => {
                effects.handled = false;
                effects.redraw = false;
            }
            "down" | "up" => {}
            "backspace" => {
                if menu.query.pop().is_none() {
                    self.close_slash(now_ms);
                } else {
                    menu.selected = 0;
                    menu.submenu_open = false;
                    menu.hover_since_ms = now_ms;
                    menu.reveal_selected = true;
                    effects.slash_preview_timer = true;
                }
            }
            _ => match super::typed_text(keystroke, secondary) {
                Some(text) => {
                    menu.query.push_str(&text);
                    menu.selected = 0;
                    menu.submenu_open = false;
                    menu.hover_since_ms = now_ms;
                    menu.reveal_selected = true;
                    effects.slash_preview_timer = true;
                }
                None => {
                    effects.handled = false;
                    effects.redraw = false;
                }
            },
        }
    }
}
