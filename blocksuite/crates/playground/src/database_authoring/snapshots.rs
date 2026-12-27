use std::collections::BTreeMap;

use blocksuite_editor::{
    block_flow::{FlowRect, PAGE_SURFACE_ID},
    database::{database_snapshots_enabled, snapshot_id_component},
    edgeless::EDGELESS_VIEWPORT_ID,
    scroll::snap_device_pixel,
};
use ui::{AnyElement, Window, div, prelude::*, px};

use crate::{PlaygroundMode, PlaygroundView};

impl PlaygroundView {
    pub(crate) fn database_snapshot_elements(&self, window: &Window) -> Vec<AnyElement> {
        if !database_snapshots_enabled() {
            return Vec::new();
        }
        ui::harness::snapshot_children(|markers| {
            let Some(target) = self.active_overlay_target_with_bounds() else {
                return;
            };
            let Some((_, mut transform)) = self.database_flow_transform(window) else {
                return;
            };
            let (origin, size) = self.canvas_rect(window);
            let viewport = FlowRect::new(
                origin.x.into(),
                origin.y.into(),
                size.width.into(),
                size.height.into(),
            );
            let offset = self.view_window_offset();
            let parent = match self.mode {
                PlaygroundMode::Page => {
                    let scale = window.scale_factor();
                    transform.origin.1 += self.scroll_y - snap_device_pixel(self.scroll_y, scale);
                    PAGE_SURFACE_ID
                }
                PlaygroundMode::Edgeless => EDGELESS_VIEWPORT_ID,
            };
            for block in &target.layout.blocks {
                let Some(data) = self.flow.database_state.snapshot_layout(&block.block_id) else {
                    continue;
                };
                if intersect(transform.rect_to_screen(&block.rect()), viewport).is_none() {
                    continue;
                }
                let scroll = block.body.code_scroll;
                let scroll_x = if target.content_bounds.is_some() {
                    // The note canvas paints its body with the default BlockPaint.
                    0.0
                } else {
                    scroll.map_or(0.0, |scroll| {
                        snap_device_pixel(
                            self.overlays
                                .code_scroll_x_for(&block.block_id, scroll)
                                .clamp(0.0, scroll.max_x),
                            window.scale_factor(),
                        )
                    })
                };
                let place = |mut rect: FlowRect, scrolls_x: bool| {
                    if let Some(scroll) = scroll.filter(|_| scrolls_x) {
                        rect.x -= scroll_x;
                        rect = intersect(rect, scroll.area)?;
                    }
                    let mut local = rect.translated(block.x, block.y);
                    if let Some(clip) = target.content_bounds {
                        local = intersect(local, clip)?;
                    }
                    let screen = transform.rect_to_screen(&local);
                    intersect(screen, viewport).map(|rect| rect.translated(-offset.0, -offset.1))
                };
                let mut push = |rect: FlowRect, suffix: &str, text: &str| {
                    markers.push(
                        div()
                            .absolute()
                            .left(px(rect.x))
                            .top(px(rect.y))
                            .w(px(rect.w))
                            .h(px(rect.h))
                            .snapshot(
                                ui::snap_id!("{}.{}", block.snapshot_id(), suffix),
                                Some(ui::snap_id!("{parent}")),
                            )
                            .snapshot_text(text)
                            .into_any_element(),
                    );
                };
                let mut visible = BTreeMap::<&str, (FlowRect, &str)>::new();
                for region in data.regions() {
                    if let Some(rect) = place(region.rect, region.scrolls_x) {
                        visible
                            .entry(region.suffix.as_str())
                            .and_modify(|(prior, _)| *prior = union(*prior, rect))
                            .or_insert((rect, &region.text));
                    }
                }
                for (suffix, (rect, text)) in visible {
                    push(rect, suffix, text);
                }

                let (top, bottom) = if transform.rotate_deg.abs() <= 1e-4 {
                    (
                        transform.screen_to_local(viewport.x, viewport.y).1 - block.y,
                        transform.screen_to_local(viewport.x, viewport.bottom()).1 - block.y,
                    )
                } else {
                    (0.0, block.body.height)
                };
                let visible_rows =
                    FlowRect::new(0.0, top, block.body.width + scroll_x, bottom - top);
                data.visit_table_cells(visible_rows, |cell| {
                    let scrolls_x = self.table_rect_scrolls(&block.block_id, cell.rect);
                    let Some(rect) = place(cell.rect, scrolls_x) else {
                        return;
                    };
                    let column = snapshot_id_component(cell.column_id);
                    if let Some(row) = cell.row_id {
                        let row = snapshot_id_component(row);
                        let mut suffix = format!("cell.{row}.{column}");
                        if let Some(group) = cell.group {
                            use std::fmt::Write as _;
                            let _ = write!(suffix, ".group.{}", snapshot_id_component(group));
                        }
                        let (text, checked) = block.body.database_cell_accessibility(&cell);
                        let text = checked.map_or(text, |checked| checked.to_string());
                        push(rect, &suffix, &text);
                    } else {
                        push(rect, &format!("header.{column}"), cell.header);
                    }
                });
            }
        })
    }
}

fn intersect(a: FlowRect, b: FlowRect) -> Option<FlowRect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let w = a.right().min(b.right()) - x;
    let h = a.bottom().min(b.bottom()) - y;
    (w > 0.0 && h > 0.0).then(|| FlowRect::new(x, y, w, h))
}

fn union(a: FlowRect, b: FlowRect) -> FlowRect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    FlowRect::new(
        x,
        y,
        a.right().max(b.right()) - x,
        a.bottom().max(b.bottom()) - y,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_editor::{block_flow::FlowRect, database::with_database_snapshots};
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
    };
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, IntoElement, PlatformWindow, Render,
        SnapshotRect, Window, WindowBounds, WindowOptions, div, point, prelude::*, px, size,
    };
    use y_octo::{Any, SessionValue};

    use crate::{
        FormFactor, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions,
        database_authoring::{
            tests_hover_and_cursors_ops::build_regression_doc,
            tests_inline_and_popovers::{open_authoring_window, open_scaled_authoring_window},
        },
    };

    #[test]
    fn embedded_database_hover_follows_scroll_and_kanban_buttons_take_clicks() {
        use crate::database_authoring::{
            hover::{calendar_day_new_row_rect, kanban_card_ops_rects, table_row_ops_rects},
            tests::read_db,
            tests_dnd_motion::mouse_move,
        };

        struct OffsetHost(ui::Entity<crate::PlaygroundView>, f32, f32);
        impl Render for OffsetHost {
            fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .pl(px(self.1))
                    .pt(px(self.2))
                    .child(self.0.clone())
            }
        }

        fn rect(bounds: SnapshotRect) -> FlowRect {
            FlowRect::new(bounds.x, bounds.y, bounds.width, bounds.height)
        }

        for (dx, dy) in [(248.0, 92.0), (764.0, 92.0)] {
            with_database_snapshots(|| {
                let (mut doc, db) = build_regression_doc();
                let body = "Outside the database\n".repeat(32);
                let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
                page.set_database_cell_value(
                    &db,
                    "r1",
                    "c-status",
                    blocksuite_playground_doc::schema::DatabaseCellSpec::Null,
                    6,
                )
                .unwrap();
                page.add_block(
                    "after-database",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: body.clone(),
                    },
                    Some("p-note"),
                    None,
                    6,
                )
                .unwrap();

                let platform = HeadlessPlatform::new(1280, 800, 1.0);
                let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                    crate::register_bundled_fonts(cx).unwrap();
                });
                let win = app.update(|cx| {
                    let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)));
                    let options = WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    };
                    cx.open_window(options, |_, cx| {
                        let editor = cx.new(|cx| {
                            let mut view = crate::PlaygroundView::with_options(
                                PlaygroundOptions {
                                    hide_chrome: true,
                                    ..Default::default()
                                },
                                cx,
                            );
                            view.set_calendar_clock(Some(std::rc::Rc::new(|| {
                                (1_773_014_400_000, 0)
                            })));
                            view.set_document(doc, cx);
                            view
                        });
                        cx.new(|_| OffsetHost(editor, dx, dy))
                    })
                    .unwrap()
                });
                let editor = app.update(|cx| win.read(cx).unwrap().0.clone());
                let hw = platform.windows().into_iter().next().unwrap();
                let tick = || {
                    platform.run_until_parked();
                    hw.request_frame();
                    platform.run_until_parked();
                };
                let frame = || {
                    app.update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
                        .unwrap()
                };
                let db_bounds = |suffix: &str| {
                    rect(frame().elements[&format!("page.block.{db}.{suffix}")].bounds)
                };
                let hover = |r: FlowRect| {
                    mouse_move(&hw, r.x + r.w * 0.5, r.y + r.h * 0.5, false);
                    tick();
                };
                let check_rect = |id: &str, expected: FlowRect| {
                    let actual = rect(frame().elements[id].bounds);
                    for (a, e) in [
                        (actual.x, expected.x),
                        (actual.y, expected.y),
                        (actual.w, expected.w),
                        (actual.h, expected.h),
                    ] {
                        assert!(
                            (a - e).abs() <= 1.0,
                            "{id}: expected {expected:?}, got {actual:?}"
                        );
                    }
                };
                let click = |id: &str| {
                    let r = frame().elements[id].bounds;
                    hw.simulate_click(point(px(r.x + r.width * 0.5), px(r.center_y())));
                    tick();
                };
                let assert_body_text = || {
                    app.update(|cx| {
                        let view = editor.read(cx);
                        let block = view
                            .page_snapshot()
                            .unwrap()
                            .block("after-database")
                            .unwrap();
                        let BlockContent::Paragraph { text, .. } = &block.content else {
                            panic!("expected the paragraph after the database");
                        };
                        assert_eq!(text.plain, body);
                    });
                };
                tick();
                assert_eq!(
                    app.update(|cx| editor.read(cx).view_window_offset()),
                    (dx, dy)
                );

                for (view_id, target) in [
                    ("v-table", "cell.r1.title"),
                    ("v-cal-single", "calendar.day.2026-03-09"),
                    ("v-kanban", "kanban.group.Ungroups.card.r1"),
                ] {
                    app.update(|cx| {
                        editor.update(cx, |v, cx| {
                            v.set_database_active_view(&db, view_id, cx);
                        })
                    });
                    tick();
                    let mut unscrolled = None;
                    let scroll_cases = [(0.0, 0.0), (0.0, 48.0), (24.0, 48.0)];
                    let count = if view_id == "v-kanban" { 3 } else { 2 };
                    for &(scroll_x, scroll_y) in &scroll_cases[..count] {
                        app.update(|cx| {
                            editor.update(cx, |v, cx| {
                                v.scroll_database_x(&db, scroll_x, cx);
                                v.scroll_y = scroll_y;
                                cx.notify();
                            })
                        });
                        tick();
                        let target_rect = db_bounds(target);
                        let start: &FlowRect = unscrolled.get_or_insert(target_rect);
                        assert!((target_rect.y - (start.y - scroll_y)).abs() <= 1.0);
                        let pointer_rect = if view_id == "v-cal-single" {
                            calendar_day_new_row_rect(target_rect)
                        } else {
                            target_rect
                        };
                        hover(pointer_rect);
                        match view_id {
                            "v-table" => {
                                let (peek, menu) = table_row_ops_rects(target_rect);
                                check_rect("overlay.table_row_op_peek", peek);
                                check_rect("overlay.table_row_op_menu", menu);
                                for (id, anchor) in [
                                    ("overlay.table_row_checkbox.r1", target_rect),
                                    ("overlay.table_row_drag_handle", target_rect),
                                    ("overlay.table_select_all", db_bounds("header.title")),
                                ] {
                                    let r = frame().elements[id].bounds;
                                    assert!(
                                        r.right() <= anchor.x + 1.0 && r.right() >= anchor.x - 36.0
                                    );
                                    assert!(
                                        r.center_y() >= anchor.y && r.center_y() <= anchor.bottom()
                                    );
                                }
                            }
                            "v-cal-single" => {
                                check_rect("overlay.calendar_day_hover", target_rect);
                                check_rect(
                                    "overlay.calendar_day_new_row",
                                    calendar_day_new_row_rect(target_rect),
                                );
                                let event = db_bounds("calendar.day.2026-03-09.event.r1");
                                hover(event);
                                check_rect("overlay.calendar_event_hover", event);
                            }
                            _ => {
                                assert!(
                                    (target_rect.right() - (start.right() - scroll_x)).abs() <= 1.0
                                );
                                let (peek, menu) = kanban_card_ops_rects(target_rect);
                                check_rect("overlay.kanban_card_hover", target_rect);
                                check_rect("overlay.kanban_card_op_peek", peek);
                                check_rect("overlay.kanban_card_op_menu", menu);
                                let lane = db_bounds("kanban.group.Ungroups");
                                let (add, menu) =
                                    blocksuite_editor::database::group_header_ops_rects(
                                        FlowRect::new(
                                            lane.x,
                                            lane.y,
                                            lane.w,
                                            blocksuite_editor::database::KANBAN_LANE_HEADER_HEIGHT,
                                        ),
                                        false,
                                    );
                                check_rect("overlay.kanban_lane_op_add", add);
                                check_rect("overlay.kanban_lane_op_menu", menu);
                                let footer =
                                    rect(frame().elements["overlay.kanban_lane_footer_add"].bounds);
                                assert!((footer.x - target_rect.x).abs() <= 1.0);
                                assert!((footer.right() - target_rect.right()).abs() <= 1.0);
                                assert!((footer.y - (target_rect.bottom() + 12.0)).abs() <= 1.0);
                            }
                        }
                    }
                }

                click("overlay.kanban_lane_footer_add");
                let mut text_window = hw.clone();
                let mut handler = text_window
                    .take_input_handler()
                    .expect("focused card title");
                handler.replace_text_in_range(None, "q");
                text_window.set_input_handler(handler);
                tick();
                app.update(|cx| {
                    let data = read_db(editor.read(cx), &db);
                    assert_eq!(data.rows.len(), 3);
                    assert_eq!(data.rows.last().unwrap().title.plain, "q");
                });
                assert_body_text();
                hw.simulate_click(point(px(dx + 30.0), px(dy + 20.0)));
                tick();
                hover(db_bounds("kanban.group.Ungroups.card.r1"));
                click("overlay.kanban_lane_op_add");
                assert_eq!(app.update(|cx| read_db(editor.read(cx), &db).rows.len()), 4);
                hw.simulate_click(point(px(dx + 30.0), px(dy + 20.0)));
                tick();
                hover(db_bounds("kanban.group.Ungroups.card.r1"));
                click("overlay.kanban_lane_op_menu");
                assert!(frame().elements.contains_key("overlay.database_popover"));
                assert_body_text();
            });
        }
    }

    #[test]
    fn database_snapshots_show_visible_rows_for_each_view_only_on_request() {
        let cases: &[(&str, &[(&str, &str)])] = &[
            (
                "v-table",
                &[
                    ("header.title", "Task"),
                    ("header.c-status", "Status"),
                    ("cell.r1.title", "Alpha"),
                    ("cell.r1.c-status", "Todo"),
                    ("cell.r2.c-link", ""),
                    ("new_record", "New Record"),
                ],
            ),
            (
                "v-kanban",
                &[
                    ("kanban.group.opt-todo", "Todo"),
                    ("kanban.group.opt-todo.card.r1", "Alpha"),
                    ("kanban.group.opt-done.card.r2", "Beta"),
                ],
            ),
            (
                "v-cal-single",
                &[
                    ("calendar.day.2026-03-09", "9"),
                    ("calendar.day.2026-03-09.event.r1", "Alpha"),
                    ("calendar.next_month", "Next"),
                ],
            ),
        ];
        let mut baseline = Vec::new();
        for capture in [false, true] {
            let mut verify = || {
                let (doc, db) = build_regression_doc();
                let root = format!("page.block.{db}");
                let (platform, app, win, input) =
                    open_authoring_window(1280, 1000, PlaygroundOptions::default(), doc);
                for &(view, expected) in cases {
                    app.update(|cx| {
                        win.update(cx, |editor, _, cx| {
                            editor.set_calendar_clock(Some(std::rc::Rc::new(|| {
                                (1_773_014_400_000, 0)
                            })));
                            editor.set_database_active_view(&db, view, cx);
                        })
                        .unwrap();
                    });
                    input.request_frame();
                    platform.run_until_parked();
                    app.update(|cx| {
                        win.update(cx, |editor, window, _| {
                            let rows = &window.frame_snapshot().elements;
                            assert!(rows.contains_key(&root), "{view} has a block root");
                            let observed = (
                                window.rendered_scene().len(),
                                ui::audit_frame_snapshot(window.frame_snapshot()),
                            );
                            if capture {
                                let comparison = &baseline
                                    [cases.iter().position(|case| case.0 == view).unwrap()];
                                assert_eq!(comparison, &observed, "{view} scene and audit");
                                let mode = match view {
                                    "v-table" => "table",
                                    "v-kanban" => "kanban",
                                    _ => "calendar",
                                };
                                for height in [None, Some(5000.0)] {
                                    let mut fields = BTreeMap::new();
                                    editor.extend_dump_fields(
                                        |id| {
                                            let row = rows.get(id)?;
                                            let mut bounds = row.bounds;
                                            if id == root
                                                && let Some(height) = height
                                            {
                                                bounds.height = height;
                                            }
                                            Some((bounds, row.content_mask))
                                        },
                                        &mut fields,
                                    );
                                    assert_eq!(fields[&root]["view"], mode);
                                    assert_eq!(fields[&root]["type"], format!("database:{mode}"));
                                }
                                let common = [
                                    ("views.tab.v-table", "Table"),
                                    ("views.tab.v-kanban", "Kanban"),
                                    ("views.tab.v-cal-single", "Single Date Cal"),
                                ];
                                for &(id, text) in expected.iter().chain(&common) {
                                    let key = format!("{root}.{id}");
                                    let row =
                                        rows.get(&key).unwrap_or_else(|| panic!("missing {key}"));
                                    assert_eq!(
                                        window.frame_snapshot().record_count(&key),
                                        1,
                                        "{key}"
                                    );
                                    assert_eq!(row.text.as_deref(), Some(text), "{key}");
                                    assert!(
                                        row.bounds.width > 0.0 && row.bounds.height > 0.0,
                                        "{key}"
                                    );
                                }
                            } else {
                                baseline.push(observed);
                                assert!(
                                    !rows
                                        .keys()
                                        .any(|id| id.starts_with(&format!("{root}.cell."))
                                            || id.starts_with(&format!("{root}.views."))
                                            || id.starts_with(&format!("{root}.kanban."))
                                            || id.starts_with(&format!("{root}.calendar."))),
                                    "{view}",
                                );
                            }
                        })
                        .unwrap();
                    });
                }
            };
            if capture {
                with_database_snapshots(verify);
            } else {
                verify();
            }
        }
    }

    #[test]
    fn frozen_table_rules_and_new_record_span_both_regions_at_each_scroll_offset() {
        with_database_snapshots(|| {
            let (doc, db) = build_regression_doc();
            let (platform, app, win, input) =
                open_authoring_window(620, 900, PlaygroundOptions::default(), doc);
            let root = format!("page.block.{db}");
            let id = format!("{root}.new_record");
            let (max, left, right) = app.update(|cx| {
                win.update(cx, |editor, window, _| {
                    let (layout, transform) = editor.database_flow_transform(window).unwrap();
                    let block = layout.block(&db).unwrap();
                    let scroll = block.body.code_scroll.unwrap();
                    assert!(scroll.area.x > 8.0, "first column must be frozen");
                    (
                        scroll.max_x,
                        transform.origin.0 + block.x,
                        transform.origin.0 + block.x + scroll.area.right(),
                    )
                })
                .unwrap()
            });
            for scroll in [0.0, max / 2.0, max] {
                app.update(|cx| {
                    win.update(cx, |editor, _, cx| {
                        editor.scroll_database_x(&db, scroll, cx)
                    })
                    .unwrap();
                });
                input.request_frame();
                platform.run_until_parked();
                app.update(|cx| {
                    win.update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let bounds = frame.elements[&id].bounds;
                        assert_eq!(frame.record_count(&id), 1);
                        assert!((bounds.x - left).abs() < 1.0, "{scroll}: {bounds:?}");
                        assert!((bounds.right() - right).abs() < 1.0, "{scroll}: {bounds:?}");
                        let header = frame.elements[&format!("{root}.header.title")].bounds;
                        let row = frame.elements[&format!("{root}.cell.r1.title")].bounds;
                        let image = window.render_to_image().expect("wide table pixels");
                        for line in [
                            header.y,
                            header.bottom() - 1.0,
                            row.bottom() - 1.0,
                            bounds.bottom() - 1.0,
                        ] {
                            let y = line.round() as u32;
                            let left_ink = image.get_pixel((left + 2.0).round() as u32, y);
                            let inner_ink = image.get_pixel((left + 16.0).round() as u32, y);
                            assert_eq!(left_ink, inner_ink, "rule at {y}, scroll {scroll}");
                            assert!(left_ink[0] < 245, "missing rule at {y}, scroll {scroll}");
                        }
                    })
                    .unwrap();
                });
            }
        });
    }

    #[test]
    fn calendar_regions_clip_the_grid_and_separate_the_phone_agenda() {
        with_database_snapshots(|| {
            for (form, width, scale) in [
                (FormFactor::Desktop, 320, 1.5),
                (FormFactor::Phone, 390, 2.0),
            ] {
                let (doc, db) = build_regression_doc();
                let (platform, app, win, input) = open_scaled_authoring_window(
                    width,
                    1000,
                    scale,
                    PlaygroundOptions {
                        form_factor: form,
                        ..Default::default()
                    },
                    doc,
                );
                app.update(|cx| {
                    win.update(cx, |editor, _, cx| {
                        editor
                            .set_calendar_clock(Some(std::rc::Rc::new(|| (1_773_014_400_000, 0))));
                        editor.set_database_active_view(&db, "v-cal-single", cx);
                    })
                    .unwrap();
                });
                input.request_frame();
                platform.run_until_parked();
                app.update(|cx| {
                    win.update(cx, |editor, window, _| {
                        let frame = window.frame_snapshot();
                        if form == FormFactor::Phone {
                            let id = format!("page.block.{db}.calendar.agenda.2026-03-09.event.r1");
                            assert_eq!(frame.elements[&id].text.as_deref(), Some("Alpha"));
                            assert_eq!(frame.record_count(&id), 1);
                            return;
                        }
                        let (layout, transform) = editor.database_flow_transform(window).unwrap();
                        let block = layout.block(&db).unwrap();
                        let area = block.body.code_scroll.unwrap().area;
                        let right = (transform.origin.0 + block.x + area.right()) * scale;
                        let prefix = format!("page.block.{db}.calendar.day.");
                        let mut last = 0.0_f32;
                        for row in frame
                            .elements
                            .values()
                            .filter(|row| row.id.starts_with(&prefix))
                        {
                            last = last.max(row.bounds.right() * scale);
                        }
                        assert!((last - right).abs() < 1.0, "{last} != {right} physical px");
                        assert!(
                            frame
                                .elements
                                .contains_key(&format!("page.block.{db}.views"))
                        );
                    })
                    .unwrap();
                });
            }
        });
    }

    #[test]
    fn active_note_clips_a_tall_database_and_ignores_page_horizontal_scroll() {
        with_database_snapshots(|| {
            let (mut doc, db) = build_regression_doc();
            let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.set_block_prop(
                "p-note",
                "prop:xywh",
                SessionValue::Any(Any::String("[40,50,310,240]".into())),
                10,
            )
            .unwrap();
            for index in 0..12 {
                page.add_block(
                    &format!("extra-{index}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Extra {index}"),
                    },
                    Some(&db),
                    None,
                    11 + index,
                )
                .unwrap();
            }
            let (platform, app, win, input) =
                open_authoring_window(640, 1000, PlaygroundOptions::default(), doc);
            let first = format!("page.block.{db}.cell.r1.title");
            let last = format!("page.block.{db}.cell.extra-11.title");
            app.update(|cx| {
                win.update(cx, |editor, window, cx| {
                    assert!(window.frame_snapshot().elements.contains_key(&last));
                    editor.scroll_database_x(&db, 160.0, cx);
                    editor.set_mode(PlaygroundMode::Edgeless, window, cx);
                    editor.set_edgeless_camera(0.0, 0.0, 1.25, cx);
                })
                .unwrap();
            });
            input.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                win.update(cx, |editor, window, cx| {
                    assert!(editor.edgeless_begin_inline_edit("p-note", window, cx));
                    editor.scroll_database_x(&db, 160.0, cx);
                })
                .unwrap();
            });
            input.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                win.update(cx, |editor, window, _| {
                    let frame = window.frame_snapshot();
                    assert!(!frame.elements.contains_key(&last));
                    let target = editor.active_overlay_target_with_bounds().unwrap();
                    let block = target.layout.block(&db).unwrap();
                    let transform = target.transform.unwrap();
                    let bounds = frame.elements[&first].bounds;
                    let x = transform.origin.0 + (block.x + 8.0) * transform.scale;
                    assert!((bounds.x - x).abs() < 1.0, "{bounds:?} vs {x}");
                    assert!(
                        (bounds.width - 200.0 * transform.scale).abs() < 1.0,
                        "{bounds:?}"
                    );
                    let clip = transform.rect_to_screen(&target.content_bounds.unwrap());
                    assert!(bounds.bottom() <= clip.bottom() + 1.0);
                })
                .unwrap();
            });
        });
    }
}
