//! Screen-space column header action menu popover and Table select tag pill rendering.

use blocksuite_playground_doc::read::{
    DatabaseCellValue, DatabaseData, DatabaseView, DatabaseViewMode,
};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    COLUMN_TYPES, ColumnAction, ColumnMenuState, DatabaseAuthoringHit, DatabaseAuthoringHitKind,
    DatabasePrim, DbRenderCtx, NumberFormat, SelectColumnStyleCache, column_icon_name,
    column_type_label, for_each_select_cell_id, resolve_visible_columns,
};

struct ColumnMenuRow {
    group: u8,
    tag: &'static str,
    label: Key,
    hit_kind: DatabaseAuthoringHitKind,
    is_danger: bool,
}

fn active_table_view<'a>(
    view: Option<&'a DatabaseView>,
    data: &'a DatabaseData,
) -> Option<&'a DatabaseView> {
    view.or_else(|| {
        data.views
            .iter()
            .find(|v| v.mode == DatabaseViewMode::Table)
    })
    .or_else(|| data.views.first())
}

fn column_menu_rows(
    view: Option<&DatabaseView>,
    data: &DatabaseData,
    menu: &ColumnMenuState,
) -> (bool, Vec<ColumnMenuRow>) {
    let col = data.columns.iter().find(|c| c.id == menu.column_id);
    let is_title = col.is_some_and(|c| c.column_type == "title") || menu.column_id == "title";
    let (is_first, is_last) = active_table_view(view, data).map_or((false, false), |v| {
        let visible = resolve_visible_columns(v, data);
        let pos = visible.iter().position(|c| c.id == menu.column_id);
        (
            pos == Some(0),
            pos.is_some_and(|idx| idx + 1 == visible.len()),
        )
    });
    let mut rows = Vec::new();
    let push = |rows: &mut Vec<ColumnMenuRow>,
                group: u8,
                tag: &'static str,
                label: Key,
                hit_kind: DatabaseAuthoringHitKind,
                is_danger: bool| {
        rows.push(ColumnMenuRow {
            group,
            tag,
            label,
            hit_kind,
            is_danger,
        });
    };

    if !is_title {
        push(
            &mut rows,
            1,
            "ToggleTypeSubmenu",
            Key::EditorDatabaseColumnMenuKind,
            DatabaseAuthoringHitKind::ColumnMenuToggleTypeSubmenu,
            false,
        );
        if col.is_some_and(|c| c.column_type == "number") {
            push(
                &mut rows,
                1,
                "NumberFormat",
                Key::EditorDatabaseColumnMenuNumberFormat,
                DatabaseAuthoringHitKind::ColumnAction(ColumnAction::ToggleNumberFormat),
                false,
            );
        }
        push(
            &mut rows,
            2,
            "Hide",
            Key::EditorDatabaseColumnMenuHide,
            DatabaseAuthoringHitKind::ColumnMenuHide {
                column_id: menu.column_id.clone(),
            },
            false,
        );
    }
    for (tag, label, action) in [
        ("Filter", Key::EditorCommonFilter, ColumnAction::Filter),
        (
            "SortAsc",
            Key::EditorDatabaseColumnMenuSortAscending,
            ColumnAction::Sort { descending: false },
        ),
        (
            "SortDesc",
            Key::EditorDatabaseColumnMenuSortDescending,
            ColumnAction::Sort { descending: true },
        ),
    ] {
        push(
            &mut rows,
            3,
            tag,
            label,
            DatabaseAuthoringHitKind::ColumnAction(action),
            false,
        );
    }
    push(
        &mut rows,
        4,
        "InsertLeft",
        Key::EditorDatabaseColumnMenuInsertLeft,
        DatabaseAuthoringHitKind::ColumnMenuInsertLeft {
            column_id: menu.column_id.clone(),
        },
        false,
    );
    push(
        &mut rows,
        4,
        "InsertRight",
        Key::EditorDatabaseColumnMenuInsertRight,
        DatabaseAuthoringHitKind::ColumnMenuInsertRight {
            column_id: menu.column_id.clone(),
        },
        false,
    );
    if !is_first {
        push(
            &mut rows,
            4,
            "MoveLeft",
            Key::EditorDatabaseColumnMenuMoveLeft,
            DatabaseAuthoringHitKind::ColumnMenuMoveLeft {
                column_id: menu.column_id.clone(),
            },
            false,
        );
    }
    if !is_last {
        push(
            &mut rows,
            4,
            "MoveRight",
            Key::EditorDatabaseColumnMenuMoveRight,
            DatabaseAuthoringHitKind::ColumnMenuMoveRight {
                column_id: menu.column_id.clone(),
            },
            false,
        );
    }
    if !is_title {
        push(
            &mut rows,
            5,
            "Duplicate",
            Key::EditorCommonDuplicate,
            DatabaseAuthoringHitKind::ColumnAction(ColumnAction::Duplicate),
            false,
        );
        push(
            &mut rows,
            5,
            "Delete",
            Key::EditorCommonDelete,
            DatabaseAuthoringHitKind::ColumnMenuDelete {
                column_id: menu.column_id.clone(),
            },
            true,
        );
    }
    (is_title, rows)
}

const COLUMN_MENU_PAD: f32 = 6.0;
const COLUMN_MENU_INPUT_H: f32 = 28.0;
const COLUMN_MENU_ROW_HEIGHT: f32 = 28.0;
const COLUMN_MENU_DIVIDER_GAP: f32 = 8.0;
const COLUMN_MENU_FIXED_HEIGHT: f32 =
    COLUMN_MENU_PAD * 2.0 + COLUMN_MENU_INPUT_H + COLUMN_MENU_DIVIDER_GAP;

fn column_menu_layout_count(
    rows: &[ColumnMenuRow],
    skip: usize,
    available_h: f32,
    touch: bool,
) -> (usize, f32) {
    let mut y = COLUMN_MENU_PAD + COLUMN_MENU_INPUT_H + COLUMN_MENU_DIVIDER_GAP;
    let mut prev_group = None;
    let mut count = 0usize;
    for row in rows.iter().skip(skip) {
        let gap = if !touch && prev_group.is_some_and(|g| g != row.group) {
            COLUMN_MENU_DIVIDER_GAP
        } else {
            0.0
        };
        let next_y = y + gap + COLUMN_MENU_ROW_HEIGHT;
        if count > 0 && next_y + COLUMN_MENU_PAD > available_h + 0.01 {
            break;
        }
        if next_y + COLUMN_MENU_PAD > available_h + 0.01 {
            return (
                0,
                available_h.max(COLUMN_MENU_FIXED_HEIGHT).min(available_h),
            );
        }
        y = next_y;
        prev_group = Some(row.group);
        count += 1;
    }
    (count, (y + COLUMN_MENU_PAD).min(available_h))
}

fn column_menu_max_skip(rows: &[ColumnMenuRow], height: f32, touch: bool) -> usize {
    let body_budget = (height - COLUMN_MENU_FIXED_HEIGHT).max(0.0);
    let mut used = 0.0_f32;
    let mut next_group = None;
    let mut tail_count = 0usize;
    for row in rows.iter().rev() {
        let gap = if !touch && next_group.is_some_and(|g| g != row.group) {
            COLUMN_MENU_DIVIDER_GAP
        } else {
            0.0
        };
        let next_used = used + gap + COLUMN_MENU_ROW_HEIGHT;
        if next_used > body_budget + 0.01 {
            break;
        }
        used = next_used;
        next_group = Some(row.group);
        tail_count += 1;
    }
    rows.len()
        .saturating_sub(tail_count.max(usize::from(!rows.is_empty())))
}

pub(in crate::database) fn measure_column_menu_size(
    view: &DatabaseView,
    data: &DatabaseData,
    menu: &ColumnMenuState,
    viewport_height: f32,
    touch: bool,
) -> (f32, f32) {
    let (_, rows) = column_menu_rows(Some(view), data, menu);
    let available = (viewport_height - 16.0).max(1.0);
    let (_, height) = column_menu_layout_count(&rows, 0, available, touch);
    (216.0, height.min(available))
}

pub fn column_menu_scroll_limit(
    data: &DatabaseData,
    active_view_id: Option<&str>,
    menu: &ColumnMenuState,
    height: f32,
    touch: bool,
) -> f32 {
    let view = super::active_render_view(data, active_view_id);
    let (_, rows) = column_menu_rows(view, data, menu);
    column_menu_max_skip(&rows, height, touch) as f32 * COLUMN_MENU_ROW_HEIGHT
}

/// Render the column header action menu (and optional type-picker submenu) at `menu_rect` in
/// screen space. Returns the screen-space rect of the rename text input box.
pub(in crate::database) fn render_column_menu_at(
    ctx: &DbRenderCtx<'_>,
    menu: &ColumnMenuState,
    menu_rect: FlowRect,
    viewport: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> (FlowRect, Option<(FlowRect, usize)>) {
    let col = ctx.data.columns.iter().find(|c| c.id == menu.column_id);
    let touch = ctx.form_factor.is_touch_form_factor();
    let (is_title, rows) = column_menu_rows(Some(ctx.view), ctx.data, menu);
    let current_type = col.map_or(if is_title { "title" } else { "rich-text" }, |c| {
        c.column_type.as_str()
    });

    let pad = COLUMN_MENU_PAD;
    let row_h = COLUMN_MENU_ROW_HEIGHT;
    let input_h = COLUMN_MENU_INPUT_H;
    let icon_box_size = input_h;

    prims.push(DatabasePrim::Quad {
        rect: menu_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });

    // Type icon box immediately left of the rename input (BlockSuite property-menu.ts inputConfig).
    let icon_box_rect = FlowRect::new(
        menu_rect.x + pad,
        menu_rect.y + pad,
        icon_box_size,
        icon_box_size,
    );
    prims.push(DatabasePrim::Quad {
        rect: icon_box_rect,
        fill: Some(ctx.palette.background_secondary),
        border: Some(ctx.palette.border),
        radius: 4.0,
        dashed: false,
    });
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(icon_box_rect.x + 6.0, icon_box_rect.y + 6.0, 16.0, 16.0),
        icon: IconPaint::named(column_icon_name(current_type)),
        color: ctx.palette.icon,
    });

    // Rename text box at top of menu (text + caret painted live by InlineBoxPaint).
    let input_rect = FlowRect::new(
        icon_box_rect.right() + 4.0,
        menu_rect.y + pad,
        (menu_rect.w - 2.0 * pad - icon_box_size - 4.0).max(1.0),
        input_h,
    );
    prims.push(DatabasePrim::Quad {
        rect: input_rect,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.brand),
        radius: 4.0,
        dashed: false,
    });
    if menu.rename_draft.is_empty() {
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseColumnMenuNamePlaceholder.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                500.0,
                ctx.palette.placeholder,
            ),
            input_rect.x + 8.0,
            input_rect.y,
            (input_rect.w - 16.0).max(1.0),
            input_h,
            InlineAlign::Left,
        ));
    }
    hits.push(DatabaseAuthoringHit {
        rect: input_rect,
        kind: DatabaseAuthoringHitKind::ColumnMenuRenameInput,
        scrolls_x: false,
    });

    let push_divider = |prims: &mut Vec<DatabasePrim>, div_y: f32| {
        if !touch {
            prims.push(DatabasePrim::Quad {
                rect: FlowRect::new(
                    menu_rect.x + pad,
                    div_y,
                    (menu_rect.w - 2.0 * pad).max(1.0),
                    1.0,
                ),
                fill: Some(ctx.palette.border),
                border: None,
                radius: 0.0,
                dashed: false,
            });
        }
    };

    let div_y = input_rect.bottom() + 4.0;
    push_divider(prims, div_y);

    let mut ry = div_y + 4.0;
    let mut submenu_y = None;
    let max_skip = column_menu_max_skip(&rows, menu_rect.h, touch);
    let skip = ((ctx.ui_state.authoring.toolbar_scroll_y / row_h).floor() as usize).min(max_skip);
    let (visible, _) = column_menu_layout_count(&rows, skip, menu_rect.h, touch);
    let mut prev_group = None;
    for row in rows.into_iter().skip(skip).take(visible) {
        if prev_group.is_some_and(|g| g != row.group) && !touch {
            push_divider(prims, ry + 4.0);
            ry += COLUMN_MENU_DIVIDER_GAP;
        }
        prev_group = Some(row.group);
        let tag = row.tag;
        let label = row.label;
        let hit_kind = row.hit_kind;
        let is_danger = row.is_danger;
        let row_rect = FlowRect::new(
            menu_rect.x + pad,
            ry,
            (menu_rect.w - 2.0 * pad).max(1.0),
            row_h,
        );
        if (tag == "ToggleTypeSubmenu" && menu.type_submenu_open)
            || (tag == "NumberFormat" && ctx.ui_state.authoring.number_format_open)
        {
            submenu_y = Some(ry);
            prims.push(DatabasePrim::Quad {
                rect: row_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        let icon = match tag {
            "ToggleTypeSubmenu" | "NumberFormat" => None,
            "InsertLeft" => Some(IconPaint::from_def(&ui_tokens::icons::INSERT_LEFT)),
            "InsertRight" => Some(IconPaint::from_def(&ui_tokens::icons::INSERT_RIGHT)),
            "MoveLeft" => Some(IconPaint::from_def(&ui_tokens::icons::MOVE_LEFT)),
            "MoveRight" => Some(IconPaint::from_def(&ui_tokens::icons::MOVE_RIGHT)),
            "Duplicate" => Some(IconPaint::from_def(&ui_tokens::icons::DUPLICATE)),
            "Filter" => Some(IconPaint::from_def(&ui_tokens::icons::FILTER)),
            "SortAsc" | "SortDesc" => Some(IconPaint::from_def(&ui_tokens::icons::SORT)),
            "Hide" => Some(IconPaint::from_def(&ui_tokens::icons::VIEW)),
            "Delete" => Some(IconPaint::from_def(&ui_tokens::icons::DELETE)),
            _ => Some(IconPaint::from_def(&ui_tokens::icons::SQUARE)),
        };
        let (bg, icon_color, ink) = ctx.menu_item_colors(row_rect, is_danger);
        if let Some(fill) = bg {
            prims.push(DatabasePrim::Quad {
                rect: row_rect,
                fill: Some(fill),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        let text_x = if let Some(icon) = icon {
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(row_rect.x + 6.0, row_rect.y + 7.0, 14.0, 14.0),
                icon,
                color: icon_color,
            });
            row_rect.x + 26.0
        } else {
            row_rect.x + 6.0
        };
        let label_w = if tag == "ToggleTypeSubmenu" {
            54.0_f32.min((row_rect.right() - text_x - 24.0).max(1.0))
        } else {
            let label_right_reserve = if tag == "NumberFormat" { 24.0 } else { 6.0 };
            (row_rect.right() - text_x - label_right_reserve).max(1.0)
        };
        prims.push(ctx.single_line_clipped(
            label.t(ctx.locale),
            InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink),
            text_x,
            row_rect.y,
            label_w,
            row_h,
            InlineAlign::Left,
        ));
        if matches!(tag, "NumberFormat" | "ToggleTypeSubmenu") {
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(
                    row_rect.right() - 16.0,
                    row_rect.y + (row_h - 14.0) * 0.5,
                    14.0,
                    14.0,
                ),
                icon: IconPaint::from_def(&ui_tokens::icons::ARROW_RIGHT_SMALL),
                color: ctx.palette.text_secondary,
            });
        }
        if tag == "ToggleTypeSubmenu" {
            let type_text = column_type_label(current_type).t(ctx.locale);
            let max_type_w = (row_rect.w - 118.0).max(1.0);
            let layout = ctx.truncate_text_layout(
                type_text,
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    500.0,
                    ctx.palette.text_secondary,
                ),
                max_type_w,
                row_h,
            );
            let text_w = layout.content_width().min(max_type_w);
            let postfix_x = row_rect.right() - 20.0 - text_w;
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(postfix_x - 18.0, row_rect.y + 7.0, 14.0, 14.0),
                icon: IconPaint::named(column_icon_name(current_type)),
                color: ctx.palette.text_secondary,
            });
            prims.push(DatabasePrim::Text {
                x: postfix_x,
                y: row_rect.y,
                layout,
                clip: Some(FlowRect::new(postfix_x, row_rect.y, text_w.max(1.0), row_h)),
            });
        }
        hits.push(DatabaseAuthoringHit {
            rect: row_rect,
            kind: hit_kind,
            scrolls_x: false,
        });
        ry += row_h;
    }

    let mut submenu_rect = None;
    let format_open = current_type == "number" && ctx.ui_state.authoring.number_format_open;
    if let Some(submenu_y) = submenu_y
        && (format_open || (menu.type_submenu_open && !is_title))
    {
        let sub_w = 172.0_f32;
        let items: Vec<_> = if format_open {
            let selected = ctx
                .data
                .columns
                .iter()
                .find(|col| col.id == menu.column_id)
                .and_then(|col| col.data.get("format"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("number");
            NumberFormat::ALL
                .into_iter()
                .map(|(format, label, symbol)| {
                    (
                        label,
                        symbol,
                        format.wire() == selected,
                        DatabaseAuthoringHitKind::ColumnAction(ColumnAction::SetNumberFormat(
                            format,
                        )),
                    )
                })
                .collect()
        } else {
            COLUMN_TYPES
                .iter()
                .copied()
                .filter(|(id, _)| *id != "title")
                .map(|(type_id, label)| {
                    (
                        label,
                        column_icon_name(type_id),
                        type_id == current_type,
                        DatabaseAuthoringHitKind::ColumnMenuSelectType {
                            column_id: menu.column_id.clone(),
                            target_type: type_id.to_string(),
                        },
                    )
                })
                .collect()
        };
        let title_h = if format_open { 0.0 } else { 24.0 };
        let sub_h = pad * 2.0 + title_h + items.len() as f32 * 26.0;
        let right_x = menu_rect.right() + 4.0;
        let left_x = menu_rect.x - sub_w - 4.0;
        let (sub_x, sub_top) = if right_x + sub_w <= viewport.right() - 8.0 {
            (right_x, submenu_y - 2.0)
        } else if left_x >= viewport.x + 8.0 {
            (left_x, submenu_y - 2.0)
        } else {
            (viewport.x + 8.0, menu_rect.bottom() - sub_h)
        };
        let sub_y = sub_top
            .min((viewport.bottom() - 8.0 - sub_h).max(viewport.y + 8.0))
            .max(viewport.y + 8.0);
        let sub_rect = FlowRect::new(sub_x, sub_y, sub_w, sub_h);
        submenu_rect = Some((sub_rect, hits.len()));
        prims.push(DatabasePrim::Quad {
            rect: sub_rect,
            fill: Some(ctx.palette.panel),
            border: Some(ctx.palette.border),
            radius: 8.0,
            dashed: false,
        });
        let mut sy = sub_rect.y + pad;
        if !format_open {
            prims.push(ctx.single_line_clipped(
                Key::EditorDatabaseColumnMenuPropertyType.t(ctx.locale),
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    500.0,
                    ctx.palette.text_secondary,
                ),
                sub_rect.x + pad + 6.0,
                sy,
                (sub_w - 2.0 * pad - 12.0).max(1.0),
                title_h,
                InlineAlign::Left,
            ));
            sy += title_h;
        }
        for (label, icon, active, kind) in items {
            let item_rect = FlowRect::new(sub_rect.x + pad, sy, (sub_w - 2.0 * pad).max(1.0), 26.0);
            if active {
                prims.push(DatabasePrim::Quad {
                    rect: item_rect,
                    fill: Some(ctx.palette.hover),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
            }
            let ink = if active {
                ctx.palette.brand
            } else {
                ctx.palette.icon
            };
            if format_open {
                prims.push(ctx.single_line_clipped(
                    icon,
                    InlineStyle::new(FONT_SANS, 14.0, 500.0, ink),
                    item_rect.x + 6.0,
                    item_rect.y,
                    16.0,
                    26.0,
                    InlineAlign::Left,
                ));
            } else {
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(item_rect.x + 6.0, item_rect.y + 6.0, 14.0, 14.0),
                    icon: IconPaint::named(icon),
                    color: ink,
                });
            }
            prims.push(ctx.single_line_clipped(
                label.t(ctx.locale),
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px + 1.0,
                    if active { 500.0 } else { 400.0 },
                    if active {
                        ctx.palette.brand
                    } else {
                        ctx.palette.text_primary
                    },
                ),
                item_rect.x + 26.0,
                item_rect.y,
                (item_rect.w - 48.0).max(1.0),
                26.0,
                InlineAlign::Left,
            ));
            if active {
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(item_rect.right() - 20.0, item_rect.y + 6.0, 14.0, 14.0),
                    icon: IconPaint::from_def(&ui_tokens::icons::DONE),
                    color: ink,
                });
            }
            hits.push(DatabaseAuthoringHit {
                rect: item_rect,
                kind,
                scrolls_x: false,
            });
            sy += 26.0;
        }
    }

    (input_rect, submenu_rect)
}

/// Paint horizontal select / multi-select tag pills inside a Table view cell.
pub(in crate::database) fn render_table_select_pills<'a>(
    ctx: &DbRenderCtx<'a>,
    cache: &mut SelectColumnStyleCache<'a>,
    cell_val: Option<&'a DatabaseCellValue>,
    cell_rect: FlowRect,
    inner_x: f32,
    inner_w: f32,
    prims: &mut Vec<DatabasePrim>,
) {
    let Some(cell_val) = cell_val else {
        return;
    };
    let mut px_cursor = inner_x;
    for_each_select_cell_id(cell_val, |opt_id| {
        let (bg, measured, pill_w) = cache.measure_pill(ctx, opt_id, inner_w);
        if px_cursor + pill_w > cell_rect.right() - 6.0 && px_cursor > inner_x {
            return false;
        }
        let pill_rect = FlowRect::new(px_cursor, cell_rect.y + 7.0, pill_w, 20.0);
        prims.push(DatabasePrim::Quad {
            rect: pill_rect,
            fill: Some(bg),
            border: None,
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Text {
            x: pill_rect.x + 6.0,
            y: pill_rect.y,
            layout: measured,
            clip: Some(FlowRect::new(
                pill_rect.x + 4.0,
                pill_rect.y,
                (pill_rect.w - 8.0).max(1.0),
                20.0,
            )),
        });
        px_cursor += pill_w + 4.0;
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_menu_move_and_hide_icons_are_non_empty_valid_svgs() {
        let icons = [
            (
                "MoveLeft",
                IconPaint::from_def(&ui_tokens::icons::MOVE_LEFT),
            ),
            (
                "MoveRight",
                IconPaint::from_def(&ui_tokens::icons::MOVE_RIGHT),
            ),
            ("Hide", IconPaint::from_def(&ui_tokens::icons::VIEW)),
            ("Done", IconPaint::from_def(&ui_tokens::icons::DONE)),
        ];
        for (action, icon) in icons {
            let svg = icon.svg_str();
            assert!(!svg.is_empty(), "{action} icon svg must not be empty");
            assert!(svg.starts_with("<svg "), "{action} svg: {svg}");
            assert!(svg.ends_with("</svg>"), "{action} svg: {svg}");
            assert!(svg.contains("<path "), "{action} svg missing path: {svg}");
            assert!(!svg.contains("currentColor"), "{action} svg: {svg}");
        }
    }

    #[test]
    fn column_menu_rows_match_js_order_and_edge_move_visibility() {
        use blocksuite_playground_doc::read::{DatabaseColumn, DatabaseViewColumn, RichText};
        use serde_json::json;
        use std::collections::BTreeMap;

        let make_col = |id: &str, col_type: &str| DatabaseColumn {
            id: id.into(),
            column_type: col_type.into(),
            name: id.into(),
            data: json!({}),
        };
        let vc = |id: &str| DatabaseViewColumn {
            id: id.into(),
            width: None,
            hide: None,
            stat_calc_type: None,
        };
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![
                make_col("c-title", "title"),
                make_col("c-num", "number"),
                make_col("c-last", "multi-select"),
            ],
            views: vec![DatabaseView {
                id: "v1".into(),
                name: "Table".into(),
                mode: DatabaseViewMode::Table,
                columns: vec![vc("c-title"), vc("c-num"), vc("c-last")],
                filter: None,
                sort: None,
                group_by: None,
                group_properties: vec![],
                header: None,
                date: None,
                card: None,
                ui: None,
                extra: BTreeMap::new(),
            }],
            cells: BTreeMap::new(),
            rows: vec![],
        };
        let view = &data.views[0];
        let tags_for = |col_id: &str| -> Vec<&'static str> {
            let menu = ColumnMenuState {
                column_id: col_id.into(),
                rename_draft: String::new(),
                type_submenu_open: false,
            };
            column_menu_rows(Some(view), &data, &menu)
                .1
                .into_iter()
                .map(|r| r.tag)
                .collect()
        };

        assert_eq!(
            tags_for("c-title"),
            vec![
                "Filter",
                "SortAsc",
                "SortDesc",
                "InsertLeft",
                "InsertRight",
                "MoveRight"
            ]
        );
        assert_eq!(
            tags_for("c-num"),
            vec![
                "ToggleTypeSubmenu",
                "NumberFormat",
                "Hide",
                "Filter",
                "SortAsc",
                "SortDesc",
                "InsertLeft",
                "InsertRight",
                "MoveLeft",
                "MoveRight",
                "Duplicate",
                "Delete",
            ]
        );
        assert_eq!(
            tags_for("c-last"),
            vec![
                "ToggleTypeSubmenu",
                "Hide",
                "Filter",
                "SortAsc",
                "SortDesc",
                "InsertLeft",
                "InsertRight",
                "MoveLeft",
                "Duplicate",
                "Delete",
            ]
        );
    }
}
