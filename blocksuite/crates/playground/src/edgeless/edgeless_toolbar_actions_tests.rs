//! Regression tests for Edgeless `Display in Page` round-trip toggle, canvas media/embed
//! open/info/reload/download/view-toggle/duplicate actions, multi-select z-order step reorder,
//! and bounded `ReleaseFromGroup` with empty-group cleanup.

use blocksuite_playground_doc::{
    read::{BlockContent, NoteDisplayMode},
    schema::{BlockSpec, ParagraphType, SurfaceElementSpec},
    session::PageDocSession,
};

use super::{
    EdgelessElementAction, ElementSubMenu, edgeless_canvas_media_tests::click,
    edgeless_toolbar_tests::start_edgeless_toolbar_view, find_surface_element,
};

#[test]
fn note_auto_height_ignores_stale_title_height_on_an_expanded_note() {
    let (_, app, win, _) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let commit = view
                .page_mut()
                .unwrap()
                .structural_edit(180, |page| {
                    page.set_note_edgeless_prop(
                        "note-main",
                        &["collapsedHeight"],
                        y_octo::SessionValue::Any(y_octo::Any::from(48.0)),
                        180,
                    )
                })
                .unwrap()
                .unwrap();
            view.did_edgeless_doc_commit(commit, cx);
            view.edgeless_set_selection(["note-main".into()], cx);
            let snapshot = view.page_snapshot().unwrap();
            let before = snapshot.block("note-main").unwrap();
            let xywh = before.props["prop:xywh"].clone();
            assert!(!super::note_collapse(before));

            view.apply_edgeless_element_action(EdgelessElementAction::ToggleNoteAutoHeight, cx);

            let after = view.page_snapshot().unwrap().block("note-main").unwrap();
            assert!(!super::note_collapse(after));
            assert_eq!(after.props["prop:xywh"], xywh);
            assert_eq!(super::note_collapsed_height(after), Some(48.0));
        })
    })
    .unwrap();
}

#[test]
fn note_display_in_page_round_trip_toggle_and_undo() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(200, |page| {
                    page.add_block(
                        "note-extra",
                        BlockSpec::Note {
                            xywh: Some("[60,380,260,120]".into()),
                        },
                        Some("root"),
                        None,
                        200,
                    )?;
                    page.add_block(
                        "note-extra-p",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Secondary note".into(),
                        },
                        Some("note-extra"),
                        None,
                        200,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.edgeless_set_selection(["note-extra".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();

    // Starts as Both -> Display in Page is mounted.
    let s1 = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        s1.elements
            .contains_key("chrome.edgeless_element_toolbar.note_display")
    );

    // Toggle Both -> EdgelessOnly: switch must remain mounted so user can toggle back.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleNoteDisplayMode, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let s2 = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        s2.elements
            .contains_key("chrome.edgeless_element_toolbar.note_display"),
        "Display in Page must remain mounted after switching to edgeless"
    );
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let snap = v.page_snapshot().unwrap();
            assert!(matches!(
                snap.block("note-extra").unwrap().content,
                BlockContent::Note {
                    display_mode: NoteDisplayMode::EdgelessOnly,
                    ..
                }
            ));
            // Toggle EdgelessOnly -> Both.
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleNoteDisplayMode, cx);
            let snap2 = v.page_snapshot().unwrap();
            assert!(matches!(
                snap2.block("note-extra").unwrap().content,
                BlockContent::Note {
                    display_mode: NoteDisplayMode::Both,
                    ..
                }
            ));
            // Undo -> EdgelessOnly, Undo -> Both.
            let c1 = v.page_mut().unwrap().undo().unwrap().unwrap();
            v.did_edgeless_doc_commit(c1, cx);
            assert!(matches!(
                v.page_snapshot()
                    .unwrap()
                    .block("note-extra")
                    .unwrap()
                    .content,
                BlockContent::Note {
                    display_mode: NoteDisplayMode::EdgelessOnly,
                    ..
                }
            ));
            let c2 = v.page_mut().unwrap().undo().unwrap().unwrap();
            v.did_edgeless_doc_commit(c2, cx);
            assert!(matches!(
                v.page_snapshot()
                    .unwrap()
                    .block("note-extra")
                    .unwrap()
                    .content,
                BlockContent::Note {
                    display_mode: NoteDisplayMode::Both,
                    ..
                }
            ));
        })
    })
    .unwrap();
}

#[test]
fn media_open_embed_doc_info_reload_download_toggle_and_canvas_block_duplicate() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let png_bytes: Vec<u8> = {
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([0x22, 0x66, 0xCC, 0xFF]));
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    };
    let png_clone = png_bytes.clone();

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.state
                .workspace
                .create_page("linked-target", "Linked Target Page", 240)
                .unwrap();
            let target_page = v.state.workspace.ensure_page("linked-target").unwrap();
            target_page
                .add_block(
                    "t-root",
                    BlockSpec::Page {
                        title: "Linked Target Page".into(),
                    },
                    None,
                    None,
                    240,
                )
                .unwrap();
            v.state
                .blobs
                .insert("img-blob-1".into(), png_clone.clone().into());
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(250, |page| {
                    page.add_block(
                        "embed-doc-1",
                        BlockSpec::EmbedLinkedDoc {
                            page_id: "linked-target".into(),
                            style: "horizontal".into(),
                            caption: "Spec".into(),
                        },
                        Some("surf"),
                        None,
                        250,
                    )?;
                    page.set_block_xywh("embed-doc-1", [120.0, 420.0, 320.0, 110.0], 250)?;
                    page.set_block_index("embed-doc-1", "aM", 250)?;

                    page.add_block(
                        "img-canvas-1",
                        BlockSpec::Image {
                            source_id: "img-blob-1".into(),
                            width: 120.0,
                            height: 120.0,
                            caption: "diagram.png".into(),
                            xywh: None,
                        },
                        Some("surf"),
                        None,
                        250,
                    )?;
                    page.set_block_xywh("img-canvas-1", [480.0, 420.0, 120.0, 120.0], 250)?;
                    page.set_block_index("img-canvas-1", "aN", 250)?;

                    page.add_block(
                        "bm-yt",
                        BlockSpec::Bookmark {
                            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                            title: Some("Demo Video".into()),
                            description: None,
                        },
                        Some("surf"),
                        None,
                        250,
                    )?;
                    page.set_block_xywh("bm-yt", [640.0, 420.0, 320.0, 116.0], 250)?;
                    page.set_block_index("bm-yt", "aO", 250)?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. EmbedLinkedDoc <-> EmbedSyncedDoc toggle in 1 undo step, 0 bogus prop:embed.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["embed-doc-1".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::MediaToggleView, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let synced_id = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                let id = v.edgeless.authoring.single_selected().unwrap().id.clone();
                let snap = v.page_snapshot().unwrap();
                let node = snap.block(&id).unwrap();
                assert!(matches!(
                    &node.content,
                    BlockContent::EmbedSyncedDoc { page_id, .. } if page_id == "linked-target"
                ));
                assert!(!node.props.contains_key("prop:embed"));
                id
            })
        })
        .unwrap();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(EdgelessElementAction::MediaToggleView, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let id = v.edgeless.authoring.single_selected().unwrap().id.clone();
            assert_ne!(id, synced_id);
            let snap = v.page_snapshot().unwrap();
            assert!(matches!(
                &snap.block(&id).unwrap().content,
                BlockContent::EmbedLinkedDoc { page_id, .. } if page_id == "linked-target"
            ));
        })
    })
    .unwrap();

    // 2. Embeddable YouTube bookmark converts to ExternalEmbed in 1 undo step.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["bm-yt".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::MediaToggleView, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let id = v.edgeless.authoring.single_selected().unwrap().id.clone();
            let snap = v.page_snapshot().unwrap();
            let node = snap.block(&id).unwrap();
            assert!(matches!(node.content, BlockContent::ExternalEmbed { .. }));
            assert!(!node.props.contains_key("prop:embed"));
        })
    })
    .unwrap();

    // 3. Info opens doc_panel Info, Reload clears stale Unavailable slot, Download emits bytes, Duplicate clones canvas block.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["img-canvas-1".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::MediaInfo, cx);
            assert_eq!(v.doc_panel_tab(), Some(crate::DocPanelTab::Info));

            v.images.insert(
                "img-blob-1".into(),
                crate::block_flow::ImageSlot::Unavailable,
            );
            v.apply_edgeless_element_action(EdgelessElementAction::MediaReload, cx);
        })
    })
    .unwrap();
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            assert!(matches!(
                v.images.get("img-blob-1"),
                Some(crate::block_flow::ImageSlot::Ready(_))
            ));

            let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let sink = seen.clone();
            v.set_on_blob_download(Some(Box::new(move |blob, _, _| {
                sink.borrow_mut().push(blob);
                ui::Task::ready(true)
            })));
            v.apply_edgeless_element_action(EdgelessElementAction::MediaDownload, cx);
            let downloads = seen.borrow();
            assert_eq!(downloads.len(), 1);
            assert_eq!(downloads[0].source_id, "img-blob-1");
            assert_eq!(downloads[0].filename, "diagram.png");
            assert_eq!(downloads[0].mime_type, "image/png");
            assert_eq!(downloads[0].bytes, png_bytes);

            v.apply_edgeless_element_action(EdgelessElementAction::Duplicate, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let dup_id = v.edgeless.authoring.single_selected().unwrap().id.clone();
            assert_ne!(dup_id, "img-canvas-1");
            let snap = v.page_snapshot().unwrap();
            let dup_node = snap.block(&dup_id).expect("duplicated canvas image block");
            assert!(matches!(dup_node.content, BlockContent::Image { .. }));
            let rect = super::parse_xywh(
                dup_node
                    .props
                    .get("prop:xywh")
                    .and_then(|v| v.as_str())
                    .unwrap(),
            )
            .unwrap();
            assert!((rect.x - 504.0).abs() <= 1.0 && (rect.y - 444.0).abs() <= 1.0);
            let orig_idx = snap
                .block("img-canvas-1")
                .unwrap()
                .props
                .get("prop:index")
                .and_then(|v| v.as_str())
                .unwrap();
            let dup_idx = dup_node
                .props
                .get("prop:index")
                .and_then(|v| v.as_str())
                .unwrap();
            assert!(
                dup_idx > orig_idx,
                "cloned block must get monotonic prop:index"
            );
            // 1 undo removes cloned block.
            let c = v.page_mut().unwrap().undo().unwrap().unwrap();
            v.did_edgeless_doc_commit(c, cx);
            assert!(v.page_snapshot().unwrap().block(&dup_id).is_none());
        })
    })
    .unwrap();

    // 4. Open on EmbedLinkedDoc navigates to linked-target.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let snap = v.page_snapshot().unwrap();
            let linked_id = snap
                .root
                .as_ref()
                .unwrap()
                .walk()
                .find(|n| matches!(n.content, BlockContent::EmbedLinkedDoc { .. }))
                .unwrap()
                .id
                .clone();
            v.edgeless_set_selection([linked_id], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::MediaOpenLink, cx);
            assert_eq!(v.page_id.as_deref(), Some("linked-target"));
        })
    })
    .unwrap();
}

#[test]
fn multi_select_step_reorder_and_bounded_release_from_group() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(300, |page| {
                    for (id, idx, x) in [
                        ("ord-a", "aP", 60.0),
                        ("ord-b", "aQ", 160.0),
                        ("ord-c", "aR", 260.0),
                        ("grp-only", "aS", 400.0),
                        ("after-grp", "aU", 520.0),
                    ] {
                        page.add_surface_element(
                            "surf",
                            id.to_string(),
                            idx,
                            SurfaceElementSpec::Shape {
                                shape_type: "rect".into(),
                                xywh: PageDocSession::format_xywh([x, 560.0, 80.0, 60.0]),
                                seed: 41,
                                filled: true,
                                text: None,
                            },
                            300,
                        )?;
                    }
                    page.add_surface_element(
                        "surf",
                        "grp-solo".to_string(),
                        "aT",
                        SurfaceElementSpec::Group {
                            seed: 42,
                            title: "Solo".into(),
                            children: vec!["grp-only".into()],
                        },
                        300,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. Multi-select adjacent [ord-a, ord-b] below ord-c -> BringForward moves both above ord-c keeping ord-c < ord-a < ord-b.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["ord-a".into(), "ord-b".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::BringForward, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.page_snapshot().unwrap();
            let idx = |id: &str| find_surface_element(&snap, id).unwrap().1.index.clone();
            assert!(
                idx("ord-c") < idx("ord-a") && idx("ord-a") < idx("ord-b"),
                "expected ord-c < ord-a < ord-b"
            );
        })
    })
    .unwrap();

    // 2. Selecting the top two siblings [after-grp, ...] at the top boundary -> BringForward is a no-op (no reversal).
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let top_two: Vec<String> = v
                .edgeless
                .authoring
                .painted_items
                .iter()
                .filter(|i| i.parent_group_id.is_none())
                .rev()
                .take(2)
                .map(|i| i.id.clone())
                .collect();
            let before_rev = v.doc_rev;
            v.edgeless_set_selection(top_two, cx);
            v.apply_edgeless_element_action(EdgelessElementAction::BringForward, cx);
            assert_eq!(
                v.doc_rev, before_rev,
                "BringForward on top boundary run must be a no-op"
            );
        })
    })
    .unwrap();

    // 3. SendBackward on [ord-a, ord-b] moves both below ord-c keeping ord-a < ord-b < ord-c.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["ord-a".into(), "ord-b".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::SendBackward, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.page_snapshot().unwrap();
            let idx = |id: &str| find_surface_element(&snap, id).unwrap().1.index.clone();
            assert!(
                idx("ord-a") < idx("ord-b") && idx("ord-b") < idx("ord-c"),
                "expected ord-a < ord-b < ord-c"
            );
        })
    })
    .unwrap();

    // 4. ReleaseFromGroup bounds index before `after-grp` and deletes the now-empty `grp-solo`.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["grp-only".into()], cx);
        })
    })
    .unwrap();
    click(
        &app,
        win,
        &hw,
        &platform,
        "chrome.edgeless_element_toolbar.release_from_group",
    );
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.page_snapshot().unwrap();
            assert!(
                find_surface_element(&snap, "grp-solo").is_none(),
                "empty group must be deleted atomically"
            );
            let rel_idx = find_surface_element(&snap, "grp-only")
                .unwrap()
                .1
                .index
                .clone();
            let after_idx = find_surface_element(&snap, "after-grp")
                .unwrap()
                .1
                .index
                .clone();
            assert!(
                rel_idx < after_idx,
                "released item ({rel_idx}) must stay before following sibling ({after_idx})"
            );
        })
    })
    .unwrap();
}

#[test]
fn edgeless_element_toolbar_actions_commit_and_close_active_caption_edit() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(100, |page| {
                    page.add_block(
                        "bm-cap",
                        BlockSpec::Bookmark {
                            url: "https://affine.pro".into(),
                            title: Some("AFFiNE".into()),
                            description: None,
                        },
                        Some("surf"),
                        None,
                        100,
                    )?;
                    page.set_block_xywh("bm-cap", [80.0, 260.0, 320.0, 120.0], 100)?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
            v.edgeless_set_selection(["bm-cap".into()], cx);
        })
    })
    .unwrap();
    hw.request_frame();

    let mut expected_caption = String::new();
    for (label, action, chunk, expect_duplicate) in [
        (
            "More menu toggle",
            EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
            "Canvas",
            false,
        ),
        (
            "Bring to front",
            EdgelessElementAction::BringToFront,
            " caption",
            false,
        ),
        (
            "Duplicate",
            EdgelessElementAction::Duplicate,
            " final",
            true,
        ),
    ] {
        expected_caption.push_str(chunk);
        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                v.edgeless_set_selection(["bm-cap".into()], cx);
                super::EdgelessElementToolbarHost::edgeless_element_action(
                    v,
                    EdgelessElementAction::MediaCaption,
                    window,
                    cx,
                );
                assert_eq!(
                    v.active_caption_editor().map(|ed| ed.block_id.as_str()),
                    Some("bm-cap"),
                    "{label}: caption editor must open"
                );
                let _ = v.caption_editor_input(window, cx, |ed| {
                    ed.input.mark(None, chunk, None);
                });
                super::EdgelessElementToolbarHost::edgeless_element_action(
                    v,
                    action.clone(),
                    window,
                    cx,
                );
                assert!(
                    v.active_caption_editor().is_none(),
                    "{label}: toolbar action must close active caption editor"
                );
            })
        })
        .unwrap();
        hw.request_frame();

        if expect_duplicate {
            hw.dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: ui::Keystroke {
                    modifiers: ui::Modifiers::default(),
                    key: "x".into(),
                    key_char: Some("x".into()),
                },
                is_held: false,
                prefer_character_input: false,
            }));
            platform.run_until_parked();
            app.update(|cx| {
                win.update(cx, |v, _, _| {
                    let snap = v.page_snapshot().unwrap();
                    let orig = snap.block("bm-cap").unwrap();
                    assert_eq!(
                        orig.props.get("prop:caption").and_then(|v| v.as_str()),
                        Some(expected_caption.as_str()),
                        "original caption must be committed and stay untouched after Duplicate"
                    );
                    assert!(
                        !v.edgeless.authoring.selection.contains("bm-cap"),
                        "Duplicate must move selection to the new block"
                    );
                    let dup_id = v
                        .edgeless
                        .authoring
                        .selection
                        .iter()
                        .next()
                        .expect("duplicate selected");
                    assert_eq!(
                        snap.block(dup_id)
                            .and_then(|b| b.props.get("prop:caption"))
                            .and_then(|v| v.as_str()),
                        Some(expected_caption.as_str()),
                        "duplicated block must inherit the committed caption"
                    );
                })
            })
            .unwrap();
        }
    }
}

#[cfg(test)]
mod font_and_more {
    use super::{
        BlockContent, BlockSpec, EdgelessElementAction, PageDocSession, click,
        find_surface_element, start_edgeless_toolbar_view,
    };

    #[test]
    fn font_actions_round_trip_v1_and_undo_once_per_choice() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let now = 500;
                let commit = v
                    .page_mut()
                    .unwrap()
                    .structural_edit(now, |page| {
                        page.add_block(
                            "canvas-text",
                            BlockSpec::EdgelessText {
                                xywh: Some("[100,400,220,60]".into()),
                            },
                            Some("surf"),
                            None,
                            now,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                v.did_edgeless_doc_commit(commit, cx);
                v.edgeless_set_selection(
                    ["shape-a", "conn-1", "canvas-text"].map(str::to_string),
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();

        let read_props = |snapshot: &blocksuite_playground_doc::read::PageSnapshot, field: &str| {
            let shape = find_surface_element(snapshot, "shape-a").unwrap().1;
            let connector = find_surface_element(snapshot, "conn-1").unwrap().1;
            let text = snapshot.block("canvas-text").unwrap();
            [
                shape.props.get(field).cloned(),
                connector.props["labelStyle"].get(field).cloned(),
                text.props.get(&format!("prop:{field}")).cloned(),
            ]
        };
        for (action, field, expected) in [
            (
                EdgelessElementAction::SetFontFamily("blocksuite:surface:Poppins"),
                "fontFamily",
                "blocksuite:surface:Poppins",
            ),
            (
                EdgelessElementAction::SetFontWeight("600"),
                "fontWeight",
                "600",
            ),
            (
                EdgelessElementAction::SetItalic(true),
                "fontStyle",
                "italic",
            ),
        ] {
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let before = read_props(v.page_snapshot().unwrap(), field);
                    v.apply_edgeless_element_action(action, cx);
                    let v1 = v.page().unwrap().encode_update_v1().unwrap();
                    let mut peer = PageDocSession::new(crate::HOME_PAGE_ID, 811).unwrap();
                    peer.apply_remote_update_v1(&v1).unwrap();
                    let snapshot = peer.read_page_snapshot().unwrap();
                    assert_eq!(
                        read_props(&snapshot, field),
                        std::array::from_fn(|_| Some(serde_json::json!(expected)))
                    );
                    let undo = v.page_mut().unwrap().undo().unwrap().unwrap();
                    v.did_edgeless_doc_commit(undo, cx);
                    assert_eq!(read_props(v.page_snapshot().unwrap(), field), before);
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn font_weight_and_style_panel_groups_divider_atomic_undo_and_family_fallback() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection(["shape-a".into()], cx);
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontFamily("blocksuite:surface:Inter"),
                    cx,
                );
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontWeightAndStyle {
                        weight: "600",
                        italic: true,
                    },
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();

        // Trigger button displays "Semibold Italic" and submenu shows Normal + divider + Italic.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(
                    EdgelessElementAction::ToggleSubMenu(super::ElementSubMenu::FontWeight),
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        assert_eq!(
            snap.elements
                .get("chrome.edgeless_element_toolbar.font_weight")
                .and_then(|e| e.text.as_deref()),
            Some("Semibold Italic")
        );
        for key in [
            "chrome.edgeless_element_toolbar.font_weight.Light",
            "chrome.edgeless_element_toolbar.font_weight.Regular",
            "chrome.edgeless_element_toolbar.font_weight.Semibold",
            "chrome.edgeless_element_toolbar.font_weight.divider",
            "chrome.edgeless_element_toolbar.font_weight.Light_Italic",
            "chrome.edgeless_element_toolbar.font_weight.Regular_Italic",
            "chrome.edgeless_element_toolbar.font_weight.Semibold_Italic",
        ] {
            assert!(snap.elements.contains_key(key), "missing Inter row {key}");
        }
        assert_eq!(
            snap.elements
                .get("chrome.edgeless_element_toolbar.font_weight.Semibold_Italic")
                .and_then(|e| e.text.as_deref()),
            Some("Semibold Italic")
        );

        // Selecting Light (Normal) clears Italic AND sets 300 in one atomic Undo step.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontWeightAndStyle {
                        weight: "300",
                        italic: false,
                    },
                    cx,
                );
                let shape = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .1;
                assert_eq!(
                    shape.props.get("fontWeight"),
                    Some(&serde_json::json!("300"))
                );
                assert_eq!(
                    shape.props.get("fontStyle"),
                    Some(&serde_json::json!("normal"))
                );
                let undo = v.page_mut().unwrap().undo().unwrap().unwrap();
                v.did_edgeless_doc_commit(undo, cx);
                let shape = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .1;
                assert_eq!(
                    shape.props.get("fontWeight"),
                    Some(&serde_json::json!("600"))
                );
                assert_eq!(
                    shape.props.get("fontStyle"),
                    Some(&serde_json::json!("italic"))
                );
            })
        })
        .unwrap();

        // Switching to Kalam (Normal-only) resets unsupported Italic -> normal while keeping 600,
        // and its submenu has NO divider and NO Italic rows.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontFamily("blocksuite:surface:Kalam"),
                    cx,
                );
                let shape = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .1;
                assert_eq!(
                    shape.props.get("fontWeight"),
                    Some(&serde_json::json!("600"))
                );
                assert_eq!(
                    shape.props.get("fontStyle"),
                    Some(&serde_json::json!("normal"))
                );
                v.apply_edgeless_element_action(
                    EdgelessElementAction::ToggleSubMenu(super::ElementSubMenu::FontWeight),
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        assert!(
            !snap
                .elements
                .contains_key("chrome.edgeless_element_toolbar.font_weight.divider"),
            "Kalam has no Italic group so divider must be omitted"
        );
        assert!(
            !snap
                .elements
                .contains_key("chrome.edgeless_element_toolbar.font_weight.Regular_Italic")
        );

        // Switching from Semibold to OrelegaOne resets unsupported weight 600 -> 400 in 1 Undo step.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontFamily("blocksuite:surface:OrelegaOne"),
                    cx,
                );
                let shape = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .1;
                assert_eq!(
                    shape.props.get("fontWeight"),
                    Some(&serde_json::json!("400"))
                );
                assert_eq!(
                    shape.props.get("fontStyle"),
                    Some(&serde_json::json!("normal"))
                );
                let undo = v.page_mut().unwrap().undo().unwrap().unwrap();
                v.did_edgeless_doc_commit(undo, cx);
                let shape = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .1;
                assert_eq!(
                    shape.props.get("fontWeight"),
                    Some(&serde_json::json!("600"))
                );
            })
        })
        .unwrap();
    }

    #[test]
    fn multiselect_mode_summary_lora_switch_poppins_500_and_int_font_weight() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();

        // Seed 3 text-bearing shapes: [OrelegaOne 400 normal, Inter 600 italic, Inter 600 italic].
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let surface_id = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .0
                    .to_string();
                let commit = v
                    .page_mut()
                    .unwrap()
                    .structural_edit(50, |page| {
                        page.set_surface_element_field(
                            &surface_id,
                            "shape-a",
                            "fontFamily",
                            y_octo::SessionValue::Any(y_octo::Any::String(
                                "blocksuite:surface:OrelegaOne".into(),
                            )),
                            50,
                        )?;
                        page.set_surface_element_field(
                            &surface_id,
                            "shape-a",
                            "fontWeight",
                            y_octo::SessionValue::Any(y_octo::Any::String("400".into())),
                            50,
                        )?;
                        page.set_surface_element_field(
                            &surface_id,
                            "shape-a",
                            "fontStyle",
                            y_octo::SessionValue::Any(y_octo::Any::String("normal".into())),
                            50,
                        )?;
                        for id in ["shape-b", "shape-c"] {
                            page.set_surface_element_field(
                                &surface_id,
                                id,
                                "fontFamily",
                                y_octo::SessionValue::Any(y_octo::Any::String(
                                    "blocksuite:surface:Inter".into(),
                                )),
                                50,
                            )?;
                            page.set_surface_element_field(
                                &surface_id,
                                id,
                                "fontWeight",
                                y_octo::SessionValue::Any(y_octo::Any::String("600".into())),
                                50,
                            )?;
                            page.set_surface_element_field(
                                &surface_id,
                                id,
                                "fontStyle",
                                y_octo::SessionValue::Any(y_octo::Any::String("italic".into())),
                                50,
                            )?;
                        }
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                v.did_edgeless_doc_commit(commit, cx);
            })
        })
        .unwrap();
        hw.request_frame();

        // Multi-select all 3 shapes: mode is Inter 600 italic, trigger shows "Semibold Italic"
        // and opens Inter's Normal + divider + Italic submenu (NOT disabled by first shape's OrelegaOne).
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection(
                    ["shape-a".into(), "shape-b".into(), "shape-c".into()],
                    cx,
                );
                v.apply_edgeless_element_action(
                    EdgelessElementAction::ToggleSubMenu(super::ElementSubMenu::FontWeight),
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        assert_eq!(
            snap.elements
                .get("chrome.edgeless_element_toolbar.font_weight")
                .and_then(|e| e.text.as_deref()),
            Some("Semibold Italic")
        );
        assert!(
            snap.elements
                .contains_key("chrome.edgeless_element_toolbar.font_weight.divider"),
            "Inter mode must open full submenu with divider"
        );

        // Switching to Lora writes (Lora, 600, italic) to ALL 3 shapes in one atomic Undo/Redo step.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontFamily("blocksuite:surface:Lora"),
                    cx,
                );
                for id in ["shape-a", "shape-b", "shape-c"] {
                    let el = find_surface_element(v.page_snapshot().unwrap(), id)
                        .unwrap()
                        .1;
                    assert_eq!(
                        el.props.get("fontFamily"),
                        Some(&serde_json::json!("blocksuite:surface:Lora"))
                    );
                    assert_eq!(el.props.get("fontWeight"), Some(&serde_json::json!("600")));
                    assert_eq!(
                        el.props.get("fontStyle"),
                        Some(&serde_json::json!("italic"))
                    );
                }
                let undo = v.page_mut().unwrap().undo().unwrap().unwrap();
                v.did_edgeless_doc_commit(undo, cx);
                let a = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .1;
                assert_eq!(
                    a.props.get("fontFamily"),
                    Some(&serde_json::json!("blocksuite:surface:OrelegaOne"))
                );
                assert_eq!(a.props.get("fontWeight"), Some(&serde_json::json!("400")));
                assert_eq!(a.props.get("fontStyle"), Some(&serde_json::json!("normal")));
                let b = find_surface_element(v.page_snapshot().unwrap(), "shape-b")
                    .unwrap()
                    .1;
                assert_eq!(
                    b.props.get("fontFamily"),
                    Some(&serde_json::json!("blocksuite:surface:Inter"))
                );
                assert_eq!(b.props.get("fontWeight"), Some(&serde_json::json!("600")));
                assert_eq!(b.props.get("fontStyle"), Some(&serde_json::json!("italic")));
                let redo = v.page_mut().unwrap().redo().unwrap().unwrap();
                v.did_edgeless_doc_commit(redo, cx);
                let a_redo = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .1;
                assert_eq!(
                    a_redo.props.get("fontFamily"),
                    Some(&serde_json::json!("blocksuite:surface:Lora"))
                );
                assert_eq!(
                    a_redo.props.get("fontWeight"),
                    Some(&serde_json::json!("600"))
                );
            })
        })
        .unwrap();

        // Poppins 500 (Medium Normal): re-selecting Poppins preserves 500, and submenu shows Medium.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection(["shape-a".into()], cx);
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontFamily("blocksuite:surface:Poppins"),
                    cx,
                );
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontWeightAndStyle {
                        weight: "500",
                        italic: false,
                    },
                    cx,
                );
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontFamily("blocksuite:surface:Poppins"),
                    cx,
                );
                let a = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .1;
                assert_eq!(
                    a.props.get("fontWeight"),
                    Some(&serde_json::json!("500")),
                    "re-selecting Poppins must preserve 500 Medium"
                );
                v.apply_edgeless_element_action(
                    EdgelessElementAction::ToggleSubMenu(super::ElementSubMenu::FontWeight),
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        assert!(
            snap.elements
                .contains_key("chrome.edgeless_element_toolbar.font_weight.Medium"),
            "Poppins submenu must include Medium (500)"
        );

        // Integer fontWeight 600 + italic switching to OrelegaOne resets to "400" + "normal".
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let surface_id = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .0
                    .to_string();
                let commit = v
                    .page_mut()
                    .unwrap()
                    .structural_edit(90, |page| {
                        page.set_surface_element_field(
                            &surface_id,
                            "shape-a",
                            "fontWeight",
                            y_octo::SessionValue::Any(y_octo::Any::BigInt64(600)),
                            90,
                        )?;
                        page.set_surface_element_field(
                            &surface_id,
                            "shape-a",
                            "fontStyle",
                            y_octo::SessionValue::Any(y_octo::Any::String("italic".into())),
                            90,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                v.did_edgeless_doc_commit(commit, cx);
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontFamily("blocksuite:surface:OrelegaOne"),
                    cx,
                );
                let a = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .1;
                assert_eq!(a.props.get("fontWeight"), Some(&serde_json::json!("400")));
                assert_eq!(a.props.get("fontStyle"), Some(&serde_json::json!("normal")));

                // 2 empty shapes (default 400 normal) + 1 text-bearing shape (Inter 600 italic):
                // empty shapes must not skew mode; switching to Lora preserves 600 italic.
                let commit = v
                    .page_mut()
                    .unwrap()
                    .structural_edit(110, |page| {
                        for id in ["shape-b", "shape-c"] {
                            page.set_surface_element_field(
                                &surface_id,
                                id,
                                "text",
                                y_octo::SessionValue::Any(y_octo::Any::String(String::new())),
                                110,
                            )?;
                            page.set_surface_element_field(
                                &surface_id,
                                id,
                                "fontWeight",
                                y_octo::SessionValue::Any(y_octo::Any::String("400".into())),
                                110,
                            )?;
                            page.set_surface_element_field(
                                &surface_id,
                                id,
                                "fontStyle",
                                y_octo::SessionValue::Any(y_octo::Any::String("normal".into())),
                                110,
                            )?;
                        }
                        page.set_surface_element_field(
                            &surface_id,
                            "shape-a",
                            "fontFamily",
                            y_octo::SessionValue::Any(y_octo::Any::String(
                                "blocksuite:surface:Inter".into(),
                            )),
                            110,
                        )?;
                        page.set_surface_element_field(
                            &surface_id,
                            "shape-a",
                            "fontWeight",
                            y_octo::SessionValue::Any(y_octo::Any::String("600".into())),
                            110,
                        )?;
                        page.set_surface_element_field(
                            &surface_id,
                            "shape-a",
                            "fontStyle",
                            y_octo::SessionValue::Any(y_octo::Any::String("italic".into())),
                            110,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                v.did_edgeless_doc_commit(commit, cx);
                v.edgeless_set_selection(
                    ["shape-a".into(), "shape-b".into(), "shape-c".into()],
                    cx,
                );
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFontFamily("blocksuite:surface:Lora"),
                    cx,
                );
                let a = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                    .unwrap()
                    .1;
                assert_eq!(
                    a.props.get("fontFamily"),
                    Some(&serde_json::json!("blocksuite:surface:Lora"))
                );
                assert_eq!(a.props.get("fontWeight"), Some(&serde_json::json!("600")));
                assert_eq!(a.props.get("fontStyle"), Some(&serde_json::json!("italic")));
            })
        })
        .unwrap();
    }

    #[test]
    fn multiselect_font_weight_tie_picks_smallest_numeric_weight_in_both_paint_orders() {
        for (w1, w2) in [("600", "400"), ("400", "600")] {
            let (_platform, app, win, hw) = start_edgeless_toolbar_view();
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let surface_id = find_surface_element(v.page_snapshot().unwrap(), "shape-a")
                        .unwrap()
                        .0
                        .to_string();
                    let commit = v
                        .page_mut()
                        .unwrap()
                        .structural_edit(120, |page| {
                            for (id, weight) in [("shape-a", w1), ("shape-b", w2)] {
                                page.set_surface_element_field(
                                    &surface_id,
                                    id,
                                    "fontFamily",
                                    y_octo::SessionValue::Any(y_octo::Any::String(
                                        "blocksuite:surface:Inter".into(),
                                    )),
                                    120,
                                )?;
                                page.set_surface_element_field(
                                    &surface_id,
                                    id,
                                    "fontWeight",
                                    y_octo::SessionValue::Any(y_octo::Any::String(weight.into())),
                                    120,
                                )?;
                                page.set_surface_element_field(
                                    &surface_id,
                                    id,
                                    "fontStyle",
                                    y_octo::SessionValue::Any(y_octo::Any::String("normal".into())),
                                    120,
                                )?;
                            }
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    v.did_edgeless_doc_commit(commit, cx);
                    v.edgeless_set_selection(["shape-a".into(), "shape-b".into()], cx);
                })
            })
            .unwrap();
            hw.request_frame();

            let snap_frame = app
                .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
                .unwrap();
            assert_eq!(
                snap_frame
                    .elements
                    .get("chrome.edgeless_element_toolbar.font_weight")
                    .and_then(|e| e.text.as_deref()),
                Some("Regular"),
                "order ({w1}, {w2}): expected Regular on tie"
            );

            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.apply_edgeless_element_action(
                        EdgelessElementAction::SetFontFamily("blocksuite:surface:Lora"),
                        cx,
                    );
                    let snap = v.page_snapshot().unwrap();
                    for id in ["shape-a", "shape-b"] {
                        let el = find_surface_element(snap, id).unwrap().1;
                        assert_eq!(
                            el.props.get("fontFamily"),
                            Some(&serde_json::json!("blocksuite:surface:Lora")),
                            "order ({w1}, {w2}) {id}"
                        );
                        assert_eq!(
                            el.props.get("fontWeight"),
                            Some(&serde_json::json!("400")),
                            "order ({w1}, {w2}) {id} must write back smallest numeric tie weight 400"
                        );
                    }

                    // 1-step Undo must restore original Inter + [w1, w2].
                    let undo = v.page_mut().unwrap().undo().unwrap().unwrap();
                    v.did_edgeless_doc_commit(undo, cx);
                    let restored = v.page_snapshot().unwrap();
                    for (id, orig_weight) in [("shape-a", w1), ("shape-b", w2)] {
                        let el = find_surface_element(restored, id).unwrap().1;
                        assert_eq!(
                            el.props.get("fontFamily"),
                            Some(&serde_json::json!("blocksuite:surface:Inter")),
                            "order ({w1}, {w2}) undo {id} family"
                        );
                        assert_eq!(
                            el.props.get("fontWeight"),
                            Some(&serde_json::json!(orig_weight)),
                            "order ({w1}, {w2}) undo {id} weight"
                        );
                    }
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn more_menu_copies_links_for_block_and_surface_selections() {
        use crate::{BlockLink, block_link::ParsedBlockLink};

        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        for (origin, ids, expected_query, blocks, elements) in [
            (
                None,
                &["shape-a"][..],
                "elementIds=shape-a",
                &[][..],
                &["shape-a"][..],
            ),
            (
                Some("https://docs.example.test"),
                &["shape-b", "shape-a"][..],
                "elementIds=shape-a%2Cshape-b",
                &[][..],
                &["shape-a", "shape-b"][..],
            ),
            (
                Some("http://127.0.0.1:8080"),
                &["note-main"][..],
                "blockIds=note-main",
                &["note-main"][..],
                &[][..],
            ),
            (
                Some("https://docs.example.test"),
                &["frame-outer"][..],
                "blockIds=frame-outer",
                &["frame-outer"][..],
                &[][..],
            ),
            (
                Some("https://docs.example.test"),
                &["note-main", "shape-a"][..],
                "blockIds=note-main&elementIds=shape-a",
                &["note-main"][..],
                &["shape-a"][..],
            ),
        ] {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.set_block_link_origin(origin);
                    view.edgeless_set_selection(ids.iter().map(|id| (*id).to_owned()), cx);
                })
            })
            .unwrap();
            let origin = origin.unwrap_or("https://app.affine.pro");
            let url = copy_selection_link(&app, win, &hw, &platform);
            assert_eq!(
                url,
                format!("{origin}/workspace/w/doc%3Ahome?mode=edgeless&{expected_query}")
            );
            assert_eq!(
                BlockLink::parse(&url),
                Some(ParsedBlockLink::Edgeless {
                    origin: origin.into(),
                    workspace_id: "w".into(),
                    doc_id: crate::HOME_PAGE_ID.into(),
                    block_ids: blocks.iter().map(|id| (*id).to_owned()).collect(),
                    element_ids: elements.iter().map(|id| (*id).to_owned()).collect(),
                }),
                "{url}"
            );
        }
    }

    #[test]
    fn more_menu_preserves_self_hosted_port_at_desktop_and_tablet_widths() {
        use ui::AppContext as _;

        for (width, height) in [(1280, 800), (390, 844)] {
            let platform = ui::HeadlessPlatform::new(width, height, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|cx| {
                            crate::PlaygroundView::with_options(
                                crate::PlaygroundOptions {
                                    mode: crate::PlaygroundMode::Edgeless,
                                    form_factor: crate::block_flow::FormFactor::Tablet,
                                    ..Default::default()
                                },
                                cx,
                            )
                        })
                    })
                })
                .unwrap();
            let hw = platform.windows().into_iter().next().unwrap();
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.set_edgeless_camera(700.0, 300.0, 1.0, cx);
                    view.set_block_link_origin(Some("https://notes.example.org:8443"));
                    view.edgeless_set_selection(["collect".into()], cx);
                })
            })
            .unwrap();
            assert_eq!(
                copy_selection_link(&app, win, &hw, &platform),
                "https://notes.example.org:8443/workspace/showcase/doc%3Ahome?mode=edgeless&elementIds=collect",
                "{width}x{height}"
            );
        }
    }

    fn copy_selection_link(
        app: &ui::ApplicationHandle,
        win: ui::WindowHandle<crate::PlaygroundView>,
        hw: &ui::HeadlessWindow,
        platform: &ui::HeadlessPlatform,
    ) -> String {
        app.update(|cx| cx.write_to_clipboard(ui::ClipboardItem::new_string(String::new())));
        for id in [
            "chrome.edgeless_element_toolbar.more",
            "chrome.edgeless_element_toolbar.more.copy_element_link",
        ] {
            click(app, win, hw, platform, id);
        }
        app.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .unwrap()
    }

    #[test]
    fn more_actions_copy_and_wrap_single_shape() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        let select = |id: &str| {
            app.update(|cx| win.update(cx, |v, _, cx| v.edgeless_set_selection([id.into()], cx)))
                .unwrap();
            hw.request_frame();
        };
        select("shape-a");
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(EdgelessElementAction::CopyAsMarkdown, cx);
                assert_eq!(
                    cx.read_from_clipboard().unwrap().text().as_deref(),
                    Some("Collect")
                );
            })
        })
        .unwrap();
        select("note-main");
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(EdgelessElementAction::CopyAsMarkdown, cx);
                let item = cx.read_from_clipboard().unwrap();
                let text = item.text().unwrap();
                assert!(text.starts_with("### Sprint Plan\n"), "{text}");
                assert!(text.contains("Second section splits into a new note."));
            })
        })
        .unwrap();
        for action in [
            EdgelessElementAction::GroupSection,
            EdgelessElementAction::WrapInFrame,
        ] {
            select("shape-a");
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                let before = v.page_snapshot().unwrap().clone();
                v.apply_edgeless_element_action(action, cx);
                let created = v.edgeless.authoring.selection.first().unwrap();
                assert_ne!(created, "shape-a");
                let snapshot = v.page_snapshot().unwrap();
                if let Some((_, element)) = find_surface_element(snapshot, created) {
                    assert!(matches!(
                        &element.kind,
                        blocksuite_playground_doc::read::SurfaceElementKind::Group { children, .. }
                            if children == &["shape-a"]
                    ));
                } else {
                    assert!(matches!(
                        snapshot.block(created).unwrap().content,
                        BlockContent::Frame { .. }
                    ));
                }
                let undo = v.page_mut().unwrap().undo().unwrap().unwrap();
                v.did_edgeless_doc_commit(undo, cx);
                assert_eq!(v.page_snapshot().unwrap(), &before);
            })
            })
            .unwrap();
        }
    }
}
