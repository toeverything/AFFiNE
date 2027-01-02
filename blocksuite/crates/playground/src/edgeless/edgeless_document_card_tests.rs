//! Pointer, clipboard, and history tests for document cards on the canvas.

use blocksuite_playground_doc::{read::BlockContent, schema::BlockSpec};
use ui::Modifiers;

use super::{
    edgeless_canvas_media_tests::{
        caption_of, click, command, frame, keystroke, save_evidence, seed_canvas_blocks,
    },
    edgeless_toolbar_tests::start_edgeless_toolbar_view,
};

type Win = ui::WindowHandle<crate::PlaygroundView>;

fn seed_document_cards(app: &ui::ApplicationHandle, win: Win) {
    use y_octo::{Any, SessionValue};

    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.state
                .workspace
                .create_page("grove", "Alder reference", 200)
                .unwrap();
            let target = view.state.workspace.ensure_page("grove").unwrap();
            target
                .add_block(
                    "target-root",
                    BlockSpec::Page {
                        title: "Alder reference".into(),
                    },
                    None,
                    None,
                    201,
                )
                .unwrap();
            let params = serde_json::json!({
                "mode": "edgeless",
                "blockIds": ["target-note", "target-frame"],
                "elementIds": ["target-shape"],
            });
            let commit = view
                .page_mut()
                .unwrap()
                .structural_edit(240, |page| {
                    for (id, x, index, spec) in [
                        (
                            "card-a",
                            115.0,
                            "aP",
                            BlockSpec::EmbedLinkedDoc {
                                page_id: "grove".into(),
                                style: "horizontal".into(),
                                caption: "Original caption".into(),
                            },
                        ),
                        (
                            "card-b",
                            455.0,
                            "aQ",
                            BlockSpec::EmbedLinkedDoc {
                                page_id: "grove".into(),
                                style: "horizontal".into(),
                                caption: String::new(),
                            },
                        ),
                        (
                            "synced",
                            795.0,
                            "aR",
                            BlockSpec::EmbedSyncedDoc {
                                page_id: "grove".into(),
                                caption: String::new(),
                            },
                        ),
                    ] {
                        page.add_block(id, spec, Some("surf"), None, 240)?;
                        page.set_block_xywh(id, [x, 440.0, 320.0, 114.0], 240)?;
                        page.set_block_index(id, index, 240)?;
                        page.set_block_prop(
                            id,
                            "prop:params",
                            blocksuite_playground_doc::schema::json_to_session_value(&params),
                            240,
                        )?;
                    }
                    page.set_block_prop(
                        "card-b",
                        "prop:title",
                        SessionValue::Any(Any::String("Second alias".into())),
                        240,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            view.did_edgeless_doc_commit(commit, cx);
            view.refresh_document();
            view.set_block_link_origin(Some("https://docs.example.test"));
        })
        .unwrap()
    });
}

#[test]
fn media_card_routes_and_clipboard_preserve_document_targets() {
    use crate::{directory::EditorDocMode, overlays::ReferenceOpenMode};

    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    seed_canvas_blocks(&app, win);
    seed_document_cards(&app, win);
    let requests = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let requests = requests.clone();
            v.set_open_doc_handler(move |request, _, _| requests.borrow_mut().push(request));
        })
        .unwrap()
    });
    for (id, url) in [
        (
            "card-a",
            "https://docs.example.test/workspace/w/grove?mode=edgeless&blockIds=target-note%2Ctarget-frame&elementIds=target-shape",
        ),
        (
            "synced",
            "https://docs.example.test/workspace/w/grove?mode=edgeless&blockIds=target-note%2Ctarget-frame&elementIds=target-shape",
        ),
        ("bm-style", "https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
    ] {
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.edgeless_set_selection([id.into()], cx)
            })
        })
        .unwrap();
        click(
            &app,
            win,
            &hw,
            &platform,
            "chrome.edgeless_element_toolbar.media_copy_link",
        );
        assert_eq!(
            app.update(|cx| cx.read_from_clipboard().unwrap().text())
                .as_deref(),
            Some(url)
        );
    }
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.edgeless_set_selection(["card-a".into()], cx)
        })
    })
    .unwrap();
    for (button, mode) in [
        (
            "chrome.edgeless_element_toolbar.media_open",
            ReferenceOpenMode::ActiveView,
        ),
        (
            "chrome.edgeless_element_toolbar.more.open_center_peek",
            ReferenceOpenMode::CenterPeek,
        ),
        (
            "chrome.edgeless_element_toolbar.more.open_new_tab",
            ReferenceOpenMode::NewTab,
        ),
        (
            "chrome.edgeless_element_toolbar.more.open_split_view",
            ReferenceOpenMode::SplitView,
        ),
    ] {
        if mode != ReferenceOpenMode::ActiveView {
            click(
                &app,
                win,
                &hw,
                &platform,
                "chrome.edgeless_element_toolbar.more",
            );
        }
        click(&app, win, &hw, &platform, button);
        let request = requests.borrow_mut().pop().unwrap();
        assert_eq!(request.doc_id, "grove");
        assert_eq!(request.mode, Some(EditorDocMode::Edgeless));
        assert_eq!(request.block_ids, ["target-note", "target-frame"]);
        assert_eq!(request.element_ids, ["target-shape"]);
        assert_eq!(request.open_mode, mode);
    }
    assert!(requests.borrow().is_empty());
}

#[test]
fn media_card_self_links_block_active_view_but_keep_other_destinations() {
    use crate::{PlaygroundMode, directory::EditorDocMode, overlays::ReferenceOpenMode};
    use y_octo::{Any, SessionValue};

    const OPEN: &str = "chrome.edgeless_element_toolbar.media_open";
    const MORE: &str = "chrome.edgeless_element_toolbar.more";
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    seed_document_cards(&app, win);
    let doc_id = app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let doc_id = view.active_doc_id().unwrap().to_owned();
            let params = serde_json::json!({"mode": "page", "blockIds": ["note-p1"]});
            let commit = view
                .page_mut()
                .unwrap()
                .structural_edit(260, |page| {
                    for id in ["card-a", "synced"] {
                        page.set_block_prop(
                            id,
                            "prop:pageId",
                            SessionValue::Any(Any::String(doc_id.clone())),
                            260,
                        )?;
                        page.set_block_prop(
                            id,
                            "prop:params",
                            blocksuite_playground_doc::schema::json_to_session_value(&params),
                            260,
                        )?;
                    }
                    Ok(())
                })
                .unwrap()
                .unwrap();
            view.did_edgeless_doc_commit(commit, cx);
            doc_id
        })
        .unwrap()
    });
    let select = |id: &str| {
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.edgeless_set_selection([id.into()], cx)
            })
        })
        .unwrap();
    };
    for id in ["card-a", "synced"] {
        select(id);
        click(&app, win, &hw, &platform, OPEN);
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert_eq!(
                    view.mode(),
                    PlaygroundMode::Edgeless,
                    "self-link must keep Edgeless"
                );
                assert_eq!(view.active_doc_id(), Some(doc_id.as_str()));
                assert!(view.last_opened_embed_doc().is_none());
            })
        })
        .unwrap();
    }

    let requests = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    app.update(|cx| {
        win.update(cx, |view, _, _| {
            let requests = requests.clone();
            view.set_open_doc_handler(move |request, _, _| requests.borrow_mut().push(request));
        })
    })
    .unwrap();
    for id in ["card-a", "synced"] {
        select(id);
        click(&app, win, &hw, &platform, OPEN);
        click(&app, win, &hw, &platform, MORE);
        click(
            &app,
            win,
            &hw,
            &platform,
            "chrome.edgeless_element_toolbar.more.open_this_doc",
        );
        assert!(requests.borrow().is_empty());
        for (item, mode) in [
            ("open_new_tab", ReferenceOpenMode::NewTab),
            ("open_split_view", ReferenceOpenMode::SplitView),
            ("open_center_peek", ReferenceOpenMode::CenterPeek),
        ] {
            click(&app, win, &hw, &platform, &format!("{MORE}.{item}"));
            let request = requests.borrow_mut().pop().unwrap();
            assert_eq!(request.doc_id, doc_id);
            assert_eq!(request.mode, Some(EditorDocMode::Page));
            assert_eq!(request.block_ids, ["note-p1"]);
            assert!(request.element_ids.is_empty());
            assert_eq!(request.open_mode, mode);
            if mode != ReferenceOpenMode::CenterPeek {
                click(&app, win, &hw, &platform, MORE);
            }
        }
    }
}

#[test]
fn media_card_description_is_per_card_and_can_be_reopened_reset_and_undone() {
    use ui::EntityInputHandler;

    const EDIT: &str = "chrome.edgeless_element_toolbar.media_edit_description";
    const SAVE: &str = "overlay.embed_toolbar.card_edit_prompt.save";
    const RESET: &str = "overlay.embed_toolbar.card_edit_prompt.reset";

    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    seed_document_cards(&app, win);
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.edgeless_set_selection(["card-a".into()], cx)
        })
    })
    .unwrap();
    frame(&app, win, &hw);
    save_evidence(&app, win, "media-card-toolbar.png");
    click(&app, win, &hw, &platform, EDIT);
    platform.advance_clock(std::time::Duration::from_millis(180));
    frame(&app, win, &hw);
    save_evidence(&app, win, "media-card-editor.png");
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            let (prompt, _) = view.overlays.card_alias_prompt().unwrap();
            assert_eq!(prompt.input.text(), "Alder reference");
            view.replace_text_in_range(None, "Cedar brief", window, cx);
        })
    })
    .unwrap();
    keystroke(&app, win, &hw, &platform, "tab", Modifiers::default());
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            view.replace_text_in_range(None, "Tall trees", window, cx);
        })
    })
    .unwrap();
    click(&app, win, &hw, &platform, SAVE);
    let check_title = |expected: Option<&str>| {
        app.update(|cx| win.update(cx, |view, _, _| {
            let snap = view.page_snapshot().unwrap();
            let card = snap.block("card-a").unwrap();
            assert_eq!(card.props.get("prop:title").and_then(serde_json::Value::as_str), expected);
            assert_eq!(snap.block("card-b").unwrap().props["prop:title"].as_str(), Some("Second alias"));
            assert_eq!(caption_of(view, "card-a").as_deref(), Some("Original caption"));
            let source = view.state.workspace.page("grove").unwrap().read_page_snapshot().unwrap();
            assert!(matches!(&source.root.unwrap().content, BlockContent::Page { title } if title.plain == "Alder reference"));
        })).unwrap();
    };
    check_title(Some("Cedar brief"));
    click(&app, win, &hw, &platform, EDIT);
    app.update(|cx| {
        win.update(cx, |view, _, _| {
            let (prompt, edit) = view.overlays.card_alias_prompt().unwrap();
            assert_eq!(prompt.input.text(), "Cedar brief");
            assert_eq!(edit.description.text(), "Tall trees");
        })
    })
    .unwrap();
    click(&app, win, &hw, &platform, RESET);
    check_title(None);
    keystroke(&app, win, &hw, &platform, "z", command());
    check_title(Some("Cedar brief"));
    keystroke(&app, win, &hw, &platform, "z", command());
    check_title(None);
    click(&app, win, &hw, &platform, EDIT);
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            view.replace_text_in_range(None, "Blocked write", window, cx);
            view.set_edgeless_readonly(true, window, cx);
            view.dispatch_overlay(crate::overlays::OverlayEvent::BookmarkApply, window, cx);
            view.set_media_card_alias("card-a", Some("Blocked write".into()), None, window, cx)
                .unwrap();
        })
    })
    .unwrap();
    check_title(None);
    app.update(|cx| win.update(cx, |view, _, cx| view.set_readonly_immediate(true, cx)))
        .unwrap();
    assert!(!frame(&app, win, &hw).elements.contains_key(EDIT));
}

#[test]
fn media_card_alias_readonly_transition_discards_input_and_stale_actions() {
    use crate::overlays::OverlayEvent;
    use ui::PlatformWindow;

    const EDIT: &str = "chrome.edgeless_element_toolbar.media_edit_description";
    let mut results = Vec::new();
    for (immediate, event) in [
        (false, OverlayEvent::BookmarkApply),
        (true, OverlayEvent::CardAliasReset),
    ] {
        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        seed_document_cards(&app, win);
        let before = app
            .update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.edgeless_set_selection(["card-b".into()], cx);
                    view.local_commits()
                })
            })
            .unwrap();
        click(&app, win, &hw, &platform, EDIT);
        frame(&app, win, &hw);
        let mut platform_window = hw.clone();
        let mut input = platform_window
            .take_input_handler()
            .expect("open alias must have a platform text handler");
        input.replace_text_in_range(None, "Unsaved alias");
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert_eq!(
                    view.overlays.card_alias_prompt().unwrap().0.input.text(),
                    "Unsaved alias"
                );
                if immediate {
                    view.set_readonly_immediate(true, cx);
                } else {
                    view.set_edgeless_readonly(true, window, cx);
                }
            })
        })
        .unwrap();
        input.replace_text_in_range(None, " after readonly");
        let result = app
            .update(|cx| {
                win.update(cx, |view, window, cx| {
                    let remaining_input = view
                        .overlays
                        .card_alias_prompt()
                        .map(|(prompt, _)| prompt.input.text().to_owned());
                    view.dispatch_overlay(event, window, cx);
                    let snapshot = view.page_snapshot().unwrap();
                    let card = snapshot.block("card-b").unwrap();
                    assert_eq!(card.props["prop:title"].as_str(), Some("Second alias"));
                    let body = &snapshot.block("note-p1").unwrap().content;
                    assert!(
                        matches!(body, BlockContent::Paragraph { text, .. } if text.plain == "Sprint Plan"),
                        "stale platform input must leave the note body unchanged"
                    );
                    assert!(view.editor.preedit.is_none());
                    assert_eq!(view.local_commits(), before);
                    (immediate, remaining_input)
                })
            })
            .unwrap();
        results.push(result);
    }
    assert_eq!(
        results,
        [(false, None), (true, None)],
        "readonly must close alias input even with a retained platform handler"
    );
}

#[test]
fn media_card_alias_wheel_keeps_canvas_still_inside_and_pans_outside() {
    use ui::{PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, point, px};

    const EDIT: &str = "chrome.edgeless_element_toolbar.media_edit_description";
    const PROMPT: &str = "overlay.embed_toolbar.card_edit_prompt";
    const TITLE: &str = "overlay.embed_toolbar.card_edit_prompt.title";
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    seed_document_cards(&app, win);
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.edgeless_set_selection(["card-a".into()], cx)
        })
    })
    .unwrap();
    click(&app, win, &hw, &platform, EDIT);

    let camera_y = || {
        app.update(|cx| win.update(cx, |view, _, _| view.edgeless_camera().pan_y))
            .unwrap()
    };
    let wheel = |position, dy| {
        hw.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position,
            ..Default::default()
        }));
        hw.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
            source: ScrollSource::Pointer,
            ..Default::default()
        }));
        platform.run_until_parked();
        frame(&app, win, &hw)
    };
    let initial = frame(&app, win, &hw);
    let prompt = initial.elements[PROMPT].bounds;
    let viewport = initial.elements["edgeless.viewport"].bounds;
    let outside_x = viewport.x + viewport.width - 30.0;
    assert!(outside_x > prompt.x + prompt.width);
    let before_outside = camera_y();
    let after_outside = wheel(point(px(outside_x), px(prompt.y + 8.0)), -26.0);
    let before_inside = camera_y();
    assert_ne!(before_outside, before_inside, "outside wheel must pan");

    let title = after_outside.elements[TITLE].bounds;
    let after_inside = wheel(
        point(
            px(title.x + title.width / 2.0),
            px(title.y + title.height / 2.0),
        ),
        -1800.0,
    );
    let after_inside_y = camera_y();
    assert_eq!(
        (after_inside_y, after_inside.elements.contains_key(PROMPT)),
        (before_inside, true),
        "title wheel must keep both canvas position and alias anchor"
    );
}

#[test]
fn active_note_deleted_synced_doc_card_selects_only_and_overlay_scene_skips_presence_scan() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use blocksuite_editor::directory::{
        DirectoryError, DocPresence, DocQueryPage, DocQueryRequest, EditorDocId, EditorDocMode,
        EditorDocPreview, EditorDocSummary, InMemoryDocDirectory, WorkspaceDocDirectory,
    };
    use blocksuite_playground_doc::schema::BlockSpec;
    use ui::Modifiers;

    use super::active_note_interaction_tests::{
        center, click_pt, enter_note_edit, new_page_doc, spawn_edgeless_view,
    };
    use crate::{HOME_PAGE_ID, PlaygroundMode, PlaygroundTheme};

    struct CountingPresenceDir {
        inner: InMemoryDocDirectory,
        presence_calls: Arc<AtomicUsize>,
    }

    impl WorkspaceDocDirectory for CountingPresenceDir {
        fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
            self.inner.query_linked_docs(req)
        }

        fn rename_doc_title(
            &mut self,
            id: &EditorDocId,
            title: &str,
        ) -> Result<EditorDocSummary, DirectoryError> {
            self.inner.rename_doc_title(id, title)
        }

        fn create_linked_doc(
            &mut self,
            title: &str,
            mode: EditorDocMode,
            intent_id: Option<&str>,
        ) -> Result<EditorDocSummary, DirectoryError> {
            self.inner.create_linked_doc(title, mode, intent_id)
        }

        fn has_create_intent(&self, intent_id: &str) -> bool {
            self.inner.has_create_intent(intent_id)
        }

        fn is_create_intent_linked(&self, intent_id: &str) -> bool {
            self.inner.is_create_intent_linked(intent_id)
        }

        fn mark_create_intent_linked(&mut self, intent_id: &str) {
            self.inner.mark_create_intent_linked(intent_id);
        }

        fn mark_doc_root_registered(&mut self, id: &EditorDocId) {
            self.inner.mark_doc_root_registered(id);
        }

        fn doc_presence(&self, id: &EditorDocId) -> DocPresence {
            self.presence_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.doc_presence(id)
        }

        fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
            self.inner.doc_preview(id)
        }

        fn doc_snapshot(
            &self,
            id: &EditorDocId,
        ) -> Option<Arc<blocksuite_playground_doc::read::PageSnapshot>> {
            self.inner.doc_snapshot(id)
        }
    }

    let mut doc = new_page_doc("active-note-deleted-synced-card", 81);
    let _ = doc
        .workspace
        .page_mut(HOME_PAGE_ID)
        .unwrap()
        .structural_edit(300, |p| {
            p.add_block(
                "note-synced",
                BlockSpec::Note {
                    xywh: Some("[0,0,640,480]".into()),
                },
                Some("root"),
                None,
                300,
            )?;
            p.add_block(
                "synced-del",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "doc:gone".into(),
                    caption: "Deleted caption".into(),
                },
                Some("note-synced"),
                None,
                300,
            )?;
            p.add_block(
                "synced-live",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "doc:other".into(),
                    caption: String::new(),
                },
                Some("note-synced"),
                None,
                300,
            )?;
            Ok(())
        });

    let (platform, app, win, hw) = spawn_edgeless_view(doc, PlaygroundTheme::Light);
    let presence_calls = Arc::new(AtomicUsize::new(0));
    let mut inner = InMemoryDocDirectory::new();
    inner.upsert(EditorDocSummary {
        id: EditorDocId::new("doc:other"),
        title: "Other".into(),
        mode: EditorDocMode::Page,
        updated_at_ms: 1_000,
    });
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_doc_directory(Box::new(CountingPresenceDir {
                inner,
                presence_calls: Arc::clone(&presence_calls),
            }));
            cx.notify();
        })
        .unwrap();
    });

    enter_note_edit(
        &app,
        win,
        &hw,
        &platform,
        "note-synced",
        (-80.0, -50.0),
        1.0,
    );
    let snap = frame(&app, win, &hw);
    let del_card = snap.elements["page.block.synced-del.embed_card"].bounds;
    assert!(
        (del_card.height - 80.0).abs() <= 1.0,
        "deleted synced card hit rect must match 80px card body without caption: {del_card:?}"
    );
    let del_cap = snap.elements["page.block.synced-del.caption"].bounds;
    assert!(
        del_cap.y >= del_card.y + del_card.height - 0.5,
        "caption must sit below the 80px card hit rect: card={del_card:?}, cap={del_cap:?}"
    );

    // Single-click and double-click on deleted card in active note: select only, never open.
    let (dx, dy) = center(&del_card);
    click_pt(&platform, &hw, dx, dy, 1, Modifiers::default());
    click_pt(&platform, &hw, dx, dy, 2, Modifiers::default());
    let (opened_after_del, selected_del) = app.update(|cx| {
        let v = win.read(cx).unwrap();
        (
            v.last_opened_embed_doc.clone(),
            v.editor.block_selection.iter().any(|id| id == "synced-del"),
        )
    });
    assert!(selected_del, "deleted card click must select synced-del");
    assert_eq!(
        opened_after_del, None,
        "deleted card double-click in active_note must not open doc"
    );

    // Readonly single-click on deleted card in active note: still must not open.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_page_readonly(true, cx);
        })
        .unwrap();
    });
    let snap_ro = frame(&app, win, &hw);
    let (rx, ry) = center(&snap_ro.elements["page.block.synced-del.embed_card"].bounds);
    click_pt(&platform, &hw, rx, ry, 1, Modifiers::default());
    let opened_ro = app.update(|cx| win.read(cx).unwrap().last_opened_embed_doc.clone());
    assert_eq!(
        opened_ro, None,
        "deleted card readonly click in active_note must not open doc"
    );

    // Restore writable mode: positive control double-click on live card opens doc:other.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_page_readonly(false, cx);
        })
        .unwrap();
    });
    let snap_live = frame(&app, win, &hw);
    let (lx, ly) = center(&snap_live.elements["page.block.synced-live.embed_card"].bounds);
    click_pt(&platform, &hw, lx, ly, 2, Modifiers::default());
    let opened_live = app.update(|cx| win.read(cx).unwrap().last_opened_embed_doc.clone());
    assert_eq!(
        opened_live.as_deref(),
        Some("doc:other"),
        "live synced card double-click in active_note must still open doc:other"
    );

    // Zero O(N) scroll scan check: overlay_scene() must perform 0 doc_presence() calls.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.mode = PlaygroundMode::Page;
            cx.notify();
        })
        .unwrap();
    });
    let _ = frame(&app, win, &hw);
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let layout = v.flow_layout().unwrap();
            let page_snap = v.page_snapshot().unwrap();
            let local_collapsed = v.flow.local_collapsed.clone();
            presence_calls.store(0, Ordering::SeqCst);
            let _scene = v.overlay_scene(
                &page_snap,
                &layout,
                ui::Direction::Ltr,
                None,
                &local_collapsed,
            );
            assert_eq!(
                presence_calls.load(Ordering::SeqCst),
                0,
                "overlay_scene() must not re-scan doc_presence() on every scroll frame"
            );
        })
        .unwrap();
    });
}
