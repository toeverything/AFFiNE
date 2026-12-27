use blocksuite_playground_doc::session::PageDocSession;
use ui::{ClipboardItem, EntityInputHandler as _, point, px};
use y_octo::{Any, TextAttributes};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundView,
    block_flow::FlowRect,
    editor_session::{DocPoint, DocumentSelection},
    overlays::{LINK_HOVER_DELAY_MS, TOOLBAR_CHROME_OFFSET, tests::Session},
    rich_text::DecorationKind,
};

use super::{
    LinkPopupAction, LinkPopupTarget, OverlayEvent, matching_link_subranges,
    tests::{open_links, screen_point},
};

const POPUP: &str = "overlay.link_popup";
const URL: &str = "https://same.example/";
const NEW_URL: &str = "https://updated.example/";

fn advance(session: &Session) {
    session
        .platform
        .advance_clock(std::time::Duration::from_millis(LINK_HOVER_DELAY_MS as u64));
    session.platform.run_until_parked();
}

fn link_screen(view: &PlaygroundView, id: &str) -> FlowRect {
    let (_, layout, transform) = view.active_overlay_target().unwrap();
    let block = layout.block(id).unwrap();
    let text = block.body.text.as_ref().unwrap();
    let decoration = text
        .layout
        .decorations()
        .iter()
        .find(|d| {
            matches!(
                d.kind,
                DecorationKind::Link(_) | DecorationKind::ReferenceChip(_)
            )
        })
        .unwrap();
    let b = decoration.bounds;
    transform.unwrap().rect_to_screen(&FlowRect::new(
        block.x + text.x + f32::from(b.origin.x),
        block.y + text.y + f32::from(b.origin.y),
        b.size.width.into(),
        b.size.height.into(),
    ))
}

fn hover(session: &Session, span: FlowRect) -> ui::FrameSnapshot {
    session.pointer(span.x + span.w * 0.5, span.y + span.h * 0.5, false);
    advance(session);
    session.settle()
}

fn enter_active_note(session: &Session, zoom: f32) {
    session.view(|view, cx| {
        view.set_mode_immediate(PlaygroundMode::Edgeless, cx);
        view.set_edgeless_camera(-200.0, -140.0, zoom, cx);
    });
    let _ = session.settle();
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit("n", window, cx));
            })
            .unwrap();
    });
    let _ = session.settle();
}

fn check_popup_anchor(frame: &ui::FrameSnapshot, span: FlowRect) {
    let popup = frame.elements[POPUP].bounds;
    let above = (popup.bottom() + TOOLBAR_CHROME_OFFSET - span.y).abs() < 1.0;
    let below = (popup.y - TOOLBAR_CHROME_OFFSET - span.bottom()).abs() < 1.0;
    assert!(above || below, "{popup:?} should sit next to {span:?}");
    assert!(popup.x < span.right() && popup.right() > span.x);
}

fn save_frame(session: &Session, name: &str) {
    if let Some(dir) = std::env::var_os("EDGELESS_EVIDENCE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        session
            .app
            .update(|cx| {
                session
                    .window
                    .update(cx, |_, window, _| window.render_to_image())
                    .unwrap()
            })
            .unwrap()
            .save(dir.join(name))
            .unwrap();
    }
}

fn replace_first_link(page: &mut PageDocSession, peer_update: bool) {
    let attrs = TextAttributes::from([("link".into(), Any::String(NEW_URL.into()))]);
    if peer_update {
        let mut peer = PageDocSession::new(HOME_PAGE_ID, 177).unwrap();
        peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
            .unwrap();
        let before = peer.encode_state_vector_v1().unwrap();
        peer.format_text("p-two", "prop:text", 2, 5, attrs, 48)
            .unwrap();
        let update = peer.encode_diff_v1(&before).unwrap();
        page.apply_remote_update_v1(&update).unwrap();
    } else {
        page.format_text("p-two", "prop:text", 2, 5, attrs, 48)
            .unwrap();
    }
}

#[test]
fn refreshed_hover_popup_closes_and_rejects_actions_for_a_replaced_link() {
    const COPY: &str = "overlay.link_popup.copy";
    const CLIPBOARD: &str = "Previous clipboard text";

    for (peer_update, action) in [
        (false, None),
        (true, None),
        (false, Some(LinkPopupAction::Open)),
        (true, Some(LinkPopupAction::Open)),
        (false, Some(LinkPopupAction::Copy)),
        (true, Some(LinkPopupAction::Copy)),
    ] {
        for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
            let (session, _) = open_links();
            let opened = if mode == PlaygroundMode::Edgeless {
                enter_active_note(&session, 0.75);
                let rect = session.view(|view, _| link_screen(view, "p-two"));
                hover(&session, rect)
            } else {
                let (x, y) = screen_point(&session, "p-two", 3);
                session.pointer(x, y, false);
                advance(&session);
                session.settle()
            };
            assert!(opened.elements.contains_key(POPUP), "{mode:?}");
            assert!(opened.elements.contains_key(COPY), "{mode:?}");
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        let popup = view.overlays.link_popup().unwrap();
                        assert!(popup.from_hover);
                        assert_eq!(
                            popup.target,
                            LinkPopupTarget::Link {
                                block_id: "p-two".into(),
                                start_utf16: 2,
                                end_utf16: 7,
                                url: URL.into(),
                            }
                        );
                        cx.write_to_clipboard(ClipboardItem::new_string(CLIPBOARD.into()));
                        let page = view.state.workspace.page_mut(HOME_PAGE_ID).unwrap();
                        replace_first_link(page, peer_update);
                        view.refresh_document();
                        if let Some(action) = action {
                            view.dispatch_overlay(
                                OverlayEvent::LinkPopupAction(action),
                                window,
                                cx,
                            );
                        }
                        cx.notify();
                    })
                    .unwrap();
            });
            let refreshed = session.settle();
            let (target, ranges) = session.view(|view, _| {
                assert!(view.last_opened_link_url.is_none());
                let (text, _) = view.page().unwrap().read_editable_text("p-two").unwrap();
                (
                    view.overlays.link_popup().map(|popup| popup.target.clone()),
                    (
                        matching_link_subranges(&text, 0, 20, NEW_URL),
                        matching_link_subranges(&text, 0, 20, URL),
                    ),
                )
            });
            assert_eq!(ranges, (vec![(2, 7)], vec![(12, 17)]));
            if target.is_some() && refreshed.elements.contains_key(COPY) {
                session.click(&refreshed, COPY);
            }
            let copied = session
                .app
                .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
            let case = format!("{mode:?} {action:?} peer_update={peer_update}");
            assert_eq!(copied.as_deref(), Some(CLIPBOARD), "{case}");
            assert_eq!(target, None, "{case}");
            advance(&session);
            assert!(!session.settle().elements.contains_key(POPUP), "{case}");
        }
    }
}

#[test]
fn active_note_link_hover_actions_and_exit_at_camera_zooms() {
    for zoom in [0.75, 0.45, 1.0] {
        let (session, _) = open_links();
        enter_active_note(&session, zoom);
        let link = session.view(|view, _| link_screen(view, "p-two"));
        let frame = hover(&session, link);
        if zoom == 0.75 {
            save_frame(&session, "active-note-link-zoom075.png");
        }
        check_popup_anchor(&frame, link);
        session.click(&frame, "overlay.link_popup.copy");
        assert_eq!(
            session
                .app
                .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
                .as_deref(),
            Some(URL)
        );
        assert!(session.view(|view, _| view.overlays.link_popup().is_none()));

        session.pointer(1100.0, 700.0, false);
        let frame = hover(&session, link);
        session.click(&frame, "overlay.link_popup.edit");
        let editor = session.settle();
        assert!(
            editor
                .elements
                .contains_key("overlay.format_toolbar.link_input")
        );
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.replace_text_in_range(Some(0..URL.len()), NEW_URL, window, cx);
                })
                .unwrap();
        });
        session.click(&session.settle(), "overlay.format_toolbar.link_apply");
        let marks = |url| {
            session.view(|view, _| {
                let (text, _) = view.page().unwrap().read_editable_text("p-two").unwrap();
                matching_link_subranges(&text, 0, 20, url)
            })
        };
        assert_eq!(marks(NEW_URL), [(2, 7)]);
        assert_eq!(marks(URL), [(12, 17)]);
        session.undo();
        assert!(marks(NEW_URL).is_empty());
        assert_eq!(marks(URL), [(2, 7), (12, 17)]);

        // Clear the range left by Undo before opening the hover capsule again.
        session.overlay(OverlayEvent::SetSelection(None));
        let _ = session.settle();
        let link = session.view(|view, _| link_screen(view, "p-two"));
        session.pointer(1100.0, 700.0, false);
        session.click(&hover(&session, link), "overlay.link_popup.more");
        session.click(&session.settle(), "overlay.link_popup.unlink");
        assert_eq!(marks(URL), [(12, 17)]);
        session.undo();
        assert_eq!(marks(URL), [(2, 7), (12, 17)]);

        session.overlay(OverlayEvent::SetSelection(None));
        let _ = session.settle();
        let reference = session.view(|view, _| link_screen(view, "p-ref"));
        let frame = hover(&session, reference);
        check_popup_anchor(&frame, reference);
        assert!(session.view(|view, _| matches!(
            view.overlays.link_popup().map(|p| &p.target),
            Some(LinkPopupTarget::Reference { page_id, .. }) if page_id == "target"
        )));

        // A click outside the Note ends inline editing and dismisses an open capsule.
        let outside = point(px(1100.0), px(700.0));
        session.headless.simulate_click(outside);
        assert!(!session.settle().elements.contains_key(POPUP));
        assert!(session.view(|v, _| v.edgeless.authoring.editing_spatial_block().is_none()));
        assert!(!hover(&session, link).elements.contains_key(POPUP));
    }
}

#[test]
fn active_note_reference_hover_aligns_and_opens_in_offset_pane() {
    use ui::{
        AppContext as _, Application, Entity, HeadlessPlatform, WindowOptions, div, prelude::*,
    };

    use crate::PlaygroundOptions;

    const PANE_X: f32 = 240.0;
    const PANE_Y: f32 = 86.0;

    struct SplitPane(Entity<PlaygroundView>);

    impl Render for SplitPane {
        fn render(&mut self, _: &mut ui::Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            div().relative().size_full().child(
                div()
                    .absolute()
                    .left(px(PANE_X))
                    .top(px(PANE_Y))
                    .w(px(800.0))
                    .h(px(600.0))
                    .child(self.0.clone()),
            )
        }
    }

    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app.update(|cx| {
        cx.open_window(WindowOptions::default(), |_, cx| {
            let editor = cx.new(|cx| {
                let mut view = PlaygroundView::with_options(
                    PlaygroundOptions {
                        hide_chrome: true,
                        mode: PlaygroundMode::Edgeless,
                        ..Default::default()
                    },
                    cx,
                );
                view.set_document(super::tests::link_document().0, cx);
                view.set_edgeless_camera(-300.0, -180.0, 0.75, cx);
                view
            });
            cx.new(|_| SplitPane(editor))
        })
        .unwrap()
    });
    let headless = platform.windows().into_iter().next().unwrap();
    let frame = || {
        headless.request_frame();
        app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        })
    };
    let _ = frame();
    let _ = frame();
    app.update(|cx| {
        win.update(cx, |host, w, cx| {
            host.0.update(cx, |view, cx| {
                assert_eq!(view.pane_origin(), point(px(PANE_X), px(PANE_Y)));
                assert!(view.edgeless_begin_inline_edit("n", w, cx));
            });
        })
        .unwrap();
    });
    let _ = frame();
    let span = app.update(|cx| {
        win.update(cx, |host, _, cx| link_screen(host.0.read(cx), "p-ref"))
            .unwrap()
    });
    headless.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: point(px(span.x + span.w * 0.5), px(span.y + span.h * 0.5)),
        pressed_button: None,
        modifiers: ui::Modifiers::default(),
    }));
    platform.run_until_parked();
    platform.advance_clock(std::time::Duration::from_millis(
        (LINK_HOVER_DELAY_MS + 200.0) as u64,
    ));
    platform.run_until_parked();
    let opened = frame();
    check_popup_anchor(&opened, span);
    let open = opened.elements["overlay.link_popup.open"].bounds;
    headless.simulate_click(point(px(open.x + open.width * 0.5), px(open.center_y())));
    platform.run_until_parked();
    assert!(app.update(|cx| {
        win.update(cx, |host, _, cx| {
            host.0.read(cx).page_id.as_deref() == Some("target")
        })
        .unwrap()
    }));
    assert!(!frame().elements.contains_key(POPUP));
}

#[test]
fn link_create_mask_takes_a_press_on_the_active_note() {
    let (session, _) = open_links();
    enter_active_note(&session, 0.75);
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.select_document_range(
                    DocumentSelection {
                        anchor: DocPoint::new("p-two", 8),
                        focus: DocPoint::new("p-two", 11),
                    },
                    window,
                    cx,
                );
            })
            .unwrap();
    });
    let _ = session.settle();
    session.command("k");
    let opened = session.settle();
    assert!(
        opened
            .elements
            .contains_key("overlay.format_toolbar.link_input")
    );
    let written = session.written();
    let span = session.view(|view, _| link_screen(view, "p-two"));
    let (x, y) = (span.x + span.w * 0.5, span.y + span.h * 0.5);
    session.press(x, y, 1);
    session.release(x, y);
    let after = session.settle();
    assert!(!after.elements.contains_key("overlay.format_toolbar"));
    assert!(!after.elements.contains_key(POPUP));
    assert!(session.view(|view, _| view.editor.selection.is_none()));
    assert_eq!(session.written(), written);
}
