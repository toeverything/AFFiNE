#![cfg(not(target_family = "wasm"))]

mod outline;

use std::io::Cursor;

use affine_store::directory::DocMode;
use blocksuite_editor::{
    directory::DocQueryRequest,
    overlays::{ActiveSelection, OverlayEvent},
};
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    refs::{OutboundRefKind, extract_outbound_doc_refs},
};
use playground::overlays::{SharedNoteBlockItem, SharedNoteBlockKind};
use ui::{EntityInputHandler, point, px};
use ui_tokens::ThemeMode;

use crate::{DesktopAppState, PeekAction};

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
