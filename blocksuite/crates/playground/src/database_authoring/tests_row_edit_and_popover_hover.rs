//! Pointer and keyboard regressions on the Table view of the regression database: pressing a
//! title cell hides the hover buttons of its row in the same frame, a row menu insert edits the
//! new row title at once and one undo removes the row with its typed title, and an open database
//! popover hides the page block hover under it.

use blocksuite_editor::database::{ActiveToolbarPanel, ColumnMenuState, DatabaseAuthoringHitKind};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{point, px};

use crate::{PlaygroundOptions, PlaygroundTheme};

use super::{
    hover::table_row_ops_rects,
    tests_dnd_motion::{mouse_down, mouse_move, mouse_up},
    tests_hover_and_cursors_ops::build_regression_doc,
    tests_inline_and_popovers::open_authoring_window,
};

/// The regression database in a 1280 × 900 window, with frame ticking, screen mapping and
/// title-cell lookup helpers.
struct RegressionWindow {
    platform: std::rc::Rc<ui::HeadlessPlatform>,
    app: ui::ApplicationHandle,
    win: ui::WindowHandle<crate::PlaygroundView>,
    headless: ui::HeadlessWindow,
    db_id: String,
}

impl RegressionWindow {
    fn open() -> Self {
        Self::open_doc(build_regression_doc())
    }

    fn open_doc((doc, db_id): (crate::room_client::DocState, String)) -> Self {
        let (platform, app, win, headless) = open_authoring_window(
            1280,
            900,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
            doc,
        );
        let w = Self {
            platform,
            app,
            win,
            headless,
            db_id,
        };
        w.tick();
        w
    }

    fn tick(&self) {
        self.platform.run_until_parked();
        self.headless.request_frame();
        self.platform.run_until_parked();
    }

    fn read<R>(&self, f: impl FnOnce(&crate::PlaygroundView) -> R) -> R {
        self.app.update(|cx| f(self.win.read(cx).unwrap()))
    }

    fn painted(&self, id: &str) -> bool {
        self.app
            .update(|cx| self.win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap()
            .elements
            .contains_key(id)
    }

    /// Screen center-start point (`12 px` in) of the title cell of `row_id`.
    fn title_point(&self, row_id: &str) -> (f32, f32) {
        self.app
            .update(|cx| {
                self.win.update(cx, |v, w, _| {
                    let r = v
                        .flow
                        .database_authoring_hits(&self.db_id)
                        .iter()
                        .find(|h| {
                            matches!(
                                &h.kind,
                                DatabaseAuthoringHitKind::EditCell { row_id: rid, col_type, .. }
                                    if rid == row_id && col_type == "title"
                            )
                        })
                        .expect("title cell")
                        .rect;
                    let s = v
                        .database_local_rect_to_screen(
                            &self.db_id,
                            blocksuite_editor::block_flow::FlowRect::new(
                                r.x + 12.0,
                                r.y + r.h * 0.5,
                                1.0,
                                1.0,
                            ),
                            true,
                            w,
                        )
                        .expect("screen point");
                    (s.x, s.y)
                })
            })
            .unwrap()
    }

    /// Hover the title of `row_id` and click its `…` button to open the row menu.
    fn open_row_menu(&self, row_id: &str) {
        let menu = self.read(|v| {
            let title = v
                .flow
                .database_authoring_hits(&self.db_id)
                .iter()
                .find(|h| {
                    matches!(
                        &h.kind,
                        DatabaseAuthoringHitKind::EditCell { row_id: rid, col_type, .. }
                            if rid == row_id && col_type == "title"
                    )
                })
                .expect("title cell")
                .rect;
            table_row_ops_rects(title).1
        });
        let (x, y) = self.app.update(|cx| {
            self.win
                .update(cx, |v, w, _| {
                    let r = v
                        .database_local_rect_to_screen(&self.db_id, menu, true, w)
                        .expect("menu button");
                    (r.x + r.w * 0.5, r.y + r.h * 0.5)
                })
                .unwrap()
        });
        mouse_move(&self.headless, x, y, false);
        self.tick();
        self.headless.simulate_click(point(px(x), px(y)));
        self.tick();
    }

    /// Screen bounds of the open database popover.
    fn popover_bounds(&self) -> blocksuite_editor::block_flow::FlowRect {
        self.app
            .update(|cx| {
                self.win.update(cx, |v, w, _| {
                    let layout = v.flow_layout().unwrap();
                    v.database_popover_overlay(&layout, w)
                        .expect("popover")
                        .1
                        .bounds
                })
            })
            .unwrap()
    }
}

#[test]
fn pressing_a_title_cell_hides_its_row_hover_buttons_without_pointer_motion() {
    let w = RegressionWindow::open();
    let (x, y) = w.title_point("r2");
    mouse_move(&w.headless, x, y, false);
    w.tick();
    assert!(w.painted("overlay.table_row_op_peek"));
    assert!(w.painted("overlay.table_row_op_menu"));
    // Press and release in place: no pointer motion follows.
    mouse_down(&w.headless, x, y);
    mouse_up(&w.headless, x, y);
    w.tick();
    let editing = w.read(|v| {
        v.flow
            .database_state
            .state_for(&w.db_id)
            .authoring
            .active_cell
            .as_ref()
            .map(|c| c.row_id.clone())
    });
    assert_eq!(
        editing.as_deref(),
        Some("r2"),
        "the press edits the r2 title"
    );
    for id in ["overlay.table_row_op_peek", "overlay.table_row_op_menu"] {
        assert!(!w.painted(id), "{id} must hide on the frame editing starts");
    }
}

#[test]
fn row_menu_insert_edits_the_new_row_title_at_once_and_undoes_with_it_in_one_step() {
    // (menu item, index of the new row)
    let cases: [(fn(&DatabaseAuthoringHitKind) -> bool, usize); 2] = [
        (
            |k| matches!(k, DatabaseAuthoringHitKind::RowMenuInsertAbove { .. }),
            0,
        ),
        (
            |k| matches!(k, DatabaseAuthoringHitKind::RowMenuInsertBelow { .. }),
            1,
        ),
    ];
    for (pred, new_index) in cases {
        let w = RegressionWindow::open();
        w.open_row_menu("r1");
        let pt = w.app.update(|cx| {
            w.win
                .update(cx, |v, win, _| {
                    let layout = v.flow_layout().unwrap();
                    let (_, ov) = v.database_popover_overlay(&layout, win).expect("row menu");
                    let h = ov.hits.iter().find(|h| pred(&h.kind)).expect("insert item");
                    (h.rect.x + 12.0, h.rect.y + h.rect.h * 0.5)
                })
                .unwrap()
        });
        w.headless.simulate_click(point(px(pt.0), px(pt.1)));
        w.tick();
        let rows = w.read(|v| {
            v.database_snapshot_data(&w.db_id)
                .unwrap()
                .rows
                .iter()
                .map(|r| r.row_id.clone())
                .collect::<Vec<_>>()
        });
        assert_eq!(rows.len(), 3);
        let new_id = rows[new_index].clone();
        assert!(!["r1", "r2"].contains(&new_id.as_str()));
        let focused = w.read(|v| {
            v.flow
                .database_state
                .state_for(&w.db_id)
                .authoring
                .active_cell
                .as_ref()
                .map(|c| (c.row_id.clone(), c.col_type.clone()))
        });
        assert_eq!(
            focused,
            Some((new_id.clone(), "title".to_string())),
            "the new row's title is edited at once"
        );
        w.app.update(|cx| {
            w.win
                .update(cx, |v, win, cx| {
                    ui::EntityInputHandler::replace_text_in_range(v, None, "Gamma", win, cx)
                })
                .unwrap()
        });
        w.tick();
        let title = w.read(|v| {
            v.database_snapshot_data(&w.db_id)
                .unwrap()
                .rows
                .iter()
                .find(|r| r.row_id == new_id)
                .map(|r| r.title.plain.clone())
        });
        assert_eq!(
            title.as_deref(),
            Some("Gamma"),
            "typing writes the new title"
        );
        let rows = w.app.update(|cx| {
            w.win
                .update(cx, |v, _, _| {
                    let page_id = v.page_id.clone().unwrap();
                    let page = v.state.workspace.page_mut(&page_id).unwrap();
                    assert!(page.undo().unwrap().is_some(), "expected 1 undo step");
                    v.refresh_document();
                    v.database_snapshot_data(&w.db_id)
                        .unwrap()
                        .rows
                        .iter()
                        .map(|r| r.row_id.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap()
        });
        assert_eq!(
            rows,
            ["r1", "r2"],
            "one undo removes the inserted row together with its typed title"
        );
    }
}

#[test]
fn open_database_popover_hides_the_page_block_hover_under_it() {
    let (mut doc, db_id) = build_regression_doc();
    {
        let page = doc.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-after",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "A paragraph under the row menu".into(),
            },
            Some("p-note"),
            None,
            10,
        )
        .unwrap();
        page.stop_capturing().unwrap();
    }
    let w = RegressionWindow::open_doc((doc, db_id));
    let hovered = || w.read(|v| v.overlays.hovered_block().map(str::to_string));
    // The last row's menu hangs below the database, overlapping the paragraph below it.
    w.open_row_menu("r2");
    let b = w.popover_bounds();
    let p_after = w.app.update(|cx| {
        w.win
            .update(cx, |_, win, _| {
                win.frame_snapshot()
                    .elements
                    .get("page.block.p-after")
                    .expect("p-after bounds")
                    .bounds
            })
            .unwrap()
    });
    let overlap_top = b.y.max(p_after.y);
    let overlap_bottom = b.bottom().min(p_after.y + p_after.height);
    assert!(
        overlap_bottom > overlap_top + 2.0,
        "row menu must overlap p-after (popover={b:?}, p_after={p_after:?})"
    );
    let (x, y) = (b.x + b.w * 0.5, (overlap_top + overlap_bottom) * 0.5);
    w.app.update(|cx| {
        w.win
            .update(cx, |v, _, cx| v.dismiss_all_database_authoring(None, cx))
            .unwrap()
    });
    w.tick();
    mouse_move(&w.headless, x, y, false);
    w.tick();
    assert_eq!(
        hovered().as_deref(),
        Some("p-after"),
        "with the menu closed, the point hovers the paragraph"
    );
    w.open_row_menu("r2");
    assert_eq!(
        hovered(),
        None,
        "opening a database popover must immediately clear existing page block hover before pointer move"
    );
    mouse_move(&w.headless, x, y, false);
    w.tick();
    assert_eq!(
        hovered(),
        None,
        "a pointer on the row menu shows no block handle under it"
    );
    // Moving the pointer OUTSIDE the popover onto the underlying paragraph must also keep page
    // block hover suppressed while any database popover is open.
    let outside_x = (b.right() + 40.0).min(p_after.x + p_after.width - 8.0);
    mouse_move(&w.headless, outside_x, y, false);
    w.tick();
    assert_eq!(
        hovered(),
        None,
        "a pointer outside an open database popover must not light up underlying page block handles"
    );

    // ColumnMenu + Type submenu and Filter/Sort/GroupBy toolbar panels must all shield underlying
    // page block hover and route hover inside the popover itself.
    let panels: [(&str, Box<dyn Fn(&mut crate::PlaygroundView, &str)>); 4] = [
        (
            "ColumnMenuTypeSubmenu",
            Box::new(|v, db| {
                let auth = v.flow.database_state.authoring_mut(db);
                auth.dismiss_popovers();
                auth.column_menu = Some(ColumnMenuState {
                    column_id: "c-status".into(),
                    rename_draft: "Status".into(),
                    type_submenu_open: true,
                });
            }),
        ),
        (
            "Filter",
            Box::new(|v, db| {
                let auth = v.flow.database_state.authoring_mut(db);
                auth.dismiss_popovers();
                auth.toolbar_panel = Some(ActiveToolbarPanel::Filter);
            }),
        ),
        (
            "Sort",
            Box::new(|v, db| {
                let auth = v.flow.database_state.authoring_mut(db);
                auth.dismiss_popovers();
                auth.toolbar_panel = Some(ActiveToolbarPanel::Sort);
            }),
        ),
        (
            "GroupBy",
            Box::new(|v, db| {
                let auth = v.flow.database_state.authoring_mut(db);
                auth.dismiss_popovers();
                auth.toolbar_panel = Some(ActiveToolbarPanel::GroupBy);
            }),
        ),
    ];

    for (label, open_panel) in panels {
        let db_id = w.db_id.clone();
        w.app.update(|cx| {
            w.win
                .update(cx, |v, _, cx| {
                    open_panel(v, &db_id);
                    cx.notify();
                })
                .unwrap()
        });
        w.tick();
        let (bounds, submenu) = w.app.update(|cx| {
            w.win
                .update(cx, |v, win, _| {
                    let layout = v.flow_layout().unwrap();
                    let (_, ov) = v.database_popover_overlay(&layout, win).expect(label);
                    (ov.bounds, ov.submenu_bounds)
                })
                .unwrap()
        });
        let probe = submenu.unwrap_or(bounds);
        if label == "ColumnMenuTypeSubmenu" {
            assert!(
                submenu.is_some(),
                "ColumnMenu with type_submenu_open must expose submenu_bounds"
            );
        }
        mouse_move(
            &w.headless,
            probe.x + probe.w * 0.5,
            probe.y + probe.h * 0.5,
            false,
        );
        w.tick();
        assert_eq!(
            hovered(),
            None,
            "{label}: pointer inside popover/submenu must not hover underlying blocks"
        );
        let in_popover_hover = w.read(|v| {
            matches!(
                v.database_hover.target,
                Some(
                    super::hover::DatabaseHoverTargetKind::PopoverItem { .. }
                        | super::hover::DatabaseHoverTargetKind::PopoverBackground
                )
            )
        });
        assert!(
            in_popover_hover,
            "{label}: pointer inside popover/submenu must resolve popover hover target"
        );
    }
}

#[test]
fn row_menu_and_lane_menu_anchors_follow_kanban_non_first_column_and_table_row() {
    let w = RegressionWindow::open();
    let db_id = w.db_id.clone();

    // 1. Table view: opening r2's RowMenu anchors beside r2's title-cell `...` button, not the
    //    default `block.x + 16.0` fallback.
    let (block_left, r2_menu_btn_x) = w.app.update(|cx| {
        w.win
            .update(cx, |v, win, _| {
                let layout = v.flow_layout().unwrap();
                let geom = v.current_page_geometry(f32::from(win.viewport_size().width));
                let block = layout.block(&db_id).unwrap();
                let title = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::EditCell {
                                row_id,
                                col_type,
                                ..
                            } if row_id == "r2" && col_type == "title"
                        )
                    })
                    .expect("r2 title")
                    .rect;
                let (_, menu_r) = table_row_ops_rects(title);
                (geom.column_x + block.x, geom.column_x + block.x + menu_r.x)
            })
            .unwrap()
    });
    w.open_row_menu("r2");
    let table_pop = w.popover_bounds();
    assert!(
        (table_pop.x - r2_menu_btn_x).abs() <= 24.0,
        "Table RowMenu must anchor near r2 menu button (btn_x={r2_menu_btn_x}, pop={table_pop:?}, block_left={block_left})"
    );

    // 2. Kanban view: switch to Kanban and open RowMenu on a card in a non-first lane, plus
    //    LaneMenu on that same non-first lane. Both must anchor in that lane's X column.
    w.app.update(|cx| {
        w.win
            .update(cx, |v, _, cx| {
                v.set_database_active_view(&db_id, "v-kanban", cx);
            })
            .unwrap()
    });
    w.tick();

    let (second_lane_card_row, card_menu_screen_x, second_lane_key, lane_menu_screen_x) =
        w.app.update(|cx| {
            w.win
                .update(cx, |v, win, _| {
                    let layout = v.flow_layout().unwrap();
                    let geom = v.current_page_geometry(f32::from(win.viewport_size().width));
                    let block = layout.block(&db_id).unwrap();
                    let hits = v.flow.database_authoring_hits(&db_id);
                    let mut lanes: Vec<(f32, String, blocksuite_editor::block_flow::FlowRect)> =
                        hits.iter()
                            .filter_map(|h| match &h.kind {
                                DatabaseAuthoringHitKind::KanbanLaneDropTarget {
                                    bucket_key,
                                    ..
                                } => Some((h.rect.x, bucket_key.clone(), h.rect)),
                                _ => None,
                            })
                            .collect();
                    lanes.sort_by(|a, b| a.0.total_cmp(&b.0));
                    let (first_x, _, _) = lanes.first().expect("first kanban lane").clone();
                    let (_, bucket_key, lane_rect) = lanes
                        .into_iter()
                        .find(|(lx, _, _)| *lx > first_x + 150.0)
                        .expect("non-first kanban lane");
                    let card = hits
                        .iter()
                        .find_map(|h| match &h.kind {
                            DatabaseAuthoringHitKind::KanbanCardDragRegion {
                                row_id,
                                origin_bucket_key,
                                ..
                            } if origin_bucket_key == &bucket_key => Some((row_id.clone(), h.rect)),
                            _ => None,
                        })
                        .expect("card in non-first kanban lane");
                    let (_, card_menu_r) = super::hover::kanban_card_ops_rects(card.1);
                    let (_, lane_menu_r) = super::hover::kanban_lane_header_ops_rects(lane_rect);
                    (
                        card.0,
                        geom.column_x + block.x + card_menu_r.x,
                        bucket_key,
                        geom.column_x + block.x + lane_menu_r.x,
                    )
                })
                .unwrap()
        });

    w.app.update(|cx| {
        w.win
            .update(cx, |v, _, cx| {
                let auth = v.flow.database_state.authoring_mut(&db_id);
                auth.dismiss_popovers();
                auth.row_menu = Some(blocksuite_editor::database::RowMenuState {
                    row_id: second_lane_card_row.clone(),
                    origin_bucket_key: Some(second_lane_key.clone()),
                    move_to_open: false,
                    move_to_scroll_y: 0,
                });
                cx.notify();
            })
            .unwrap()
    });
    w.tick();
    let kanban_row_pop = w.popover_bounds();
    assert!(
        kanban_row_pop.x > block_left + 180.0
            && (kanban_row_pop.x - card_menu_screen_x).abs() <= 40.0,
        "Kanban non-first column card RowMenu must anchor to its card (btn_x={card_menu_screen_x}, pop={kanban_row_pop:?}, block_left={block_left})"
    );

    w.app.update(|cx| {
        w.win
            .update(cx, |v, _, cx| {
                let auth = v.flow.database_state.authoring_mut(&db_id);
                auth.dismiss_popovers();
                auth.lane_menu = Some(blocksuite_editor::database::LaneMenuState {
                    column_id: "c-status".into(),
                    bucket_key: second_lane_key.clone(),
                });
                cx.notify();
            })
            .unwrap()
    });
    w.tick();
    let kanban_lane_pop = w.popover_bounds();
    assert!(
        kanban_lane_pop.x > block_left + 180.0
            && (kanban_lane_pop.x - lane_menu_screen_x).abs() <= 40.0,
        "Kanban non-first column LaneMenu must anchor to its lane header (btn_x={lane_menu_screen_x}, pop={kanban_lane_pop:?}, block_left={block_left})"
    );
}
