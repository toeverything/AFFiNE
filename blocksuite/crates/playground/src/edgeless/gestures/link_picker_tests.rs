//! Tests for creating linked Page and Edgeless documents from the Edgeless `@` link picker.

use blocksuite_editor::edgeless::LinkPickerRow;
use blocksuite_playground_doc::read::BlockContent;
use ui::{
    KeyDownEvent, Keystroke, Modifiers, PlatformInputHandler, PlatformWindow, audit_frame_snapshot,
};

use crate::{
    PlaygroundView,
    directory::{
        DirectoryError, DocQueryPage, DocQueryRequest, EditorDocId, EditorDocMode,
        EditorDocSummary, InMemoryDocDirectory, WorkspaceDocDirectory,
    },
    edgeless::{
        edgeless_canvas_media_tests::{click, frame, keystroke},
        edgeless_toolbar_tests::{ToolbarView, start_edgeless_toolbar_view},
    },
};

fn with_view<R>(
    view: &ToolbarView,
    f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> R,
) -> R {
    let (platform, app, win, hw) = view;
    let out = app.update(|cx| win.update(cx, f)).unwrap();
    platform.run_until_parked();
    hw.request_frame();
    out
}

fn press_key(view: &ToolbarView, key: &str, key_char: Option<&str>, shift: bool) -> bool {
    let (platform, app, win, hw) = view;
    let event = KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
            key: key.into(),
            key_char: key_char.map(Into::into),
        },
        is_held: false,
        prefer_character_input: false,
    };
    let consumed = app
        .update(|cx| win.update(cx, |v, w, cx| v.edgeless_key_down(&event, w, cx)))
        .unwrap();
    platform.run_until_parked();
    hw.request_frame();
    consumed
}

fn undo(view: &ToolbarView) {
    with_view(view, |v, _, cx| {
        let commit = v
            .page_mut()
            .ok()
            .and_then(|page| page.undo().ok().flatten());
        if let Some(commit) = commit {
            v.did_edgeless_doc_commit(commit, cx);
        }
    });
}

fn ime((platform, _, _, hw): &ToolbarView, f: impl FnOnce(&mut PlatformInputHandler)) {
    hw.request_frame();
    let mut window = hw.clone();
    let mut input = window.take_input_handler().expect("canvas input handler");
    f(&mut input);
    window.set_input_handler(input);
    platform.run_until_parked();
    hw.request_frame();
}

#[test]
fn link_picker_creates_page_and_edgeless_cards_with_ime_undo_and_audit() {
    let cases = [
        ("新規計画-37", false, EditorDocMode::Page, "新規計画-37"),
        ("新規計画-37", true, EditorDocMode::Edgeless, "新規計画-37"),
    ];

    for (query, click_edgeless, expected_mode, expected_title) in cases {
        let view = start_edgeless_toolbar_view();
        with_view(&view, |v, w, cx| {
            v.edgeless_set_selection([], cx);
            v.editor_focus.focus(w, cx);
        });
        let rev_before = with_view(&view, |v, _, _| v.doc_rev);
        assert!(press_key(&view, "2", Some("@"), true));
        // Empty query hides creation rows and shows the v0.27.5 placeholder.
        {
            let (_, app, win, hw) = &view;
            let empty_snap = frame(app, *win, hw);
            let audit = audit_frame_snapshot(&empty_snap);
            assert!(audit.is_empty(), "empty snapshot audit failed: {audit:?}");
            assert_eq!(
                empty_snap
                    .elements
                    .get("edgeless.link_picker.query")
                    .and_then(|e| e.text.as_deref()),
                Some("Search docs or paste link...")
            );
            assert!(
                !empty_snap
                    .elements
                    .contains_key("edgeless.link_picker.create")
            );
            assert!(
                !empty_snap
                    .elements
                    .contains_key("edgeless.link_picker.create_edgeless")
            );
        }
        ime(&view, |input| {
            input.replace_and_mark_text_in_range(None, "shinki", None);
            input.replace_text_in_range(None, query);
            assert_eq!(input.marked_text_range(), None);
        });

        let (platform, app, win, hw) = &view;
        let snap = frame(app, *win, hw);
        let audit = audit_frame_snapshot(&snap);
        assert!(audit.is_empty(), "snapshot audit failed: {audit:?}");
        let create_page = snap
            .elements
            .get("edgeless.link_picker.create")
            .expect("create page row");
        let create_edgeless = snap
            .elements
            .get("edgeless.link_picker.create_edgeless")
            .expect("create edgeless row");
        assert_eq!(
            create_page.text.as_deref(),
            Some("New \"新規計画-37\" page")
        );
        assert_eq!(
            create_edgeless.text.as_deref(),
            Some("New \"新規計画-37\" edgeless")
        );
        assert!(create_page.bounds.height >= 32.0);
        assert!(create_edgeless.bounds.height >= 32.0);

        if click_edgeless {
            click(
                app,
                *win,
                hw,
                platform,
                "edgeless.link_picker.create_edgeless",
            );
        } else {
            let create_idx = with_view(&view, |v, _, _| {
                let picker = v.edgeless.authoring.link_picker.as_ref().unwrap();
                picker.docs.len()
            });
            for _ in 0..create_idx {
                assert!(press_key(&view, "down", None, false));
            }
            // Move down then back up across CreatePage <-> CreateEdgeless to cover navigation.
            assert!(press_key(&view, "down", None, false));
            assert_eq!(
                with_view(&view, |v, _, _| v
                    .edgeless
                    .authoring
                    .link_picker
                    .as_ref()
                    .unwrap()
                    .selected),
                create_idx + 1
            );
            assert!(press_key(&view, "up", None, false));
            assert!(press_key(&view, "enter", None, false));
        }

        let card_id = with_view(&view, |v, _, _| {
            assert!(v.edgeless.authoring.link_picker.is_none());
            assert_eq!(v.doc_rev, rev_before + 1);
            assert_eq!(v.edgeless.authoring.selection.len(), 1);
            v.edgeless
                .authoring
                .selection
                .iter()
                .next()
                .cloned()
                .unwrap()
        });
        let page_id = with_view(&view, |v, _, _| {
            let block = v.snapshot.as_deref().unwrap().block(&card_id).unwrap();
            match &block.content {
                BlockContent::EmbedSyncedDoc { page_id, .. } => page_id.clone(),
                other => panic!("expected synced-doc card, got {other:?}"),
            }
        });
        let created = with_view(&view, |v, _, _| {
            v.doc_directory()
                .query_linked_docs(&DocQueryRequest::new(expected_title, 10))
                .unwrap()
                .items
        });
        assert!(
            created.iter().any(|s| {
                s.doc.id.as_str() == page_id
                    && s.doc.mode == expected_mode
                    && s.doc.title == expected_title
            }),
            "expected created doc {page_id} ({expected_mode:?}, {expected_title:?}), got {created:?}"
        );

        undo(&view);
        with_view(&view, |v, _, _| {
            assert!(
                v.snapshot.as_deref().unwrap().block(&card_id).is_none(),
                "single undo should remove the inserted synced-doc card"
            );
        });
    }
}

#[test]
fn link_picker_respects_readonly_can_create_ime_composing_and_directory_errors() {
    struct FailingCreateDir(InMemoryDocDirectory);
    impl WorkspaceDocDirectory for FailingCreateDir {
        fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
            self.0.query_linked_docs(req)
        }
        fn rename_doc_title(
            &mut self,
            id: &EditorDocId,
            title: &str,
        ) -> Result<EditorDocSummary, DirectoryError> {
            self.0.rename_doc_title(id, title)
        }
        fn create_linked_doc(
            &mut self,
            _title: &str,
            _mode: EditorDocMode,
            _intent_id: Option<&str>,
        ) -> Result<EditorDocSummary, DirectoryError> {
            Err(DirectoryError::Other("injected failure".into()))
        }
        fn has_create_intent(&self, intent_id: &str) -> bool {
            self.0.has_create_intent(intent_id)
        }
        fn is_create_intent_linked(&self, intent_id: &str) -> bool {
            self.0.is_create_intent_linked(intent_id)
        }
        fn mark_create_intent_linked(&mut self, intent_id: &str) {
            self.0.mark_create_intent_linked(intent_id);
        }
        fn mark_doc_root_registered(&mut self, id: &EditorDocId) {
            self.0.mark_doc_root_registered(id);
        }
    }

    // 1. Readonly blocks opening the link picker and creates nothing.
    let view = start_edgeless_toolbar_view();
    with_view(&view, |v, w, cx| {
        v.set_edgeless_readonly(true, w, cx);
        v.editor_focus.focus(w, cx);
    });
    assert!(!press_key(&view, "2", Some("@"), true));
    with_view(&view, |v, _, _| {
        assert!(v.edgeless.authoring.link_picker.is_none())
    });

    // 2. Empty/whitespace queries hide creation rows; `can_create: false` renders "No results".
    let view = start_edgeless_toolbar_view();
    with_view(&view, |v, w, cx| {
        v.editor_focus.focus(w, cx);
        v.edgeless_open_link_picker(cx);
        let picker = v.edgeless.authoring.link_picker.as_mut().unwrap();
        picker.input.replace(Some(0..0), "   ");
        v.edgeless_query_link_picker(cx);
        let picker = v.edgeless.authoring.link_picker.as_ref().unwrap();
        assert!(!picker.shows_creation_rows());
    });
    let ws_snap = frame(&view.1, view.2, &view.3);
    assert!(audit_frame_snapshot(&ws_snap).is_empty());
    assert!(!ws_snap.elements.contains_key("edgeless.link_picker.create"));
    assert!(
        !ws_snap
            .elements
            .contains_key("edgeless.link_picker.create_edgeless")
    );
    with_view(&view, |v, _, cx| {
        let picker = v.edgeless.authoring.link_picker.as_mut().unwrap();
        picker.input.replace(Some(0..3), "no-such-doc-xyz");
        v.edgeless_query_link_picker(cx);
        let picker = v.edgeless.authoring.link_picker.as_mut().unwrap();
        picker.can_create = false;
        assert_eq!(picker.rows(), Vec::<LinkPickerRow>::new());
    });
    let snap = frame(&view.1, view.2, &view.3);
    assert!(snap.elements.contains_key("edgeless.link_picker.empty"));
    assert!(!snap.elements.contains_key("edgeless.link_picker.create"));
    assert!(
        !snap
            .elements
            .contains_key("edgeless.link_picker.create_edgeless")
    );

    // 3. IME composing + Enter commits preedit without creating a doc or incrementing doc_rev.
    let view = start_edgeless_toolbar_view();
    let rev_before = with_view(&view, |v, w, cx| {
        v.editor_focus.focus(w, cx);
        v.doc_rev
    });
    assert!(press_key(&view, "2", Some("@"), true));
    ime(&view, |input| {
        input.replace_and_mark_text_in_range(None, "shinki", None);
        assert_eq!(input.marked_text_range(), Some(0..6));
    });
    keystroke(
        &view.1,
        view.2,
        &view.3,
        &view.0,
        "enter",
        Modifiers::default(),
    );
    ime(&view, |input| assert_eq!(input.marked_text_range(), None));
    with_view(&view, |v, _, _| {
        assert!(v.edgeless.authoring.link_picker.is_some());
        assert_eq!(v.doc_rev, rev_before);
    });

    // 4. Directory create error inserts no partial card and keeps doc_rev intact.
    with_view(&view, |v, _, _| {
        v.set_doc_directory(Box::new(FailingCreateDir(InMemoryDocDirectory::new())));
    });
    assert!(press_key(&view, "enter", None, false));
    with_view(&view, |v, _, _| {
        assert_eq!(v.doc_rev, rev_before);
        assert!(
            v.edgeless.authoring.link_picker.is_some(),
            "picker stays open so user can retry or dismiss on failure"
        );
    });
}
