//! Sort and GroupBy screen-space popover panel renderers for `affine:database`.

use blocksuite_playground_doc::read::{DatabaseColumn, DatabaseView, DatabaseViewMode};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    theme::{FONT_SANS, TYPOGRAPHY},
};

use super::{
    ActiveToolbarPanel, COLUMN_TYPES, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePrim,
    DatabaseViewAction, DbRenderCtx, parse_sort_rules,
};

pub(super) fn column_name_for<'a>(view_cols: &'a [DatabaseColumn], col_id: &'a str) -> &'a str {
    if col_id == "title" {
        return view_cols
            .iter()
            .find(|c| c.id == "title" || c.column_type == "title")
            .map_or("Title", |c| c.name.as_str());
    }
    view_cols
        .iter()
        .find(|c| c.id == col_id)
        .map_or(col_id, |c| c.name.as_str())
}

/// The `ui-tokens` icon of a toolbar button. The `0.27.5` search tool is the `SearchIcon`
/// button, so `Search` shows that icon. `Filter` and `Sort` keep their labels until `ui-tokens`
/// carries `FilterIcon` and `SortIcon`. `Group by` and `Properties` are rows of the `0.27.5`
/// view options menu, not toolbar icons, so they keep their labels too.
pub(super) fn toolbar_icon(
    panel: ActiveToolbarPanel,
) -> Option<&'static ui_tokens::icons::IconDef> {
    match panel {
        ActiveToolbarPanel::Search => Some(&ui_tokens::icons::SEARCH),
        _ => None,
    }
}

pub(super) fn toolbar_buttons<'a>(
    ctx: &DbRenderCtx<'a>,
    view: &DatabaseView,
    filter_count: usize,
    sort_count: usize,
) -> Vec<(ActiveToolbarPanel, String, bool, DatabaseAuthoringHitKind)> {
    let filter_label = if filter_count == 0 {
        "Filter".to_string()
    } else {
        format!("Filter ({filter_count})")
    };
    let sort_label = if sort_count == 0 {
        "Sort".to_string()
    } else {
        format!("Sort ({sort_count})")
    };
    let group_label = match &view.group_by {
        Some(gb) => format!(
            "Group: {}",
            column_name_for(&ctx.data.columns, &gb.column_id)
        ),
        None => "Group by".to_string(),
    };
    let query = ctx.ui_state.search_query.trim();
    let search_label = if query.is_empty() {
        "Search".to_string()
    } else {
        format!("Search: {query}")
    };
    let mut out = vec![(
        ActiveToolbarPanel::Search,
        search_label,
        !query.is_empty(),
        DatabaseAuthoringHitKind::View(DatabaseViewAction::ToggleSearch),
    )];
    out.push((
        ActiveToolbarPanel::Filter,
        filter_label,
        filter_count > 0,
        DatabaseAuthoringHitKind::ToolbarToggleFilter,
    ));
    if view.mode != DatabaseViewMode::Calendar {
        out.push((
            ActiveToolbarPanel::Sort,
            sort_label,
            sort_count > 0,
            DatabaseAuthoringHitKind::ToolbarToggleSort,
        ));
    }
    out.push((
        ActiveToolbarPanel::GroupBy,
        group_label,
        view.group_by.is_some(),
        DatabaseAuthoringHitKind::ToolbarToggleGroupBy,
    ));
    out.push((
        ActiveToolbarPanel::Properties,
        "Properties".into(),
        false,
        DatabaseAuthoringHitKind::ToolbarProperties,
    ));
    out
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
        ActiveToolbarPanel::Properties => "Properties",
        ActiveToolbarPanel::NewView => "New view",
        ActiveToolbarPanel::NewProperty => "Add property",
        ActiveToolbarPanel::GroupBy => "Group by",
        _ => "Sort by column",
    };
    let style = InlineStyle::new(
        FONT_SANS,
        TYPOGRAPHY.font_xs_px + 1.0,
        500.0,
        ctx.palette.text_primary,
    );
    prims.push(ctx.single_line_clipped(
        title,
        style.clone(),
        rect.x + 12.0,
        rect.y + 4.0,
        rect.w - 24.0,
        24.0,
        InlineAlign::Left,
    ));
    let top = rect.y + 30.0;
    let count = super::panel_row_count(ctx.data.columns.len(), panel);
    let max_scroll = (count as f32 * 28.0 - (rect.h - 36.0)).max(0.0);
    let scroll = ctx
        .ui_state
        .authoring
        .toolbar_scroll_y
        .clamp(0.0, max_scroll);
    let mut button = |index: usize, x: f32, width: f32, label: &str, kind: Hit| {
        let y = top + index as f32 * 28.0 - scroll;
        let y1 = y.max(top);
        let y2 = (y + 28.0).min(rect.bottom() - 6.0);
        if y2 <= y1 {
            return;
        }
        let visible = FlowRect::new(x, y1, width, y2 - y1);
        let (_, layout) = ctx.truncate_text(label, style.clone(), (width - 8.0).max(1.0), 28.0);
        prims.push(DatabasePrim::Text {
            x: x + 4.0,
            y,
            layout,
            clip: Some(visible),
        });
        hits.push(DatabaseAuthoringHit {
            rect: visible,
            kind,
            scrolls_x: false,
        });
    };
    let x = rect.x + 8.0;
    let w = rect.w - 16.0;
    if panel == ActiveToolbarPanel::NewProperty {
        for (i, (id, label)) in COLUMN_TYPES
            .iter()
            .filter(|(id, _)| *id != "title")
            .enumerate()
        {
            button(
                i,
                x,
                w,
                label,
                Hit::CreateProperty {
                    column_type: (*id).into(),
                },
            );
        }
        return;
    }
    if panel == ActiveToolbarPanel::NewView {
        for (i, (label, mode)) in [
            ("Table", DatabaseViewMode::Table),
            ("Kanban", DatabaseViewMode::Kanban),
            ("Calendar", DatabaseViewMode::Calendar),
        ]
        .into_iter()
        .enumerate()
        {
            button(i, x, w, label, Hit::CreateView { mode });
        }
        return;
    }
    let mut columns: Vec<_> = ctx.data.columns.iter().collect();
    if panel == ActiveToolbarPanel::Properties {
        columns.sort_by_key(|c| {
            view.columns
                .iter()
                .position(|vc| vc.id == c.id)
                .unwrap_or(usize::MAX)
        });
    }
    let sort = parse_sort_rules(view.sort.as_ref());
    let group = view.group_by.as_ref().map(|g| &g.column_id);
    if panel == ActiveToolbarPanel::GroupBy {
        button(
            0,
            x,
            w,
            if group.is_none() { "✓ None" } else { "None" },
            Hit::ToolbarSetGroupBy { column_id: None },
        );
    }
    for (i, col) in columns.iter().enumerate() {
        let id = &col.id;
        match panel {
            ActiveToolbarPanel::Properties => {
                let hidden = view
                    .columns
                    .iter()
                    .any(|c| c.id == *id && c.hide == Some(true));
                let label = format!("{} {}", if hidden { "□" } else { "☑" }, col.name);
                button(
                    i,
                    x,
                    w - 56.0,
                    &label,
                    Hit::SetColumnHidden {
                        column_id: id.clone(),
                        hidden: !hidden,
                    },
                );
                if i > 0 {
                    button(
                        i,
                        x + w - 56.0,
                        28.0,
                        "↑",
                        Hit::ReorderProperty {
                            column_id: id.clone(),
                            to_index: i - 1,
                        },
                    );
                }
                if i + 1 < columns.len() {
                    button(
                        i,
                        x + w - 28.0,
                        28.0,
                        "↓",
                        Hit::ReorderProperty {
                            column_id: id.clone(),
                            to_index: i + 1,
                        },
                    );
                }
            }
            ActiveToolbarPanel::GroupBy => {
                let label = format!("{}{}", if group == Some(id) { "✓ " } else { "" }, col.name);
                button(
                    i + 1,
                    x,
                    w,
                    &label,
                    Hit::ToolbarSetGroupBy {
                        column_id: Some(id.clone()),
                    },
                );
            }
            _ => {
                let suffix = sort
                    .iter()
                    .find(|r| r.column_id == *id)
                    .map_or("", |r| if r.desc { " ↓" } else { " ↑" });
                button(
                    i,
                    x,
                    w,
                    &format!("{}{suffix}", col.name),
                    Hit::ToolbarAddOrFlipSort {
                        column_id: id.clone(),
                    },
                );
            }
        }
    }
}
