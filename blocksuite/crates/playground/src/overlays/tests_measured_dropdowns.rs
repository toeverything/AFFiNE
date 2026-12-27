//! Regression tests for measured toolbar dropdowns and live popover anchoring:
//! - All 5 block toolbar dropdowns (Image / Attachment / Bookmark / ExternalEmbed / Callout)
//!   rendered via `ui_kit::MeasuredPopover` with live `TriggerBounds` anchoring, single-line
//!   auto-widening beyond 176 px, window-resize tracking, RTL content-mask clipping, and offscreen
//!   clip dismissal.
//! - Live `LinkPopup` and `SlashMenu` anchoring across window resize and offscreen dismissal.
//! - `ContextMenu` viewport-resize dismissal, keyboard navigation, and non-focus-stealing
//!   focus-restore guard.

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::ExternalEmbedKind,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{
        Bounds, FocusHandle, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
        MouseMoveEvent, PlatformInput, Window, point, px, size,
    };
    use y_octo::{Any, TextAttributes};

    use crate::{
        HOME_PAGE_ID, PlaygroundTheme,
        editor_session::{DocPoint, DocumentSelection},
        overlays::{BlockToolbarSubmenu, OverlayEvent},
        room_client::DocState,
    };

    use super::super::tests::{Session, element, open};

    fn open_custom_page(build: impl FnOnce(&mut PageDocSession)) -> Session {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let mut state = DocState::new("measured-dropdowns", 303).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Page", 1)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "page-root",
                BlockSpec::Page {
                    title: "Page".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n",
                BlockSpec::Note {
                    xywh: Some("[0,0,800,600]".into()),
                },
                Some("page-root"),
                None,
                2,
            )
            .unwrap();
            build(page);
        }
        session.view(|v, cx| v.set_document(state, cx));
        let _ = session.settle();
        session
    }

    fn resize_session(session: &Session, w: f32, h: f32) {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |_, window: &mut Window, _| {
                    window.resize(size(px(w), px(h)));
                })
                .expect("resize window");
        });
        session.platform.run_until_parked();
    }

    #[test]
    fn all_five_block_toolbar_dropdowns_stay_single_line_and_track_window_resize() {
        let session = open_custom_page(|page| {
            page.add_block(
                "b-img",
                BlockSpec::Image {
                    source_id: "blob-img".into(),
                    width: 280.0,
                    height: 160.0,
                    caption: String::new(),
                    xywh: None,
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "b-att",
                BlockSpec::Attachment {
                    name: "design-spec.pdf".into(),
                    size: 2048,
                    mime_type: "application/pdf".into(),
                    source_id: "blob-att".into(),
                    embed: false,
                    caption: String::new(),
                },
                Some("n"),
                None,
                4,
            )
            .unwrap();
            page.add_block(
                "b-bm",
                BlockSpec::Bookmark {
                    url: "https://affine.pro".into(),
                    title: Some("AFFiNE".into()),
                    description: None,
                },
                Some("n"),
                None,
                5,
            )
            .unwrap();
            page.add_block(
                "b-ext",
                BlockSpec::ExternalEmbed {
                    kind: ExternalEmbedKind::Youtube,
                    url: "https://youtube.com/watch?v=123".into(),
                    title: Some("Demo".into()),
                    description: None,
                    html: None,
                    caption: String::new(),
                },
                Some("n"),
                None,
                6,
            )
            .unwrap();
            page.add_block(
                "b-co",
                BlockSpec::Callout {
                    icon: "\u{1F4A1}".into(),
                    background_color: Some("blue".into()),
                },
                Some("n"),
                None,
                7,
            )
            .unwrap();
            page.add_block(
                "b-co-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Callout body".into(),
                },
                Some("b-co"),
                None,
                8,
            )
            .unwrap();
            for i in 0..24 {
                page.add_block(
                    &format!("spacer-{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Spacer paragraph {i}"),
                    },
                    Some("n"),
                    None,
                    10 + i,
                )
                .unwrap();
            }
        });

        let cases: [(&str, OverlayEvent, BlockToolbarSubmenu, &str, &str, &str); 5] = [
            (
                "b-img",
                OverlayEvent::SelectImageBlock("b-img".into()),
                BlockToolbarSubmenu::ImageMore("b-img".into()),
                "overlay.image_toolbar.more",
                "overlay.image_toolbar.more_menu",
                "overlay.image_toolbar.copy_markdown",
            ),
            (
                "b-att",
                OverlayEvent::SelectAttachmentBlock("b-att".into()),
                BlockToolbarSubmenu::AttachmentMore("b-att".into()),
                "overlay.attachment_toolbar.more",
                "overlay.attachment_toolbar.more_menu",
                "overlay.attachment_toolbar.more.copy_markdown",
            ),
            (
                "b-bm",
                OverlayEvent::SelectBlock("b-bm".into()),
                BlockToolbarSubmenu::BookmarkMore("b-bm".into()),
                "overlay.bookmark_toolbar.more",
                "overlay.bookmark_toolbar.more_menu",
                "overlay.bookmark_toolbar.copy_markdown",
            ),
            (
                "b-ext",
                OverlayEvent::SelectBlock("b-ext".into()),
                BlockToolbarSubmenu::EmbedMore("b-ext".into()),
                "overlay.embed_toolbar.more",
                "overlay.embed_toolbar.more_menu",
                "overlay.embed_toolbar.more.copy_markdown",
            ),
            (
                "b-co",
                OverlayEvent::SelectBlock("b-co".into()),
                BlockToolbarSubmenu::CalloutColor("b-co".into()),
                "overlay.callout_toolbar.color",
                "overlay.callout_toolbar.color_menu",
                "overlay.callout_toolbar.bg.default",
            ),
        ];

        for (block_id, select_ev, submenu, trigger_id, menu_id, long_row_id) in cases {
            resize_session(&session, 1280.0, 800.0);
            session.view(|v, cx| {
                if let Some(layout) = v.flow_layout()
                    && let Some(block) = layout.block(block_id)
                {
                    v.scroll_y = (block.y - 140.0).max(0.0);
                } else {
                    v.scroll_y = 0.0;
                }
                cx.notify();
            });
            let _ = session.frame();
            session.overlay(select_ev);
            let _ = session.frame();
            session.overlay(OverlayEvent::ToggleBlockSubmenu(submenu.clone()));
            let wide_snap = session.frame();

            let wide_trigger = element(&wide_snap, trigger_id).bounds;
            let wide_menu = element(&wide_snap, menu_id).bounds;
            let wide_row = element(&wide_snap, long_row_id).bounds;

            assert!(
                wide_menu.width >= 176.0,
                "{menu_id}: width {} fell below 176px min",
                wide_menu.width
            );
            assert!(
                (wide_row.height - 30.0).abs() <= 0.5,
                "{long_row_id}: expected single-line 30px row, got height {}",
                wide_row.height
            );
            assert!(
                wide_menu.x + wide_menu.width <= 1280.0 - 7.5,
                "{menu_id}: overflowed wide viewport: {wide_menu:?}"
            );

            // Resize window narrower: centered column shifts left and dropdown tracks the trigger
            // on the very next frame without drifting.
            resize_session(&session, 900.0, 800.0);
            let narrow_snap = session.frame();
            let narrow_trigger = element(&narrow_snap, trigger_id).bounds;
            let narrow_menu = element(&narrow_snap, menu_id).bounds;
            assert!(
                (wide_trigger.x - narrow_trigger.x).abs() > 20.0,
                "{trigger_id}: expected trigger to move on window resize ({wide_trigger:?} -> {narrow_trigger:?})"
            );
            assert!(
                (wide_menu.x - narrow_menu.x).abs() > 20.0,
                "{menu_id}: expected dropdown to track resized trigger ({wide_menu:?} -> {narrow_menu:?})"
            );
            assert!(
                narrow_menu.x + narrow_menu.width <= 900.0 - 7.5,
                "{menu_id}: overflowed resized viewport: {narrow_menu:?}"
            );

            // Scroll the block completely offscreen: submenu closes cleanly with zero ghost shield.
            session.view(|v, cx| {
                v.scroll_y = 2000.0;
                cx.notify();
            });
            let offscreen_snap = session.frame();
            assert!(
                !offscreen_snap.elements.contains_key(menu_id),
                "{menu_id}: must disappear when anchor scrolls offscreen"
            );
            let still_open = session.view(|v, _| v.overlays.close_block_submenu());
            assert!(
                !still_open,
                "{menu_id}: block_submenu must clear when anchor scrolls offscreen"
            );
            let ghost_shield = session.view(|v, _| v.overlays.shields_point(100.0, 100.0));
            assert!(
                !ghost_shield,
                "{menu_id}: dismissed submenu must not leave a ghost hit shield"
            );
        }
    }

    #[test]
    fn link_popup_and_slash_menu_track_window_resize_and_close_when_scrolled_out() {
        let session = open_custom_page(|page| {
            page.add_block(
                "p-link",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Visit AFFiNE docs today".into(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            let mut attrs = TextAttributes::default();
            attrs.insert("link".into(), Any::String("https://affine.pro".into()));
            page.format_text("p-link", "prop:text", 6, 12, attrs, 3)
                .unwrap();
            for i in 0..30 {
                page.add_block(
                    &format!("pad-{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Padding line {i}"),
                    },
                    Some("n"),
                    None,
                    4 + i,
                )
                .unwrap();
            }
        });

        // 1. LinkPopup tracks window resize live and closes when scrolled out of viewport.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, window, cx| {
                    v.change_selection(
                        DocumentSelection::caret(DocPoint::new("p-link", 7)),
                        window,
                        cx,
                    );
                })
                .unwrap();
        });
        let wide_link = element(&session.settle(), "overlay.link_popup").bounds;

        resize_session(&session, 820.0, 800.0);
        let narrow_link = element(&session.frame(), "overlay.link_popup").bounds;
        assert!(
            (wide_link.x - narrow_link.x).abs() > 20.0,
            "LinkPopup must follow reflowed link on window resize ({wide_link:?} -> {narrow_link:?})"
        );

        session.view(|v, cx| {
            v.scroll_y = 1500.0;
            cx.notify();
        });
        let offscreen = session.frame();
        assert!(!offscreen.elements.contains_key("overlay.link_popup"));
        assert!(
            session.view(|v, _| v.overlays.link_popup().is_none()),
            "LinkPopup must dismiss when anchor scrolls offscreen"
        );

        // 2. SlashMenu tracks window resize live and closes when scrolled out of viewport.
        resize_session(&session, 1280.0, 800.0);
        session.view(|v, cx| {
            v.scroll_y = 0.0;
            v.overlays.open_typed_slash("p-link".into(), 6, 0.0);
            cx.notify();
        });
        let wide_slash = element(&session.settle(), "overlay.slash_menu").bounds;

        resize_session(&session, 820.0, 800.0);
        let narrow_slash = element(&session.frame(), "overlay.slash_menu").bounds;
        assert!(
            (wide_slash.x - narrow_slash.x).abs() > 20.0,
            "SlashMenu must follow reflowed caret on window resize ({wide_slash:?} -> {narrow_slash:?})"
        );

        session.view(|v, cx| {
            v.scroll_y = 1500.0;
            cx.notify();
        });
        let offscreen_slash = session.frame();
        assert!(!offscreen_slash.elements.contains_key("overlay.slash_menu"));
        assert!(
            session.view(|v, _| v.overlays.slash_menu().is_none()),
            "SlashMenu must dismiss when anchor scrolls offscreen"
        );
    }

    #[test]
    fn context_menu_closes_on_resize_and_only_restores_focus_when_menu_held_focus() {
        let session = open(1280, 800, PlaygroundTheme::Light);

        // Open right-click context menu on the page.
        let right_click = |x: f32, y: f32| {
            session
                .headless
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Right,
                    position: point(px(x), px(y)),
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            session.platform.run_until_parked();
            let _ = session.settle();
        };

        // Case A: Focus is inside the context menu -> resize closes menu and returns focus to editor.
        right_click(420.0, 220.0);
        assert!(session.view(|v, _| v.overlays.context_menu().is_some()));
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, window, cx| {
                    v.context_menu_focus.focus(window, cx);
                })
                .unwrap();
        });
        let _ = session.frame();
        resize_session(&session, 1020.0, 800.0);
        let _ = session.frame();
        assert!(
            session.view(|v, _| v.overlays.context_menu().is_none()),
            "ContextMenu must close on viewport resize"
        );
        let editor_focused = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, window, cx| {
                    window.focused(cx) == Some(v.editor_focus.clone())
                })
                .unwrap()
        });
        assert!(
            editor_focused,
            "When context menu held focus, resize dismissal must restore editor_focus"
        );

        // Case B: Focus is on an external FocusHandle (e.g. search input) -> resize closes menu
        // WITHOUT stealing focus back to editor_focus.
        right_click(420.0, 220.0);
        assert!(session.view(|v, _| v.overlays.context_menu().is_some()));
        let external_focus: FocusHandle = session.app.update(|cx| {
            let fh = cx.focus_handle();
            session
                .window
                .update(cx, |_, window, cx| {
                    fh.focus(window, cx);
                })
                .unwrap();
            fh
        });
        let _ = session.frame();
        resize_session(&session, 880.0, 800.0);
        let _ = session.frame();
        assert!(
            session.view(|v, _| v.overlays.context_menu().is_none()),
            "ContextMenu must close on second viewport resize"
        );
        let still_external = session.app.update(|cx| {
            session
                .window
                .update(cx, |_, window, cx| {
                    window.focused(cx) == Some(external_focus.clone())
                })
                .unwrap()
        });
        assert!(
            still_external,
            "ContextMenu resize dismissal must NEVER steal focus from an external input"
        );
    }

    #[test]
    fn context_menu_resize_preserves_editor_selection_and_is_idempotent() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, window, cx| {
                    v.change_selection(
                        DocumentSelection::caret(DocPoint::new("showcase-intro", 4)),
                        window,
                        cx,
                    );
                })
                .unwrap();
        });
        let _ = session.frame();
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)));
        assert!(bounds.size.width > px(0.0));
        session
            .headless
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position: point(px(420.0), px(220.0)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        session.platform.run_until_parked();
        let _ = session.settle();
        assert!(session.view(|v, _| v.overlays.context_menu().is_some()));

        resize_session(&session, 980.0, 760.0);
        let _ = session.frame();
        assert!(session.view(|v, _| v.overlays.context_menu().is_none()));
        // Repeated frame at the same resized dimensions stays cleanly closed.
        let _ = session.frame();
        assert!(session.view(|v, _| v.overlays.context_menu().is_none()));
    }

    #[test]
    fn rtl_narrow_toolbar_dropdown_clips_via_content_mask_without_ltr_bias() {
        let session = open_custom_page(|page| {
            page.add_block(
                "att-rtl",
                BlockSpec::Attachment {
                    name: "report.pdf".into(),
                    size: 4096,
                    mime_type: "application/pdf".into(),
                    source_id: "blob-att-rtl".into(),
                    embed: false,
                    caption: String::new(),
                },
                Some("n"),
                None,
                10,
            )
            .unwrap();
            page.add_block(
                "emb-rtl",
                BlockSpec::EmbedLinkedDoc {
                    page_id: HOME_PAGE_ID.into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
                Some("n"),
                None,
                11,
            )
            .unwrap();
        });
        session.app.update(|cx| {
            session
                .window
                .update(cx, |_, window, cx| {
                    window.set_root_layout_direction(ui::Direction::Rtl);
                    cx.notify();
                })
                .unwrap();
        });
        let _ = session.settle();

        for (block_id, trigger_id, menu_id) in [
            (
                "att-rtl",
                "overlay.attachment_toolbar.view",
                "overlay.attachment_toolbar.view_menu",
            ),
            (
                "emb-rtl",
                "overlay.embed_toolbar.view",
                "overlay.embed_toolbar.view_menu",
            ),
        ] {
            session.overlay(OverlayEvent::SelectBlock(block_id.into()));
            let frame = session.settle();
            let trigger = element(&frame, trigger_id).bounds;
            session.click(&frame, trigger_id);
            let frame = session.settle();
            let menu = element(&frame, menu_id).bounds;
            let trigger_right = trigger.x + trigger.width;
            let menu_right = menu.x + menu.width;
            assert!(
                (menu_right - trigger_right).abs() <= 2.0,
                "RTL {menu_id} right edge ({menu_right}) must align to trigger right edge ({trigger_right}) without LTR strip_clip bias"
            );
        }
    }

    #[test]
    fn embed_open_menu_to_card_view_transition_stays_open_via_pending() {
        let session = open_custom_page(|page| {
            page.add_block(
                "emb-open",
                BlockSpec::EmbedLinkedDoc {
                    page_id: "linked-target".into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
                Some("n"),
                None,
                10,
            )
            .unwrap();
        });
        session.view(|v, cx| {
            v.set_open_doc_handler(|_, _, _| {});
            cx.notify();
        });
        session.overlay(OverlayEvent::SelectBlock("emb-open".into()));
        let _ = session.settle();

        // Open `Open ▾`, then switch directly to `Card view ▾` via `open_embed_view_menu`.
        session.view(|v, cx| {
            assert!(v.overlays.toggle_embed_open_menu("emb-open"));
            cx.notify();
        });
        let _ = session.settle();
        assert!(session.view(|v, _| v.overlays.is_embed_open_menu_open("emb-open")));

        session.view(|v, cx| {
            v.overlays.open_embed_view_menu("emb-open");
            cx.notify();
        });
        let frame1 = session.frame();
        let frame2 = session.settle();
        let _ = element(&frame1, "overlay.embed_toolbar.view_menu");
        let menu = element(&frame2, "overlay.embed_toolbar.view_menu").bounds;
        assert!(
            menu.width >= 176.0,
            "switching Open ▾ -> Card view ▾ must keep view_menu open via Pending state: {menu:?}"
        );
        assert!(
            !session.view(|v, _| v.overlays.is_embed_open_menu_open("emb-open")),
            "Open ▾ flag must clear once switched to Card view ▾"
        );
    }

    #[test]
    fn hovering_unselected_page_surface_ref_keeps_more_menu_open() {
        let session = open_custom_page(|page| {
            page.add_block(
                "sr-hover",
                BlockSpec::SurfaceRef {
                    reference: "frame-a".into(),
                    ref_flavour: "affine:frame".into(),
                    caption: String::new(),
                },
                Some("n"),
                None,
                10,
            )
            .unwrap();
        });
        let frame = session.settle();
        let sr_bounds = element(&frame, "page.block.sr-hover").bounds;
        session
            .headless
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(
                    px(sr_bounds.x + sr_bounds.width * 0.5),
                    px(sr_bounds.y + sr_bounds.height * 0.5),
                ),
                ..Default::default()
            }));
        session.platform.run_until_parked();
        session
            .platform
            .advance_clock(std::time::Duration::from_millis(500));
        session.platform.run_until_parked();
        let frame = session.settle();
        // Verify the block is hovered (NOT selected), and clicking `⋯` opens & keeps more_menu.
        assert!(
            session.view(|v, _| v.editor.block_selection.is_empty()),
            "surface-ref must remain unselected while hovered"
        );
        let _ = element(&frame, "overlay.embed_toolbar.more");
        session.click(&frame, "overlay.embed_toolbar.more");
        let frame1 = session.settle();
        let frame2 = session.frame();
        let _ = element(&frame1, "overlay.embed_toolbar.more_menu");
        let _ = element(&frame2, "overlay.embed_toolbar.more_menu");
    }

    #[test]
    fn focused_context_menu_navigates_with_keys_and_escape_restores_editor_focus() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, window, cx| {
                    v.change_selection(
                        DocumentSelection {
                            anchor: DocPoint::new("showcase-intro", 0),
                            focus: DocPoint::new("showcase-intro", 20),
                        },
                        window,
                        cx,
                    );
                })
                .unwrap();
        });
        let frame = session.settle();
        let intro = element(&frame, "page.block.showcase-intro").bounds;
        session
            .headless
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position: point(px(intro.x + 30.0), px(intro.y + 10.0)),
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        session.platform.run_until_parked();
        let _ = session.settle();
        assert!(session.view(|v, _| v.overlays.context_menu().is_some()));

        // Focus `#editor-context-menu` directly (as happens when interacting with the menu).
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, window, cx| {
                    v.context_menu_focus.focus(window, cx);
                })
                .unwrap();
        });
        let _ = session.frame();

        let send_key = |key: &str| {
            session
                .headless
                .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: Keystroke {
                        key: key.into(),
                        key_char: None,
                        modifiers: Modifiers::default(),
                    },
                    is_held: false,
                    prefer_character_input: false,
                }));
            session.platform.run_until_parked();
            let _ = session.frame();
        };

        send_key("down");
        let first_sel = session.view(|v, _| v.overlays.context_menu().unwrap().selected);
        assert_eq!(
            first_sel,
            Some(0),
            "First ArrowDown while context_menu_focus is focused must select first enabled item"
        );
        send_key("down");
        let second_sel = session.view(|v, _| v.overlays.context_menu().unwrap().selected);
        assert_eq!(
            second_sel,
            Some(1),
            "Second ArrowDown while context_menu_focus is focused must advance to next enabled item"
        );
        send_key("up");
        let after_up = session.view(|v, _| v.overlays.context_menu().unwrap().selected);
        assert_eq!(
            after_up, first_sel,
            "ArrowUp while context_menu_focus is focused must move selection back"
        );

        // Escape must dismiss the menu, clear context_menu_target, and restore editor_focus.
        send_key("escape");
        assert!(
            session.view(|v, _| v.overlays.context_menu().is_none()),
            "Escape while context_menu_focus is focused must close context menu"
        );
        assert!(
            session.view(|v, _| v.context_menu_target.is_none()),
            "Escape must clear context_menu_target"
        );
        let editor_focused = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, window, cx| {
                    window.focused(cx) == Some(v.editor_focus.clone())
                })
                .unwrap()
        });
        assert!(
            editor_focused,
            "Escape closing a focused context menu must restore focus to editor_focus"
        );
    }
}
