//! Database record detail sheet (iOS 27 bottom sheet on touch, centered `RecordPeek` on desktop).
//!
//! Follows BlockSuite `0.27.5` `CenterPeek` + `RecordDetail`:
//! - Desktop: centered `min(760px, vp_w - 64px)` modal with minimum height and outside-right close.
//! - Touch: iOS 27 bottom sheet shell (`38pt` top corners, grabber pill, concentric close button).
//! - Both form factors omit any `"Record"` header title, provide top-left `↑`/`↓` row switchers,
//!   render `+ Add Property` below the property list when writable, show the linked-document prompt
//!   for plain-text rows (`ReferenceOpenMode::CenterPeek` on desktop, `ActiveView` on touch/narrow),
//!   and display legacy non-empty `row.children` blocks read-only without ever writing under them.

use blocksuite_editor::i18n::Key;
use std::rc::Rc;

use blocksuite_playground_doc::read::{BlockContent, DatabaseColumn};
use ui::{AnyElement, Context, Window, prelude::*, px};

use crate::{
    PlaygroundView,
    block_flow::{FlowRect, InlineAlign, InlineBaseline, InlineLayout, InlineStyle, layout_inline},
    database::resolve_rich_text_plain,
    theme::{FONT_SANS, Palette, TYPOGRAPHY},
};

mod editing;
mod fields;
mod render;
mod render_fields;

use super::{OpenDocRequest, ReferenceOpenMode};
pub(crate) use fields::single_linked_doc_id;
use fields::{FieldEntry, format_field_entry, is_pure_text_title, partition_view_columns};

/// Active database record detail sheet state.
#[derive(Clone, Debug, PartialEq)]
pub struct DatabaseRecordSheetState {
    pub block_id: String,
    pub row_id: String,
    /// Whether the title is edited in the sheet, keystroke by keystroke in its live `Y.Text`.
    pub title_editing: bool,
    pub hidden_expanded: bool,
    pub scroll_y: f32,
    pub grabber_drag_start_y: Option<f32>,
    pub touch_body_drag: bool,
    pub scroll_fling: Option<ui::InertialDecay>,
    /// The peek opened from a click on a Calendar event, and nothing in the peek was pressed or
    /// scrolled since: the next press of that double click edits the event title in place.
    pub opened_from_calendar_first_click: bool,
}

enum PreparedFieldValue {
    Pills {
        rows: Vec<Vec<(String, f32, ui::Hsla, ui::Hsla)>>,
        height: f32,
    },
    Checkbox {
        checked: bool,
    },
    Progress {
        ratio: f32,
        is_complete: bool,
        label: String,
    },
    Text {
        layout: Rc<InlineLayout>,
        raw: String,
        url: Option<String>,
        height: f32,
    },
}

struct PreparedFieldRow {
    editable: bool,
    col_id: String,
    label_layout: Rc<InlineLayout>,
    label_h: f32,
    value: PreparedFieldValue,
    row_h: f32,
}

struct PreparedRecordSheet {
    block_id: String,
    row_id: String,
    readonly: bool,
    is_desktop_peek: bool,
    border: f32,
    close_outside: bool,
    close_sz: f32,
    hidden_toggle_h: f32,
    add_row_h: f32,
    sheet_left: f32,
    sheet_top: f32,
    sheet_w: f32,
    sheet_h: f32,
    body_viewport_h: f32,
    max_scroll: f32,
    safe_bottom: f32,
    title_raw: String,
    title_inner_w: f32,
    title_h: f32,
    title_card_h: f32,
    title_layout: Rc<InlineLayout>,
    value_w: f32,
    can_create_linked_doc: bool,
    create_linked_doc_w: f32,
    create_linked_doc_h: f32,
    create_linked_doc_row_h: f32,
    create_linked_doc_layout: Option<Rc<InlineLayout>>,
    legacy_notes: Vec<(Rc<InlineLayout>, String, f32)>,
    visible_rows: Vec<PreparedFieldRow>,
    /// Rows of the hidden fields, laid out only while the hidden section is expanded.
    hidden_rows: Vec<PreparedFieldRow>,
    hidden_count: usize,
    hidden_expanded: bool,
    scroll_y: f32,
}

fn inline_canvas(layout: Rc<InlineLayout>, w: f32, h: f32) -> AnyElement {
    ui::canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            layout.paint(bounds.origin, window, cx);
        },
    )
    .w(px(w))
    .h(px(h))
    .flex_none()
    .into_any_element()
}

impl PlaygroundView {
    pub(super) fn record_sheet_is_desktop_peek(&self) -> bool {
        !self.form_factor.is_touch_form_factor()
            && self.form_factor != crate::FormFactor::Phone
            && self.window_size.0 >= 600.0
    }

    /// Open the record detail sheet for a database row.
    pub fn open_database_record_sheet(
        &mut self,
        block_id: impl Into<String>,
        row_id: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.overlays.hide_hover();
        self.database_record_sheet = Some(DatabaseRecordSheetState {
            block_id: block_id.into(),
            row_id: row_id.into(),
            title_editing: false,
            hidden_expanded: false,
            scroll_y: 0.0,
            grabber_drag_start_y: None,
            touch_body_drag: false,
            scroll_fling: None,
            opened_from_calendar_first_click: false,
        });
        cx.notify();
    }

    fn dismiss_record_date_picker(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sheet) = &self.database_record_sheet else {
            return false;
        };
        let active = self
            .flow
            .database_state
            .state_for(&sheet.block_id)
            .authoring
            .active_cell;
        if !active.is_some_and(|cell| cell.row_id == sheet.row_id && cell.col_type == "date") {
            return false;
        }
        let authoring = self.flow.database_state.authoring_mut(&sheet.block_id);
        authoring.active_cell = None;
        authoring.date_picker_month = None;
        cx.notify();
        true
    }

    /// Dismiss the topmost part of the record peek, starting with its date picker.
    pub fn close_database_record_sheet(&mut self, cx: &mut Context<Self>) -> bool {
        self.dismiss_record_date_picker(cx) || self.close_record_sheet_panel(cx)
    }

    fn close_record_sheet_panel(&mut self, cx: &mut Context<Self>) -> bool {
        self.dismiss_record_date_picker(cx);
        self.finish_record_edit(None, cx);
        if self.database_record_sheet.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Currently open database record sheet state, if any.
    pub fn database_record_sheet(&self) -> Option<&DatabaseRecordSheetState> {
        self.database_record_sheet.as_ref()
    }

    /// Clear the open record sheet if its target database block or row no longer exists in the
    /// latest document snapshot (e.g. after a remote collaborator delete or Undo).
    pub(crate) fn sync_database_record_sheet_from_snapshot(&mut self) -> bool {
        let Some(sheet) = self.database_record_sheet.as_mut() else {
            return false;
        };
        let still_exists = self
            .snapshot
            .as_ref()
            .and_then(|s| s.block(&sheet.block_id))
            .is_some_and(|node| {
                matches!(
                    &node.content,
                    BlockContent::Database(db) if db.rows.iter().any(|r| r.row_id == sheet.row_id)
                )
            });
        if !still_exists {
            self.database_record_sheet = None;
            return true;
        }
        false
    }

    /// Single source of truth for laying out and measuring the open `"Record"` sheet.
    /// Every row's wrapped `InlineLayout`, height, and the sheet's `max_scroll` are computed once
    /// here and consumed verbatim by `render_database_record_sheet`.
    fn prepare_record_sheet(
        &self,
        palette: &Palette,
        window: &Window,
    ) -> Option<PreparedRecordSheet> {
        let sheet = self.database_record_sheet.as_ref()?;
        let snapshot = self.snapshot.as_ref()?;
        let BlockContent::Database(db) = &snapshot.block(&sheet.block_id)?.content else {
            return None;
        };
        let row = db.rows.iter().find(|r| r.row_id == sheet.row_id)?;
        let ui_state = self.flow.database_state.state_for(&sheet.block_id);
        let active_view = ui_state
            .active_view_id
            .as_deref()
            .and_then(|id| db.views.iter().find(|v| v.id == id))
            .or_else(|| db.views.first());
        let (visible_cols, hidden_cols) = partition_view_columns(active_view, db);
        let offset_at = self.utc_offset_resolver();
        let locale = self.locale;
        let entry = |c: &DatabaseColumn| {
            format_field_entry(
                c,
                row,
                db,
                self.theme,
                &offset_at,
                &self.page_titles,
                locale,
            )
        };
        let visible_fields: Vec<FieldEntry> = visible_cols.into_iter().map(entry).collect();
        // A collapsed hidden section shows only its toggle: its rows are neither formatted nor
        // laid out.
        let hidden_count = hidden_cols.len();
        let hidden_fields: Vec<FieldEntry> = if sheet.hidden_expanded {
            hidden_cols.into_iter().map(entry).collect()
        } else {
            Vec::new()
        };

        let (win_w, win_h) = self.window_size;
        let is_phone = self.form_factor == crate::FormFactor::Phone || win_w < 600.0;
        let is_desktop_peek = self.record_sheet_is_desktop_peek();
        let border = if is_desktop_peek { 1.0_f32 } else { 0.0_f32 };
        let hidden_toggle_h = if is_desktop_peek { 36.0_f32 } else { 44.0_f32 };
        let add_row_h = if is_desktop_peek { 34.0_f32 } else { 44.0_f32 };
        let readonly = self.is_database_block_write_readonly(&sheet.block_id);
        let close_sz = if is_desktop_peek { 28.0_f32 } else { 44.0_f32 };
        let sheet_w = if is_phone {
            win_w.max(280.0)
        } else if is_desktop_peek {
            (win_w - 64.0).min(760.0)
        } else {
            win_w.min(480.0)
        };
        let sheet_left = ((win_w - sheet_w) * 0.5).max(0.0).round();
        let close_outside =
            is_desktop_peek && sheet_left + sheet_w + 12.0 + close_sz <= win_w - 8.0;
        let topbar_h = self.topbar_height();
        let max_sheet_h = if is_desktop_peek {
            ((win_h - topbar_h - 64.0) * 0.80).clamp(280.0, 620.0)
        } else {
            ((win_h - topbar_h - 24.0) * 0.78).clamp(240.0, 560.0)
        };
        let min_sheet_h = if is_desktop_peek {
            360.0_f32.min(max_sheet_h)
        } else {
            0.0
        };
        let safe_bottom = if is_desktop_peek {
            0.0
        } else {
            f32::from(window.insets().safe_area.bottom).max(0.0)
        };

        let border_top_h = 1.0_f32;
        let grabber_h = if is_desktop_peek { 0.0_f32 } else { 15.0_f32 };
        let header_h = if is_desktop_peek {
            44.0
        } else {
            close_sz + 8.0
        };
        let resolved_title = resolve_rich_text_plain(&row.title, &self.page_titles);
        let title_raw = if !resolved_title.trim().is_empty() {
            resolved_title
        } else {
            visible_fields
                .iter()
                .find_map(|f| {
                    if f.is_empty {
                        return None;
                    }
                    let v = f.value.trim();
                    if !v.is_empty() {
                        Some(v.to_string())
                    } else {
                        f.pills.first().map(|(lbl, _, _)| lbl.clone())
                    }
                })
                .unwrap_or_else(|| Key::EditorCommonUntitled.t(self.locale).to_string())
        };
        let title_inner_w = (sheet_w - 32.0 - 28.0).max(40.0);
        let title_style = InlineStyle::new(FONT_SANS, 16.0, 600.0, palette.text_primary);
        let title_layout = Rc::new(layout_inline(
            &title_raw,
            &title_style,
            title_inner_w,
            22.0,
            InlineBaseline::At(17.0),
            InlineAlign::Left,
            window,
        ));
        let title_h = title_layout.height().max(22.0).ceil();
        let title_card_h = title_h + 28.0;

        let label_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            500.0,
            palette.text_secondary,
        );
        let val_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            400.0,
            palette.text_primary,
        );
        let url_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_sm_px, 400.0, palette.brand);
        let pill_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            palette.text_primary,
        );
        let value_w = (sheet_w - 32.0 - 8.0 - 96.0 - 12.0).max(40.0);

        let prepare_row = |field: &FieldEntry| -> PreparedFieldRow {
            let label_layout = Rc::new(layout_inline(
                &field.label,
                &label_style,
                96.0,
                18.0,
                InlineBaseline::At(14.0),
                InlineAlign::Left,
                window,
            ));
            let label_h = label_layout.height().max(18.0).ceil();
            let (value, value_h) = if let Some(checked) = field.checkbox {
                (PreparedFieldValue::Checkbox { checked }, 24.0)
            } else if let Some((ratio, is_complete, label)) = &field.progress {
                let preview = ui_state
                    .authoring
                    .progress_preview
                    .as_ref()
                    .filter(|p| p.row_id == row.row_id && p.column_id == field.col_id)
                    .map(|p| crate::database::format_database_progress(p.value as f64));
                let (ratio, is_complete, label) =
                    preview.unwrap_or_else(|| (*ratio, *is_complete, label.clone()));
                (
                    PreparedFieldValue::Progress {
                        ratio,
                        is_complete,
                        label,
                    },
                    20.0,
                )
            } else if !field.pills.is_empty() {
                let mut rows: Vec<Vec<(String, f32, ui::Hsla, ui::Hsla)>> = vec![Vec::new()];
                let mut line_x = 0.0_f32;
                for (lbl, bg, ink) in &field.pills {
                    let pw = (layout_inline(
                        lbl,
                        &pill_style,
                        value_w,
                        16.0,
                        InlineBaseline::At(12.0),
                        InlineAlign::Left,
                        window,
                    )
                    .content_width()
                    .ceil()
                        + 16.0)
                        .min(value_w);
                    if line_x > 0.0 && line_x + 6.0 + pw > value_w {
                        rows.push(vec![(lbl.clone(), pw, *bg, *ink)]);
                        line_x = pw;
                    } else {
                        if let Some(cur) = rows.last_mut() {
                            cur.push((lbl.clone(), pw, *bg, *ink));
                        }
                        line_x = if line_x > 0.0 { line_x + 6.0 + pw } else { pw };
                    }
                }
                let h = rows.len() as f32 * 22.0 + rows.len().saturating_sub(1) as f32 * 6.0;
                (PreparedFieldValue::Pills { rows, height: h }, h)
            } else {
                let raw = field
                    .url
                    .as_deref()
                    .unwrap_or(field.value.as_str())
                    .to_string();
                let style = if field.url.is_some() {
                    &url_style
                } else {
                    &val_style
                };
                let text_max_w =
                    if !is_desktop_peek && !readonly && field.editable && field.url.is_some() {
                        (value_w - 44.0).max(40.0)
                    } else {
                        value_w
                    };
                let layout = Rc::new(layout_inline(
                    &raw,
                    style,
                    text_max_w,
                    20.0,
                    InlineBaseline::At(15.0),
                    InlineAlign::Left,
                    window,
                ));
                let min_h = if field.url.is_some() { 24.0 } else { 20.0 };
                let h = layout.height().max(min_h).ceil();
                (
                    PreparedFieldValue::Text {
                        layout,
                        raw,
                        url: field.url.clone(),
                        height: h,
                    },
                    h,
                )
            };
            let base_row_h = label_h.max(value_h) + 17.0;
            let row_h = if !is_desktop_peek && !readonly && field.editable {
                base_row_h.max(44.0)
            } else {
                base_row_h
            };
            PreparedFieldRow {
                editable: field.editable,
                col_id: field.col_id.clone(),
                label_layout,
                label_h,
                value,
                row_h,
            }
        };

        let visible_rows: Vec<PreparedFieldRow> = visible_fields.iter().map(&prepare_row).collect();
        let hidden_rows: Vec<PreparedFieldRow> = hidden_fields.iter().map(&prepare_row).collect();
        let visible_h: f32 = visible_rows.iter().map(|r| r.row_h).sum();
        let hidden_toggle_total_h = if hidden_count > 0 {
            10.0 + hidden_toggle_h
        } else {
            0.0
        };
        let hidden_rows_h: f32 = if hidden_count > 0 && sheet.hidden_expanded {
            10.0 + hidden_rows.iter().map(|r| r.row_h).sum::<f32>()
        } else {
            0.0
        };
        let note_inner_w = (sheet_w - 48.0).max(40.0);
        let can_create_linked_doc = !readonly && is_pure_text_title(&row.title);
        let (create_linked_doc_layout, create_linked_doc_h, create_linked_doc_row_h) =
            if can_create_linked_doc {
                let prompt_style =
                    InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_sm_px, 400.0, palette.placeholder);
                let layout = Rc::new(layout_inline(
                    Key::EditorRecordSheetCreateLinkedDoc.t(locale),
                    &prompt_style,
                    note_inner_w,
                    22.0,
                    InlineBaseline::At(16.0),
                    InlineAlign::Left,
                    window,
                ));
                let h = layout.height().max(22.0).ceil();
                let row_h = (h + 8.0).max(if is_desktop_peek { 30.0 } else { 44.0 });
                (Some(layout), h, row_h)
            } else {
                (None, 0.0, 0.0)
            };
        let mut legacy_notes = Vec::new();
        if let Some(node) = snapshot.block(&row.row_id) {
            for child in &node.children {
                let text = match &child.content {
                    BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                        resolve_rich_text_plain(text, &self.page_titles)
                    }
                    BlockContent::Code { text, .. } => text.clone(),
                    _ => continue,
                };
                if text.trim().is_empty() {
                    continue;
                }
                let layout = Rc::new(layout_inline(
                    &text,
                    &val_style,
                    (note_inner_w - 16.0).max(40.0),
                    20.0,
                    InlineBaseline::At(15.0),
                    InlineAlign::Left,
                    window,
                ));
                let h = layout.height().max(20.0).ceil();
                legacy_notes.push((layout, text, h));
            }
        }
        let add_property_h = if !readonly { 10.0 + add_row_h } else { 0.0 };
        let has_note_section = can_create_linked_doc || !legacy_notes.is_empty();
        let note_section_h = if has_note_section {
            let mut h = 10.0 + 17.0; // gap + 1px divider + 16px margin-bottom
            if can_create_linked_doc {
                h += create_linked_doc_row_h;
            }
            for (idx, (_, _, note_h)) in legacy_notes.iter().enumerate() {
                if idx > 0 || can_create_linked_doc {
                    h += 8.0;
                }
                h += note_h + 16.0;
            }
            h
        } else {
            0.0
        };
        let body_total_h = title_card_h
            + 10.0
            + visible_h
            + hidden_toggle_total_h
            + hidden_rows_h
            + add_property_h
            + note_section_h
            + 20.0
            + safe_bottom;
        let chrome_h = border_top_h + grabber_h + header_h;
        let total_h = chrome_h + body_total_h;
        let sheet_h = total_h.clamp(min_sheet_h, max_sheet_h).round();
        let body_viewport_h = (sheet_h - chrome_h).max(0.0);
        let max_scroll = (body_total_h - body_viewport_h).max(0.0).ceil();
        let sheet_top = if is_desktop_peek {
            (topbar_h + (win_h - topbar_h - sheet_h) * 0.5)
                .max(topbar_h + 16.0)
                .round()
        } else {
            (win_h - sheet_h).max(0.0).round()
        };

        Some(PreparedRecordSheet {
            block_id: sheet.block_id.clone(),
            row_id: sheet.row_id.clone(),
            readonly,
            is_desktop_peek,
            border,
            close_outside,
            close_sz,
            hidden_toggle_h,
            add_row_h,
            sheet_left,
            sheet_top,
            sheet_w,
            sheet_h,
            body_viewport_h,
            max_scroll,
            safe_bottom,
            title_raw,
            title_inner_w,
            title_h,
            title_card_h,
            title_layout,
            value_w,
            can_create_linked_doc,
            create_linked_doc_w: note_inner_w,
            create_linked_doc_h,
            create_linked_doc_row_h,
            create_linked_doc_layout,
            legacy_notes,
            visible_rows,
            hidden_rows,
            hidden_count,
            hidden_expanded: sheet.hidden_expanded,
            scroll_y: blocksuite_editor::scroll::snap_device_pixel(
                sheet.scroll_y.clamp(0.0, max_scroll),
                window.scale_factor(),
            ),
        })
    }

    /// Screen rectangle of the title card of the open record sheet.
    pub(crate) fn record_sheet_title_card_rect(&self, window: &Window) -> Option<FlowRect> {
        let p = self.prepare_record_sheet(&self.theme.palette(), window)?;
        Some(FlowRect::new(
            p.sheet_left + p.border + 16.0,
            p.sheet_top + (p.sheet_h - p.body_viewport_h) - p.scroll_y,
            p.sheet_w - 2.0 * p.border - 32.0,
            p.title_card_h,
        ))
    }

    /// Exact `(sheet_left, sheet_top, sheet_w, sheet_h, max_scroll)` of the open record sheet,
    /// derived from `prepare_record_sheet` so gestures, scroll, and rendering share one source of truth.
    pub(crate) fn record_sheet_geometry(
        &self,
        window: &Window,
    ) -> Option<(f32, f32, f32, f32, f32)> {
        let p = self.prepare_record_sheet(&self.theme.palette(), window)?;
        Some((
            p.sheet_left,
            p.sheet_top,
            p.sheet_w,
            p.sheet_h,
            p.max_scroll,
        ))
    }
}
