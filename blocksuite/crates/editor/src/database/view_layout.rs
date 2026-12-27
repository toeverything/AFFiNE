//! Changes to a database view's layout.

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseColumn, DatabaseData, DatabaseView, DatabaseViewMode},
    schema::json_to_session_value,
    session::PageDocSession,
};
use serde_json::json;
use y_octo::{Any, SessionReadValue, SessionValue, TypeTarget};

use crate::i18n::{Key, Locale};

use super::{
    AuthoringActionResult, DatabaseFlowState,
    authoring_id::DatabaseIdAllocator,
    column_ops::next_column_name,
    filter_sort_bar::build_group_by_for_column,
    next_tag_color,
    wire_entries::{database_field, field, find_entry},
};

/// `0.27.5` `KANBAN_DEFAULT_STATUS_OPTIONS`, written as document data like the JS defaults.
const KANBAN_STATUS_OPTIONS: [&str; 3] = ["Todo", "In Progress", "Done"];

/// The first property that a Kanban view can group by (`0.27.5` `pickKanbanGroupColumn`).
pub(super) fn kanban_group(data: &DatabaseData) -> Option<&DatabaseColumn> {
    data.columns.iter().find(|col| {
        matches!(
            col.column_type.as_str(),
            "select" | "multi-select" | "checkbox"
        )
    })
}

/// The `groupBy` and the property IDs of a new Kanban view (`0.27.5` `resolveKanbanGroupBy`
/// and `kanbanViewModel.defaultData`). Without a property to group by, it appends a `Status`
/// select property with the default options to `prop:columns` in the open transaction of `page`,
/// as `ensureKanbanGroupColumn` does, with the IDs that [`kanban_group_or_status_ids`] gave.
pub(super) fn kanban_view_fields(
    page: &mut PageDocSession,
    block_id: &str,
    data: &DatabaseData,
    group: Result<&DatabaseColumn, &[String; 4]>,
) -> DocResult<(serde_json::Value, serde_json::Value)> {
    let mut properties: Vec<&str> = Vec::new();
    if data.columns.iter().all(|col| col.column_type != "title") {
        properties.push("title");
    }
    properties.extend(data.columns.iter().map(|col| col.id.as_str()));
    let (column_id, name) = match group {
        Ok(column) => (column.id.clone(), build_group_by_for_column(column).name),
        Err([id, options @ ..]) => {
            let options: Vec<_> = KANBAN_STATUS_OPTIONS
            .iter()
            .zip(options)
            .enumerate()
            .map(|(i, (value, option))| {
                json!({ "id": option, "value": value, "color": next_tag_color(i) })
            })
            .collect();
            let column = json_to_session_value(&json!({
                "id": id,
                "type": "select",
                "name": next_column_name(data, "Status"),
                "data": { "options": options },
            }));
            page.inner_mut()
                .array_push(&database_field(block_id, "prop:columns"), vec![column])?;
            (id.clone(), "select".into())
        }
    };
    if data.columns.iter().all(|col| col.id != column_id) {
        properties.push(&column_id);
    }
    let columns: Vec<_> = properties.iter().map(|id| json!({ "id": id })).collect();
    let hide_empty = !matches!(name.as_str(), "select" | "multi-select");
    let group_by = json!({
        "type": "groupBy", "columnId": column_id, "name": name, "hideEmpty": hide_empty,
    });
    Ok((group_by, json!(columns)))
}

/// The property to group a new Kanban view by, else the property and option IDs of the `Status`
/// property that the view adds.
fn kanban_group_or_status_ids<'a>(
    data: &'a DatabaseData,
    ids: &mut DatabaseIdAllocator<'_>,
) -> Result<&'a DatabaseColumn, [String; 4]> {
    kanban_group(data).ok_or_else(|| {
        [
            ids.next("col"),
            ids.next("opt"),
            ids.next("opt"),
            ids.next("opt"),
        ]
    })
}

/// Append a new view of `mode` with the `0.27.5` `defaultName` and `defaultData` of its view
/// model and activate it (`ViewManagerBase.viewAdd`). A Kanban view without a property to group
/// by adds a `Status` property in the same undo step.
pub(super) fn add_view(
    page: &mut PageDocSession,
    flow: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    mode: &DatabaseViewMode,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let name = match mode {
        DatabaseViewMode::Table => Key::EditorDatabaseViewTabsTableView,
        DatabaseViewMode::Kanban => Key::EditorDatabaseViewTabsKanbanView,
        DatabaseViewMode::Calendar => Key::EditorDatabaseViewTabsCalendarView,
        DatabaseViewMode::Unknown(_) => {
            return Ok(AuthoringActionResult {
                handled: false,
                doc_mutated: false,
            });
        }
    };
    let mut ids = DatabaseIdAllocator::new(page, data);
    let view_id = ids.next("view");
    let group =
        (*mode == DatabaseViewMode::Kanban).then(|| kanban_group_or_status_ids(data, &mut ids));
    let title = data
        .columns
        .iter()
        .find(|col| col.column_type == "title")
        .map_or("title", |col| col.id.as_str());
    let filter = json!({ "type": "group", "op": "and", "conditions": [] });
    let commit = page.structural_edit(now_ms, |page| {
        let mut view = json!({
            "id": view_id,
            // The view name is document data in the language of `0.27.5`.
            "name": name.t(Locale::En),
            "mode": mode.as_str(),
            "filter": filter,
        });
        if *mode == DatabaseViewMode::Calendar {
            view["date"] = json!({});
            view["card"] = json!({ "titleColumnId": title, "visiblePropertyIds": [] });
            view["sources"] = json!({ "workspaceCalendar": { "enabled": true } });
            view["ui"] = json!({});
        } else {
            view["columns"] = json!([]);
            view["header"] = json!({ "titleColumn": title, "iconColumn": "type" });
        }
        if let Some(group) = &group {
            let group = group.as_ref().map(|column| *column);
            let (group_by, columns) = kanban_view_fields(page, block_id, data, group)?;
            view["columns"] = columns;
            view["groupBy"] = group_by;
            view["groupProperties"] = json!([]);
        }
        page.inner_mut().array_push(
            &database_field(block_id, "prop:views"),
            vec![json_to_session_value(&view)],
        )?;
        Ok(())
    })?;
    if commit.is_some() {
        flow.set_active_view(block_id, view_id);
        flow.authoring_mut(block_id).dismiss_popovers();
    }
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: commit.is_some(),
    })
}

pub(super) fn set_layout(
    page: &mut PageDocSession,
    flow: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    mode: &DatabaseViewMode,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let state = flow.state_for(block_id);
    let menu = state
        .authoring
        .view_menu
        .as_ref()
        .filter(|m| m.settings && m.view_id == view.id);
    let Some(menu) = menu else {
        return Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        });
    };
    if view.mode == *mode || matches!(mode, DatabaseViewMode::Unknown(_)) {
        return Ok(AuthoringActionResult {
            handled: true,
            doc_mutated: false,
        });
    }
    let title_column = data
        .columns
        .iter()
        .find(|col| col.column_type == "title")
        .map_or("title", |col| col.id.as_str());
    let name = (menu.name_draft != menu.initial_name).then_some(&menu.name_draft);
    let group = (*mode == DatabaseViewMode::Kanban)
        .then(|| kanban_group_or_status_ids(data, &mut DatabaseIdAllocator::new(page, data)));
    let updated = page.structural_edit(now_ms, |page| {
        let views = database_field(block_id, "prop:views");
        let entries = page.inner().read_array(&views)?;
        let Some(index) = find_entry(page, &entries, &view.id)? else {
            return Ok(());
        };
        let mut replacement = json!({
            "mode": mode.as_str(),

        });
        match mode {
            DatabaseViewMode::Calendar => {
                replacement["date"] = json!({});
                replacement["card"] = json!({
                    "titleColumnId": view.header.as_ref().and_then(|header| header.title_column.as_deref()),
                    "visiblePropertyIds": [],
                });
                replacement["sources"] = json!({ "workspaceCalendar": { "enabled": true } });
                replacement["ui"] = json!({});
            }
            DatabaseViewMode::Table | DatabaseViewMode::Kanban => {
                replacement["columns"] = json!([]);
                if let Some(group) = &group {
                    let group = group.as_ref().map(|column| *column);
                    let (group_by, columns) = kanban_view_fields(page, block_id, data, group)?;
                    replacement["columns"] = columns;
                    replacement["groupBy"] = group_by;
                    replacement["groupProperties"] = json!([]);
                }
                replacement["header"] = if view.mode == DatabaseViewMode::Calendar {
                    let title = if field(page, &entries[index], "card")?.is_some() {
                        view.card.as_ref().and_then(|card| card.title_column_id.as_deref())
                    } else {
                        // Older Calendar views kept the fixed title property in the header.
                        view.header.as_ref().and_then(|header| header.title_column.as_deref())
                            .filter(|id| *id == "title" || data.columns.iter().any(|col| col.id == *id))
                    };
                    json!({ "titleColumn": title })
                } else {
                    json!({ "titleColumn": title_column, "iconColumn": "type" })
                };
            }
            DatabaseViewMode::Unknown(_) => return Ok(()),
        }
        let SessionValue::Map(mut fields) = json_to_session_value(&replacement) else {
            return Ok(());
        };
        let mut keep = vec!["id", "name", "filter", "sort"];
        if matches!(view.mode, DatabaseViewMode::Kanban | DatabaseViewMode::Table)
            && matches!(mode, DatabaseViewMode::Kanban | DatabaseViewMode::Table)
        {
            keep.push("header");
        }
        if view.mode == DatabaseViewMode::Kanban && *mode == DatabaseViewMode::Table {
            keep.push("groupBy");
            fields.push(("groupProperties".into(), SessionValue::Array(Vec::new())));
        }
        for key in &keep {
            if field(page, &entries[index], key)?.is_some() {
                fields.retain(|(name, _)| name.as_str() != *key);
            }
        }
        if let Some(name) = name {
            fields.push(("name".into(), SessionValue::Any(Any::String(name.clone()))));
        }
        match &entries[index] {
            SessionReadValue::Map(id) => {
                let target = TypeTarget::Identity(id.clone());
                for (key, _) in page.inner().read_map(&target)? {
                    if !keep.contains(&key.as_str()) && !fields.iter().any(|(field, _)| *field == key) {
                        page.inner_mut().map_remove(&target, &key)?;
                    }
                }
                for (key, value) in fields {
                    page.inner_mut().map_set(&target, key, value)?;
                }
            }
            SessionReadValue::Any(Any::Object(previous)) => {
                // A legacy plain object has no shared map to edit.
                fields.extend(previous.iter()
                    .filter(|(key, _)| keep.contains(&key.as_str()) && !(key.as_str() == "name" && name.is_some()))
                    .map(|(key, value)| (key.clone(), SessionValue::Any(value.clone()))));
                page.inner_mut().array_remove(&views, index as u64, 1)?;
                page.inner_mut().array_insert(&views, index as u64, vec![SessionValue::Map(fields)])?;
            }
            _ => {}
        }
        Ok(())
    })?.is_some();
    if updated {
        flow.clear_table_focus(block_id);
        flow.authoring_mut(block_id).dismiss_popovers();
    }
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: updated,
    })
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
    };

    use super::*;

    fn seed_with_target(mode: &str, raw: serde_json::Value) -> PageDocSession {
        let view = |id: &str, mode: &str, raw| DatabaseViewSpec {
            id: id.to_string(),
            name: id.to_string(),
            mode: mode.into(),
            raw,
        };
        let mut columns = vec![("status", "select"), ("cost", "number")];
        if mode == "table" {
            columns.insert(0, ("title", "title"));
        }
        let mut page = PageDocSession::new("layouts", 11).unwrap();
        page.add_block(
            "db",
            BlockSpec::Database(DatabaseSpec {
                columns: columns
                    .into_iter()
                    .map(|(id, column_type)| DatabaseColumnSpec {
                        id: id.into(),
                        name: id.into(),
                        column_type: column_type.into(),
                        data: json!({}),
                    })
                    .collect(),
                views: vec![
                    view("before", "table", json!({})),
                    view("target", mode, raw),
                    view("after", "table", json!({})),
                ],
                ..Default::default()
            }),
            None,
            None,
            1,
        )
        .unwrap();
        page.stop_capturing().unwrap();
        page
    }

    fn seed() -> PageDocSession {
        seed_with_target(
            "table",
            json!({
                "columns": [{ "id": "cost" }, { "id": "status" }],
                "filter": { "type": "group", "op": "and", "conditions": [] },
                "sort": {
                    "sortBy": [
                        { "ref": { "type": "ref", "name": "cost" }, "desc": true },
                        { "ref": { "type": "ref", "name": "status" }, "desc": false },
                    ],
                    "manuallySort": ["r2", "r1"],
                },
            }),
        )
    }

    fn data(page: &PageDocSession) -> DatabaseData {
        let snapshot = page.read_page_snapshot().unwrap();
        let BlockContent::Database(db) = &snapshot.block("db").unwrap().content else {
            panic!("expected a database");
        };
        db.clone()
    }

    fn convert(page: &mut PageDocSession, mode: DatabaseViewMode, at: u64) {
        let data = data(page);
        let view = &data.views[1];
        let mut flow = DatabaseFlowState::default();
        flow.set_active_view("db", view.id.clone());
        super::super::view_tabs::open_view_settings(&mut flow, "db", view);
        assert!(
            set_layout(page, &mut flow, "db", &data, view, &mode, at)
                .unwrap()
                .doc_mutated
        );
    }

    /// A database without a title column, with the given columns and one Table view.
    fn seed_columns(columns: &[(&str, &str, &str)]) -> PageDocSession {
        let mut page = PageDocSession::new("layouts", 11).unwrap();
        page.add_block(
            "db",
            BlockSpec::Database(DatabaseSpec {
                columns: columns
                    .iter()
                    .map(|(id, column_type, name)| DatabaseColumnSpec {
                        id: (*id).into(),
                        name: (*name).into(),
                        column_type: (*column_type).into(),
                        data: json!({}),
                    })
                    .collect(),
                views: vec![DatabaseViewSpec {
                    id: "table".into(),
                    name: "Table View".into(),
                    mode: "table".into(),
                    raw: json!({}),
                }],
                ..Default::default()
            }),
            None,
            None,
            1,
        )
        .unwrap();
        page.stop_capturing().unwrap();
        page
    }

    #[test]
    fn new_views_take_default_names_and_kanban_adds_status_in_one_undo_step() {
        let modes = [
            (DatabaseViewMode::Table, "Table View"),
            (DatabaseViewMode::Kanban, "Kanban View"),
            (DatabaseViewMode::Calendar, "Calendar View"),
        ];
        for (mode, name) in modes {
            let mut page = seed_columns(&[("note", "rich-text", "Status")]);
            let before = data(&page);
            let mut flow = DatabaseFlowState::default();
            let result = add_view(&mut page, &mut flow, "db", &before, &mode, 2).unwrap();
            assert!(result.doc_mutated, "{mode:?}");
            let after = data(&page);
            let view = after.views.last().unwrap();
            assert_eq!((view.name.as_str(), &view.mode), (name, &mode));
            assert_eq!(
                flow.state_for("db").active_view_id.as_deref(),
                Some(view.id.as_str())
            );
            if mode == DatabaseViewMode::Kanban {
                let status = after.columns.last().unwrap();
                // `newPropertyName` skips the name of the text property.
                assert_eq!(
                    (status.name.as_str(), status.column_type.as_str()),
                    ("Status 2", "select")
                );
                let options: Vec<_> = status
                    .select_options()
                    .into_iter()
                    .map(|o| o.value)
                    .collect();
                assert_eq!(options, ["Todo", "In Progress", "Done"]);
                let group = view.group_by.as_ref().unwrap();
                assert_eq!(
                    (group.column_id.as_str(), group.name.as_str()),
                    (status.id.as_str(), "select")
                );
                assert_eq!(group.hide_empty, Some(false));
                let ids: Vec<_> = view.columns.iter().map(|col| col.id.as_str()).collect();
                assert_eq!(ids, ["title", "note", status.id.as_str()]);
            } else {
                assert_eq!(after.columns, before.columns);
            }
            if mode == DatabaseViewMode::Calendar {
                assert_eq!(
                    view.date
                        .as_ref()
                        .and_then(|d| d.start_column_id.as_deref()),
                    None
                );
            }
            assert!(page.undo().unwrap().is_some());
            assert_eq!(data(&page), before);
        }
    }

    #[test]
    fn kanban_groups_by_the_first_groupable_property_without_a_new_column() {
        for (columns, column_id, name, hide_empty) in [
            (
                vec![("chk", "checkbox", "Done"), ("sel", "select", "Stage")],
                "chk",
                "boolean",
                true,
            ),
            (
                vec![("num", "number", "Cost"), ("tags", "multi-select", "Tags")],
                "tags",
                "multi-select",
                false,
            ),
        ] {
            let mut page = seed_columns(&columns);
            let before = data(&page);
            let mut flow = DatabaseFlowState::default();
            add_view(
                &mut page,
                &mut flow,
                "db",
                &before,
                &DatabaseViewMode::Kanban,
                2,
            )
            .unwrap();
            let after = data(&page);
            assert_eq!(after.columns, before.columns);
            let group = after.views.last().unwrap().group_by.clone().unwrap();
            assert_eq!(
                (
                    group.column_id.as_str(),
                    group.name.as_str(),
                    group.hide_empty
                ),
                (column_id, name, Some(hide_empty))
            );
        }
    }

    #[test]
    fn title_only_table_converts_to_kanban_with_a_status_property_in_one_undo_step() {
        let mut page = seed_columns(&[]);
        let before = data(&page);
        let view = &before.views[0];
        let mut flow = DatabaseFlowState::default();
        flow.set_active_view("db", view.id.clone());
        super::super::view_tabs::open_view_settings(&mut flow, "db", view);
        let mode = DatabaseViewMode::Kanban;
        let result = set_layout(&mut page, &mut flow, "db", &before, view, &mode, 2).unwrap();
        assert!(result.doc_mutated);
        let after = data(&page);
        let status = &after.columns[0];
        assert_eq!(
            (status.name.as_str(), status.column_type.as_str()),
            ("Status", "select")
        );
        let converted = &after.views[0];
        assert_eq!(converted.mode, DatabaseViewMode::Kanban);
        assert_eq!(converted.group_by.as_ref().unwrap().column_id, status.id);
        assert!(page.undo().unwrap().is_some());
        assert_eq!(data(&page), before);
    }

    #[test]
    fn kanban_from_a_table_without_header_names_the_implicit_title() {
        let mut page = seed_columns(&[("sel", "select", "Stage")]);
        let before = data(&page);
        let view = &before.views[0];
        let mut flow = DatabaseFlowState::default();
        flow.set_active_view("db", view.id.clone());
        super::super::view_tabs::open_view_settings(&mut flow, "db", view);
        let mode = DatabaseViewMode::Kanban;
        set_layout(&mut page, &mut flow, "db", &before, view, &mode, 2).unwrap();
        let after = data(&page);
        let kanban = &after.views[0];
        let header = kanban.header.as_ref().unwrap();
        assert_eq!(header.title_column.as_deref(), Some("title"));
        let title =
            super::super::view_settings::implicit_title_property(&after, kanban, Locale::En);
        let ids: Vec<_> =
            super::super::view_settings::settings_properties(&after, kanban, title.as_ref())
                .iter()
                .map(|col| col.id.as_str())
                .collect();
        assert_eq!(ids, ["title", "sel"]);
    }

    #[test]
    fn calendar_to_kanban_keeps_long_row_title_and_editable_custom_title_property() {
        use crate::{
            block_flow::{FlowRect, FormFactor},
            database::{
                DatabaseAuthoringHitKind, DatabaseAuthoringKey, DatabasePrim, column_icon_name,
                handle_authoring_hit, handle_authoring_key, layout_database_block,
            },
            i18n::Locale,
            theme::{IconPaint, PlaygroundTheme},
        };
        use blocksuite_playground_doc::schema::DatabaseCellSpec;
        use std::collections::BTreeMap;
        use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions};

        let mut page = seed_with_target("calendar", json!({"card": {"titleColumnId": "cost"}}));
        let title = "A long title that wraps across the card while leaving padding on each side. "
            .repeat(3);
        page.add_database_row_with_cells(
            "db",
            "record",
            &title,
            vec![("cost".into(), DatabaseCellSpec::Number(42.0))],
            2,
        )
        .unwrap();
        convert(&mut page, DatabaseViewMode::Kanban, 4);
        let converted = data(&page);
        assert_eq!(
            converted.views[1]
                .header
                .as_ref()
                .unwrap()
                .title_column
                .as_deref(),
            Some("cost")
        );
        let mut flow = DatabaseFlowState::default();
        flow.set_active_view("db", "target");
        let titles = BTreeMap::new();
        let app = Application::with_platform(HeadlessPlatform::new(900, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let layout = |flow: &DatabaseFlowState| {
                    layout_database_block(
                        &converted, &flow.state_for("db"), 860.0, PlaygroundTheme::Light,
                        Direction::Ltr, Locale::En, FormFactor::Desktop, false, 0, &|_| 0,
                        &titles, window,
                    )
                };
                let idle = layout(&flow);
                let edit_hit = |column: &str| idle.authoring_hits.iter().find(|hit| matches!(
                    &hit.kind, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                        if row_id == "record" && column_id == column
                )).unwrap();
                let title_hit = edit_hit("title");
                let cost_hit = edit_hit("cost");
                assert!(idle.prims.iter().any(|prim| matches!(
                    prim, DatabasePrim::Text { x, y, .. } if cost_hit.rect.contains(*x, *y)
                )));
                let box_rect = title_hit.rect;
                let content = FlowRect::new(
                    box_rect.x + 5.0, box_rect.y + 5.0, box_rect.w - 10.0, box_rect.h - 10.0,
                );
                let has_title = |prims: &[DatabasePrim]| prims.iter().any(|prim| matches!(
                    prim, DatabasePrim::Rich { x, y, layout, clip: Some(clip) }
                        if *x == content.x && *y == content.y && *clip == content && layout.lines().len() > 1
                ));
                assert!(has_title(&idle.prims));
                handle_authoring_hit(
                    &mut page, &mut flow, "db", &converted, title_hit, &|_| 0, &std::collections::BTreeMap::new(), 5,
                ).unwrap();
                let editing = layout(&flow);
                assert!(has_title(&editing.prims));
                let rich_hit = editing.active_cell.unwrap().rich_hit.unwrap();
                assert_eq!(rich_hit.rect, content);
                assert_eq!(rich_hit.text_origin, (content.x, content.y));
                for (i, expected) in ["status", "cost"].into_iter().enumerate() {
                    handle_authoring_key(
                        &mut page, &mut flow, "db", &converted, &titles, DatabaseAuthoringKey::Tab,
                        &|_| 0, 6 + i as u64,
                    ).unwrap();
                    assert_eq!(flow.state_for("db").authoring.active_cell.unwrap().column_id, expected);
                }
                let editing_cost = layout(&flow);
                let active_rect = editing_cost.active_cell.unwrap().rect;
                let number_icon = IconPaint::named(column_icon_name("number"));
                let icon_rect = editing_cost
                    .prims
                    .iter()
                    .find_map(|prim| match prim {
                        DatabasePrim::Icon { rect, icon, .. }
                            if cost_hit.rect.contains(rect.x, rect.y)
                                && icon.svg_str() == number_icon.svg_str() =>
                        {
                            Some(*rect)
                        }
                        _ => None,
                    })
                    .unwrap();
                assert!(
                    active_rect.x >= icon_rect.right() + 12.0 - 0.5
                        && active_rect.right() <= cost_hit.rect.right() + 0.5
                        && active_rect.y == cost_hit.rect.y
                        && active_rect.h == cost_hit.rect.h,
                    "scalar editor {active_rect:?} must inset past icon {icon_rect:?} inside {:?}",
                    cost_hit.rect
                );
                flow.authoring_mut("db").active_cell.as_mut().unwrap().draft = "51".into();
                assert!(handle_authoring_key(
                    &mut page, &mut flow, "db", &converted, &titles, DatabaseAuthoringKey::Enter,
                    &|_| 0, 8,
                ).unwrap().doc_mutated);
            }).unwrap()
        });
        let edited = data(&page);
        assert_eq!(edited.cell("record", "cost").unwrap().as_f64(), Some(51.0));
        assert_eq!(edited.rows[0].title, converted.rows[0].title);
    }

    #[test]
    fn calendar_layout_roundtrips_legacy_and_explicit_card_titles() {
        for (legacy, card, expected) in [
            ("title", None, Some("title")),
            ("cost", None, Some("cost")),
            ("deleted", None, None),
            (
                "title",
                Some(json!({ "titleColumnId": "title" })),
                Some("title"),
            ),
            (
                "title",
                Some(json!({ "titleColumnId": "cost" })),
                Some("cost"),
            ),
            (
                "title",
                Some(json!({ "visiblePropertyIds": ["cost"] })),
                None,
            ),
            ("title", Some(json!({ "titleColumnId": null })), None),
            ("title", Some(json!(null)), None),
        ] {
            let mut raw = json!({ "header": { "titleColumn": legacy }, "date": {} });
            if let Some(card) = card {
                raw["card"] = card;
            }
            for mode in [DatabaseViewMode::Table, DatabaseViewMode::Kanban] {
                let mut page = seed_with_target("calendar", raw.clone());
                let original = data(&page);
                let mut replica = PageDocSession::new("layouts", 22).unwrap();
                replica
                    .apply_remote_update_v1(&page.encode_update_v1().unwrap())
                    .unwrap();
                let base = page.encode_state_vector_v1().unwrap();

                convert(&mut page, mode.clone(), 2);
                let converted = data(&page);
                assert_eq!(converted.views[1].mode, mode);
                assert_eq!(
                    converted.views[1]
                        .header
                        .as_ref()
                        .unwrap()
                        .title_column
                        .as_deref(),
                    expected,
                    "{raw}"
                );
                assert_eq!(converted.columns, original.columns);
                replica
                    .apply_remote_update_v1(&page.encode_diff_v1(&base).unwrap())
                    .unwrap();
                assert_eq!(data(&replica), converted);
                let mut reopened = PageDocSession::new("layouts", 33).unwrap();
                reopened
                    .apply_remote_update_v1(&page.encode_update_v1().unwrap())
                    .unwrap();
                assert_eq!(data(&reopened), converted);

                convert(&mut page, DatabaseViewMode::Calendar, 3);
                let current = data(&page);
                let calendar = &current.views[1];
                assert_eq!(
                    calendar.card.as_ref().unwrap().title_column_id.as_deref(),
                    expected
                );
                assert!(page.undo().unwrap().is_some());
                assert_eq!(data(&page), converted);
                assert!(page.undo().unwrap().is_some());
                assert_eq!(data(&page), original);
            }
        }
    }

    #[test]
    fn concurrent_layout_changes_keep_one_shared_view_and_preserve_order() {
        let mut left = seed();
        let views = database_field("db", "prop:views");
        let identity = left.inner().read_array_at(&views, 1).unwrap();
        assert!(matches!(identity, Some(SessionReadValue::Map(_))));
        let mut right = PageDocSession::new("layouts", 22).unwrap();
        right
            .apply_remote_update_v1(&left.encode_update_v1().unwrap())
            .unwrap();
        let base = left.encode_state_vector_v1().unwrap();

        convert(&mut left, DatabaseViewMode::Kanban, 2);
        convert(&mut right, DatabaseViewMode::Calendar, 2);
        let left_change = left.encode_diff_v1(&base).unwrap();
        let right_change = right.encode_diff_v1(&base).unwrap();
        left.apply_remote_update_v1(&right_change).unwrap();
        right.apply_remote_update_v1(&left_change).unwrap();

        let left_data = data(&left);
        let right_data = data(&right);
        assert_eq!(left_data.views, right_data.views);
        let ids: Vec<_> = left_data
            .views
            .iter()
            .map(|view| view.id.as_str())
            .collect();
        assert_eq!(ids, ["before", "target", "after"]);
        for replica in [&left, &right] {
            assert_eq!(replica.inner().read_array_at(&views, 1).unwrap(), identity);
        }
        assert_ne!(left_data.views[1].mode, DatabaseViewMode::Table);
    }

    #[test]
    fn table_and_kanban_preserve_two_sort_rules_in_wire_order_and_undo() {
        let mut page = seed();
        let original = data(&page).views[1].clone();
        let sort = original.sort.as_ref().unwrap();
        let rules = super::super::filter_sort_bar::parse_sort_rules(Some(sort));
        assert_eq!(
            rules
                .iter()
                .map(|r| (r.column_id.as_str(), r.desc))
                .collect::<Vec<_>>(),
            [("cost", true), ("status", false)]
        );
        let views = database_field("db", "prop:views");
        let identity = page.inner().read_array_at(&views, 1).unwrap();
        for (mode, at) in [(DatabaseViewMode::Kanban, 2), (DatabaseViewMode::Table, 3)] {
            convert(&mut page, mode.clone(), at);
            let view = &data(&page).views[1];
            assert_eq!(view.mode, mode);
            assert_eq!(view.sort, original.sort);
            assert_eq!(view.filter, original.filter);
            assert_eq!(page.inner().read_array_at(&views, 1).unwrap(), identity);
        }
        assert!(page.undo().unwrap().is_some());
        assert_eq!(data(&page).views[1].mode, DatabaseViewMode::Kanban);
        assert!(page.undo().unwrap().is_some());
        assert_eq!(data(&page).views[1], original);
    }
}
