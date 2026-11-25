//! CRDT fidelity and media ingestion integration tests for the mobile shell.

use affine_mobile::{Locale, MobileShellView, register_mobile_fonts, seed_showcase_state};
use ui_tokens::ThemeMode;

#[test]
fn nested_blocks_rich_text_survive_doc_switch_and_reopen_via_crdt_source_of_truth() {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ListType, ParagraphType},
        session::PageDocSession,
    };
    use ui::{
        Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
        prelude::*, px, size,
    };

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: std::rc::Rc<std::cell::RefCell<Option<WindowHandle<MobileShellView>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let handle_out = handle_cell.clone();

    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        state.open_doc(
            "doc-arch",
            affine_client::Origin::Direct(affine_client::DirectKind::Home),
        );
        let win = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
            )
            .expect("open mobile window");
        *handle_out.borrow_mut() = Some(win);
    });

    let window_handle = handle_cell.borrow_mut().take().unwrap();
    let headless_win = platform.windows().into_iter().next().unwrap();
    headless_win.request_frame();
    platform.run_until_parked();

    // Author nested paragraph B under parent paragraph A + H2 + Code + List in live PlaygroundView.
    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                let editor = v.page_editor().expect("embedded PlaygroundView").clone();
                editor.update(cx, |pv, cx| {
                    pv.edit_document(cx, |ds| {
                        let page = ds.workspace.page_mut("doc-arch").unwrap();
                        let note_id = page
                            .read_page_snapshot()
                            .unwrap()
                            .root
                            .as_ref()
                            .unwrap()
                            .children
                            .iter()
                            .find(|n| n.is_page_visible_note())
                            .unwrap()
                            .id
                            .clone();
                        page.add_block(
                            "p-parent",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Parent A".into(),
                            },
                            Some(&note_id),
                            None,
                            10,
                        )
                        .unwrap();
                        page.add_block(
                            "p-child",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Nested Child B".into(),
                            },
                            Some("p-parent"),
                            None,
                            11,
                        )
                        .unwrap();
                        page.add_block(
                            "h2-1",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::H2,
                                text: "Section Heading".into(),
                            },
                            Some(&note_id),
                            None,
                            12,
                        )
                        .unwrap();
                        page.add_block(
                            "code-1",
                            BlockSpec::Code {
                                language: Some("rust".into()),
                                text: "fn main() {}".into(),
                                caption: String::new(),
                            },
                            Some(&note_id),
                            None,
                            13,
                        )
                        .unwrap();
                        page.add_block(
                            "list-1",
                            BlockSpec::List {
                                list_type: ListType::Bulleted,
                                text: "Bullet item".into(),
                                checked: false,
                                order: None,
                            },
                            Some(&note_id),
                            None,
                            14,
                        )
                        .unwrap();
                    });
                });
            })
            .unwrap();
    });
    platform.run_until_parked();

    // `cx.observe` must have persisted the authoritative CRDT update immediately (before next render).
    let crdt_bytes = app
        .update(|cx| {
            window_handle
                .update(cx, |v, _, _| {
                    v.state
                        .active_workspace()
                        .doc_crdt_updates()
                        .get("doc-arch")
                        .cloned()
                })
                .unwrap()
        })
        .expect("cx.observe must persist authoritative Yjs V1 CRDT update immediately");
    assert!(!crdt_bytes.is_empty());

    // Switch to doc-sync, render, then switch back to doc-arch and render.
    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                v.state.open_document("doc-sync", 20.0);
                cx.notify();
            })
            .unwrap();
    });
    headless_win.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                v.state.open_document("doc-arch", 30.0);
                cx.notify();
            })
            .unwrap();
    });
    headless_win.request_frame();
    platform.run_until_parked();

    // Verify full block tree survived the doc switch intact (no flattening, no dropped block types).
    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                let editor = v.page_editor().expect("embedded PlaygroundView").clone();
                let snap = editor.read(cx).page_snapshot().expect("reloaded snapshot");
                let parent = snap.block("p-parent").expect("parent paragraph preserved");
                assert_eq!(
                    parent.children.len(),
                    1,
                    "nested child under p-parent must NOT be flattened"
                );
                assert_eq!(parent.children[0].id, "p-child");
                assert!(matches!(
                    snap.block("h2-1").map(|b| &b.content),
                    Some(BlockContent::Paragraph {
                        kind: ParagraphType::H2,
                        ..
                    })
                ));
                assert!(matches!(
                    snap.block("code-1").map(|b| &b.content),
                    Some(BlockContent::Code { language, .. }) if language == "rust"
                ));
                assert!(matches!(
                    snap.block("list-1").map(|b| &b.content),
                    Some(BlockContent::List {
                        kind: ListType::Bulleted,
                        ..
                    })
                ));
            })
            .unwrap();
    });

    // Also verify re-opening from persisted CRDT bytes into a fresh PageDocSession preserves the tree.
    let mut fresh = PageDocSession::new("doc-arch", 9999).unwrap();
    fresh.apply_remote_update_v1(&crdt_bytes).unwrap();
    let fresh_snap = fresh.read_page_snapshot().unwrap();
    let fresh_parent = fresh_snap
        .block("p-parent")
        .expect("parent in fresh session");
    assert_eq!(fresh_parent.children.len(), 1);
    assert_eq!(fresh_parent.children[0].id, "p-child");
    assert!(fresh_snap.block("h2-1").is_some());
    assert!(fresh_snap.block("code-1").is_some());
    assert!(fresh_snap.block("list-1").is_some());
}

#[test]
fn ingest_media_into_workspace_session_created_doc_resolves_dynamic_note_parent() {
    use affine_client::{HostKind, PickedMediaInput, WorkspaceSession};
    use affine_mobile::MobileWorkspaceBridge;
    use ui::{
        Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
        prelude::*, px, size,
    };

    let session = WorkspaceSession::new(
        "ws-dynamic-note",
        "u-dyn",
        7007,
        HostKind::Native,
        "local",
        "https://app.affine.pro",
        1_000,
    )
    .unwrap();
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    affine_mobile::show_session_workspace(&mut state, bridge.session());
    // `WorkspaceSession::create_document` creates `"note-1"` (NOT `"note-root"`).
    let (created_doc, _) = bridge
        .create_and_open_document(&mut state, "Dynamic Note Doc", None, 2_000)
        .unwrap();
    let created_id = created_doc.id.as_str().to_string();

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: std::rc::Rc<std::cell::RefCell<Option<WindowHandle<MobileShellView>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let handle_out = handle_cell.clone();

    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let win = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
            )
            .expect("open mobile window");
        *handle_out.borrow_mut() = Some(win);
    });

    let window_handle = handle_cell.borrow_mut().take().unwrap();
    let headless_win = platform.windows().into_iter().next().unwrap();
    headless_win.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                let inserted = v
                    .ingest_media_into_active_page(
                        &PickedMediaInput {
                            filename: "dyn-note.png".into(),
                            mime_type: "image/png".into(),
                            bytes: b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x01\x40\x00\x00\x00\xc8"
                                .to_vec(),
                            caption: "Dynamic parent note image".into(),
                            dimensions: Some((320, 200)),
                        },
                        "b-dyn-img-1",
                        2_500,
                        cx,
                    )
                    .expect("image ingest must succeed on WorkspaceSession doc with note-1");
                assert_eq!(inserted.block_id, "b-dyn-img-1");
                let editor = v.page_editor().expect("embedded PlaygroundView");
                let snap = editor.read(cx).page_snapshot().expect("snapshot");
                let note_1 = snap.block("note-1").expect("WorkspaceSession note-1 preserved");
                assert!(
                    note_1.children.iter().any(|c| c.id == "b-dyn-img-1"),
                    "inserted image must be attached under dynamic note-1"
                );
                assert_eq!(
                    editor.read(cx).active_page_id(),
                    Some(created_id.as_str())
                );
            })
            .unwrap();
    });
}
