//! Table axis action menu and color swatches.

use std::{cell::Cell, rc::Rc};

use blocksuite_editor::i18n::{Key, Locale};
use ui::{AnyElement, FontWeight, MouseButton, div, prelude::*, px};

use crate::{
    PlaygroundView,
    block_flow::FlowRect,
    overlays::{
        TOOLBAR_CHROME_BORDER, TOOLBAR_CHROME_RADIUS, TOOLBAR_MENU_ICON, TOOLBAR_MENU_PADDING,
        TOOLBAR_MENU_ROW_H, TableAxisMenu, chrome_border_color, chrome_error_bg, chrome_error_fg,
        chrome_panel_bg, menu_horizontal_separator,
    },
    theme::{Palette, TYPOGRAPHY},
};

const AXIS_MENU_NATURAL_H: f32 = 327.0;
const AXIS_MENU_WIDTH: f32 = 212.0;
const AXIS_MENU_EDGE_MARGIN: f32 = 8.0;
const AXIS_MENU_GAP: f32 = 4.0;
/// The smallest height that still shows one menu row inside the panel padding.
const AXIS_MENU_MIN_SCROLL_H: f32 =
    TOOLBAR_MENU_ROW_H + 2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER);

const SWATCHES: [(Key, &str, &str, &str); 9] = [
    (
        Key::EditorTableAxisMenuColorDefault,
        "default",
        "tbl-bg-Default",
        "var(--affine-v2-table-headerBackground-default)",
    ),
    (
        Key::EditorTableAxisMenuColorBlue,
        "blue",
        "tbl-bg-Blue",
        "var(--affine-v2-table-headerBackground-blue)",
    ),
    (
        Key::EditorTableAxisMenuColorGreen,
        "green",
        "tbl-bg-Green",
        "var(--affine-v2-table-headerBackground-green)",
    ),
    (
        Key::EditorTableAxisMenuColorGrey,
        "grey",
        "tbl-bg-Grey",
        "var(--affine-v2-table-headerBackground-grey)",
    ),
    (
        Key::EditorTableAxisMenuColorOrange,
        "orange",
        "tbl-bg-Orange",
        "var(--affine-v2-table-headerBackground-orange)",
    ),
    (
        Key::EditorTableAxisMenuColorPurple,
        "purple",
        "tbl-bg-Purple",
        "var(--affine-v2-table-headerBackground-purple)",
    ),
    (
        Key::EditorTableAxisMenuColorRed,
        "red",
        "tbl-bg-Red",
        "var(--affine-v2-table-headerBackground-red)",
    ),
    (
        Key::EditorTableAxisMenuColorTeal,
        "teal",
        "tbl-bg-Teal",
        "var(--affine-v2-table-headerBackground-teal)",
    ),
    (
        Key::EditorTableAxisMenuColorYellow,
        "yellow",
        "tbl-bg-Yellow",
        "var(--affine-v2-table-headerBackground-yellow)",
    ),
];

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
        let menu_w = AXIS_MENU_WIDTH;
        let max_height = (viewport_h - 2.0 * AXIS_MENU_EDGE_MARGIN).max(120.0);
        let menu_h = AXIS_MENU_NATURAL_H.min(max_height);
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
        self.build_table_axis_menu_at(axis, left, top, menu_w, None, palette, cx)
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
        let menu_w = AXIS_MENU_WIDTH;
        let (left, top, max_height) =
            place_table_axis_menu(axis, anchor, menu_w, top_margin, viewport_w, viewport_h);
        self.build_table_axis_menu_at(axis, left, top, menu_w, Some(max_height), palette, cx)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_table_axis_menu_at(
        &self,
        axis: TableAxisMenu,
        left: f32,
        top: f32,
        menu_w: f32,
        scroll_height: Option<f32>,
        palette: &Palette,
        cx: &mut ui::Context<Self>,
    ) -> AnyElement {
        let is_row = axis == TableAxisMenu::Row;
        let locale = self.locale;
        let docked = scroll_height.is_none();
        let menu = div()
            .id("table-axis-menu")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(menu_w))
            .p(px(TOOLBAR_MENU_PADDING))
            .rounded(px(TOOLBAR_CHROME_RADIUS))
            .bg(chrome_panel_bg(palette))
            .border(px(TOOLBAR_CHROME_BORDER))
            .border_color(chrome_border_color(palette))
            .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
            .flex()
            .flex_col()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(
                cx.listener(move |this, event: &ui::MouseDownEvent, win, cx| {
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
                        && cell.axis_menu.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
            .snapshot(
                ui::snap_id!("overlay.table_toolbar.axis_menu"),
                Some(ui::snap_id!("root.canvas")),
            );
        let mut contents = div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .child(Key::EditorTableAxisMenuBackgroundColor.t(locale)),
            )
            .child(table_axis_swatches(is_row, docked, palette, locale, cx))
            .child(menu_horizontal_separator(palette));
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
        let error_bg = chrome_error_bg(palette);
        let error_fg = chrome_error_fg(palette);
        for (op, (snap, icon, turn, label)) in actions.into_iter().enumerate() {
            let label = label.t(locale);
            if snap == "duplicate" {
                contents = contents.child(menu_horizontal_separator(palette));
            }
            let destructive = snap == "delete";
            let (h_bg, h_fg) = if destructive {
                (error_bg, error_fg)
            } else {
                (palette.hover, palette.text_primary)
            };
            let glyph = move |color: ui::Hsla| {
                ui::canvas(
                    |_, _, _| (),
                    move |bounds, _, win, cx| {
                        crate::theme::IconPaint::named(icon)
                            .rotated(turn)
                            .paint(bounds, color, win, cx);
                    },
                )
                .absolute()
                .inset_0()
            };
            let group = "table-axis-menu-delete";
            let mut icon_slot = div()
                .relative()
                .flex_none()
                .w(px(TOOLBAR_MENU_ICON))
                .h(px(TOOLBAR_MENU_ICON))
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .when(destructive, |el| el.group_hover(group, |s| s.opacity(0.0)))
                        .child(glyph(icon_ink)),
                );
            if destructive {
                icon_slot = icon_slot.child(
                    div()
                        .absolute()
                        .inset_0()
                        .opacity(0.0)
                        .group_hover(group, |s| s.opacity(1.0))
                        .child(glyph(error_fg)),
                );
            }
            contents = contents.child(
                div()
                    .id(snap)
                    .when(destructive, |el| el.group(group))
                    .w_full()
                    .h(px(TOOLBAR_MENU_ROW_H))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(TYPOGRAPHY.font_sm_px))
                    .text_color(palette.text_primary)
                    .hover(move |s| s.bg(h_bg).text_color(h_fg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, win, cx| {
                        if docked {
                            this.capture_table_axis_touch_click(win, cx);
                        }
                        if let Some(cell) = this.table_cell.as_mut() {
                            cell.axis_menu = None;
                        }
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
                        ui::snap_id!("overlay.table_toolbar.axis_menu.{snap}"),
                        Some(ui::snap_id!("overlay.table_toolbar.axis_menu")),
                    )
                    .snapshot_text(label)
                    .gap(px(8.0))
                    .child(icon_slot)
                    .child(label),
            );
        }
        let Some(max_height) = scroll_height else {
            return menu.child(contents).into_any_element();
        };
        let visible = max_height - 2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER.ceil());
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
        menu.child(clip.child(contents)).into_any_element()
    }
}

fn place_table_axis_menu(
    axis: TableAxisMenu,
    anchor: FlowRect,
    menu_w: f32,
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
            if AXIS_MENU_NATURAL_H <= room_below {
                return (left, below_y.round(), max_vp_h);
            }
            if AXIS_MENU_NATURAL_H <= room_above {
                return (
                    left,
                    (anchor.y - gap - AXIS_MENU_NATURAL_H).round(),
                    max_vp_h,
                );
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
            let menu_h = AXIS_MENU_NATURAL_H.min(max_vp_h);
            let top = below_y
                .clamp(top_min, (viewport_h - menu_h - margin).max(top_min))
                .round();
            (left, top, max_vp_h)
        }
        TableAxisMenu::Row => {
            let menu_h = AXIS_MENU_NATURAL_H.min(max_vp_h);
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

fn table_axis_swatches(
    is_row: bool,
    docked: bool,
    palette: &Palette,
    locale: Locale,
    cx: &ui::Context<PlaygroundView>,
) -> ui::Div {
    let swatches = SWATCHES.into_iter().filter_map(|(name, slug, id, key)| {
        let value = (slug != "default").then_some(key);
        let fill = match value {
            Some(key) => palette.theme.css_color(key)?,
            None => palette
                .theme
                .css_var("--affine-v2-layer-background-primary")?,
        };
        Some((name, slug, id, fill, value))
    });
    swatches.fold(
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .px(px(6.0))
            .py(px(4.0)),
        |row, (name, slug, id, fill, value)| {
            row.child(
                div()
                    .id(id)
                    .flex_none()
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(4.0))
                    .bg(fill)
                    .border_1()
                    .border_color(palette.border)
                    .cursor_pointer()
                    .on_mouse_down(ui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, win, cx| {
                        if docked {
                            this.capture_table_axis_touch_click(win, cx);
                        }
                        let _ = this.table_set_axis_background(is_row, value, win, cx);
                    }))
                    .snapshot(
                        ui::snap_id!("overlay.table_toolbar.axis_menu.bg_{slug}"),
                        Some(ui::snap_id!("overlay.table_toolbar.axis_menu")),
                    )
                    .snapshot_text(name.t(locale)),
            )
        },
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
