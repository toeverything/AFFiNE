//! Focused tests for Edgeless readonly/locked guards, popover dismiss on Escape, MindMap subtree
//! deletion + 1-step Undo, Note slicer sibling order + `{light, dark}` background preservation,
//! page-scoped remote presence, and mobile-width Frame pill visibility.

use std::path::PathBuf;

use blocksuite_playground_doc::{
    awareness::AwarenessPayload,
    read::{BlockContent, SurfaceElementKind},
    schema::{BlockSpec, ParagraphType},
};
use ui::{
    AppContext, HeadlessPlatform, KeyDownEvent, Keystroke, Modifiers, PlatformInput,
    audit_frame_snapshot,
};
use y_octo::{Any, SessionValue};

use crate::{PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView};

use super::{
    EdgelessElementAction, ElementSubMenu, QuickConnectDirection,
    edgeless_toolbar_tests::start_edgeless_toolbar_view, find_surface_element,
};

#[test]
fn edgeless_guards_subtree_delete_slicer_order_presence_scope_and_single_undo() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();

    // 1. Page-scoped remote presence: Peer B on `page-2` never renders on HOME_PAGE_ID.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let mut peer_other =
                blocksuite_playground_doc::awareness::RoomAwareness::new(9002).unwrap();
            let mut payload = AwarenessPayload::new("OtherPagePeer", "#EF4444");
            payload.set_selection(
                "page-2:peer",
                vec![
                    serde_json::json!({ "type": "cursor", "x": 310.0, "y": 320.0 }),
                    serde_json::json!({ "type": "surface", "elements": ["shape-a"] }),
                ],
            );
            let bytes = peer_other.set_local_payload(&payload, 120).unwrap();
            v.state.awareness.apply_update(&bytes, 120).unwrap();
            cx.notify();
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(!snap.elements.contains_key("edgeless.remote_cursor.9002"));
    assert!(
        !snap
            .elements
            .contains_key("edgeless.remote_selection.9002.shape-a")
    );

    // 2. Escape dismisses open element toolbar sub-menu before clearing selection.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-a".into(), "shape-b".into()], cx);
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::Align),
                cx,
            );
            assert_eq!(
                v.edgeless.authoring.open_sub_menu,
                Some(ElementSubMenu::Align)
            );
        })
    })
    .unwrap();
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers::default(),
            key: "escape".into(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert_eq!(v.edgeless.authoring.open_sub_menu, None);
            assert_eq!(
                v.edgeless.authoring.selection.len(),
                2,
                "first Escape must dismiss sub-menu without clearing selection"
            );
        })
    })
    .unwrap();

    // 3. MindMap subtree delete: add child under `mm-c1`, delete `mm-c1`, verify descendant +
    //    `mindmap.children` cleaned up, and 1-step Undo restores both!
    let child_id = app
        .update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection(["mm-c1".into()], cx);
                assert!(v.edgeless_add_mindmap_node(true, cx));
                v.edgeless
                    .authoring
                    .selection
                    .iter()
                    .next()
                    .unwrap()
                    .clone()
            })
        })
        .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["mm-c1".into()], cx);
            v.edgeless_delete_selection(cx);
            let doc_snap = v.snapshot.as_ref().unwrap();
            assert!(find_surface_element(doc_snap, "mm-c1").is_none());
            assert!(
                find_surface_element(doc_snap, &child_id).is_none(),
                "deleting a MindMap branch must cascade-delete its descendant shapes"
            );
            let (_, el) = find_surface_element(doc_snap, "mm-1").unwrap();
            let SurfaceElementKind::Mindmap(mm) = &el.kind else {
                panic!("expected mindmap");
            };
            assert!(!mm.nodes.contains_key("mm-c1"));
            assert!(!mm.nodes.contains_key(&child_id));
            assert_eq!(mm.nodes.len(), 2);

            // Strictly 1 Undo restores `mm-c1` and its descendant!
            let commit = v.page_mut().unwrap().undo().unwrap().unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            let restored = v.snapshot.as_ref().unwrap();
            assert!(find_surface_element(restored, "mm-c1").is_some());
            assert!(find_surface_element(restored, &child_id).is_some());
            let (_, el2) = find_surface_element(restored, "mm-1").unwrap();
            let SurfaceElementKind::Mindmap(mm2) = &el2.kind else {
                panic!("expected mindmap");
            };
            assert_eq!(mm2.nodes.len(), 4);
        })
    })
    .unwrap();

    // 4. Note slicer sibling order (`A=[a1, a2, a3]` before `B=[b1]`), `{light, dark}` background,
    //    and 1-step Undo restoration.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let now = v.now_ms(cx) as u64;
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(now, |page| {
                    page.add_block(
                        "note-b",
                        BlockSpec::Note {
                            xywh: Some("[60,400,280,100]".into()),
                        },
                        Some("root"),
                        None,
                        now,
                    )?;
                    page.add_block(
                        "note-b-p1",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "B1".into(),
                        },
                        Some("note-b"),
                        None,
                        now,
                    )?;
                    let mut themed_bg = y_octo::AHashMap::default();
                    themed_bg.insert("light".into(), Any::String("#eef2ff".into()));
                    themed_bg.insert("dark".into(), Any::String("#1e1b4b".into()));
                    page.set_block_prop(
                        "note-main",
                        "prop:background",
                        SessionValue::Any(Any::Object(Box::new(themed_bg))),
                        now,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.edgeless_set_selection(["note-main".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let sliced_id = v
                .edgeless_slice_selected_note(2, cx)
                .expect("slice note-main");
            let doc_snap = v.snapshot.as_ref().unwrap();
            let root = doc_snap.root.as_ref().unwrap();
            let note_order: Vec<&str> = root
                .children
                .iter()
                .filter(|c| matches!(c.content, BlockContent::Note { .. }))
                .map(|c| c.id.as_str())
                .collect();
            assert_eq!(
                note_order,
                vec!["note-main", sliced_id.as_str(), "note-b"],
                "sliced Note must be inserted immediately after source Note, preserving Page reading order"
            );
            let bg = doc_snap
                .block(&sliced_id)
                .unwrap()
                .props
                .get("prop:background")
                .unwrap();
            assert_eq!(bg.get("light").and_then(|v| v.as_str()), Some("#eef2ff"));
            assert_eq!(bg.get("dark").and_then(|v| v.as_str()), Some("#1e1b4b"));

            // 1-step Undo restores single `note-main` with all 3 paragraphs.
            let commit = v.page_mut().unwrap().undo().unwrap().unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            let restored = v.snapshot.as_ref().unwrap();
            assert!(restored.block(&sliced_id).is_none());
            assert_eq!(restored.block("note-main").unwrap().children.len(), 3);
        })
    })
    .unwrap();

    // 5. Readonly & locked guards: `page_readonly` blocks `note_slicer` & `InsertFrameIntoPage`,
    //    `locked` blocks style edits, reorder, quick-connect drag, and inline edit.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.page_readonly = true;
            v.edgeless_set_selection(["note-main".into()], cx);
            assert!(v.edgeless_slice_selected_note(1, cx).is_none());
            v.edgeless_set_selection(["frame-outer".into()], cx);
            assert!(!v.edgeless_insert_frame_into_page(cx));
            v.page_readonly = false;

            v.edgeless_set_selection(["shape-a".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleLock, cx);
            assert!(!v.edgeless_begin_inline_edit_at("shape-a", None, w, cx));
            let before_rev = v.doc_rev;
            v.apply_edgeless_element_action(EdgelessElementAction::SetStrokeWidth(8.0), cx);
            v.edgeless_reorder_selection(true, cx);
            v.edgeless_commit_quick_connect(
                "shape-a",
                "surf",
                QuickConnectDirection::East,
                (700.0, 200.0),
                Some("shape-b".into()),
                None,
                true,
                w,
                cx,
            );
            assert_eq!(
                v.doc_rev, before_rev,
                "locked element must reject style, reorder, and quick-connect drag mutations"
            );
        })
    })
    .unwrap();
}

#[test]
fn mobile_edgeless_default_showcase_keeps_frame_title_unoccluded_by_note_header() {
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app
        .update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    PlaygroundView::with_options(
                        PlaygroundOptions {
                            theme: PlaygroundTheme::Dark,
                            mode: PlaygroundMode::Edgeless,
                            edgeless_readonly: true,
                            form_factor: crate::block_flow::FormFactor::Phone,
                            ..Default::default()
                        },
                        cx,
                    )
                })
            })
        })
        .unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        audit_frame_snapshot(&snap).is_empty(),
        "mobile dark edgeless frame audit failed"
    );
    if let Ok(dir) = std::env::var("EDGELESS_EVIDENCE_DIR") {
        let out_dir = PathBuf::from(dir);
        std::fs::create_dir_all(&out_dir).unwrap();
        let img = app
            .update(|cx| win.update(cx, |_, window, _| window.render_to_image()))
            .unwrap()
            .expect("render_to_image failed");
        img.save(out_dir.join("after-edgeless-frame-pill-dark.png"))
            .expect("save png failed");
    }
}

#[test]
fn note_slicer_background_map_and_mindmap_locked_and_dangling_guards() {
    let (platform, app, win, _hw) = start_edgeless_toolbar_view();

    // 1. Note Slicer preserves `{light, dark}` background as a nested Y.Map and respects edgeless_readonly.
    let sliced = app
        .update(|cx| {
            win.update(cx, |v, _, cx| {
                let page = v.page_mut().unwrap();
                let mut bg = y_octo::AHashMap::default();
                bg.insert("light".to_string(), Any::String("#fff3d6".into()));
                bg.insert("dark".to_string(), Any::String("#3a2e1a".into()));
                page.set_block_prop(
                    "note-main",
                    "prop:background",
                    SessionValue::Map(
                        bg.into_iter()
                            .map(|(k, v)| (k, SessionValue::Any(v)))
                            .collect(),
                    ),
                    10,
                )
                .unwrap();
                v.refresh_document();
                v.edgeless_set_selection(["note-main".into()], cx);
                v.edgeless_readonly = true;
                assert!(
                    v.edgeless_slice_selected_note(1, cx).is_none(),
                    "edgeless_readonly must block note slicing"
                );
                v.edgeless_readonly = false;
                v.edgeless_slice_selected_note(1, cx)
                    .expect("slice note-main")
            })
        })
        .unwrap();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.snapshot.as_ref().unwrap();
            let bg = snap
                .block(&sliced)
                .unwrap()
                .props
                .get("prop:background")
                .expect("sliced note must preserve prop:background");
            assert_eq!(bg["light"], "#fff3d6");
            assert_eq!(bg["dark"], "#3a2e1a");
        })
    })
    .unwrap();

    // 2. MindMap subtree delete refuses when any descendant is locked; dangling shape id is skipped
    //    cleanly during layout switch and sibling creation.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["mm-c1".into()], cx);
            assert!(v.edgeless_add_mindmap_node(true, cx));
            let grandchild = v
                .edgeless
                .authoring
                .selection
                .iter()
                .next()
                .cloned()
                .expect("grandchild selected");
            let page = v.page_mut().unwrap();
            page.set_surface_element_field(
                "surf",
                &grandchild,
                "lockedBySelf",
                SessionValue::Any(Any::True),
                20,
            )
            .unwrap();
            page.apply_mindmap_children_delta(
                "surf",
                "mm-1",
                &[(
                    "mm-dangling-missing".to_string(),
                    blocksuite_playground_doc::schema::MindmapNodeSpec {
                        index: "a9".into(),
                        parent: Some("mm-root".into()),
                        collapsed: false,
                    },
                )],
                &[],
            )
            .unwrap();
            v.refresh_document();

            // Attempt to delete unlocked parent `mm-c1` whose descendant `grandchild` is locked:
            // the entire subtree deletion must be refused.
            v.edgeless_set_selection(["mm-c1".into()], cx);
            v.edgeless_delete_selection(cx);
            let snap = v.snapshot.as_ref().unwrap();
            assert!(
                find_surface_element(snap, "mm-c1").is_some(),
                "parent must survive when a cascading descendant is locked"
            );
            assert!(
                find_surface_element(snap, &grandchild).is_some(),
                "locked descendant must survive"
            );

            // Layout switch and sibling add must succeed despite the dangling shape entry.
            v.edgeless_set_selection(["mm-c2".into()], cx);
            assert!(
                v.edgeless_set_mindmap_layout(
                    blocksuite_playground_doc::read::MindmapLayoutType::Left,
                    cx
                ),
                "layout switch must skip dangling missing shape entries"
            );
            assert!(
                v.edgeless_add_mindmap_node(false, cx),
                "adding sibling must skip dangling missing shape entries"
            );
        })
    })
    .unwrap();
    let _ = platform;
}
