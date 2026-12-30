//! End-to-end tests of Table footer `Calculate` statistics.

use blocksuite_editor::database::{
    self, DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseViewAction, compute_stat,
};
use blocksuite_playground_doc::{read::DatabaseData, schema::DatabaseCellSpec};

use super::tests_view_controls::Fixture;
use crate::PlaygroundTheme;

/// `compute_stat` without the `LRI … PDI` isolate around formatted numbers.
fn stat(calc: &str, db: &DatabaseData, col: &str) -> Option<String> {
    compute_stat(calc, db, col, &db.rows, ui_i18n::Locale::En).map(|s| {
        s.trim_matches(|c| c == '\u{2066}' || c == '\u{2069}')
            .to_string()
    })
}

fn calc_group_for(calc: &str) -> database::CalcMenuGroup {
    match calc {
        "percent-empty" | "percent-not-empty" => database::CalcMenuGroup::Percent,
        "sum" | "average" | "median" | "min" | "max" | "range" => {
            database::CalcMenuGroup::MoreOptions
        }
        _ => database::CalcMenuGroup::Count,
    }
}

#[test]
fn calculate_persists_recomputes_and_undoes_per_column() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let calc = |db: &DatabaseData, col: &str| {
        let view = db.views.iter().find(|v| v.id == "v-table").unwrap();
        view.columns
            .iter()
            .find(|c| c.id == col)
            .and_then(|c| c.stat_calc_type.clone())
    };
    // (column, statistic, shown value)
    for (col, calc_id, shown) in [
        ("col-est", "sum", "17.5"),
        ("col-est", "average", "4.375"),
        ("title", "count-values", "5"),
        ("col-start", "percent-not-empty", "100.00%"),
    ] {
        f.view_action(DatabaseViewAction::OpenCalcMenu {
            column_id: col.into(),
            group_key: String::new(),
        });
        f.view_action(DatabaseViewAction::OpenCalcGroup {
            group: calc_group_for(calc_id),
        });
        f.view_action(DatabaseViewAction::SetCalc {
            column_id: col.into(),
            calc: calc_id.into(),
        });
        let db = f.db();
        assert_eq!(calc(&db, col).as_deref(), Some(calc_id), "{col}");
        assert_eq!(stat(calc_id, &db, col).as_deref(), Some(shown), "{col}");
    }
    let reopened = f.reopened_db();
    assert_eq!(calc(&reopened, "col-est").as_deref(), Some("average"));
    assert_eq!(
        calc(&reopened, "col-start").as_deref(),
        Some("percent-not-empty")
    );
    let db_id = f.db.clone();
    f.update(|v, _, cx| {
        let page = v.page_mut().unwrap();
        page.set_database_cell_value(&db_id, "r3", "col-est", DatabaseCellSpec::Number(10.0), 9)
            .unwrap();
        page.stop_capturing().unwrap();
        v.refresh_document();
        cx.notify();
    });
    let db = f.db();
    assert_eq!(stat("avg", &db, "col-est").as_deref(), Some("5.5"));
    f.undo();
    f.undo();
    assert_eq!(calc(&f.db(), "col-start"), None, "one undo per statistic");
    assert_eq!(calc(&f.db(), "title").as_deref(), Some("count-values"));
    assert!(
        database::STAT_CALC_TYPES
            .iter()
            .any(|(id, ..)| *id == "percent-not-empty")
    );
}

#[test]
fn calculate_menu_round_trips_numeric_and_checkbox_statistics_and_undo() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let saved_stat = |db: &DatabaseData, column: &str| {
        db.views
            .iter()
            .find(|view| view.id == "v-table")
            .and_then(|view| view.columns.iter().find(|col| col.id == column))
            .and_then(|col| col.stat_calc_type.clone())
    };
    for (column, key, value) in [
        ("col-est", "average", "4.375"),
        ("col-est", "median", "4"),
        ("col-est", "range", "6.5"),
        ("col-est", "count-unique-values", "4"),
        ("col-est", "count-not-empty", "4"),
        ("col-done", "count-all", "5"),
        ("col-done", "count-empty", "3"),
        ("col-done", "count-not-empty", "2"),
        ("col-done", "percent-empty", "60.00%"),
        ("col-done", "percent-not-empty", "40.00%"),
    ] {
        f.view_action(DatabaseViewAction::OpenCalcMenu {
            column_id: column.into(),
            group_key: String::new(),
        });
        f.view_action(DatabaseViewAction::OpenCalcGroup {
            group: calc_group_for(key),
        });
        f.view_action(DatabaseViewAction::SetCalc {
            column_id: column.into(),
            calc: key.into(),
        });
        let reopened = f.reopened_db();
        assert_eq!(saved_stat(&reopened, column).as_deref(), Some(key));
        assert_eq!(stat(key, &reopened, column).as_deref(), Some(value));
        f.undo();
        assert_eq!(saved_stat(&f.reopened_db(), column), None, "{key}");
    }
}

#[test]
fn calculate_footer_and_new_record_sit_on_distinct_non_overlapping_rows() {
    for (theme, tag) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let f = Fixture::open(theme);
        let db = f.db.clone();
        let (add_rects, calc_rects) = f.update(|v, _, _| {
            let add_rects: Vec<_> = v
                .flow
                .database_hits(&db)
                .iter()
                .filter(|h| matches!(h.kind, DatabaseHitKind::AddRow))
                .map(|h| h.rect)
                .collect();
            let calc_rects: Vec<_> = v
                .flow
                .database_authoring_hits(&db)
                .iter()
                .filter(|h| {
                    matches!(
                        h.kind,
                        DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalcMenu { .. })
                    )
                })
                .map(|h| h.rect)
                .collect();
            (add_rects, calc_rects)
        });
        assert!(!add_rects.is_empty(), "{tag}: missing AddRow hit rects");
        assert!(
            !calc_rects.is_empty(),
            "{tag}: missing OpenCalcMenu hit rects"
        );
        for add in &add_rects {
            for calc in &calc_rects {
                assert!(
                    calc.y >= add.bottom() - 0.5,
                    "{tag}: Calculate hit {calc:?} overlaps or sits above + New Record hit {add:?}"
                );
            }
        }
        if let Some(dir) = std::env::var_os("DB_FOOTER_EVIDENCE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            f.app.update(|cx| {
                f.win
                    .update(cx, |_, win, _| {
                        win.render_to_image()
                            .unwrap()
                            .save(dir.join(format!("after-db-footer-{tag}.png")))
                            .unwrap();
                    })
                    .unwrap();
            });
        }
    }
}

#[test]
fn grouped_calc_menu_hover_submenu_and_database_title_ops_menu() {
    use blocksuite_editor::database::{CalcMenuGroup, with_database_snapshots};
    use blocksuite_playground_doc::read::BlockContent;
    use ui::{KeyDownEvent, Keystroke, Modifiers, MouseMoveEvent, point, px};

    with_database_snapshots(|| {
        let f = Fixture::open(PlaygroundTheme::Light);
        let db = f.db.clone();
        let evidence_dir =
            std::env::var_os("DB_CALC_TITLE_EVIDENCE_DIR").map(std::path::PathBuf::from);
        if let Some(dir) = &evidence_dir {
            std::fs::create_dir_all(dir).unwrap();
        }
        let save_shot = |name: &str| {
            if let Some(dir) = &evidence_dir {
                f.app.update(|cx| {
                    f.win
                        .update(cx, |_, win, _| {
                            win.render_to_image().unwrap().save(dir.join(name)).unwrap();
                        })
                        .unwrap();
                });
            }
        };

        // 1. Hovering any footer Calculate cell reveals `Calculate ⌄` across the whole stats row
        //    (`0.27.5` `column-stats-column.ts:37`) without opening the menu.
        let calc_center = f.update(|v, w, _| {
            let hit = v
                .flow
                .database_authoring_hits(&db)
                .into_iter()
                .find(|h| {
                    matches!(
                        &h.kind,
                        DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalcMenu {
                            column_id,
                            ..
                        }) if column_id == "col-est"
                    )
                })
                .expect("OpenCalcMenu hit for col-est");
            let sr = v
                .database_clipped_local_rect_to_screen(&db, hit.rect, hit.scrolls_x, w)
                .expect("screen rect for calc cell");
            (sr.x + sr.w * 0.5, sr.y + sr.h * 0.5)
        });
        f.update(|v, w, cx| {
            let ev = MouseMoveEvent {
                position: point(px(calc_center.0), px(calc_center.1)),
                pressed_button: None,
                modifiers: Modifiers::default(),
            };
            v.database_authoring_mouse_move(&ev, w, cx);
            assert_eq!(v.hovered_calc_footer_group(&db), Some(""));
            assert_ne!(v.hovered_calc_footer_group(&db), Some("other-group"));
            // Popover over the pointer shields underlying footer hover (no bleed-through).
            v.flow.database_state.authoring_mut(&db).calc_menu = Some(database::CalcMenuState {
                column_id: "col-est".into(),
                group_key: String::new(),
                open_group: None,
            });
            v.database_authoring_mouse_move(&ev, w, cx);
            assert_eq!(v.hovered_calc_footer_group(&db), None);
            v.flow.database_state.authoring_mut(&db).calc_menu = None;
            v.database_authoring_mouse_move(&ev, w, cx);
            assert_eq!(v.hovered_calc_footer_group(&db), Some(""));
        });
        save_shot("01-calc-hover.png");

        // 2. Opening Calculate menu shows 4 grouped rows (`None`, `Count`, `Percent`, `More options`)
        //    on numeric column `col-est`, and hovering `Count` opens its 5-item submenu.
        f.view_action(DatabaseViewAction::OpenCalcMenu {
            column_id: "col-est".into(),
            group_key: String::new(),
        });
        let (top_hits, count_center, none_center) = f.update(|v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v
                .database_popover_overlay(&layout, w)
                .expect("calc popover");
            assert!(ov.submenu_bounds.is_none());
            let count_hit = ov
                .hits
                .iter()
                .find(|h| {
                    matches!(
                        h.kind,
                        DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalcGroup {
                            group: CalcMenuGroup::Count
                        })
                    )
                })
                .expect("Count group hit");
            let none_hit = ov
                .hits
                .iter()
                .find(|h| {
                    matches!(
                        &h.kind,
                        DatabaseAuthoringHitKind::View(DatabaseViewAction::SetCalc { calc, .. })
                            if calc == "none"
                    )
                })
                .expect("None hit");
            (
                ov.hits.len(),
                (
                    count_hit.rect.x + count_hit.rect.w * 0.5,
                    count_hit.rect.y + count_hit.rect.h * 0.5,
                ),
                (
                    none_hit.rect.x + none_hit.rect.w * 0.5,
                    none_hit.rect.y + none_hit.rect.h * 0.5,
                ),
            )
        });
        assert_eq!(
            top_hits, 4,
            "numeric column has None + Count + Percent + More options"
        );
        save_shot("02-calc-main-menu.png");

        // Hover `Count ▸` -> submenu opens with 5 items.
        f.update(|v, w, cx| {
            v.update_database_hover(Some(count_center), w, cx);
        });
        let sub_count = f.update(|v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v
                .database_popover_overlay(&layout, w)
                .expect("calc popover");
            assert!(
                ov.submenu_bounds.is_some(),
                "Count submenu must open on hover"
            );
            ov.hits.len() - 4
        });
        assert_eq!(sub_count, 5, "Count submenu on numeric column has 5 items");
        save_shot("03-calc-count-submenu.png");

        // Hover back to `None` -> submenu closes cleanly.
        f.update(|v, w, cx| {
            v.update_database_hover(Some(none_center), w, cx);
        });
        let sub_closed = f.update(|v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v
                .database_popover_overlay(&layout, w)
                .expect("calc popover");
            ov.submenu_bounds.is_none()
        });
        assert!(sub_closed, "hovering None must close submenu");

        // Dismiss calc menu.
        f.update(|v, _, cx| {
            v.flow.database_state.authoring_mut(&db).dismiss_popovers();
            cx.notify();
        });

        // 3. Database title `⋯` button appears across Table, Kanban, and Calendar views
        //    and emits a unique `page.block.<id>.ops` snapshot ID.
        for view_id in ["v-table", "v-kanban", "v-calendar"] {
            f.update(|v, _, cx| {
                v.flow.database_state.set_active_view(&db, view_id);
                cx.notify();
            });
            let has_ops = f.update(|v, _, _| {
                v.flow.database_authoring_hits(&db).iter().any(|h| {
                    matches!(
                        h.kind,
                        DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenDatabaseMenu)
                    )
                })
            });
            assert!(has_ops, "{view_id}: missing database title ops button");
        }
        f.update(|v, _, cx| {
            v.flow.database_state.set_active_view(&db, "v-table");
            cx.notify();
        });

        // 4. Click `⋯` -> menu opens with title input, Copy link to block (Page only), Copy,
        //    and Delete Database.
        let find_db_menu_centers = || {
            f.update(|v, w, _| {
                let layout = v.flow_layout().unwrap();
                let (_, ov) = v.database_popover_overlay(&layout, w).expect("db ops menu");
                assert!(
                    ov.text_input_rect.is_some(),
                    "missing title input in db menu"
                );
                let link = ov
                    .hits
                    .iter()
                    .find(|h| {
                        matches!(
                            h.kind,
                            DatabaseAuthoringHitKind::View(DatabaseViewAction::CopyDatabaseLink)
                        )
                    })
                    .map(|h| (h.rect.x + h.rect.w * 0.5, h.rect.y + h.rect.h * 0.5));
                let copy = ov
                    .hits
                    .iter()
                    .find(|h| {
                        matches!(
                            h.kind,
                            DatabaseAuthoringHitKind::View(DatabaseViewAction::CopyDatabase)
                        )
                    })
                    .expect("Copy hit");
                let del = ov
                    .hits
                    .iter()
                    .find(|h| {
                        matches!(
                            h.kind,
                            DatabaseAuthoringHitKind::View(DatabaseViewAction::DeleteDatabase)
                        )
                    })
                    .expect("Delete Database hit");
                if let Some((_, ly)) = link {
                    assert!(ly < copy.rect.y, "Copy link to block must sit above Copy");
                }
                (
                    link,
                    (
                        copy.rect.x + copy.rect.w * 0.5,
                        copy.rect.y + copy.rect.h * 0.5,
                    ),
                    (del.rect.x + del.rect.w * 0.5, del.rect.y + del.rect.h * 0.5),
                )
            })
        };
        f.view_action(DatabaseViewAction::OpenDatabaseMenu);
        let (link_center, _, _) = find_db_menu_centers();
        assert!(
            link_center.is_some(),
            "Page mode must show Copy link to block in database ops menu"
        );
        // Opening database `⋯` menu selects all title text (`0.27.5` `context-menu/input.ts:99`)
        // and uses the 320 px desktop width (`context-menu/menu-renderer.ts:41`), clamped on 320 px.
        let (selected_on_open, menu_w, narrow_w, input_center) = f.update(|v, w, _| {
            let sel = v
                .database_input
                .as_ref()
                .map(|s| s.anchored.input.selected_text().to_string());
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
            let input_rect = ov.text_input_rect.expect("database menu input rect");
            let state = v.flow.database_state.state_for(&db);
            let data = v.database_data(&db).unwrap();
            let narrow = database::layout_database_popover_overlay(
                data,
                &state,
                300.0,
                database::DatabasePopoverGeometry {
                    anchor: blocksuite_editor::block_flow::FlowRect::new(20.0, 80.0, 24.0, 24.0),
                    viewport: blocksuite_editor::block_flow::FlowRect::new(0.0, 48.0, 320.0, 640.0),
                    avoid_keyboard: false,
                    fit_option_menu_to_viewport: false,
                    show_copy_link: true,
                },
                &[],
                v.theme,
                w.layout_direction(),
                v.locale,
                v.form_factor,
                false,
                0,
                &|_| 0,
                &Default::default(),
                None,
                w,
            )
            .expect("narrow db menu");
            assert!(narrow.bounds.x >= 8.0 && narrow.bounds.right() <= 312.0);
            (
                sel,
                ov.bounds.w,
                narrow.bounds.w,
                (
                    input_rect.x + input_rect.w * 0.5,
                    input_rect.y + input_rect.h * 0.5,
                ),
            )
        });
        assert_eq!(selected_on_open.as_deref(), Some("Sprint"));
        assert!(
            (menu_w - 320.0).abs() < 0.01,
            "expected 320px menu, got {menu_w}"
        );
        assert!(
            (narrow_w - 304.0).abs() < 0.01,
            "expected narrow clamp 304px, got {narrow_w}"
        );
        save_shot("04-db-title-ops-menu.png");

        // IME preedit cancel on Esc blur leaves no residual preedit; remote rename while blurred
        // shows live title; `Esc -> Enter -> Enter` refocuses then closes; `Esc -> Esc` closes.
        let key_ev = |k: &'static str| KeyDownEvent {
            keystroke: Keystroke::parse(k).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        let input_prim_w = |v: &crate::PlaygroundView, w: &ui::Window| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
            let ir = ov.text_input_rect.unwrap();
            ov.prims.iter().find_map(|p| match p {
                database::DatabasePrim::Text { x, y, layout, .. }
                    if *x >= ir.x && *x < ir.right() && *y >= ir.y && *y < ir.bottom() =>
                {
                    Some(layout.content_width())
                }
                _ => None,
            })
        };
        let target = super::inline::DatabaseInlineTarget::DatabaseMenuTitle {
            block_id: db.clone(),
        };
        let menu_state = |v: &crate::PlaygroundView| {
            let st = v.flow.database_state.state_for(&db);
            st.authoring
                .database_menu
                .as_ref()
                .map(|m| (m.title_focused, m.title_has_text))
        };
        f.update(|v, w, cx| {
            assert!(v.database_authoring_input_edit(w, cx, |a| {
                a.input.mark(None, "kanji", None);
                None
            }));
            assert!(v.dismiss_database_transient_on_escape(w, cx));
            assert!(v.database_input.is_none());
            assert_eq!(menu_state(v).map(|s| s.0), Some(false));
            assert_eq!(v.database_data(&db).unwrap().title.plain, "Sprint");
            let sprint_w = input_prim_w(v, w).unwrap();

            assert!(v.splice_database_input(&target, (0, 6, "Remote Title Update"), 42));
            v.refresh_document();
            assert!(input_prim_w(v, w).unwrap() > sprint_w + 20.0);

            // Blurred Enter -> refocuses; remote empty <-> non-empty keeps placeholder exclusive.
            assert!(v.database_authoring_key_down(&key_ev("enter"), w, cx));
            assert!(v.database_input.is_some());
            assert_eq!(menu_state(v), Some((true, true)));
            for (del, ins, has_text) in [(19, "", false), (0, "Live", true), (4, "", false)] {
                assert!(v.splice_database_input(&target, (0, del, ins), 42));
                v.refresh_document();
                assert_eq!(menu_state(v), Some((true, has_text)));
                assert_eq!(input_prim_w(v, w).is_some(), !has_text);
            }
            assert!(v.database_authoring_key_down(&key_ev("enter"), w, cx));
            assert!(v.database_input.is_none());
            assert_eq!(menu_state(v), None);
            assert!(v.splice_database_input(&target, (0, 0, "Sprint"), 43));
            v.refresh_document();
        });
        f.view_action(DatabaseViewAction::OpenDatabaseMenu);
        f.update(|v, w, cx| {
            assert!(v.dismiss_database_transient_on_escape(w, cx));
            assert!(v.try_click_database_popover(input_center.0, input_center.1, w, cx));
            assert!(v.database_input.is_some());
            assert!(v.dismiss_database_transient_on_escape(w, cx));
            assert!(v.dismiss_database_transient_on_escape(w, cx));
            assert_eq!(menu_state(v), None);
        });

        // Reopen `⋯` menu: initial select-all replaces `"Sprint"`, then consecutive single-character
        // edits append in order in both document `prop:title` and live `database_input`.
        f.view_action(DatabaseViewAction::OpenDatabaseMenu);
        for ch in ["a", "b", "c"] {
            f.update(|v, w, cx| {
                assert!(v.database_authoring_input_edit(w, cx, |a| { a.input.replace(None, ch) }));
            });
        }
        let input_after_chars = f.update(|v, _, _| {
            v.database_input
                .as_ref()
                .map(|s| s.anchored.input.text().to_string())
        });
        assert_eq!(f.db().title.plain, "abc");
        assert_eq!(input_after_chars.as_deref(), Some("abc"));

        // Clearing to empty title still preserves a clickable EditDatabaseTitle region beside `⋯`.
        f.update(|v, w, cx| {
            v.database_authoring_input_edit(w, cx, |a| {
                a.input.select_all();
                a.input.replace(None, "")
            });
        });
        let empty_title_w = f.update(|v, _, _| {
            v.flow
                .database_authoring_hits(&db)
                .into_iter()
                .find(|h| h.kind == DatabaseAuthoringHitKind::EditDatabaseTitle)
                .map(|h| h.rect.w)
                .unwrap_or(0.0)
        });
        assert!(
            empty_title_w >= 40.0,
            "empty title must keep a usable EditDatabaseTitle hit rect: {empty_title_w}"
        );

        // Replace with final title and close with Enter.
        f.update(|v, w, cx| {
            v.database_authoring_input_edit(w, cx, |a| {
                a.input.select_all();
                a.input.replace(None, "Renamed DB")
            });
            let ev = KeyDownEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            assert!(v.database_authoring_key_down(&ev, w, cx));
        });
        assert_eq!(f.db().title.plain, "Renamed DB");

        // Page mode `Copy link to block` copies block URL and shows toast.
        f.view_action(DatabaseViewAction::OpenDatabaseMenu);
        let (link_center, _, _) = find_db_menu_centers();
        let link_center = link_center.expect("Copy link to block in Page mode");
        f.update(|v, w, cx| {
            assert!(v.try_click_database_popover(link_center.0, link_center.1, w, cx));
        });
        let (copied_url, link_toast) = f.update(|v, _, cx| {
            (
                cx.read_from_clipboard().and_then(|item| item.text()),
                v.overlays().context_toast_message().map(str::to_owned),
            )
        });
        assert!(
            copied_url.as_deref().is_some_and(|u| u.contains(&db)),
            "Copy link to block must write a URL containing the database block id: {copied_url:?}"
        );
        assert_eq!(link_toast.as_deref(), Some("Copied link to clipboard"));

        // Edgeless mode hides `Copy link to block` (only Copy + Delete Database remain).
        f.view_action(DatabaseViewAction::OpenDatabaseMenu);
        let edgeless_has_link = f.update(|v, w, _| {
            let state = v.flow.database_state.state_for(&db);
            let data = v.database_data(&db).unwrap();
            let ov = database::layout_database_popover_overlay(
                data,
                &state,
                720.0,
                database::DatabasePopoverGeometry {
                    anchor: blocksuite_editor::block_flow::FlowRect::new(56.0, 80.0, 24.0, 24.0),
                    viewport: blocksuite_editor::block_flow::FlowRect::new(
                        0.0, 48.0, 1280.0, 752.0,
                    ),
                    avoid_keyboard: false,
                    fit_option_menu_to_viewport: false,
                    show_copy_link: false,
                },
                &[],
                v.theme,
                w.layout_direction(),
                v.locale,
                v.form_factor,
                false,
                0,
                &|_| 0,
                &Default::default(),
                None,
                w,
            )
            .expect("edgeless db ops menu");
            ov.hits.iter().any(|h| {
                matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::View(DatabaseViewAction::CopyDatabaseLink)
                )
            })
        });
        assert!(
            !edgeless_has_link,
            "Edgeless mode must hide Copy link to block"
        );

        // Click `Copy` -> clipboard written & `Copied to clipboard` toast shown.
        let (_, copy_center, _) = find_db_menu_centers();
        f.update(|v, w, cx| {
            assert!(v.try_click_database_popover(copy_center.0, copy_center.1, w, cx));
        });
        let (clip_present, toast) = f.update(|v, _, cx| {
            (
                cx.read_from_clipboard().is_some(),
                v.overlays().context_toast_message().map(str::to_owned),
            )
        });
        assert!(clip_present, "Copy must write database slice to clipboard");
        assert_eq!(toast.as_deref(), Some("Copied to clipboard"));

        // Reopen `⋯` and click `Delete Database` -> deletes database and all child rows in 1 Undo.
        f.view_action(DatabaseViewAction::OpenDatabaseMenu);
        let (_, _, delete_center) = find_db_menu_centers();
        let row_ids: Vec<String> = f.db().rows.iter().map(|r| r.row_id.clone()).collect();
        f.update(|v, w, cx| {
            assert!(v.try_click_database_popover(delete_center.0, delete_center.1, w, cx));
        });
        f.update(|v, _, _| {
            let snap = v.snapshot.as_ref().unwrap();
            assert!(snap.block(&db).is_none(), "database block must be deleted");
            for rid in &row_ids {
                assert!(snap.block(rid).is_none(), "child row {rid} must be deleted");
            }
        });
        f.undo();
        f.update(|v, _, _| {
            let snap = v.snapshot.as_ref().unwrap();
            assert!(
                matches!(
                    snap.block(&db).map(|b| &b.content),
                    Some(BlockContent::Database(_))
                ),
                "single undo must restore database block"
            );
            for rid in &row_ids {
                assert!(
                    snap.block(rid).is_some(),
                    "single undo must restore row {rid}"
                );
            }
        });

        // Read-only mode hides `⋯` ops button.
        f.update(|v, _, cx| {
            v.database_readonly = true;
            v.flow.database_state.mobile_readonly = true;
            v.flow.database_state.mark_dirty(&db);
            v.env_rev = v.env_rev.wrapping_add(1);
            cx.notify();
        });
        f.app.update(|cx| {
            f.win
                .update(cx, |_, win, _| {
                    win.render_to_image().unwrap();
                })
                .unwrap();
        });
        let ops_in_readonly = f.update(|v, _, _| {
            v.flow.database_authoring_hits(&db).iter().any(|h| {
                matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenDatabaseMenu)
                )
            })
        });
        assert!(
            !ops_in_readonly,
            "read-only mode must hide database ops button"
        );
    });
}

#[test]
fn multiple_database_blocks_emit_unique_ops_snapshot_ids() {
    use blocksuite_editor::database::with_database_snapshots;
    use blocksuite_playground_doc::schema::{BlockSpec, DatabaseSpec};

    with_database_snapshots(|| {
        let f = Fixture::open(PlaygroundTheme::Light);
        let db1 = f.db.clone();
        let db2 = "db-second".to_string();
        f.update(|v, _, cx| {
            let page = v.page_mut().unwrap();
            page.add_block(
                &db2,
                BlockSpec::Database(DatabaseSpec {
                    title: "Second DB".into(),
                    columns: Vec::new(),
                    views: Vec::new(),
                    cells: Default::default(),
                }),
                Some("p-note"),
                None,
                50,
            )
            .unwrap();
            v.refresh_document();
            cx.notify();
        });
        let snap = f.app.update(|cx| {
            f.win
                .update(cx, |_, win, _| {
                    win.render_to_image().unwrap();
                    win.frame_snapshot().clone()
                })
                .unwrap()
        });
        let id1 = format!("page.block.{db1}.ops");
        let id2 = format!("page.block.{db2}.ops");
        assert_eq!(snap.record_count(&id1), 1, "expected unique snapshot {id1}");
        assert_eq!(snap.record_count(&id2), 1, "expected unique snapshot {id2}");
        assert_ne!(id1, id2);
    });
}
