//! Accessibility rows for inline property, definition, database cell, and date editors
//! inside `Doc Info`.

use affine_client::{AccessibilityRole, AccessibilityState};
use affine_i18n::Key;

use super::{Inline, ROW_H, ScrollRows};
use crate::{
    locale_format,
    state::{CellEditor, MobileAppState, MobileDocProperty, PropertyEdit},
    views::{
        doc_info_databases::{
            CellShown, database_cell_shown, database_column_name, doc_info_database_cell_id,
            doc_info_database_option_id,
        },
        doc_info_editors::{
            DOC_INFO_DATE_CLEAR_JOURNAL, DOC_INFO_DATE_MONTH, DOC_INFO_DATE_NEXT,
            DOC_INFO_DATE_PREV, DOC_INFO_DEFINITION_NAME, DOC_INFO_PROPERTY_DONE,
            DOC_INFO_PROPERTY_FIELD, WEEKDAY_H, doc_info_day_id, property_definition_items,
        },
    },
};

/// The field of the edited value and its `Done` button, on the row of the value.
pub(super) fn field_rows(rows: &mut ScrollRows, state: &MobileAppState, name: &str) {
    let text = &state.page_session.property_field.text;
    let role = AccessibilityRole::TextField;
    let line = (ROW_H, Inline::Before(ROW_H));
    let a11y = AccessibilityState::default();
    let field = DOC_INFO_PROPERTY_FIELD.to_owned();
    rows.push_inline(field, role, format!("{name}: {text}"), a11y, line);
    let done = Key::ShellLabelsDone.t(state.locale()).to_owned();
    let (role, line) = (AccessibilityRole::Button, (ROW_H, Inline::End(ROW_H)));
    let a11y = AccessibilityState::default();
    rows.push_inline(DOC_INFO_PROPERTY_DONE.into(), role, done, a11y, line);
    rows.skip(ROW_H);
}

pub(super) fn property_definition_rows(
    rows: &mut ScrollRows,
    state: &MobileAppState,
    property: &MobileDocProperty,
    confirming: bool,
) {
    for item in property_definition_items(state, property, confirming) {
        if item.id == DOC_INFO_DEFINITION_NAME && state.doc_property_name_field_shown() {
            field_rows(rows, state, &item.label);
        } else if item.wraps_label() {
            let height = state
                .page_session
                .doc_info
                .as_ref()
                .map_or(ROW_H, |info| info.definition_label_height.get());
            rows.push_sized(
                item.id.into(),
                if item.control == Some(true) {
                    AccessibilityRole::Button
                } else {
                    AccessibilityRole::Region
                },
                item.label,
                AccessibilityState::default(),
                height,
            );
        } else if let Some(enabled) = item.control {
            rows.button(item.id.into(), item.label, item.selected, !enabled);
        } else {
            let name = if item.detail.is_empty() {
                item.label
            } else {
                format!("{}: {}", item.label, item.detail)
            };
            rows.region(item.id.into(), name);
        }
    }
}

/// The cells of the expanded database row `index`, with the editor of the edited one: a cell
/// that takes an edit is a button (a checkbox a switch), and a `progress` cell, which takes its
/// value from the point of a tap, is a region.
pub(super) fn database_cell_rows(
    rows: &mut ScrollRows,
    state: &MobileAppState,
    index: usize,
    row: &affine_client::doc_backlinks::DatabaseBacklinkRow,
) {
    let locale = state.locale();
    let writable = state.can_edit_database_row(row);
    let key = row.key();
    let editing = state
        .page_session
        .doc_info
        .as_ref()
        .and_then(|info| info.editing.as_ref());
    for (column, value) in &row.cells {
        let id = doc_info_database_cell_id(index, &column.id);
        let name = database_column_name(column, locale);
        let editor = match editing {
            Some(PropertyEdit::Cell { cell, editor })
                if writable && cell.row == key && cell.column == column.id =>
            {
                Some(editor)
            }
            _ => None,
        };
        if editor == Some(&CellEditor::Field) {
            field_rows(rows, state, &name);
            continue;
        }
        let shown = match database_cell_shown(column, value, state.utc_offset_minutes) {
            CellShown::Text(text) => text,
            CellShown::Checkbox(checked) => {
                rows.switch(id, name, checked, !writable);
                continue;
            }
            CellShown::Options(options) => {
                let names: Vec<_> = options.into_iter().map(|(name, _)| name).collect();
                names.join(", ")
            }
            CellShown::Empty => Key::MobileShellPropertyEmpty.t(locale).to_owned(),
        };
        let label = format!("{name}: {shown}");
        if writable && column.column_type != "progress" {
            rows.button(id, label, editor.is_some(), false);
        } else {
            rows.region(id, label);
        }
        match editor {
            Some(CellEditor::Date { month }) => {
                let selected = value
                    .as_f64()
                    .map(|ms| crate::views::format_local_ms(ms as i64, state.utc_offset_minutes))
                    .and_then(|local| local.get(..10).map(str::to_owned))
                    .unwrap_or_default();
                date_picker_rows(rows, state, month, &selected, false);
            }
            Some(CellEditor::Options) => {
                let selected = value.as_string_list();
                for option in column.select_options() {
                    let checked = selected.contains(&option.id);
                    let id = doc_info_database_option_id(index, &column.id, &option.id);
                    rows.switch(id, option.value, checked, false);
                }
            }
            _ => {}
        }
    }
}

/// Rows of the calendar of an edited `date` value, as `render_date_picker` lays them out.
pub(super) fn date_picker_rows(
    rows: &mut ScrollRows,
    state: &MobileAppState,
    month: &str,
    value: &str,
    show_clear_journal: bool,
) {
    let locale = state.locale();
    let button = |start| AccessibilityState {
        selected: start,
        ..AccessibilityState::default()
    };
    let column = |start, span| (ROW_H, Inline::Columns { start, span, of: 7 });
    let title = locale_format::journal_month_title(locale, month);
    let (prev, next) = (
        Key::MobileShellPrevMonth.t(locale),
        Key::MobileShellNextMonth.t(locale),
    );
    let role = AccessibilityRole::Button;
    rows.push_inline(
        DOC_INFO_DATE_PREV.into(),
        role,
        prev.into(),
        button(false),
        column(0, 1),
    );
    let region = AccessibilityRole::Region;
    rows.push_inline(
        DOC_INFO_DATE_MONTH.into(),
        region,
        title,
        button(false),
        column(1, 5),
    );
    rows.push_inline(
        DOC_INFO_DATE_NEXT.into(),
        role,
        next.into(),
        button(false),
        column(6, 1),
    );
    rows.skip(ROW_H + WEEKDAY_H);
    for week in crate::views::month_weeks(month) {
        for (start, (_, date)) in week.into_iter().enumerate() {
            let name = locale_format::journal_day_title(locale, &date);
            let state = button(date == value);
            rows.push_inline(doc_info_day_id(&date), role, name, state, column(start, 1));
        }
        rows.skip(ROW_H);
    }
    if show_clear_journal {
        rows.button(
            DOC_INFO_DATE_CLEAR_JOURNAL.into(),
            Key::MobileShellJournalRemoveMark.t(locale).into(),
            false,
            false,
        );
    }
}
