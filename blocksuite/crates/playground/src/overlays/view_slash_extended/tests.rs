use blocksuite_playground_doc::schema::{BlockSpec, SurfaceElementSpec};

use crate::{
    FormFactor, PlaygroundOptions, PlaygroundView,
    overlays::{
        ActiveSelection, DocEdit, KeyboardToolbarAction, LinkedDocSource, OverlayEvent,
        SlashEmbedKind,
        tests::{Session, element, open_with_options},
    },
};

const SURFACE: &str = "showcase-surface";
const ANCHOR: &str = "showcase-intro";

fn seed_targets(view: &mut PlaygroundView) {
    let page = view.page_mut().unwrap();
    page.delete_block_subtree(SURFACE, "showcase-frame", 1)
        .unwrap();
    page.remove_surface_element(SURFACE, "workflow", 2).unwrap();
    for id in ["B", "A"] {
        page.add_block(
            id,
            BlockSpec::Frame {
                title: format!("Set {id}"),
                xywh: None,
                presentation_index: Some("a1".into()),
            },
            Some(SURFACE),
            Some(0),
            3,
        )
        .unwrap();
    }
    for (id, index, title) in [("10", "a1", "Set X"), ("2", "a0", "Set Y")] {
        page.add_surface_element(
            SURFACE,
            id,
            index,
            SurfaceElementSpec::Group {
                seed: 1,
                title: title.into(),
                children: vec![],
            },
            4,
        )
        .unwrap();
    }
    view.refresh_document();
}

fn save_image(session: &Session, name: &str) {
    let Some(dir) = std::env::var_os("SURFACE_REF_EVIDENCE_DIR") else {
        return;
    };
    let dir = std::path::Path::new(&dir);
    std::fs::create_dir_all(dir).unwrap();
    session.app.update(|cx| {
        session
            .window
            .update(cx, |_, window, _| {
                window
                    .render_to_image()
                    .unwrap()
                    .save(dir.join(name))
                    .unwrap()
            })
            .unwrap();
    });
}

#[test]
fn surface_ref_menu_rows_follow_registration_and_refresh_after_rename() {
    let desktop = open_with_options(1280, 800, PlaygroundOptions::default());
    desktop.view(|view, cx| {
        seed_targets(view);
        cx.notify();
    });
    desktop.overlay(OverlayEvent::OpenSlashMenu {
        block_id: ANCHOR.into(),
        utf16_offset: 0,
    });
    desktop.overlay(OverlayEvent::SetSlashQuery {
        query: "Set".into(),
        in_document: false,
    });
    let frame = desktop.settle();
    save_image(&desktop, "desktop-slash.png");
    let row = |id| {
        element(&frame, &format!("overlay.slash_menu.item.{id}"))
            .bounds
            .y
    };
    assert!(row("frame_B") < row("frame_A"));
    assert!(row("group_10") < row("group_2"));

    let phone = open_with_options(
        390,
        844,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
    );
    phone.view(|view, cx| {
        seed_targets(view);
        cx.notify();
    });
    phone.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
        ANCHOR, 0,
    ))));
    phone.overlay(OverlayEvent::KeyboardToolbar(
        KeyboardToolbarAction::ToggleMorePanel,
    ));
    let id = |key| format!("overlay.keyboard_toolbar.panel.doc_group_frame.{key}");
    let frame = (0..40)
        .find_map(|_| {
            let frame = phone.frame();
            if frame.elements.contains_key(&id("frame_B")) {
                Some(frame)
            } else {
                phone.overlay(OverlayEvent::KeyboardToolbarPanelScroll(-30.0));
                None
            }
        })
        .expect("document reference tiles are visible");
    save_image(&phone, "mobile-more.png");
    let tile = |key| element(&frame, &id(key)).bounds.x;
    assert!(tile("frame_B") < tile("frame_A"));
    assert!(tile("group_10") < tile("group_2"));

    phone.view(|view, cx| {
        view.page_mut()
            .unwrap()
            .set_surface_element_text(SURFACE, "10", "title", "Renamed", 10)
            .unwrap();
        view.refresh_document();
        cx.notify();
    });
    let renamed = phone.frame();
    assert_eq!(
        element(&renamed, &id("group_10")).text.as_deref(),
        Some("Group: Renamed")
    );
}

#[test]
fn locked_note_blocks_slash_linked_doc_prompts_and_context_paste() {
    use crate::editor_session::{DocPoint, DocumentSelection};
    use blocksuite_editor::overlays::{EquationTarget, SlashCommand};

    let session = open_with_options(1280, 800, PlaygroundOptions::default());
    let locked_note_id = session.view(|view, cx| {
        let note_id = view
            .page_snapshot()
            .unwrap()
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|b| b.flavour == "affine:note")
            .unwrap()
            .id
            .clone();
        view.page_mut()
            .unwrap()
            .set_block_prop(
                &note_id,
                "prop:lockedBySelf",
                y_octo::SessionValue::Any(y_octo::Any::True),
                10,
            )
            .unwrap();
        view.refresh_document();
        cx.notify();
        note_id
    });
    session.frame();

    let rev_before = session.view(|view, _| view.doc_revision());
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                assert!(v.is_block_write_blocked(ANCHOR));
                // 1. Regular and extended slash commands do not write to a locked note child.
                v.run_slash_command(ANCHOR, SlashCommand::Divider, false, w, cx)
                    .unwrap();
                v.run_extended_slash_command(ANCHOR, SlashCommand::Callout, false, w, cx)
                    .unwrap();
                // 2. `@` linked-doc menu, chip/mention insertion, and bookmark/equation prompts are blocked.
                v.dispatch_overlay(
                    OverlayEvent::OpenLinkedDocMenu {
                        block_id: ANCHOR.into(),
                        query: String::new(),
                    },
                    w,
                    cx,
                );
                assert!(v.overlays().linked_doc_menu().is_none());
                assert!(
                    !v.insert_linked_doc_chips(ANCHOR, None, 0, 0, &["target-doc"], w, cx)
                        .unwrap(),
                    "insert_linked_doc_chips on locked block must return Ok(false)"
                );
                assert!(
                    !v.insert_linked_doc_mention(ANCHOR, None, 0, 0, "member-1", w, cx)
                        .unwrap()
                );
                // 2b. CreateLinkedDoc on locked block must not create an orphan document.
                let docs_before = v
                    .doc_directory()
                    .query_linked_docs(&crate::directory::DocQueryRequest::new("", 100))
                    .map(|p| p.items.len())
                    .unwrap_or(0);
                v.dispatch_overlay(
                    OverlayEvent::CreateLinkedDoc {
                        block_id: ANCHOR.into(),
                        title: "OrphanFromLocked".into(),
                        mode: crate::directory::EditorDocMode::Page,
                        intent_id: Some("locked-intent-1".into()),
                    },
                    w,
                    cx,
                );
                let docs_after = v
                    .doc_directory()
                    .query_linked_docs(&crate::directory::DocQueryRequest::new("", 100))
                    .map(|p| p.items.len())
                    .unwrap_or(0);
                assert_eq!(
                    docs_before, docs_after,
                    "CreateLinkedDoc on locked block must not create an orphan document"
                );
                // 2c. insert_embed_after_block and delayed DocEdit::Equation / Align are blocked.
                v.insert_embed_after_block(
                    ANCHOR,
                    SlashEmbedKind::Github,
                    "https://github.com/toeverything/AFFiNE".into(),
                    false,
                    w,
                    cx,
                )
                .unwrap();
                v.run_overlay_edit(
                    DocEdit::Equation {
                        target: EquationTarget::Inline {
                            block_id: ANCHOR.into(),
                            utf16_offset: 0,
                        },
                        latex: "x^2".into(),
                    },
                    w,
                    cx,
                )
                .unwrap();
                v.dispatch_overlay(
                    OverlayEvent::OpenBookmarkPrompt {
                        block_id: ANCHOR.into(),
                    },
                    w,
                    cx,
                );
                assert!(v.overlays().bookmark_prompt().is_none());
                v.dispatch_overlay(
                    OverlayEvent::OpenEquationEditor {
                        target: EquationTarget::Inline {
                            block_id: ANCHOR.into(),
                            utf16_offset: 0,
                        },
                        initial: String::new(),
                    },
                    w,
                    cx,
                );
                assert!(v.overlays().equation_editor().is_none());
                // 3. Context paste target & menu display state are disabled on locked note child.
                v.editor.selection = Some(DocumentSelection::caret(DocPoint::new(ANCHOR, 0)));
                v.run_overlay_edit(
                    DocEdit::Align(blocksuite_playground_doc::read::TextAlign::Center),
                    w,
                    cx,
                )
                .unwrap();
                let target = v.capture_context_target().expect("context target");
                assert!(!v.can_execute_paste_on_target(&target));
                // 3b. BlockSelection on unlocked page root containing locked note blocks paste.
                let root_id = v.page_snapshot().unwrap().root.as_ref().unwrap().id.clone();
                v.editor.selection = None;
                v.editor.block_selection = vec![root_id];
                let parent_target = v.capture_context_target().expect("parent block target");
                assert!(
                    !v.can_execute_paste_on_target(&parent_target),
                    "unlocked parent containing locked subtree must block context paste"
                );
                v.editor.block_selection.clear();
                // 3c. Right-clicking locked anchor resolves context menu with can_cut/can_paste false.
                let layout = v.flow_layout().expect("page flow layout must be ready");
                let blk = layout
                    .block(ANCHOR)
                    .expect("anchor block must exist in layout");
                let (origin, canvas_size) = v.canvas_rect(w);
                let geom = v.current_page_geometry(f32::from(canvas_size.width));
                let sx = f32::from(origin.x) + geom.column_x + blk.x + 8.0;
                let sy = f32::from(origin.y) + blk.y + 8.0;
                let resolved = v
                    .resolve_context_menu_at(sx, sy, w, cx)
                    .expect("context menu must resolve on locked anchor");
                assert!(!resolved.can_cut, "locked block must disable context cut");
                assert!(
                    !resolved.can_paste,
                    "locked block must disable context paste"
                );
            })
            .unwrap();
    });
    assert_eq!(
        session.view(|view, _| view.doc_revision()),
        rev_before,
        "locked note {locked_note_id} must reject all overlay write entry points"
    );
}

#[test]
fn locked_descendant_blocks_table_conversion_linked_doc_and_preserves_stale_embed_anchor() {
    use blocksuite_playground_doc::schema::ParagraphType;
    use y_octo::{Any, SessionValue};

    let session = open_with_options(1280, 800, PlaygroundOptions::default());
    // Seed unlocked parent paragraph D with locked child paragraph E under the page's note.
    let (note_id, parent_d, locked_e, empty_anchor) = session.view(|view, cx| {
        let note_id = view
            .page_snapshot()
            .unwrap()
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|b| b.flavour == "affine:note")
            .unwrap()
            .id
            .clone();
        let parent_d = "w25f-parent-d".to_string();
        let locked_e = "w25f-locked-e".to_string();
        let empty_anchor = "w25f-empty-anchor".to_string();
        let page = view.page_mut().unwrap();
        page.add_block(
            &parent_d,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Unlocked parent".into(),
            },
            Some(&note_id),
            None,
            10,
        )
        .unwrap();
        page.add_block(
            &locked_e,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Locked child".into(),
            },
            Some(&parent_d),
            None,
            11,
        )
        .unwrap();
        page.set_block_prop(
            &locked_e,
            "prop:lockedBySelf",
            SessionValue::Any(Any::True),
            12,
        )
        .unwrap();
        page.add_block(
            &empty_anchor,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Collaborator wrote this".into(),
            },
            Some(&note_id),
            None,
            13,
        )
        .unwrap();
        view.refresh_document();
        cx.notify();
        (note_id, parent_d, locked_e, empty_anchor)
    });
    session.frame();

    // 1. CreateTableFromSelection on unlocked parent D containing locked child E must be rejected.
    let rev_before = session.view(|v, _| v.doc_revision());
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.editor.selection = None;
                v.editor.block_selection = vec![parent_d.clone()];
                let snap = v.page_snapshot().unwrap();
                assert!(
                    !v.can_convert_to_database(snap, &v.editor.block_selection),
                    "can_convert_to_database must reject unlocked parent with locked descendant"
                );
                v.run_overlay_edit(DocEdit::CreateTableFromSelection, w, cx)
                    .unwrap();
                v.editor.block_selection.clear();
            })
            .unwrap();
    });
    assert_eq!(
        session.view(|v, _| v.doc_revision()),
        rev_before,
        "CreateTableFromSelection must not reparent locked descendant"
    );

    // 2. CreateLinkedDoc on unlocked Note containing locked descendant E must create 0 orphan docs.
    let docs_before = session.view(|v, _| {
        v.doc_directory()
            .query_linked_docs(&crate::directory::DocQueryRequest::new("", 100))
            .map(|p| p.items.len())
            .unwrap_or(0)
    });
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.run_overlay_edit(
                    DocEdit::CreateLinkedDoc {
                        source: LinkedDocSource::Note(note_id.clone()),
                        title: "ShouldNotExist".into(),
                    },
                    w,
                    cx,
                )
                .unwrap();
                v.edgeless_move_note_into_linked_doc(&note_id, "ShouldNotExistDirect", cx);
            })
            .unwrap();
    });
    let docs_after = session.view(|v, _| {
        v.doc_directory()
            .query_linked_docs(&crate::directory::DocQueryRequest::new("", 100))
            .map(|p| p.items.len())
            .unwrap_or(0)
    });
    assert_eq!(
        docs_before, docs_after,
        "CreateLinkedDoc on Note with locked descendant must create 0 orphan docs"
    );
    assert_eq!(
        session.view(|v, _| v.doc_revision()),
        rev_before,
        "CreateLinkedDoc on Note with locked descendant must not mutate source doc"
    );

    // 3. Delayed insert_embed_after_block(remove_empty_block=true) must recompute emptiness from
    //    latest snapshot: preserve collaborator text on empty_anchor AND preserve locked child E
    //    under parent_d (even if parent_d's text were cleared).
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.insert_embed_after_block(
                    &empty_anchor,
                    SlashEmbedKind::Github,
                    "https://github.com/toeverything/AFFiNE".into(),
                    true,
                    w,
                    cx,
                )
                .unwrap();
                v.insert_embed_after_block(
                    &parent_d,
                    SlashEmbedKind::Github,
                    "https://github.com/toeverything/AFFiNE/pulls".into(),
                    true,
                    w,
                    cx,
                )
                .unwrap();
            })
            .unwrap();
    });
    session.view(|v, _| {
        let snap = v.page_snapshot().unwrap();
        assert!(
            snap.block(&empty_anchor).is_some(),
            "stale remove_empty_block must not delete block with collaborator text"
        );
        assert!(
            snap.block(&parent_d).is_some() && snap.block(&locked_e).is_some(),
            "stale remove_empty_block must not delete parent or locked descendant"
        );
    });
}
