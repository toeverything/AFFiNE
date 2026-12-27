//! Semantic snapshot IDs and states of the database popovers that draw their rows as paint
//! primitives (`overlay.database_popover.<scope>.<item>`).

use blocksuite_editor::database::{
    ActiveToolbarPanel, ColumnMenuState, DatabaseAuthoringHitKind, DatabaseAuthoringState,
    DatabaseHitKind,
};
use blocksuite_playground_doc::{
    read::DatabaseViewMode,
    schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
};
use ui::{Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px};

use crate::{HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, room_client::DocState};

use super::{
    tests_inline_and_overflow::build_roadmap_doc,
    tests_inline_and_popovers::{open_authoring_window, seed_authoring_doc},
};

#[test]
fn database_popovers_record_unique_item_ids_with_text_and_states() {
    let (state, db_id) = seed_authoring_doc(false);
    let (platform, app, win, headless) = open_authoring_window(
        1280,
        900,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
        state,
    );
    let column_menu = |column: &'static str, types: bool, formats: bool| {
        move |a: &mut DatabaseAuthoringState| {
            a.column_menu = Some(ColumnMenuState {
                column_id: column.into(),
                rename_draft: String::new(),
                type_submenu_open: types,
            });
            a.number_format_open = formats;
        }
    };
    let panel = |panel| move |a: &mut DatabaseAuthoringState| a.toolbar_panel = Some(panel);
    let closed = column_menu("col-budget", false, false);
    let types = column_menu("col-note", true, false);
    let formats = column_menu("col-budget", false, true);
    // (scope, open the popover, items that must be there, `name=state` pairs that must hold)
    type Case<'a> = (
        &'a str,
        &'a dyn Fn(&mut DatabaseAuthoringState),
        &'a [&'a str],
        &'a [(&'a str, &'a str, serde_json::Value)],
    );
    let menu = "overlay.database_popover.column_menu";
    let cases: [Case; 6] = [
        (
            "column_menu",
            &closed,
            &["type", "number_format", "delete"],
            &[
                (
                    "type",
                    "submenu",
                    serde_json::json!(format!("{menu}.type_menu")),
                ),
                ("type", "expanded", serde_json::json!(false)),
                (
                    "number_format",
                    "submenu",
                    serde_json::json!(format!("{menu}.number_format_menu")),
                ),
                ("number_format", "expanded", serde_json::json!(false)),
                ("delete", "submenu", serde_json::json!(false)),
            ],
        ),
        (
            "column_menu",
            &types,
            &[
                "type",
                "type_menu",
                "type_menu.rich-text",
                "type_menu.number",
            ],
            &[
                ("type", "expanded", serde_json::json!(true)),
                ("type_menu.rich-text", "selected", serde_json::json!(true)),
                ("type_menu.number", "selected", serde_json::json!(false)),
            ],
        ),
        (
            "column_menu",
            &formats,
            &[
                "number_format_menu",
                "number_format_menu.currencyUSD",
                "number_format_menu.percent",
            ],
            &[
                ("number_format", "expanded", serde_json::json!(true)),
                (
                    "number_format_menu.currencyUSD",
                    "selected",
                    serde_json::json!(true),
                ),
                (
                    "number_format_menu.percent",
                    "selected",
                    serde_json::json!(false),
                ),
            ],
        ),
        ("sort", &panel(ActiveToolbarPanel::Sort), &[], &[]),
        ("filter", &panel(ActiveToolbarPanel::Filter), &[], &[]),
        (
            "view_settings",
            &panel(ActiveToolbarPanel::ViewOptions),
            &[],
            &[],
        ),
    ];
    for (scope, open, items, states) in cases {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.update_database_authoring(
                    &db_id,
                    |a| {
                        a.dismiss_popovers();
                        open(a);
                    },
                    cx,
                );
            })
            .unwrap();
        });
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
        let mut frame = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        ui_kit::apply_snapshot_meta(&mut frame);
        assert!(
            frame.repeated_ids().is_empty(),
            "{scope}: {:?}",
            frame.repeated_ids()
        );
        let root = format!("overlay.database_popover.{scope}");
        let under: Vec<_> = frame
            .elements
            .values()
            .filter(|el| el.local_id().starts_with(&format!("{root}.")))
            .collect();
        let keys: Vec<_> = under.iter().map(|el| el.local_id()).collect();
        assert!(
            frame.elements.contains_key(&root),
            "{scope}: no root in {keys:?}"
        );
        assert!(!under.is_empty(), "{scope}: no items");
        for item in items {
            let id = format!("{root}.{item}");
            assert!(
                frame.elements.contains_key(&id),
                "{scope}: no {id} in {keys:?}"
            );
        }
        assert!(
            frame
                .elements
                .keys()
                .all(|key| !key.contains(ui_kit::META_MARKER))
        );
        let state = |id: &str| serde_json::to_value(&frame.elements[id].state).unwrap();
        // Every direct node is a card or an input marked `menu_item: false`, or a control with
        // states and text.
        for el in under
            .iter()
            .filter(|el| !el.local_id()[root.len() + 1..].contains('.'))
        {
            let local = el.local_id();
            let structural = local.ends_with(".input")
                || local.ends_with(".rename")
                || local.ends_with("_menu")
                || local.ends_with(".close")
                || local.ends_with(".back")
                || local.ends_with(".remove");
            if structural {
                assert_eq!(state(&el.id)["menu_item"], false, "{local}");
                continue;
            }
            assert!(!el.state.contains_key("menu_item"), "{local}");
            assert_eq!(state(&el.id)["disabled"], false, "{local}");
            assert!(el.state.contains_key("submenu"), "{local}");
            assert!(el.text.is_some(), "{scope}: {local} has no text");
        }
        assert_eq!(state(&root)["menu_item"], false, "{scope}");
        for (item, name, value) in states {
            assert_eq!(
                state(&format!("{root}.{item}"))[name],
                *value,
                "{scope} {item} {name}"
            );
        }
    }
}

fn more_views_btn_center(
    v: &crate::PlaygroundView,
    w: &ui::Window,
    db_id: &str,
) -> ui::Point<ui::Pixels> {
    let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
    let layout = v.flow_layout().expect("layout");
    let block = layout.block(db_id).expect("db block");
    let hit = v
        .flow
        .database_hits(db_id)
        .iter()
        .find(|h| matches!(h.kind, DatabaseHitKind::ToggleMoreViews))
        .expect("ToggleMoreViews hit");
    point(
        px(geom.column_x + block.x + hit.rect.x + hit.rect.w * 0.5),
        px(crate::TOPBAR_HEIGHT + block.y + hit.rect.y + hit.rect.h * 0.5 - v.scroll_y),
    )
}

fn popover_hit_center(
    v: &crate::PlaygroundView,
    w: &ui::Window,
    pred: impl Fn(&DatabaseAuthoringHitKind) -> bool,
    msg: &str,
) -> ui::Point<ui::Pixels> {
    let layout = v.flow_layout().unwrap();
    let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
    let hit = overlay.hits.iter().find(|h| pred(&h.kind)).expect(msg);
    point(
        px(hit.rect.x + hit.rect.w * 0.5),
        px(hit.rect.y + hit.rect.h * 0.5),
    )
}

fn scroll_active_popover(
    v: &mut crate::PlaygroundView,
    w: &ui::Window,
    dy: f32,
    cx: &mut ui::Context<crate::PlaygroundView>,
) {
    let layout = v.flow_layout().unwrap();
    let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
    let ev = ScrollEvent {
        position: point(
            px(overlay.bounds.x + overlay.bounds.w * 0.5),
            px(overlay.bounds.y + overlay.bounds.h * 0.5),
        ),
        delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    };
    assert!(v.try_scroll_database_popover(&ev, w, cx));
}

#[test]
fn more_views_popover_opens_view_menu_creates_view_and_respects_readonly() {
    let (state, db_id) = build_roadmap_doc();
    let (platform, app, win, headless) = open_authoring_window(
        390,
        844,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            form_factor: crate::FormFactor::Desktop,
            ..Default::default()
        },
        state,
    );
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    tick();

    let more_center = || {
        app.update(|cx| {
            win.update(cx, |v, w, _| more_views_btn_center(v, w, &db_id))
                .unwrap()
        })
    };

    // 1. Open `N More`: verify all views + `OpenViewMenu` + `CreateView` + snapshot IDs/states,
    //    then click trailing `...` on an overflow view -> opens `view_menu` & closes `more_views`.
    headless.simulate_click(more_center());
    tick();
    let more_btn_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
            let menu_ids: Vec<&str> = overlay
                .hits
                .iter()
                .filter_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::OpenViewMenu { view_id } => Some(view_id.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                menu_ids,
                vec!["v-table", "v-cal", "v-unnamed-table", "v-unnamed-kanban"],
                "writable More popover must expose trailing `...` OpenViewMenu trigger per view"
            );
            let create_modes: Vec<DatabaseViewMode> = overlay
                .hits
                .iter()
                .filter_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::CreateView { mode } => Some(mode.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                create_modes,
                vec![
                    DatabaseViewMode::Table,
                    DatabaseViewMode::Kanban,
                    DatabaseViewMode::Calendar,
                ],
                "writable More popover must include Group 2 CreateView entries"
            );
            let active_snap = overlay
                .snapshots
                .iter()
                .find(|s| s.suffix == "more_views.view.v-table")
                .expect("active view snapshot");
            assert!(
                active_snap
                    .states
                    .iter()
                    .any(|(k, v)| *k == "selected" && *v == ui_kit::SnapshotState::Flag(true)),
                "active view row in More popover must report selected state"
            );
            let more_snap = overlay
                .snapshots
                .iter()
                .find(|s| s.suffix == "more_views.view.v-unnamed-kanban.more")
                .expect("overflow view trailing `...` snapshot");
            assert!(
                more_snap
                    .states
                    .iter()
                    .any(|(k, v)| *k == "menu_item" && *v == ui_kit::SnapshotState::Flag(false)),
                "trailing `...` button must report menu_item=false"
            );
            for (suffix, expected) in [
                ("more_views.create.table", "Create Table View"),
                ("more_views.create.kanban", "Create Kanban View"),
                ("more_views.create.calendar", "Create Calendar View"),
            ] {
                let snap = overlay
                    .snapshots
                    .iter()
                    .find(|s| s.suffix == suffix)
                    .unwrap_or_else(|| panic!("missing snapshot {suffix}"));
                assert_eq!(snap.text.as_deref(), Some(expected));
            }
            let hit = overlay
                .hits
                .iter()
                .find(|h| {
                    matches!(
                        &h.kind,
                        DatabaseAuthoringHitKind::OpenViewMenu { view_id }
                            if view_id == "v-unnamed-kanban"
                    )
                })
                .expect("OpenViewMenu hit for overflow view");
            point(
                px(hit.rect.x + hit.rect.w * 0.5),
                px(hit.rect.y + hit.rect.h * 0.5),
            )
        })
        .unwrap()
    });
    headless.simulate_click(more_btn_pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let st = v.flow.database_state.state_for(&db_id);
            assert!(
                !st.more_views_open,
                "opening view_menu from N More must close more_views_open"
            );
            assert_eq!(
                st.authoring.view_menu.as_ref().map(|m| m.view_id.as_str()),
                Some("v-unnamed-kanban"),
                "clicking trailing `...` must open view_menu for that overflow view"
            );
            let layout = v.flow_layout().unwrap();
            let (_, overlay) = v
                .database_popover_overlay(&layout, w)
                .expect("anchored view_menu overlay for overflow view");
            assert!(
                overlay
                    .hits
                    .iter()
                    .any(|h| matches!(h.kind, DatabaseAuthoringHitKind::ViewMenu(_))),
                "view_menu overlay must expose ViewMenu items"
            );
            let esc = ui::KeyDownEvent {
                keystroke: ui::Keystroke::parse("escape").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            v.editor_key_down(&esc, w, cx);
            let after = v.flow.database_state.state_for(&db_id);
            assert!(after.authoring.view_menu.is_none());
            assert!(!after.more_views_open);
        })
        .unwrap();
    });
    tick();

    // 2. Clicking Group 2 `CreateView { Calendar }` creates a new view, activates it, and closes `More`.
    headless.simulate_click(more_center());
    tick();
    let create_cal_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            popover_hit_center(
                v,
                w,
                |k| {
                    matches!(
                        k,
                        DatabaseAuthoringHitKind::CreateView {
                            mode: DatabaseViewMode::Calendar
                        }
                    )
                },
                "CreateView Calendar hit",
            )
        })
        .unwrap()
    });
    headless.simulate_click(create_cal_pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let st = v.flow.database_state.state_for(&db_id);
            assert!(
                !st.more_views_open,
                "creating a view from N More must close more_views_open"
            );
            let db = v.database_data(&db_id).expect("database block");
            assert_eq!(db.views.len(), 5, "CreateView must append a 5th view");
            let new_view = db.views.last().unwrap();
            assert_eq!(new_view.mode, DatabaseViewMode::Calendar);
            assert_eq!(
                st.active_view_id.as_deref(),
                Some(new_view.id.as_str()),
                "CreateView must activate the newly created view"
            );
        })
        .unwrap();
    });

    // 3. Readonly mode hides trailing `...` and Group 2 `CreateView`, while keeping all `SwitchView` rows working.
    let (ro_state, ro_db_id) = build_roadmap_doc();
    let (ro_platform, ro_app, ro_win, ro_headless) = open_authoring_window(
        390,
        844,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            form_factor: crate::FormFactor::Desktop,
            database_readonly: true,
            ..Default::default()
        },
        ro_state,
    );
    let ro_tick = || {
        ro_platform.run_until_parked();
        ro_headless.request_frame();
        ro_platform.run_until_parked();
    };
    ro_tick();
    let ro_more_pt = ro_app.update(|cx| {
        ro_win
            .update(cx, |v, w, _| more_views_btn_center(v, w, &ro_db_id))
            .unwrap()
    });
    ro_headless.simulate_click(ro_more_pt);
    ro_tick();
    let ro_switch_pt = ro_app.update(|cx| {
        ro_win
            .update(cx, |v, w, _| {
                let layout = v.flow_layout().unwrap();
                let (_, overlay) = v
                    .database_popover_overlay(&layout, w)
                    .expect("readonly More popover");
                assert_eq!(
                    overlay.hits.len(),
                    4,
                    "readonly More popover must contain only the 4 SwitchView rows"
                );
                assert!(
                    !overlay.hits.iter().any(|h| matches!(
                        h.kind,
                        DatabaseAuthoringHitKind::OpenViewMenu { .. }
                            | DatabaseAuthoringHitKind::CreateView { .. }
                    )),
                    "readonly More popover must hide trailing `...` and CreateView actions"
                );
                let target = overlay
                    .hits
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::SwitchView { view_id }
                                if view_id == "v-unnamed-kanban"
                        )
                    })
                    .expect("readonly SwitchView hit");
                point(
                    px(target.rect.x + target.rect.w * 0.5),
                    px(target.rect.y + target.rect.h * 0.5),
                )
            })
            .unwrap()
    });
    ro_headless.simulate_click(ro_switch_pt);
    ro_tick();
    ro_app.update(|cx| {
        ro_win
            .update(cx, |v, _, _| {
                let st = v.flow.database_state.state_for(&ro_db_id);
                assert!(!st.more_views_open);
                assert_eq!(
                    st.active_view_id.as_deref(),
                    Some("v-unnamed-kanban"),
                    "readonly More popover must still allow switching views"
                );
            })
            .unwrap();
    });
}

fn build_many_views_doc(count: usize) -> (DocState, String) {
    let mut doc = DocState::new("db-many-views", 91).expect("doc");
    doc.workspace.initialize_meta().unwrap();
    doc.workspace
        .create_page(HOME_PAGE_ID, "Many Views", 1_773_000_000_000)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "Many Views".into(),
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
    let db_id = "db-many".to_string();
    let views = (0..count)
        .map(|i| DatabaseViewSpec {
            id: format!("v-{i:02}"),
            name: format!("View {i:02}"),
            mode: "table".into(),
            raw: serde_json::json!({ "columns": [{ "id": "title", "width": 200 }] }),
        })
        .collect();
    page.add_block(
        &db_id,
        BlockSpec::Database(DatabaseSpec {
            title: "Many".into(),
            columns: vec![DatabaseColumnSpec {
                id: "title".into(),
                column_type: "title".into(),
                name: "Task".into(),
                data: serde_json::json!({}),
            }],
            views,
            cells: Default::default(),
        }),
        Some("p-note"),
        None,
        3,
    )
    .unwrap();
    (doc, db_id)
}

#[test]
fn more_views_popover_caps_height_scrolls_and_clips_long_view_list() {
    let (state, db_id) = build_many_views_doc(19);
    let (platform, app, win, headless) = open_authoring_window(
        480,
        320,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            form_factor: crate::FormFactor::Desktop,
            ..Default::default()
        },
        state,
    );
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    tick();

    let more_center = || {
        app.update(|cx| {
            win.update(cx, |v, w, _| more_views_btn_center(v, w, &db_id))
                .unwrap()
        })
    };
    let scroll_popover = |dy: f32| {
        app.update(|cx| {
            win.update(cx, |v, w, cx| scroll_active_popover(v, w, dy, cx))
                .unwrap()
        });
        tick();
    };

    // 1. Open `N More` with 19 views in 320px viewport: height capped & zero unclipped hits.
    headless.simulate_click(more_center());
    tick();
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
            assert!(overlay.bounds.y >= 0.0 && overlay.bounds.bottom() <= 320.0);
            for hit in &overlay.hits {
                assert!(
                    hit.rect.y >= overlay.bounds.y && hit.rect.bottom() <= overlay.bounds.bottom(),
                    "clipped More popover must never emit hits outside bounds"
                );
            }
            assert!(
                !overlay.hits.iter().any(|h| matches!(
                    &h.kind,
                    DatabaseAuthoringHitKind::SwitchView { view_id } if view_id == "v-18"
                )),
                "scrolled-out bottom view must not emit unclipped hits at scroll_y=0"
            );
            assert!(
                overlay
                    .target_at(overlay.bounds.x + 20.0, overlay.bounds.bottom() + 12.0)
                    .is_none(),
                "points outside clipped popover bounds must never hit"
            );
        })
        .unwrap();
    });

    // 2. Scroll to bottom, click trailing `...` on `v-18` -> opens `view_menu` without switching.
    scroll_popover(-2000.0);
    let last_more_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            popover_hit_center(
                v,
                w,
                |k| matches!(k, DatabaseAuthoringHitKind::OpenViewMenu { view_id } if view_id == "v-18"),
                "v-18 OpenViewMenu hit after scrolling to bottom",
            )
        })
        .unwrap()
    });
    headless.simulate_click(last_more_pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let st = v.flow.database_state.state_for(&db_id);
            assert!(!st.more_views_open);
            assert_eq!(st.active_view_id.as_deref().unwrap_or("v-00"), "v-00");
            assert_eq!(
                st.authoring.view_menu.as_ref().map(|m| m.view_id.as_str()),
                Some("v-18")
            );
        })
        .unwrap();
    });

    // 3. Re-open (scroll resets to 0), scroll to bottom, click `Create Calendar View`.
    headless.simulate_click(more_center());
    tick();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert_eq!(
                v.flow.database_state.state_for(&db_id).more_views_scroll_y,
                0.0
            );
        })
        .unwrap();
    });
    scroll_popover(-2000.0);
    let create_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            popover_hit_center(
                v,
                w,
                |k| {
                    matches!(
                        k,
                        DatabaseAuthoringHitKind::CreateView {
                            mode: DatabaseViewMode::Calendar
                        }
                    )
                },
                "Create Calendar View hit after scrolling to bottom",
            )
        })
        .unwrap()
    });
    headless.simulate_click(create_pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let db = v.database_data(&db_id).expect("db");
            assert_eq!(db.views.len(), 20);
            assert_eq!(db.views.last().unwrap().mode, DatabaseViewMode::Calendar);
        })
        .unwrap();
    });

    // 4. Readonly 19-view list: scroll to bottom and switch to `v-18`.
    let (ro_state, ro_db_id) = build_many_views_doc(19);
    let (ro_platform, ro_app, ro_win, ro_headless) = open_authoring_window(
        480,
        320,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            form_factor: crate::FormFactor::Desktop,
            database_readonly: true,
            ..Default::default()
        },
        ro_state,
    );
    let ro_tick = || {
        ro_platform.run_until_parked();
        ro_headless.request_frame();
        ro_platform.run_until_parked();
    };
    ro_tick();
    let ro_more_pt = ro_app.update(|cx| {
        ro_win
            .update(cx, |v, w, _| more_views_btn_center(v, w, &ro_db_id))
            .unwrap()
    });
    ro_headless.simulate_click(ro_more_pt);
    ro_tick();
    ro_app.update(|cx| {
        ro_win
            .update(cx, |v, w, cx| scroll_active_popover(v, w, -2000.0, cx))
            .unwrap()
    });
    ro_tick();
    let ro_v18_pt = ro_app.update(|cx| {
        ro_win
            .update(cx, |v, w, _| {
                popover_hit_center(
                    v,
                    w,
                    |k| matches!(k, DatabaseAuthoringHitKind::SwitchView { view_id } if view_id == "v-18"),
                    "readonly v-18 SwitchView hit at bottom",
                )
            })
            .unwrap()
    });
    ro_headless.simulate_click(ro_v18_pt);
    ro_tick();
    ro_app.update(|cx| {
        ro_win
            .update(cx, |v, _, _| {
                let st = v.flow.database_state.state_for(&ro_db_id);
                assert!(!st.more_views_open);
                assert_eq!(st.active_view_id.as_deref(), Some("v-18"));
            })
            .unwrap();
    });
}
