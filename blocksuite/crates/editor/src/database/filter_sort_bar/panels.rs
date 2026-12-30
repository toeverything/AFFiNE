//! Sort and GroupBy screen-space popover panel renderers for `affine:database`.

use blocksuite_playground_doc::read::{
    DatabaseColumn, DatabaseData, DatabaseView, DatabaseViewMode,
};
use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    database::resolve_effective_group_by,
    i18n::{Key, Locale},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    ActiveToolbarPanel, COLUMN_TYPES, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePrim,
    DatabaseViewAction, DbRenderCtx, column_icon_name, implicit_title_property, parse_sort_rules,
    property_hidden, resolve_calendar_date_columns, settings_properties,
};

pub(super) fn column_name_for<'a>(
    view_cols: &'a [DatabaseColumn],
    col_id: &'a str,
    locale: Locale,
) -> &'a str {
    if col_id == "title" {
        return view_cols
            .iter()
            .find(|c| c.id == "title" || c.column_type == "title")
            .filter(|c| !c.name.is_empty())
            .map_or(Key::EditorDatabaseColumnTitle.t(locale), |c| {
                c.name.as_str()
            });
    }
    view_cols
        .iter()
        .find(|c| c.id == col_id)
        .map_or(col_id, |c| c.name.as_str())
}

pub(super) fn render_column_list(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel: ActiveToolbarPanel,
    rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    use DatabaseAuthoringHitKind as Hit;
    prims.push(DatabasePrim::Quad {
        rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let title = match panel {
        ActiveToolbarPanel::Properties => Key::EditorDatabaseProperties,
        ActiveToolbarPanel::NewView => Key::EditorDatabaseNewView,
        ActiveToolbarPanel::NewProperty => Key::EditorDatabaseAddProperty,
        ActiveToolbarPanel::GroupBy => Key::EditorDatabaseGroupBy,
        ActiveToolbarPanel::CalendarStart => Key::EditorDatabaseCalendarBy,
        ActiveToolbarPanel::CalendarEnd => Key::EditorDatabaseEndDate,
        _ => Key::EditorDatabaseSortByColumn,
    };
    let style = InlineStyle::new(
        FONT_SANS,
        TYPOGRAPHY.font_xs_px + 1.0,
        500.0,
        ctx.palette.text_primary,
    );
    let props = panel == ActiveToolbarPanel::Properties;
    let back = ctx.ui_state.authoring.toolbar_from_settings
        || (panel == ActiveToolbarPanel::GroupBy
            && ctx.ui_state.authoring.group_by_from_settings_page);
    let rtl = ctx.direction == ui::Direction::Rtl;
    if back {
        let back_action = if panel == ActiveToolbarPanel::GroupBy
            && ctx.ui_state.authoring.group_by_from_settings_page
        {
            DatabaseViewAction::BackToGroupSettings
        } else {
            DatabaseViewAction::ToggleViewOptions
        };
        let back_x = if rtl {
            rect.right() - 30.0
        } else {
            rect.x + 6.0
        };
        push_back_action(ctx, back_x, rect.y + 4.0, back_action, prims, hits);
    }
    if props
        && ctx
            .data
            .columns
            .iter()
            .any(|c| c.id != "type" && c.column_type != "title")
    {
        let hide = ctx
            .data
            .columns
            .iter()
            .filter(|c| c.id != "type" && c.column_type != "title")
            .all(|c| !property_hidden(view, c));
        let bulk = FlowRect::new(rect.right() - 82.0, rect.y + 4.0, 72.0, 24.0);
        prims.push(
            ctx.single_line_clipped(
                if hide {
                    Key::EditorDatabaseHideAll
                } else {
                    Key::EditorDatabaseShowAll
                }
                .t(ctx.locale),
                InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ctx.palette.brand),
                bulk.x,
                bulk.y,
                bulk.w,
                bulk.h,
                InlineAlign::Right,
            ),
        );
        hits.push(DatabaseAuthoringHit {
            rect: bulk,
            kind: Hit::SetAllPropertiesHidden { hidden: hide },
            scrolls_x: false,
        });
    }
    let (title_x, title_w, title_align) = if rtl && !props {
        (
            rect.x + 12.0,
            rect.w - if back { 44.0 } else { 24.0 },
            InlineAlign::Right,
        )
    } else {
        (
            rect.x + if back { 32.0 } else { 12.0 },
            rect.w - if props { 116.0 } else { 44.0 },
            InlineAlign::Left,
        )
    };
    prims.push(ctx.single_line_clipped(
        title.t(ctx.locale),
        style.clone(),
        title_x,
        rect.y + 4.0,
        title_w,
        24.0,
        title_align,
    ));
    let top = rect.y + 30.0;
    let count = super::panel_row_count(ctx.data, view, panel);
    let max_scroll = (count as f32 * 28.0 - (rect.h - 36.0)).max(0.0);
    let scroll = ctx
        .ui_state
        .authoring
        .toolbar_scroll_y
        .clamp(0.0, max_scroll);
    if props {
        render_properties(ctx, view, rect, top, scroll, &style, prims, hits);
        return;
    }
    let mut button = |index: usize,
                      label: &str,
                      prefix: Option<IconPaint>,
                      suffix: Option<IconPaint>,
                      kind: Hit| {
        let x = rect.x + 8.0;
        let width = rect.w - 16.0;
        let y = top + index as f32 * 28.0 - scroll;
        let y1 = y.max(top);
        let y2 = (y + 28.0).min(rect.bottom() - 6.0);
        if y2 <= y1 {
            return;
        }
        let visible = FlowRect::new(x, y1, width, y2 - y1);
        let inset = if prefix.is_some() { 26.0 } else { 4.0 };
        let end = if suffix.is_some() { 24.0 } else { 4.0 };
        let (_, layout) =
            ctx.truncate_text(label, style.clone(), (width - inset - end).max(1.0), 28.0);
        prims.push(DatabasePrim::Text {
            x: x + inset,
            y,
            layout,
            clip: Some(visible),
        });
        if y + 6.0 >= y1 && y + 22.0 <= y2 {
            for (icon, icon_x) in [(prefix, x + 4.0), (suffix, x + width - 20.0)] {
                if let Some(icon) = icon {
                    prims.push(DatabasePrim::Icon {
                        rect: FlowRect::new(icon_x, y + 6.0, 16.0, 16.0),
                        icon,
                        color: ctx.palette.icon,
                    });
                }
            }
        }
        hits.push(DatabaseAuthoringHit {
            rect: visible,
            kind,
            scrolls_x: false,
        });
    };
    let done = |selected: bool| selected.then(|| IconPaint::from_def(&icons::DONE));
    if panel == ActiveToolbarPanel::NewProperty {
        for (i, (id, label)) in COLUMN_TYPES
            .iter()
            .filter(|(id, _)| *id != "title")
            .enumerate()
        {
            button(
                i,
                label.t(ctx.locale),
                Some(IconPaint::named(column_icon_name(id))),
                None,
                Hit::CreateProperty {
                    column_type: (*id).into(),
                },
            );
        }
        return;
    }
    if panel == ActiveToolbarPanel::NewView {
        for (i, (label, mode, icon)) in [
            (
                Key::EditorDatabaseViewTabsTableView,
                DatabaseViewMode::Table,
                &icons::DATABASE_TABLE_VIEW,
            ),
            (
                Key::EditorDatabaseViewTabsKanbanView,
                DatabaseViewMode::Kanban,
                &icons::DATABASE_KANBAN_VIEW,
            ),
            (
                Key::EditorDatabaseViewTabsCalendarView,
                DatabaseViewMode::Calendar,
                &icons::TODAY,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            button(
                i,
                label.t(ctx.locale),
                Some(IconPaint::from_def(icon)),
                None,
                Hit::CreateView { mode },
            );
        }
        return;
    }
    if matches!(
        panel,
        ActiveToolbarPanel::CalendarStart | ActiveToolbarPanel::CalendarEnd
    ) {
        let end = panel == ActiveToolbarPanel::CalendarEnd;
        let (mapped_start, mapped_end) = resolve_calendar_date_columns(view, ctx.data);
        let selected = if end { mapped_end } else { mapped_start };
        let mut idx = 0;
        if end {
            button(
                0,
                Key::EditorDatabaseNone.t(ctx.locale),
                None,
                done(selected.is_none()),
                Hit::View(DatabaseViewAction::SetCalendarDateColumn {
                    end,
                    column_id: None,
                }),
            );
            idx += 1;
        }
        for column in ctx
            .data
            .columns
            .iter()
            .filter(|col| col.column_type == "date")
        {
            button(
                idx,
                &column.name,
                Some(IconPaint::from_def(&icons::DATE_TIME)),
                done(selected == Some(column.id.as_str())),
                Hit::View(DatabaseViewAction::SetCalendarDateColumn {
                    end,
                    column_id: Some(column.id.clone()),
                }),
            );
            idx += 1;
        }
        button(
            idx,
            if end {
                Key::EditorDatabaseCreateEndDateProperty
            } else {
                Key::EditorDatabaseCreateDateProperty
            }
            .t(ctx.locale),
            Some(IconPaint::from_def(&icons::PLUS)),
            None,
            Hit::View(DatabaseViewAction::CreateCalendarDateColumn { end }),
        );
        return;
    }
    if panel == ActiveToolbarPanel::GroupBy {
        let group = resolve_effective_group_by(view, ctx.data);
        let mut count = 0;
        for (i, col) in group_by_candidates(ctx.data, view).enumerate() {
            button(
                i,
                &col.name,
                Some(IconPaint::named(column_icon_name(&col.column_type))),
                done(group.as_ref().is_some_and(|g| g.column_id == col.id)),
                Hit::ToolbarSetGroupBy {
                    column_id: Some(col.id.clone()),
                },
            );
            count = i + 1;
        }
        if removes_grouping(view) {
            render_remove_grouping(ctx, rect, top + count as f32 * 28.0 - scroll, prims, hits);
        }
        return;
    }
    let sort = parse_sort_rules(view.sort.as_ref());
    for (i, col) in ctx.data.columns.iter().enumerate() {
        let id = &col.id;
        let suffix = sort.iter().find(|rule| rule.column_id == *id).map(|rule| {
            IconPaint::from_def(if rule.desc {
                &icons::SORT_DOWN
            } else {
                &icons::SORT_UP
            })
        });
        button(
            i,
            &col.name,
            Some(IconPaint::named(column_icon_name(&col.column_type))),
            suffix,
            Hit::ToolbarAddOrFlipSort {
                column_id: id.clone(),
            },
        );
    }
}

/// The properties that a view can group by (`0.27.5` `buildGroupSelectItems`): a Kanban view
/// takes the select, multi-select, and checkbox properties (`canGroupable`), and a Table every
/// property but the title and images, which no `group-by/define.ts` matcher takes.
pub(in crate::database) fn group_by_candidates<'a>(
    data: &'a DatabaseData,
    view: &DatabaseView,
) -> impl Iterator<Item = &'a DatabaseColumn> {
    let kanban = view.mode == DatabaseViewMode::Kanban;
    data.columns.iter().filter(move |col| {
        col.id != "type"
            && if kanban {
                matches!(
                    col.column_type.as_str(),
                    "select" | "multi-select" | "checkbox"
                )
            } else {
                !matches!(col.column_type.as_str(), "title" | "image")
            }
    })
}

/// `Remove Grouping` shows for a grouped view that is no Kanban view.
pub(super) fn removes_grouping(view: &DatabaseView) -> bool {
    view.mode != DatabaseViewMode::Kanban && view.group_by.is_some()
}

/// The red `Remove Grouping` row in its own menu group below the properties.
fn render_remove_grouping(
    ctx: &DbRenderCtx<'_>,
    rect: FlowRect,
    y: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let top = rect.y + 30.0;
    let row = FlowRect::new(rect.x + 8.0, y, rect.w - 16.0, 28.0);
    if y < top || row.bottom() > rect.bottom() - 6.0 {
        return;
    }
    prims.push(DbRenderCtx::hairline(
        FlowRect::new(row.x, row.y, row.w, 1.0),
        ctx.palette.border,
    ));
    let (bg, icon_color, ink) = ctx.menu_item_colors(row, true);
    if let Some(fill) = bg {
        prims.push(DatabasePrim::Quad {
            rect: row,
            fill: Some(fill),
            border: None,
            radius: 4.0,
            dashed: false,
        });
    }
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(row.x + 4.0, row.y + 6.0, 16.0, 16.0),
        icon: IconPaint::from_def(&icons::DELETE),
        color: icon_color,
    });
    let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 500.0, ink);
    let label = Key::EditorDatabaseRemoveGrouping.t(ctx.locale);
    let (_, layout) = ctx.truncate_text(label, style, row.w - 30.0, row.h);
    prims.push(DatabasePrim::Text {
        x: row.x + 26.0,
        y: row.y,
        layout,
        clip: Some(row),
    });
    hits.push(DatabaseAuthoringHit {
        rect: row,
        kind: DatabaseAuthoringHitKind::ToolbarSetGroupBy { column_id: None },
        scrolls_x: false,
    });
}

#[allow(clippy::too_many_arguments)]
fn render_properties(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    rect: FlowRect,
    top: f32,
    scroll: f32,
    style: &InlineStyle,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    use DatabaseAuthoringHitKind as Hit;
    use ui_tokens::icons;
    let title = implicit_title_property(ctx.data, view, ctx.locale);
    let columns = settings_properties(ctx.data, view, title.as_ref());
    let calendar = view.mode == DatabaseViewMode::Calendar;
    for (i, col) in columns.iter().enumerate() {
        let y = top + i as f32 * 28.0 - scroll;
        let bottom = rect.bottom() - 6.0;
        let row = FlowRect::new(rect.x + 8.0, y, rect.w - 16.0, 28.0);
        if y + 28.0 <= top || y >= bottom {
            continue;
        }
        let hidden = property_hidden(view, col);
        let mut icon = |x: f32, icon: IconPaint, color, kind: Option<Hit>| {
            let image = FlowRect::new(x + 4.0, y + 5.0, 18.0, 18.0);
            if image.y >= top && image.bottom() <= bottom {
                prims.push(DatabasePrim::Icon {
                    rect: image,
                    icon,
                    color,
                });
                if let Some(kind) = kind {
                    let y1 = y.max(top);
                    let y2 = row.bottom().min(bottom);
                    hits.push(DatabaseAuthoringHit {
                        rect: FlowRect::new(x, y1, 26.0, y2 - y1),
                        kind,
                        scrolls_x: false,
                    });
                }
            }
        };
        icon(
            row.x,
            IconPaint::named(column_icon_name(&col.column_type)),
            ctx.palette.icon,
            None,
        );
        let eye = if hidden {
            &icons::INVISIBLE
        } else {
            &icons::VIEW
        };
        let can_hide = col.column_type != "title";
        icon(
            row.right() - 26.0,
            IconPaint::from_def(eye),
            if can_hide {
                ctx.palette.icon
            } else {
                ctx.theme
                    .css_var("--affine-text-disable-color")
                    .unwrap_or(ctx.palette.placeholder)
            },
            can_hide.then(|| Hit::SetColumnHidden {
                column_id: col.id.clone(),
                hidden: !hidden,
            }),
        );
        if !calendar {
            for (target, def, x) in [
                (i.checked_sub(1), &icons::ARROW_UP_SMALL, row.right() - 78.0),
                (
                    (i + 1 < columns.len()).then_some(i + 1),
                    &icons::ARROW_DOWN_SMALL,
                    row.right() - 52.0,
                ),
            ] {
                if let Some(to_index) = target {
                    icon(
                        x,
                        IconPaint::from_def(def),
                        ctx.palette.icon,
                        Some(Hit::ReorderProperty {
                            column_id: col.id.clone(),
                            to_index,
                        }),
                    );
                }
            }
        }
        let w = row.w - if calendar { 54.0 } else { 106.0 };
        let (_, layout) = ctx.truncate_text(&col.name, style.clone(), w, row.h);
        prims.push(DatabasePrim::Text {
            x: row.x + 28.0,
            y,
            layout,
            clip: Some(FlowRect::new(
                row.x + 28.0,
                y.max(top),
                w,
                row.bottom().min(bottom) - y.max(top),
            )),
        });
    }
}

pub(super) fn push_back(
    ctx: &DbRenderCtx<'_>,
    x: f32,
    y: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    push_back_action(
        ctx,
        x,
        y,
        DatabaseViewAction::ToggleViewOptions,
        prims,
        hits,
    );
}

fn push_back_action(
    ctx: &DbRenderCtx<'_>,
    x: f32,
    y: f32,
    action: DatabaseViewAction,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let rect = FlowRect::new(x, y, 24.0, 24.0);
    let icon = if ctx.direction == ui::Direction::Rtl {
        &ui_tokens::icons::ARROW_RIGHT_SMALL
    } else {
        &ui_tokens::icons::ARROW_LEFT_SMALL
    };
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(x + 4.0, y + 4.0, 16.0, 16.0),
        icon: IconPaint::from_def(icon),
        color: ctx.palette.icon,
    });
    hits.push(DatabaseAuthoringHit {
        rect,
        kind: DatabaseAuthoringHitKind::View(action),
        scrolls_x: false,
    });
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{DatabaseGroupBy, RichText};

    use super::*;
    use crate::database::view_tabs::default_table_view;

    #[test]
    fn group_by_lists_groupable_properties_and_remove_grouping_only_for_grouped_tables() {
        let column = |id: &str, column_type: &str| DatabaseColumn {
            id: id.into(),
            column_type: column_type.into(),
            name: id.into(),
            data: serde_json::Value::Null,
        };
        let data = DatabaseData {
            title: RichText::default(),
            columns: [
                "title",
                "select",
                "multi-select",
                "checkbox",
                "number",
                "date",
            ]
            .map(|kind| column(kind, kind))
            .into(),
            rows: Vec::new(),
            views: Vec::new(),
            cells: BTreeMap::new(),
        };
        let group = DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "select".into(),
            name: "select".into(),
            sort: None,
            hide_empty: None,
        };
        // (mode, grouped, listed IDs, `Remove Grouping`)
        let cases = [
            (
                DatabaseViewMode::Table,
                false,
                vec!["select", "multi-select", "checkbox", "number", "date"],
                false,
            ),
            (
                DatabaseViewMode::Table,
                true,
                vec!["select", "multi-select", "checkbox", "number", "date"],
                true,
            ),
            (
                DatabaseViewMode::Kanban,
                true,
                vec!["select", "multi-select", "checkbox"],
                false,
            ),
        ];
        for (mode, grouped, listed, removes) in cases {
            let mut view = default_table_view(Locale::En);
            view.mode = mode;
            view.group_by = grouped.then(|| group.clone());
            let ids: Vec<_> = group_by_candidates(&data, &view)
                .map(|col| col.id.as_str())
                .collect();
            assert_eq!(ids, listed, "{:?}", view.mode);
            assert_eq!(removes_grouping(&view), removes, "{:?}", view.mode);
        }
    }
}
