//! End-to-end deterministic tests for subpixel scrolling, split-axis diagonal trackpad routing,
//! `CodeLangPicker` micro-scroll and prefix/alias search, and Database `Select` 400 px scrolling.

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    };
    use serde_json::json;

    use crate::{
        HOME_PAGE_ID, PlaygroundOptions,
        database::{ActiveCellEditor, SELECT_POPOVER_MAX_HEIGHT},
        overlays::OverlayEvent,
        room_client::DocState,
    };

    use super::super::tests::{element, open_with_options};

    fn scroll_pixels(x: f32, y: f32, dx: f32, dy: f32) -> ui::PlatformInput {
        ui::PlatformInput::Scroll(ui::ScrollEvent {
            position: ui::point(ui::px(x), ui::px(y)),
            delta: ui::ScrollDelta::Pixels(ui::point(ui::px(dx), ui::px(dy))),
            modifiers: ui::Modifiers::default(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        })
    }

    fn doc_with_long_page_and_wide_code() -> DocState {
        let mut state = DocState::new("scroll-test", 1).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Scroll Test", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Scroll Test".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "b-code",
            BlockSpec::Code {
                text: format!("let long_line = \"{}\";", "x".repeat(260)),
                language: Some("rust".into()),
                caption: String::new(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        for i in 0..40 {
            page.add_block(
                &format!("p-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Paragraph {i} keeps the page tall enough to scroll smoothly."),
                },
                Some("note"),
                None,
                10 + i as u64,
            )
            .unwrap();
        }
        state
    }

    #[test]
    fn subpixel_quarter_px_scroll_accumulates_and_diagonal_over_code_chains_dy() {
        let s = open_with_options(1280, 600, PlaygroundOptions::default());
        let state = doc_with_long_page_and_wide_code();
        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| v.set_document(state, cx))
                .unwrap();
        });
        let frame = s.settle();
        let code_bounds = element(&frame, "page.block.b-code").bounds;

        // 1. 20 x 0.25 px vertical page micro-scrolls must accumulate to exact 5.0 px.
        let page_x = 640.0;
        let page_y = code_bounds.bottom() + 40.0;
        for _ in 0..20 {
            s.headless
                .dispatch_input(scroll_pixels(page_x, page_y, 0.0, -0.25));
        }
        let _ = s.frame();
        let page_y_after = s.view(|v, _| v.scroll_offset());
        assert!(
            (page_y_after - 5.0).abs() < 1e-4,
            "20 x 0.25px page micro-scrolls must sum to 5.0px, got {page_y_after}"
        );

        // 2. 20 x 0.25 px horizontal micro-scrolls over unwrapped code block accumulate to 5.0 px.
        let code_cx = code_bounds.x + code_bounds.width * 0.5;
        let code_cy = code_bounds.y + code_bounds.height * 0.5;
        // Advance clock > 160ms so axis latch resets between gestures.
        s.platform
            .advance_clock(std::time::Duration::from_millis(200));
        for _ in 0..20 {
            s.headless
                .dispatch_input(scroll_pixels(code_cx, code_cy, -0.25, 0.0));
        }
        let _ = s.frame();
        let code_x_after = s.view(|v, _| v.overlays().code_scroll_x("b-code"));
        assert!(
            (code_x_after - 5.0).abs() < 1e-4,
            "20 x 0.25px code micro-scrolls must sum to 5.0px, got {code_x_after}"
        );

        // 3. Diagonal gesture over code block scrolls BOTH code_x and page_y without eating dy.
        s.platform
            .advance_clock(std::time::Duration::from_millis(200));
        let page_before_diag = s.view(|v, _| v.scroll_offset());
        let code_before_diag = s.view(|v, _| v.overlays().code_scroll_x("b-code"));
        s.headless
            .dispatch_input(scroll_pixels(code_cx, code_cy, -12.0, -8.0));
        let _ = s.frame();
        let page_after_diag = s.view(|v, _| v.scroll_offset());
        let code_after_diag = s.view(|v, _| v.overlays().code_scroll_x("b-code"));
        assert!(
            (code_after_diag - (code_before_diag + 12.0)).abs() < 1e-3,
            "diagonal gesture must scroll code_x by 12.0 (before={code_before_diag}, after={code_after_diag})"
        );
        assert!(
            (page_after_diag - (page_before_diag + 8.0)).abs() < 1e-3,
            "diagonal gesture over code block must NOT swallow dy (before={page_before_diag}, after={page_after_diag})"
        );
    }

    #[test]
    fn code_lang_picker_micro_scroll_and_prefix_alias_search_end_to_end() {
        let s = open_with_options(1280, 800, PlaygroundOptions::default());
        let state = doc_with_long_page_and_wide_code();
        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| v.set_document(state, cx))
                .unwrap();
        });
        let _ = s.settle();
        s.overlay(OverlayEvent::OpenCodeLangPicker("b-code".into()));
        let frame = s.settle();
        let picker_bounds = element(&frame, "overlay.code_lang_picker").bounds;
        assert!(
            (picker_bounds.width - 230.0).abs() <= 1.0,
            "CodeLangPicker width must be 230px, got {}",
            picker_bounds.width
        );
        assert!(
            picker_bounds.height <= 440.5,
            "CodeLangPicker height must cap at 440px, got {}",
            picker_bounds.height
        );

        // 20 x 0.25 px trackpad micro-scrolls move by 5.0 px (never jumping 20 rows).
        let px_mid = picker_bounds.x + picker_bounds.width * 0.5;
        let py_mid = picker_bounds.y + picker_bounds.height * 0.6;
        for _ in 0..20 {
            s.headless
                .dispatch_input(scroll_pixels(px_mid, py_mid, 0.0, -0.25));
        }
        let _ = s.frame();
        let offset = s
            .view(|v, _| v.overlays().code_lang_picker().map(|p| p.scroll_offset))
            .unwrap_or(-1.0);
        assert!(
            (offset - 5.0).abs() < 1e-3,
            "CodeLangPicker 20 x 0.25px micro-scroll must equal 5.0px, got {offset}"
        );

        // Prefix + alias search: "ts" surfaces TypeScript as the first selectable item.
        s.type_text("ts");
        let ts_frame = s.settle();
        assert!(
            ts_frame
                .elements
                .contains_key("overlay.code_lang_picker.item.typescript"),
            "typing 'ts' must match TypeScript by alias"
        );
    }

    #[test]
    fn database_select_popover_caps_at_400px_and_scrolls_contained() {
        let s = open_with_options(1280, 800, PlaygroundOptions::default());
        let mut state = DocState::new("db-select-scroll", 2).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "DB Select Scroll", 1)
            .unwrap();
        let options: Vec<serde_json::Value> = (1..=26)
            .map(|i| {
                json!({
                    "id": format!("opt-{i:02}"),
                    "value": format!("Option {i:02}"),
                    "color": "var(--affine-tag-blue)",
                })
            })
            .collect();
        {
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "DB Select Scroll".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "db-1",
                BlockSpec::Database(DatabaseSpec {
                    title: "Select Cap Test".into(),
                    columns: vec![
                        DatabaseColumnSpec {
                            id: "title".into(),
                            name: "Name".into(),
                            column_type: "title".into(),
                            data: json!({}),
                        },
                        DatabaseColumnSpec {
                            id: "col-sel".into(),
                            name: "Tag".into(),
                            column_type: "select".into(),
                            data: json!({ "options": options }),
                        },
                    ],
                    views: vec![DatabaseViewSpec {
                        id: "v1".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({}),
                    }],
                    cells: BTreeMap::from([(
                        "row-1".into(),
                        BTreeMap::from([(
                            "col-sel".into(),
                            DatabaseCellSpec::Text("opt-01".into()),
                        )]),
                    )]),
                }),
                Some("note"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "row-1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Item 1".into(),
                },
                Some("db-1"),
                None,
                4,
            )
            .unwrap();
        }
        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| {
                    v.set_document(state, cx);
                    v.update_database_authoring(
                        "db-1",
                        |auth| {
                            auth.active_cell = Some(ActiveCellEditor {
                                row_id: "row-1".into(),
                                column_id: "col-sel".into(),
                                col_type: "select".into(),
                                draft: String::new(),
                                error: None,
                                select_filter: String::new(),
                                calendar_day_index: None,
                            });
                        },
                        cx,
                    );
                })
                .unwrap();
        });
        let _ = s.settle();

        let pop_bounds = s
            .app
            .update(|cx| {
                s.window
                    .update(cx, |v, w, _| {
                        let layout = v.flow_layout()?;
                        v.database_popover_overlay(&layout, w)
                            .map(|(_, o)| o.bounds)
                    })
                    .unwrap()
            })
            .expect("select popover must be open");
        assert!(
            pop_bounds.h <= SELECT_POPOVER_MAX_HEIGHT + 0.5,
            "26-option select popover must cap at 400px, got {}",
            pop_bounds.h
        );

        let page_before = s.view(|v, _| v.scroll_offset());
        for _ in 0..20 {
            s.headless.dispatch_input(scroll_pixels(
                pop_bounds.x + pop_bounds.w * 0.5,
                pop_bounds.y + pop_bounds.h * 0.5,
                0.0,
                -0.25,
            ));
        }
        let _ = s.frame();
        let select_scroll = s.view(|v, _| {
            v.flow
                .database_state
                .state_for("db-1")
                .authoring
                .select_scroll_y
        });
        assert!(
            (select_scroll - 5.0).abs() < 1e-3,
            "20 x 0.25px select popover micro-scroll must accumulate to 5.0px, got {select_scroll}"
        );
        assert_eq!(
            s.view(|v, _| v.scroll_offset()),
            page_before,
            "scrolling inside Select popover must stay contained and not scroll the page"
        );

        // Typing a filter via real keystrokes resets select_scroll_y to 0 and keeps the Create row unclipped at the bottom.
        s.type_text("Option");
        let _ = s.settle();
        let select_scroll_after_type = s.view(|v, _| {
            v.flow
                .database_state
                .state_for("db-1")
                .authoring
                .select_scroll_y
        });
        assert_eq!(
            select_scroll_after_type, 0.0,
            "typing a Select filter via real input must reset select_scroll_y to 0.0"
        );
        let (pop_after, create_hit) = s
            .app
            .update(|cx| {
                s.window
                    .update(cx, |v, w, _| {
                        let layout = v.flow_layout()?;
                        let (_, ov) = v.database_popover_overlay(&layout, w)?;
                        let create = ov.hits.iter().find_map(|h| {
                            matches!(
                                h.kind,
                                crate::database::DatabaseAuthoringHitKind::SelectCreateOption { .. }
                            )
                            .then_some(h.rect)
                        });
                        Some((ov.bounds, create))
                    })
                    .unwrap()
            })
            .expect("select popover with filter must stay open");
        let create_rect = create_hit.expect("Create row must be visible and clickable");
        assert!(
            create_rect.y >= pop_after.y && create_rect.bottom() <= pop_after.bottom() + 0.5,
            "Create row {:?} must stay unclipped inside popover {:?}",
            create_rect,
            pop_after
        );
    }

    #[test]
    fn wide_table_hscrollbar_full_height_hover_click_and_thumb_drag() {
        let s = open_with_options(1280, 800, PlaygroundOptions::default());
        let mut state = DocState::new("wide-table-hscroll", 3).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Wide Table", 1)
            .unwrap();
        {
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Wide Table".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            let row = |r: usize| -> Vec<String> {
                (0..16)
                    .map(|c| format!("Row {r} col {c} content"))
                    .collect()
            };
            page.add_block(
                "t1",
                BlockSpec::Table {
                    rows: vec![row(0), row(1), row(2)],
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
        }
        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| v.set_document(state, cx))
                .unwrap();
        });
        let f = s.settle();
        let tb = element(&f, "page.block.t1").bounds;
        let (tx, ty) = (tb.x + tb.width * 0.5, tb.y + tb.height * 0.5);
        s.pointer(tx, ty, false);
        let f = s.settle();
        let bar = element(&f, "page.block.t1.hscrollbar").bounds;
        assert!(
            bar.height >= 23.5,
            "hscrollbar must be 24px tall, got {}",
            bar.height
        );

        // Moving pointer across full 24px height keeps the scrollbar mounted.
        for dy in [3.0_f32, 8.0, 12.0, 20.0] {
            s.pointer(bar.x + bar.width * 0.5, bar.y + dy, false);
            let next = s.frame();
            assert!(
                next.elements.contains_key("page.block.t1.hscrollbar"),
                "scrollbar vanished at dy={dy}"
            );
        }

        // Clicking at 90% and 10% across both y+3 and y+12 moves scroll_x.
        for (fx, dy, expect_gt) in [
            (0.9_f32, 3.0_f32, true),
            (0.1, 3.0, false),
            (0.9, 12.0, true),
            (0.1, 12.0, false),
        ] {
            let cx_pt = bar.x + bar.width * fx;
            let cy_pt = bar.y + dy;
            s.pointer(cx_pt, cy_pt, false);
            let _ = s.frame();
            s.headless
                .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                    button: ui::MouseButton::Left,
                    position: ui::point(ui::px(cx_pt), ui::px(cy_pt)),
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            s.platform.run_until_parked();
            let _ = s.frame();
            s.headless
                .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                    button: ui::MouseButton::Left,
                    position: ui::point(ui::px(cx_pt), ui::px(cy_pt)),
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                }));
            s.platform.run_until_parked();
            let _ = s.frame();
            let sx = s.view(|v, _| v.overlays().code_scroll_x("t1"));
            if expect_gt {
                assert!(
                    sx > 100.0,
                    "click at ({fx},{dy}) must scroll right, got {sx}"
                );
            } else {
                assert!(
                    sx < 100.0,
                    "click at ({fx},{dy}) must scroll left, got {sx}"
                );
            }
        }

        // Press at 20% and drag 240px right in 6 steps updates scroll_x continuously.
        let (bx, by) = (bar.x + bar.width * 0.2, bar.y + 12.0);
        s.pointer(bx, by, false);
        let _ = s.frame();
        s.headless
            .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(bx), ui::px(by)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        s.platform.run_until_parked();
        let _ = s.frame();
        let after_press = s.view(|v, _| v.overlays().code_scroll_x("t1"));
        for step in 1..=6 {
            s.headless
                .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: ui::point(ui::px(bx + 40.0 * step as f32), ui::px(by)),
                    pressed_button: Some(ui::MouseButton::Left),
                    modifiers: ui::Modifiers::default(),
                }));
            s.platform.run_until_parked();
            let _ = s.frame();
        }
        let after_drag = s.view(|v, _| v.overlays().code_scroll_x("t1"));
        s.headless
            .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(bx + 240.0), ui::px(by)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
            }));
        s.platform.run_until_parked();
        let _ = s.frame();
        assert!(
            after_drag > after_press + 400.0,
            "dragging 240px right must advance scroll_x significantly (press={after_press}, drag={after_drag})"
        );
        assert!(
            (s.view(|v, _| v.overlays().code_scroll_x("t1")) - after_drag).abs() < 1e-3,
            "scroll_x must persist after mouse release"
        );
    }

    #[test]
    fn input_popovers_block_page_wheel_and_touch_scroll_without_penetration() {
        let s = open_with_options(1280, 800, PlaygroundOptions::default());
        let state = doc_with_long_page_and_wide_code();
        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| v.set_document(state, cx))
                .unwrap();
        });
        let _ = s.settle();

        // Open CodeLangPicker and send wheel events over the page -> page scroll_y stays 0.
        s.overlay(OverlayEvent::OpenCodeLangPicker("b-code".into()));
        let frame = s.settle();
        let picker_rect = element(&frame, "overlay.code_lang_picker").bounds;
        for _ in 0..6 {
            s.headless
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: ui::point(ui::px(1200.0), ui::px(700.0)),
                    delta: ui::ScrollDelta::Lines(ui::point(0.0, -5.0)),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            s.platform.run_until_parked();
        }
        let _ = s.frame();
        assert_eq!(
            s.view(|v, _| v.scroll_offset()),
            0.0,
            "page must not scroll while CodeLangPicker is open"
        );

        // Touch scroll inside CodeLangPicker scrolls only the picker list (0px page scroll).
        let px_mid = picker_rect.x + picker_rect.width * 0.5;
        let py_mid = picker_rect.y + picker_rect.height * 0.6;
        for phase in [
            ui::TouchPhase::Started,
            ui::TouchPhase::Moved,
            ui::TouchPhase::Moved,
            ui::TouchPhase::Ended,
        ] {
            let dy = if matches!(phase, ui::TouchPhase::Ended) {
                0.0
            } else {
                -40.0
            };
            s.headless
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: ui::point(ui::px(px_mid), ui::px(py_mid)),
                    delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(dy))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: phase,
                    source: ui::ScrollSource::Touch,
                }));
            s.platform.run_until_parked();
        }
        let _ = s.frame();
        assert_eq!(
            s.view(|v, _| v.scroll_offset()),
            0.0,
            "touch drag inside CodeLangPicker must have 0px page penetration"
        );
        assert!(
            s.view(|v, _| v
                .overlays()
                .code_lang_picker()
                .map_or(0.0, |p| p.scroll_offset))
                > 40.0,
            "touch drag inside CodeLangPicker must scroll its list"
        );

        // Unmatched query renders centered "No matching language" empty state.
        s.type_text("zzzz_no_lang");
        let empty_frame = s.settle();
        let empty_el = element(&empty_frame, "overlay.code_lang_picker.empty");
        assert_eq!(empty_el.text.as_deref(), Some("No matching language"));
        s.key("escape");
        let _ = s.settle();

        // Bookmark prompt open -> wheel events over the page keep scroll_y == 0.
        s.overlay(OverlayEvent::OpenBookmarkPrompt {
            block_id: "p-0".into(),
        });
        let _ = s.settle();
        for _ in 0..6 {
            s.headless
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: ui::point(ui::px(1200.0), ui::px(700.0)),
                    delta: ui::ScrollDelta::Lines(ui::point(0.0, -5.0)),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            s.platform.run_until_parked();
        }
        let _ = s.frame();
        assert_eq!(
            s.view(|v, _| v.scroll_offset()),
            0.0,
            "page must not scroll while bookmark prompt is open"
        );
    }

    #[test]
    fn unwrapped_code_block_hscrollbar_hover_click_drag_and_wrap_hides_it() {
        let s = open_with_options(1280, 800, PlaygroundOptions::default());
        let mut state = DocState::new("wide-code-hscroll", 4).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Wide Code", 1)
            .unwrap();
        {
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Wide Code".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            let long_line = format!("let wide = \"{}\";", "abcdefghij".repeat(24));
            page.add_block(
                "c1",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: long_line,
                    caption: String::new(),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
        }
        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| v.set_document(state, cx))
                .unwrap();
        });
        let f = s.settle();
        let cb = element(&f, "page.block.c1").bounds;
        s.pointer(cb.x + cb.width * 0.5, cb.y + cb.height * 0.5, false);
        let f = s.settle();
        let bar = element(&f, "page.block.c1.hscrollbar").bounds;
        assert!(
            bar.height >= 23.5,
            "code hscrollbar must be 24px tall, got {}",
            bar.height
        );

        for dy in [3.0_f32, 12.0, 20.0] {
            s.pointer(bar.x + bar.width * 0.5, bar.y + dy, false);
            let next = s.frame();
            assert!(
                next.elements.contains_key("page.block.c1.hscrollbar"),
                "code hscrollbar vanished at dy={dy}"
            );
        }

        for (fx, expect_gt) in [(0.9_f32, true), (0.1, false)] {
            let cx_pt = bar.x + bar.width * fx;
            let cy_pt = bar.y + 8.0;
            s.pointer(cx_pt, cy_pt, false);
            let _ = s.frame();
            s.headless
                .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                    button: ui::MouseButton::Left,
                    position: ui::point(ui::px(cx_pt), ui::px(cy_pt)),
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            s.platform.run_until_parked();
            let _ = s.frame();
            s.headless
                .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                    button: ui::MouseButton::Left,
                    position: ui::point(ui::px(cx_pt), ui::px(cy_pt)),
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                }));
            s.platform.run_until_parked();
            let _ = s.frame();
            let sx = s.view(|v, _| v.overlays().code_scroll_x("c1"));
            if expect_gt {
                assert!(sx > 50.0, "click at 90% must scroll code right, got {sx}");
            } else {
                assert!(sx < 150.0, "click at 10% must scroll code back, got {sx}");
            }
        }

        // Thumb drag advances scroll_x continuously and persists on release.
        let bx = bar.x + 12.0;
        let by = bar.y + 8.0;
        s.pointer(bx, by, false);
        let _ = s.frame();
        s.headless
            .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(bx), ui::px(by)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        s.platform.run_until_parked();
        let _ = s.frame();
        let after_press = s.view(|v, _| v.overlays().code_scroll_x("c1"));
        for step in 1..=5 {
            s.headless
                .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: ui::point(ui::px(bx + 40.0 * step as f32), ui::px(by)),
                    pressed_button: Some(ui::MouseButton::Left),
                    modifiers: ui::Modifiers::default(),
                }));
            s.platform.run_until_parked();
            let _ = s.frame();
        }
        let after_drag = s.view(|v, _| v.overlays().code_scroll_x("c1"));
        s.headless
            .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(bx + 200.0), ui::px(by)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
            }));
        s.platform.run_until_parked();
        let _ = s.frame();
        assert!(
            after_drag > after_press + 100.0,
            "dragging code hscrollbar thumb must advance scroll_x (press={after_press}, drag={after_drag})"
        );

        // Enabling code wrap removes the horizontal scrollbar.
        s.overlay(OverlayEvent::ToggleCodeWrap("c1".into()));
        let wrapped = s.settle();
        assert!(
            !wrapped.elements.contains_key("page.block.c1.hscrollbar"),
            "wrapped code block must hide horizontal scrollbar"
        );
    }
}
