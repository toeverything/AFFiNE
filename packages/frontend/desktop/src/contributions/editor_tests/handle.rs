use super::*;

#[test]
fn editor_handle_edits_highlights_and_goes_stale_with_its_pane() {
    let ui = Ui::new();
    let handle = ui.handle().expect("handle of the shown document");
    assert_eq!(handle.scope().doc_id, DOC);

    // An edit is one tracked commit that reaches the store.
    ui.add_paragraph("e-1");
    ui.shell(|shell, _, _| {
        assert!(
            shell
                .state
                .store
                .get_doc(DOC)
                .unwrap()
                .snapshot()
                .block("e-1")
                .is_some()
        );
    });

    // A highlight paints a box, writes nothing, and ends after its duration.
    let before = ui.state_vector();
    assert!(
        ui.app(|cx| handle.highlight_block("p-1", 2_000, cx))
            .unwrap()
    );
    assert!(
        !ui.app(|cx| handle.highlight_block("missing", 2_000, cx))
            .unwrap()
    );
    assert!(ui.has("page.host_highlight"));
    assert_eq!(ui.state_vector(), before);
    ui.platform.advance_clock(Duration::from_millis(2_000));
    assert!(!ui.has("page.host_highlight"));

    // A locked pane and an active composition refuse an edit before any write.
    let (pane, tab) = ui.shell(|shell, _, cx| {
        let pane = shell.state.split.active();
        let ids = (pane.id, pane.active_tab().id);
        assert!(shell.toggle_pane_lock(ids.0, ids.1, DOC));
        cx.notify();
        ids
    });
    let locked = ui.app(|cx| handle.edit_page(cx, add_paragraph("e-locked")));
    assert!(matches!(locked, Err(EditorError::ReadOnly)), "{locked:?}");
    assert!(ui.app(|cx| handle.selection_snapshot(cx)).unwrap().readonly);
    ui.shell(|shell, _, cx| {
        assert!(!shell.toggle_pane_lock(pane, tab, DOC));
        cx.notify();
    });
    ui.select("p-1", 0, 0);
    ui.view(|view, window, cx| view.replace_and_mark_text_in_range(None, "ni", None, window, cx));
    let composing = ui.app(|cx| handle.edit_page(cx, add_paragraph("e-ime")));
    assert!(
        matches!(composing, Err(EditorError::Composing)),
        "{composing:?}"
    );
    assert!(
        ui.app(|cx| handle.selection_snapshot(cx))
            .unwrap()
            .composing
    );
    assert_eq!(ui.state_vector(), before);
    ui.view(|view, window, cx| view.unmark_text(window, cx));
    ui.frame();

    // Another document in the pane makes the handle stale, also after the pane comes back.
    let other = ui.shell(|shell, _, cx| {
        let other = (shell.state.store.docs.iter())
            .find(|(id, entry)| id.as_str() != DOC && !entry.meta.trashed)
            .map(|(id, _)| id.clone())
            .unwrap();
        shell.state.open_doc_in_active_pane(&other);
        cx.notify();
        other
    });
    ui.frame();
    let steps: [(&str, Option<&str>); 3] = [
        ("other document", Some(other.as_str())),
        ("first document again", Some(DOC)),
        ("no document", None),
    ];
    for (step, shown) in steps {
        ui.shell(|shell, _, cx| {
            match shown {
                Some(doc) => shell.state.open_doc_in_active_pane(doc),
                None => shell.state.navigate_active_pane(DesktopRoute::AllDocs),
            }
            cx.notify();
        });
        ui.frame();
        let stale = ui.app(|cx| handle.edit_page(cx, add_paragraph("e-stale")));
        assert!(
            matches!(stale, Err(EditorError::Stale)),
            "{step}: {stale:?}"
        );
        assert!(!ui.app(|cx| handle.is_live(cx)), "{step}");
        let fresh = ui.handle();
        assert_eq!(
            fresh.as_ref().map(|h| h.scope().doc_id.as_str()),
            shown,
            "{step}"
        );
    }
}

#[test]
fn editor_handle_refuses_an_edit_in_the_turn_of_a_lock_a_new_visit_or_the_trash() {
    let ui = Ui::new();
    let other = ui.shell(|shell, _, _| {
        (shell.state.store.docs.iter())
            .find(|(id, entry)| id.as_str() != DOC && !entry.meta.trashed)
            .map(|(id, _)| id.clone())
            .unwrap()
    });
    // A change of the shell with no frame after it, the error, and the change back.
    type Change = Box<dyn Fn(&mut DesktopShellView, bool)>;
    let lock: Change = Box::new(|shell, _| {
        let pane = shell.state.split.active();
        let (pane, tab) = (pane.id, pane.active_tab().id);
        shell.toggle_pane_lock(pane, tab, DOC);
    });
    let revisit: Change = Box::new(move |shell, back| {
        if !back {
            shell.state.open_doc_in_active_pane(&other);
            shell.state.open_doc_in_active_pane(DOC);
        }
    });
    let leave: Change = Box::new(|shell, back| match back {
        false => shell.state.navigate_active_pane(DesktopRoute::AllDocs),
        true => shell.state.open_doc_in_active_pane(DOC),
    });
    let trash: Change = Box::new(|shell, back| {
        if !back {
            assert!(shell.state.store.trash_doc(DOC, 1));
        }
    });
    let cases = [
        ("lock", lock, "ReadOnly"),
        ("A -> B -> A", revisit, "Stale"),
        ("list route", leave, "Stale"),
        ("trash", trash, "ReadOnly"),
    ];
    for (case, change, expected) in cases {
        ui.frame();
        let handle = ui.handle().expect(case);
        let before = ui.state_vector();
        ui.shell(|shell, _, _| change(shell, false));
        let edit = ui.app(|cx| handle.edit_page(cx, add_paragraph("e-turn")));
        let got = match edit {
            Err(EditorError::ReadOnly) => "ReadOnly",
            Err(EditorError::Stale) => "Stale",
            _ => "other",
        };
        assert_eq!(got, expected, "{case}: {edit:?}");
        assert_eq!(ui.state_vector(), before, "{case}");
        ui.shell(|shell, _, cx| {
            change(shell, true);
            cx.notify();
        });
    }
}

#[test]
fn editor_handle_reads_the_page_undoes_the_last_local_step_and_counts_local_commits() {
    let ui = Ui::new();
    let handle = ui.handle().unwrap();
    let commits = || ui.app(|cx| handle.local_commits(cx)).unwrap();
    let has_block = |id: &str| {
        let page = ui.app(|cx| handle.read_page(cx)).unwrap();
        page.block(id).is_some()
    };
    let start = commits();
    ui.add_paragraph("e-undo");
    assert_eq!(commits(), start + 1);

    // A typed character after the edit is its own local step on top of the edit.
    ui.platform.advance_clock(Duration::from_millis(600));
    ui.select("p-1", 0, 0);
    let typed_before = ui.text("p-1");
    ui.view(|view, window, cx| view.replace_text_in_range(None, "x", window, cx));
    ui.frame();
    assert_eq!(commits(), start + 2);
    assert_eq!(ui.text("p-1"), format!("x{typed_before}"));

    // Each undo takes one step from the top and is a local commit itself.
    let undo = || ui.window(|window, cx| handle.undo(window, cx));
    undo().unwrap();
    ui.frame();
    assert_eq!(ui.text("p-1"), typed_before);
    assert!(has_block("e-undo"));
    assert_eq!(commits(), start + 3);
    undo().unwrap();
    ui.frame();
    assert!(!has_block("e-undo"));
    assert_eq!(commits(), start + 4);

    // A locked pane refuses the undo before any write.
    let before = ui.state_vector();
    ui.shell(|shell, _, cx| {
        let pane = shell.state.split.active();
        assert!(shell.toggle_pane_lock(pane.id, pane.active_tab().id, DOC));
        cx.notify();
    });
    let locked = undo();
    assert!(matches!(locked, Err(EditorError::ReadOnly)), "{locked:?}");
    assert_eq!(ui.state_vector(), before);
    assert_eq!(commits(), start + 4);
}

#[test]
fn editor_handle_highlight_block_scrolls_an_offscreen_block_into_view() {
    let ui = Ui::new();
    let handle = ui.handle().unwrap();
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let snapshot = page.read_page_snapshot()?;
            let (parent, slot) = find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
            for index in 0..60 {
                let spec = BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Filler paragraph {index}"),
                };
                page.add_block(
                    &format!("off-{index}"),
                    spec,
                    Some(&parent.id),
                    Some((slot + 1 + index) as u64),
                    0,
                )?;
            }
            Ok(())
        })
    })
    .unwrap();
    ui.frame();
    assert!(!ui.has("page.block.off-59"));
    let before = ui.state_vector();

    assert!(
        ui.app(|cx| handle.highlight_block("off-59", 2_000, cx))
            .unwrap()
    );
    assert!(ui.has("page.block.off-59"));
    assert!(ui.has("page.host_highlight"));
    assert_eq!(ui.state_vector(), before);

    ui.platform.advance_clock(Duration::from_millis(2_000));
    assert!(!ui.has("page.host_highlight"));

    // Same-turn `edit_page -> highlight_block` (without an intervening frame, while scrolled)
    // still resolves the new block into the viewport on the next frame.
    ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let snapshot = page.read_page_snapshot()?;
            let (parent, slot) = find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Same-turn highlight target".into(),
            };
            page.add_block(
                "off-same-turn",
                spec,
                Some(&parent.id),
                Some((slot + 1) as u64),
                0,
            )?;
            Ok(())
        })
    })
    .unwrap();
    assert!(
        ui.app(|cx| handle.highlight_block("off-same-turn", 2_000, cx))
            .unwrap()
    );
    ui.frame();
    assert!(ui.has("page.block.off-same-turn"));
    assert!(ui.has("page.host_highlight"));
}

#[test]
fn editor_handle_local_commits_ignores_remote_updates_and_counts_direct_document_edits() {
    let ui = Ui::new();
    let handle = ui.handle().unwrap();
    let commits = || ui.app(|cx| handle.local_commits(cx)).unwrap();
    let has_block = |id: &str| {
        ui.app(|cx| handle.read_page(cx))
            .unwrap()
            .block(id)
            .is_some()
    };

    // Build a remote update from a peer session and apply it through the store.
    let base_v1 = ui.view(|view, _, _| {
        view.document()
            .workspace
            .page(DOC)
            .unwrap()
            .encode_update_v1()
            .unwrap()
    });
    let mut peer = PageDocSession::new(DOC, 999).unwrap();
    peer.apply_remote_update_v1(&base_v1).unwrap();
    let sv = peer.encode_state_vector_v1().unwrap();
    let snapshot = peer.read_page_snapshot().unwrap();
    let (parent, slot) = find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
    peer.add_block(
        "e-remote",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "from peer".into(),
        },
        Some(&parent.id),
        Some((slot + 1) as u64),
        0,
    )
    .unwrap();
    let remote_diff = peer.encode_diff_v1(&sv).unwrap();

    let before = commits();
    ui.shell(|shell, _, cx| {
        assert!(shell.state.store.apply_remote_doc_update(DOC, &remote_diff));
        cx.notify();
    });
    ui.frame();
    assert!(has_block("e-remote"));
    assert_eq!(commits(), before);

    // Direct `edit_document` tracked mutations (such as side panels) also increment `local_commits`.
    ui.view(|view, _, cx| {
        view.edit_document(cx, |doc| {
            let page = doc.workspace.page_mut(DOC).unwrap();
            let snapshot = page.read_page_snapshot().unwrap();
            let (parent, slot) = find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
            page.add_block(
                "e-doc-edit",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "direct edit".into(),
                },
                Some(&parent.id),
                Some((slot + 1) as u64),
                0,
            )
            .unwrap();
        });
    });
    ui.frame();
    assert!(has_block("e-doc-edit"));
    assert_eq!(commits(), before + 1);
}

#[test]
fn editor_handle_blob_bytes_and_insert_blob_enforce_readonly_persistence_and_staleness() {
    use std::sync::Arc;

    let ui = Ui::new();
    let handle = ui.handle().expect("handle of the shown document");
    assert_eq!(
        ui.app(|cx| handle.blob_bytes("missing-blob", cx)).unwrap(),
        None
    );

    // Writable insert writes to the editor BlobMap, reads back zero-copy, and syncs to store.
    let payload = Arc::new(b"neutral-blob-payload".to_vec());
    ui.app(|cx| handle.insert_blob("blob-contrib-1".into(), Arc::clone(&payload), cx))
        .unwrap();
    ui.frame();
    let read_back = ui
        .app(|cx| handle.blob_bytes("blob-contrib-1", cx))
        .unwrap()
        .expect("inserted blob");
    assert_eq!(read_back.as_slice(), payload.as_slice());
    assert!(Arc::ptr_eq(&read_back, &payload));
    ui.shell(|shell, _, _| {
        let ws_id = shell.state.store.active_workspace().id.clone();
        assert_eq!(
            shell
                .editor_host()
                .workspace_blobs_snapshot(&ws_id)
                .get("blob-contrib-1")
                .map(Vec::as_slice),
            Some(payload.as_slice())
        );
    });

    // Locked pane refuses `insert_blob` before any write.
    let (pane, tab) = ui.shell(|shell, _, cx| {
        let pane = shell.state.split.active();
        let ids = (pane.id, pane.active_tab().id);
        assert!(shell.toggle_pane_lock(ids.0, ids.1, DOC));
        cx.notify();
        ids
    });
    let locked =
        ui.app(|cx| handle.insert_blob("blob-locked".into(), Arc::new(b"nope".to_vec()), cx));
    assert!(matches!(locked, Err(EditorError::ReadOnly)), "{locked:?}");
    assert_eq!(
        ui.app(|cx| handle.blob_bytes("blob-locked", cx)).unwrap(),
        None
    );
    ui.shell(|shell, _, cx| {
        assert!(!shell.toggle_pane_lock(pane, tab, DOC));
        cx.notify();
    });

    // Navigating away makes both `blob_bytes` and `insert_blob` fail with `EditorError::Stale`.
    ui.shell(|shell, _, cx| {
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        cx.notify();
    });
    ui.frame();
    assert!(matches!(
        ui.app(|cx| handle.blob_bytes("blob-contrib-1", cx)),
        Err(EditorError::Stale)
    ));
    assert!(matches!(
        ui.app(|cx| handle.insert_blob("blob-stale".into(), Arc::new(b"stale".to_vec()), cx)),
        Err(EditorError::Stale)
    ));
}

#[test]
fn editor_handle_edgeless_viewport_bounds_reads_world_rect_in_edgeless_and_none_in_page() {
    let ui = Ui::new();
    let handle = ui.handle().expect("handle of the shown document");

    // Page mode returns `None`.
    assert_eq!(ui.app(|cx| handle.edgeless_viewport_bounds(cx)), None);

    // Switch the active pane to Edgeless mode and set a deterministic camera.
    ui.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(crate::split_view::DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();
    ui.view(|view, _, cx| {
        view.set_edgeless_camera(120.0, -45.0, 2.0, cx);
    });
    ui.frame();

    let edgeless_handle = ui.handle().expect("edgeless handle");
    let bounds = ui
        .app(|cx| edgeless_handle.edgeless_viewport_bounds(cx))
        .expect("edgeless viewport bounds");
    assert!((bounds[0] - 120.0).abs() < 1e-3, "pan_x: {bounds:?}");
    assert!((bounds[1] - (-45.0)).abs() < 1e-3, "pan_y: {bounds:?}");
    assert!(bounds[2] > 0.0 && bounds[3] > 0.0, "size: {bounds:?}");

    // Halving zoom doubles the visible world width and height while keeping pan origin.
    ui.view(|view, _, cx| {
        view.set_edgeless_camera(120.0, -45.0, 1.0, cx);
    });
    ui.frame();
    let zoomed_out = ui
        .app(|cx| edgeless_handle.edgeless_viewport_bounds(cx))
        .expect("zoomed out bounds");
    assert!(
        (zoomed_out[2] - bounds[2] * 2.0).abs() < 1e-2,
        "width ratio: {bounds:?} vs {zoomed_out:?}"
    );
    assert!(
        (zoomed_out[3] - bounds[3] * 2.0).abs() < 1e-2,
        "height ratio: {bounds:?} vs {zoomed_out:?}"
    );

    // Switching back to Page mode returns `None`.
    ui.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(crate::split_view::DocViewMode::Page);
        cx.notify();
    });
    ui.frame();
    let page_handle = ui.handle().expect("page handle");
    assert_eq!(ui.app(|cx| page_handle.edgeless_viewport_bounds(cx)), None);

    // Navigating away makes the old Edgeless handle stale and return `None`.
    assert_eq!(
        ui.app(|cx| edgeless_handle.edgeless_viewport_bounds(cx)),
        None
    );
}
