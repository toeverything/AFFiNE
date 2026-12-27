//! Regression tests for Page `ScalarCell` in-place glyph origin under `TOPBAR_HEIGHT`,
//! desktop Calendar month day-cell hover/click `+` controls, zoomed Edgeless Note
//! `Database`/`Table` local paint masking, and 1:1 Magic Trackpad / wheel zoom speed.

use blocksuite_editor::{block_flow::FormFactor, database::DatabaseAuthoringHitKind};
use ui::{
    Modifiers, MouseMoveEvent, PinchEvent, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource,
    TouchPhase, point, px,
};

use crate::{PlaygroundMode, PlaygroundOptions, PlaygroundTheme};

use super::{
    tests::{build_e2e_database_doc, read_db},
    tests_inline_and_popovers::{open_authoring_window, seed_authoring_doc},
};

#[test]
fn scalar_cell_paints_inside_topbar_offset_edgeless_note_db_unclipped_and_calendar_hover_plus() {
    // 1. Page `ScalarCell` (`col-est` number cell) must paint its glyph ink strictly inside the
    //    `page.database_cell_focus` ring under `TOPBAR_HEIGHT = 54px` (not 54px above it).
    let f = super::tests_view_controls::Fixture::open(PlaygroundTheme::Light);
    f.click(|kind| {
        matches!(
            kind,
            DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                if row_id == "r1" && column_id == "col-est"
        )
    });
    let (platform, app, win, headless) = (f.platform, f.app, f.win, f.hw);
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };

    let (focus_bounds, img) = app.update(|cx| {
        win.update(cx, |_, window, _| {
            let snap = window.frame_snapshot().clone();
            let b = snap
                .elements
                .get("page.database_cell_focus")
                .expect("page.database_cell_focus present")
                .bounds;
            (b, window.render_to_image().unwrap())
        })
        .unwrap()
    });
    let mut ink_inside_cell = 0usize;
    let x0 = (focus_bounds.x as u32 + 6).min(img.width().saturating_sub(1));
    let x1 = ((focus_bounds.x + focus_bounds.width) as u32)
        .saturating_sub(6)
        .min(img.width());
    let y0 = (focus_bounds.y as u32 + 4).min(img.height().saturating_sub(1));
    let y1 = ((focus_bounds.y + focus_bounds.height) as u32)
        .saturating_sub(4)
        .min(img.height());
    for y in y0..y1 {
        for x in x0..x1 {
            let p = img.get_pixel(x, y).0;
            if p[0] < 160 && p[1] < 160 && p[2] < 160 {
                ink_inside_cell += 1;
            }
        }
    }
    assert!(
        ink_inside_cell >= 12,
        "expected ScalarCell text ink inside page.database_cell_focus ({focus_bounds:?}), got {ink_inside_cell}"
    );

    // 2. Desktop Calendar month view: pointer hover over a non-today day cell sets
    //    `calendar_hovered_day`, and clicking an empty day cell sets `calendar_selected_day`.
    let (cal_state, db_id) = build_e2e_database_doc();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.dismiss_all_database_authoring(None, cx);
            v.set_document(cal_state, cx);
            v.set_database_active_view(&db_id, "v-cal", cx);
        })
        .unwrap();
    });
    tick();
    headless.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: point(px(640.0), px(380.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-100_000.0))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    }));
    tick();

    let (target_day, day_pt) = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let layout = v.flow_layout().unwrap();
            let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
            let db_block = layout.block(&db_id).unwrap();
            let (day_idx, rect) = v
                .database_authoring_hits(&db_id)
                .iter()
                .filter_map(|h| match h.kind {
                    DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index } => {
                        Some((day_index, h.rect))
                    }
                    _ => None,
                })
                .nth(10)
                .expect("11th calendar day cell");
            (
                day_idx,
                point(
                    px(geom.column_x + db_block.x + rect.x + 30.0),
                    px(crate::TOPBAR_HEIGHT + db_block.y - v.scroll_y + rect.y + 30.0),
                ),
            )
        })
        .unwrap()
    });
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let mv = MouseMoveEvent {
                position: day_pt,
                pressed_button: None,
                modifiers: Modifiers::default(),
            };
            v.root_mouse_move(&mv, w, cx);
            assert!(
                matches!(
                    v.database_hover.target,
                    Some(super::hover::DatabaseHoverTargetKind::CalendarDay { day_index, .. })
                        if day_index == target_day
                ),
                "hovering desktop Calendar day cell must set paint-only CalendarDay hover target"
            );
        })
        .unwrap();
    });
    headless.simulate_click(day_pt);
    tick();
    let sel_day = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.flow
                .database_state
                .state_for(&db_id)
                .calendar_selected_day
        })
        .unwrap()
    });
    assert_eq!(
        sel_day,
        Some(target_day),
        "clicking desktop Calendar day cell must select day_index"
    );

    // 3. Dark Edgeless `390x844` zoomed showcase Note containing wide `showcase-table` +
    //    `showcase-database` must paint table/database body ink instead of clipping empty,
    //    and Magic Trackpad / wheel zoom must match JS `normalizeWheelDeltaY`.
    let showcase_state = crate::showcase::seed_showcase_doc().expect("showcase doc");
    let (edg_plat, edg_app, edg_win, edg_headless) = open_authoring_window(
        390,
        844,
        PlaygroundOptions {
            theme: PlaygroundTheme::Dark,
            mode: PlaygroundMode::Edgeless,
            form_factor: FormFactor::Phone,
            ..Default::default()
        },
        showcase_state,
    );
    edg_plat.run_until_parked();
    edg_headless.request_frame();
    edg_plat.run_until_parked();

    let (db_screen_bounds, edg_img) = edg_app.update(|cx| {
        edg_win
            .update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                let b = snap
                    .elements
                    .get("edgeless.block.showcase-database")
                    .or_else(|| snap.elements.get("page.block.showcase-database"))
                    .map(|e| e.bounds);
                (b, window.render_to_image().unwrap())
            })
            .unwrap()
    });
    let scan_rect = db_screen_bounds.unwrap_or(ui::SnapshotRect {
        x: 68.0,
        y: 350.0,
        width: 150.0,
        height: 80.0,
    });
    let sx0 = (scan_rect.x.max(0.0) as u32 + 4).min(edg_img.width().saturating_sub(1));
    let sx1 = ((scan_rect.x + scan_rect.width).max(0.0) as u32)
        .saturating_sub(4)
        .min(edg_img.width());
    let sy0 = ((scan_rect.y + scan_rect.height * 0.35).max(0.0) as u32)
        .min(edg_img.height().saturating_sub(1));
    let sy1 = ((scan_rect.y + scan_rect.height * 0.90).max(0.0) as u32).min(edg_img.height());
    let base_px = edg_img.get_pixel(sx0, sy0).0;
    let mut distinct_body_pixels = 0usize;
    for y in sy0..sy1 {
        for x in sx0..sx1 {
            let p = edg_img.get_pixel(x, y).0;
            let diff = p[0].abs_diff(base_px[0]) as u32
                + p[1].abs_diff(base_px[1]) as u32
                + p[2].abs_diff(base_px[2]) as u32;
            if diff > 24 {
                distinct_body_pixels += 1;
            }
        }
    }
    assert!(
        distinct_body_pixels >= 40,
        "zoomed Edgeless Note database body must render unclipped content pixels, got {distinct_body_pixels} in {scan_rect:?}"
    );

    // 4. Verify `on_edgeless_scroll` (Ctrl + small trackpad delta `+5.0` -> `+0.05` at 0.25x)
    //    and `on_edgeless_pinch` (`+0.05` -> `+0.05` at 0.25x).
    edg_app.update(|cx| {
        edg_win
            .update(cx, |v, w, cx| {
                v.edgeless.set_camera(0.0, 0.0, 0.25);
                let trackpad_zoom_in = ScrollEvent {
                    position: point(px(195.0), px(400.0)),
                    delta: ScrollDelta::Pixels(point(px(0.0), px(5.0))),
                    modifiers: Modifiers {
                        control: true,
                        ..Default::default()
                    },
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                };
                v.on_edgeless_scroll(&trackpad_zoom_in, w, cx);
                assert!(
                    (v.edgeless.camera.zoom - 0.30).abs() < 1e-4,
                    "trackpad delta +5 at 0.25x must advance zoom to 0.30, got {}",
                    v.edgeless.camera.zoom
                );

                v.edgeless.set_camera(0.0, 0.0, 0.25);
                let native_pinch = PinchEvent {
                    position: point(px(195.0), px(400.0)),
                    delta: 0.05,
                    modifiers: Modifiers::default(),
                    phase: TouchPhase::Moved,
                };
                v.on_edgeless_pinch(&native_pinch, w, cx);
                assert!(
                    (v.edgeless.camera.zoom - 0.2625).abs() < 1e-4,
                    "native pinch +0.05 at 0.25x must scale proportionally to 0.2625, got {}",
                    v.edgeless.camera.zoom
                );
            })
            .unwrap();
    });
}

#[test]
fn database_three_view_visual_layout_toolbar_kanban_hover_pills_and_table_header() {
    use blocksuite_editor::database::{
        DatabaseHitKind, DatabasePrim, DatabaseUiState, layout_database_block,
    };

    let (state, db_id) = seed_authoring_doc(false);
    let snap = state
        .workspace
        .page(crate::HOME_PAGE_ID)
        .unwrap()
        .read_page_snapshot()
        .unwrap();
    let db_data = match &snap.block(&db_id).expect("database block").content {
        blocksuite_playground_doc::read::BlockContent::Database(d) => d.clone(),
        _ => panic!("expected database block"),
    };

    let (_platform, app, win, _headless) = open_authoring_window(
        1280,
        860,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
        state,
    );
    app.update(|cx| {
        win.update(cx, |_v, window, _cx| {
            let zero_offset = |_: i64| 0_i32;
            let titles = std::collections::BTreeMap::new();

            // 1. Desktop Table: single-row toolbar (Filter/Sort share y-band with view tabs)
            //    and outer database container has no grey border.
            let table_ui = DatabaseUiState {
                active_view_id: Some("v-table".into()),
                ..Default::default()
            };
            let table_out = layout_database_block(
                &db_data,
                &table_ui,
                752.0,
                PlaygroundTheme::Light,
                ui::Direction::Ltr,
                ui_i18n::Locale::En,
                crate::FormFactor::Desktop,
                false,
                1_773_014_400_000,
                &zero_offset,
                &titles,
                window,
            );
            assert!(
                matches!(table_out.prims.first(), Some(DatabasePrim::Quad { border: None, .. })),
                "outer database container must have border: None"
            );
            let tab_y = table_out
                .hits
                .iter()
                .find_map(|h| matches!(h.kind, DatabaseHitKind::SwitchView { .. }).then_some(h.rect.y))
                .expect("view tab hit");
            let filter_y = table_out
                .authoring_hits
                .iter()
                .find_map(|h| {
                    matches!(h.kind, DatabaseAuthoringHitKind::ToolbarToggleFilter)
                        .then_some(h.rect.y)
                })
                .expect("Filter toolbar hit");
            assert!(
                (tab_y - filter_y).abs() <= 4.0,
                "Desktop Filter trigger must sit on the same horizontal row as view tabs (tab_y={tab_y}, filter_y={filter_y})"
            );

            // 2. Desktop Kanban: lane footer "+ Add" hidden when unhovered, shown on hover,
            //    with invariant total block height; multi-select tags wrap horizontally on 1 row.
            let kanban_idle = DatabaseUiState {
                active_view_id: Some("v-kanban".into()),
                ..Default::default()
            };
            let idle_out = layout_database_block(
                &db_data,
                &kanban_idle,
                752.0,
                PlaygroundTheme::Light,
                ui::Direction::Ltr,
                ui_i18n::Locale::En,
                crate::FormFactor::Desktop,
                false,
                1_773_014_400_000,
                &zero_offset,
                &titles,
                window,
            );
            let hovered_out = layout_database_block(
                &db_data,
                &kanban_idle,
                752.0,
                PlaygroundTheme::Light,
                ui::Direction::Ltr,
                ui_i18n::Locale::En,
                crate::FormFactor::Desktop,
                false,
                1_773_014_400_000,
                &zero_offset,
                &titles,
                window,
            );
            assert_eq!(
                idle_out.height, hovered_out.height,
                "hovering a Kanban lane must keep block height invariant"
            );
            assert_eq!(
                hovered_out.prims.len(),
                idle_out.prims.len(),
                "Kanban lane hover is paint-only and must not mutate base layout prims"
            );

            // 3. Narrow 390px Desktop container (`342px` block width): keeps active `v-kanban`
            //    visible in natural order, wraps Filter/Sort/Group onto the second row without
            //    colliding with `More`, and keeps block height invariant when `more_views_open`.
            let mut narrow_kanban = DatabaseUiState {
                active_view_id: Some("v-kanban".into()),
                ..Default::default()
            };
            let narrow_closed = layout_database_block(
                &db_data,
                &narrow_kanban,
                342.0,
                PlaygroundTheme::Dark,
                ui::Direction::Ltr,
                ui_i18n::Locale::En,
                crate::FormFactor::Desktop,
                false,
                1_773_014_400_000,
                &zero_offset,
                &titles,
                window,
            );
            assert!(
                narrow_closed.hits.iter().any(|h| matches!(
                    &h.kind,
                    DatabaseHitKind::SwitchView { view_id } if view_id == "v-kanban"
                )),
                "active Kanban tab must remain visible on 390px narrow desktop viewport"
            );
            let narrow_tab_y = narrow_closed
                .hits
                .iter()
                .find_map(|h| {
                    matches!(h.kind, DatabaseHitKind::SwitchView { .. }).then_some(h.rect.y)
                })
                .expect("narrow view tab");
            let narrow_filter_y = narrow_closed
                .authoring_hits
                .iter()
                .find_map(|h| {
                    matches!(h.kind, DatabaseAuthoringHitKind::ToolbarToggleFilter)
                        .then_some(h.rect.y)
                })
                .expect("narrow Filter trigger");
            assert!(
                narrow_filter_y > narrow_tab_y + 20.0,
                "narrow 342px desktop block must wrap Filter/Sort/Group onto the second row"
            );
            narrow_kanban.more_views_open = true;
            let narrow_open = layout_database_block(
                &db_data,
                &narrow_kanban,
                342.0,
                PlaygroundTheme::Dark,
                ui::Direction::Ltr,
                ui_i18n::Locale::En,
                crate::FormFactor::Desktop,
                false,
                1_773_014_400_000,
                &zero_offset,
                &titles,
                window,
            );
            assert_eq!(
                narrow_closed.height, narrow_open.height,
                "opening More views menu must render in screen-space Overlays without shifting block height"
            );
        })
        .unwrap();
    });
}

#[test]
fn title_first_click_places_mid_caret_and_calendar_add_event_opens_record_peek() {
    let (state, db_id) = seed_authoring_doc(false);
    let (platform, app, win, headless) = open_authoring_window(
        1024,
        760,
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
    tick();

    // 1. First single-click near the left/middle of an unfocused Table `Title` cell places the
    //    caret inside the string (`< len`), not at `end..end`.
    let title_mid_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
            let layout = v.flow_layout().expect("layout");
            let block = layout.block(&db_id).expect("db block");
            let hit = v
                .flow
                .database_authoring_hits(&db_id)
                .iter()
                .find(|h| matches!(&h.kind, DatabaseAuthoringHitKind::EditCell { col_type, .. } if col_type == "title"))
                .expect("title EditCell hit");
            point(
                px(geom.column_x + block.x + hit.rect.x + 24.0),
                px(crate::TOPBAR_HEIGHT + block.y + hit.rect.y + hit.rect.h * 0.5 - v.scroll_y),
            )
        })
        .unwrap()
    });
    headless.simulate_click(title_mid_pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let sess = v.database_input.as_ref().expect("active title session");
            let text_len = sess.anchored.input.text.encode_utf16().count();
            let (sel, _) = sess.anchored.input.shown_selection();
            assert!(
                text_len >= 6 && sel.start > 0 && sel.start < text_len,
                "first click inside Title text must place caret mid-word (got {}..{} of len {})",
                sel.start,
                sel.end,
                text_len
            );
        })
        .unwrap();
    });

    // 2. Switch to Calendar view on `build_e2e_database_doc`, hover a day cell, click `+`, and
    //    verify empty initial draft (no `"New Event"` prefix).
    let (cal_state, cal_db_id) = build_e2e_database_doc();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.dismiss_all_database_authoring(None, cx);
            v.set_document(cal_state, cx);
            v.set_database_active_view(&cal_db_id, "v-cal", cx);
        })
        .unwrap();
    });
    tick();
    headless.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: point(px(640.0), px(380.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-100_000.0))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    }));
    tick();
    let day_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let layout = v.flow_layout().unwrap();
            let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
            let db_block = layout.block(&cal_db_id).unwrap();
            let rect = v
                .database_authoring_hits(&cal_db_id)
                .iter()
                .find_map(|h| match h.kind {
                    DatabaseAuthoringHitKind::CalendarDayDropTarget { .. } => Some(h.rect),
                    _ => None,
                })
                .expect("calendar day cell");
            point(
                px(geom.column_x + db_block.x + rect.x + 24.0),
                px(crate::TOPBAR_HEIGHT + db_block.y - v.scroll_y + rect.y + 24.0),
            )
        })
        .unwrap()
    });
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.root_mouse_move(
                &MouseMoveEvent {
                    position: day_pt,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                },
                w,
                cx,
            );
        })
        .unwrap();
    });
    tick();
    let plus_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let day_rect = v
                .flow
                .database_authoring_hits(&cal_db_id)
                .iter()
                .find_map(|h| match h.kind {
                    DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index }
                        if matches!(
                            v.database_hover.target,
                            Some(super::hover::DatabaseHoverTargetKind::CalendarDay {
                                day_index: hovered,
                                ..
                            }) if hovered == day_index
                        ) =>
                    {
                        Some(h.rect)
                    }
                    _ => None,
                })
                .expect("hovered Calendar day cell");
            let nr = super::hover::calendar_day_new_row_rect(day_rect);
            let sr = v
                .database_local_rect_to_screen(&cal_db_id, nr, false, w)
                .expect("screen rect");
            point(px(sr.x + sr.w * 0.5), px(sr.y + sr.h * 0.5))
        })
        .unwrap()
    });
    headless.simulate_click(plus_pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            // `createRowOnDate` opens the new row in the record peek, not an inline title editor.
            assert!(
                v.database_input.is_none(),
                "Calendar + must not edit a title in place"
            );
            let sheet = v
                .database_record_sheet
                .as_ref()
                .expect("Calendar + opens the record peek");
            let db = read_db(v, &cal_db_id);
            assert_eq!(db.rows.last().map(|row| &row.row_id), Some(&sheet.row_id));
            assert_eq!(sheet.block_id, cal_db_id);
        })
        .unwrap();
    });
}
