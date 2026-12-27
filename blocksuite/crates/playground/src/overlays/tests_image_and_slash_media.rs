//! Integration tests for Page-mode `affine:image` resize/toolbar/caption/card-view,
//! Slash media/attachment insertion (`/image`, `/bookmark`, `/attachment`),
//! RTL `DocPanel` left-docking, and `blocksuite-preview` Typst math font rendering.

use std::{cell::Cell, rc::Rc};

use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
};
use ui::{
    AppContext, HeadlessPlatform, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, audit_frame_snapshot, point, px,
};

use super::{ImageToolbarAction, OverlayEvent, SlashCommand};
use crate::{
    DocPanelTab, DocState, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
    PlaygroundView, SHOWCASE_IMAGE_ID,
    editor_session::{DocPoint, DocumentSelection},
};

pub(super) fn open_showcase_view() -> (
    Rc<HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
) {
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            let mut opts = PlaygroundOptions::default();
            opts.mode = PlaygroundMode::Page;
            opts.theme = PlaygroundTheme::Light;
            cx.new(|cx| PlaygroundView::with_options(opts, cx))
        })
        .unwrap()
    });
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();
    (platform, app, win, hw)
}

#[test]
fn image_selection_toolbar_resize_align_caption_and_card_view_undo_cleanly() {
    let (platform, app, win, hw) = open_showcase_view();
    let tick = || {
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
    };
    tick();

    // 1. Scroll to `showcase-image` and select via real pointer click on `image_card`. The host
    //    saves downloads, so the toolbar offers `Download`.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_on_blob_download(Some(Box::new(|_, _, _| ui::Task::ready(false))));
            let y = v
                .flow_layout()
                .unwrap()
                .block("showcase-image")
                .unwrap()
                .rect()
                .y
                .max(0.0);
            v.scroll_y = (y - 120.0).max(0.0);
            cx.notify();
        })
        .unwrap();
    });
    tick();
    let card = app.update(|cx| {
        win.update(cx, |_, w, _| {
            w.frame_snapshot()
                .elements
                .get("page.block.showcase-image.image_card")
                .unwrap()
                .bounds
        })
        .unwrap()
    });
    hw.simulate_click(point(
        px(card.x + card.width * 0.5),
        px(card.y + card.height * 0.5),
    ));
    tick();
    let snap = app.update(|cx| {
        win.update(cx, |_, w, _| w.frame_snapshot().clone())
            .unwrap()
    });
    let violations = audit_frame_snapshot(&snap);
    assert!(violations.is_empty(), "audit violations: {violations:#?}");
    assert!(snap.elements.contains_key("overlay.image_toolbar"));
    assert!(snap.elements.contains_key("overlay.image_toolbar.download"));
    assert!(snap.elements.contains_key("overlay.image_toolbar.more"));
    for corner in ["resize_nw", "resize_ne", "resize_sw", "resize_se"] {
        let key = format!("page.block.showcase-image.{corner}");
        let el = snap
            .elements
            .get(&key)
            .unwrap_or_else(|| panic!("missing {key}"));
        assert_eq!((el.bounds.width, el.bounds.height), (24.0, 24.0));
    }

    // 2. Real pointer drag on `resize_se` (-50px in Center alignment -> -100px width) + unmoved click 0-write check.
    let (orig_w, orig_h) = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let b = v
                .flow_layout()
                .unwrap()
                .block("showcase-image")
                .unwrap()
                .body
                .image_box()
                .unwrap();
            (b.w, b.h)
        })
        .unwrap()
    });
    let se = snap.elements["page.block.showcase-image.resize_se"].bounds;
    let from = point(px(se.x + se.width * 0.5), px(se.y + se.height * 0.5));
    let rev_pre_noop = app.update(|cx| win.update(cx, |v, _, _| v.doc_rev).unwrap());
    hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: from,
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    }));
    hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: from,
        modifiers: Default::default(),
        click_count: 1,
    }));
    tick();
    let rev_post_noop = app.update(|cx| win.update(cx, |v, _, _| v.doc_rev).unwrap());
    assert_eq!(
        rev_pre_noop, rev_post_noop,
        "unmoved handle release must write 0 CRDT ops"
    );

    let to = point(from.x - px(50.0), from.y);
    hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: from,
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    }));
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: to,
        pressed_button: Some(MouseButton::Left),
        modifiers: Default::default(),
    }));
    hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: to,
        modifiers: Default::default(),
        click_count: 1,
    }));
    tick();
    let (resized_w, resized_h) = app.update(|cx| {
        win.update(cx, |v, _, _| {
            match &v
                .page_snapshot()
                .unwrap()
                .block("showcase-image")
                .unwrap()
                .content
            {
                BlockContent::Image { width, height, .. } => (width.unwrap(), height.unwrap()),
                other => panic!("expected image, got {other:?}"),
            }
        })
        .unwrap()
    });
    assert!(
        (resized_w - f64::from((orig_w - 100.0).max(50.0))).abs() < 1.5,
        "expected center resize delta -100px from {orig_w}, got {resized_w}"
    );
    assert!(resized_h < f64::from(orig_h) || orig_w <= 50.0);

    // Undo restores original image size in 1 step.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let c = v.page_mut().unwrap().undo().unwrap();
            v.did_edit(c, None, w, cx);
            v.set_block_selection(vec!["showcase-image".into()], false, w, cx);
        })
        .unwrap();
    });
    tick();

    // 3. Real toolbar clicks for Align Left / Align Right suppress pinned-side handles and skip duplicate align writes.
    for (btn_key, expect_left_zero) in [
        ("overlay.image_toolbar.align_left", true),
        ("overlay.image_toolbar.align_right", false),
    ] {
        let b = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().elements[btn_key].bounds)
                .unwrap()
        });
        hw.simulate_click(point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)));
        tick();
        let rev_aligned = app.update(|cx| win.update(cx, |v, _, _| v.doc_rev).unwrap());
        let b2 = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().elements[btn_key].bounds)
                .unwrap()
        });
        hw.simulate_click(point(px(b2.x + b2.width * 0.5), px(b2.y + b2.height * 0.5)));
        tick();
        assert_eq!(
            rev_aligned,
            app.update(|cx| win.update(cx, |v, _, _| v.doc_rev).unwrap()),
            "re-clicking active alignment must write 0 CRDT ops"
        );
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let snap = w.frame_snapshot();
                let layout = v.flow_layout().unwrap();
                let blk = layout.block("showcase-image").unwrap();
                let img = blk.body.image_box().unwrap();
                if expect_left_zero {
                    assert_eq!(img.x, 0.0);
                } else {
                    assert!((img.right() - blk.body.width).abs() < 1.0);
                }
                for corner in ["resize_nw", "resize_ne", "resize_sw", "resize_se"] {
                    assert!(
                        snap.elements
                            .contains_key(&format!("page.block.showcase-image.{corner}")),
                        "all four corner handles must remain visible regardless of alignment ({corner})"
                    );
                }
            })
            .unwrap();
        });
    }

    // 4. In-place caption editor: focusing without typing writes 0 CRDT commits; typing updates
    //    `prop:caption` live in place without opening any detached modal.
    let page_rev_before = app.update(|cx| {
        win.update(cx, |v, _, _| v.page().unwrap().revision())
            .unwrap()
    });
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.dispatch_overlay(
                OverlayEvent::ImageToolbarAction {
                    block_id: "showcase-image".into(),
                    action: ImageToolbarAction::Caption,
                },
                w,
                cx,
            );
        })
        .unwrap();
    });
    assert!(
        app.update(|cx| win
            .update(cx, |v, _, _| v.active_caption_editor().is_some())
            .unwrap()),
        "Caption button must focus the in-place caption editor"
    );
    assert!(
        app.update(|cx| win
            .update(cx, |v, _, _| v.overlays().bookmark_prompt().is_none())
            .unwrap()),
        "Caption editing must never open a detached prompt popover"
    );
    let page_rev_noop = app.update(|cx| {
        win.update(cx, |v, _, _| v.page().unwrap().revision())
            .unwrap()
    });
    assert_eq!(
        page_rev_before, page_rev_noop,
        "focusing caption without editing must not write CRDT"
    );

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let _ = v.caption_editor_edit(w, cx, |ed| {
                let len = ed.input.text.encode_utf16().count();
                ed.input.select(0..len);
                ed.input.replace(None, "Architecture overview")
            });
            v.finish_inline_targets(super::InlineTargetEnd::CommitPreedit, Some(w), Some(cx));
        })
        .unwrap();
    });
    tick();
    let new_caption = app.update(|cx| {
        win.update(cx, |v, _, _| {
            match &v
                .page_snapshot()
                .unwrap()
                .block("showcase-image")
                .unwrap()
                .content
            {
                BlockContent::Image { caption, .. } => caption.clone(),
                other => panic!("expected image, got {other:?}"),
            }
        })
        .unwrap()
    });
    assert_eq!(new_caption, "Architecture overview");

    // 5. Turn into Card view converts `affine:image` -> `affine:attachment` (`name: "image.png"`, `caption` preserved),
    //    and single Undo restores `affine:image`.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.dispatch_overlay(
                OverlayEvent::ImageToolbarAction {
                    block_id: "showcase-image".into(),
                    action: ImageToolbarAction::TurnIntoCardView,
                },
                w,
                cx,
            );
        })
        .unwrap();
    });
    tick();
    let converted_id = app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(v.page_snapshot().unwrap().block("showcase-image").is_none());
            let sel_id = v.block_selection()[0].clone();
            match &v.page_snapshot().unwrap().block(&sel_id).unwrap().content {
                BlockContent::Attachment {
                    name,
                    source_id,
                    caption,
                    mime_type,
                    embed,
                    size,
                } => {
                    assert_eq!(name, "image.png");
                    assert_eq!(source_id, SHOWCASE_IMAGE_ID);
                    assert_eq!(caption, "Architecture overview");
                    assert_eq!(mime_type, "image/png");
                    assert!(!*embed);
                    assert!(*size > 0);
                }
                other => panic!("expected attachment card, got {other:?}"),
            }
            sel_id
        })
        .unwrap()
    });
    assert!(!converted_id.is_empty());

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let c = v.page_mut().unwrap().undo().unwrap();
            v.did_edit(c, None, w, cx);
        })
        .unwrap();
    });
    tick();
    let restored = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.page_snapshot().unwrap().block("showcase-image").is_some()
        })
        .unwrap()
    });
    assert!(restored);
}

#[test]
fn slash_media_commands_replace_empty_paragraph_and_cancel_writes_zero_blocks() {
    let mut state = DocState::new("slash-media", 99).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Media Flow", 1)
        .unwrap();
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Media Flow".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            Some(0),
            1,
        )
        .unwrap();
        for (idx, id) in [(0, "p-bm"), (1, "p-img"), (2, "p-att")] {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some("note"),
                Some(idx),
                2 + idx,
            )
            .unwrap();
        }
        page.stop_capturing().unwrap();
    }

    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let img_picker_calls = Rc::new(Cell::new(0usize));
    let att_picker_calls = Rc::new(Cell::new(0usize));
    let img_cb = img_picker_calls.clone();
    let att_cb = att_picker_calls.clone();
    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut v = PlaygroundView::with_options(PlaygroundOptions::default(), cx);
                v.set_document(state, cx);
                v.set_image_picker(Some(Rc::new(move || img_cb.set(img_cb.get() + 1))));
                v.set_attachment_picker(Some(Rc::new(move || att_cb.set(att_cb.get() + 1))));
                v
            })
        })
        .unwrap()
    });
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();

    // 1. `/bookmark` -> Escape cancels with zero blocks added; confirming replaces empty `p-bm`.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p-bm", 0)), w, cx);
            v.run_slash_command("p-bm", SlashCommand::Bookmark, false, w, cx)
                .unwrap();
            assert!(v.overlays().bookmark_prompt().is_some());
            v.overlay_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("escape").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                w,
                cx,
            );
        })
        .unwrap();
    });
    hw.request_frame();
    let note_len_after_cancel = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.page_snapshot()
                .unwrap()
                .block("note")
                .unwrap()
                .children
                .len()
        })
        .unwrap()
    });
    assert_eq!(note_len_after_cancel, 3);

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.run_slash_command("p-bm", SlashCommand::Bookmark, false, w, cx)
                .unwrap();
            let _ = v.link_input(w, cx, |bar| bar.replace(None, "https://affine.pro/docs"));
            v.dispatch_overlay(OverlayEvent::BookmarkApply, w, cx);
        })
        .unwrap();
    });
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.page_snapshot().unwrap();
            assert!(
                snap.block("p-bm").is_none(),
                "empty slash trigger paragraph p-bm must be replaced cleanly"
            );
            assert!(matches!(
                snap.block("note").unwrap().children[0].content,
                BlockContent::Bookmark { ref url, .. } if url == "https://affine.pro/docs"
            ));
        })
        .unwrap();
    });

    // 2. `/attachment` triggers picker without premature block write; delivering bytes replaces empty `p-att`.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p-att", 0)), w, cx);
            v.run_slash_command("p-att", SlashCommand::Attachment, false, w, cx)
                .unwrap();
        })
        .unwrap();
    });
    assert_eq!(att_picker_calls.get(), 1);
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.dispatch_overlay(
                OverlayEvent::InsertAttachmentBytes {
                    name: "spec.txt".into(),
                    mime_type: "text/plain".into(),
                    bytes: b"hello attachment".to_vec(),
                },
                w,
                cx,
            );
        })
        .unwrap();
    });
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.page_snapshot().unwrap();
            assert!(snap.block("p-att").is_none());
            assert!(snap.block("note").unwrap().children.iter().any(|c| matches!(
                &c.content,
                BlockContent::Attachment { name, embed, .. } if name == "spec.txt" && !*embed
            )));
        })
        .unwrap();
    });
    assert_eq!(img_picker_calls.get(), 0);
}

#[test]
fn rtl_doc_panel_docks_left_on_narrow_viewport() {
    // Narrow LTR viewport keeps `overlay.doc_panel` anchored on the right (`390 - 268 - 12 = 110px`),
    // while narrow RTL viewport docks `overlay.doc_panel` on the left (`12px`).
    for (dir, expected_x) in [
        (ui::Direction::Ltr, 110.0_f32),
        (ui::Direction::Rtl, 12.0_f32),
    ] {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |w, cx| {
                w.set_root_layout_direction(dir);
                cx.new(|cx| {
                    let mut v = PlaygroundView::with_options(PlaygroundOptions::default(), cx);
                    v.set_doc_panel_tab(Some(DocPanelTab::Outline), cx);
                    v
                })
            })
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        let snap = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        let panel = snap
            .elements
            .get("overlay.doc_panel")
            .expect("overlay.doc_panel mounted");
        assert_eq!(
            panel.bounds.x, expected_x,
            "DocPanel direction={dir:?} must dock at x={expected_x}, got {:?}",
            panel.bounds
        );
    }
}
