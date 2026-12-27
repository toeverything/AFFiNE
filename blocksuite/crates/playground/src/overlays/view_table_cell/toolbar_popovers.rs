//! Table axis action menu and `Background color` submenu (`table-cell.ts` 1:1).

use std::{cell::Cell, rc::Rc};

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::read::BlockContent;
use ui::{AnyElement, MouseButton, div, prelude::*, px};

#[cfg(test)]
use super::toolbar_popovers_bg::SWATCHES;
use super::toolbar_popovers_bg::{
    axis_menu_item_meta, axis_non_menu_item_meta, menu_named_icon, table_axis_bg_rows,
};

use crate::{
    PlaygroundView,
    block_flow::FlowRect,
    overlays::{
        MENU_ICON_SIZE, MENU_PADDING, MENU_ROW_HEIGHT, TOOLBAR_CHROME_BORDER,
        TOOLBAR_CHROME_RADIUS, TableAxisMenu, chrome_menu_surface, menu_horizontal_separator,
    },
    theme::Palette,
};

const AXIS_MENU_NATURAL_H: f32 = 272.0;
const AXIS_MENU_WIDTH: f32 = 212.0;
const BG_SUBMENU_WIDTH: f32 = 164.0;
const BG_SUBMENU_NATURAL_H: f32 =
    9.0 * MENU_ROW_HEIGHT + 2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER);
const AXIS_MENU_EDGE_MARGIN: f32 = 8.0;
const AXIS_MENU_GAP: f32 = 4.0;
/// The smallest height that still shows one menu row inside the panel padding.
const AXIS_MENU_MIN_SCROLL_H: f32 = MENU_ROW_HEIGHT + 2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER);

impl PlaygroundView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_table_axis_menu(
        &self,
        axis: TableAxisMenu,
        x: f32,
        y: f32,
        viewport_h: f32,
        viewport_w: f32,
        palette: &Palette,
        cx: &mut ui::Context<Self>,
    ) -> AnyElement {
        let is_row = axis == TableAxisMenu::Row;
        let has_bg = self.focused_table_axis_background(is_row).is_some();
        let menu_w = AXIS_MENU_WIDTH;
        let max_height = (viewport_h - 2.0 * AXIS_MENU_EDGE_MARGIN).max(120.0);
        let menu_h = axis_menu_natural_h(has_bg).min(max_height);
        let left = x
            .clamp(
                AXIS_MENU_EDGE_MARGIN,
                (viewport_w - menu_w - AXIS_MENU_EDGE_MARGIN).max(AXIS_MENU_EDGE_MARGIN),
            )
            .round();
        let top = y
            .clamp(
                AXIS_MENU_EDGE_MARGIN,
                (viewport_h - menu_h - AXIS_MENU_EDGE_MARGIN).max(AXIS_MENU_EDGE_MARGIN),
            )
            .round();
        self.build_table_axis_menu_at(
            axis,
            left,
            top,
            AXIS_MENU_EDGE_MARGIN,
            menu_w,
            viewport_w,
            viewport_h,
            None,
            palette,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_table_axis_menu_anchored(
        &self,
        axis: TableAxisMenu,
        anchor: FlowRect,
        top_margin: f32,
        viewport_h: f32,
        viewport_w: f32,
        palette: &Palette,
        cx: &mut ui::Context<Self>,
    ) -> AnyElement {
        let is_row = axis == TableAxisMenu::Row;
        let has_bg = self.focused_table_axis_background(is_row).is_some();
        let menu_w = AXIS_MENU_WIDTH;
        let (left, top, max_height) = place_table_axis_menu_with_height(
            axis,
            anchor,
            menu_w,
            axis_menu_natural_h(has_bg),
            top_margin,
            viewport_w,
            viewport_h,
        );
        let avail_h = if axis == TableAxisMenu::Column && top < anchor.y {
            (anchor.y - AXIS_MENU_GAP - top).max(AXIS_MENU_MIN_SCROLL_H)
        } else {
            (viewport_h - top - AXIS_MENU_EDGE_MARGIN).max(AXIS_MENU_MIN_SCROLL_H)
        };
        self.build_table_axis_menu_at(
            axis,
            left,
            top,
            top_margin,
            menu_w,
            viewport_w,
            viewport_h,
            Some(max_height.min(avail_h)),
            palette,
            cx,
        )
    }

    fn focused_table_axis_background(&self, is_row: bool) -> Option<String> {
        let cell = self.table_cell.as_ref()?;
        let node = self.snapshot.as_ref()?.block(&cell.block_id)?;
        let BlockContent::Table(table) = &node.content else {
            return None;
        };
        if is_row {
            table
                .rows
                .iter()
                .find(|r| r.row_id == cell.row_id)
                .and_then(|r| r.background_color.clone())
        } else {
            table
                .columns
                .iter()
                .find(|c| c.column_id == cell.column_id)
                .and_then(|c| c.background_color.clone())
        }
        .filter(|s| !s.is_empty())
    }

    #[allow(clippy::too_many_arguments)]
    fn build_table_axis_menu_at(
        &self,
        axis: TableAxisMenu,
        left: f32,
        top: f32,
        top_margin: f32,
        menu_w: f32,
        viewport_w: f32,
        viewport_h: f32,
        scroll_height: Option<f32>,
        palette: &Palette,
        cx: &mut ui::Context<Self>,
    ) -> AnyElement {
        let is_row = axis == TableAxisMenu::Row;
        let locale = self.locale;
        let is_rtl = self
            .flow_layout()
            .map_or_else(|| locale.is_rtl(), |layout| layout.direction.is_rtl());
        let docked = scroll_height.is_none();
        let bg_open = self
            .table_cell
            .as_ref()
            .is_some_and(|cell| cell.axis_menu_bg_open);
        let current_bg = self.focused_table_axis_background(is_row);
        let right_left = left + menu_w + AXIS_MENU_GAP;
        let left_left = left - AXIS_MENU_GAP - BG_SUBMENU_WIDTH;
        let fits_right = right_left + BG_SUBMENU_WIDTH <= viewport_w - AXIS_MENU_EDGE_MARGIN;
        let fits_left = left_left >= AXIS_MENU_EDGE_MARGIN;
        let top_min = top_margin.max(AXIS_MENU_EDGE_MARGIN);
        let fits_height = viewport_h - top_min - AXIS_MENU_EDGE_MARGIN >= BG_SUBMENU_NATURAL_H;
        let inline_bg = docked || !(fits_right || fits_left) || !fits_height;
        if inline_bg || !bg_open {
            self.touch_table_axis_scroll.bg_submenu_bounds.set(None);
        }
        let menu = chrome_menu_surface(
            div()
                .id("table-axis-menu")
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(menu_w))
                .p(px(MENU_PADDING))
                .rounded(px(TOOLBAR_CHROME_RADIUS)),
            palette,
        )
        .flex()
        .flex_col()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(
            cx.listener(move |this, event: &ui::MouseDownEvent, win, cx| {
                // Keep the floating background submenu alive across MouseDown -> MouseUp.
                if !docked
                    && this
                        .touch_table_axis_scroll
                        .bg_submenu_bounds
                        .get()
                        .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    return;
                }
                // The docked toolbar handles its own presses.
                if docked
                    && event.button == MouseButton::Left
                    && this
                        .touch_table_axis_scroll
                        .toolbar
                        .get()
                        .contains(&event.position)
                {
                    return;
                }
                if docked
                    && event.button == MouseButton::Left
                    && this.capture_table_axis_touch_click(win, cx)
                {
                    cx.stop_propagation();
                }
                if let Some(cell) = this.table_cell.as_mut()
                    && cell.close_axis_menu()
                {
                    this.touch_table_axis_scroll.bg_submenu_bounds.set(None);
                    cx.notify();
                }
            }),
        )
        .snapshot(
            ui::snap_id!("overlay.table_toolbar.axis_menu"),
            Some(ui::snap_id!("root.canvas")),
        );
        let icon_ink = palette.icon;
        let bg_label = Key::EditorTableAxisMenuBackgroundColor.t(locale);
        let bg_snap = ui::snap_id!("overlay.table_toolbar.axis_menu.bg_color");
        let chevron_turn = if inline_bg && bg_open {
            std::f32::consts::FRAC_PI_2
        } else if is_rtl {
            std::f32::consts::PI
        } else {
            0.0
        };
        let bg_trigger =
            ui_kit::menu::menu_row_box("bg_color", ui_kit::menu::MenuRowKind::Normal, palette)
                .w_full()
                .px(px(8.0))
                .when(bg_open, |el| el.bg(palette.hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if !inline_bg
                        && let Some(cell) = this.table_cell.as_mut()
                        && !cell.axis_menu_bg_open
                    {
                        cell.axis_menu_bg_open = true;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, win, cx| {
                    if docked {
                        this.capture_table_axis_touch_click(win, cx);
                    }
                    if let Some(cell) = this.table_cell.as_mut() {
                        cell.axis_menu_bg_open = if inline_bg {
                            !cell.axis_menu_bg_open
                        } else {
                            true
                        };
                        cx.notify();
                    }
                }))
                .snapshot(
                    bg_snap.clone(),
                    Some(ui::snap_id!("overlay.table_toolbar.axis_menu")),
                )
                .snapshot_text(bg_label)
                .children(axis_menu_item_meta(&bg_snap, false, true))
                .child(menu_named_icon("PaletteIcon", 0.0, icon_ink))
                .child(div().flex_1().child(bg_label))
                .child(menu_named_icon(
                    "ArrowRightSmallIcon",
                    chevron_turn,
                    icon_ink,
                ));
        let mut contents = div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .child(bg_trigger);
        if inline_bg && bg_open {
            let inline_rows = div()
                .flex_none()
                .flex()
                .flex_col()
                .when(is_rtl, |el| el.pr(px(12.0)))
                .when(!is_rtl, |el| el.pl(px(12.0)))
                .children(table_axis_bg_rows(
                    is_row,
                    docked,
                    true,
                    current_bg.as_deref(),
                    palette,
                    locale,
                    cx,
                ));
            contents = contents.child(inline_rows);
        }
        if current_bg.is_some() {
            let clear_style_label = if is_row {
                Key::EditorTableAxisMenuClearRowStyle.t(locale)
            } else {
                Key::EditorTableAxisMenuClearColumnStyle.t(locale)
            };
            let clear_style_snap = ui::snap_id!("overlay.table_toolbar.axis_menu.clear_style");
            contents = contents.child(
                ui_kit::menu::menu_row_box(
                    "clear_style",
                    ui_kit::menu::MenuRowKind::Normal,
                    palette,
                )
                .w_full()
                .px(px(8.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if !inline_bg
                        && let Some(cell) = this.table_cell.as_mut()
                        && cell.axis_menu_bg_open
                    {
                        cell.axis_menu_bg_open = false;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, win, cx| {
                    if docked {
                        this.capture_table_axis_touch_click(win, cx);
                    }
                    let _ = this.table_set_axis_background(is_row, None, win, cx);
                }))
                .snapshot(
                    clear_style_snap.clone(),
                    Some(ui::snap_id!("overlay.table_toolbar.axis_menu")),
                )
                .snapshot_text(clear_style_label)
                .children(axis_menu_item_meta(&clear_style_snap, false, false))
                .child(menu_named_icon("CloseIcon", 0.0, icon_ink))
                .child(clear_style_label),
            );
        }
        contents = contents.child(menu_horizontal_separator(palette));
        // `table-cell.ts` `openRowOptions` / `openColumnOptions`: insert and move, then
        // duplicate, clear, and delete, each group split by a separator. An icon keeps the icon
        // color, and only `Delete` turns red under the pointer (`.delete-item:hover`).
        let pick = |row: &'static str, column: &'static str| if is_row { row } else { column };
        let pick_key = |row: Key, column: Key| if is_row { row } else { column };
        let turn = |row: f32, column: f32| if is_row { row } else { column };
        let actions: [(&str, &str, f32, Key); 7] = [
            (
                "insert_before",
                pick("InsertAboveIcon", "InsertLeftIcon"),
                0.0,
                pick_key(
                    Key::EditorTableAxisMenuInsertAbove,
                    Key::EditorTableAxisMenuInsertLeft,
                ),
            ),
            (
                "insert_after",
                pick("InsertBelowIcon", "InsertRightIcon"),
                0.0,
                pick_key(
                    Key::EditorTableAxisMenuInsertBelow,
                    Key::EditorTableAxisMenuInsertRight,
                ),
            ),
            (
                "move_earlier",
                pick("ArrowUpBigIcon", "ArrowRightBigIcon"),
                turn(0.0, std::f32::consts::PI),
                pick_key(
                    Key::EditorTableAxisMenuMoveUp,
                    Key::EditorTableAxisMenuMoveLeft,
                ),
            ),
            (
                "move_later",
                pick("ArrowDownBigIcon", "ArrowRightBigIcon"),
                0.0,
                pick_key(
                    Key::EditorTableAxisMenuMoveDown,
                    Key::EditorTableAxisMenuMoveRight,
                ),
            ),
            (
                "duplicate",
                "DuplicateIcon",
                0.0,
                Key::EditorCommonDuplicate,
            ),
            (
                "clear",
                "CloseIcon",
                0.0,
                pick_key(
                    Key::EditorTableAxisMenuClearRow,
                    Key::EditorTableAxisMenuClearColumn,
                ),
            ),
            ("delete", "DeleteIcon", 0.0, Key::EditorCommonDelete),
        ];
        let icon_ink = palette.icon;
        for (op, (snap, icon, turn, label)) in actions.into_iter().enumerate() {
            let label = label.t(locale);
            if snap == "duplicate" {
                contents = contents.child(menu_horizontal_separator(palette));
            }
            let destructive = snap == "delete";
            let kind = if destructive {
                ui_kit::menu::MenuRowKind::Danger
            } else {
                ui_kit::menu::MenuRowKind::Normal
            };
            let icon_slot: AnyElement = if destructive {
                kind.icon(crate::theme::icons::DELETE.svg.as_bytes(), palette)
                    .into_any_element()
            } else {
                ui::canvas(
                    |_, _, _| (),
                    move |bounds, _, win, cx| {
                        crate::theme::IconPaint::named(icon)
                            .rotated(turn)
                            .paint(bounds, icon_ink, win, cx);
                    },
                )
                .flex_none()
                .w(px(MENU_ICON_SIZE))
                .h(px(MENU_ICON_SIZE))
                .into_any_element()
            };
            let action_snap = ui::snap_id!("overlay.table_toolbar.axis_menu.{snap}");
            contents = contents.child(
                ui_kit::menu::menu_row_box(snap, kind, palette)
                    .w_full()
                    .px(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if !inline_bg
                            && let Some(cell) = this.table_cell.as_mut()
                            && cell.axis_menu_bg_open
                        {
                            cell.axis_menu_bg_open = false;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, win, cx| {
                        if docked {
                            this.capture_table_axis_touch_click(win, cx);
                        }
                        if let Some(cell) = this.table_cell.as_mut() {
                            cell.close_axis_menu();
                        }
                        this.touch_table_axis_scroll.bg_submenu_bounds.set(None);
                        match (op, is_row) {
                            (0, true) => _ = this.table_insert_row_before(win, cx),
                            (0, false) => _ = this.table_insert_column_before(win, cx),
                            (1, true) => _ = this.table_insert_row_after(win, cx),
                            (1, false) => _ = this.table_insert_column_after(win, cx),
                            (2, _) => _ = this.table_move_axis(is_row, true, win, cx),
                            (3, _) => _ = this.table_move_axis(is_row, false, win, cx),
                            (4, _) => this.duplicate_table_axis(is_row, win, cx),
                            (5, _) => _ = this.table_clear_axis(is_row, win, cx),
                            (6, true) => _ = this.table_delete_focused_row(win, cx),
                            (6, false) => _ = this.table_delete_focused_column(win, cx),
                            _ => {}
                        }
                        cx.notify();
                    }))
                    .snapshot(
                        action_snap.clone(),
                        Some(ui::snap_id!("overlay.table_toolbar.axis_menu")),
                    )
                    .snapshot_text(label)
                    .children(axis_menu_item_meta(&action_snap, false, false))
                    .child(icon_slot)
                    .child(label),
            );
        }
        let Some(max_height) = scroll_height else {
            return menu.child(contents).into_any_element();
        };
        let visible = max_height - 2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER.ceil());
        let offset = self.overlays.table_axis_scroll.clone();
        let max_scroll = Rc::new(Cell::new(0.0));
        let measured = max_scroll.clone();
        let scroll_position = offset.clone();
        let contents = contents.top(px(-offset.get())).child(
            ui::canvas(
                move |bounds, window, _| {
                    let limit = (f32::from(bounds.size.height) - visible).max(0.0);
                    measured.set(limit);
                    if scroll_position.get() > limit {
                        scroll_position.set(limit);
                        window.refresh();
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        let mut clip = div()
            .overflow_hidden()
            .on_scroll(cx.listener(move |_, event, _, cx| {
                let dy = blocksuite_editor::scroll::wheel_delta(event, visible).1;
                let next = (offset.get() - dy).clamp(0.0, max_scroll.get());
                cx.stop_propagation();
                if next != offset.replace(next) {
                    cx.notify();
                }
            }));
        clip.style().max_size.height = Some(px(visible).into());
        let mut menu = menu.child(clip.child(contents));
        if !inline_bg && bg_open {
            let sub_left = if is_rtl {
                if fits_left { left_left } else { right_left }
            } else if fits_right {
                right_left
            } else {
                left_left
            };
            let rel_x = (sub_left - left).round();
            let max_sub_top =
                (viewport_h - BG_SUBMENU_NATURAL_H - AXIS_MENU_EDGE_MARGIN).max(top_min);
            let rel_y = (top.clamp(top_min, max_sub_top) - top).round();
            let sub_snap = ui::snap_id!("overlay.table_toolbar.axis_menu.bg_submenu");
            let sub_bounds = self.touch_table_axis_scroll.bg_submenu_bounds.clone();
            let submenu = chrome_menu_surface(
                div()
                    .id("table-axis-bg-submenu")
                    .absolute()
                    .left(px(rel_x))
                    .top(px(rel_y))
                    .w(px(BG_SUBMENU_WIDTH))
                    .p(px(MENU_PADDING))
                    .rounded(px(TOOLBAR_CHROME_RADIUS)),
                palette,
            )
            .flex()
            .flex_col()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .snapshot(
                sub_snap.clone(),
                Some(ui::snap_id!("overlay.table_toolbar.axis_menu")),
            )
            .children(axis_non_menu_item_meta(&sub_snap))
            .child(
                ui::canvas(
                    move |bounds, _, _| {
                        sub_bounds.set(Some(bounds));
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .children(table_axis_bg_rows(
                is_row,
                docked,
                false,
                current_bg.as_deref(),
                palette,
                locale,
                cx,
            ));
            menu = menu.child(submenu);
        }
        menu.into_any_element()
    }
}

fn axis_menu_natural_h(has_bg: bool) -> f32 {
    AXIS_MENU_NATURAL_H + if has_bg { MENU_ROW_HEIGHT } else { 0.0 }
}

fn place_table_axis_menu_with_height(
    axis: TableAxisMenu,
    anchor: FlowRect,
    menu_w: f32,
    natural_h: f32,
    top_margin: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> (f32, f32, f32) {
    let margin = AXIS_MENU_EDGE_MARGIN;
    let top_min = top_margin.max(margin);
    let gap = AXIS_MENU_GAP;
    let max_vp_h = (viewport_h - top_min - margin).max(120.0);
    let max_left = (viewport_w - menu_w - margin).max(margin);
    match axis {
        TableAxisMenu::Column => {
            let below_y = anchor.bottom() + gap;
            let room_below = ((viewport_h - margin) - below_y).max(0.0);
            let room_above = ((anchor.y - gap) - top_min).max(0.0);
            let left = anchor.x.clamp(margin, max_left).round();
            if natural_h <= room_below {
                return (left, below_y.round(), max_vp_h);
            }
            if natural_h <= room_above {
                return (left, (anchor.y - gap - natural_h).round(), max_vp_h);
            }
            // Neither side holds the whole menu: the roomier side takes it, scrolling inside,
            // so the menu never covers the pill that opened it.
            let side_room = room_above.max(room_below);
            if side_room >= AXIS_MENU_MIN_SCROLL_H {
                let top = if room_above > room_below {
                    top_min.round()
                } else {
                    below_y.round()
                };
                return (left, top, side_room.floor());
            }
            let menu_h = natural_h.min(max_vp_h);
            let top = below_y
                .clamp(top_min, (viewport_h - menu_h - margin).max(top_min))
                .round();
            (left, top, max_vp_h)
        }
        TableAxisMenu::Row => {
            let menu_h = natural_h.min(max_vp_h);
            let right_x = anchor.right() + gap;
            let left =
                if right_x + menu_w <= viewport_w - margin || anchor.x - gap - menu_w < margin {
                    right_x.clamp(margin, max_left)
                } else {
                    anchor.x - gap - menu_w
                };
            let top = anchor
                .y
                .clamp(top_min, (viewport_h - menu_h - margin).max(top_min));
            (left.round(), top.round(), max_vp_h)
        }
    }
}

#[cfg(test)]
fn place_table_axis_menu(
    axis: TableAxisMenu,
    anchor: FlowRect,
    menu_w: f32,
    top_margin: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> (f32, f32, f32) {
    place_table_axis_menu_with_height(
        axis,
        anchor,
        menu_w,
        AXIS_MENU_NATURAL_H,
        top_margin,
        viewport_w,
        viewport_h,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        AXIS_MENU_EDGE_MARGIN, AXIS_MENU_GAP, AXIS_MENU_NATURAL_H, AXIS_MENU_WIDTH, FlowRect,
        SWATCHES, TableAxisMenu, place_table_axis_menu,
    };
    use blocksuite_editor::i18n::Locale;

    #[test]
    fn column_axis_menu_takes_the_roomier_side_without_covering_its_pill() {
        // (viewport height, pill top, expected side): `true` is below the pill.
        let top_margin = 48.0;
        for (viewport_h, pill_y, below) in [
            (240.0, 70.0, true),
            (240.0, 180.0, false),
            (300.0, 140.0, true),
            (300.0, 170.0, false),
        ] {
            let pill = FlowRect::new(40.0, pill_y, 24.0, 12.0);
            let (left, top, max_h) = place_table_axis_menu(
                TableAxisMenu::Column,
                pill,
                AXIS_MENU_WIDTH,
                top_margin,
                320.0,
                viewport_h,
            );
            let bottom = top + max_h;
            assert!(max_h < AXIS_MENU_NATURAL_H, "{viewport_h} {pill_y}");
            assert!(top >= top_margin && bottom <= viewport_h - AXIS_MENU_EDGE_MARGIN);
            assert!(left >= AXIS_MENU_EDGE_MARGIN && left + AXIS_MENU_WIDTH <= 320.0);
            if below {
                assert_eq!(top, (pill.bottom() + AXIS_MENU_GAP).round());
            } else {
                assert!(bottom <= pill.y - AXIS_MENU_GAP);
            }
        }
    }

    #[test]
    fn table_axis_swatches_keep_control_ids_and_color_tokens() {
        assert_eq!(
            SWATCHES.map(|(_, slug, _, _)| slug),
            [
                "default", "blue", "green", "grey", "orange", "purple", "red", "teal", "yellow",
            ]
        );
        for (name, slug, id, key) in SWATCHES {
            let name = name.t(Locale::En);
            assert_eq!(name.to_ascii_lowercase(), slug);
            assert_eq!(id, format!("tbl-bg-{name}"));
            assert_eq!(
                key,
                format!("var(--affine-v2-table-headerBackground-{slug})")
            );
        }
    }
}
