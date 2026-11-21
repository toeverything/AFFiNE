//! Rendering for the iOS 27 `"Record"` bottom detail sheet from a single [`PreparedRecordSheet`].

use blocksuite_editor::i18n::{self, Key};
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, SharedString, Window, div,
    prelude::*, px,
};

use crate::{
    PlaygroundView,
    theme::{Palette, TYPOGRAPHY},
};

use super::{PreparedFieldRow, PreparedFieldValue, inline_canvas};

impl PlaygroundView {
    /// Render the iOS 27 `"Record"` bottom detail sheet when open.
    pub(crate) fn render_database_record_sheet(
        &self,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let p = self.prepare_record_sheet(palette, window)?;
        let (win_w, win_h) = self.window_size;
        let value_w = p.value_w;
        let locale = self.locale;

        let in_body_viewport = |top_in_body: f32, h: f32| -> bool {
            let y = top_in_body - p.scroll_y;
            y >= -0.5 && (y + h) <= p.body_viewport_h + 0.5
        };

        let render_field_row = |idx: usize,
                                row: &PreparedFieldRow,
                                visible_in_snap: bool,
                                cx: &mut Context<Self>| {
            let mut row_el = div()
                .w_full()
                .h(px(row.row_h))
                .py(px(8.0))
                .px(px(4.0))
                .border_b_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_none()
                        .w(px(96.0))
                        .h(px(row.label_h))
                        .overflow_hidden()
                        .child(inline_canvas(row.label_layout.clone(), 96.0, row.label_h)),
                );
            let field_editable = p.is_desktop_peek
                && !p.readonly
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
                    let mut el = div()
                        .id(SharedString::from(format!("db-record-checkbox-{idx}")))
                        .w(px(value_w))
                        .min_w(px(0.0))
                        .h(px(24.0))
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
                                        page.set_database_cell_bool(
                                            &bid, &rid, &cid, next_val, now_ms,
                                        )
                                        .ok()
                                    })
                                    .flatten();
                                this.apply_database_commit(commit, Some(window), cx);
                            }));
                    }
                    if visible_in_snap {
                        el = el.snapshot(
                            ui::snap_id!("overlay.database_record_sheet.checkbox.{idx}"),
                            Some("overlay.database_record_sheet"),
                        );
                    }
                    row_el = row_el.child(el);
                }
                PreparedFieldValue::Progress { ratio, label } => {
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
                        track = track.child(
                            div()
                                .w(px(fill_w))
                                .h(px(8.0))
                                .rounded(px(4.0))
                                .bg(palette.brand),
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
                                Some("overlay.database_record_sheet"),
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
                    let mut opener = div()
                        .id(SharedString::from(format!("db-record-open-url-{idx}")))
                        .h(px(*height))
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
                        .h(px(*height))
                        .flex()
                        .items_center()
                        .overflow_hidden();
                    if field_editable {
                        let edit_w = (value_w - 28.0).max(1.0);
                        el = el.child(div().w(px(edit_w)).overflow_hidden().child(inline_canvas(
                            layout.clone(),
                            edit_w,
                            *height,
                        )));
                        opener = opener.w(px(28.0)).justify_center().child("↗");
                    } else {
                        opener = opener.child(inline_canvas(layout.clone(), value_w, *height));
                    }
                    el = el.child(opener);
                    if visible_in_snap {
                        el = el
                            .snapshot(
                                ui::snap_id!("overlay.database_record_sheet.url.{idx}"),
                                Some("overlay.database_record_sheet"),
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
                                Some("overlay.database_record_sheet"),
                            )
                            .snapshot_text(raw.clone());
                    }
                    row_el = row_el.child(el);
                }
            }
            row_el
        };

        let mut cursor_y = 0.0_f32;
        let title_editing = self.record_title_editing();
        let mut title_card = div()
            .w_full()
            .h(px(p.title_card_h))
            .p(px(14.0))
            .rounded(px(22.0))
            .bg(palette.background_secondary)
            .overflow_hidden();
        if title_editing {
            title_card = title_card.border_1().border_color(palette.brand);
        } else {
            title_card = title_card.child(inline_canvas(
                p.title_layout.clone(),
                p.title_inner_w,
                p.title_h,
            ));
        }
        if !p.readonly {
            title_card = title_card.cursor(ui::CursorStyle::IBeam).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.dismiss_record_date_picker(cx);
                    this.press_record_title(event.position, window, cx);
                }),
            );
        }
        if in_body_viewport(cursor_y, p.title_card_h) {
            title_card = title_card
                .snapshot(
                    "overlay.database_record_sheet.title",
                    Some("overlay.database_record_sheet"),
                )
                .snapshot_text(p.title_raw.clone());
        }
        cursor_y += p.title_card_h + 10.0;

        let mut body_content = div()
            .w_full()
            .mt(px(-p.scroll_y))
            .px(px(16.0))
            .pb(px(20.0 + p.safe_bottom))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(title_card);

        let mut fields_box = div().w_full().flex().flex_col();
        for (idx, row) in p.visible_rows.iter().enumerate() {
            let vis = in_body_viewport(cursor_y, row.row_h);
            fields_box = fields_box.child(render_field_row(idx, row, vis, cx));
            cursor_y += row.row_h;
        }
        body_content = body_content.child(fields_box);

        if p.hidden_count > 0 {
            cursor_y += 10.0;
            let toggle_h = if p.is_phone { 44.0 } else { 36.0 };
            let toggle_vis = in_body_viewport(cursor_y, toggle_h);
            let toggle_label = i18n::editor_record_sheet_hidden_fields(locale, &p.hidden_count);
            let chevron_icon = crate::theme::IconPaint::named(if p.hidden_expanded {
                "ToggleDownIcon"
            } else {
                "ToggleRightIcon"
            });
            let chevron_color = palette.text_secondary;
            let chevron_el = ui::canvas(
                move |_, _, _| {},
                move |bounds, _, window, cx| {
                    chevron_icon.paint(bounds, chevron_color, window, cx);
                },
            )
            .w(px(14.0))
            .h(px(14.0))
            .flex_none();
            let mut toggle_el = div()
                .id("db-record-hidden-toggle")
                .w_full()
                .h(px(toggle_h))
                .px(px(10.0))
                .rounded(px(14.0))
                .bg(palette.background_secondary)
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(TYPOGRAPHY.font_xs_px + 1.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &ui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.finish_record_sheet_field_edit(Some(window), cx);
                    }),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(s) = this.database_record_sheet.as_mut() {
                        s.hidden_expanded = !s.hidden_expanded;
                        cx.notify();
                    }
                }))
                .child(chevron_el)
                .child(toggle_label.clone());
            if toggle_vis {
                toggle_el = toggle_el
                    .snapshot(
                        "overlay.database_record_sheet.hidden_toggle",
                        Some("overlay.database_record_sheet"),
                    )
                    .snapshot_text(toggle_label);
            }
            body_content = body_content.child(toggle_el);
            cursor_y += toggle_h;
            if p.hidden_expanded {
                cursor_y += 10.0;
                let mut hidden_box = div().w_full().flex().flex_col();
                for (idx, row) in p.hidden_rows.iter().enumerate() {
                    let vis = in_body_viewport(cursor_y, row.row_h);
                    hidden_box = hidden_box.child(render_field_row(100 + idx, row, vis, cx));
                    cursor_y += row.row_h;
                }
                body_content = body_content.child(hidden_box);
            }
        }

        if p.is_desktop_peek {
            let mut add = div()
                .w_full()
                .h(px(34.0))
                .flex()
                .items_center()
                .text_color(palette.text_secondary);
            if !p.readonly {
                add = add
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &ui::MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            this.record_add_property(w, cx);
                        }),
                    )
                    .snapshot(
                        "overlay.database_record_sheet.add_property",
                        Some("overlay.database_record_sheet"),
                    )
                    .child(Key::EditorRecordSheetAddProperty.t(locale));
            }
            body_content = body_content.child(add);
            for (index, (id, text, height)) in p.notes.iter().enumerate() {
                let active = self
                    .database_record_sheet
                    .as_ref()
                    .is_some_and(|s| s.note_editing.as_ref().is_some_and(|note| note.id() == id));
                let mut note = div()
                    .w_full()
                    .flex_none()
                    .h(px(*height))
                    .px(px(8.0))
                    .py(px(4.0))
                    .overflow_hidden()
                    .border_t(px(1.0))
                    .border_color(palette.border)
                    .text_size(px(14.0))
                    .line_height(px(20.0));
                if !active {
                    if text.is_empty() {
                        note = note
                            .text_color(palette.text_secondary)
                            .child(Key::EditorRecordSheetNotePlaceholder.t(locale));
                    } else {
                        note = note.text_color(palette.text_primary).child(text.clone());
                    }
                }
                if !p.readonly {
                    let child = id.clone();
                    note = note.cursor(ui::CursorStyle::IBeam).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &ui::MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            this.record_note_press(&child, event.position, w, cx);
                        }),
                    );
                }
                body_content = body_content.child(note.snapshot(
                    ui::snap_id!("overlay.database_record_sheet.note.{index}"),
                    Some("overlay.database_record_sheet"),
                ));
            }
        }
        let body = div()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(body_content);

        let close_btn = div()
            .id("db-record-sheet-close")
            .w(px(p.close_sz))
            .h(px(p.close_sz))
            .rounded(px(p.close_sz * 0.5))
            .bg(palette.background_secondary)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(18.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_primary)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.close_record_sheet_panel(cx);
            }))
            .snapshot(
                "overlay.database_record_sheet.close",
                Some("overlay.database_record_sheet"),
            )
            .snapshot_text(Key::EditorCommonClose.t(locale))
            .child("\u{00D7}");

        let mut header = div()
            .relative()
            .w_full()
            .h(px(p.close_sz + 8.0))
            .px(px(16.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .snapshot(
                        "overlay.database_record_sheet.header",
                        Some("overlay.database_record_sheet"),
                    )
                    .snapshot_text(Key::EditorRecordSheetTitle.t(locale))
                    .child(Key::EditorRecordSheetTitle.t(locale)),
            )
            .child(
                div()
                    .absolute()
                    .right(px(16.0))
                    .top(px(4.0))
                    .child(close_btn),
            );

        if p.is_desktop_peek {
            let mut nav = div()
                .absolute()
                .left(px(16.0))
                .top(px(4.0))
                .flex()
                .gap(px(4.0));
            for (idx, (target, label)) in self
                .record_neighbours()
                .into_iter()
                .zip(["↑", "↓"])
                .enumerate()
            {
                let mut btn = div()
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(label);
                if let Some(row) = target {
                    let block = p.block_id.clone();
                    btn = btn
                        .cursor_pointer()
                        .text_color(palette.text_primary)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &ui::MouseDownEvent, w, cx| {
                                cx.stop_propagation();
                                this.finish_record_sheet_field_edit(Some(w), cx);
                                this.open_database_record_sheet(&block, &row, cx);
                            }),
                        );
                } else {
                    btn = btn.text_color(palette.placeholder);
                }
                nav = nav.child(btn.snapshot(
                    if idx == 0 {
                        "overlay.database_record_sheet.previous"
                    } else {
                        "overlay.database_record_sheet.next"
                    },
                    Some("overlay.database_record_sheet"),
                ));
            }
            header = header.child(nav);
        }
        let grabber = div()
            .id("db-record-sheet-grabber")
            .w_full()
            .pt(px(6.0))
            .pb(px(4.0))
            .flex()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &ui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some(s) = this.database_record_sheet.as_mut() {
                        s.grabber_drag_start_y = Some(f32::from(event.position.y));
                    }
                }),
            )
            .child(
                div()
                    .w(px(36.0))
                    .h(px(5.0))
                    .rounded(px(2.5))
                    .bg(palette.text_secondary.opacity(0.32)),
            );

        let mut sheet_el = div()
            .id("database-record-sheet")
            .absolute()
            .left(px(p.sheet_left))
            .w(px(p.sheet_w))
            .h(px(p.sheet_h))
            .bg(palette.panel)
            .border_color(palette.border)
            .shadow(
                palette
                    .theme
                    .shadows("--affine-overlay-panel-shadow")
                    .into(),
            )
            .flex()
            .flex_col()
            .occlude()
            // The second press of a double click on the Calendar event that opened the peek
            // edits the event title in place, wherever the peek now covers the event. Any other
            // press in the peek ends that double click.
            .capture_any_mouse_down(cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                if event.button == MouseButton::Left
                    && event.click_count >= 2
                    && this.edit_calendar_event_title_at(event.position, window, cx)
                {
                    cx.stop_propagation();
                } else if let Some(sheet) = this.database_record_sheet.as_mut() {
                    sheet.opened_from_calendar_first_click = false;
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &ui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.finish_record_sheet_field_edit(Some(window), cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &ui::MouseMoveEvent, w, cx| {
                if this.database_drag.is_some() && this.database_authoring_mouse_move(event, w, cx)
                {
                    cx.stop_propagation();
                    return;
                }
                let start_y = this
                    .database_record_sheet
                    .as_ref()
                    .and_then(|s| s.grabber_drag_start_y);
                if let Some(y0) = start_y {
                    if event.pressed_button != Some(MouseButton::Left) {
                        if let Some(s) = this.database_record_sheet.as_mut() {
                            s.grabber_drag_start_y = None;
                        }
                    } else if f32::from(event.position.y) - y0 >= 56.0 {
                        this.close_record_sheet_panel(cx);
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &ui::MouseUpEvent, w, cx| {
                    if this.database_drag.is_some() && this.database_authoring_mouse_up(w, cx) {
                        cx.stop_propagation();
                        return;
                    }
                    if let Some(y0) = this
                        .database_record_sheet
                        .as_mut()
                        .and_then(|s| s.grabber_drag_start_y.take())
                        && f32::from(event.position.y) - y0 >= 56.0
                    {
                        this.close_record_sheet_panel(cx);
                    }
                }),
            )
            .on_scroll(
                cx.listener(move |this, event: &ui::ScrollEvent, window, cx| {
                    cx.stop_propagation();
                    if let Some(sheet) = this.database_record_sheet.as_mut() {
                        sheet.opened_from_calendar_first_click = false;
                    }
                    this.on_scroll(event, window, cx);
                }),
            )
            .snapshot("overlay.database_record_sheet", Some("root.canvas"));
        if p.is_desktop_peek {
            sheet_el = sheet_el
                .top(px(p.sheet_top))
                .border_1()
                .rounded(px(12.0))
                .child(header)
                .child(body);
        } else {
            sheet_el = sheet_el
                .bottom(px(0.0))
                .border_t(px(1.0))
                .child(grabber)
                .child(header)
                .child(body);
            sheet_el.style().corner_radii.top_left = Some(px(38.0).into());
            sheet_el.style().corner_radii.top_right = Some(px(38.0).into());
        }

        let scrim = div()
            .id("database-record-sheet-scrim")
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(px(win_w))
            .h(px(win_h))
            .bg(ui::black().opacity(0.32))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        this.edit_calendar_event_title_at(event.position, window, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &ui::MouseMoveEvent, w, cx| {
                if this.database_drag.is_some() && this.database_authoring_mouse_move(event, w, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &ui::MouseUpEvent, w, cx| {
                    if this.database_drag.is_some() && this.database_authoring_mouse_up(w, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.close_database_record_sheet(cx);
            }))
            .child(sheet_el)
            .children(self.record_title_edit_elements(palette, window, cx))
            .children(self.flow_layout().and_then(|layout| {
                let picker = self.record_picker_elements(&layout, window, cx);
                (!picker.is_empty())
                    .then(|| ui::deferred(div().absolute().inset_0().children(picker)))
            }));

        Some(scrim.into_any_element())
    }
}
