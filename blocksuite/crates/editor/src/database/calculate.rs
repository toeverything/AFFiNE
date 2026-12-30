//! Table footer statistics (`0.27.5` `table/stats`): per-column `Calculate` cells below the rows
//! of the table and of each group, their result formatting, and the statistic menu.

use std::collections::HashSet;

use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseData, DatabaseRow};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::{Key, Locale},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePopoverAnchor, DatabaseViewAction,
    column_ops::ResolvedTableCol,
    render::{DatabasePrim, DbRenderCtx},
};

/// Top-level group in the `Calculate` footer popover (`0.27.5` `core/statistics/`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CalcMenuGroup {
    Count,
    Percent,
    MoreOptions,
}

impl CalcMenuGroup {
    const fn label(self) -> Key {
        match self {
            Self::Count => Key::EditorDatabaseCalcGroupCount,
            Self::Percent => Key::EditorDatabaseCalcGroupPercent,
            Self::MoreOptions => Key::EditorDatabaseCalcGroupMore,
        }
    }

    pub(super) const fn snapshot_key(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::Percent => "percent",
            Self::MoreOptions => "more",
        }
    }

    pub(super) const fn submenu_segment(self) -> &'static str {
        match self {
            Self::Count => "count_menu",
            Self::Percent => "percent_menu",
            Self::MoreOptions => "more_menu",
        }
    }
}

/// Active footer `Calculate` popover state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CalcMenuState {
    pub column_id: String,
    pub group_key: String,
    pub open_group: Option<CalcMenuGroup>,
}

/// Height of one footer statistic row.
pub(super) const CALC_ROW_HEIGHT: f32 = 32.0;
const MENU_ITEM_H: f32 = 30.0;

/// Footer statistics as `(statCalcType, menu label, cell label, numeric columns only)`.
pub const STAT_CALC_TYPES: &[(&str, Key, Option<Key>, bool)] = &[
    ("none", Key::EditorDatabaseCalcNone, None, false),
    (
        "count-all",
        Key::EditorDatabaseCalcCountAll,
        Some(Key::EditorDatabaseCalcFooterAll),
        false,
    ),
    (
        "count-values",
        Key::EditorDatabaseCalcCountValues,
        Some(Key::EditorDatabaseCalcFooterValues),
        false,
    ),
    (
        "count-unique-values",
        Key::EditorDatabaseCalcCountUniqueValues,
        Some(Key::EditorDatabaseCalcFooterUniqueValues),
        false,
    ),
    (
        "count-empty",
        Key::EditorDatabaseCalcCountEmpty,
        Some(Key::EditorDatabaseCalcFooterEmpty),
        false,
    ),
    (
        "count-not-empty",
        Key::EditorDatabaseCalcCountNotEmpty,
        Some(Key::EditorDatabaseCalcFooterNotEmpty),
        false,
    ),
    (
        "percent-empty",
        Key::EditorDatabaseCalcPercentEmpty,
        Some(Key::EditorDatabaseCalcFooterEmpty),
        false,
    ),
    (
        "percent-not-empty",
        Key::EditorDatabaseCalcPercentNotEmpty,
        Some(Key::EditorDatabaseCalcFooterNotEmpty),
        false,
    ),
    (
        "sum",
        Key::EditorDatabaseCalcSum,
        Some(Key::EditorDatabaseCalcSum),
        true,
    ),
    (
        "average",
        Key::EditorDatabaseCalcAverage,
        Some(Key::EditorDatabaseCalcAverage),
        true,
    ),
    (
        "median",
        Key::EditorDatabaseCalcMedian,
        Some(Key::EditorDatabaseCalcMedian),
        true,
    ),
    (
        "min",
        Key::EditorDatabaseCalcMin,
        Some(Key::EditorDatabaseCalcMin),
        true,
    ),
    (
        "max",
        Key::EditorDatabaseCalcMax,
        Some(Key::EditorDatabaseCalcMax),
        true,
    ),
    (
        "range",
        Key::EditorDatabaseCalcRange,
        Some(Key::EditorDatabaseCalcRange),
        true,
    ),
];

pub(super) fn canonical_stat_calc(calc: &str) -> &str {
    match calc {
        "avg" => "average",
        _ => calc,
    }
}

fn stat_labels(calc: &str, col_type: &str) -> Option<(Key, Option<Key>)> {
    if col_type == "checkbox" {
        let unchecked = Some(Key::EditorDatabaseCalcFooterUnchecked);
        let checked = Some(Key::EditorDatabaseCalcFooterChecked);
        match calc {
            "count-empty" => return Some((Key::EditorDatabaseCalcCountUnchecked, unchecked)),
            "count-not-empty" => return Some((Key::EditorDatabaseCalcCountChecked, checked)),
            "percent-empty" => return Some((Key::EditorDatabaseCalcPercentUnchecked, unchecked)),
            "percent-not-empty" => return Some((Key::EditorDatabaseCalcPercentChecked, checked)),
            _ => {}
        }
    }
    STAT_CALC_TYPES
        .iter()
        .find(|(id, ..)| *id == canonical_stat_calc(calc))
        .map(|(_, menu, footer, _)| (*menu, *footer))
}

/// Menu label of the statistic `calc`, or `None` for an unknown `statCalcType`.
pub fn stat_calc_label(calc: &str) -> Option<Key> {
    stat_labels(calc, "").map(|(menu, _)| menu)
}

fn is_numeric_type(col_type: &str) -> bool {
    matches!(col_type, "number" | "progress")
}

#[derive(PartialEq, Eq, Hash)]
enum DistinctValue<'a> {
    Text(&'a str),
    Number(u64),
    Bool(bool),
    Json(String),
}

impl DistinctValue<'_> {
    fn number(value: f64) -> Self {
        Self::Number(if value == 0.0 { 0 } else { value.to_bits() })
    }
}

fn format_js_exact(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        value.to_string()
    }
}

fn trim_decimals(value: f64) -> String {
    let raw = super::format::format_js_fixed_2(value);
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Compute the footer statistic `calc` of `column_id` over `rows`.
pub fn compute_stat(
    calc: &str,
    data: &DatabaseData,
    column_id: &str,
    rows: &[DatabaseRow],
    locale: Locale,
) -> Option<String> {
    let calc = canonical_stat_calc(calc);
    match calc {
        "none" => return None,
        "count-all" => return Some(rows.len().to_string()),
        _ => {}
    }
    let column = data.columns.iter().find(|c| c.id == column_id);
    let col_type = column.map_or("title", |c| c.column_type.as_str());
    let mut key = (String::new(), column_id.to_string());
    let mut non_empty = 0;
    let mut count_values = 0;
    let mut checked = 0;
    let mut distinct = HashSet::new();
    // Only the median needs the values. The other numeric statistics fold as they go.
    let mut numbers = Vec::new();
    let mut number_count = 0_usize;
    let mut sum = -0.0_f64;
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for row in rows {
        key.0.clone_from(&row.row_id);
        let (value_count, value, number) = match col_type {
            "title" => {
                let text = &row.title.plain;
                let present = !text.trim().is_empty();
                (
                    usize::from(present),
                    present.then_some(DistinctValue::Text(text)),
                    None,
                )
            }
            "created-time" => (
                usize::from(row.created_at.is_some()),
                row.created_at
                    .map(|time| DistinctValue::number(time as f64)),
                None,
            ),
            "progress" => {
                let number = data
                    .cells
                    .get(&key)
                    .and_then(DatabaseCellValue::as_f64)
                    .unwrap_or(0.0);
                (1, Some(DistinctValue::number(number)), Some(number))
            }
            _ => match data.cells.get(&key) {
                None | Some(DatabaseCellValue::Null) => (0, None, None),
                Some(value) if is_numeric_type(col_type) => {
                    let number = value.as_f64();
                    (
                        usize::from(number.is_some()),
                        number.map(DistinctValue::number),
                        number,
                    )
                }
                Some(DatabaseCellValue::MultiSelect(items)) => {
                    if calc == "count-unique-values" {
                        distinct.extend(items.iter().map(|item| DistinctValue::Text(item)));
                    }
                    (items.len(), None, None)
                }
                Some(DatabaseCellValue::Bool(value)) => {
                    checked += usize::from(*value);
                    (1, Some(DistinctValue::Bool(*value)), None)
                }
                Some(DatabaseCellValue::RichText(text)) => {
                    let present = !text.plain.trim().is_empty() || !text.delta.is_empty();
                    (
                        usize::from(present),
                        present.then_some(DistinctValue::Text(&text.plain)),
                        None,
                    )
                }
                Some(DatabaseCellValue::Text(text)) => {
                    let present = !text.trim().is_empty();
                    (
                        usize::from(present),
                        present.then_some(DistinctValue::Text(text)),
                        None,
                    )
                }
                Some(DatabaseCellValue::Integer(value)) => {
                    (1, Some(DistinctValue::number(*value as f64)), None)
                }
                Some(DatabaseCellValue::Number(value)) if value.is_finite() => {
                    (1, Some(DistinctValue::number(*value)), None)
                }
                Some(DatabaseCellValue::Json(value)) if !value.is_null() => (
                    1,
                    (calc == "count-unique-values").then(|| DistinctValue::Json(value.to_string())),
                    None,
                ),
                Some(_) => (0, None, None),
            },
        };
        non_empty += usize::from(value_count > 0);
        count_values += value_count;
        if calc == "count-unique-values" {
            distinct.extend(value);
        }
        if let Some(number) = number {
            number_count += 1;
            sum += number;
            min = min.min(number);
            max = max.max(number);
            if calc == "median" {
                numbers.push(number);
            }
        }
    }
    let total = rows.len();
    let present = if col_type == "checkbox" {
        checked
    } else {
        non_empty
    };
    let empty = total - present;
    let percent = |part: usize| {
        if total == 0 {
            String::new()
        } else {
            format!(
                "{}%",
                super::format::format_js_fixed_2((part as f64 / total as f64) * 100.0)
            )
        }
    };
    let numeric_stat = matches!(calc, "sum" | "average" | "median" | "min" | "max" | "range");
    if numeric_stat && is_numeric_type(col_type) && number_count == 0 {
        return Some(Key::EditorDatabaseCalcNone.t(locale).into());
    }
    match calc {
        "count-values" => Some(count_values.to_string()),
        "count-unique-values" => Some(distinct.len().to_string()),
        "count-empty" => Some(empty.to_string()),
        "count-not-empty" => Some(present.to_string()),
        "percent-empty" => Some(percent(empty)),
        "percent-not-empty" => Some(percent(present)),
        "sum" if is_numeric_type(col_type) => Some(trim_decimals(sum)),
        "average" if is_numeric_type(col_type) => Some(trim_decimals(sum / number_count as f64)),
        "median" if is_numeric_type(col_type) => {
            numbers.sort_unstable_by(f64::total_cmp);
            let mid = numbers.len() / 2;
            if numbers.len().is_multiple_of(2) {
                Some(trim_decimals(f64::midpoint(numbers[mid - 1], numbers[mid])))
            } else {
                Some(format_js_exact(numbers[mid]))
            }
        }
        "min" if is_numeric_type(col_type) => Some(format_js_exact(min)),
        "max" if is_numeric_type(col_type) => Some(format_js_exact(max)),
        "range" if is_numeric_type(col_type) => Some(trim_decimals(max - min)),
        _ => None,
    }
}

fn stat_calc_of<'a>(ctx: &'a DbRenderCtx<'_>, column_id: &str) -> &'a str {
    canonical_stat_calc(
        ctx.view
            .columns
            .iter()
            .find(|c| c.id == column_id)
            .and_then(|c| c.stat_calc_type.as_deref())
            .unwrap_or("none"),
    )
}

/// Paint one footer statistic row for `rows` (the whole table or one group `group_key`) at `y`
/// and return its height.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_calc_footer(
    ctx: &DbRenderCtx<'_>,
    cols: &[ResolvedTableCol<'_>],
    ordered_col_indices: &[usize],
    rows: &[DatabaseRow],
    group_key: &str,
    start_x: f32,
    y: f32,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
    popover_anchor: &mut Option<DatabasePopoverAnchor>,
) -> f32 {
    let open = ctx.ui_state.authoring.calc_menu.as_ref();
    let mut x = start_x;
    for &c_idx in ordered_col_indices {
        let col = &cols[c_idx];
        let rect = FlowRect::new(x, y, col.width, CALC_ROW_HEIGHT);
        x += col.width;
        let calc = stat_calc_of(ctx, &col.id);
        let is_open = open.is_some_and(|m| m.column_id == col.id && m.group_key == group_key);
        if is_open {
            prims.push(DatabasePrim::Quad {
                rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 0.0,
                dashed: false,
            });
            *popover_anchor = Some(DatabasePopoverAnchor {
                rect,
                scrolls_x: true,
            });
        }
        let inner_w = (rect.w - 16.0).max(1.0);
        let col_type = ctx
            .data
            .columns
            .iter()
            .find(|c| c.id == col.id)
            .map_or("title", |c| c.column_type.as_str());
        let label = stat_labels(calc, col_type)
            .and_then(|(_, label)| label)
            .map_or("", |label| label.t(ctx.locale));
        match compute_stat(calc, ctx.data, &col.id, rows, ctx.locale) {
            Some(value) => {
                let value_style = InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px + 1.0,
                    500.0,
                    ctx.palette.text_primary,
                );
                let (_, value_layout) =
                    ctx.truncate_text(&value, value_style, inner_w, CALC_ROW_HEIGHT);
                let value_w = value_layout.content_width().ceil();
                let value_x = rect.right() - 8.0 - value_w;
                prims.push(DatabasePrim::Text {
                    x: value_x,
                    y,
                    layout: value_layout,
                    clip: Some(FlowRect::new(rect.x + 8.0, y, inner_w, CALC_ROW_HEIGHT)),
                });
                let label_w = (value_x - rect.x - 14.0).max(0.0);
                if label_w > 12.0 {
                    prims.push(ctx.single_line_clipped(
                        &label.to_uppercase(),
                        InlineStyle::new(
                            FONT_SANS,
                            TYPOGRAPHY.font_xs_px - 1.0,
                            500.0,
                            ctx.palette.text_secondary,
                        ),
                        rect.x + 8.0,
                        y,
                        label_w,
                        CALC_ROW_HEIGHT,
                        InlineAlign::Right,
                    ));
                }
            }
            None if is_open => {
                let icon_sz = 14.0;
                let gap = 3.0;
                let text_w = (inner_w - icon_sz - gap).max(1.0);
                prims.push(ctx.single_line_clipped(
                    Key::EditorDatabaseCalculate.t(ctx.locale),
                    InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_xs_px,
                        400.0,
                        ctx.palette.text_secondary,
                    ),
                    rect.x + 8.0,
                    y,
                    text_w,
                    CALC_ROW_HEIGHT,
                    InlineAlign::Right,
                ));
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(
                        rect.right() - 8.0 - icon_sz,
                        y + (CALC_ROW_HEIGHT - icon_sz) * 0.5,
                        icon_sz,
                        icon_sz,
                    ),
                    icon: IconPaint::from_def(&ui_tokens::icons::ARROW_DOWN_SMALL),
                    color: ctx.palette.text_secondary,
                });
            }
            None => {}
        }
        if !ctx.mobile_readonly {
            authoring_hits.push(DatabaseAuthoringHit {
                rect,
                kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalcMenu {
                    column_id: col.id.clone(),
                    group_key: group_key.to_string(),
                }),
                scrolls_x: true,
            });
        }
    }
    // `column-stats-bar.ts`: the statistics row has no border of its own.
    CALC_ROW_HEIGHT
}

fn column_type_of<'a>(ctx: &'a DbRenderCtx<'_>, column_id: &str) -> &'a str {
    ctx.data
        .columns
        .iter()
        .find(|c| c.id == column_id)
        .map_or("title", |c| c.column_type.as_str())
}

/// Top-level statistic groups offered for `col_type` (`0.27.5` `core/statistics/`).
pub(super) fn calc_groups(col_type: &str) -> &'static [CalcMenuGroup] {
    if is_numeric_type(col_type) {
        &[
            CalcMenuGroup::Count,
            CalcMenuGroup::Percent,
            CalcMenuGroup::MoreOptions,
        ]
    } else {
        &[CalcMenuGroup::Count, CalcMenuGroup::Percent]
    }
}

/// Submenu entries of `group` for `col_type` (`checkbox.ts` omits `count-values` and
/// `count-unique-values`, matching `groups$` in `column-stats-column.ts`).
pub(super) fn calc_group_items(
    col_type: &str,
    group: CalcMenuGroup,
    locale: Locale,
) -> Vec<(&'static str, &'static str)> {
    let ids: &[&str] = match group {
        CalcMenuGroup::Count if col_type == "checkbox" => {
            &["count-all", "count-empty", "count-not-empty"]
        }
        CalcMenuGroup::Count => &[
            "count-all",
            "count-values",
            "count-unique-values",
            "count-empty",
            "count-not-empty",
        ],
        CalcMenuGroup::Percent => &["percent-empty", "percent-not-empty"],
        CalcMenuGroup::MoreOptions if is_numeric_type(col_type) => {
            &["sum", "average", "median", "min", "max", "range"]
        }
        CalcMenuGroup::MoreOptions => &[],
    };
    ids.iter()
        .filter_map(|&id| stat_labels(id, col_type).map(|(label, _)| (id, label.t(locale))))
        .collect()
}

pub(super) fn measure_calc_menu(ctx: &DbRenderCtx<'_>, column_id: &str) -> (f32, f32) {
    let col_type = column_type_of(ctx, column_id);
    let rows = 1 + calc_groups(col_type).len();
    (180.0, rows as f32 * MENU_ITEM_H + 8.0)
}

#[allow(clippy::too_many_arguments)]
fn push_calc_action_row(
    ctx: &DbRenderCtx<'_>,
    column_id: &str,
    id: &str,
    label: &str,
    item: FlowRect,
    selected: bool,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    if selected {
        prims.push(DatabasePrim::Quad {
            rect: item,
            fill: Some(ctx.palette.hover),
            border: None,
            radius: 4.0,
            dashed: false,
        });
    }
    let ink = if selected {
        ctx.palette.brand
    } else {
        ctx.palette.text_primary
    };
    let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink);
    prims.push(ctx.single_line_clipped(
        label,
        style,
        item.x + 8.0,
        item.y,
        (item.w - 36.0).max(1.0),
        MENU_ITEM_H,
        InlineAlign::Left,
    ));
    if selected {
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                item.right() - 24.0,
                item.y + (MENU_ITEM_H - 14.0) * 0.5,
                14.0,
                14.0,
            ),
            icon: IconPaint::from_def(&ui_tokens::icons::DONE),
            color: ctx.palette.icon,
        });
    }
    hits.push(DatabaseAuthoringHit {
        rect: item,
        kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::SetCalc {
            column_id: column_id.to_string(),
            calc: id.to_string(),
        }),
        scrolls_x: false,
    });
}

/// Paint the open grouped `Calculate` menu (and any open group submenu) in screen space.
/// Returns `(submenu_rect, submenu_hit_start)` when a submenu is visible.
pub(super) fn render_calc_menu_at(
    ctx: &DbRenderCtx<'_>,
    menu: &CalcMenuState,
    rect: FlowRect,
    viewport: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> Option<(FlowRect, usize)> {
    prims.push(DatabasePrim::Quad {
        rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let current = stat_calc_of(ctx, &menu.column_id);
    let col_type = column_type_of(ctx, &menu.column_id);
    let none_rect = FlowRect::new(rect.x + 4.0, rect.y + 4.0, rect.w - 8.0, MENU_ITEM_H);
    push_calc_action_row(
        ctx,
        &menu.column_id,
        "none",
        Key::EditorDatabaseCalcNone.t(ctx.locale),
        none_rect,
        current == "none",
        prims,
        hits,
    );

    let mut open_row_y = None;
    for (idx, &group) in calc_groups(col_type).iter().enumerate() {
        let item = FlowRect::new(
            rect.x + 4.0,
            rect.y + 4.0 + (idx + 1) as f32 * MENU_ITEM_H,
            rect.w - 8.0,
            MENU_ITEM_H,
        );
        let is_open = menu.open_group == Some(group);
        if is_open {
            open_row_y = Some(item.y);
            prims.push(DatabasePrim::Quad {
                rect: item,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        let label = group.label().t(ctx.locale);
        let style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            400.0,
            ctx.palette.text_primary,
        );
        prims.push(ctx.single_line_clipped(
            label,
            style,
            item.x + 8.0,
            item.y,
            (item.w - 30.0).max(1.0),
            MENU_ITEM_H,
            InlineAlign::Left,
        ));
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                item.right() - 20.0,
                item.y + (MENU_ITEM_H - 14.0) * 0.5,
                14.0,
                14.0,
            ),
            icon: IconPaint::from_def(&ui_tokens::icons::ARROW_RIGHT_SMALL),
            color: ctx.palette.text_secondary,
        });
        hits.push(DatabaseAuthoringHit {
            rect: item,
            kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalcGroup { group }),
            scrolls_x: false,
        });
    }

    let group = menu.open_group?;
    let row_y = open_row_y?;
    let items = calc_group_items(col_type, group, ctx.locale);
    if items.is_empty() {
        return None;
    }
    let sub_w = 200.0_f32;
    let sub_h = items.len() as f32 * MENU_ITEM_H + 8.0;
    let margin = 8.0_f32;
    let gap = 4.0_f32;
    let min_x = viewport.x + margin;
    let max_x = (viewport.right() - margin - sub_w).max(min_x);
    let right_x = rect.right() + gap;
    let left_x = rect.x - sub_w - gap;
    let fits_right = right_x + sub_w <= viewport.right() - margin;
    let fits_left = left_x >= min_x;
    let sub_x = if ctx.direction.is_rtl() {
        if fits_left {
            left_x
        } else if fits_right {
            right_x
        } else {
            left_x.clamp(min_x, max_x)
        }
    } else if fits_right {
        right_x
    } else if fits_left {
        left_x
    } else {
        right_x.clamp(min_x, max_x)
    };
    let min_y = viewport.y + margin;
    let max_y = (viewport.bottom() - margin - sub_h).max(min_y);
    let sub_y = (row_y - 4.0).clamp(min_y, max_y);
    let sub_rect = FlowRect::new(sub_x.round(), sub_y.round(), sub_w, sub_h);
    let submenu_hit_start = hits.len();

    prims.push(DatabasePrim::Quad {
        rect: sub_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    for (idx, (id, label)) in items.into_iter().enumerate() {
        let item = FlowRect::new(
            sub_rect.x + 4.0,
            sub_rect.y + 4.0 + idx as f32 * MENU_ITEM_H,
            sub_rect.w - 8.0,
            MENU_ITEM_H,
        );
        push_calc_action_row(
            ctx,
            &menu.column_id,
            id,
            label,
            item,
            id == current,
            prims,
            hits,
        );
    }
    Some((sub_rect, submenu_hit_start))
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::read::{DatabaseColumn, RichText};

    use super::*;

    #[test]
    fn compute_stat_covers_statistics_for_number_text_multi_select_and_checkbox_columns() {
        let column = |id: &str, ty: &str| DatabaseColumn {
            id: id.to_string(),
            name: id.to_string(),
            column_type: ty.to_string(),
            data: serde_json::json!({}),
        };
        let row = |id: &str, title: &str| DatabaseRow {
            row_id: id.to_string(),
            title: RichText {
                plain: title.to_string(),
                delta: Vec::new(),
            },
            created_at: None,
        };
        let mut data = DatabaseData {
            columns: vec![
                column("n", "number"),
                column("t", "rich-text"),
                column("m", "multi-select"),
                column("c", "checkbox"),
            ],
            rows: vec![
                row("r1", "A"),
                row("r2", ""),
                row("r3", "C"),
                row("r4", "D"),
            ],
            ..Default::default()
        };
        for (r, n, t, m) in [
            ("r1", Some(1.5), "x", vec!["a", "b"]),
            ("r2", Some(4.0), "", vec![]),
            ("r3", None, "x", vec!["c", "a"]),
            ("r4", Some(-2.0), "z", vec![]),
        ] {
            if let Some(n) = n {
                data.cells
                    .insert((r.into(), "n".into()), DatabaseCellValue::Number(n));
            }
            data.cells
                .insert((r.into(), "t".into()), DatabaseCellValue::Text(t.into()));
            data.cells.insert(
                (r.into(), "m".into()),
                DatabaseCellValue::MultiSelect(m.into_iter().map(String::from).collect()),
            );
        }
        for (row, value) in [("r1", true), ("r2", false), ("r3", false)] {
            data.cells
                .insert((row.into(), "c".into()), DatabaseCellValue::Bool(value));
        }
        let rows = data.rows.clone();
        // (statistic, column, expected)
        let cases = [
            ("none", "n", None),
            ("count-all", "n", Some("4")),
            ("count-values", "n", Some("3")),
            ("count-empty", "n", Some("1")),
            ("count-not-empty", "n", Some("3")),
            ("count-unique-values", "n", Some("3")),
            ("percent-empty", "n", Some("25.00%")),
            ("percent-not-empty", "n", Some("75.00%")),
            ("sum", "n", Some("3.5")),
            ("average", "n", Some("1.17")),
            ("avg", "n", Some("1.17")),
            ("median", "n", Some("1.5")),
            ("range", "n", Some("6")),
            ("min", "n", Some("-2")),
            ("max", "n", Some("4")),
            ("count-values", "t", Some("3")),
            ("count-unique-values", "t", Some("2")),
            ("percent-not-empty", "t", Some("75.00%")),
            ("sum", "t", None),
            ("count-values", "m", Some("4")),
            ("count-unique-values", "m", Some("3")),
            ("count-not-empty", "m", Some("2")),
            ("count-empty", "m", Some("2")),
            ("count-empty", "title", Some("1")),
            ("count-values", "c", Some("3")),
            ("count-unique-values", "c", Some("2")),
            ("count-empty", "c", Some("3")),
            ("count-not-empty", "c", Some("1")),
            ("percent-empty", "c", Some("75.00%")),
            ("percent-not-empty", "c", Some("25.00%")),
        ];
        for (calc, col, expected) in cases {
            let got = compute_stat(calc, &data, col, &rows, Locale::En).map(|s| {
                s.trim_start_matches('\u{2066}')
                    .trim_end_matches('\u{2069}')
                    .to_string()
            });
            assert_eq!(got.as_deref(), expected, "{calc} on {col}");
        }
        assert_eq!(
            compute_stat("percent-empty", &data, "n", &[], Locale::En).as_deref(),
            Some("")
        );
        assert_eq!(
            compute_stat("percent-not-empty", &data, "c", &[], Locale::En).as_deref(),
            Some("")
        );
    }

    #[test]
    fn numeric_statistics_match_collected_values_and_count_all_reads_only_the_row_count() {
        let row = |id: String| DatabaseRow {
            row_id: id,
            title: RichText {
                plain: String::new(),
                delta: Vec::new(),
            },
            created_at: None,
        };
        for (col_type, values) in [
            ("number", vec![]),
            ("number", vec![Some(0.0)]),
            ("number", vec![Some(-0.0), None, Some(0.0)]),
            ("number", vec![Some(0.1), Some(0.2), Some(0.3), None]),
            (
                "number",
                vec![Some(1e15), Some(-3.25), Some(7.0), Some(-1e15)],
            ),
            ("progress", vec![Some(10.0), Some(35.0), None, Some(90.0)]),
        ] {
            let mut data = DatabaseData {
                columns: vec![DatabaseColumn {
                    id: "n".into(),
                    name: "n".into(),
                    column_type: col_type.into(),
                    data: serde_json::json!({}),
                }],
                ..Default::default()
            };
            let rows: Vec<_> = (0..values.len()).map(|i| row(format!("r{i}"))).collect();
            for (row, value) in rows.iter().zip(&values) {
                if let Some(value) = value {
                    data.cells.insert(
                        (row.row_id.clone(), "n".into()),
                        DatabaseCellValue::Number(*value),
                    );
                }
            }
            let numbers: Vec<f64> = if col_type == "progress" {
                values.iter().map(|v| v.unwrap_or(0.0)).collect()
            } else {
                values.iter().flatten().copied().collect()
            };
            let min = numbers.iter().copied().fold(f64::INFINITY, f64::min);
            let max = numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let sum: f64 = numbers.iter().sum();
            let mut sorted = numbers.clone();
            sorted.sort_unstable_by(f64::total_cmp);
            let mid = sorted.len() / 2;
            let reference = |value: f64, exact: bool| {
                if numbers.is_empty() {
                    "None".to_string()
                } else if exact {
                    format_js_exact(value)
                } else {
                    trim_decimals(value)
                }
            };
            let median_str = if sorted.is_empty() {
                "None".to_string()
            } else if sorted.len().is_multiple_of(2) {
                trim_decimals(f64::midpoint(sorted[mid - 1], sorted[mid]))
            } else {
                format_js_exact(sorted[mid])
            };
            for (calc, expected) in [
                ("count-all", values.len().to_string()),
                ("sum", reference(sum, false)),
                ("average", reference(sum / numbers.len() as f64, false)),
                ("median", median_str),
                ("min", reference(min, true)),
                ("max", reference(max, true)),
                ("range", reference(max - min, false)),
            ] {
                assert_eq!(
                    compute_stat(calc, &data, "n", &rows, Locale::En).as_deref(),
                    Some(expected.as_str()),
                    "{calc} on {col_type} {values:?}"
                );
            }
            assert_eq!(
                compute_stat("count-all", &data, "missing", &rows, Locale::En),
                Some(rows.len().to_string())
            );
        }
    }

    #[test]
    fn statistic_labels_use_canonical_wire_keys_and_checkbox_names() {
        let en = |key: Key| key.t(Locale::En);
        assert_eq!(stat_calc_label("avg").map(en), Some("Average"));
        assert_eq!(stat_calc_label("average").map(en), Some("Average"));
        for (id, menu, footer) in [
            ("count-empty", "Count Unchecked", "Unchecked"),
            ("count-not-empty", "Count Checked", "Checked"),
            ("percent-empty", "Percent Unchecked", "Unchecked"),
            ("percent-not-empty", "Percent Checked", "Checked"),
        ] {
            let labels = stat_labels(id, "checkbox").map(|(m, f)| (en(m), f.map(en)));
            assert_eq!(labels, Some((menu, Some(footer))));
        }
    }

    #[test]
    fn grouped_calc_menu_matches_v0275_statistics_per_column_type() {
        assert_eq!(
            calc_groups("title"),
            &[CalcMenuGroup::Count, CalcMenuGroup::Percent]
        );
        assert_eq!(
            calc_groups("checkbox"),
            &[CalcMenuGroup::Count, CalcMenuGroup::Percent]
        );
        for num in ["number", "progress"] {
            assert_eq!(
                calc_groups(num),
                &[
                    CalcMenuGroup::Count,
                    CalcMenuGroup::Percent,
                    CalcMenuGroup::MoreOptions
                ]
            );
        }
        let ids = |col: &str, group: CalcMenuGroup| -> Vec<&str> {
            calc_group_items(col, group, Locale::En)
                .into_iter()
                .map(|(id, _)| id)
                .collect()
        };
        assert_eq!(
            ids("rich-text", CalcMenuGroup::Count),
            vec![
                "count-all",
                "count-values",
                "count-unique-values",
                "count-empty",
                "count-not-empty"
            ]
        );
        assert_eq!(
            ids("checkbox", CalcMenuGroup::Count),
            vec!["count-all", "count-empty", "count-not-empty"]
        );
        assert_eq!(
            ids("checkbox", CalcMenuGroup::Percent),
            vec!["percent-empty", "percent-not-empty"]
        );
        assert_eq!(
            ids("number", CalcMenuGroup::MoreOptions),
            vec!["sum", "average", "median", "min", "max", "range"]
        );
        assert!(ids("rich-text", CalcMenuGroup::MoreOptions).is_empty());
    }

    #[test]
    fn progress_statistics_default_missing_and_null_cells_to_zero() {
        let row = |id: &str| DatabaseRow {
            row_id: id.into(),
            title: RichText {
                plain: String::new(),
                delta: Vec::new(),
            },
            created_at: None,
        };
        let make_db = |col_type: &str, count: usize| DatabaseData {
            columns: vec![DatabaseColumn {
                id: "p".into(),
                name: "p".into(),
                column_type: col_type.into(),
                data: serde_json::json!({}),
            }],
            rows: (0..count).map(|i| row(&format!("r{i}"))).collect(),
            ..Default::default()
        };

        // [10, 35, missing, 90] => [10, 35, 0, 90] across all 13 stats.
        let mut mixed = make_db("progress", 4);
        mixed
            .cells
            .insert(("r0".into(), "p".into()), DatabaseCellValue::Number(10.0));
        mixed
            .cells
            .insert(("r1".into(), "p".into()), DatabaseCellValue::Number(35.0));
        mixed
            .cells
            .insert(("r3".into(), "p".into()), DatabaseCellValue::Number(90.0));
        let mixed_rows = mixed.rows.clone();
        for (calc, expected) in [
            ("count-all", "4"),
            ("count-values", "4"),
            ("count-unique-values", "4"),
            ("count-empty", "0"),
            ("count-not-empty", "4"),
            ("percent-empty", "0.00%"),
            ("percent-not-empty", "100.00%"),
            ("sum", "135"),
            ("average", "33.75"),
            ("median", "22.5"),
            ("min", "0"),
            ("max", "90"),
            ("range", "90"),
        ] {
            assert_eq!(
                compute_stat(calc, &mixed, "p", &mixed_rows, Locale::En).as_deref(),
                Some(expected),
                "mixed progress {calc}"
            );
        }

        // [missing, Null] => all 6 numeric stats are "0" (not "None").
        let mut all_unfilled = make_db("progress", 2);
        all_unfilled
            .cells
            .insert(("r1".into(), "p".into()), DatabaseCellValue::Null);
        let unfilled_rows = all_unfilled.rows.clone();
        for (calc, expected) in [
            ("count-all", "2"),
            ("count-values", "2"),
            ("count-unique-values", "1"),
            ("count-empty", "0"),
            ("count-not-empty", "2"),
            ("percent-empty", "0.00%"),
            ("percent-not-empty", "100.00%"),
            ("sum", "0"),
            ("average", "0"),
            ("median", "0"),
            ("min", "0"),
            ("max", "0"),
            ("range", "0"),
        ] {
            assert_eq!(
                compute_stat(calc, &all_unfilled, "p", &unfilled_rows, Locale::En).as_deref(),
                Some(expected),
                "all-unfilled progress {calc}"
            );
        }

        // Explicit 0, missing, and Null all collapse to unique value 0.
        let mut zero_equiv = make_db("progress", 3);
        zero_equiv
            .cells
            .insert(("r0".into(), "p".into()), DatabaseCellValue::Integer(0));
        zero_equiv
            .cells
            .insert(("r2".into(), "p".into()), DatabaseCellValue::Null);
        let zero_rows = zero_equiv.rows.clone();
        assert_eq!(
            compute_stat(
                "count-unique-values",
                &zero_equiv,
                "p",
                &zero_rows,
                Locale::En
            )
            .as_deref(),
            Some("1")
        );

        // Truly 0 rows (&[]) still returns "None" / "" / "0".
        for (calc, expected) in [
            ("count-all", "0"),
            ("count-values", "0"),
            ("count-unique-values", "0"),
            ("count-empty", "0"),
            ("count-not-empty", "0"),
            ("percent-empty", ""),
            ("percent-not-empty", ""),
            ("sum", "None"),
            ("average", "None"),
            ("median", "None"),
            ("min", "None"),
            ("max", "None"),
            ("range", "None"),
        ] {
            assert_eq!(
                compute_stat(calc, &mixed, "p", &[], Locale::En).as_deref(),
                Some(expected),
                "0-row progress {calc}"
            );
        }

        // Ordinary "number" column keeps missing/Null as empty.
        let mut num_db = make_db("number", 3);
        num_db
            .cells
            .insert(("r0".into(), "p".into()), DatabaseCellValue::Number(10.0));
        num_db
            .cells
            .insert(("r2".into(), "p".into()), DatabaseCellValue::Null);
        let num_rows = num_db.rows.clone();
        assert_eq!(
            compute_stat("count-empty", &num_db, "p", &num_rows, Locale::En).as_deref(),
            Some("2")
        );
        assert_eq!(
            compute_stat("count-not-empty", &num_db, "p", &num_rows, Locale::En).as_deref(),
            Some("1")
        );
        assert_eq!(
            compute_stat("min", &num_db, "p", &num_rows, Locale::En).as_deref(),
            Some("10")
        );
    }

    #[test]
    fn percent_and_progress_stats_match_js_to_fixed_2_half_away_from_zero() {
        for (value, expected) in [
            (0.0, "0.00"),
            (-0.0, "0.00"),
            (0.125, "0.13"),
            (-0.125, "-0.13"),
            (0.375, "0.38"),
            (0.625, "0.63"),
            (0.875, "0.88"),
            (3.125, "3.13"),
            (-3.125, "-3.13"),
            (1.005, "1.00"),
            (2.675, "2.67"),
            (35.855, "35.85"),
        ] {
            assert_eq!(
                super::super::format::format_js_fixed_2(value),
                expected,
                "toFixed(2) for {value}"
            );
        }

        // 1/32 = 3.125% -> JS "3.13%", 31/32 = 96.875% -> JS "96.88%".
        let mut pct_db = DatabaseData {
            columns: vec![DatabaseColumn {
                id: "t".into(),
                name: "t".into(),
                column_type: "rich-text".into(),
                data: serde_json::json!({}),
            }],
            rows: (0..32)
                .map(|i| DatabaseRow {
                    row_id: format!("r{i}"),
                    title: RichText::default(),
                    created_at: None,
                })
                .collect(),
            ..Default::default()
        };
        pct_db.cells.insert(
            ("r0".into(), "t".into()),
            DatabaseCellValue::Text("filled".into()),
        );
        let pct_rows = pct_db.rows.clone();
        assert_eq!(
            compute_stat("percent-not-empty", &pct_db, "t", &pct_rows, Locale::En).as_deref(),
            Some("3.13%")
        );
        assert_eq!(
            compute_stat("percent-empty", &pct_db, "t", &pct_rows, Locale::En).as_deref(),
            Some("96.88%")
        );

        // [1, 0, 0, 0, 0, 0, 0, 0] average = 0.125 -> JS "0.13".
        let mut avg_db = DatabaseData {
            columns: vec![DatabaseColumn {
                id: "p".into(),
                name: "p".into(),
                column_type: "progress".into(),
                data: serde_json::json!({}),
            }],
            rows: (0..8)
                .map(|i| DatabaseRow {
                    row_id: format!("r{i}"),
                    title: RichText::default(),
                    created_at: None,
                })
                .collect(),
            ..Default::default()
        };
        avg_db
            .cells
            .insert(("r0".into(), "p".into()), DatabaseCellValue::Number(1.0));
        let avg_rows = avg_db.rows.clone();
        assert_eq!(
            compute_stat("average", &avg_db, "p", &avg_rows, Locale::En).as_deref(),
            Some("0.13")
        );
    }

    #[test]
    fn number_footer_stats_match_js_plain_format_and_exact_extrema() {
        let make_db = |col_type: &str, col_data: serde_json::Value, vals: &[Option<f64>]| {
            let rows: Vec<_> = (0..vals.len())
                .map(|i| DatabaseRow {
                    row_id: format!("r{i}"),
                    title: RichText::default(),
                    created_at: None,
                })
                .collect();
            let mut db = DatabaseData {
                columns: vec![DatabaseColumn {
                    id: "n".into(),
                    name: "n".into(),
                    column_type: col_type.into(),
                    data: col_data,
                }],
                rows,
                ..Default::default()
            };
            for (i, val) in vals.iter().enumerate() {
                if let Some(v) = val {
                    db.cells
                        .insert((format!("r{i}"), "n".into()), DatabaseCellValue::Number(*v));
                }
            }
            db
        };

        // Formatted number columns (currency, percent, commas, custom decimals) always emit plain
        // JS numbers without `$`, `%`, commas, or bidi isolates.
        for col_data in [
            serde_json::json!({ "format": "currencyUSD", "decimals": 2 }),
            serde_json::json!({ "format": "dollar", "decimals": 2 }),
            serde_json::json!({ "format": "percent", "decimals": 4 }),
            serde_json::json!({ "format": "numberWithCommas", "decimals": 0 }),
            serde_json::json!({ "format": "number", "decimals": 4 }),
        ] {
            let db = make_db(
                "number",
                col_data.clone(),
                &[Some(1234.567), Some(2000.0), Some(0.125)],
            );
            let rows = db.rows.clone();
            for (calc, expected) in [
                ("sum", "3234.69"),
                ("average", "1078.23"),
                ("median", "1234.567"),
                ("min", "0.125"),
                ("max", "2000"),
                ("range", "1999.88"),
            ] {
                assert_eq!(
                    compute_stat(calc, &db, "n", &rows, Locale::En).as_deref(),
                    Some(expected),
                    "{calc} for {col_data}"
                );
            }
        }

        // Odd count with >2 decimals: min/max/odd-median keep exact value; sum/avg/range round to 2dp.
        for col_type in ["number", "progress"] {
            let odd = make_db(
                col_type,
                serde_json::json!({}),
                &[Some(1.2345), Some(3.45678), Some(0.005)],
            );
            let rows = odd.rows.clone();
            for (calc, expected) in [
                ("sum", "4.7"),
                ("average", "1.57"),
                ("median", "1.2345"),
                ("min", "0.005"),
                ("max", "3.45678"),
                ("range", "3.45"),
            ] {
                assert_eq!(
                    compute_stat(calc, &odd, "n", &rows, Locale::En).as_deref(),
                    Some(expected),
                    "odd {col_type} {calc}"
                );
            }
        }

        // Even count: median averages the two middle values with toFixed(2), while min/max stay exact.
        let even = make_db(
            "number",
            serde_json::json!({}),
            &[Some(1.2345), Some(1.2349)],
        );
        let even_rows = even.rows.clone();
        assert_eq!(
            compute_stat("median", &even, "n", &even_rows, Locale::En).as_deref(),
            Some("1.23")
        );
        assert_eq!(
            compute_stat("min", &even, "n", &even_rows, Locale::En).as_deref(),
            Some("1.2345")
        );
        assert_eq!(
            compute_stat("max", &even, "n", &even_rows, Locale::En).as_deref(),
            Some("1.2349")
        );

        // -0.0 normalizes to "0" across all 6 numeric stats; all-null returns "None".
        let neg_zero = make_db("number", serde_json::json!({}), &[Some(-0.0)]);
        let nz_rows = neg_zero.rows.clone();
        for calc in ["sum", "average", "median", "min", "max", "range"] {
            assert_eq!(
                compute_stat(calc, &neg_zero, "n", &nz_rows, Locale::En).as_deref(),
                Some("0"),
                "-0.0 {calc}"
            );
        }
        let all_null = make_db(
            "number",
            serde_json::json!({ "format": "currencyUSD" }),
            &[None, None],
        );
        let null_rows = all_null.rows.clone();
        for calc in ["sum", "average", "median", "min", "max", "range"] {
            assert_eq!(
                compute_stat(calc, &all_null, "n", &null_rows, Locale::En).as_deref(),
                Some("None"),
                "all-null {calc}"
            );
        }
    }
}
