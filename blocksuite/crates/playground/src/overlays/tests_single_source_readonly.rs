//! Regression tests for single-source read-only gating across Page and Edgeless modes
//! (RIIR #877, #885, #886, #887, #888, #895, #896, #897).

use std::{cell::Cell, rc::Rc};

use blocksuite_editor::editor_session::{DocPoint, DocumentSelection};
use blocksuite_playground_doc::{
    read::ExternalEmbedKind,
    schema::{BlockSpec, ParagraphType},
};
use ui::{ClipboardItem, EntityInputHandler};

use crate::{FormFactor, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions};

use super::{
    AttachmentToolbarAction, BlockMenuAction, BookmarkCardStyle, BookmarkToolbarAction,
    CalloutAction, EmbedToolbarAction, OverlayEvent,
    tests_pdf_viewer::{make_pdf_doc, open},
};

#[test]
fn edgeless_readonly_active_note_blocks_mutations_and_keeps_copy() {
    // Specifically set `page_readonly: false, edgeless_readonly: true` to catch any site
    // that checked `mode == Page && page_readonly` instead of `active_mode_readonly()`.
    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            page_readonly: false,
            edgeless_readonly: true,
            ..Default::default()
        },
    );
    let mut doc = make_pdf_doc(true);
    let (p_id, callout_id, bm_id, embed_id) = {
        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
        let p_id = "p-ro".to_string();
        page.add_block(
            &p_id,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Readonly note text".into(),
            },
            Some("note"),
            None,
            10,
        )
        .unwrap();
        let callout_id = "co-ro".to_string();
        page.add_block(
            &callout_id,
            BlockSpec::Callout {
                icon: "💡".into(),
                background_color: None,
            },
            Some("note"),
            None,
            11,
        )
        .unwrap();
        let bm_id = "bm-ro".to_string();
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
        let embed_id = "em-ro".to_string();
        page.add_block(
            &embed_id,
            BlockSpec::ExternalEmbed {
                kind: ExternalEmbedKind::Youtube,
                url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                title: Some("Video".into()),
                description: None,
                html: None,
                caption: String::new(),
            },
            Some("note"),
            None,
            13,
        )
        .unwrap();
        (p_id, callout_id, bm_id, embed_id)
    };
    session.view(|v, cx| v.set_document(doc, cx));
    session.frame();

    let picker_calls = Rc::new(Cell::new(0));
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                assert!(v.active_mode_readonly());
                v.set_attachment_picker(Some({
                    let picker_calls = picker_calls.clone();
                    Rc::new(move || picker_calls.set(picker_calls.get() + 1))
                }));
                v.edgeless.authoring.inline_edit =
                    Some(crate::edgeless::EdgelessInlineEdit::SpatialBlock {
                        block_id: "note".into(),
                        is_note: true,
                        created_new: false,
                    });
                v.editor.selection = Some(DocumentSelection {
                    anchor: DocPoint::new(&p_id, 0),
                    focus: DocPoint::new(&p_id, 8),
                });
                let text_before = v.block_text(&p_id).unwrap().to_owned();
                let count_before = v.page_snapshot().unwrap().block_count();

                // Typing, backspace, enter, indent, paste, block delete, and block menu writes
                // must all be blocked when `edgeless_readonly` is true.
                v.replace_text_in_range(None, "MUTATED", w, cx);
                let _ = v.edit_key("backspace", false, w, cx);
                let _ = v.edit_key("enter", false, w, cx);
                let _ = v.edit_key("tab", false, w, cx);
                v.paste_body_clipboard_item(&ClipboardItem::new_string("PASTED".into()), w, cx);
                let _ = v.delete_blocks_by_ids(std::slice::from_ref(&p_id), w, cx);
                let _ = v.execute_block_menu_action(&p_id, BlockMenuAction::Delete, w, cx);
                let _ = v.execute_block_menu_action(&p_id, BlockMenuAction::Duplicate, w, cx);

                assert_eq!(v.block_text(&p_id), Some(text_before.as_str()));
                assert_eq!(v.page_snapshot().unwrap().block_count(), count_before);

                // Block menu Copy must still succeed in read-only Edgeless mode.
                cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
                let _ = v.execute_block_menu_action(&p_id, BlockMenuAction::Copy, w, cx);
                let copied = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                assert!(
                    copied.contains("Readonly note text"),
                    "Copy must remain allowed in read-only Edgeless, got: {copied:?}"
                );

                // Attachment toolbar mutations (`CardView`, `EmbedView`, `Replace`, `Caption`)
                // must all be blocked.
                let embed_before = v
                    .page_snapshot()
                    .unwrap()
                    .block("b-pdf")
                    .unwrap()
                    .content
                    .clone();
                for action in [
                    AttachmentToolbarAction::CardView,
                    AttachmentToolbarAction::EmbedView,
                    AttachmentToolbarAction::Replace,
                    AttachmentToolbarAction::Caption,
                ] {
                    v.dispatch_overlay(
                        OverlayEvent::AttachmentToolbarAction {
                            block_id: "b-pdf".into(),
                            action,
                        },
                        w,
                        cx,
                    );
                }
                assert_eq!(
                    picker_calls.get(),
                    0,
                    "Replace must not open picker in readonly"
                );
                assert!(
                    v.caption_editor.is_none(),
                    "Caption must not open in readonly"
                );
                assert_eq!(
                    v.page_snapshot().unwrap().block("b-pdf").unwrap().content,
                    embed_before
                );

                // Callout / Bookmark / Embed toolbar mutations (RIIR #896) must all be blocked.
                v.dispatch_overlay(
                    OverlayEvent::CalloutAction {
                        block_id: callout_id.clone(),
                        action: CalloutAction::Delete,
                    },
                    w,
                    cx,
                );
                for action in [
                    BookmarkToolbarAction::Edit,
                    BookmarkToolbarAction::Caption,
                    BookmarkToolbarAction::SetStyle(BookmarkCardStyle::Vertical),
                    BookmarkToolbarAction::ConvertToInline,
                    BookmarkToolbarAction::Duplicate,
                    BookmarkToolbarAction::Delete,
                ] {
                    v.dispatch_overlay(
                        OverlayEvent::BookmarkToolbarAction {
                            block_id: bm_id.clone(),
                            action,
                        },
                        w,
                        cx,
                    );
                }
                for action in [
                    EmbedToolbarAction::Caption,
                    EmbedToolbarAction::SetStyle(BookmarkCardStyle::Vertical),
                    EmbedToolbarAction::ConvertToInline,
                    EmbedToolbarAction::Duplicate,
                    EmbedToolbarAction::Delete,
                ] {
                    v.dispatch_overlay(
                        OverlayEvent::EmbedToolbarAction {
                            block_id: embed_id.clone(),
                            action,
                        },
                        w,
                        cx,
                    );
                }
                let snap_after = v.page_snapshot().unwrap();
                assert!(snap_after.block(&callout_id).is_some());
                assert!(snap_after.block(&bm_id).is_some());
                assert!(snap_after.block(&embed_id).is_some());
                assert_eq!(snap_after.block_count(), count_before);
                assert!(v.caption_editor.is_none());
                assert!(v.overlays.bookmark_prompt().is_none());
            })
            .unwrap();
    });
}

#[test]
fn touch_selection_menu_readonly_hides_cut_paste_and_keeps_copy_and_select_all() {
    for (label, mode, page_readonly, edgeless_readonly, ro_target, expect_readonly) in [
        (
            "page-writable",
            PlaygroundMode::Page,
            false,
            false,
            false,
            false,
        ),
        (
            "page-readonly",
            PlaygroundMode::Page,
            true,
            false,
            false,
            true,
        ),
        (
            "edgeless-readonly",
            PlaygroundMode::Edgeless,
            false,
            true,
            false,
            true,
        ),
        (
            "edgeless-readonly-target",
            PlaygroundMode::Edgeless,
            false,
            false,
            true,
            true,
        ),
    ] {
        let session = open(
            390,
            844,
            PlaygroundOptions {
                form_factor: FormFactor::Phone,
                mode,
                page_readonly,
                edgeless_readonly,
                ..Default::default()
            },
        );
        session.view(|v, cx| v.set_document(make_pdf_doc(false), cx));
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| {
                    if mode == PlaygroundMode::Edgeless {
                        if ro_target {
                            v.edgeless_readonly_selection_target = Some(("note".into(), true));
                        } else {
                            v.edgeless.authoring.inline_edit =
                                Some(crate::edgeless::EdgelessInlineEdit::SpatialBlock {
                                    block_id: "note".into(),
                                    is_note: true,
                                    created_new: false,
                                });
                        }
                    }
                    v.native_selection_ui = false;
                    v.editor.selection = Some(DocumentSelection {
                        anchor: DocPoint::new("p-1", 0),
                        focus: DocPoint::new("p-1", 4),
                    });
                    v.touch_selection_menu_open = true;
                    cx.notify();
                })
                .unwrap();
        });
        let snap = session.frame();
        assert!(
            snap.elements.contains_key("overlay.touch_selection_menu"),
            "{label}: touch selection menu must render"
        );
        assert!(
            snap.elements
                .contains_key("overlay.touch_selection_menu.copy"),
            "{label}: Copy must always be present"
        );
        assert!(
            snap.elements
                .contains_key("overlay.touch_selection_menu.select_all"),
            "{label}: Select All must always be present"
        );
        assert_eq!(
            snap.elements
                .contains_key("overlay.touch_selection_menu.cut"),
            !expect_readonly,
            "{label}: Cut visibility mismatch"
        );
        assert_eq!(
            snap.elements
                .contains_key("overlay.touch_selection_menu.paste"),
            !expect_readonly,
            "{label}: Paste visibility mismatch"
        );
    }
}

#[test]
fn readonly_blocks_linked_doc_menu_and_date_picker_actions() {
    use blocksuite_editor::overlays::{EquationTarget, OverlayEvent};

    for (label, mode, page_readonly, edgeless_readonly) in [
        ("page-readonly", PlaygroundMode::Page, true, false),
        ("edgeless-readonly", PlaygroundMode::Edgeless, false, true),
    ] {
        let session = open(
            900,
            700,
            PlaygroundOptions {
                mode,
                page_readonly,
                edgeless_readonly,
                ..Default::default()
            },
        );
        session.view(|v, cx| v.set_document(make_pdf_doc(false), cx));
        session.frame();

        let rev_before = session.view(|v, _| v.page().unwrap().revision());
        let docs_before = session.view(|v, _| {
            v.doc_directory()
                .query_linked_docs(&crate::directory::DocQueryRequest::new("", 100))
                .unwrap()
                .items
                .len()
        });
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.open_typed_linked_doc_menu("p-1".into(), 0, cx);
                    assert!(
                        v.overlays.linked_doc_menu().is_none(),
                        "{label}: typed @ must not open linked doc menu in readonly"
                    );
                    v.dispatch_overlay(
                        OverlayEvent::OpenLinkedDocMenu {
                            block_id: "p-1".into(),
                            query: "New Page".into(),
                        },
                        w,
                        cx,
                    );
                    assert!(
                        v.overlays.linked_doc_menu().is_none(),
                        "{label}: OpenLinkedDocMenu must not open in readonly"
                    );
                    v.dispatch_overlay(
                        OverlayEvent::CreateLinkedDoc {
                            block_id: "p-1".into(),
                            title: "Should Not Exist".into(),
                            mode: crate::directory::EditorDocMode::Page,
                            intent_id: Some("ro-intent-1".into()),
                        },
                        w,
                        cx,
                    );
                    v.dispatch_overlay(OverlayEvent::LinkedDocSelect(0), w, cx);
                    v.dispatch_overlay(OverlayEvent::LinkedDocPickDate(20_788), w, cx);
                    // P1-3: OpenEquationEditor / OpenBookmarkPrompt must also be blocked even
                    // when `active_overlay_target()` is None (e.g. Edgeless without active note).
                    v.dispatch_overlay(
                        OverlayEvent::OpenEquationEditor {
                            target: EquationTarget::Block {
                                block_id: "p-1".into(),
                            },
                            initial: "x^2".into(),
                        },
                        w,
                        cx,
                    );
                    assert!(
                        v.overlays.equation_editor().is_none(),
                        "{label}: OpenEquationEditor must not open in readonly"
                    );
                    v.dispatch_overlay(
                        OverlayEvent::OpenBookmarkPrompt {
                            block_id: "p-1".into(),
                        },
                        w,
                        cx,
                    );
                    assert!(
                        v.overlays.bookmark_prompt().is_none(),
                        "{label}: OpenBookmarkPrompt must not open in readonly"
                    );
                })
                .unwrap();
        });
        assert_eq!(
            session.view(|v, _| v.page().unwrap().revision()),
            rev_before,
            "{label}: readonly linked-doc/equation/bookmark events must write zero edits"
        );
        assert_eq!(
            session.view(|v, _| {
                v.doc_directory()
                    .query_linked_docs(&crate::directory::DocQueryRequest::new("", 100))
                    .unwrap()
                    .items
                    .len()
            }),
            docs_before,
            "{label}: readonly CreateLinkedDoc must create zero documents"
        );
    }

    // Open `@` menu while writable, then flip to readonly: subsequent PickDate / Select
    // must write zero edits and close the menu.
    let session = open(900, 700, PlaygroundOptions::default());
    session.view(|v, cx| v.set_document(make_pdf_doc(false), cx));
    session.frame();
    let rev_before = session.view(|v, _| v.page().unwrap().revision());
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.dispatch_overlay(
                    OverlayEvent::OpenLinkedDocMenu {
                        block_id: "p-1".into(),
                        query: String::new(),
                    },
                    w,
                    cx,
                );
                assert!(v.overlays.linked_doc_menu().is_some());
                v.set_page_readonly(true, cx);
                v.dispatch_overlay(OverlayEvent::LinkedDocPickDate(20_788), w, cx);
                assert!(v.overlays.linked_doc_menu().is_none());
                v.dispatch_overlay(OverlayEvent::LinkedDocSelect(0), w, cx);
                assert!(v.overlays.linked_doc_menu().is_none());
            })
            .unwrap();
    });
    assert_eq!(
        session.view(|v, _| v.page().unwrap().revision()),
        rev_before,
        "flipping to readonly after opening @ menu must prevent all writes"
    );
}

#[test]
fn mobile_toolbar_duplicate_deep_clones_subtrees_and_non_text_blocks_with_readonly_guard() {
    use blocksuite_editor::overlays::KeyboardToolbarAction;
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ListType, ParagraphType},
    };

    let mut doc = make_pdf_doc(false);
    {
        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.add_block(
            "list-parent",
            BlockSpec::List {
                list_type: ListType::Bulleted,
                text: "Parent item".into(),
                checked: false,
                order: None,
            },
            Some("note"),
            None,
            10,
        )
        .unwrap();
        page.add_block(
            "list-child",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Nested child".into(),
            },
            Some("list-parent"),
            None,
            11,
        )
        .unwrap();
        page.add_block(
            "att-1",
            BlockSpec::Attachment {
                name: "spec.pdf".into(),
                size: 2048,
                mime_type: "application/pdf".into(),
                source_id: "blob-pdf-1".into(),
                caption: "Spec attachment".into(),
                embed: false,
            },
            Some("note"),
            None,
            12,
        )
        .unwrap();
    }

    let session = open(
        390,
        844,
        PlaygroundOptions {
            form_factor: FormFactor::Phone,
            ..Default::default()
        },
    );
    session.view(|v, cx| v.set_document(doc, cx));
    session.frame();

    let base_children = session.view(|v, _| {
        v.page_snapshot()
            .unwrap()
            .block("note")
            .unwrap()
            .children
            .clone()
    });
    let base_len = base_children.len();
    let list_idx = base_children
        .iter()
        .position(|b| b.id == "list-parent")
        .expect("list-parent present");

    // 1. Duplicate nested list parent from a non-zero caret offset (`list-parent@4`):
    //    child subtree must be preserved, selection must land on `fresh_id@0` BEFORE `did_edit`
    //    (so an unrelated remote update keeps `fresh_id@0` instead of snapping back to `@4`),
    //    and undo removes the duplicated subtree in 1 step.
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.editor.selection =
                    Some(DocumentSelection::caret(DocPoint::new("list-parent", 4)));
                v.dispatch_overlay(
                    blocksuite_editor::overlays::OverlayEvent::KeyboardToolbar(
                        KeyboardToolbarAction::Duplicate,
                    ),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    session.frame();
    let note_children = session.view(|v, _| {
        v.page_snapshot()
            .unwrap()
            .block("note")
            .unwrap()
            .children
            .clone()
    });
    assert_eq!(note_children.len(), base_len + 1);
    let fresh_list_id = note_children[list_idx + 1].id.clone();
    assert_eq!(
        note_children[list_idx + 1].children.len(),
        1,
        "duplicated list must preserve nested child subtree"
    );
    assert!(matches!(
        &note_children[list_idx + 1].children[0].content,
        BlockContent::Paragraph { text, .. } if text.plain == "Nested child"
    ));
    let expected_sel = Some(DocumentSelection::caret(DocPoint::new(&fresh_list_id, 0)));
    assert_eq!(
        session.view(|v, _| v.editor.selection.clone()),
        expected_sel,
        "mobile duplicate must place caret at fresh_id@0"
    );

    // Single undo removes the entire duplicated subtree.
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                let _ = v.history(false, w, cx);
            })
            .unwrap();
    });
    session.frame();
    assert_eq!(
        session.view(|v, _| v
            .page_snapshot()
            .unwrap()
            .block("note")
            .unwrap()
            .children
            .len()),
        base_len
    );

    // Re-duplicate from `list-parent@4` and apply an unrelated remote CRDT update:
    // relative selection saved by `did_edit` must keep caret at `fresh_id@0` (never `@4`).
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.editor.selection =
                    Some(DocumentSelection::caret(DocPoint::new("list-parent", 4)));
                v.dispatch_overlay(
                    blocksuite_editor::overlays::OverlayEvent::KeyboardToolbar(
                        KeyboardToolbarAction::Duplicate,
                    ),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    session.frame();
    let fresh_list_id_2 = session.view(|v, _| {
        v.page_snapshot().unwrap().block("note").unwrap().children[list_idx + 1]
            .id
            .clone()
    });
    let expected_sel_2 = Some(DocumentSelection::caret(DocPoint::new(&fresh_list_id_2, 0)));
    assert_eq!(
        session.view(|v, _| v.editor.selection.clone()),
        expected_sel_2,
        "re-duplicated list must place caret at fresh_id@0"
    );
    session.view(|v, cx| {
        v.page_mut()
            .unwrap()
            .insert_text("list-child", "prop:text", 0, "!", 20)
            .unwrap();
        v.apply_remote_doc_changed(cx);
    });
    assert_eq!(
        session.view(|v, _| v.editor.selection.clone()),
        expected_sel_2,
        "unrelated remote CRDT update must keep caret at fresh_id@0"
    );
    let len_before_att = session.view(|v, _| {
        v.page_snapshot()
            .unwrap()
            .block("note")
            .unwrap()
            .children
            .len()
    });
    let att_idx_now = session.view(|v, _| {
        v.page_snapshot()
            .unwrap()
            .block("note")
            .unwrap()
            .children
            .iter()
            .position(|b| b.id == "att-1")
            .expect("att-1 present")
    });

    // 2. Duplicate Attachment block: must stay Attachment (never downgraded to empty Paragraph).
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.editor.selection = Some(DocumentSelection::caret(DocPoint::new("att-1", 0)));
                v.dispatch_overlay(
                    blocksuite_editor::overlays::OverlayEvent::KeyboardToolbar(
                        KeyboardToolbarAction::Duplicate,
                    ),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    session.frame();
    let after_att = session.view(|v, _| {
        v.page_snapshot()
            .unwrap()
            .block("note")
            .unwrap()
            .children
            .clone()
    });
    assert_eq!(after_att.len(), len_before_att + 1);
    assert!(
        matches!(
            &after_att[att_idx_now + 1].content,
            BlockContent::Attachment { name, source_id, .. }
                if name == "spec.pdf" && source_id == "blob-pdf-1"
        ),
        "duplicated Attachment must preserve flavour & props, got {:?}",
        after_att[att_idx_now + 1].content
    );

    // 3. Readonly mode blocks Mobile Toolbar Duplicate.
    let rev_before = session.view(|v, _| v.page().unwrap().revision());
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.set_page_readonly(true, cx);
                v.editor.selection = Some(DocumentSelection::caret(DocPoint::new("att-1", 0)));
                v.dispatch_overlay(
                    blocksuite_editor::overlays::OverlayEvent::KeyboardToolbar(
                        KeyboardToolbarAction::Duplicate,
                    ),
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    assert_eq!(
        session.view(|v, _| v.page().unwrap().revision()),
        rev_before,
        "readonly mobile Duplicate must not mutate document"
    );
}
