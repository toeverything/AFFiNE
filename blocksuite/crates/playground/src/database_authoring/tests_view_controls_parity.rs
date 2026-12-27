use blocksuite_editor::database::{
    ActiveToolbarPanel, DatabaseAuthoringHitKind as Hit, DatabaseViewAction, FilterPanelStep,
    SortPanelStep,
};
use blocksuite_playground_doc::schema::BlockSpec;
use ui::Modifiers;

use super::tests_view_controls::Fixture;
use crate::PlaygroundTheme;

fn overlay_hits(f: &Fixture) -> Vec<Hit> {
    f.update(|v, w, _| {
        let layout = v.flow_layout().unwrap();
        v.database_popover_overlay(&layout, w)
            .map(|(_, ov)| ov.hits.into_iter().map(|h| h.kind).collect())
            .unwrap_or_default()
    })
}

fn block_hits(f: &Fixture) -> Vec<Hit> {
    let db = f.db.clone();
    f.update(|v, _, _| {
        v.flow
            .database_authoring_hits(&db)
            .iter()
            .map(|h| h.kind.clone())
            .collect()
    })
}

fn overlay_geometry(f: &Fixture) -> Option<(f32, bool)> {
    f.update(|v, w, _| {
        let layout = v.flow_layout().unwrap();
        v.database_popover_overlay(&layout, w)
            .map(|(_, ov)| (ov.bounds.w, ov.submenu_bounds.is_some()))
    })
}

fn db_block_height(f: &Fixture) -> f32 {
    let db = f.db.clone();
    f.update(|v, _, _| v.flow_layout().unwrap().block(&db).unwrap().body.height)
}

#[test]
fn desktop_sort_new_sort_summary_pill_and_root_panel_parity() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();

    // 1. Empty sort -> click Sort toolbar icon opens "New sort" with Title and all sortable columns.
    f.click(|hit| *hit == Hit::ToolbarToggleSort);
    let hits = overlay_hits(&f);
    assert!(hits.contains(&Hit::ToolbarAddOrFlipSort {
        column_id: "title".into()
    }));
    assert!(!hits.contains(&Hit::ToolbarSortStartAdd));
    assert!(!hits.contains(&Hit::ToolbarClearAllSorts));

    // 2. Picking a column immediately inserts { desc: false } and enters Sort root detail panel.
    f.click(|hit| matches!(hit, Hit::ToolbarAddOrFlipSort { column_id } if column_id == "title"));
    let sort = f.db().views[0].sort.clone().unwrap();
    assert_eq!(sort["sortBy"].as_array().unwrap().len(), 1);
    assert_eq!(sort["sortBy"][0]["ref"]["name"], "title");
    assert_eq!(sort["sortBy"][0]["desc"], false);

    let root_hits = overlay_hits(&f);
    assert!(root_hits.contains(&Hit::ToolbarClosePanel));
    assert!(root_hits.contains(&Hit::ToolbarSortOpenColumnMenu { index: 0 }));
    assert!(root_hits.contains(&Hit::ToolbarSortOpenOrderMenu { index: 0 }));
    assert!(root_hits.contains(&Hit::ToolbarRemoveSort { index: 0 }));
    assert!(root_hits.contains(&Hit::ToolbarSortStartAdd));
    assert!(root_hits.contains(&Hit::ToolbarClearAllSorts));

    // Table bar collapses to a single "1 Sort" summary pill (no inline dir/remove hits).
    let bar = block_hits(&f);
    assert_eq!(
        bar.iter()
            .filter(|h| matches!(h, Hit::ToolbarOpenSortRoot))
            .count(),
        1
    );
    assert!(!bar.iter().any(|h| matches!(
        h,
        Hit::ToolbarSortOpenOrderMenu { .. } | Hit::ToolbarRemoveSort { .. }
    )));

    // 3. Switch direction to Descending and switch column inside Sort root panel.
    f.click(|hit| *hit == Hit::ToolbarSortOpenOrderMenu { index: 0 });
    assert_eq!(overlay_geometry(&f).map(|(_, sub)| sub), Some(true));
    f.click(|hit| {
        *hit == Hit::ToolbarSortSetOrder {
            index: 0,
            descending: true,
        }
    });
    assert_eq!(
        f.db().views[0].sort.as_ref().unwrap()["sortBy"][0]["desc"],
        true
    );

    f.click(|hit| *hit == Hit::ToolbarSortOpenColumnMenu { index: 0 });
    assert_eq!(overlay_geometry(&f).map(|(_, sub)| sub), Some(true));
    f.click(|hit| {
        matches!(
            hit,
            Hit::ToolbarSortSetColumn {
                index: 0,
                column_id
            } if column_id == "col-start"
        )
    });
    assert_eq!(
        f.db().views[0].sort.as_ref().unwrap()["sortBy"][0]["ref"]["name"],
        "col-start"
    );

    // 4. Add second sort rule -> submenu opens and rule count reaches 2; summary pill remains 1 hit.
    f.click(|hit| *hit == Hit::ToolbarSortStartAdd);
    assert_eq!(overlay_geometry(&f).map(|(_, sub)| sub), Some(true));
    f.click(|hit| matches!(hit, Hit::ToolbarAddOrFlipSort { column_id } if column_id == "title"));
    assert_eq!(
        f.db().views[0].sort.as_ref().unwrap()["sortBy"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        block_hits(&f)
            .iter()
            .filter(|h| matches!(h, Hit::ToolbarOpenSortRoot))
            .count(),
        1
    );

    // 5. Close button dismisses panel, and View Settings -> Sort reopens Sort root panel.
    f.click(|hit| *hit == Hit::ToolbarClosePanel);
    assert!(overlay_geometry(&f).is_none());
    f.view_action(DatabaseViewAction::ToggleViewOptions);
    f.click(|hit| *hit == Hit::ToolbarToggleSort);
    f.update(|v, _, _| {
        let auth = &v.flow.database_state.state_for(&db).authoring;
        assert_eq!(auth.toolbar_panel, Some(ActiveToolbarPanel::Sort));
        assert_eq!(auth.sort_step, SortPanelStep::Root);
        assert!(auth.toolbar_from_settings);
    });

    // 6. Clicking "1 Sort" / "N Sorts" summary pill also opens Sort root panel; Delete clears all sorts.
    f.click(|hit| *hit == Hit::ToolbarClosePanel);
    f.click(|hit| *hit == Hit::ToolbarOpenSortRoot);
    f.update(|v, _, _| {
        let auth = &v.flow.database_state.state_for(&db).authoring;
        assert_eq!(auth.toolbar_panel, Some(ActiveToolbarPanel::Sort));
        assert_eq!(auth.sort_step, SortPanelStep::Root);
    });

    f.click(|hit| *hit == Hit::ToolbarClearAllSorts);
    assert_eq!(
        f.db().views[0].sort.as_ref().unwrap()["sortBy"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert!(overlay_geometry(&f).is_none());
}

#[test]
fn desktop_filter_new_filter_add_group_and_bar_button_parity() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();

    // 1. Toolbar Filter opens "New filter" with columns and "Add filter group".
    f.click(|hit| *hit == Hit::ToolbarToggleFilter);
    let hits = overlay_hits(&f);
    assert!(hits.contains(&Hit::FilterPickColumn {
        column_id: "title".into()
    }));
    assert!(hits.contains(&Hit::FilterPickGroup));

    // 2. Pick column -> ConditionDraft -> Apply adds rule & bar shows "+ Add filter".
    f.click(|hit| matches!(hit, Hit::FilterPickColumn { column_id } if column_id == "title"));
    f.type_text("Alpha");
    f.click(|hit| *hit == Hit::FilterDraftApply);
    assert!(block_hits(&f).contains(&Hit::ToolbarAddFilter));

    // 3. Clicking "+ Add filter" opens New filter -> Add filter group creates real nested group.
    f.click(|hit| *hit == Hit::ToolbarAddFilter);
    assert!(overlay_hits(&f).contains(&Hit::FilterPickGroup));
    f.click(|hit| *hit == Hit::FilterPickGroup);
    f.update(|v, _, _| {
        let auth = &v.flow.database_state.state_for(&db).authoring;
        assert!(matches!(
            auth.filter_step,
            FilterPanelStep::GroupEditor { index: 1 }
        ));
    });
    assert_eq!(
        f.db().views[0].filter.as_ref().unwrap()["conditions"][1]["op"],
        "and"
    );

    f.click(|hit| *hit == Hit::FilterGroupToggleOp { index: 1 });
    assert_eq!(
        f.db().views[0].filter.as_ref().unwrap()["conditions"][1]["op"],
        "or"
    );

    f.click(|hit| *hit == Hit::FilterGroupStartAddRule { index: 1 });
    f.click(|hit| matches!(hit, Hit::FilterPickColumn { column_id } if column_id == "col-start"));
    assert_eq!(
        f.db().views[0].filter.as_ref().unwrap()["conditions"][1]["conditions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    f.click(|hit| *hit == Hit::FilterGroupDelete { index: 1 });
    assert_eq!(
        f.db().views[0].filter.as_ref().unwrap()["conditions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn desktop_inline_search_and_no_records_removed_when_empty() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();
    let initial_h = db_block_height(&f);

    // 1. Clicking magnifying glass Search expands inline inside toolbar with NO floating popover.
    f.view_action(DatabaseViewAction::ToggleSearch);
    assert!(
        overlay_geometry(&f).is_none(),
        "Search must expand inline without popover"
    );
    f.update(|v, _, _| {
        assert!(v.flow.database_state.state_for(&db).authoring.search_open);
    });
    let _ = f.hit_rect(|hit| *hit == Hit::ToolbarSearchInput);

    // 2. Typing non-matching query leaves 0 rows and removes "No records" row (5 * 34px removed).
    f.type_text("zzzz_nomatch");
    let empty_h = db_block_height(&f);
    assert!(
        (initial_h - empty_h - 170.0).abs() < 1.0,
        "expected 5 rows (170px) removed without extra No records row: {initial_h} -> {empty_h}"
    );
    assert!(block_hits(&f).contains(&Hit::View(DatabaseViewAction::ClearSearch)));

    // 3. Escape clears query and collapses inline search box.
    f.key("escape", Modifiers::default());
    f.update(|v, _, _| {
        let st = v.flow.database_state.state_for(&db);
        assert!(st.search_query.is_empty());
        assert!(!st.authoring.search_open);
    });
}

#[test]
fn implicit_title_column_included_in_new_sort_and_new_filter() {
    use blocksuite_playground_doc::schema::{
        DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
    };
    use serde_json::json;
    let mut f = Fixture::open(PlaygroundTheme::Light);
    let db_id = "db-no-explicit-title".to_string();
    let mut doc = crate::room_client::DocState::new("db-no-title", 92).expect("doc");
    doc.workspace.initialize_meta().unwrap();
    doc.workspace
        .create_page(crate::HOME_PAGE_ID, "No Title Col", 1_773_000_000_000)
        .unwrap();
    {
        let page = doc.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "No Title Col".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "p-note",
            BlockSpec::Note { xywh: None },
            Some("p-root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "No Explicit Title".into(),
                columns: vec![DatabaseColumnSpec {
                    id: "col-est".into(),
                    column_type: "number".into(),
                    name: "Estimate".into(),
                    data: json!({}),
                }],
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "header": { "titleColumn": "title" },
                        "columns": [
                            { "id": "title", "width": 180 },
                            { "id": "col-est", "width": 100 }
                        ]
                    }),
                }],
                cells: Default::default(),
            }),
            Some("p-note"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "r-only",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Row".into(),
            },
            Some(&db_id),
            None,
            4,
        )
        .unwrap();
    }
    f.update(|v, _, cx| {
        v.set_document(doc, cx);
        cx.notify();
    });
    f.db = db_id;
    f.click(|hit| *hit == Hit::ToolbarToggleSort);
    assert!(
        overlay_hits(&f).contains(&Hit::ToolbarAddOrFlipSort {
            column_id: "title".into()
        }),
        "New sort must include Title"
    );
    f.key("escape", Modifiers::default());

    f.click(|hit| *hit == Hit::ToolbarToggleFilter);
    assert!(
        overlay_hits(&f).contains(&Hit::FilterPickColumn {
            column_id: "title".into()
        }),
        "New filter must include Title"
    );
}

#[test]
fn inline_search_lifecycle_blur_navigation_and_viewport_clip_parity() {
    use blocksuite_editor::block_flow::{FlowRect, PageViewport};
    use ui::point;

    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();

    // 1. Empty query folds back on outside dismiss, blank-area click, view switch, and readonly.
    for trigger in ["dismiss", "blank_click", "switch_view", "readonly"] {
        f.view_action(DatabaseViewAction::ToggleSearch);
        f.update(|v, _, _| {
            assert!(v.flow.database_state.state_for(&db).authoring.search_open);
            assert!(v.database_input.is_some());
            assert_eq!(
                v.active_database_authoring_block().as_deref(),
                Some(db.as_str())
            );
        });
        match trigger {
            "dismiss" => {
                f.update(|v, _, cx| {
                    v.dismiss_all_database_authoring(None, cx);
                });
            }
            "blank_click" => {
                let pt = f.update(|v, w, _| {
                    let r = v
                        .database_local_rect_to_screen(
                            &db,
                            FlowRect::new(4.0, 4.0, 2.0, 2.0),
                            false,
                            w,
                        )
                        .unwrap();
                    point(ui::px(r.x), ui::px(r.y))
                });
                f.hw.simulate_click(pt);
                f.tick();
            }
            "switch_view" => {
                f.update(|v, w, cx| {
                    v.flow.database_state.set_active_view(&db, "v-kanban");
                    v.sync_database_authoring_input(Some(w), cx);
                    cx.notify();
                });
                f.update(|v, _, cx| {
                    assert!(!v.flow.database_state.state_for(&db).authoring.search_open);
                    assert!(v.database_input.is_none());
                    v.flow.database_state.set_active_view(&db, "v-table");
                    cx.notify();
                });
            }
            "readonly" => {
                f.update(|v, _, cx| v.set_page_readonly(true, cx));
            }
            _ => unreachable!(),
        }
        f.update(|v, _, cx| {
            let st = v.flow.database_state.state_for(&db);
            assert!(!st.authoring.search_open, "{trigger}");
            assert!(v.database_input.is_none(), "{trigger}");
            assert_eq!(v.active_database_authoring_block(), None, "{trigger}");
            if trigger == "readonly" {
                v.set_page_readonly(false, cx);
            }
        });
        assert!(block_hits(&f).contains(&Hit::View(DatabaseViewAction::ToggleSearch)));
    }

    // 2. Active `search_open` yields priority over table navigation; blurring a non-empty query
    //    turns it into a static box that never reclaims IME focus when navigating table cells.
    let db_data = f.db();
    f.update(|v, _, _| {
        v.flow
            .database_state
            .focus_table_cell(&db, &db_data, ("r1".into(), "title".into()), None);
        assert!(v.database_navigation_ready(&db));
    });
    f.view_action(DatabaseViewAction::ToggleSearch);
    f.type_text("Card");
    f.update(|v, _, _| {
        assert!(!v.database_navigation_ready(&db));
    });

    // Scrolled past top fold -> inline search elements clip completely.
    f.update(|v, w, _| {
        let layout = v.flow_layout().unwrap();
        let block = layout.block(&db).unwrap();
        let vp = PageViewport {
            scroll_y: block.y + block.body.height + 100.0,
            height: 400.0,
            column_x: 168.0,
        };
        assert!(
            v.database_inline_selection_elements(&layout, vp, &v.theme.palette(), 1.0, w)
                .is_empty()
        );
    });

    // Clicking blank area inside table keeps query "Card" as unfocused box and restores nav focus.
    let blank_pt = f.update(|v, w, _| {
        let r = v
            .database_local_rect_to_screen(&db, FlowRect::new(4.0, 4.0, 2.0, 2.0), false, w)
            .unwrap();
        point(ui::px(r.x), ui::px(r.y))
    });
    f.hw.simulate_click(blank_pt);
    f.tick();
    f.update(|v, _, _| {
        let st = v.flow.database_state.state_for(&db);
        assert!(!st.authoring.search_open);
        assert_eq!(st.search_query, "Card");
        assert!(v.database_input.is_none());
        assert!(v.database_navigation_ready(&db));
    });
    assert!(block_hits(&f).contains(&Hit::ToolbarSearchInput));
    assert!(block_hits(&f).contains(&Hit::View(DatabaseViewAction::ClearSearch)));

    // Navigating focused table cells & typing does not reclaim search IME focus.
    f.key("right", Modifiers::default());
    f.update(|v, _, _| {
        assert_eq!(v.flow.database_state.state_for(&db).search_query, "Card");
        assert!(!v.flow.database_state.state_for(&db).authoring.search_open);
        assert!(v.database_input.is_none());
    });
}

#[test]
fn sort_root_and_submenus_clamp_and_scroll_with_many_columns() {
    use blocksuite_editor::database::toolbar_panel_scroll_limit;
    use blocksuite_playground_doc::schema::{
        DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
    };
    use serde_json::json;

    let mut f = Fixture::open(PlaygroundTheme::Light);
    let db_id = "db-many-sorts".to_string();
    let mut doc = crate::room_client::DocState::new("many-sorts", 93).expect("doc");
    doc.workspace.initialize_meta().unwrap();
    doc.workspace
        .create_page(crate::HOME_PAGE_ID, "Many Sorts", 1_773_000_000_000)
        .unwrap();
    let columns: Vec<DatabaseColumnSpec> = (1..=14)
        .map(|i| DatabaseColumnSpec {
            id: format!("col-{i}"),
            column_type: "number".into(),
            name: format!("Col {i}"),
            data: json!({}),
        })
        .collect();
    let sort_rules: Vec<_> = (1..=11)
        .map(|i| json!({ "ref": { "type": "ref", "name": format!("col-{i}") }, "desc": false }))
        .collect();
    {
        let page = doc.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Many Sorts".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "p-note",
            BlockSpec::Note { xywh: None },
            Some("p-root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Many Sorts".into(),
                columns,
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "header": { "titleColumn": "title" },
                        "sort": { "sortBy": sort_rules }
                    }),
                }],
                cells: Default::default(),
            }),
            Some("p-note"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "r-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Row 1".into(),
            },
            Some(&db_id),
            None,
            4,
        )
        .unwrap();
    }
    f.update(|v, _, cx| {
        v.set_document(doc, cx);
        cx.notify();
    });
    f.db = db_id.clone();

    // Open Sort root panel with 11 active rules: clamped to 360px, footer pinned inside bounds.
    f.click(|hit| *hit == Hit::ToolbarToggleSort);
    f.update(|v, w, _| {
        let layout = v.flow_layout().unwrap();
        let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
        assert!(
            ov.bounds.h <= 360.0 + 0.5,
            "Root panel must clamp at 360px: {}",
            ov.bounds.h
        );
        let add_hit = ov
            .hits
            .iter()
            .find(|h| h.kind == Hit::ToolbarSortStartAdd)
            .expect("+ Add sort footer");
        let del_hit = ov
            .hits
            .iter()
            .find(|h| h.kind == Hit::ToolbarClearAllSorts)
            .expect("Delete footer");
        assert!(add_hit.rect.bottom() <= ov.bounds.bottom() + 0.5);
        assert!(del_hit.rect.bottom() <= ov.bounds.bottom() + 0.5);
        for hit in &ov.hits {
            if matches!(hit.kind, Hit::ToolbarSortOpenColumnMenu { .. }) {
                assert!(
                    hit.rect.bottom() <= add_hit.rect.y + 1.0,
                    "rule row overlapped footer: {:?} >= {}",
                    hit.rect,
                    add_hit.rect.y
                );
            }
        }
        let st = v.flow.database_state.state_for(&db_id);
        let snap = v.snapshot.as_ref().unwrap();
        let data = match &snap.block(&db_id).unwrap().content {
            blocksuite_playground_doc::read::BlockContent::Database(d) => d,
            _ => unreachable!(),
        };
        assert!(toolbar_panel_scroll_limit(data, &st, ov.bounds.h) > 0.0);
    });

    // Scrolling reveals later sort rules, then opening + Add sort resets toolbar_scroll_y.
    f.update(|v, w, cx| {
        let (_, ov) = v
            .database_popover_overlay(&v.flow_layout().unwrap(), w)
            .unwrap();
        assert!(v.scroll_database_panel(-120.0, ov.bounds.h, w, cx));
        assert!(
            v.flow
                .database_state
                .state_for(&db_id)
                .authoring
                .toolbar_scroll_y
                > 0.0
        );
    });
    f.click(|hit| *hit == Hit::ToolbarSortStartAdd);
    f.update(|v, _, _| {
        assert_eq!(
            v.flow
                .database_state
                .state_for(&db_id)
                .authoring
                .toolbar_scroll_y,
            0.0
        );
    });

    // Opening EditColumn on >10 remaining options clamps submenu to <=360px and stays scrollable.
    f.click(|hit| *hit == Hit::ToolbarSortOpenColumnMenu { index: 0 });
    f.update(|v, w, _| {
        let layout = v.flow_layout().unwrap();
        let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
        let sub = ov.submenu_bounds.expect("EditColumn submenu");
        assert!(sub.h <= 360.0 + 0.5, "submenu must clamp: {}", sub.h);
    });
}

#[test]
fn filter_group_delete_ignores_stale_non_group_peer_index() {
    use serde_json::json;

    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();

    for (case_name, peer_filter) in [
        (
            "replaced_with_scalar",
            json!({
                "type": "group",
                "op": "and",
                "conditions": [
                    { "type": "filter", "left": { "type": "ref", "name": "title" }, "function": "contains", "args": [{ "type": "constant", "value": "Card" }] },
                    { "type": "filter", "left": { "type": "ref", "name": "col-done" }, "function": "is", "args": [{ "type": "constant", "value": true }] }
                ]
            }),
        ),
        (
            "truncated_out_of_bounds",
            json!({
                "type": "group",
                "op": "and",
                "conditions": [
                    { "type": "filter", "left": { "type": "ref", "name": "title" }, "function": "contains", "args": [{ "type": "constant", "value": "Card" }] }
                ]
            }),
        ),
    ] {
        f.update(|v, _, cx| {
            let page = v.page_mut().unwrap();
            page.set_database_view_filter(
                &db,
                "v-table",
                Some(json!({
                    "type": "group",
                    "op": "and",
                    "conditions": [
                        { "type": "filter", "left": { "type": "ref", "name": "title" }, "function": "contains", "args": [{ "type": "constant", "value": "Card" }] },
                        { "type": "group", "op": "or", "conditions": [{ "type": "filter", "left": { "type": "ref", "name": "col-est" }, "function": "isNotEmpty", "args": [] }] }
                    ]
                })),
                50,
            )
            .unwrap();
            v.refresh_document();
            v.update_database_authoring(
                &db,
                |a| {
                    a.toolbar_panel = Some(ActiveToolbarPanel::Filter);
                    a.filter_step = FilterPanelStep::GroupEditor { index: 1 };
                },
                cx,
            );
        });

        // Peer rewrites index 1 concurrently while GroupEditor { index: 1 } is still open.
        f.update(|v, _, cx| {
            let page = v.page_mut().unwrap();
            page.set_database_view_filter(&db, "v-table", Some(peer_filter.clone()), 51)
                .unwrap();
            v.refresh_document();
            cx.notify();
        });

        // UI falls back cleanly to NewFilter width (224px) rather than crashing or drawing bogus group controls.
        assert_eq!(
            overlay_geometry(&f).map(|(w, _)| w),
            Some(224.0),
            "{case_name}: stale GroupEditor must fall back to NewFilter"
        );

        // Even dispatching stale FilterGroupDelete { index: 1 } must not delete unrelated condition!
        f.update(|v, w, cx| {
            let hit = blocksuite_editor::database::DatabaseAuthoringHit {
                rect: blocksuite_editor::block_flow::FlowRect::new(0.0, 0.0, 0.0, 0.0),
                kind: Hit::FilterGroupDelete { index: 1 },
                scrolls_x: false,
            };
            assert!(v.dispatch_database_authoring_hit(&db, &hit, 0.0, Some(w), cx));
        });
        assert_eq!(
            f.db().views[0].filter.as_ref(),
            Some(&peer_filter),
            "{case_name}"
        );
    }
}
