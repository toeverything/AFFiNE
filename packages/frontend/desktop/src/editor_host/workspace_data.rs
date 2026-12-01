#![cfg(not(target_family = "wasm"))]

use std::io::Cursor;

use affine_store::directory::DocMode;
use blocksuite_editor::{
    directory::DocQueryRequest,
    overlays::{ActiveSelection, OverlayEvent},
};
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    refs::{OutboundRefKind, extract_outbound_doc_refs},
    schema::{BlockSpec, ParagraphType},
};
use playground::overlays::{SharedNoteBlockItem, SharedNoteBlockKind};
use ui::{EntityInputHandler, Modifiers, PlatformInput, ScrollDelta, ScrollEvent, point, px};
use ui_tokens::ThemeMode;

use crate::{DesktopAppState, DocInspectorTab, PeekAction};

use super::tests::open_test_shell;

#[test]
fn linked_doc_create_replay_after_directory_remount_preserves_body() {
    use blocksuite_editor::directory::{EditorDocMode, WorkspaceDocDirectory};

    use super::directory::DesktopDirectory;

    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let store = &mut state.store;
    let workspace_id = store.active_workspace().id.clone();
    let intent = Some("seat4-one-create");
    let mut directory = DesktopDirectory::new(workspace_id.clone());
    directory.refresh(store);
    let doc = directory
        .create_linked_doc("A", EditorDocMode::Page, intent)
        .unwrap();
    assert!(directory.commit_creates(store));
    assert!(
        store
            .append_paragraph(doc.id.as_str(), "existing paragraph", 1_000)
            .is_some()
    );
    let before = store
        .get_doc(doc.id.as_str())
        .unwrap()
        .try_session()
        .unwrap()
        .encode_update_v1()
        .unwrap();

    for refresh in [false, true] {
        let mut reopened = DesktopDirectory::new(workspace_id.clone());
        if refresh {
            reopened.refresh(store);
        }
        let replay = reopened
            .create_linked_doc("A", EditorDocMode::Page, intent)
            .unwrap();
        assert_eq!(replay.id, doc.id);
        reopened.commit_creates(store);
        assert!(!reopened.has_pending_creates());

        let entry = store.get_doc(doc.id.as_str()).unwrap();
        let paragraphs: Vec<_> = entry
            .snapshot()
            .root
            .as_ref()
            .unwrap()
            .walk()
            .filter_map(|block| match &block.content {
                BlockContent::Paragraph { text, .. } => Some(text.plain.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(paragraphs, ["", "existing paragraph"]);
        assert_eq!(
            entry.try_session().unwrap().encode_update_v1().unwrap(),
            before
        );
    }
}

fn has_reference(snapshot: &PageSnapshot, block: &str, target: &str) -> bool {
    extract_outbound_doc_refs(snapshot).iter().any(|edge| {
        edge.kind == OutboundRefKind::InlineMention
            && edge.source_block_id == block
            && edge.target_doc_id == target
    })
}

#[test]
fn linked_doc_menu_searches_creates_and_opens_live_workspace_documents() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state
        .store
        .create_doc("Offline draft", DocMode::Page, None, 100);
    let draft = state
        .store
        .visible_docs()
        .into_iter()
        .find(|doc| doc.title == "Offline draft")
        .unwrap()
        .id
        .clone();
    state.store.trash_doc(&draft, 200);
    let (platform, app, wh, hw) = open_test_shell(state, 1280, 800);
    let pump = || {
        hw.request_frame();
        platform.run_until_parked();
    };
    pump();

    app.update(|cx| {
        wh.update(cx, |shell, window, cx| {
            let pane = shell.state().split.active().id;
            let editor = shell.editor_host().pane_entity(pane).unwrap();
            editor.update(cx, |view, cx| {
                let result = view
                    .query_linked_docs(&DocQueryRequest::new("Offline", 10))
                    .unwrap();
                assert_eq!(result.items.len(), 1);
                assert_eq!(result.items[0].doc.title, "Offline Sync Protocol v1");
                view.dispatch_overlay(
                    OverlayEvent::SetSelection(Some(ActiveSelection::caret("p-1", 0))),
                    window,
                    cx,
                );
                view.replace_text_in_range(None, "@", window, cx);
                view.replace_text_in_range(None, "Linked from the editor", window, cx);
            });
        })
        .unwrap();
    });
    pump();

    let create = app.update(|cx| {
        wh.update(cx, |_, window, _| {
            let bounds = window.frame_snapshot().elements["overlay.linked_doc_menu.create"].bounds;
            point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            )
        })
        .unwrap()
    });
    hw.simulate_click(create);
    pump();

    app.update(|cx| {
        wh.update(cx, |shell, window, cx| {
            let new_doc = shell
                .state()
                .store
                .visible_docs()
                .into_iter()
                .find(|meta| meta.title == "Linked from the editor")
                .unwrap()
                .id
                .clone();
            let source = shell.state().store.get_doc("doc-arch").unwrap();
            assert!(has_reference(source.snapshot(), "p-1", &new_doc));
            let pane = shell.state().split.active().id;
            let editor = shell.editor_host().pane_entity(pane).unwrap();
            editor.update(cx, |view, cx| {
                assert!(view.open_linked_doc(&new_doc, Some(window), cx));
            });
        })
        .unwrap();
    });
    pump();
    app.update(|cx| {
        wh.update(cx, |shell, _, cx| {
            let pane = shell.state().split.active();
            let editor = shell.editor_host().pane_entity(pane.id).unwrap();
            assert_eq!(
                editor.read(cx).active_doc_id(),
                pane.active_route().doc_id(),
            );
            assert_ne!(editor.read(cx).active_doc_id(), Some("doc-arch"));
        })
        .unwrap();
    });
}

#[test]
fn blank_page_and_showcase_store_real_page_content() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let id = state.store.create_doc("", DocMode::Page, None, 10);
    let blank = state.store.get_doc(&id).unwrap();
    let root = blank.snapshot().root.as_ref().unwrap();
    assert!(matches!(&root.content, BlockContent::Page { title } if title.plain.is_empty()));
    let note = blank.snapshot().block(&blank.note_id).unwrap();
    assert_eq!(note.children.len(), 1);
    assert!(matches!(
        &note.children[0].content,
        BlockContent::Paragraph { text, .. } if text.plain.is_empty()
    ));

    let showcase = state.store.get_doc("doc-arch").unwrap();
    for target in ["doc-sync", "doc-board"] {
        assert!(has_reference(showcase.snapshot(), "q-1", target));
        let doc = state.store.get_doc(target).unwrap();
        assert!(!doc.meta.title.is_empty());
    }
}

#[test]
fn image_and_pdf_bytes_follow_the_document_in_split_peek_and_workspace_switches() {
    let doc_id = "doc-arch";
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_doc_in_split(doc_id);
    state.switch_workspace(1);
    let scratch = state.create_new_doc(DocMode::Page);
    state.switch_workspace(0);
    let (platform, app, wh, hw) = open_test_shell(state, 1280, 800);
    let pump = || {
        hw.request_frame();
        platform.run_until_parked();
    };
    pump();

    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(32, 24, image::Rgba([25, 150, 220, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let pdf = concat!(
        "%PDF-1.4\n",
        "1 0 obj\n",
        "<< /Type /Catalog /Pages 2 0 R >>\n",
        "endobj\n",
        "2 0 obj\n",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>\n",
        "endobj\n",
        "3 0 obj\n",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 72] >>\n",
        "endobj\n",
        "xref\n",
        "0 4\n",
        "0000000000 65535 f \n",
        "0000000009 00000 n \n",
        "0000000058 00000 n \n",
        "0000000115 00000 n \n",
        "trailer\n",
        "<< /Size 4 /Root 1 0 R >>\n",
        "startxref\n",
        "184\n",
        "%%EOF\n",
    )
    .as_bytes()
    .to_vec();
    let sources = app.update(|cx| {
        wh.update(cx, |shell, window, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state().split.panes[0].id)
                .unwrap();
            editor.update(cx, |view, cx| {
                let entries = [
                    SharedNoteBlockItem {
                        queue_id: "image".into(),
                        share_id: "image".into(),
                        spec: SharedNoteBlockKind::Image {
                            caption: String::new(),
                            bytes: png.clone(),
                        },
                    },
                    SharedNoteBlockItem {
                        queue_id: "pdf".into(),
                        share_id: "pdf".into(),
                        spec: SharedNoteBlockKind::Pdf {
                            file_name: "example.pdf".into(),
                            mime_type: "application/pdf".into(),
                            bytes: pdf.clone(),
                        },
                    },
                ];
                assert_eq!(
                    view.append_shared_blocks_preserving_selection(&entries, 100, window, cx),
                    ["image", "pdf"]
                );
                let snapshot = view.page_snapshot().unwrap();
                let BlockContent::Image {
                    source_id: image, ..
                } = &snapshot.block("share-image-live").unwrap().content
                else {
                    panic!("missing image");
                };
                let BlockContent::Attachment { source_id: pdf, .. } =
                    &snapshot.block("share-pdf-live").unwrap().content
                else {
                    panic!("missing PDF");
                };
                (image.clone(), pdf.clone())
            })
        })
        .unwrap()
    });
    pump();

    let check = |view: &playground::PlaygroundView| {
        assert_eq!(view.active_doc_id(), Some(doc_id));
        assert_eq!(view.document().blobs[&sources.0].as_slice(), png);
        assert_eq!(view.document().blobs[&sources.1].as_slice(), pdf);
        assert!(
            view.page_snapshot()
                .unwrap()
                .block("share-image-live")
                .is_some()
        );
    };
    app.update(|cx| {
        wh.update(cx, |shell, _, cx| {
            for pane in &shell.state().split.panes {
                check(shell.editor_host().pane_entity(pane.id).unwrap().read(cx));
            }
            shell.state_mut().open_doc_in_active_pane("doc-sync");
            shell.state_mut().open_peek_view(doc_id);
            cx.notify();
        })
        .unwrap();
    });
    pump();
    app.update(|cx| {
        wh.update(cx, |shell, _, cx| {
            check(shell.editor_host().peek_entity().unwrap().read(cx));
            shell.state_mut().apply_peek_action(PeekAction::Close);
            shell.state_mut().open_doc_in_active_pane(doc_id);
            cx.notify();
        })
        .unwrap();
    });
    pump();
    app.update(|cx| {
        wh.update(cx, |shell, _, cx| {
            check(
                shell
                    .editor_host()
                    .pane_entity(shell.state().split.active().id)
                    .unwrap()
                    .read(cx),
            );
            shell.state_mut().switch_workspace(1);
            cx.notify();
        })
        .unwrap();
    });
    pump();
    app.update(|cx| {
        wh.update(cx, |shell, _, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state().split.active().id)
                .unwrap();
            assert_eq!(editor.read(cx).active_doc_id(), Some(scratch.as_str()));
            assert!(editor.read(cx).document().blobs.is_empty());
            let results = editor
                .read(cx)
                .query_linked_docs(&DocQueryRequest::new("Offline", 10))
                .unwrap();
            assert!(results.items.is_empty());
            shell.state_mut().switch_workspace(0);
            shell.state_mut().open_doc_in_active_pane(doc_id);
            cx.notify();
        })
        .unwrap();
    });
    pump();
    app.update(|cx| {
        wh.update(cx, |shell, _, cx| {
            check(
                shell
                    .editor_host()
                    .pane_entity(shell.state().split.active().id)
                    .unwrap()
                    .read(cx),
            );
        })
        .unwrap();
    });
}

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
