//! Property field row rendering for the record sheet and desktop `RecordPeek`.

use ui::{ClickEvent, Context, Div, FontWeight, MouseButton, SharedString, div, prelude::*, px};

use crate::{
    PlaygroundView,
    theme::{Palette, TYPOGRAPHY},
};

use super::{PreparedFieldRow, PreparedFieldValue, PreparedRecordSheet, inline_canvas};

impl PlaygroundView {
    pub(super) fn render_record_field_row(
        &self,
        p: &PreparedRecordSheet,
        palette: &Palette,
        idx: usize,
        row: &PreparedFieldRow,
        visible_in_snap: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let value_w = p.value_w;
        let full_height_touch_target = !p.is_desktop_peek
            && !p.readonly
            && row.editable
            && matches!(
                row.value,
                PreparedFieldValue::Checkbox { .. } | PreparedFieldValue::Text { url: Some(_), .. }
            );
        let mut row_el = div()
            .w_full()
            .h(px(row.row_h))
            .px(px(4.0))
            .border_b_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .gap(px(12.0));
        if !full_height_touch_target {
            row_el = row_el.py(px(8.0));
        }
        row_el = row_el.child(
            div()
                .flex_none()
                .w(px(96.0))
                .h(px(row.label_h))
                .overflow_hidden()
                .child(inline_canvas(row.label_layout.clone(), 96.0, row.label_h)),
        );
        let field_editable = !p.readonly
            && !matches!(row.value, PreparedFieldValue::Checkbox { .. })
            && row.editable;
        if field_editable {
            let column = row.col_id.clone();
            row_el = row_el.cursor_pointer().on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &ui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.record_field_press(&column, event.position, window, cx);
                }),
            );
        }
        if self.record_field_input_active(&row.col_id) {
            return row_el.child(
                div()
                    .w(px(value_w))
                    .h(px(row.row_h - 6.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(palette.brand),
            );
        }
        match &row.value {
            PreparedFieldValue::Checkbox { checked } => {
                let icon = crate::theme::IconPaint::named(if *checked {
                    "CheckBoxCheckSolidIcon"
                } else {
                    "CheckBoxUnIcon"
                });
                let color = if *checked {
                    palette.brand
                } else {
                    palette.icon
                };
                let checkbox_h = if !p.is_desktop_peek && !p.readonly {
                    row.row_h
                } else {
                    24.0
                };
                let mut el = div()
                    .id(SharedString::from(format!("db-record-checkbox-{idx}")))
                    .w(px(value_w))
                    .min_w(px(0.0))
                    .h(px(checkbox_h))
                    .flex()
                    .items_center()
                    .child(
                        ui::canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                icon.paint(bounds, color, window, cx);
                            },
                        )
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_none(),
                    );
                if !p.readonly {
                    let bid = p.block_id.clone();
                    let rid = p.row_id.clone();
                    let cid = row.col_id.clone();
                    let next_val = !*checked;
                    el = el
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &ui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.finish_record_sheet_field_edit(Some(window), cx);
                            }),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            let now_ms = this.now_ms(cx) as u64;
                            let commit = this
                                .page_mut()
                                .ok()
                                .and_then(|page| {
                                    page.set_database_cell_bool(&bid, &rid, &cid, next_val, now_ms)
                                        .ok()
                                })
                                .flatten();
                            this.apply_database_commit(commit, Some(window), cx);
                        }));
                }
                if visible_in_snap {
                    el = el.snapshot(
                        ui::snap_id!("overlay.database_record_sheet.checkbox.{idx}"),
                        Some(ui::snap_id!("overlay.database_record_sheet")),
                    );
                }
                row_el = row_el.child(el);
            }
            PreparedFieldValue::Progress {
                ratio,
                is_complete,
                label,
            } => {
                let bar_w = (value_w - 46.0).max(32.0);
                let fill_w = if *ratio > 0.0 {
                    (bar_w * *ratio).max(4.0)
                } else {
                    0.0
                };
                let mut track = div()
                    .w(px(bar_w))
                    .h(px(8.0))
                    .rounded(px(4.0))
                    .bg(palette.background_secondary)
                    .border_1()
                    .border_color(palette.border)
                    .overflow_hidden();
                if fill_w > 0.0 {
                    let fill_color = if *is_complete {
                        self.theme
                            .css_var("--affine-success-color")
                            .unwrap_or(palette.brand)
                    } else {
                        self.theme
                            .css_var("--affine-processing-color")
                            .unwrap_or(palette.brand)
                    };
                    track = track.child(
                        div()
                            .w(px(fill_w))
                            .h(px(8.0))
                            .rounded(px(4.0))
                            .bg(fill_color),
                    );
                }
                let mut el = div()
                    .w(px(value_w))
                    .min_w(px(0.0))
                    .h(px(20.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(track)
                    .child(
                        div()
                            .w(px(38.0))
                            .text_size(px(TYPOGRAPHY.font_xs_px))
                            .line_height(px(16.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .child(label.clone()),
                    );
                if visible_in_snap {
                    el = el
                        .snapshot(
                            ui::snap_id!("overlay.database_record_sheet.progress.{idx}"),
                            Some(ui::snap_id!("overlay.database_record_sheet")),
                        )
                        .snapshot_text(label.clone());
                }
                row_el = row_el.child(el);
            }
            PreparedFieldValue::Pills { rows, height } => {
                let mut col = div()
                    .w(px(value_w))
                    .min_w(px(0.0))
                    .h(px(*height))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(6.0));
                for pill_row in rows {
                    let mut line = div().h(px(22.0)).flex().items_center().gap(px(6.0));
                    for (lbl, pw, bg, ink) in pill_row {
                        line = line.child(
                            div()
                                .w(px(*pw))
                                .h(px(22.0))
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .bg(*bg)
                                .flex()
                                .items_center()
                                .overflow_hidden()
                                .text_size(px(TYPOGRAPHY.font_xs_px))
                                .line_height(px(16.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(*ink)
                                .child(lbl.clone()),
                        );
                    }
                    col = col.child(line);
                }
                row_el = row_el.child(col);
            }
            PreparedFieldValue::Text {
                layout,
                raw,
                url: Some(valid_url),
                height,
            } => {
                let open_url = valid_url.clone();
                let opener_w = if p.is_desktop_peek { 28.0 } else { 44.0 };
                let opener_h = if p.is_desktop_peek {
                    *height
                } else {
                    (*height).max(44.0)
                };
                let container_h = if field_editable { opener_h } else { *height };
                let mut opener = div()
                    .id(SharedString::from(format!("db-record-open-url-{idx}")))
                    .h(px(opener_h))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_editor_url(open_url.clone(), cx);
                        cx.notify();
                    }));
                let mut el = div()
                    .id(SharedString::from(format!("db-record-url-{idx}")))
                    .w(px(value_w))
                    .min_w(px(0.0))
                    .h(px(container_h))
                    .flex()
                    .items_center()
                    .overflow_hidden();
                if field_editable {
                    let edit_w = (value_w - opener_w).max(1.0);
                    el = el.child(div().w(px(edit_w)).overflow_hidden().child(inline_canvas(
                        layout.clone(),
                        edit_w,
                        *height,
                    )));
                    opener = opener.w(px(opener_w)).justify_center().child("↗");
                } else {
                    opener = opener.child(inline_canvas(layout.clone(), value_w, *height));
                }
                el = el.child(opener);
                if visible_in_snap {
                    el = el
                        .snapshot(
                            ui::snap_id!("overlay.database_record_sheet.url.{idx}"),
                            Some(ui::snap_id!("overlay.database_record_sheet")),
                        )
                        .snapshot_text(raw.clone());
                }
                row_el = row_el.child(el);
            }
            PreparedFieldValue::Text {
                layout,
                raw,
                url: None,
                height,
            } => {
                let mut el = div()
                    .w(px(value_w))
                    .min_w(px(0.0))
                    .h(px(*height))
                    .overflow_hidden()
                    .child(inline_canvas(layout.clone(), value_w, *height));
                if visible_in_snap {
                    el = el
                        .snapshot(
                            ui::snap_id!("overlay.database_record_sheet.field.{idx}"),
                            Some(ui::snap_id!("overlay.database_record_sheet")),
                        )
                        .snapshot_text(raw.clone());
                }
                row_el = row_el.child(el);
            }
        }
        row_el
    }
}
