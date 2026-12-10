//! Mobile bottom table action bar (`overlay.table_toolbar`) for touch viewports.

use std::{cell::Cell, rc::Rc};

use blocksuite_editor::i18n::Key;
use ui::{AnyElement, FontWeight, MouseButton, Window, div, prelude::*, px};

use crate::{
    PlaygroundView,
    overlays::{TOOLBAR_CHROME_BORDER, TOOLBAR_MENU_PADDING, TableAxisMenu},
    theme::Palette,
};

use super::PageViewport;

impl PlaygroundView {
    pub(super) fn build_touch_table_toolbar(
        &self,
        v: PageViewport,
        viewport_width: f32,
        palette: &Palette,
        cx: &mut ui::Context<Self>,
    ) -> AnyElement {
        let hover = palette.hover;
        let locale = self.locale;
        let slot_h = super::KEYBOARD_TOOLBAR_HEIGHT;
        let bar_w = viewport_width.max(1.0).floor();
        let screen_y = (v.height - self.ime_insets.last_bottom - slot_h)
            .max(8.0)
            .floor();
        let btn =
            |id: &'static str,
             snap_suffix: &'static str,
             label: &'static str,
             on_click: fn(&mut Self, &mut Window, &mut ui::Context<Self>) -> bool| {
                div()
                    .id(id)
                    .flex_none()
                    .w(px(52.0))
                    .h(px(44.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, win, cx| {
                        let _ = on_click(this, win, cx);
                    }))
                    .snapshot(
                        format_args!("overlay.table_toolbar.{snap_suffix}"),
                        Some("overlay.table_toolbar"),
                    )
                    .snapshot_text(label)
                    .child(label)
            };
        let axis = self.table_cell.as_ref().and_then(|cell| cell.axis_menu);
        let mut row = div().flex().items_center().justify_center().gap(px(4.0));
        if axis.is_some() {
            for (id, label, kind) in [
                ("row", Key::EditorTableToolbarRow, TableAxisMenu::Row),
                (
                    "column",
                    Key::EditorTableToolbarColumn,
                    TableAxisMenu::Column,
                ),
            ] {
                let label = label.t(locale);
                row = row.child(
                    div()
                        .id(id)
                        .flex_none()
                        .w(px(70.0))
                        .h(px(44.0))
                        .flex()
                        .justify_center()
                        .items_center()
                        .when(axis == Some(kind), |el| el.text_color(palette.brand))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(cell) = this.table_cell.as_mut() {
                                cell.axis_menu = Some(kind);
                                this.overlays.table_axis_scroll.set(0.0);
                                cx.notify();
                            }
                        }))
                        .snapshot(
                            format_args!("overlay.table_toolbar.{id}"),
                            Some("overlay.table_toolbar"),
                        )
                        .snapshot_text(label)
                        .child(label),
                );
            }
        } else {
            row = row
                .child(btn(
                    "tbl-add-row",
                    "add_row",
                    Key::EditorTableToolbarAddRow.t(locale),
                    Self::table_insert_row_after,
                ))
                .child(btn(
                    "tbl-del-row",
                    "del_row",
                    Key::EditorTableToolbarDeleteRow.t(locale),
                    Self::table_delete_focused_row,
                ))
                .child(btn(
                    "tbl-add-col",
                    "add_col",
                    Key::EditorTableToolbarAddColumn.t(locale),
                    Self::table_insert_column_after,
                ))
                .child(btn(
                    "tbl-del-col",
                    "del_col",
                    Key::EditorTableToolbarDeleteColumn.t(locale),
                    Self::table_delete_focused_column,
                ));
        }
        row = row.child(
            div()
                .id("tbl-more")
                .flex_none()
                .w(px(44.0))
                .h(px(44.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, win, cx| {
                    let _ = this.table_cell_edit(win, cx, |cell| cell.input.unmark());
                    if let Some(cell) = this.table_cell.as_mut() {
                        this.overlays.table_axis_scroll.set(0.0);
                        cell.area = None;
                        cell.axis_menu = if cell.axis_menu.is_some() {
                            None
                        } else {
                            Some(TableAxisMenu::Row)
                        };
                    }
                    cx.notify();
                }))
                .snapshot("overlay.table_toolbar.more", Some("overlay.table_toolbar"))
                .snapshot_text(Key::EditorCommonMore.t(locale))
                .child({
                    let ink = palette.text_secondary;
                    ui::canvas(
                        |_, _, _| (),
                        move |bounds, (), window, cx| {
                            crate::theme::IconPaint::from_def(
                                &crate::theme::icons::MORE_HORIZONTAL,
                            )
                            .paint(bounds, ink, window, cx);
                        },
                    )
                    .w(px(16.0))
                    .h(px(16.0))
                }),
        );
        let content_width = if axis.is_some() {
            2.0 * 70.0 + 44.0 + 2.0 * 4.0
        } else {
            4.0 * 52.0 + 44.0 + 4.0 * 4.0
        };
        let bar = div()
            .id("table-toolbar")
            .absolute()
            .left(px(0.0))
            .top(px(screen_y))
            .w(px(bar_w))
            .h(px(slot_h))
            .px(px(8.0))
            .flex()
            .items_center()
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .snapshot("overlay.table_toolbar", Some("root.canvas"))
            .child(self.overlays.scroll_toolbar(
                "table",
                ((bar_w - 18.0).max(1.0), 44.0),
                content_width,
                false,
                row,
                cx,
            ));
        let mut layer = div().absolute().inset_0().child(bar);
        if let Some(axis) = axis {
            let mut menu = self.build_table_axis_menu(
                axis,
                viewport_width,
                screen_y,
                screen_y,
                viewport_width,
                palette,
                cx,
            );
            let available = (screen_y - 16.0).max(0.0);
            let edge = (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER.ceil()).min(available * 0.5);
            let visible = (available - 2.0 * edge).max(0.0);
            let mut frame = div()
                .absolute()
                .right(px(8.0))
                .bottom(px(v.height - screen_y + 8.0))
                .snapshot(
                    "overlay.table_toolbar.axis_menu.viewport",
                    Some("root.canvas"),
                );
            if let Some(panel) = menu.downcast_mut::<ui::Stateful<ui::Div>>() {
                // Keep the frame stationary while its shared menu content scrolls.
                let content = panel.style();
                let shell = frame.style();
                shell.size.width = content.size.width.take();
                shell.padding = std::mem::take(&mut content.padding);
                shell.border_widths = std::mem::take(&mut content.border_widths);
                shell.border_color = content.border_color.take();
                shell.background = content.background.take();
                shell.corner_radii = std::mem::take(&mut content.corner_radii);
                shell.box_shadow = content.box_shadow.take();
                content.position = Some(ui::Position::Relative);
                content.inset.left = None;
                let offset = self.overlays.table_axis_scroll.clone();
                content.inset.top = Some(px(-offset.get()).into());
                content.flex_shrink = Some(0.0);
                let limit = Rc::new(Cell::new(0.0_f32));
                let measured = limit.clone();
                panel.extend([ui::canvas(
                    move |bounds, window, _| {
                        let max = (f32::from(bounds.size.height) - visible).max(0.0);
                        measured.set(max);
                        if offset.get() > max {
                            offset.set(max);
                            window.refresh();
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0()
                .into_any_element()]);
                panel
                    .interactivity()
                    .on_scroll(cx.listener(move |this, event, _, cx| {
                        let dy = blocksuite_editor::scroll::wheel_delta(event, visible).1;
                        let offset = &this.overlays.table_axis_scroll;
                        let cur = offset.get();
                        let next = (cur - dy).clamp(0.0, limit.get());
                        cx.stop_propagation();
                        if next != cur {
                            offset.set(next);
                            cx.notify();
                        }
                    }));
            }
            let mut clip = div().overflow_hidden().child(menu);
            clip.style().max_size.height = Some(px(visible).into());
            layer = layer.child(frame.child(clip));
        }
        layer.into_any_element()
    }
}
