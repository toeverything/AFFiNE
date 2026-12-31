//! Table-driven read-only regression tests for editor_session and caption editing
//! (RIIR #925, #926, #927, plus page_mut() defense-in-depth audit).

use blocksuite_editor::editor_session::{DocPoint, DocumentSelection};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{ClipboardItem, Context, KeyDownEvent, Keystroke, Modifiers, Window};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundView,
    overlays::tests_pdf_viewer::{TestSession, make_pdf_doc, open},
};

fn key_event(key: &str, modifiers: Modifiers) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: Keystroke {
            modifiers,
            key: key.to_owned(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }
}

fn with_window<R>(
    session: &TestSession,
    f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> R,
) -> R {
    session
        .app
        .update(|cx| session.window.update(cx, f))
        .unwrap()
}

fn secondary_mods() -> Modifiers {
    Modifiers {
        platform: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Default::default()
    }
}

#[derive(Clone, Copy)]
enum ReadonlyMode {
    PageReadonly,
    EdgelessActiveNoteReadonly,
}

impl ReadonlyMode {
    fn label(self) -> &'static str {
        match self {
            Self::PageReadonly => "page_readonly",
            Self::EdgelessActiveNoteReadonly => "edgeless_active_note_readonly",
        }
    }

    fn options(self) -> PlaygroundOptions {
        match self {
            Self::PageReadonly => PlaygroundOptions {
                mode: PlaygroundMode::Page,
                page_readonly: true,
                edgeless_readonly: false,
                ..Default::default()
            },
            Self::EdgelessActiveNoteReadonly => PlaygroundOptions {
                mode: PlaygroundMode::Edgeless,
                page_readonly: false,
                edgeless_readonly: true,
                ..Default::default()
            },
        }
    }
}

#[test]
fn block_selection_enter_and_modifier_delete_write_zero_crdt_when_readonly() {
    for mode in [
        ReadonlyMode::PageReadonly,
        ReadonlyMode::EdgelessActiveNoteReadonly,
    ] {
        let label = mode.label();
        let session = open(1280, 800, mode.options());
        let mut doc = make_pdf_doc(true);
        let (p_id, div_id, bm_id) = {
            let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
            let p_id = "p-w23o".to_string();
            page.add_block(
                &p_id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "alpha beta gamma".into(),
                },
                Some("note"),
                None,
                10,
            )
            .unwrap();
            let div_id = "div-w23o".to_string();
            page.add_block(&div_id, BlockSpec::Divider, Some("note"), None, 11)
                .unwrap();
            let bm_id = "bm-w23o".to_string();
            page.add_block(
                &bm_id,
                BlockSpec::Bookmark {
                    url: "https://example.com".into(),
                    title: Some("Example".into()),
                    description: None,
                },
                Some("note"),
                None,
                12,
            )
            .unwrap();
            (p_id, div_id, bm_id)
        };
        session.view(|v, cx| v.set_document(doc, cx));
        session.frame();

        if matches!(mode, ReadonlyMode::EdgelessActiveNoteReadonly) {
            session.view(|v, _| {
                v.edgeless.authoring.inline_edit =
                    Some(crate::edgeless::EdgelessInlineEdit::SpatialBlock {
                        block_id: "note".into(),
                        is_note: true,
                        created_new: false,
                    });
            });
            session.frame();
        }

        let (commits_before, blocks_before) = session.view(|v, _| {
            let note = v.page_snapshot().unwrap().block("note").unwrap();
            (v.local_commits(), note.children.len())
        });

        // #925 + #958: Block selection Enter on non-text block and multi-block selection must not
        // insert; Mod+Z / Mod+Y in readonly must preserve block selection without clearing it.
        let platform_mod = Modifiers {
            platform: true,
            ..Default::default()
        };
        for selection in [vec![div_id.clone()], vec![p_id.clone(), bm_id.clone()]] {
            with_window(&session, |v, w, cx| {
                v.set_block_selection(selection.clone(), false, w, cx);
                let ev = key_event("enter", Modifiers::default());
                v.editor_key_down(&ev, w, cx);
                for key in ["z", "y"] {
                    let ev = key_event(key, platform_mod);
                    v.editor_key_down(&ev, w, cx);
                    assert!(
                        v.block_selection_slice().is_some(),
                        "{label}: Mod+{key} must not clear block selection in readonly"
                    );
                }
            });
            session.frame();
        }

        // #926: Option/Ctrl/Cmd+Backspace and Option/Ctrl+Delete + direct replace_selection must
        // write zero CRDT changes.
        let modifier_cases = [
            ("backspace", Modifiers::alt()),
            ("backspace", Modifiers::control()),
            ("backspace", platform_mod),
            ("delete", Modifiers::alt()),
            ("delete", Modifiers::control()),
        ];
        for (key, mods) in modifier_cases {
            with_window(&session, |v, w, cx| {
                v.clear_block_selection_fields();
                v.change_selection(DocumentSelection::caret(DocPoint::new(&p_id, 10)), w, cx);
                let ev = key_event(key, mods);
                v.editor_key_down(&ev, w, cx);
                assert!(!v.delete_with_modifiers(key, mods, w, cx).unwrap());
            });
        }
        with_window(&session, |v, w, cx| {
            let sel = DocumentSelection {
                anchor: DocPoint::new(&p_id, 0),
                focus: DocPoint::new(&p_id, 5),
            };
            v.replace_selection(sel, "MUTATED", w, cx).unwrap();
            v.format_mark("bold", w, cx).unwrap();
            assert!(
                !v.move_blocks_by_ids_with_strip(
                    std::slice::from_ref(&bm_id),
                    false,
                    true,
                    None,
                    w,
                    cx,
                )
                .unwrap()
            );
        });
        session.frame();

        session.view(|v, _| {
            let note = v.page_snapshot().unwrap().block("note").unwrap();
            assert_eq!(
                v.local_commits(),
                commits_before,
                "{label}: zero CRDT commits"
            );
            assert_eq!(
                note.children.len(),
                blocks_before,
                "{label}: block count unchanged"
            );
            assert_eq!(
                v.block_text(&p_id),
                Some("alpha beta gamma"),
                "{label}: paragraph text unchanged"
            );
        });
    }
}

#[test]
fn caption_editor_rejects_readonly_downgrade_writes_and_keeps_copy_and_escape() {
    for mode in [
        ReadonlyMode::PageReadonly,
        ReadonlyMode::EdgelessActiveNoteReadonly,
    ] {
        let label = mode.label();
        let initial_opts = match mode {
            ReadonlyMode::PageReadonly => PlaygroundOptions {
                mode: PlaygroundMode::Page,
                page_readonly: false,
                edgeless_readonly: false,
                ..Default::default()
            },
            ReadonlyMode::EdgelessActiveNoteReadonly => PlaygroundOptions {
                mode: PlaygroundMode::Edgeless,
                page_readonly: false,
                edgeless_readonly: false,
                ..Default::default()
            },
        };
        let session = open(1280, 800, initial_opts);
        let mut doc = make_pdf_doc(true);
        let bm_id = {
            let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
            let bm_id = "bm-cap-ro".to_string();
            page.add_block(
                &bm_id,
                BlockSpec::Bookmark {
                    url: "https://example.com".into(),
                    title: Some("Example".into()),
                    description: None,
                },
                Some("note"),
                None,
                10,
            )
            .unwrap();
            page.set_block_caption(&bm_id, "Original caption", 11)
                .unwrap();
            bm_id
        };
        session.view(|v, cx| v.set_document(doc, cx));
        session.frame();

        if matches!(mode, ReadonlyMode::EdgelessActiveNoteReadonly) {
            session.view(|v, _| {
                v.edgeless.authoring.inline_edit =
                    Some(crate::edgeless::EdgelessInlineEdit::SpatialBlock {
                        block_id: "note".into(),
                        is_note: true,
                        created_new: false,
                    });
            });
            session.frame();
        }

        // Perform one live edit while writable so undo history has a caption step to guard against.
        with_window(&session, |v, w, cx| {
            v.focus_caption(bm_id.clone(), None, 1, false, w, cx);
            v.caption_editor_edit(w, cx, |ed| ed.input.replace(None, " v2"));
        });
        session.frame();

        let (commits_before, blocks_before, caption_before) = session.view(|v, _| {
            let snap = v.page_snapshot().unwrap();
            let note = snap.block("note").unwrap();
            let cap = snap
                .block(&bm_id)
                .and_then(|n| blocksuite_editor::overlays::block_caption_text(&n.content))
                .unwrap_or("")
                .to_owned();
            (v.local_commits(), note.children.len(), cap)
        });
        assert!(caption_before.contains("Original caption"));

        // Downgrade to read-only while caption editor remains mounted.
        session.view(|v, _| match mode {
            ReadonlyMode::PageReadonly => v.page_readonly = true,
            ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = true,
        });

        let cmd = secondary_mods();

        // Mod+A and Mod+C continue working in read-only without closing or writing.
        with_window(&session, |v, w, cx| {
            assert!(v.caption_editor_key_down(&key_event("a", cmd), w, cx));
            assert!(v.caption_editor_key_down(&key_event("c", cmd), w, cx));
            assert!(
                v.caption_editor.is_some(),
                "{label}: Mod+C keeps caption editor open"
            );
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()),
                Some(caption_before.clone()),
                "{label}: Mod+C copied caption text"
            );
        });

        // Every mutating caption operation rejects writes and dismisses the caption editor.
        let mutating_keys: [(&str, Modifiers); 7] = [
            ("z", cmd),
            ("y", cmd),
            ("x", cmd),
            ("v", cmd),
            ("enter", Modifiers::default()),
            ("backspace", Modifiers::default()),
            ("q", Modifiers::default()),
        ];
        for (key, mods) in mutating_keys {
            with_window(&session, |v, w, cx| {
                match mode {
                    ReadonlyMode::PageReadonly => v.page_readonly = false,
                    ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = false,
                }
                v.focus_caption(bm_id.clone(), None, 1, false, w, cx);
                cx.write_to_clipboard(ClipboardItem::new_string("PASTE".into()));
                match mode {
                    ReadonlyMode::PageReadonly => v.page_readonly = true,
                    ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = true,
                }
                assert!(
                    v.caption_editor_key_down(&key_event(key, mods), w, cx),
                    "{label}: {key} handled"
                );
                assert!(
                    v.caption_editor.is_none(),
                    "{label}: {key} dismissed caption editor"
                );
            });
        }

        // Direct `caption_editor_edit` and `split_caption_into_paragraph` also reject and dismiss.
        with_window(&session, |v, w, cx| {
            match mode {
                ReadonlyMode::PageReadonly => v.page_readonly = false,
                ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = false,
            }
            v.focus_caption(bm_id.clone(), None, 1, false, w, cx);
            match mode {
                ReadonlyMode::PageReadonly => v.page_readonly = true,
                ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = true,
            }
            assert!(
                v.caption_editor_edit(w, cx, |ed| ed.input.replace(None, "NOPE"))
                    .is_none()
            );
            assert!(v.caption_editor.is_none());

            match mode {
                ReadonlyMode::PageReadonly => v.page_readonly = false,
                ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = false,
            }
            v.focus_caption(bm_id.clone(), None, 1, false, w, cx);
            match mode {
                ReadonlyMode::PageReadonly => v.page_readonly = true,
                ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = true,
            }
            v.split_caption_into_paragraph(w, cx);
            assert!(v.caption_editor.is_none());

            // Escape closes cleanly.
            match mode {
                ReadonlyMode::PageReadonly => v.page_readonly = false,
                ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = false,
            }
            v.focus_caption(bm_id.clone(), None, 1, false, w, cx);
            match mode {
                ReadonlyMode::PageReadonly => v.page_readonly = true,
                ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = true,
            }
            assert!(v.caption_editor_key_down(&key_event("escape", Modifiers::default()), w, cx));
            assert!(v.caption_editor.is_none());

            // Active IME preedit + readonly demotion + finish_inline_targets(CommitPreedit) must
            // discard preedit without writing CRDT.
            match mode {
                ReadonlyMode::PageReadonly => v.page_readonly = false,
                ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = false,
            }
            v.focus_caption(bm_id.clone(), None, 1, false, w, cx);
            v.caption_editor_input(w, cx, |ed| ed.input.mark(None, "pre", None));
            assert!(v.caption_editor.is_some());
            match mode {
                ReadonlyMode::PageReadonly => v.page_readonly = true,
                ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = true,
            }
            v.finish_inline_targets(super::InlineTargetEnd::CommitPreedit, Some(w), Some(cx));
            assert!(v.caption_editor.is_none());
            assert!(v.flow.caption_draft.is_none());

            // Readonly demotion + replace_and_mark_text_in_range must dismiss caption editor and
            // clear caption_draft without writing CRDT.
            match mode {
                ReadonlyMode::PageReadonly => v.page_readonly = false,
                ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = false,
            }
            v.focus_caption(bm_id.clone(), None, 1, false, w, cx);
            match mode {
                ReadonlyMode::PageReadonly => v.page_readonly = true,
                ReadonlyMode::EdgelessActiveNoteReadonly => v.edgeless_readonly = true,
            }
            ui::EntityInputHandler::replace_and_mark_text_in_range(v, None, "ime", None, w, cx);
            assert!(v.caption_editor.is_none());
            assert!(v.flow.caption_draft.is_none());
        });

        session.view(|v, _| {
            let snap = v.page_snapshot().unwrap();
            let note = snap.block("note").unwrap();
            let cap = snap
                .block(&bm_id)
                .and_then(|n| blocksuite_editor::overlays::block_caption_text(&n.content))
                .unwrap_or("");
            assert_eq!(
                v.local_commits(),
                commits_before,
                "{label}: zero CRDT commits"
            );
            assert_eq!(
                note.children.len(),
                blocks_before,
                "{label}: block count unchanged"
            );
            assert_eq!(cap, caption_before, "{label}: caption unchanged");
        });
    }
}

#[test]
fn title_down_arrow_on_readonly_page_without_body_block_writes_zero_crdt() {
    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Page,
            page_readonly: true,
            ..Default::default()
        },
    );
    let doc = make_pdf_doc(true);
    session.view(|v, cx| v.set_document(doc, cx));
    session.frame();

    let (root_id, commits_before, note_children_before) = session.view(|v, _| {
        let snap = v.page_snapshot().unwrap();
        let root_id = snap.root.as_ref().unwrap().id.clone();
        let note_children = snap.block("note").unwrap().children.len();
        (root_id, v.local_commits(), note_children)
    });

    with_window(&session, |v, w, cx| {
        v.change_selection(DocumentSelection::caret(DocPoint::new(&root_id, 0)), w, cx);
        let ev = key_event("down", Modifiers::default());
        v.editor_key_down(&ev, w, cx);
    });
    session.frame();

    session.view(|v, _| {
        let snap = v.page_snapshot().unwrap();
        assert_eq!(v.local_commits(), commits_before);
        assert_eq!(
            snap.block("note").unwrap().children.len(),
            note_children_before
        );
    });
}

#[test]
fn readonly_database_inline_search_typing_survives_caption_editor_guard() {
    use blocksuite_playground_doc::schema::{DatabaseColumnSpec, DatabaseSpec, ParagraphType};
    use serde_json::json;

    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Page,
            page_readonly: true,
            ..Default::default()
        },
    );
    let mut doc = make_pdf_doc(true);
    let db_id = "db-search-ro".to_string();
    {
        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Tasks".into(),
                columns: vec![DatabaseColumnSpec {
                    id: "col-title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                }],
                views: Vec::new(),
                cells: Default::default(),
            }),
            Some("note"),
            None,
            10,
        )
        .unwrap();
        page.add_block(
            "row-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "alpha".into(),
            },
            Some(&db_id),
            None,
            11,
        )
        .unwrap();
    }
    session.view(|v, cx| v.set_document(doc, cx));
    session.frame();

    with_window(&session, |v, w, cx| {
        v.page_readonly = false;
        v.flow.database_state.authoring_mut(&db_id).search_open = true;
        v.sync_database_authoring_input(Some(w), cx);
        v.page_readonly = true;
        assert!(v.caption_editor.is_none());
        assert!(
            v.database_input
                .as_ref()
                .is_some_and(|i| i.target.is_inline_search()),
            "inline search input must stay open when page transitions to readonly"
        );
        ui::EntityInputHandler::replace_text_in_range(v, None, "alpha", w, cx);
        ui::EntityInputHandler::unmark_text(v, w, cx);
        assert!(
            v.database_input
                .as_ref()
                .is_some_and(|i| i.target.is_inline_search()),
            "typing into readonly database search must not be dismissed by caption_editor_edit"
        );
        assert_eq!(
            v.flow.database_state.state_for(&db_id).search_query,
            "alpha"
        );
    });
}
