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
