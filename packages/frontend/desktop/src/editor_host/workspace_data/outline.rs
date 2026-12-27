use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{Modifiers, PlatformInput, ScrollDelta, ScrollEvent, point, px};
use ui_tokens::ThemeMode;

use crate::{DesktopAppState, DocInspectorTab};

use super::open_test_shell;

#[test]
fn outline_scrolls_and_reveals_a_heading_in_the_active_pane() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let entry = state.store.docs.get_mut("doc-arch").unwrap();
    let note_id = entry.note_id.clone();
    entry
        .try_session_mut()
        .unwrap()
        .structural_edit(100, |page| {
            for i in 0..35 {
                page.add_block(
                    &format!("heading-{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H2,
                        text: format!("Section {i}"),
                    },
                    Some(&note_id),
                    None,
                    100 + i,
                )?;
            }
            Ok(())
        })
        .unwrap();
    {
        let snap = entry
            .try_session()
            .unwrap()
            .read_page_snapshot_arc()
            .unwrap();
        entry.set_snapshot(snap);
    }
    entry.revision = entry.try_session_mut().unwrap().revision();
    state.inspector_tab = Some(DocInspectorTab::Outline);

    let (platform, app, wh, hw) = open_test_shell(state, 1280, 580);
    let pump = || {
        hw.request_frame();
        platform.run_until_parked();
    };
    pump();
    let heading_bounds = || {
        app.update(|cx| {
            wh.update(cx, |_, window, _| {
                window.frame_snapshot().elements["desktop.inspector.heading.heading-17"].bounds
            })
            .unwrap()
        })
    };
    let before = heading_bounds();
    let position = point(px(1180.0), px(400.0));
    hw.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
        position,
        ..Default::default()
    }));
    hw.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.0), px(-420.0))),
        modifiers: Modifiers::default(),
        touch_phase: ui::TouchPhase::Moved,
        source: ui::ScrollSource::Pointer,
    }));
    pump();
    let after = heading_bounds();
    assert!(
        after.y < before.y && after.y < 580.0,
        "heading bounds before scroll: {before:?}, after scroll: {after:?}"
    );
    hw.simulate_click(point(
        px(after.x + after.width / 2.0),
        px(after.y + after.height / 2.0),
    ));
    pump();
    app.update(|cx| {
        wh.update(cx, |shell, window, cx| {
            let pane = shell.state().split.active();
            let view = shell.editor_host().pane_entity(pane.id).unwrap();
            assert!(view.read(cx).scroll_offset() > 0.0);
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("page.block.heading-17")
            );
        })
        .unwrap();
    });
}

#[test]
fn inline_document_reference_click_navigates_or_opens_peek() {
    use blocksuite_editor::{
        block_flow::{FlowTextLayout, page_geometry_with_full_width},
        rich_text::DecorationKind,
    };
    use ui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent};

    for shift in [false, true] {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();

        let at = app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    let editor = shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    let editor = editor.read(cx);
                    let layout = editor.flow_layout().unwrap();
                    let quote = layout.block("q-1").unwrap();
                    let text = quote.body.text.as_ref().unwrap();
                    let FlowTextLayout::Rich(rich) = &text.layout else {
                        panic!("expected reference chip in quote");
                    };
                    let chip = rich
                        .inline_decorations()
                        .iter()
                        .find(|decoration| {
                            matches!(&decoration.kind, DecorationKind::ReferenceChip(reference)
                        if reference.page_id == "doc-sync")
                        })
                        .unwrap();
                    let (origin, size) = editor.canvas_rect(window);
                    let column = page_geometry_with_full_width(size.width.into(), false).column_x;
                    point(
                        origin.x + px(column + quote.x + text.x) + chip.bounds.center().x,
                        origin.y
                            + px(quote.y + text.y - editor.scroll_offset())
                            + chip.bounds.center().y,
                    )
                })
                .unwrap()
        });

        let modifiers = Modifiers {
            shift,
            ..Modifiers::default()
        };
        window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: at,
            modifiers,
            ..Default::default()
        }));
        window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }));
        window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers,
            click_count: 1,
        }));
        window.request_frame();
        platform.run_until_parked();

        app.update(|app| {
            handle
                .update(app, |shell, _, _| {
                    let state = shell.state();
                    let route = state.split.active().active_route().doc_id();
                    if shift {
                        assert_eq!(state.peek_view.doc_id.as_deref(), Some("doc-sync"));
                        assert_eq!(route, Some("doc-arch"));
                    } else {
                        assert!(!state.peek_view.is_open());
                        assert_eq!(route, Some("doc-sync"));
                    }
                })
                .unwrap();
        });
    }
}

#[test]
fn page_outline_rail_scrolls_to_the_last_heading_over_an_inline_reference() {
    use blocksuite_editor::{
        block_flow::{FlowTextLayout, page_geometry_with_full_width},
        rich_text::DecorationKind,
    };
    use ui::Bounds;
    use y_octo::{Any, SessionValue, TextAttributes, TextDeltaOp, TextInsert};

    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let entry = state.store.docs.get_mut("doc-arch").unwrap();
    let note_id = entry.note_id.clone();
    entry
        .try_session_mut()
        .unwrap()
        .structural_edit(100, |page| {
            for i in 1..=18 {
                page.add_block(
                    &format!("outline-heading-{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H2,
                        text: format!("Section {i}"),
                    },
                    Some(&note_id),
                    None,
                    100 + i,
                )?;
            }
            page.add_block(
                "outline-reference",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some(&note_id),
                Some(12),
                119,
            )?;
            page.set_block_prop(
                "outline-reference",
                "prop:textAlign",
                SessionValue::Any(Any::String("right".into())),
                119,
            )?;
            page.apply_text_delta(
                "outline-reference",
                "prop:text",
                &[TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([(
                        "reference".into(),
                        Any::Object(Box::new(
                            [
                                ("type".into(), Any::String("LinkedPage".into())),
                                ("pageId".into(), Any::String("doc-sync".into())),
                            ]
                            .into_iter()
                            .collect(),
                        )),
                    )])),
                }],
                119,
            )?;
            Ok(())
        })
        .unwrap();
    {
        let snap = entry
            .try_session()
            .unwrap()
            .read_page_snapshot_arc()
            .unwrap();
        entry.set_snapshot(snap);
    }
    entry.revision = entry.try_session_mut().unwrap().revision();

    let pane = state.split.active().id;
    let (platform, app, handle, window) = open_test_shell(state, 1280, 580);
    let pump = || {
        window.request_frame();
        platform.run_until_parked();
    };
    let bounds = |id: &str| {
        app.update(|app| {
            handle
                .update(app, |_, window, _| {
                    window.frame_snapshot().elements.get(id).map(|el| el.bounds)
                })
                .unwrap()
        })
    };
    let move_to = |position| {
        window.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position,
            ..Default::default()
        }));
        pump();
    };
    let scroll = |position, delta| {
        window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), delta)),
            modifiers: Modifiers::default(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
        pump();
    };
    let chip_bounds = || {
        app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    let editor = shell.editor_host().pane_entity(pane).unwrap();
                    let editor = editor.read(cx);
                    let layout = editor.flow_layout().unwrap();
                    let block = layout.block("outline-reference").unwrap();
                    let text = block.body.text.as_ref().unwrap();
                    let FlowTextLayout::Rich(rich) = &text.layout else {
                        panic!("expected a reference chip");
                    };
                    let chip = rich
                        .inline_decorations()
                        .iter()
                        .find(|decoration| {
                            matches!(&decoration.kind, DecorationKind::ReferenceChip(reference)
                                if reference.page_id == "doc-sync")
                        })
                        .unwrap();
                    let (origin, size) = editor.canvas_rect(window);
                    let column = page_geometry_with_full_width(size.width.into(), false).column_x;
                    Bounds::new(
                        origin
                            + point(
                                px(column + block.x + text.x),
                                px(block.y + text.y - editor.scroll_offset()),
                            )
                            + chip.bounds.origin,
                        chip.bounds.size,
                    )
                })
                .unwrap()
        })
    };

    let rail = format!("desktop.outline.rail.{pane}");
    let panel = format!("desktop.outline.rail.panel.{pane}");
    let heading = format!("desktop.outline.rail.heading.{pane}.outline-heading-18");
    pump();
    assert!(bounds(&panel).is_none());
    let rail_bounds = bounds(&rail).unwrap();
    let rail_center = point(
        px(rail_bounds.x + rail_bounds.width * 0.5),
        px(rail_bounds.y + rail_bounds.height * 0.5),
    );
    move_to(rail_center);
    let panel_bounds = bounds(&panel).unwrap();
    // The 580 px window leaves a list shorter than the headings, so the list scrolls.
    assert!(panel_bounds.height < 18.0 * 24.0);
    // Align the reference with the last row of the list at its bottom limit:
    // 1 px border, 8 px padding, and half of the 24 px row above the panel bottom.
    let last_row_center = px(panel_bounds.y + panel_bounds.height - 21.0);
    let editor_position = point(px(680.0), rail_center.y);
    move_to(editor_position);
    assert!(bounds(&panel).is_none());
    scroll(editor_position, last_row_center - chip_bounds().center().y);

    move_to(rail_center);
    let panel_bounds = bounds(&panel).unwrap();
    let panel_center = point(
        px(panel_bounds.x + panel_bounds.width * 0.5),
        px(panel_bounds.y + panel_bounds.height * 0.5),
    );
    let before_y = bounds(&heading).map(|b| b.y);
    move_to(panel_center);
    scroll(panel_center, px(-500.0));
    let after = bounds(&heading).expect("last heading after scrolling the outline");
    assert!(before_y.is_none_or(|y| after.y < y));

    let row = Bounds::new(
        point(px(after.x), px(after.y)),
        ui::size(px(after.width), px(after.height)),
    );
    let chip = chip_bounds();
    assert!(
        row.intersects(&chip),
        "last heading {row:?} must cover reference {chip:?}"
    );
    assert!(bounds("page.block.outline-heading-18").is_none());
    let at = row.intersect(&chip).center();
    move_to(at);
    window.simulate_click(at);
    pump();
    app.update(|app| {
        handle
            .update(app, |shell, window, cx| {
                assert_eq!(
                    shell.state.split.active().active_route().doc_id(),
                    Some("doc-arch")
                );
                assert!(!shell.state.peek_view.is_open());
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("page.block.outline-heading-18")
                );
                shell.state.inspector_tab = Some(DocInspectorTab::Outline);
                cx.notify();
            })
            .unwrap();
    });
    pump();
    assert!(bounds(&rail).is_none());
}
