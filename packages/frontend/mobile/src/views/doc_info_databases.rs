//! Rows of `affine:database` blocks that link to the document of `Doc Info`, as `0.27.5`
//! `DocDatabaseBacklinkInfo` shows them: a section for each row with the database name, the
//! document of the database, and, once expanded, the cells of the row.

use affine_i18n::Key;
use std::{cell::Cell, rc::Rc};

use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseColumn};
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, canvas, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use crate::{
    locale_format,
    state::{CellEditor, MobileAppState, PropertyEdit},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    doc_card::tag_pill,
    doc_info_editors::{render_date_picker, render_property_field_row},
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

/// Width of the track of a `progress` cell, and of its border.
const PROGRESS_TRACK_W: f32 = 96.0;
const BORDER_W: f32 = 1.0;

/// The sections of the database rows, with `top` the content offset of the first on entry and
/// of the bottom of the last on return. A writer of the document of `Doc Info` and of the
/// document of a row edits the cells of the row in place.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_database_backlinks(
    state: &MobileAppState,
    accepts_input: bool,
    visible: &dyn Fn(f32) -> bool,
    top: &mut f32,
    text_focus: (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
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
                let t = this.now_ms(cx);
                this.commit_doc_property_field(t);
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
                this.commit_doc_property_field(t);
                this.state.activate_doc_info_database_doc(index, t);
                cx.notify();
            }));
        }
        *top += ROW_H;
        let mut group = group_box(palette).child(header).child(doc);
        if open {
            let writable = accepts_input && state.can_edit_database_row(row);
            let key = row.key();
            for (column, value) in &row.cells {
                let id = doc_info_database_cell_id(index, &column.id);
                let name = database_column_name(column, locale);
                let editor = match &info.editing {
                    Some(PropertyEdit::Cell { cell, editor })
                        if writable && cell.row == key && cell.column == column.id =>
                    {
                        Some(editor)
                    }
                    _ => None,
                };
                if editor == Some(&CellEditor::Field) {
                    state
                        .page_session
                        .property_field_span
                        .set(Some((*top, *top + ROW_H)));
                    let row = render_property_field_row(
                        state,
                        (id, database_column_icon(&column.column_type), &name),
                        visible(*top),
                        text_focus,
                        palette,
                        dir,
                        locale,
                        a11y_bounds,
                        window,
                        cx,
                    )
                    .ps(px(28.0), dir)
                    .border_t(px(BORDER))
                    .border_color(palette.border);
                    group = group.child(row);
                    *top += ROW_H;
                    continue;
                }
                let shown = database_cell_shown(column, value, state.utc_offset_minutes);
                let mut cell = info_row_frame(id, dir, visible(*top), Some(a11y_bounds))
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
                if column.column_type == "progress" {
                    let percent = value.as_i64().unwrap_or(0);
                    let target = writable.then(|| (index, column.id.clone()));
                    cell = cell.child(progress_bar(
                        (index, &column.id, percent),
                        target,
                        palette,
                        dir,
                        cx,
                    ));
                } else {
                    cell = cell_value(cell, shown, palette, dir, locale);
                    if writable {
                        let column_id = column.id.clone();
                        cell = cell.on_click(cx.listener(move |this, _, _, cx| {
                            let t = this.now_ms(cx);
                            this.tap_database_cell_action(index, &column_id, t);
                            cx.notify();
                        }));
                    }
                }
                group = group.child(cell);
                *top += ROW_H;
                match editor {
                    Some(CellEditor::Date { month }) => {
                        let selected = value
                            .as_f64()
                            .map(|ms| format_local_ms(ms as i64, state.utc_offset_minutes))
                            .and_then(|local| local.get(..10).map(str::to_owned))
                            .unwrap_or_default();
                        group = group.children(render_date_picker(
                            state,
                            (month, &selected, false),
                            accepts_input,
                            visible,
                            top,
                            palette,
                            dir,
                            a11y_bounds,
                            cx,
                        ));
                    }
                    Some(CellEditor::Options) => {
                        group = group.children(option_rows(
                            (index, column, value),
                            visible,
                            top,
                            palette,
                            dir,
                            a11y_bounds,
                            cx,
                        ));
                    }
                    _ => {}
                }
            }
        }
        *top += BORDER;
        sections.push(group.into_any_element());
    }
    sections
}

/// Accessibility ID of option `option` in the option list of cell `column_id` of database row
/// `index`.
pub(crate) fn doc_info_database_option_id(index: usize, column_id: &str, option: &str) -> String {
    format!(
        "{}.option.{option}",
        doc_info_database_cell_id(index, column_id)
    )
}

/// The option list of a `select` or `multi-select` cell below its row: each option with a
/// check on the selected ones. A tap picks an option.
fn option_rows(
    (index, column, value): (usize, &DatabaseColumn, &DatabaseCellValue),
    visible: &dyn Fn(f32) -> bool,
    top: &mut f32,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> Vec<ui::AnyElement> {
    let selected = value.as_string_list();
    let mut rows = Vec::new();
    for option in column.select_options() {
        let checked = selected.contains(&option.id);
        let id = doc_info_database_option_id(index, &column.id, &option.id);
        let row = info_row_frame(id, dir, visible(*top), Some(a11y_bounds))
            .ps(px(46.0), dir)
            .border_t(px(BORDER))
            .border_color(palette.border)
            .child(row_dir(dir).flex_1().min_w(px(0.0)).child(tag_pill(
                &option.value,
                palette.tag_dot_color(Some(&option.color)),
                palette,
                dir,
            )))
            .when(checked, |row| {
                row.child(icon(icons::DONE, 18.0, palette.accent))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.pick_database_option_action(&option.id, t);
                cx.notify();
            }));
        rows.push(row.into_any_element());
        *top += ROW_H;
    }
    rows
}

/// The bar and the percent of a `progress` cell, as `0.27.5` `ProgressCell` draws them, filled
/// from the start edge of the locale. With `target`, a tap on the track's 44pt hit target sets
/// the percent at the tapped point; the gap and percent beside it take no tap.
fn progress_bar(
    (index, column_id, percent): (usize, &str, i64),
    target: Option<(usize, String)>,
    palette: MobilePalette,
    dir: Direction,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let rtl = dir == Direction::Rtl;
    let percent = percent.clamp(0, 100);
    let bounds = Rc::new(Cell::new(None));
    let measure = {
        let bounds = bounds.clone();
        canvas(move |frame, _, _| bounds.set(Some(frame)), |_, (), _, _| {})
            .absolute()
            .inset_0()
    };
    // The fill is the first flex child, so it starts at the start edge of the locale, and it
    // spans the inner width of the track inside its border.
    let inner = PROGRESS_TRACK_W - 2.0 * BORDER_W;
    let track = row_dir(dir)
        .w(px(PROGRESS_TRACK_W))
        .h(px(8.0))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .overflow_hidden()
        .bg(palette.bg_pill)
        .border_1()
        .border_color(palette.border)
        .when(percent > 0, |track| {
            track.child(
                div()
                    .h(px(8.0 - 2.0 * BORDER_W))
                    .w(px((inner * percent as f32 / 100.0).max(4.0)))
                    .flex_shrink(0.0)
                    .rounded(px(4.0))
                    .bg(if percent >= 100 {
                        palette.progress_complete
                    } else {
                        palette.progress_fill
                    }),
            )
        });
    let mut hit_target = div()
        .id(format!(
            "{}.progress",
            doc_info_database_cell_id(index, column_id)
        ))
        .relative()
        .w(px(PROGRESS_TRACK_W))
        .h(px(ROW_H))
        .flex()
        .items_center()
        .flex_shrink(0.0)
        .child(track)
        .child(measure);
    if let Some((index, column_id)) = target {
        hit_target =
            hit_target.on_click(cx.listener(move |this, event: &ui::ClickEvent, _, cx| {
                let Some(frame) = bounds.get() else {
                    return;
                };
                let width = f32::from(frame.size.width);
                let x = f32::from(event.position().x - frame.origin.x);
                if width <= 0.0 || !(0.0..=width).contains(&x) {
                    return;
                }
                let x = if rtl { width - x } else { x };
                let next = ((x / width) * 100.0).round() as i64;
                let t = this.now_ms(cx);
                this.set_database_progress_action(index, &column_id, next, t);
                cx.notify();
            }));
    }
    row_dir(dir)
        .flex_shrink(0.0)
        .gap(px(8.0))
        .h(px(ROW_H))
        .child(hit_target)
        .child(
            div()
                .w(px(36.0))
                .flex_shrink(0.0)
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(format!("{percent}%")),
        )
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
                palette.checkbox_checked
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

#[cfg(test)]
mod tests {
    use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        seed_showcase_database_backlink, seed_showcase_state, state::MobileSheet,
        views::palette_for,
    };

    #[test]
    fn database_progress_bar_paints_complete_green_and_partial_fill() {
        let cell_id = doc_info_database_cell_id(0, "col-progress");
        let palette = palette_for(ThemeMode::Light);
        let complete = [0x44_u8, 0xb9, 0x31];
        let partial_rgba = ui::Rgba::from(palette.progress_fill);
        let partial = [
            (partial_rgba.r * 255.0).round() as u8,
            (partial_rgba.g * 255.0).round() as u8,
            (partial_rgba.b * 255.0).round() as u8,
        ];
        let near = |pixel: [u8; 4], target: [u8; 3]| {
            pixel[..3]
                .iter()
                .zip(target)
                .all(|(a, b)| a.abs_diff(b) <= 2)
        };

        for (percent, expected, unexpected) in [(100, complete, partial), (50, partial, complete)] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            seed_showcase_database_backlink(&mut state, "doc-sync", "doc-arch").unwrap();
            state.open_document("doc-arch", 0.0);
            state.open_sheet(MobileSheet::DocInfo, 0.0);
            state.settle_animations(1_000.0);
            assert!(state.toggle_doc_info_database_row(0));
            let platform = HeadlessPlatform::new(390, 1400, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|cx| {
                crate::register_mobile_fonts(cx).unwrap();
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap()
            });
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                shell
                    .update(cx, |view, _, cx| {
                        assert!(view.set_database_progress_action(
                            0,
                            "col-progress",
                            percent,
                            1_000.0
                        ));
                        cx.notify();
                    })
                    .unwrap();
            });
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            let (expected_hits, unexpected_hits) = app.update(|cx| {
                shell
                    .update(cx, |view, window, _| {
                        let bounds = view.published_a11y_tree.nodes[&cell_id].bounds;
                        let image = window.render_to_image().unwrap();
                        let x0 = (bounds.x.floor().max(0.0) as u32).min(image.width());
                        let x1 =
                            ((bounds.x + bounds.width).ceil().max(0.0) as u32).min(image.width());
                        let y0 = (bounds.y.floor().max(0.0) as u32).min(image.height());
                        let y1 =
                            ((bounds.y + bounds.height).ceil().max(0.0) as u32).min(image.height());
                        let (mut expected_hits, mut unexpected_hits) = (0usize, 0usize);
                        for y in y0..y1 {
                            for x in x0..x1 {
                                let p = image.get_pixel(x, y).0;
                                if near(p, expected) {
                                    expected_hits += 1;
                                }
                                if near(p, unexpected) {
                                    unexpected_hits += 1;
                                }
                            }
                        }
                        (expected_hits, unexpected_hits)
                    })
                    .unwrap()
            });
            assert!(
                expected_hits >= 20,
                "percent={percent}: expected {expected:?} in progress bar, got {expected_hits} pixels"
            );
            assert_eq!(
                unexpected_hits, 0,
                "percent={percent}: unexpected color {unexpected:?} appeared {unexpected_hits} times"
            );
        }
    }
}
