//! Rows of `affine:database` blocks that link to the document of `Doc Info`, as `0.27.5`
//! `DocDatabaseBacklinkInfo` shows them: a section for each row with the database name, the
//! document of the database, and, once expanded, the cells of the row.

use affine_i18n::Key;
use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseColumn};
use ui::{
    Context, Direction, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px,
    svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use crate::{locale_format, state::MobileAppState};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    doc_card::tag_pill,
    doc_info_properties::{BORDER, GAP},
    doc_info_sheet::{group_box, info_row, info_row_frame},
    format_local_ms, row_dir,
};

const ROW_H: f32 = MobileAppState::BACKLINK_ROW_HEIGHT;

/// Accessibility ID of the section of database row `index`, which expands and collapses it.
pub(crate) fn doc_info_database_id(index: usize) -> String {
    format!("mobile.sheet.doc_info.database.{index}")
}

/// Accessibility ID of the document of database row `index`.
pub(crate) fn doc_info_database_doc_id(index: usize) -> String {
    format!("mobile.sheet.doc_info.database.{index}.doc")
}

/// Accessibility ID of the cell of column `column_id` of database row `index`.
pub(crate) fn doc_info_database_cell_id(index: usize, column_id: &str) -> String {
    format!("mobile.sheet.doc_info.database.{index}.cell.{column_id}")
}

/// Icon of a database column of `column_type`, as the `0.27.5` database renderers pick it.
pub(crate) fn database_column_icon(column_type: &str) -> IconDef {
    match column_type {
        "select" => icons::SINGLE_SELECT,
        "multi-select" => icons::MULTI_SELECT,
        "number" => icons::NUMBER,
        "date" => icons::DATE_TIME,
        "checkbox" => icons::CHECKBOX_CHECKED_LINEAR,
        "progress" => icons::PROGRESS,
        "link" => icons::LINK,
        _ => icons::TEXT,
    }
}

/// Name of a database column, or `unnamed`.
pub(crate) fn database_column_name(column: &DatabaseColumn, locale: Locale) -> String {
    if column.name.trim().is_empty() {
        Key::DocHistoryUnnamed.t(locale).to_owned()
    } else {
        column.name.clone()
    }
}

/// What a cell of a database row shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CellShown {
    Text(String),
    Checkbox(bool),
    /// The names and colors of the selected options.
    Options(Vec<(String, String)>),
    Empty,
}

/// What the cell `value` of `column` shows, with dates on the local calendar of
/// `utc_offset_minutes`.
pub(crate) fn database_cell_shown(
    column: &DatabaseColumn,
    value: &DatabaseCellValue,
    utc_offset_minutes: i32,
) -> CellShown {
    let text = |text: String| {
        if text.trim().is_empty() {
            CellShown::Empty
        } else {
            CellShown::Text(text)
        }
    };
    match column.column_type.as_str() {
        "checkbox" => CellShown::Checkbox(value.as_bool().unwrap_or(false)),
        "number" => value
            .as_f64()
            .map_or(CellShown::Empty, |number| text(number.to_string())),
        "progress" => value
            .as_i64()
            .map_or(CellShown::Empty, |percent| text(format!("{percent}%"))),
        "date" => value.as_f64().map_or(CellShown::Empty, |ms| {
            let local = format_local_ms(ms as i64, utc_offset_minutes);
            text(local.get(..10).unwrap_or(&local).to_owned())
        }),
        "select" | "multi-select" => {
            let selected: Vec<&str> = match value {
                DatabaseCellValue::MultiSelect(ids) => ids.iter().map(String::as_str).collect(),
                DatabaseCellValue::Text(id) => vec![id.as_str()],
                _ => Vec::new(),
            };
            let options: Vec<(String, String)> = column
                .select_options()
                .into_iter()
                .filter(|option| selected.contains(&option.id.as_str()))
                .map(|option| (option.value, option.color))
                .collect();
            if options.is_empty() {
                CellShown::Empty
            } else {
                CellShown::Options(options)
            }
        }
        _ => match value {
            DatabaseCellValue::RichText(rich) => text(rich.plain.clone()),
            DatabaseCellValue::Text(plain) => text(plain.clone()),
            DatabaseCellValue::Number(number) => text(number.to_string()),
            DatabaseCellValue::Integer(number) => text(number.to_string()),
            _ => CellShown::Empty,
        },
    }
}

fn icon(def: IconDef, size: f32, color: ui::Hsla) -> ui::Svg {
    svg()
        .data(def.svg.as_bytes())
        .w(px(size))
        .h(px(size))
        .flex_shrink(0.0)
        .text_color(color)
}

/// The sections of the database rows, with `top` the content offset of the first on entry and
/// of the bottom of the last on return.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_database_backlinks(
    state: &MobileAppState,
    accepts_input: bool,
    visible: &dyn Fn(f32) -> bool,
    top: &mut f32,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> Vec<ui::AnyElement> {
    let Some(info) = state.page_session.doc_info.as_ref() else {
        return Vec::new();
    };
    let mut sections = Vec::new();
    for (index, row) in info.database_rows.iter().enumerate() {
        let open = info.database_open.contains(&row.key());
        *top += GAP + BORDER;
        let mut header = info_row(
            doc_info_database_id(index),
            (
                icons::DATABASE_TABLE_VIEW,
                &locale_format::database_backlink_title(locale, &row.database_name),
                String::new(),
            ),
            false,
            palette,
            dir,
            visible(*top),
            Some(a11y_bounds),
        )
        .child(icon(
            if open {
                icons::ARROW_UP_SMALL
            } else {
                icons::ARROW_DOWN_SMALL
            },
            16.0,
            palette.text_secondary,
        ));
        if accepts_input {
            header = header.on_click(cx.listener(move |this, _, _, cx| {
                this.state.toggle_doc_info_database_row(index);
                cx.notify();
            }));
        }
        *top += ROW_H;
        let title = state
            .doc_by_id(&row.doc_id)
            .map_or_else(|| row.doc_id.clone(), |doc| doc.display_title(locale));
        let mut doc = info_row(
            doc_info_database_doc_id(index),
            (icons::PAGE, &title, String::new()),
            false,
            palette,
            dir,
            visible(*top),
            Some(a11y_bounds),
        )
        .ps(px(28.0), dir)
        .border_t(px(BORDER))
        .border_color(palette.border);
        if accepts_input {
            doc = doc.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.activate_doc_info_database_doc(index, t);
                cx.notify();
            }));
        }
        *top += ROW_H;
        let mut group = group_box(palette).child(header).child(doc);
        if open {
            for (column, value) in &row.cells {
                let shown = database_cell_shown(column, value, state.utc_offset_minutes);
                let name = database_column_name(column, locale);
                let cell = info_row_frame(
                    doc_info_database_cell_id(index, &column.id),
                    dir,
                    visible(*top),
                    Some(a11y_bounds),
                )
                .ps(px(28.0), dir)
                .border_t(px(BORDER))
                .border_color(palette.border)
                .child(icon(
                    database_column_icon(&column.column_type),
                    18.0,
                    palette.text_secondary,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(14.0))
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .child(name),
                );
                group = group.child(cell_value(cell, shown, palette, dir, locale));
                *top += ROW_H;
            }
        }
        *top += BORDER;
        sections.push(group.into_any_element());
    }
    sections
}

/// `cell` with the value that it shows at its end.
fn cell_value(
    cell: ui::Stateful<ui::Div>,
    shown: CellShown,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
) -> ui::Stateful<ui::Div> {
    let text = |text: String, color| {
        div()
            .min_w(px(0.0))
            .flex_shrink(1.0)
            .truncate()
            .text_size(px(13.0))
            .text_color(color)
            .child(text)
    };
    match shown {
        CellShown::Text(value) => cell.child(text(value, palette.text_secondary)),
        CellShown::Empty => cell.child(text(
            Key::MobileShellPropertyEmpty.t(locale).to_owned(),
            palette.text_muted,
        )),
        CellShown::Checkbox(checked) => cell.child(icon(
            if checked {
                icons::CHECKBOX_CHECKED_SOLID
            } else {
                icons::CHECKBOX_UNCHECKED
            },
            20.0,
            if checked {
                palette.accent
            } else {
                palette.text_secondary
            },
        )),
        CellShown::Options(options) => cell.child(
            row_dir(dir)
                .min_w(px(0.0))
                .flex_shrink(1.0)
                .gap(px(4.0))
                .overflow_hidden()
                .children(options.into_iter().map(|(name, color)| {
                    tag_pill(&name, palette.tag_dot_color(Some(&color)), palette, dir)
                        .flex_shrink(0.0)
                })),
        ),
    }
}
