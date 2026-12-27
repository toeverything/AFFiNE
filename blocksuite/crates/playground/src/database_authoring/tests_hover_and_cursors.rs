//! Integration tests for paint-only `DatabaseHoverState`, full `CursorStyle` mapping, popover
//! hover isolation, desktop `CenterPeek`, Table/Kanban row/card `…` menus, Calendar idle/hover
//! controls, and Link cell open-vs-edit behavior.

use blocksuite_editor::database::{DatabaseAuthoringHitKind, DatabaseHitKind};
use ui::{CursorStyle, point, px};

use crate::{PlaygroundOptions, PlaygroundTheme};

use super::{
    hover::{
        DatabaseHoverTargetKind, calendar_day_new_row_rect, kanban_card_ops_rects,
        table_row_ops_rects,
    },
    tests_dnd_motion::mouse_move,
    tests_inline_and_overflow::build_roadmap_doc,
    tests_inline_and_popovers::open_authoring_window,
};

#[test]
fn database_hover_cursors_popover_isolation_and_desktop_peek_and_row_ops() {
    let (state, db_id) = build_roadmap_doc();
    let (platform, app, win, headless) = open_authoring_window(
        1280,
        900,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
        state,
    );
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    let snapshot = || {
        app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        })
    };
    tick();

    let to_screen = |lx: f32, ly: f32, scrolls_x: bool| -> (f32, f32) {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let r = v
                    .database_local_rect_to_screen(
                        &db_id,
                        blocksuite_editor::block_flow::FlowRect::new(lx, ly, 1.0, 1.0),
                        scrolls_x,
                        w,
                    )
                    .expect("screen rect");
                (r.x, r.y)
            })
            .unwrap()
        })
    };

    // 1. Table view: resize handle -> ResizeLeftRight, title text cell -> IBeam,
    //    row grip -> OpenHand, OPEN op -> PointingHand + opens desktop CenterPeek.
    let (resize_pt, title_pt, grip_pt, peek_pt, menu_pt, col_hdr_pt) = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let hits = v.flow.database_authoring_hits(&db_id);
            let resize = hits
                .iter()
                .find(|h| matches!(h.kind, DatabaseAuthoringHitKind::ResizeColumnHandle { .. }))
                .expect("resize handle")
                .rect;
            let col_hdr = hits
                .iter()
                .find(|h| matches!(h.kind, DatabaseAuthoringHitKind::OpenColumnMenu { .. }))
                .expect("column header")
                .rect;
            let title = hits
                .iter()
                .find(|h| {
                    matches!(
                        &h.kind,
                        DatabaseAuthoringHitKind::EditCell { row_id, col_type, .. }
                            if row_id == "r1" && col_type == "title"
                    )
                })
                .expect("r1 title cell")
                .rect;
            let (peek_r, menu_r) = table_row_ops_rects(title);
            (
                (resize.x + resize.w * 0.5, resize.y + resize.h * 0.5),
                (title.x + 12.0, title.y + title.h * 0.5),
                (title.x - 23.0, title.y + title.h * 0.5),
                (peek_r.x + peek_r.w * 0.5, peek_r.y + peek_r.h * 0.5),
                (menu_r.x + menu_r.w * 0.5, menu_r.y + menu_r.h * 0.5),
                (col_hdr.x + 16.0, col_hdr.y + col_hdr.h * 0.5),
            )
        })
        .unwrap()
    });

    let cursor_at = |pt: (f32, f32), scrolls_x: bool| -> Option<CursorStyle> {
        let (sx, sy) = to_screen(pt.0, pt.1, scrolls_x);
        mouse_move(&headless, sx, sy, false);
        tick();
        app.update(|cx| win.read(cx).unwrap().database_hover_cursor())
    };

    assert_eq!(
        cursor_at(resize_pt, true),
        Some(CursorStyle::ResizeLeftRight)
    );
    assert_eq!(cursor_at(title_pt, true), Some(CursorStyle::IBeam));
    assert_eq!(cursor_at(grip_pt, false), Some(CursorStyle::OpenHand));
    assert_eq!(cursor_at(peek_pt, true), Some(CursorStyle::PointingHand));

    // Clicking OPEN opens desktop CenterPeek centered below topbar (not pinned to bottom).
    let (psx, psy) = to_screen(peek_pt.0, peek_pt.1, true);
    headless.simulate_click(point(px(psx), px(psy)));
    tick();
    assert!(
        app.update(|cx| win.read(cx).unwrap().database_record_sheet().is_some()),
        "clicking Table OPEN op must open desktop CenterPeek"
    );
    let snap = snapshot();
    let peek_bounds = &snap
        .elements
        .get("overlay.database_record_sheet")
        .expect("desktop CenterPeek snapshot")
        .bounds;
    assert!(
        peek_bounds.y + peek_bounds.height < 890.0,
        "desktop CenterPeek must float centered rather than pinned to bottom: {peek_bounds:?}"
    );
    app.update(|cx| {
        win.update(cx, |v, _, cx| v.close_database_record_sheet(cx))
            .unwrap()
    });
    tick();

    // 2. Popover hover isolation: opening a column menu and moving pointer inside popover
    //    resolves PopoverItem / PopoverBackground and NEVER penetrates to TableRow/Resize.
    let (chx, chy) = to_screen(col_hdr_pt.0, col_hdr_pt.1, true);
    headless.simulate_click(point(px(chx), px(chy)));
    tick();
    let pop_item_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v
                .database_popover_overlay(&layout, w)
                .expect("column menu popover");
            let first_hit = ov.hits.first().expect("popover hit");
            (
                first_hit.rect.x + 12.0,
                first_hit.rect.y + first_hit.rect.h * 0.5,
            )
        })
        .unwrap()
    });
    mouse_move(&headless, pop_item_pt.0, pop_item_pt.1, false);
    tick();
    assert!(
        app.update(|cx| {
            matches!(
                win.read(cx).unwrap().database_hover.target,
                Some(DatabaseHoverTargetKind::PopoverItem { .. })
            )
        }),
        "pointer inside open database popover must resolve PopoverItem without penetrating"
    );
    app.update(|cx| {
        win.update(cx, |v, _, cx| v.dismiss_all_database_authoring(None, cx))
            .unwrap()
    });
    tick();

    // 3. Table row `…` menu -> Insert After adds 1 row.
    let before_rows = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .database_snapshot_data(&db_id)
            .unwrap()
            .rows
            .len()
    });
    let (msx, msy) = to_screen(menu_pt.0, menu_pt.1, true);
    mouse_move(&headless, msx, msy, false);
    tick();
    headless.simulate_click(point(px(msx), px(msy)));
    tick();
    let insert_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v
                .database_popover_overlay(&layout, w)
                .expect("row menu popover");
            let dup = ov
                .hits
                .iter()
                .find(|h| matches!(h.kind, DatabaseAuthoringHitKind::RowMenuInsertBelow { .. }))
                .expect("Insert After hit");
            (dup.rect.x + 12.0, dup.rect.y + dup.rect.h * 0.5)
        })
        .unwrap()
    });
    headless.simulate_click(point(px(insert_pt.0), px(insert_pt.1)));
    tick();
    let after_rows = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .database_snapshot_data(&db_id)
            .unwrap()
            .rows
            .len()
    });
    assert_eq!(after_rows, before_rows + 1, "Insert After must add one row");

    // 4. Kanban view: card hover shows OPEN/… ops and lane hover shows + (add at start).
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_database_active_view(&db_id, "v-unnamed-kanban", cx)
        })
        .unwrap()
    });
    tick();
    let (card_rect, lane_rect) = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_authoring_hits(&db_id)
            .iter()
            .fold((None, None), |(c, l), h| match h.kind {
                DatabaseAuthoringHitKind::KanbanCardDragRegion { .. } if c.is_none() => {
                    (Some(h.rect), l)
                }
                DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. } if l.is_none() => {
                    (c, Some(h.rect))
                }
                _ => (c, l),
            })
    });
    let card_rect = card_rect.expect("kanban card");
    let lane_rect = lane_rect.expect("kanban lane");
    let (kpeek, _) = kanban_card_ops_rects(card_rect);
    let (ksx, ksy) = to_screen(kpeek.x + 8.0, kpeek.y + 8.0, true);
    mouse_move(&headless, ksx, ksy, false);
    tick();
    let ksnap = snapshot();
    assert!(ksnap.elements.contains_key("overlay.kanban_card_op_peek"));
    assert!(ksnap.elements.contains_key("overlay.kanban_card_op_menu"));
    assert_eq!(
        app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
        Some(CursorStyle::PointingHand)
    );
    let (ladd, _) = blocksuite_editor::database::group_header_ops_rects(
        crate::block_flow::FlowRect::new(
            lane_rect.x,
            lane_rect.y,
            lane_rect.w,
            blocksuite_editor::database::KANBAN_LANE_HEADER_HEIGHT,
        ),
        false,
    );
    let (lsx, lsy) = to_screen(ladd.x + 8.0, ladd.y + 8.0, true);
    mouse_move(&headless, lsx, lsy, false);
    tick();
    assert_eq!(
        app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
        Some(CursorStyle::PointingHand)
    );

    // 5. Calendar view: Sort hidden in toolbar, idle Today has NO permanent `+`, hover day
    //    shows `+ New row`, hover event right edge shows ResizeLeftRight.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_database_active_view(&db_id, "v-cal", cx)
        })
        .unwrap()
    });
    tick();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let hits = v.flow.database_authoring_hits(&db_id);
            assert!(
                !hits
                    .iter()
                    .any(|h| matches!(h.kind, DatabaseAuthoringHitKind::ToolbarToggleSort)),
                "Calendar view must hide Sort button in toolbar"
            );
            assert!(
                !hits.iter().any(|h| matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::CalendarAddRowOnDay { .. }
                )),
                "Calendar desktop idle must not emit permanent `+` buttons"
            );
        })
        .unwrap()
    });
    let (day_rect, event_rect) = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_authoring_hits(&db_id)
            .iter()
            .fold((None, None), |(d, e), h| match h.kind {
                DatabaseAuthoringHitKind::CalendarDayDropTarget { .. } if d.is_none() => {
                    (Some(h.rect), e)
                }
                DatabaseAuthoringHitKind::CalendarDragEventStart { .. } if e.is_none() => {
                    (d, Some(h.rect))
                }
                _ => (d, e),
            })
    });
    let day_rect = day_rect.expect("calendar day");
    let new_r = calendar_day_new_row_rect(day_rect);
    let (dsx, dsy) = to_screen(new_r.x + 12.0, new_r.y + new_r.h * 0.5, false);
    mouse_move(&headless, dsx, dsy, false);
    tick();
    assert!(
        snapshot()
            .elements
            .contains_key("overlay.calendar_day_new_row"),
        "hovering Calendar day must paint `+ New row`"
    );
    assert_eq!(
        app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
        Some(CursorStyle::PointingHand)
    );
    if let Some(er) = event_rect {
        for (x, cursor) in [
            (er.x + 2.0, CursorStyle::ResizeLeftRight),
            (er.right() - 2.0, CursorStyle::OpenHand),
        ] {
            let (esx, esy) = to_screen(x, er.y + er.h * 0.5, false);
            mouse_move(&headless, esx, esy, false);
            tick();
            assert_eq!(
                app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
                Some(cursor),
                "only the start of the first week segment is a date endpoint"
            );
        }
    }

    // Check CalendarToday hidden when on current month.
    app.update(|cx| {
        win.update(cx, |v, _, cx| v.set_database_calendar_today(&db_id, cx))
            .unwrap()
    });
    tick();
    let has_today_btn = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_hits(&db_id)
            .iter()
            .any(|h| matches!(h.kind, DatabaseHitKind::CalendarToday))
    });
    assert!(
        !has_today_btn,
        "Calendar Today nav button must be hidden when already viewing current month"
    );
}

#[test]
fn database_view_tools_are_visible_on_desktop_hover() {
    blocksuite_editor::database::with_database_snapshots(|| {
        let (state, db_id) = build_roadmap_doc();
        let (platform, app, win, headless) =
            open_authoring_window(1280, 800, PlaygroundOptions::default(), state);
        let frame = || {
            platform.run_until_parked();
            headless.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                win.update(cx, |_, window, _| window.frame_snapshot().clone())
                    .unwrap()
            })
        };
        let tools = ["filter", "sort", "search", "view_settings", "new_record"]
            .map(|name| format!("page.block.{db_id}.toolbar.{name}"));
        let assert_tools = |snapshot: &ui::harness::FrameSnapshot, visible| {
            for id in &tools {
                assert_eq!(snapshot.elements.contains_key(id), visible, "{id}");
            }
        };

        assert_tools(&frame(), false);
        let pos = app.update(|cx| {
            win.update(cx, |v, window, _| {
                let filter = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .find(|h| matches!(h.kind, DatabaseAuthoringHitKind::ToolbarToggleFilter))
                    .unwrap();
                let screen = v
                    .database_local_rect_to_screen(&db_id, filter.rect, false, window)
                    .unwrap();
                (screen.x + screen.w * 0.5, screen.y + screen.h * 0.5)
            })
            .unwrap()
        });
        mouse_move(&headless, pos.0, pos.1, false);
        assert_tools(&frame(), true);
        mouse_move(&headless, 2.0, 2.0, false);
        assert_tools(&frame(), false);
    });
}

#[test]
fn calendar_today_and_month_step_clear_hover_and_cursor_without_pointer_move() {
    use ui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
        let (state, db_id) = build_roadmap_doc();
        let (platform, app, win, headless) = open_authoring_window(
            1280,
            800,
            PlaygroundOptions {
                theme,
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

        // Switch to Calendar view and step to next month so `Today` button is visible.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.set_database_active_view(&db_id, "v-cal", cx);
                v.step_database_calendar_month(&db_id, 1, cx);
            })
            .unwrap()
        });
        tick();

        let hit_screen = |kind_fn: &dyn Fn(&DatabaseHitKind) -> bool| {
            app.update(|cx| {
                win.update(cx, |v, window, _| {
                    let hit = v
                        .flow
                        .database_hits(&db_id)
                        .iter()
                        .find(|h| kind_fn(&h.kind))?;
                    v.database_local_rect_to_screen(&db_id, hit.rect, hit.scrolls_x, window)
                })
                .unwrap()
            })
        };
        let has_hover_quad_at = |rect: blocksuite_editor::block_flow::FlowRect| -> bool {
            app.update(|cx| {
                win.update(cx, |_, window, _| {
                    window.rendered_scene().quads.iter().any(|q| {
                        let x = q.bounds.origin.x.as_f32();
                        let y = q.bounds.origin.y.as_f32();
                        let w = q.bounds.size.width.as_f32();
                        let h = q.bounds.size.height.as_f32();
                        (x - rect.x).abs() <= 1.5
                            && (y - rect.y).abs() <= 1.5
                            && (w - rect.w).abs() <= 1.5
                            && (h - rect.h).abs() <= 1.5
                    })
                })
                .unwrap()
            })
        };

        // 1. Hover `Today`: must show ControlRect hover fill and PointingHand cursor.
        let today_rect = hit_screen(&|k| matches!(k, DatabaseHitKind::CalendarToday))
            .expect("Today button must be visible on non-current month");
        let (tx, ty) = (
            today_rect.x + today_rect.w * 0.5,
            today_rect.y + today_rect.h * 0.5,
        );
        mouse_move(&headless, tx, ty, false);
        tick();
        assert!(
            app.update(|cx| matches!(
                win.read(cx).unwrap().database_hover.target,
                Some(DatabaseHoverTargetKind::ControlRect { .. })
            )),
            "hovering Calendar Today must set ControlRect hover target"
        );
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            Some(CursorStyle::PointingHand)
        );
        assert!(
            has_hover_quad_at(today_rect),
            "hovering Calendar Today must paint a hover quad at {today_rect:?}"
        );

        // 2. Click `Today` without moving pointer: button hides, hover & cursor clear, 0 ghost quad.
        headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(tx), px(ty)),
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }));
        headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(tx), px(ty)),
            modifiers: Modifiers::none(),
            click_count: 1,
        }));
        tick();
        assert!(
            hit_screen(&|k| matches!(k, DatabaseHitKind::CalendarToday)).is_none(),
            "Today button must hide after jumping back to current month"
        );
        assert!(
            app.update(|cx| win.read(cx).unwrap().database_hover.target.is_none()),
            "clicking Today without moving pointer must clear database_hover.target"
        );
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            None,
            "clicking Today without moving pointer must restore default cursor"
        );
        assert!(
            !has_hover_quad_at(today_rect),
            "no ghost hover quad may remain at Today's former rect {today_rect:?}"
        );

        // 2b. Same-frame pointer jitter (`+1px` MouseMove before the next layout tick) after
        //     clicking `Today` must NOT re-store the removed button from stale hits.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.step_database_calendar_month(&db_id, 1, cx);
            })
            .unwrap()
        });
        tick();
        let today_jitter_rect = hit_screen(&|k| matches!(k, DatabaseHitKind::CalendarToday))
            .expect("Today button must reappear after stepping next month");
        let (jx, jy) = (
            today_jitter_rect.x + today_jitter_rect.w * 0.5,
            today_jitter_rect.y + today_jitter_rect.h * 0.5,
        );
        mouse_move(&headless, jx, jy, false);
        tick();
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            Some(CursorStyle::PointingHand)
        );
        headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(jx), px(jy)),
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }));
        headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(jx), px(jy)),
            modifiers: Modifiers::none(),
            click_count: 1,
        }));
        // Same-frame 1px pointer jitter BEFORE `tick()` runs `render_page`.
        mouse_move(&headless, jx + 1.0, jy, false);
        tick();
        assert!(
            app.update(|cx| win.read(cx).unwrap().database_hover.target.is_none()),
            "same-frame jitter after clicking Today must not re-store removed Today hover"
        );
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            None,
            "same-frame jitter after clicking Today must not leak PointingHand cursor"
        );
        assert!(
            !has_hover_quad_at(today_jitter_rect),
            "no ghost hover quad may remain after same-frame jitter at {today_jitter_rect:?}"
        );

        // 3. Hover `>` (CalendarNextMonth) and click without moving pointer: `>` remains under
        //    the pointer in the next month, so hover & PointingHand persist (1:1 JS `:hover`).
        let next_rect = hit_screen(&|k| matches!(k, DatabaseHitKind::CalendarNextMonth))
            .expect("CalendarNextMonth button must exist");
        let (nx, ny) = (
            next_rect.x + next_rect.w * 0.5,
            next_rect.y + next_rect.h * 0.5,
        );
        mouse_move(&headless, nx, ny, false);
        tick();
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            Some(CursorStyle::PointingHand)
        );
        headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(nx), px(ny)),
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }));
        headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(nx), px(ny)),
            modifiers: Modifiers::none(),
            click_count: 1,
        }));
        tick();
        assert!(
            app.update(|cx| matches!(
                win.read(cx).unwrap().database_hover.target,
                Some(DatabaseHoverTargetKind::ControlRect { .. })
            )),
            "clicking CalendarNextMonth while pointer stays on `>` must keep ControlRect hover"
        );
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            Some(CursorStyle::PointingHand)
        );

        // 4. General view-local `database_state` mutation (without explicit clear) must also
        //    invalidate `database_hover_is_current()` and suppress stale cursor/paint.
        let today_again = hit_screen(&|k| matches!(k, DatabaseHitKind::CalendarToday))
            .expect("Today button must reappear after stepping next month");
        mouse_move(
            &headless,
            today_again.x + today_again.w * 0.5,
            today_again.y + today_again.h * 0.5,
            false,
        );
        tick();
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            Some(CursorStyle::PointingHand)
        );
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.flow
                    .database_state
                    .set_calendar_selected_day(&db_id, Some(1));
                cx.notify();
            })
            .unwrap()
        });
        tick();
        assert!(
            app.update(|cx| !win.read(cx).unwrap().database_hover_is_current()),
            "view-local database_state revision bump must invalidate database_hover_is_current"
        );
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            None,
            "stale hover after database_state revision bump must not leak PointingHand cursor"
        );

        // 5. Scrolling/mutating an open Page database popover (`authoring_mut` bumps
        //    `db_revision` before `refresh_database_hover`) must keep `PopoverItem` hover.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.set_database_active_view(&db_id, "v-table", cx);
                v.flow.database_state.authoring_mut(&db_id).calc_menu =
                    Some(blocksuite_editor::database::CalcMenuState {
                        column_id: "col-est".into(),
                        group_key: String::new(),
                        open_group: None,
                    });
                cx.notify();
            })
            .unwrap()
        });
        tick();
        let pop_item_pt = app.update(|cx| {
            win.update(cx, |v, window, _| {
                let layout = v.flow_layout().expect("page layout");
                let (_, overlay) = v
                    .database_popover_overlay(&layout, window)
                    .expect("calc_menu popover overlay");
                let hit = overlay.hits.first().expect("popover item hit");
                (hit.rect.x + hit.rect.w * 0.5, hit.rect.y + hit.rect.h * 0.5)
            })
            .unwrap()
        });
        mouse_move(&headless, pop_item_pt.0, pop_item_pt.1, false);
        tick();
        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                let _ = v.flow.database_state.authoring_mut(&db_id);
                v.refresh_database_hover(window, cx);
                assert!(
                    matches!(
                        v.database_hover.target,
                        Some(DatabaseHoverTargetKind::PopoverItem { .. })
                    ),
                    "refresh_database_hover after popover db_revision bump must preserve PopoverItem"
                );
                assert_eq!(v.database_hover_cursor(), Some(CursorStyle::PointingHand));
            })
            .unwrap()
        });
    }
}

#[test]
fn edgeless_active_note_calendar_today_clears_hover_and_cursor_without_pointer_move() {
    use ui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    let (state, db_id) = build_roadmap_doc();
    let (platform, app, win, headless) = open_authoring_window(
        1280,
        900,
        PlaygroundOptions {
            mode: crate::PlaygroundMode::Edgeless,
            theme: PlaygroundTheme::Light,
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

    // Enter Active Note editing on `p-note`, switch embedded database to Calendar + next month.
    app.update(|cx| {
        win.update(cx, |v, window, cx| {
            assert!(v.edgeless_begin_inline_edit_at("p-note", None, window, cx));
            v.set_database_active_view(&db_id, "v-cal", cx);
            v.step_database_calendar_month(&db_id, 1, cx);
        })
        .unwrap()
    });
    tick();

    let today_screen = app.update(|cx| {
        win.update(cx, |v, window, _| {
            let hit = v
                .flow
                .database_hits(&db_id)
                .iter()
                .find(|h| matches!(h.kind, DatabaseHitKind::CalendarToday))?;
            v.database_local_rect_to_screen(&db_id, hit.rect, hit.scrolls_x, window)
        })
        .unwrap()
    });
    let today_rect = today_screen.expect("Today button must be visible in Active Note Calendar");
    let (tx, ty) = (
        today_rect.x + today_rect.w * 0.5,
        today_rect.y + today_rect.h * 0.5,
    );
    mouse_move(&headless, tx, ty, false);
    tick();
    assert_eq!(
        app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
        Some(CursorStyle::PointingHand)
    );

    headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(tx), px(ty)),
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    }));
    headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: point(px(tx), px(ty)),
        modifiers: Modifiers::none(),
        click_count: 1,
    }));
    tick();

    assert!(
        app.update(|cx| {
            let v = win.read(cx).unwrap();
            !v.flow
                .database_hits(&db_id)
                .iter()
                .any(|h| matches!(h.kind, DatabaseHitKind::CalendarToday))
        }),
        "Active Note Calendar Today button must hide after click"
    );
    assert!(
        app.update(|cx| win.read(cx).unwrap().database_hover.target.is_none()),
        "Active Note Calendar Today click must clear database_hover.target"
    );
    assert_eq!(
        app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
        None,
        "Active Note Calendar Today click must clear PointingHand cursor"
    );
}
