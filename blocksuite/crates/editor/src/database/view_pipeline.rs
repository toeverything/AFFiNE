//! Canonical database view query, grouping, popover visibility, and hit target types.

use crate::block_flow::FlowRect;

use super::{
    DatabaseGroupBucket, DatabaseUiState, filter_sort_bar, group_database_rows_with_titles, query,
    search, sort_database_rows_with_titles, sort_key,
};

/// Whether [`super::layout_database_popover_overlay`] lays out a popover for these inputs. It reads
/// the same open states and the columns they need, without filtering or sorting rows or laying out
/// text, so a pointer move can test for an open popover at constant cost.
pub fn database_popover_open(
    data: &blocksuite_playground_doc::read::DatabaseData,
    ui_state: &DatabaseUiState,
    overflow_tabs: &[usize],
    form_factor: crate::block_flow::FormFactor,
    mobile_readonly: bool,
) -> bool {
    if data.views.is_empty() {
        return false;
    }
    let auth = &ui_state.authoring;
    if !mobile_readonly {
        if auth.column_menu.is_some() || auth.row_menu.is_some() || auth.lane_menu.is_some() {
            return true;
        }
        match auth
            .active_cell
            .as_ref()
            .map(|ed| (ed, ed.col_type.as_str()))
        {
            // The option picker needs its column, except while an option menu is open.
            Some((ed, "select" | "multi-select")) => {
                return auth.option_menu.is_some()
                    || data.columns.iter().any(|c| c.id == ed.column_id);
            }
            Some((_, "date")) => return true,
            _ => {}
        }
        if auth.database_menu.is_some()
            || auth.view_menu.is_some()
            || auth.calc_menu.is_some()
            || auth.toolbar_panel.is_some()
        {
            return true;
        }
    }
    !form_factor.is_touch_form_factor() && ui_state.more_views_open && !overflow_tabs.is_empty()
}

/// Interactive action triggered by clicking a region inside a rendered `affine:database` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatabaseHitKind {
    SwitchView {
        view_id: String,
    },
    ToggleMoreViews,
    CalendarPrevMonth,
    CalendarToday,
    CalendarNextMonth,
    CalendarSelectDay {
        day_index: i64,
    },
    CalendarNewRow {
        view_id: String,
        day_index: i64,
    },
    /// The empty month hint itself: it takes presses so that they do not reach the days under it.
    CalendarEmptyHint,
    /// `+ New row` of the empty month hint, on the day `getDefaultCreateDate` picks.
    CalendarEmptyHintNewRow {
        day_index: i64,
    },
    /// The close button of the empty month hint of the Calendar view `view_id`.
    CalendarEmptyHintDismiss {
        view_id: String,
    },
    OpenRecord {
        row_id: String,
    },
    ToggleCheckbox {
        row_id: String,
        column_id: String,
        current: bool,
    },
    ToggleGroup {
        group_key: String,
    },
    AddRow,
    CellReadOnly,
}

/// One clickable hit target inside an `affine:database` block, in block-local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct DatabaseHitTarget {
    pub rect: FlowRect,
    pub kind: DatabaseHitKind,
    /// Whether this target scrolls horizontally with the view's `CodeScroll` content area.
    pub scrolls_x: bool,
}

/// Resolve the effective [`blocksuite_playground_doc::read::DatabaseGroupBy`] for `view`,
/// falling back to the first `select` / `multi-select` / `checkbox` schema column in Kanban mode.
pub fn resolve_effective_group_by(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &blocksuite_playground_doc::read::DatabaseData,
) -> Option<blocksuite_playground_doc::read::DatabaseGroupBy> {
    if let Some(gb) = &view.group_by {
        return Some(gb.clone());
    }
    (view.mode == blocksuite_playground_doc::read::DatabaseViewMode::Kanban)
        .then(|| {
            data.columns
                .iter()
                .find(|c| {
                    matches!(
                        c.column_type.as_str(),
                        "select" | "multi-select" | "checkbox"
                    )
                })
                .map(|c| blocksuite_playground_doc::read::DatabaseGroupBy {
                    kind: "groupBy".to_string(),
                    column_id: c.id.clone(),
                    name: c.column_type.clone(),
                    sort: None,
                    hide_empty: None,
                })
        })
        .flatten()
}

/// Canonical single-source row grouping for `view` (shared by `render_kanban`, `render_table`,
/// and `PlaygroundView` grouped drag commit), ignoring `manuallyCardSort` when explicit view sort
/// rules are active (`0.27.5` `sortRow`: `if (hasSort) return rows`).
pub fn group_view_rows_with_titles(
    rows: &[blocksuite_playground_doc::read::DatabaseRow],
    view: &blocksuite_playground_doc::read::DatabaseView,
    group_by: &blocksuite_playground_doc::read::DatabaseGroupBy,
    data: &blocksuite_playground_doc::read::DatabaseData,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &std::collections::BTreeMap<String, String>,
) -> Vec<DatabaseGroupBucket> {
    let has_active_sort = !filter_sort_bar::parse_sort_rules(view.sort.as_ref()).is_empty();
    let sort_stripped_props;
    let effective_group_props = if has_active_sort {
        sort_stripped_props = view
            .group_properties
            .iter()
            .map(
                |gp| blocksuite_playground_doc::read::DatabaseGroupProperty {
                    key: gp.key.clone(),
                    hide: gp.hide,
                    manually_card_sort: Vec::new(),
                },
            )
            .collect::<Vec<_>>();
        sort_stripped_props.as_slice()
    } else {
        view.group_properties.as_slice()
    };
    group_database_rows_with_titles(
        rows,
        group_by,
        effective_group_props,
        data,
        now_ms,
        offset_at_ms,
        page_titles,
    )
}

/// Filter and sort `data.rows` according to `view.filter` and `view.sort` (`0.27.5` single source
/// of truth shared by `render.rs` and `resolve_grouped_view_buckets`).
pub fn filter_and_sort_view_rows(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &blocksuite_playground_doc::read::DatabaseData,
    page_titles: &std::collections::BTreeMap<String, String>,
) -> Vec<blocksuite_playground_doc::read::DatabaseRow> {
    filter_search_and_sort_view_rows(view, data, page_titles, "")
}

/// [`filter_and_sort_view_rows`] that also keeps only the rows matching the toolbar search
/// `query` (see [`super::row_matches_search`]). An empty query keeps every row.
pub fn filter_search_and_sort_view_rows(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &blocksuite_playground_doc::read::DatabaseData,
    page_titles: &std::collections::BTreeMap<String, String>,
    query: &str,
) -> Vec<blocksuite_playground_doc::read::DatabaseRow> {
    let sort_rules = sort_key::parse_active_sort_rules(view.sort.as_ref());
    let query = query.trim();
    if view.filter.is_none() && sort_rules.is_empty() && query.is_empty() {
        return data.rows.clone();
    }
    let compiled_filter = view
        .filter
        .as_ref()
        .map(|f| query::CompiledDatabaseFilter::compile(f, data));
    let mut search = search::RowSearch::new(data, query, page_titles);
    let filtered: Vec<&blocksuite_playground_doc::read::DatabaseRow> = data
        .rows
        .iter()
        .filter(|row| {
            compiled_filter
                .as_ref()
                .is_none_or(|f| f.matches(data, row, page_titles))
                && search.as_mut().is_none_or(|s| s.matches(row))
        })
        .collect();
    if sort_rules.is_empty() {
        return filtered.into_iter().cloned().collect();
    }
    sort_key::sort_row_refs_with_rules(&filtered, &sort_rules, data, page_titles)
}

/// Resolve `(group_by, panel_buckets)` for `GroupSetting` from the filtered and searched rows of
/// `view`, retaining static default group keys while omitting out-of-scope dynamic buckets
/// (`0.27.5` `GroupTrait.groupDataMap$` / `groupsDataListAll$`).
pub fn resolve_panel_group_buckets(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &blocksuite_playground_doc::read::DatabaseData,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &std::collections::BTreeMap<String, String>,
    search_query: &str,
) -> Option<(
    blocksuite_playground_doc::read::DatabaseGroupBy,
    Vec<DatabaseGroupBucket>,
)> {
    let group_by = resolve_effective_group_by(view, data)?;
    let ordered = filter_search_and_sort_view_rows(view, data, page_titles, search_query);
    let mut panel_group_by = group_by.clone();
    panel_group_by.hide_empty = Some(false);
    let has_active_sort = !filter_sort_bar::parse_sort_rules(view.sort.as_ref()).is_empty();
    let unhidden_props: Vec<blocksuite_playground_doc::read::DatabaseGroupProperty> = view
        .group_properties
        .iter()
        .map(
            |gp| blocksuite_playground_doc::read::DatabaseGroupProperty {
                key: gp.key.clone(),
                hide: false,
                manually_card_sort: if has_active_sort {
                    Vec::new()
                } else {
                    gp.manually_card_sort.clone()
                },
            },
        )
        .collect();
    let panel_buckets = group_database_rows_with_titles(
        &ordered,
        &panel_group_by,
        &unhidden_props,
        data,
        now_ms,
        offset_at_ms,
        page_titles,
    );
    Some((group_by, panel_buckets))
}

/// Resolve `(group_by, visible_buckets, full_unfiltered_buckets)` for `view` from the single
/// canonical filter -> sort -> group pipeline so rendering and grouped drag commit never diverge.
#[allow(clippy::type_complexity)]
pub fn resolve_grouped_view_buckets(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &blocksuite_playground_doc::read::DatabaseData,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &std::collections::BTreeMap<String, String>,
) -> Option<(
    blocksuite_playground_doc::read::DatabaseGroupBy,
    Vec<DatabaseGroupBucket>,
    Vec<DatabaseGroupBucket>,
)> {
    let group_by = resolve_effective_group_by(view, data)?;
    let ordered = filter_and_sort_view_rows(view, data, page_titles);
    let visible_buckets = group_view_rows_with_titles(
        &ordered,
        view,
        &group_by,
        data,
        now_ms,
        offset_at_ms,
        page_titles,
    );
    let hides_empty = data
        .columns
        .iter()
        .find(|c| c.id == group_by.column_id)
        .map_or(group_by.hide_empty == Some(true), |col| {
            filter_sort_bar::effective_hide_empty(&group_by, col)
        });
    let full_buckets =
        if view.filter.is_some() || hides_empty || view.group_properties.iter().any(|gp| gp.hide) {
            let full_ordered =
                sort_database_rows_with_titles(&data.rows, view.sort.as_ref(), data, page_titles);
            let mut full_group_by = group_by.clone();
            full_group_by.hide_empty = Some(false);
            let has_active_sort = !filter_sort_bar::parse_sort_rules(view.sort.as_ref()).is_empty();
            let unhidden_props: Vec<blocksuite_playground_doc::read::DatabaseGroupProperty> = view
                .group_properties
                .iter()
                .map(
                    |gp| blocksuite_playground_doc::read::DatabaseGroupProperty {
                        key: gp.key.clone(),
                        hide: false,
                        manually_card_sort: if has_active_sort {
                            Vec::new()
                        } else {
                            gp.manually_card_sort.clone()
                        },
                    },
                )
                .collect();
            group_database_rows_with_titles(
                &full_ordered,
                &full_group_by,
                &unhidden_props,
                data,
                now_ms,
                offset_at_ms,
                page_titles,
            )
        } else {
            visible_buckets.clone()
        };
    Some((group_by, visible_buckets, full_buckets))
}
