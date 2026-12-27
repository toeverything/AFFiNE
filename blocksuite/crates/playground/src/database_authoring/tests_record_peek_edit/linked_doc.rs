use super::*;

fn open_first_row(f: &Fixture) {
    f.update(|v, window, cx| {
        let hit = blocksuite_editor::database::DatabaseAuthoringHit {
            rect: blocksuite_editor::block_flow::FlowRect::new(0.0, 0.0, 40.0, 24.0),
            kind: DatabaseAuthoringHitKind::OpenRowPeek {
                row_id: "r1".into(),
            },
            scrolls_x: false,
        };
        assert!(v.dispatch_database_authoring_hit(&f.db_id, &hit, 0.0, Some(window), cx));
    });
}

#[test]
fn desktop_record_peek_chrome_min_height_and_row_navigation() {
    let f = Fixture::open();
    f.click(f.capsule, 1);
    let snap = f.snapshot();
    assert!(
        !snap
            .elements
            .contains_key("overlay.database_record_sheet.header"),
        "desktop RecordPeek must not show the mobile Record header"
    );
    let peek = snap.elements["overlay.database_record_sheet"].bounds;
    let close = snap.elements["overlay.database_record_sheet.close"].bounds;
    assert!(
        peek.height >= 360.0,
        "desktop RecordPeek must meet minimum height, got {}",
        peek.height
    );
    assert!(
        close.x >= peek.x + peek.width,
        "desktop RecordPeek close button must sit outside the modal card: close={close:?}, peek={peek:?}"
    );
    assert!(
        close.x + close.width <= 1280.0,
        "desktop RecordPeek outside close button must stay inside viewport: {close:?}"
    );
    let prompt = &snap.elements["overlay.database_record_sheet.create_linked_doc"];
    assert_eq!(
        prompt.text.as_deref(),
        Some("Click to create a linked doc in center peek.")
    );
    for (button, row) in [("next", "r2"), ("previous", "r1")] {
        let center = f
            .snapshot_bounds(&format!("overlay.database_record_sheet.{button}"))
            .unwrap()
            .center();
        f.click(center, 1);
        assert_eq!(
            f.update(|v, _, _| v.database_record_sheet().unwrap().row_id.clone()),
            row
        );
    }
}

#[test]
fn desktop_record_peek_creates_linked_doc_with_one_step_undo_and_host_callback() {
    for use_host_handler in [true, false] {
        let f = Fixture::open();
        let opened: std::rc::Rc<std::cell::RefCell<Vec<crate::overlays::OpenDocRequest>>> =
            std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        if use_host_handler {
            let log = opened.clone();
            f.update(|v, _, _| {
                v.set_open_doc_handler(move |req, _, _| {
                    log.borrow_mut().push(req);
                });
            });
        }
        f.click(f.capsule, 1);
        let prompt = f
            .snapshot_bounds("overlay.database_record_sheet.create_linked_doc")
            .expect("plain-text row shows create linked doc prompt")
            .center();
        f.click(prompt, 1);
        assert!(
            !f.sheet_open(),
            "creating a linked doc closes the record peek"
        );
        if use_host_handler {
            let new_doc_id = {
                let reqs = opened.borrow();
                assert_eq!(reqs.len(), 1);
                assert_eq!(
                    reqs[0].open_mode,
                    crate::overlays::ReferenceOpenMode::CenterPeek
                );
                reqs[0].doc_id.clone()
            };
            let (title_delta, row_children_empty, resolved) = f.update(|v, _, _| {
                let snap = v.snapshot.as_ref().unwrap();
                let row_node = snap.block("r1").unwrap();
                let blocksuite_playground_doc::read::BlockContent::Database(db) =
                    &snap.block(&f.db_id).unwrap().content
                else {
                    panic!("expected database");
                };
                let row = db.rows.iter().find(|r| r.row_id == "r1").unwrap();
                (
                    row.title.delta.clone(),
                    row_node.children.is_empty(),
                    crate::database::resolve_rich_text_plain(&row.title, &v.page_titles),
                )
            });
            assert!(row_children_empty, "must never write children under row");
            assert_eq!(resolved, "@Ship Wiring");
            assert!(title_delta.iter().any(|op| matches!(
                op,
                y_octo::TextDeltaOp::Insert { format: Some(attrs), .. }
                    if matches!(
                        attrs.get("reference"),
                        Some(y_octo::Any::Object(obj))
                            if matches!(obj.get("type"), Some(y_octo::Any::String(t)) if t == "LinkedPage")
                                && matches!(obj.get("pageId"), Some(y_octo::Any::String(id)) if id == &new_doc_id)
                    )
            )));
            // Re-opening via OpenRowPeek directly opens the linked doc in CenterPeek (matching
            // BlockSuite 0.27.5 `database-block.ts:476-481`), without opening RecordPeek.
            open_first_row(&f);
            assert!(
                !f.sheet_open(),
                "OpenRowPeek on a single-linked-doc row opens CenterPeek directly"
            );
            assert_eq!(opened.borrow().len(), 2);
            assert_eq!(opened.borrow()[1].doc_id, new_doc_id);
            assert_eq!(opened.borrow()[1].mode, None);
            assert_eq!(
                opened.borrow()[1].open_mode,
                crate::overlays::ReferenceOpenMode::CenterPeek
            );
            // Navigating into the linked row via ↑/↓ keeps the property view and hides the CTA.
            f.update(|v, _, cx| v.open_database_record_sheet(&f.db_id, "r2", cx));
            f.tick();
            let prev = f
                .snapshot_bounds("overlay.database_record_sheet.previous")
                .unwrap()
                .center();
            f.click(prev, 1);
            assert_eq!(
                f.update(|v, _, _| v.database_record_sheet().unwrap().row_id.clone()),
                "r1"
            );
            assert!(
                f.snapshot_bounds("overlay.database_record_sheet.create_linked_doc")
                    .is_none(),
                "linked row must not show create linked doc prompt"
            );
            f.key("escape");
            // One undo restores the original plain-text row title.
            f.undo_once();
            assert_eq!(f.r1_title(), "Ship Wiring");
            f.update(|v, _, cx| v.open_database_record_sheet(&f.db_id, "r1", cx));
            f.tick();
            assert!(
                f.snapshot_bounds("overlay.database_record_sheet.create_linked_doc")
                    .is_some(),
                "undo restores plain-text row and its create linked doc prompt"
            );
        } else {
            // Standalone Playground fallback switches to the newly created document.
            let active = f.update(|v, _, _| v.active_doc_id().map(str::to_string));
            assert_ne!(active.as_deref(), Some(HOME_PAGE_ID));
        }
    }
}

fn link_first_row(f: &Fixture, doc_id: &str) {
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    let title_len = f.r1_title().encode_utf16().count() as u64;
    f.update(|v, _, cx| {
        let attrs = TextAttributes::from([(
            "reference".into(),
            Any::Object(Box::new(
                [
                    ("type".into(), Any::String("LinkedPage".into())),
                    ("pageId".into(), Any::String(doc_id.into())),
                ]
                .into_iter()
                .collect(),
            )),
        )]);
        v.edit_page(cx, |page| {
            page.apply_text_delta(
                "r1",
                "prop:text",
                &[
                    TextDeltaOp::Delete { delete: title_len },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(attrs),
                    },
                ],
                100,
            )?;
            Ok(())
        })
        .unwrap();
        let db = v.database_snapshot_data(&f.db_id).unwrap();
        let row = db.rows.iter().find(|row| row.row_id == "r1").unwrap();
        assert_eq!(
            crate::overlays::single_linked_doc_id(&row.title).as_deref(),
            Some(doc_id)
        );
    });
}

fn assert_first_row_sheet(f: &Fixture) {
    f.update(|v, _, _| {
        let sheet = v.database_record_sheet().unwrap();
        assert_eq!(sheet.block_id, f.db_id);
        assert_eq!(sheet.row_id, "r1");
    });
}

#[test]
fn desktop_open_row_peek_uses_record_sheet_when_link_target_is_missing() {
    let f = Fixture::open();
    link_first_row(&f, "missing-doc");
    f.update(|v, _, _| {
        v.set_open_doc_handler(|_, _, _| panic!("missing document must use RecordSheet"));
    });

    for use_host_directory in [false, true] {
        if use_host_directory {
            f.update(|v, _, cx| {
                v.close_database_record_sheet(cx);
                v.set_doc_directory(Box::new(crate::directory::InMemoryDocDirectory::new()));
            });
        }
        open_first_row(&f);
        assert_first_row_sheet(&f);
    }
}

#[test]
fn desktop_open_row_peek_uses_directory_membership_for_link_target() {
    use crate::directory::{
        EditorDocDisplay, EditorDocId, EditorDocMode, EditorDocPreview, EditorDocSummary,
        InMemoryDocDirectory, WorkspaceDocDirectory,
    };
    use crate::overlays::{OpenDocRequest, ReferenceOpenMode};
    use std::{cell::RefCell, rc::Rc};

    let f = Fixture::open();
    let id = EditorDocId::new("linked-doc");
    link_first_row(&f, id.as_str());
    let mut directory = InMemoryDocDirectory::with_docs([EditorDocSummary {
        id: id.clone(),
        title: "Linked document".into(),
        mode: EditorDocMode::Page,
        updated_at_ms: 100,
    }]);
    let opened = Rc::new(RefCell::new(Vec::<OpenDocRequest>::new()));
    f.update(|v, _, _| {
        v.set_doc_directory(Box::new(directory.clone()));
        let opened = opened.clone();
        v.set_open_doc_handler(move |request, _, _| opened.borrow_mut().push(request));
    });

    open_first_row(&f);
    assert!(!f.sheet_open());
    {
        let requests = opened.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].doc_id, id.as_str());
        assert_eq!(requests[0].mode, None);
        assert_eq!(requests[0].open_mode, ReferenceOpenMode::CenterPeek);
    }

    directory.set_doc_display(
        id.clone(),
        EditorDocDisplay {
            mode: EditorDocMode::Page,
            journal: None,
        },
    );
    directory.upsert_preview(id.clone(), EditorDocPreview::default());
    directory.retain_and_upsert_docs([]);
    assert!(directory.doc_display(&id).is_some());
    assert!(directory.doc_preview(&id).is_some());
    f.update(|v, _, _| v.set_doc_directory(Box::new(directory)));

    open_first_row(&f);
    assert_eq!(opened.borrow().len(), 1);
    assert_first_row_sheet(&f);
}

#[test]
fn standalone_open_row_peek_uses_record_sheet_for_loaded_trashed_document() {
    use crate::directory::EditorDocMode;
    use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

    let f = Fixture::open();
    let doc_id = f
        .update(|v, _, _| v.create_linked_doc("Linked document", EditorDocMode::Page, None))
        .unwrap()
        .id;
    link_first_row(&f, doc_id.as_str());

    f.update(|v, _, _| {
        let workspace = &mut v.state.workspace;
        let pages = TypeTarget::Path(TypePath::root("meta").key("pages"));
        let target = workspace
            .root()
            .read_array(&pages)
            .unwrap()
            .into_iter()
            .find_map(|item| {
                let SessionReadValue::Map(map_id) = item else {
                    return None;
                };
                let target = TypeTarget::Identity(map_id);
                matches!(
                    workspace.root().get_map_value(&target, "id").unwrap(),
                    Some(SessionReadValue::Any(Any::String(id))) if id == doc_id.as_str()
                )
                .then_some(target)
            })
            .expect("linked document root metadata");
        workspace
            .root_mut()
            .map_set(&target, "trash".into(), SessionValue::Any(Any::True))
            .unwrap();
        v.refresh_document();
        assert!(!v.page_titles.contains_key(doc_id.as_str()));
        assert!(v.state.workspace.page(doc_id.as_str()).is_some());
        v.set_open_doc_handler(|_, _, _| panic!("trashed document must use RecordSheet"));
    });

    open_first_row(&f);
    f.update(|v, _, _| assert_eq!(v.active_doc_id(), Some(HOME_PAGE_ID)));
    assert_first_row_sheet(&f);
}

#[test]
fn desktop_record_peek_shows_legacy_row_children_readonly_and_guards_readonly_mode() {
    let f = Fixture::open();
    // Seed a legacy child paragraph under r1 to verify read-only compatibility.
    f.update(|v, _, cx| {
        let page = v.page_mut().unwrap();
        page.add_block(
            "legacy-note-1",
            blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                text: "Legacy child note".to_string(),
            },
            Some("r1"),
            None,
            100,
        )
        .unwrap();
        page.stop_capturing().unwrap();
        v.refresh_document();
        cx.notify();
    });
    f.click(f.capsule, 1);
    let snap = f.snapshot();
    let legacy = snap
        .elements
        .get("overlay.database_record_sheet.legacy_note.0")
        .expect("legacy non-empty row.children must remain visible");
    assert_eq!(legacy.text.as_deref(), Some("Legacy child note"));
    let before = f.state_vector();
    f.click(
        point(
            px(legacy.bounds.x + legacy.bounds.width * 0.5),
            px(legacy.bounds.y + legacy.bounds.height * 0.5),
        ),
        1,
    );
    f.type_text("nope");
    assert_eq!(
        f.state_vector(),
        before,
        "clicking or typing on legacy row.children must write nothing"
    );

    // Readonly gate: hides the create CTA while keeping legacy row.children visible read-only.
    for page_ro in [false, true] {
        f.update(|v, _, cx| {
            if page_ro {
                v.set_page_readonly(true, cx);
            } else {
                v.set_database_mobile_readonly(true, cx);
            }
        });
        f.tick();
        assert!(
            f.snapshot_bounds("overlay.database_record_sheet.create_linked_doc")
                .is_none(),
            "readonly mode must hide the create linked doc CTA"
        );
        assert!(
            f.snapshot_bounds("overlay.database_record_sheet.legacy_note.0")
                .is_some(),
            "readonly mode must keep legacy row.children visible"
        );
        assert_eq!(
            f.state_vector(),
            before,
            "readonly mode must cause zero CRDT writeback"
        );
        assert!(f.sheet_open());
        f.update(|v, _, cx| {
            v.set_page_readonly(false, cx);
            v.set_database_mobile_readonly(false, cx);
        });
        f.tick();
    }
}
