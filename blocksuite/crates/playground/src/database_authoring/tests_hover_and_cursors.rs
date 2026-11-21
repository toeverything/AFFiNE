//! Integration tests for paint-only `DatabaseHoverState`, full `CursorStyle` mapping, popover
//! hover isolation, desktop `CenterPeek`, Table/Kanban row/card `…` menus, Calendar idle/hover
//! controls, and Link cell open-vs-edit behavior.

use blocksuite_editor::database::{DatabaseAuthoringHitKind, DatabaseHitKind};
use ui::{CursorStyle, point, px};

use crate::{PlaygroundOptions, PlaygroundTheme};

use super::{
    hover::{
        DatabaseHoverTargetKind, calendar_day_new_row_rect, kanban_card_ops_rects,
        kanban_lane_header_ops_rects, table_row_ops_rects,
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
    let (ladd, _) = kanban_lane_header_ops_rects(lane_rect);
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
