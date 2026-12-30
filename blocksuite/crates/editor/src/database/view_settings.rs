//! Database view settings shared by the toolbar and the view tab menu.

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseColumn, DatabaseData, DatabaseView, DatabaseViewMode},
    schema::json_to_session_value,
    session::PageDocSession,
};
use serde_json::json;
use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::{self, Key},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    AuthoringActionResult, DatabaseAuthoringHit, DatabaseAuthoringHitKind as Hit,
    DatabaseFlowState, DatabasePrim, DatabaseViewAction, ViewMenuAction, ViewMenuState,
    column_ops::{
        has_title_column, implicit_title_col_id, ordered_properties, stored_column_order,
    },
    filter_sort_bar::parse_sort_rules,
    render::DbRenderCtx,
    wire_entries::set_view_nested_field,
};

const ROW: f32 = 28.0;
const LAYOUT_CARD: f32 = 58.0;
const GROUP_DIVIDER: f32 = 9.0;

pub(super) fn commit_name(
    page: &mut PageDocSession,
    flow: &DatabaseFlowState,
    block_id: &str,
    now_ms: u64,
) -> DocResult<bool> {
    let state = flow.state_for(block_id);
    let Some(menu) = state
        .authoring
        .view_menu
        .filter(|m| m.settings && m.name_draft != m.initial_name)
    else {
        return Ok(false);
    };
    super::rename_view(page, block_id, &menu.view_id, &menu.name_draft, now_ms)
}

pub(super) fn measure(data: &DatabaseData, menu: &ViewMenuState, touch: bool) -> (f32, f32) {
    let calendar = data
        .views
        .iter()
        .find(|view| view.id == menu.view_id)
        .is_some_and(|view| view.mode == DatabaseViewMode::Calendar);
    let rows = if calendar { 6 } else { 5 } + usize::from(data.views.len() > 1);
    let dividers = if touch {
        0.0
    } else {
        (if calendar { 5.0 } else { 4.0 }) * GROUP_DIVIDER
    };
    // `popViewOptions` fixes the desktop menu at 380 px.
    (
        if touch { 268.0 } else { 380.0 },
        126.0 + LAYOUT_CARD - ROW + dividers + rows as f32 * ROW,
    )
}

fn label(
    ctx: &DbRenderCtx<'_>,
    rect: FlowRect,
    text: &str,
    ink: ui::Hsla,
    align: InlineAlign,
) -> DatabasePrim {
    ctx.single_line_clipped(
        text,
        InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink),
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        align,
    )
}

pub(super) fn render_title(ctx: &DbRenderCtx<'_>, bounds: FlowRect, prims: &mut Vec<DatabasePrim>) {
    prims.push(label(
        ctx,
        FlowRect::new(bounds.x + 12.0, bounds.y + 3.0, bounds.w - 24.0, ROW),
        Key::EditorDatabaseViewSettingsTitle.t(ctx.locale),
        ctx.palette.text_primary,
        InlineAlign::Left,
    ));
}

pub(super) fn render_rows(
    ctx: &DbRenderCtx<'_>,
    bounds: FlowRect,
    input_bottom: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let options = [
        (
            DatabaseViewMode::Table,
            Key::EditorDatabaseViewTabsTableView,
            &icons::DATABASE_TABLE_VIEW,
        ),
        (
            DatabaseViewMode::Kanban,
            Key::EditorDatabaseViewTabsKanbanView,
            &icons::DATABASE_KANBAN_VIEW,
        ),
        (
            DatabaseViewMode::Calendar,
            Key::EditorDatabaseViewTabsCalendarView,
            &icons::TODAY,
        ),
    ];
    let inner = bounds.w - 12.0;
    let touch = ctx.form_factor.is_touch_form_factor();
    let layout_top = if touch {
        input_bottom
    } else {
        prims.push(DbRenderCtx::hairline(
            FlowRect::new(bounds.x + 6.0, input_bottom + 4.0, inner, 1.0),
            ctx.palette.border,
        ));
        input_bottom + GROUP_DIVIDER
    };
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(bounds.x + 12.0, layout_top + 4.0, 16.0, 16.0),
        icon: IconPaint::from_def(&icons::LAYOUT),
        color: ctx.palette.icon,
    });
    prims.push(label(
        ctx,
        FlowRect::new(bounds.x + 34.0, layout_top + 2.0, inner - 28.0, 20.0),
        Key::EditorDatabaseViewSettingsLayout.t(ctx.locale),
        ctx.palette.text_secondary,
        InlineAlign::Left,
    ));
    const CARD_GAP: f32 = 4.0;
    let card_w = (inner - 2.0 * CARD_GAP) / 3.0;
    for (index, (mode, title, icon)) in options.into_iter().enumerate() {
        let rect = FlowRect::new(
            bounds.x + 6.0 + index as f32 * (card_w + CARD_GAP),
            layout_top + 24.0,
            card_w,
            LAYOUT_CARD,
        );
        let selected = mode == ctx.view.mode;
        let ink = if selected {
            ctx.palette.brand
        } else {
            ctx.palette.text_primary
        };
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(if selected {
                ctx.palette.hover
            } else {
                ctx.palette.panel
            }),
            border: Some(ctx.palette.border),
            radius: 6.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(rect.x + (rect.w - 24.0) * 0.5, rect.y + 6.0, 24.0, 24.0),
            icon: IconPaint::from_def(icon),
            color: ink,
        });
        prims.push(label(
            ctx,
            FlowRect::new(rect.x, rect.y + 30.0, rect.w, 22.0),
            title.t(ctx.locale),
            ink,
            InlineAlign::Center,
        ));
        if !selected {
            hits.push(DatabaseAuthoringHit {
                rect,
                kind: Hit::SetViewLayout { mode },
                scrolls_x: false,
            });
        }
    }

    let shown = shown_property_count(ctx.data, ctx.view);
    let filters = ctx
        .view
        .filter
        .as_ref()
        .and_then(|filter| filter.get("conditions"))
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let sorts = parse_sort_rules(ctx.view.sort.as_ref()).len();
    let group_name = super::resolve_effective_group_by(ctx.view, ctx.data)
        .as_ref()
        .and_then(|group| {
            ctx.data
                .columns
                .iter()
                .find(|col| col.id == group.column_id)
        })
        .map_or("", |col| col.name.as_str());
    let active = |count: usize| {
        if count == 0 {
            String::new()
        } else {
            i18n::editor_database_view_settings_active_count(ctx.locale, &count)
        }
    };
    let mut rows = vec![
        (
            Key::EditorDatabaseProperties,
            &icons::INFO,
            i18n::editor_database_view_settings_shown_count(ctx.locale, &shown),
            Hit::ToolbarProperties,
        ),
        (
            Key::EditorCommonFilter,
            &icons::FILTER,
            active(filters),
            Hit::ToolbarToggleFilter,
        ),
    ];
    rows.push((
        Key::EditorCommonSort,
        &icons::SORT,
        active(sorts),
        Hit::ToolbarToggleSort,
    ));
    if ctx.view.mode == DatabaseViewMode::Calendar {
        let (start, end) = super::calendar_edit::resolve_calendar_date_columns(ctx.view, ctx.data);
        let column_name = |id, fallback| {
            ctx.data
                .columns
                .iter()
                .find(|col| Some(col.id.as_str()) == id)
                .map_or_else(|| String::from(fallback), |col| col.name.clone())
        };
        rows.extend([
            (
                Key::EditorDatabaseCalendarBy,
                &icons::TODAY,
                column_name(start, ""),
                Hit::View(DatabaseViewAction::OpenCalendarDate { end: false }),
            ),
            (
                Key::EditorDatabaseEndDate,
                &icons::DATE_TIME,
                column_name(end, Key::EditorDatabaseNone.t(ctx.locale)),
                Hit::View(DatabaseViewAction::OpenCalendarDate { end: true }),
            ),
        ]);
    } else {
        rows.push((
            Key::EditorDatabaseViewSettingsGroup,
            &icons::GROUPING,
            group_name.into(),
            Hit::ToolbarToggleGroupBy,
        ));
    }
    rows.push((
        Key::EditorDatabaseViewSettingsDuplicateView,
        &icons::DUPLICATE,
        String::new(),
        Hit::ViewMenu(ViewMenuAction::Duplicate),
    ));
    if ctx.data.views.len() > 1 {
        rows.push((
            Key::EditorDatabaseViewSettingsDeleteView,
            &icons::DELETE,
            String::new(),
            Hit::ViewMenu(ViewMenuAction::Delete),
        ));
    }
    let mut y = layout_top + 28.0 + LAYOUT_CARD;
    for (title, icon, detail, kind) in rows {
        if !touch
            && matches!(
                kind,
                Hit::ToolbarProperties
                    | Hit::View(DatabaseViewAction::OpenCalendarDate { end: false })
                    | Hit::ViewMenu(ViewMenuAction::Duplicate)
            )
        {
            prims.push(DbRenderCtx::hairline(
                FlowRect::new(bounds.x + 6.0, y + 4.0, inner, 1.0),
                ctx.palette.border,
            ));
            y += GROUP_DIVIDER;
        }
        let rect = FlowRect::new(bounds.x + 6.0, y, inner, ROW);
        y += ROW;
        let forward = matches!(
            kind,
            Hit::ToolbarProperties
                | Hit::ToolbarToggleFilter
                | Hit::ToolbarToggleSort
                | Hit::ToolbarToggleGroupBy
                | Hit::View(DatabaseViewAction::OpenCalendarDate { .. })
        );
        let (bg, icon_color, ink) =
            ctx.menu_item_colors(rect, kind == Hit::ViewMenu(ViewMenuAction::Delete));
        if let Some(fill) = bg {
            prims.push(DatabasePrim::Quad {
                rect,
                fill: Some(fill),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(rect.x + 6.0, rect.y + 6.0, 16.0, 16.0),
            icon: IconPaint::from_def(icon),
            color: icon_color,
        });
        prims.push(label(
            ctx,
            FlowRect::new(rect.x + 28.0, rect.y, inner - 32.0, ROW),
            title.t(ctx.locale),
            ink,
            InlineAlign::Left,
        ));
        if forward {
            prims.push(label(
                ctx,
                FlowRect::new(rect.x + 106.0, rect.y, inner - 130.0, ROW),
                &detail,
                ctx.palette.text_secondary,
                InlineAlign::Right,
            ));
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(rect.right() - 20.0, rect.y + 6.0, 16.0, 16.0),
                icon: IconPaint::from_def(&icons::ARROW_RIGHT_SMALL),
                color: ctx.palette.icon,
            });
        }
        hits.push(DatabaseAuthoringHit {
            rect,
            kind,
            scrolls_x: false,
        });
    }
}

/// The implicit `title` property of a database whose columns hold none, which the Table shows
/// (`has_title_column`). `0.27.5` lists it among the properties of every view
/// (`fixedProperties$`).
pub(super) fn implicit_title_property(
    data: &DatabaseData,
    view: &DatabaseView,
    locale: i18n::Locale,
) -> Option<DatabaseColumn> {
    let id = implicit_title_col_id(data, view);
    (has_title_column(data, view)
        && data
            .columns
            .iter()
            .all(|col| col.id != id && col.column_type != "title"))
    .then(|| DatabaseColumn {
        id: id.into(),
        column_type: "title".into(),
        name: Key::EditorDatabaseColumnTitle.t(locale).into(),
        data: serde_json::Value::Null,
    })
}

/// The properties of a view in their order (`0.27.5` `propertiesRaw$`): `ordered_properties`
/// with the implicit `title` property at its place in `view.columns`, else first.
pub(super) fn settings_properties<'a>(
    data: &'a DatabaseData,
    view: &DatabaseView,
    title: Option<&'a DatabaseColumn>,
) -> Vec<&'a DatabaseColumn> {
    let mut properties = ordered_properties(data, view);
    if let Some(title) = title {
        let place = |id: &str| view.columns.iter().position(|col| col.id == id);
        let at = place(&title.id).map_or(0, |at| {
            properties
                .iter()
                .filter(|col| place(&col.id).is_some_and(|i| i < at))
                .count()
        });
        properties.insert(at, title);
    }
    properties
}

fn shown_property_count(data: &DatabaseData, view: &DatabaseView) -> usize {
    let title = implicit_title_property(data, view, i18n::Locale::En);
    settings_properties(data, view, title.as_ref())
        .into_iter()
        .filter(|col| !property_hidden(view, col))
        .count()
}

pub(super) fn property_hidden(view: &DatabaseView, property: &DatabaseColumn) -> bool {
    if property.column_type == "title" {
        return false;
    }
    let id = &property.id;
    if view.mode == DatabaseViewMode::Calendar {
        return view
            .card
            .as_ref()
            .is_none_or(|card| !card.visible_property_ids.contains(id));
    }
    view.columns
        .iter()
        .any(|col| col.id == *id && col.hide == Some(true))
}

pub(super) fn set_calendar_properties(
    page: &mut PageDocSession,
    block_id: &str,
    view: &DatabaseView,
    visible: &[String],
    now_ms: u64,
) -> DocResult<bool> {
    if view
        .card
        .as_ref()
        .map_or(&[][..], |card| card.visible_property_ids.as_slice())
        == visible
    {
        return Ok(false);
    }
    let commit = page.structural_edit(now_ms, |page| {
        set_view_nested_field(
            page,
            block_id,
            &view.id,
            "card",
            "visiblePropertyIds",
            json_to_session_value(&json!(visible)),
        )
    })?;
    Ok(commit.is_some())
}

pub(super) fn handle_properties(
    page: &mut PageDocSession,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    kind: &Hit,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    match kind {
        Hit::SetAllPropertiesHidden { hidden } => {
            if view.mode == DatabaseViewMode::Calendar {
                let visible = data
                    .columns
                    .iter()
                    .filter(|col| !hidden && col.id != "type" && col.column_type != "title")
                    .map(|col| col.id.clone())
                    .collect::<Vec<_>>();
                let changed = set_calendar_properties(page, block_id, view, &visible, now_ms)?;
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: changed,
                });
            }
            let commit = page.structural_edit(now_ms, |page| {
                for column in data
                    .columns
                    .iter()
                    .filter(|col| col.id != "type" && col.column_type != "title")
                {
                    page.set_database_view_column_hidden(
                        block_id, &view.id, &column.id, *hidden, now_ms,
                    )?;
                }
                Ok(())
            })?;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        Hit::SetColumnHidden { column_id, hidden } => {
            if data
                .columns
                .iter()
                .all(|col| col.id != *column_id || col.column_type == "title")
            {
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            if view.mode == DatabaseViewMode::Calendar {
                let mut visible = view
                    .card
                    .as_ref()
                    .map_or_else(Vec::new, |card| card.visible_property_ids.clone());
                if *hidden {
                    visible.retain(|id| id != column_id);
                } else if !visible.contains(column_id) {
                    visible.push(column_id.clone());
                }
                let changed = set_calendar_properties(page, block_id, view, &visible, now_ms)?;
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: changed,
                });
            }
            let commit = page
                .set_database_view_column_hidden(block_id, &view.id, column_id, *hidden, now_ms)?;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        Hit::ReorderProperty {
            column_id,
            to_index,
        } => {
            let title = implicit_title_property(data, view, i18n::Locale::En);
            let columns = settings_properties(data, view, title.as_ref());
            let source = columns.iter().find(|col| col.id == *column_id);
            let target = columns.get(*to_index);
            let to_index = match (source, target) {
                (Some(_), Some(target)) if view.mode != DatabaseViewMode::Calendar => {
                    stored_column_order(data, view)
                        .iter()
                        .position(|id| *id == target.id)
                }
                _ => None,
            };
            let commit = match to_index {
                Some(index) => {
                    page.reorder_database_view_column(block_id, &view.id, column_id, index, now_ms)?
                }
                None => None,
            };
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }

        _ => Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::RichText;

    use super::*;
    use crate::database::view_tabs::{default_table_view, measure_view_menu};

    #[test]
    fn properties_list_and_shown_count_include_the_implicit_title() {
        let column = |id: &str, column_type: &str| DatabaseColumn {
            id: id.into(),
            column_type: column_type.into(),
            name: id.into(),
            data: serde_json::Value::Null,
        };
        let hidden = |id: &str| blocksuite_playground_doc::read::DatabaseViewColumn {
            id: id.into(),
            width: None,
            hide: Some(true),
            stat_calc_type: None,
        };
        let shown = |id: &str| blocksuite_playground_doc::read::DatabaseViewColumn {
            hide: None,
            ..hidden(id)
        };
        // (columns, view columns, listed IDs, shown count)
        let cases = [
            (
                vec![column("num", "number")],
                vec![],
                vec!["title", "num"],
                2,
            ),
            (
                vec![column("num", "number"), column("sel", "select")],
                vec![shown("num"), shown("title"), hidden("sel")],
                vec!["num", "title", "sel"],
                2,
            ),
            (
                vec![column("name", "title"), column("num", "number")],
                vec![],
                vec!["name", "num"],
                2,
            ),
        ];
        for (columns, view_columns, listed, count) in cases {
            let mut view = default_table_view(crate::i18n::Locale::En);
            view.columns = view_columns;
            view.header = Some(blocksuite_playground_doc::read::DatabaseViewHeader {
                title_column: Some("title".into()),
                icon_column: None,
                image_column: None,
                cover_column: None,
            });
            let data = DatabaseData {
                title: RichText::default(),
                columns,
                rows: Vec::new(),
                views: vec![view.clone()],
                cells: BTreeMap::new(),
            };
            let title = implicit_title_property(&data, &view, crate::i18n::Locale::En);
            let ids: Vec<_> = settings_properties(&data, &view, title.as_ref())
                .iter()
                .map(|col| col.id.as_str())
                .collect();
            assert_eq!(ids, listed);
            assert_eq!(shown_property_count(&data, &view), count, "{listed:?}");
        }
    }

    #[test]
    fn calendar_properties_list_the_implicit_title_that_the_card_names() {
        let mut view = default_table_view(crate::i18n::Locale::En);
        view.mode = DatabaseViewMode::Calendar;
        view.card = Some(blocksuite_playground_doc::read::DatabaseCalendarCard {
            title_column_id: Some("title".into()),
            visible_property_ids: Vec::new(),
        });
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![DatabaseColumn {
                id: "due".into(),
                column_type: "date".into(),
                name: "Due".into(),
                data: serde_json::Value::Null,
            }],
            rows: Vec::new(),
            views: vec![view.clone()],
            cells: BTreeMap::new(),
        };
        let title = implicit_title_property(&data, &view, crate::i18n::Locale::En);
        let ids: Vec<_> = settings_properties(&data, &view, title.as_ref())
            .iter()
            .map(|col| col.id.as_str())
            .collect();
        assert_eq!(ids, ["title", "due"]);
        assert_eq!(shown_property_count(&data, &view), 1);
    }

    #[test]
    fn properties_reorder_moves_the_implicit_title_and_a_property_past_each_other() {
        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        };

        let mut page = PageDocSession::new("properties", 11).unwrap();
        page.add_block(
            "db",
            BlockSpec::Database(DatabaseSpec {
                columns: vec![DatabaseColumnSpec {
                    id: "num".into(),
                    column_type: "number".into(),
                    name: "num".into(),
                    data: json!({}),
                }],
                views: vec![DatabaseViewSpec {
                    id: "table".into(),
                    name: "Table View".into(),
                    mode: "table".into(),
                    raw: json!({ "columns": [], "header": { "titleColumn": "title" } }),
                }],
                ..Default::default()
            }),
            None,
            None,
            1,
        )
        .unwrap();
        let read = |page: &PageDocSession| {
            let snapshot = page.read_page_snapshot().unwrap();
            let BlockContent::Database(data) = &snapshot.block("db").unwrap().content else {
                panic!("expected a database");
            };
            data.clone()
        };
        // (moved property, target row, listed IDs after the move)
        let moves = [
            ("num", 0, ["num", "title"]),
            ("title", 0, ["title", "num"]),
            ("title", 1, ["num", "title"]),
        ];
        for (at, (column_id, to_index, listed)) in moves.into_iter().enumerate() {
            let data = read(&page);
            let view = data.views[0].clone();
            let kind = Hit::ReorderProperty {
                column_id: column_id.into(),
                to_index,
            };
            let result =
                handle_properties(&mut page, "db", &data, &view, &kind, 2 + at as u64).unwrap();
            assert!(result.doc_mutated, "{column_id} to {to_index}");
            let data = read(&page);
            let view = &data.views[0];
            let title = implicit_title_property(&data, view, crate::i18n::Locale::En);
            let ids: Vec<_> = settings_properties(&data, view, title.as_ref())
                .iter()
                .map(|col| col.id.as_str())
                .collect();
            assert_eq!(ids, listed, "{column_id} to {to_index}");
        }
    }

    #[test]
    fn view_settings_and_view_menu_measure_include_desktop_input_and_calendar_dividers() {
        let table_view = default_table_view(crate::i18n::Locale::En);
        let mut cal_view = default_table_view(crate::i18n::Locale::En);
        cal_view.id = "cal-1".into();
        cal_view.mode = DatabaseViewMode::Calendar;

        let data = DatabaseData {
            title: RichText::default(),
            columns: Vec::new(),
            rows: Vec::new(),
            views: vec![table_view.clone(), cal_view.clone()],
            cells: BTreeMap::new(),
        };

        let table_settings = ViewMenuState {
            view_id: table_view.id.clone(),
            name_draft: table_view.name.clone(),
            initial_name: table_view.name.clone(),
            settings: true,
        };
        let cal_settings = ViewMenuState {
            view_id: cal_view.id.clone(),
            name_draft: cal_view.name.clone(),
            initial_name: cal_view.name.clone(),
            settings: true,
        };
        let tab_menu = ViewMenuState {
            view_id: table_view.id.clone(),
            name_draft: table_view.name.clone(),
            initial_name: table_view.name.clone(),
            settings: false,
        };

        // Desktop view settings: 4 dividers for Table (2 around rename input + 2 group dividers),
        // 5 dividers for Calendar (+1 Calendar date-range group divider), 0 on touch.
        assert_eq!(
            measure(&data, &table_settings, false).1 - measure(&data, &table_settings, true).1,
            4.0 * GROUP_DIVIDER
        );
        assert_eq!(
            measure(&data, &cal_settings, false).1 - measure(&data, &cal_settings, true).1,
            5.0 * GROUP_DIVIDER
        );
        // Desktop view tab menu: 2 dividers (below rename input + before Duplicate), 0 on touch.
        assert_eq!(
            measure_view_menu(&data, &tab_menu, false).1
                - measure_view_menu(&data, &tab_menu, true).1,
            2.0 * GROUP_DIVIDER
        );
    }

    #[test]
    fn view_settings_properties_and_view_menu_edit_view_use_official_info_icon() {
        use crate::{
            FormFactor,
            database::{
                DatabaseUiState,
                view_tabs::{ViewMenuAction, view_menu_rows},
            },
            theme::PlaygroundTheme,
        };
        use ui::{AppContext as _, Application, Direction, HeadlessPlatform, WindowOptions};

        let table_view = default_table_view(crate::i18n::Locale::En);
        let data = DatabaseData {
            title: RichText::default(),
            columns: Vec::new(),
            rows: Vec::new(),
            views: vec![table_view.clone()],
            cells: BTreeMap::new(),
        };
        let menu = ViewMenuState {
            view_id: table_view.id.clone(),
            name_draft: table_view.name.clone(),
            initial_name: table_view.name.clone(),
            settings: true,
        };
        let edit_icon = view_menu_rows(&data, &menu)
            .find_map(|(action, _, icon)| (action == ViewMenuAction::EditView).then_some(icon));
        assert_eq!(edit_icon, Some(&icons::INFO));
        assert_eq!(icons::icon_by_name("InfoIcon"), Some(&icons::INFO));

        let theme = PlaygroundTheme::Light;
        let ui_state = DatabaseUiState::default();
        let titles = BTreeMap::new();
        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).expect("register fonts"));
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let mut prims = Vec::new();
        let mut hits = Vec::new();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let ctx = DbRenderCtx {
                    data: &data,
                    view: &table_view,
                    rows: &[],
                    selectable_rows: &[],
                    ui_state: &ui_state,
                    theme,
                    palette: theme.palette(),
                    direction: Direction::Ltr,
                    locale: crate::i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    width: 600.0,
                    mobile_readonly: false,
                    now_ms: 0,
                    offset_at_ms: &|_| 0,
                    page_titles: &titles,
                    pointer_in_view: None,
                    window,
                    cell_cache: None,
                };
                render_rows(
                    &ctx,
                    FlowRect::new(0.0, 0.0, 220.0, 320.0),
                    40.0,
                    &mut prims,
                    &mut hits,
                );
            })
            .unwrap();
        });
        let props_hit = hits
            .iter()
            .find(|hit| hit.kind == Hit::ToolbarProperties)
            .expect("Properties row hit");
        assert!(prims.iter().any(|prim| match prim {
            DatabasePrim::Icon { rect, icon, .. } => {
                icon.key() == icons::INFO.name
                    && rect.y >= props_hit.rect.y
                    && rect.bottom() <= props_hit.rect.bottom()
            }
            _ => false,
        }));
    }
}
