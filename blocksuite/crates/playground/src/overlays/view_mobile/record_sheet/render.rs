//! Rendering for the database record detail sheet and desktop `RecordPeek` from a single
//! [`PreparedRecordSheet`].

use blocksuite_editor::i18n::{self, Key};
use ui::{AnyElement, ClickEvent, Context, FontWeight, MouseButton, Window, div, prelude::*, px};

use crate::{
    PlaygroundView,
    theme::{Palette, TYPOGRAPHY},
};

use super::inline_canvas;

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
        let locale = self.locale;

        let in_body_viewport = |top_in_body: f32, h: f32| -> bool {
            let y = top_in_body - p.scroll_y;
            y >= -0.5 && (y + h) <= p.body_viewport_h + 0.5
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
                    ui::snap_id!("overlay.database_record_sheet.title"),
                    Some(ui::snap_id!("overlay.database_record_sheet")),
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
            fields_box =
                fields_box.child(self.render_record_field_row(&p, palette, idx, row, vis, cx));
            cursor_y += row.row_h;
        }
        body_content = body_content.child(fields_box);

        if p.hidden_count > 0 {
            cursor_y += 10.0;
            let toggle_h = p.hidden_toggle_h;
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
                        ui::snap_id!("overlay.database_record_sheet.hidden_toggle"),
                        Some(ui::snap_id!("overlay.database_record_sheet")),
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
                    hidden_box = hidden_box.child(self.render_record_field_row(
                        &p,
                        palette,
                        100 + idx,
                        row,
                        vis,
                        cx,
                    ));
                    cursor_y += row.row_h;
                }
                body_content = body_content.child(hidden_box);
            }
        }

        if !p.readonly {
            cursor_y += 10.0;
            let add_h = p.add_row_h;
            let add_vis = in_body_viewport(cursor_y, add_h);
            let add_label = Key::EditorRecordSheetAddProperty.t(locale);
            let mut add = div()
                .w_full()
                .h(px(add_h))
                .flex()
                .items_center()
                .text_color(palette.text_secondary)
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &ui::MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        this.record_add_property(w, cx);
                    }),
                )
                .child(add_label);
            if !p.is_desktop_peek {
                add = add.text_size(px(TYPOGRAPHY.font_sm_px));
            }
            if add_vis {
                add = add
                    .snapshot(
                        ui::snap_id!("overlay.database_record_sheet.add_property"),
                        Some(ui::snap_id!("overlay.database_record_sheet")),
                    )
                    .snapshot_text(add_label);
            }
            body_content = body_content.child(add);
            cursor_y += add_h;
        }
        if p.can_create_linked_doc || !p.legacy_notes.is_empty() {
            cursor_y += 10.0 + 17.0;
            let mut note_section = div()
                .w_full()
                .flex()
                .flex_col()
                .child(div().w_full().h(px(1.0)).mb(px(16.0)).bg(palette.border));
            if let Some(layout) = &p.create_linked_doc_layout {
                let prompt_h = p.create_linked_doc_row_h;
                let prompt_vis = in_body_viewport(cursor_y, prompt_h);
                let prompt_text = Key::EditorRecordSheetCreateLinkedDoc.t(locale);
                let mut prompt = div()
                    .id("db-record-create-linked-doc")
                    .w_full()
                    .h(px(prompt_h))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.record_create_linked_doc(window, cx);
                    }))
                    .child(inline_canvas(
                        layout.clone(),
                        p.create_linked_doc_w,
                        p.create_linked_doc_h,
                    ));
                if prompt_vis {
                    prompt = prompt
                        .snapshot(
                            ui::snap_id!("overlay.database_record_sheet.create_linked_doc"),
                            Some(ui::snap_id!("overlay.database_record_sheet")),
                        )
                        .snapshot_text(prompt_text);
                }
                note_section = note_section.child(prompt);
                cursor_y += prompt_h;
            }
            for (index, (layout, text, height)) in p.legacy_notes.iter().enumerate() {
                let mt = if index > 0 || p.can_create_linked_doc {
                    8.0
                } else {
                    0.0
                };
                cursor_y += mt;
                let note_h = *height + 16.0;
                let note_vis = in_body_viewport(cursor_y, note_h);
                let mut note = div()
                    .w_full()
                    .flex_none()
                    .mt(px(mt))
                    .h(px(note_h))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(palette.background_secondary)
                    .overflow_hidden()
                    .child(inline_canvas(
                        layout.clone(),
                        (p.create_linked_doc_w - 16.0).max(40.0),
                        *height,
                    ));
                if note_vis {
                    note = note
                        .snapshot(
                            ui::snap_id!("overlay.database_record_sheet.legacy_note.{index}"),
                            Some(ui::snap_id!("overlay.database_record_sheet")),
                        )
                        .snapshot_text(text.clone());
                }
                note_section = note_section.child(note);
                cursor_y += note_h;
            }
            body_content = body_content.child(note_section);
        }
        let body = div()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .snapshot_scroll_range(
                ui::point(px(0.0), px(p.scroll_y)),
                ui::point(px(0.0), px(p.max_scroll)),
            )
            .child(body_content);

        let close_btn = div()
            .id("db-record-sheet-close")
            .w(px(p.close_sz))
            .h(px(p.close_sz))
            .rounded(px(if p.is_desktop_peek {
                6.0
            } else {
                p.close_sz * 0.5
            }))
            .bg(if p.close_outside {
                palette.panel
            } else {
                palette.background_secondary
            })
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
                ui::snap_id!("overlay.database_record_sheet.close"),
                Some(ui::snap_id!("overlay.database_record_sheet")),
            )
            .snapshot_text(Key::EditorCommonClose.t(locale))
            .child("\u{00D7}");

        let nav_top = if p.is_desktop_peek { 12.0 } else { 4.0 };
        let nav_radius = if p.is_desktop_peek { 4.0 } else { 8.0 };
        let mut nav = div()
            .absolute()
            .left(px(16.0))
            .top(px(nav_top))
            .flex()
            .gap(px(4.0));
        for (idx, (target, label)) in self
            .record_neighbours()
            .into_iter()
            .zip(["↑", "↓"])
            .enumerate()
        {
            let mut btn = div()
                .w(px(p.close_sz))
                .h(px(p.close_sz))
                .rounded(px(nav_radius))
                .flex()
                .items_center()
                .justify_center()
                .child(label);
            if !p.is_desktop_peek {
                btn = btn.text_size(px(18.0));
            }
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
                    ui::snap_id!("overlay.database_record_sheet.previous")
                } else {
                    ui::snap_id!("overlay.database_record_sheet.next")
                },
                Some(ui::snap_id!("overlay.database_record_sheet")),
            ));
        }

        let (header, outside_close) = if p.is_desktop_peek {
            let mut hdr = div()
                .relative()
                .w_full()
                .h(px(44.0))
                .px(px(16.0))
                .child(nav);
            let outside = if p.close_outside {
                Some(
                    div()
                        .absolute()
                        .left(px(p.sheet_left + p.sheet_w + 12.0))
                        .top(px(p.sheet_top))
                        .shadow(
                            palette
                                .theme
                                .shadows("--affine-overlay-panel-shadow")
                                .into(),
                        )
                        .rounded(px(6.0))
                        .child(close_btn),
                )
            } else {
                hdr = hdr.child(
                    div()
                        .absolute()
                        .right(px(16.0))
                        .top(px(12.0))
                        .child(close_btn),
                );
                None
            };
            (hdr, outside)
        } else {
            let hdr = div()
                .relative()
                .w_full()
                .h(px(p.close_sz + 8.0))
                .px(px(16.0))
                .child(nav)
                .child(
                    div()
                        .absolute()
                        .right(px(16.0))
                        .top(px(4.0))
                        .child(close_btn),
                );
            (hdr, None)
        };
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
            .snapshot(
                ui::snap_id!("overlay.database_record_sheet"),
                Some(ui::snap_id!("root.canvas")),
            );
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
            .children(outside_close)
            .children(self.record_title_edit_elements(palette, window, cx))
            .children(self.flow_layout().and_then(|layout| {
                let picker = self.record_picker_elements(&layout, window, cx);
                (!picker.is_empty())
                    .then(|| ui::deferred(div().absolute().inset_0().children(picker)))
            }));

        Some(scrim.into_any_element())
    }
}
