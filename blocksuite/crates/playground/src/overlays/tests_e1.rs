//! End-to-end tests for E1 EditorWidgets:
//! - C-E4-1: Unified command registry, desktop Slash `Other Headings ▸` submenu + `Page` group + 390px scroll + flat filtering
//! - FormatToolbar `Turn into ▾` + 9+9 Highlight palette + `@` menu scroll
//! - Desktop & mobile `link-popup` / `reference-popup` lightweight capsule
//! - C-E1-2: Code copy fixed 28x28 in-place feedback + C-E2-Mobile single exclusive bottom slot

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
    };
    use ui::{PlatformInput, TouchEvent, TouchId, TouchPhase, point, px};
    use y_octo::{Any, TextAttributes};

    use crate::{
        FormFactor, HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme,
        block_flow::page_geometry,
        directory::{EditorDocId, EditorDocMode, EditorDocSummary, InMemoryDocDirectory},
        overlays::{
            ActiveSelection, COPIED_MS, FormatAction, HighlightColor, LinkPopupAction,
            OverlayEvent, SLASH_MENU_MAX_HEIGHT, TURN_INTO_PANEL_ITEMS, marks_in_range,
            slash_entries_for, slash_item_const,
        },
        room_client::DocState,
    };

    use super::super::tests::{element, open, open_with_options};

    #[test]
    fn e1_slash_other_headings_submenu_page_group_and_flat_filter() {
        // 1. Unfiltered desktop entries collapse H4-H6 into `Other Headings ▸` and include `Page`.
        let unfiltered = slash_entries_for("", true);
        assert!(unfiltered.iter().any(|e| e.id() == "h3"));
        assert!(unfiltered.iter().any(|e| e.id() == "other_headings"));
        assert!(!unfiltered.iter().any(|e| e.id() == "h4"));
        assert!(
            unfiltered
                .iter()
                .any(|e| e.group() == "Page" && e.id() == "new_doc")
        );
        assert!(
            unfiltered
                .iter()
                .any(|e| e.group() == "Page" && e.id() == "linked_doc")
        );

        // 2. Filtering flattens H4-H6 directly so every heading is one filter away.
        let filtered_h5 = slash_entries_for("h5", true);
        assert!(filtered_h5.iter().any(|e| e.id() == "h5"));
        assert!(!filtered_h5.iter().any(|e| e.id() == "other_headings"));

        // 3. Mobile Turn into stays flat and reuses SLASH_ITEMS icons.
        assert!(TURN_INTO_PANEL_ITEMS.iter().any(|i| i.id == "h4"));
        assert!(TURN_INTO_PANEL_ITEMS.iter().any(|i| i.id == "h6"));
        assert_eq!(
            TURN_INTO_PANEL_ITEMS
                .iter()
                .find(|i| i.id == "h4")
                .unwrap()
                .icon,
            slash_item_const("h4").icon
        );

        // 4. Desktop Slash menu renders <= 390px maxHeight, opens `Other Headings ▸` submenu,
        //    and executes H5 in one undo step.
        let session = open(1280, 800, PlaygroundTheme::Light);
        let block = "showcase-intro";
        session.overlay(OverlayEvent::OpenSlashMenu {
            block_id: block.into(),
            utf16_offset: 0,
        });
        let frame = session.settle();
        let menu = element(&frame, "overlay.slash_menu");
        assert!(
            menu.bounds.height <= SLASH_MENU_MAX_HEIGHT + 0.5,
            "slash menu height {} must stay <= {SLASH_MENU_MAX_HEIGHT}",
            menu.bounds.height
        );
        assert!(
            frame
                .elements
                .contains_key("overlay.slash_menu.item.other_headings")
        );
        assert!(!frame.elements.contains_key("overlay.slash_menu.submenu"));

        // Click `Other Headings ▸` to expand H4-H6 submenu.
        session.click(&frame, "overlay.slash_menu.item.other_headings");
        let sub_frame = session.frame();
        assert!(
            sub_frame
                .elements
                .contains_key("overlay.slash_menu.submenu")
        );
        assert!(
            sub_frame
                .elements
                .contains_key("overlay.slash_menu.item.h4")
        );
        assert!(
            sub_frame
                .elements
                .contains_key("overlay.slash_menu.item.h5")
        );
        assert!(
            sub_frame
                .elements
                .contains_key("overlay.slash_menu.item.h6")
        );

        // Execute H5 from submenu -> converts block in 1 undo step.
        session.click(&sub_frame, "overlay.slash_menu.item.h5");
        assert!(matches!(
            session.node(block).map(|n| n.content),
            Some(BlockContent::Paragraph {
                kind: ParagraphType::H5,
                ..
            })
        ));
        session.undo();
        assert!(matches!(
            session.node(block).map(|n| n.content),
            Some(BlockContent::Paragraph {
                kind: ParagraphType::Text,
                ..
            })
        ));
    }

    #[test]
    fn e1_format_toolbar_turn_into_highlight_and_at_menu_scroll() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let block = "showcase-intro";
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: block.into(),
            start_utf16: 0,
            end_utf16: 5,
        })));
        let frame = session.settle();
        assert!(
            frame
                .elements
                .contains_key("overlay.format_toolbar.turn_into")
        );
        assert!(
            frame
                .elements
                .contains_key("overlay.format_toolbar.highlight")
        );

        // 1. Highlight 9+9 color palette writes standard delta attributes & supports Default clear.
        session.click(&frame, "overlay.format_toolbar.highlight");
        let hl_frame = session.frame();
        assert!(
            hl_frame
                .elements
                .contains_key("overlay.format_toolbar.highlight_menu")
        );
        assert!(
            hl_frame
                .elements
                .contains_key("overlay.format_toolbar.highlight.color.red")
        );
        assert!(
            hl_frame
                .elements
                .contains_key("overlay.format_toolbar.highlight.background.yellow")
        );

        session.click(&hl_frame, "overlay.format_toolbar.highlight.color.red");
        let m1 = marks_in_range(&session.text(block), 0, 5);
        assert_eq!(m1.color.as_deref(), HighlightColor::Red.fg_css_var());

        session.overlay(OverlayEvent::Format(FormatAction::Highlight));
        let hl_frame2 = session.frame();
        session.click(
            &hl_frame2,
            "overlay.format_toolbar.highlight.background.yellow",
        );
        let m2 = marks_in_range(&session.text(block), 0, 5);
        assert_eq!(
            m2.background.as_deref(),
            HighlightColor::Yellow.bg_css_var()
        );

        // Undo clears background in one step.
        session.undo();
        assert_eq!(marks_in_range(&session.text(block), 0, 5).background, None);

        // 2. Turn into dropdown converts block in one undo step.
        session.overlay(OverlayEvent::Format(FormatAction::TurnInto));
        let ti_frame = session.frame();
        assert!(
            ti_frame
                .elements
                .contains_key("overlay.format_toolbar.turn_into_menu")
        );
        session.click(&ti_frame, "overlay.format_toolbar.turn_into.h2");
        assert!(matches!(
            session.node(block).map(|n| n.content),
            Some(BlockContent::Paragraph {
                kind: ParagraphType::H2,
                ..
            })
        ));
        session.undo();
        assert!(matches!(
            session.node(block).map(|n| n.content),
            Some(BlockContent::Paragraph {
                kind: ParagraphType::Text,
                ..
            })
        ));

        // 3. `@` linked-doc menu scrolls past 6 items and follows keyboard Down navigation.
        let mut dir = InMemoryDocDirectory::new();
        for i in 0..12 {
            dir.upsert(EditorDocSummary {
                id: EditorDocId(format!("doc-{i:02}")),
                title: format!("Workspace Note {i:02}"),
                mode: EditorDocMode::Page,
                updated_at_ms: 100 + i as i64,
            });
        }
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| v.set_doc_directory(Box::new(dir)))
                .unwrap();
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            block, 0,
        ))));
        session.overlay(OverlayEvent::OpenLinkedDocMenu {
            block_id: block.into(),
            query: "Workspace".into(),
        });
        let _ = session.settle();
        // Expand past the 3-doc default (`maxDisplay: 3`) via the `N more docs` row, then
        // continue down to `item.8`.
        for _ in 0..3 {
            session.key("down");
        }
        session.key("enter");
        let _ = session.settle();
        for _ in 0..5 {
            session.key("down");
        }
        let scrolled = session.frame();
        assert!(
            scrolled
                .elements
                .contains_key("overlay.linked_doc_menu.item.8"),
            "@ menu must scroll to reveal item 8 after expanding past 3-doc cap"
        );
        assert!(element(&scrolled, "overlay.linked_doc_menu.item.8").focused);
    }

    #[test]
    fn e1_code_copy_fixed_28px_and_link_popup_desktop_and_mobile() {
        // 1. Code copy button keeps fixed 28x28 width, never shifts Wrap, shows toast, reverts after 1.5s.
        let session = open(1280, 1400, PlaygroundTheme::Light);
        let code_id = "showcase-code";
        let frame0 = session.frame();
        let code_bounds = element(&frame0, &format!("page.block.{code_id}")).bounds;
        session.pointer(code_bounds.x + 16.0, code_bounds.y + 16.0, false);
        let hovered = session.frame();
        let copy_before = element(&hovered, &format!("page.block.{code_id}.copy")).bounds;
        let collapse_before = element(&hovered, &format!("page.block.{code_id}.collapse")).bounds;
        assert_eq!(copy_before.width, 28.0);
        assert_eq!(copy_before.height, 28.0);

        session.click(&hovered, &format!("page.block.{code_id}.copy"));
        let copied_frame = session.frame();
        let copy_after = element(&copied_frame, &format!("page.block.{code_id}.copy"));
        let collapse_after =
            element(&copied_frame, &format!("page.block.{code_id}.collapse")).bounds;
        assert_eq!(
            copy_after.bounds.width, 28.0,
            "Copy button must stay fixed 28px when copied"
        );
        assert_eq!(copy_after.bounds.height, 28.0);
        assert_eq!(
            collapse_after.x, collapse_before.x,
            "Adjacent code toolbar button must not shift horizontally when Copy is clicked"
        );
        assert_eq!(copy_after.text.as_deref(), Some("Copied"));
        assert!(
            copied_frame
                .elements
                .contains_key("overlay.context_menu.toast")
        );

        session
            .platform
            .advance_clock(std::time::Duration::from_millis(COPIED_MS + 50));
        session.platform.run_until_parked();
        let reverted = session.frame();
        assert_eq!(
            element(&reverted, &format!("page.block.{code_id}.copy"))
                .text
                .as_deref(),
            Some("Copy code")
        );

        // 2. Link popup on desktop caret: Open / Edit / Copy / Unlink without stealing focus.
        let mut state = DocState::new("e1-link-popup", 77).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Links", 1)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "r",
                BlockSpec::Page {
                    title: "Links".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("n", BlockSpec::Note { xywh: None }, Some("r"), None, 2)
                .unwrap();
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
            page.format_text(
                "p-link",
                "prop:text",
                6,
                11,
                TextAttributes::from([(
                    "link".to_string(),
                    Any::String("https://affine.pro".into()),
                )]),
                4,
            )
            .unwrap();
        }
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| v.set_document(state, cx))
                .unwrap();
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-link", 8,
        ))));
        let popup_frame = session.settle();
        assert!(popup_frame.elements.contains_key("overlay.link_popup"));
        assert!(popup_frame.elements.contains_key("overlay.link_popup.open"));
        assert!(popup_frame.elements.contains_key("overlay.link_popup.edit"));
        assert!(popup_frame.elements.contains_key("overlay.link_popup.copy"));
        assert!(popup_frame.elements.contains_key("overlay.link_popup.more"));

        // Unlink removes link mark in 1 undo step.
        session.overlay(OverlayEvent::LinkPopupAction(LinkPopupAction::Unlink));
        assert_eq!(marks_in_range(&session.text("p-link"), 6, 17).link, None);
        session.undo();
        assert_eq!(
            marks_in_range(&session.text("p-link"), 6, 17)
                .link
                .as_deref(),
            Some("https://affine.pro")
        );

        // 3. Mobile edit-mode single tap on link opens capsule without jumping; read-only jumps.
        let mut mobile_state = DocState::new("e1-mobile-link", 78).unwrap();
        mobile_state
            .workspace
            .create_page(HOME_PAGE_ID, "MobileLinks", 1)
            .unwrap();
        {
            let page = mobile_state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "r",
                BlockSpec::Page {
                    title: "MobileLinks".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("n", BlockSpec::Note { xywh: None }, Some("r"), None, 2)
                .unwrap();
            page.add_block(
                "p-link",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "AFFiNE".into(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.format_text(
                "p-link",
                "prop:text",
                0,
                6,
                TextAttributes::from([(
                    "link".to_string(),
                    Any::String("https://affine.pro".into()),
                )]),
                4,
            )
            .unwrap();
        }
        let mobile = open_with_options(
            390,
            844,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                form_factor: FormFactor::Phone,
                native_selection_ui: true,
                ..Default::default()
            },
        );
        mobile.app.update(|cx| {
            mobile
                .window
                .update(cx, |v, _, cx| v.set_document(mobile_state, cx))
                .unwrap();
        });
        let _ = mobile.frame();
        let (lx, ly) = mobile.app.update(|cx| {
            mobile
                .window
                .read_with(cx, |v, _| {
                    let layout = v.flow_layout().unwrap();
                    let b = layout.block("p-link").unwrap();
                    let geom = page_geometry(390.0);
                    (
                        geom.column_x + b.x + 20.0,
                        crate::TOPBAR_HEIGHT + b.y + 10.0,
                    )
                })
                .unwrap()
        });
        let tap = |id: u64| {
            mobile
                .headless
                .dispatch_input(PlatformInput::Touch(TouchEvent {
                    id: TouchId(id),
                    phase: TouchPhase::Started,
                    position: point(px(lx), px(ly)),
                    predicted_position: None,
                    force: None,
                    timestamp_ms: None,
                }));
            mobile
                .headless
                .dispatch_input(PlatformInput::Touch(TouchEvent {
                    id: TouchId(id),
                    phase: TouchPhase::Ended,
                    position: point(px(lx), px(ly)),
                    predicted_position: None,
                    force: None,
                    timestamp_ms: None,
                }));
        };
        tap(1);
        let after_tap = mobile.settle();
        let jumped_in_edit = mobile.app.update(|cx| {
            mobile
                .window
                .read_with(cx, |v, _| v.last_opened_link_url().map(str::to_string))
                .unwrap()
        });
        assert!(
            jumped_in_edit.is_none(),
            "mobile edit-mode single tap must open link-popup, not jump immediately"
        );
        assert!(after_tap.elements.contains_key("overlay.link_popup"));

        // Read-only single tap opens directly (advance clock past double-tap window first).
        mobile
            .platform
            .advance_clock(std::time::Duration::from_millis(700));
        mobile.app.update(|cx| {
            mobile
                .window
                .update(cx, |v, _, cx| v.set_page_readonly(true, cx))
                .unwrap();
        });
        let _ = mobile.frame();
        tap(2);
        let _ = mobile.frame();
        let jumped_in_ro = mobile.app.update(|cx| {
            mobile
                .window
                .read_with(cx, |v, _| v.last_opened_link_url().map(str::to_string))
                .unwrap()
        });
        assert_eq!(jumped_in_ro.as_deref(), Some("https://affine.pro"));
    }

    #[test]
    fn e1_full_width_link_popup_hit_and_page_title_unlink() {
        let mut state = DocState::new("e1-wide-link", 79).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "TitleLink", 1)
            .unwrap();
        let root_id = {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "r",
                BlockSpec::Page {
                    title: "TitleLink".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("note", BlockSpec::Note { xywh: None }, Some("r"), None, 2)
                .unwrap();
            page.format_text(
                "r",
                "prop:title",
                0,
                9,
                TextAttributes::from([(
                    "link".to_string(),
                    Any::String("https://affine.pro".into()),
                )]),
                2,
            )
            .unwrap();
            page.add_block(
                "p-wide",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Visit affine.pro!other".into(),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
            // Adjacent links: [6..17) -> https://affine.pro, [17..22) -> https://other.test
            page.format_text(
                "p-wide",
                "prop:text",
                6,
                11,
                TextAttributes::from([(
                    "link".to_string(),
                    Any::String("https://affine.pro".into()),
                )]),
                4,
            )
            .unwrap();
            page.format_text(
                "p-wide",
                "prop:text",
                17,
                5,
                TextAttributes::from([(
                    "link".to_string(),
                    Any::String("https://other.test".into()),
                )]),
                5,
            )
            .unwrap();
            "r".to_string()
        };

        let session = open(1280, 800, PlaygroundTheme::Light);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| {
                    v.set_document(state, cx);
                    v.set_page_full_width(HOME_PAGE_ID, true);
                    cx.notify();
                })
                .unwrap();
        });
        let _ = session.frame();

        // 1. In fullWidth mode at 1280px, `column_x` is smaller than narrow 944px `column_x` (264px);
        // `hit_link_popup_target_at` must hit `WideLink` at its true full-width screen X.
        session.app.update(|cx| {
    session
      .window
      .update(cx, |v, w, _cx| {
        let geom = v.current_page_geometry(1280.0);
        assert!(geom.column_x < 120.0, "fullWidth column_x={}", geom.column_x);
        let (sx, sy) = {
          let layout = v.flow_layout().unwrap();
          let b = layout.block("p-wide").unwrap();
          let text = b.body.text.as_ref().unwrap();
          let crate::block_flow::FlowTextLayout::Rich(rich) = &text.layout else {
            panic!("expected rich layout");
          };
          let first_deco = rich
            .inline_decorations()
            .iter()
            .find(|d| matches!(&d.kind, crate::rich_text::DecorationKind::Link(u) if u == "https://affine.pro"))
            .expect("first link decoration");
          (
            geom.column_x
              + b.x
              + text.x
              + f32::from(first_deco.bounds.origin.x)
              + f32::from(first_deco.bounds.size.width)
              - 0.4,
            crate::TOPBAR_HEIGHT
              + b.y
              + text.y
              + f32::from(first_deco.bounds.origin.y)
              + f32::from(first_deco.bounds.size.height) * 0.5,
          )
        };
        // Probe 0.4px inside the right edge of the first link (`6..17`), immediately adjacent
        // to the second link (`17..22` -> `https://other.test`): both `hit_link_url_at` and
        // `hit_link_popup_target_at` must return `https://affine.pro` (`6..17`) in fullWidth mode!
        assert_eq!(v.hit_link_url_at(sx, sy, w).as_deref(), Some("https://affine.pro"));
        let (hit_target, _) = v
          .hit_link_popup_target_at(sx, sy, w)
          .expect("hit_link_popup_target_at must use fullWidth page geometry");
        assert_eq!(
          hit_target,
          blocksuite_editor::overlays::LinkPopupTarget::Link {
            block_id: "p-wide".into(),
            start_utf16: 6,
            end_utf16: 17,
            url: "https://affine.pro".into(),
          }
        );
      })
      .unwrap();
  });

        // 2. Placing caret on `affine:page` title (`prop:title`) opens `overlay.link_popup` via
        // `sync_link_popup_for_caret`, and `Unlink` clears the link attribute from `prop:title`.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            &root_id, 2,
        ))));
        let title_popup = session.settle();
        assert!(title_popup.elements.contains_key("overlay.link_popup"));
        session.overlay(OverlayEvent::LinkPopupAction(LinkPopupAction::Unlink));
        assert_eq!(marks_in_range(&session.text(&root_id), 0, 9).link, None);
    }

    #[test]
    fn e1_concurrent_title_unlink_ghost_kb_cleanup_and_ios_overlay_touch_forwarding() {
        // 1. Collaborative TitleLink partial overwrite: `0..9` starts as `https://a.example`, local
        //    opens `LinkPopup`, remote peer changes `0..2` to `https://b.example` without moving text
        //    or caret, and no frame shows it yet. `Unlink` in a hover or caret popup must preserve
        //    `0..2` (`b.example`) and clear only `2..9`.
        let open_popup_before_peer_edit = |from_hover: bool| {
            let mut state = DocState::new("e1-collab-unlink", 91).unwrap();
            state
                .workspace
                .create_page(HOME_PAGE_ID, "TitleLink", 1)
                .unwrap();
            let base_v1 = {
                let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                page.add_block(
                    "r",
                    BlockSpec::Page {
                        title: "TitleLink".into(),
                    },
                    None,
                    None,
                    1,
                )
                .unwrap();
                page.add_block("n", BlockSpec::Note { xywh: None }, Some("r"), None, 2)
                    .unwrap();
                page.add_block(
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Body paragraph text for selection".into(),
                    },
                    Some("n"),
                    None,
                    3,
                )
                .unwrap();
                page.format_text(
                    "r",
                    "prop:title",
                    0,
                    9,
                    TextAttributes::from([(
                        "link".to_string(),
                        Any::String("https://a.example".into()),
                    )]),
                    4,
                )
                .unwrap();
                page.encode_update_v1().unwrap()
            };

            let session = open(1280, 800, PlaygroundTheme::Light);
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| v.set_document(state, cx))
                    .unwrap();
            });
            session.frame();

            // Open LinkPopup on `r` (`0..9`, `https://a.example`) without caret sync.
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| {
                        v.open_link_popup(
                            blocksuite_editor::overlays::LinkPopupTarget::Link {
                                block_id: "r".into(),
                                start_utf16: 0,
                                end_utf16: 9,
                                url: "https://a.example".into(),
                            },
                            None,
                            from_hover,
                            10.0,
                        );
                        cx.notify();
                    })
                    .unwrap();
            });

            // Remote collaborator overwrites `0..2` link to `https://b.example`.
            let mut peer =
                blocksuite_playground_doc::session::PageDocSession::new(HOME_PAGE_ID, 202).unwrap();
            peer.apply_remote_update_v1(&base_v1).unwrap();
            let sv_before = peer.encode_state_vector_v1().unwrap();
            peer.format_text(
                "r",
                "prop:title",
                0,
                2,
                TextAttributes::from([(
                    "link".to_string(),
                    Any::String("https://b.example".into()),
                )]),
                20,
            )
            .unwrap();
            let peer_diff = peer.encode_diff_v1(&sv_before).unwrap();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| {
                        v.page_mut()
                            .unwrap()
                            .apply_remote_update_v1(&peer_diff)
                            .unwrap();
                        v.refresh_document();
                        cx.notify();
                    })
                    .unwrap();
            });
            (session, peer)
        };
        let (hovered, _) = open_popup_before_peer_edit(true);
        hovered.overlay(OverlayEvent::LinkPopupAction(LinkPopupAction::Unlink));
        hovered.view(|v, _| assert!(v.overlays.link_popup().is_none()));
        for (range, link) in [((0, 2), Some("https://b.example")), ((2, 9), None)] {
            let marks = marks_in_range(&hovered.text("r"), range.0, range.1);
            assert_eq!(marks.link.as_deref(), link);
        }

        let (session, mut peer) = open_popup_before_peer_edit(false);
        session.overlay(OverlayEvent::LinkPopupAction(LinkPopupAction::Unlink));
        assert_eq!(
            marks_in_range(&session.text("r"), 0, 2).link.as_deref(),
            Some("https://b.example"),
            "collaborator's link on 0..2 must survive unlinking stale 0..9 target"
        );
        assert_eq!(
            marks_in_range(&session.text("r"), 2, 9).link,
            None,
            "remaining 2..9 span matching https://a.example must be unlinked"
        );

        // 1b. Body & Title LinkPopup `Edit` + `LinkApply` preserve concurrent peer link edits
        //     made while the inline `LinkBar` field is open (and `prop:title` opens `link_only`).
        let sv_p1 = peer.encode_state_vector_v1().unwrap();
        peer.format_text(
            "p1",
            "prop:text",
            0,
            9,
            TextAttributes::from([("link".to_string(), Any::String("https://a.example".into()))]),
            21,
        )
        .unwrap();
        peer.format_text(
            "r",
            "prop:title",
            2,
            7,
            TextAttributes::from([("link".to_string(), Any::String("https://t.example".into()))]),
            22,
        )
        .unwrap();
        let diff_p1 = peer.encode_diff_v1(&sv_p1).unwrap();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| {
                    v.page_mut()
                        .unwrap()
                        .apply_remote_update_v1(&diff_p1)
                        .unwrap();
                    v.refresh_document();
                    cx.notify();
                })
                .unwrap();
        });
        let _ = session.frame();

        // Open `Edit` on body `p1` (`0..9` = `https://a.example`), then peer changes `0..2` to `b.example`.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p1", 4,
        ))));
        let _ = session.settle();
        session.overlay(OverlayEvent::LinkPopupAction(LinkPopupAction::Edit));
        let body_edit_frame = session.settle();
        assert!(
            body_edit_frame
                .elements
                .contains_key("overlay.format_toolbar.link_input")
        );
        let sv_p1_mid = peer.encode_state_vector_v1().unwrap();
        peer.format_text(
            "p1",
            "prop:text",
            0,
            2,
            TextAttributes::from([("link".to_string(), Any::String("https://b.example".into()))]),
            23,
        )
        .unwrap();
        let diff_p1_mid = peer.encode_diff_v1(&sv_p1_mid).unwrap();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| {
                    v.page_mut()
                        .unwrap()
                        .apply_remote_update_v1(&diff_p1_mid)
                        .unwrap();
                    v.refresh_document();
                    cx.notify();
                })
                .unwrap();
        });
        let _ = session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.link_input(w, cx, |bar| {
                        let len = bar.text().encode_utf16().count();
                        bar.replace(Some(0..len), "https://c.example");
                    })
                    .unwrap();
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::LinkApply);
        assert_eq!(
            marks_in_range(&session.text("p1"), 0, 2).link.as_deref(),
            Some("https://b.example"),
            "peer edit on 0..2 while LinkBar was open must survive LinkApply"
        );
        assert_eq!(
            marks_in_range(&session.text("p1"), 2, 9).link.as_deref(),
            Some("https://c.example"),
            "remaining 2..9 matching original URL must update to https://c.example"
        );

        // Open `Edit` on title `r` (`2..9` = `https://t.example`) -> opens standalone `link_only` field!
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "r", 4,
        ))));
        let _ = session.settle();
        session.overlay(OverlayEvent::LinkPopupAction(LinkPopupAction::Edit));
        let title_edit_frame = session.settle();
        assert!(
            title_edit_frame
                .elements
                .contains_key("overlay.format_toolbar.link_input"),
            "title LinkPopup Edit must open inline LinkBar"
        );
        assert!(
            !title_edit_frame
                .elements
                .contains_key("overlay.format_toolbar.bold"),
            "title LinkBar must render link_only without paragraph mark buttons"
        );
        let sv_r_mid = peer.encode_state_vector_v1().unwrap();
        peer.format_text(
            "r",
            "prop:title",
            2,
            2,
            TextAttributes::from([("link".to_string(), Any::String("https://d.example".into()))]),
            24,
        )
        .unwrap();
        let diff_r_mid = peer.encode_diff_v1(&sv_r_mid).unwrap();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| {
                    v.page_mut()
                        .unwrap()
                        .apply_remote_update_v1(&diff_r_mid)
                        .unwrap();
                    v.refresh_document();
                    cx.notify();
                })
                .unwrap();
        });
        let _ = session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.link_input(w, cx, |bar| {
                        let len = bar.text().encode_utf16().count();
                        bar.replace(Some(0..len), "https://e.example");
                    })
                    .unwrap();
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::LinkApply);
        let after_title_apply = session.settle();
        assert!(
            !after_title_apply
                .elements
                .contains_key("overlay.format_toolbar"),
            "standalone title LinkBar must close after LinkApply"
        );
        assert_eq!(
            marks_in_range(&session.text("r"), 2, 4).link.as_deref(),
            Some("https://d.example"),
            "peer title link edit on 2..4 must survive LinkApply"
        );
        assert_eq!(
            marks_in_range(&session.text("r"), 4, 9).link.as_deref(),
            Some("https://e.example"),
            "remaining title link span 4..9 must update to https://e.example"
        );

        // 2. Narrow `<600px` opens auto `KeyboardToolbar` (deducted in `popover_viewport`);
        //    widening to `1280px` or clearing selection immediately clears `KeyboardToolbar` and restores
        //    desktop `FormatToolbar`; `Overlays::reset()` also clears `visible`.
        let narrow = open(480, 800, PlaygroundTheme::Light);
        narrow.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: "showcase-intro".into(),
            start_utf16: 0,
            end_utf16: 4,
        })));
        let nf = narrow.settle();
        assert!(nf.elements.contains_key("overlay.keyboard_toolbar"));
        assert!(!nf.elements.contains_key("overlay.format_toolbar"));
        narrow.app.update(|cx| {
            narrow
                .window
                .update(cx, |v, _, _| {
                    let layout = v.flow_layout().unwrap();
                    let snap = v.page_snapshot().unwrap();
                    let local_collapsed = v.flow.local_collapsed.clone();
                    let scene =
                        v.overlay_scene(&snap, &layout, ui::Direction::Ltr, None, &local_collapsed);
                    assert!(
                        scene.popover_viewport().h
                            <= 800.0
                                - crate::TOPBAR_HEIGHT
                                - blocksuite_editor::overlays::KEYBOARD_TOOLBAR_HEIGHT
                                + 0.5,
                        "popover_viewport must deduct docked KeyboardToolbar height"
                    );
                })
                .unwrap();
        });

        // Clear selection on narrow -> KeyboardToolbar disappears immediately.
        narrow.overlay(OverlayEvent::SetSelection(None));
        let nf_cleared = narrow.frame();
        assert!(!nf_cleared.elements.contains_key("overlay.keyboard_toolbar"));

        // Select again on narrow, then resize window wider to 1280px -> KeyboardToolbar disappears
        // and desktop FormatToolbar is no longer ghost-suppressed!
        narrow.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: "showcase-intro".into(),
            start_utf16: 0,
            end_utf16: 4,
        })));
        let _ = narrow.frame();
        narrow.app.update(|cx| {
            narrow
                .window
                .update(cx, |_, w, _| w.resize(ui::size(px(1280.0), px(800.0))))
                .unwrap();
        });
        let wf = narrow.settle();
        assert!(
            !wf.elements.contains_key("overlay.keyboard_toolbar"),
            "widening viewport >= 600px must dismiss mobile KeyboardToolbar"
        );
        assert!(
            wf.elements.contains_key("overlay.format_toolbar"),
            "widening viewport >= 600px must restore desktop FormatToolbar"
        );

        // 3. iOS `should_forward_ios_touch_immediately` must return true on prose whenever
        //    `link_popup`, `linked_doc_menu`, `doc_panel_tab`, or `context_menu` is open.
        narrow.app.update(|cx| {
            narrow
                .window
                .update(cx, |v, w, cx| {
                    let prose_y = crate::TOPBAR_HEIGHT + 90.0;
                    assert!(!v.should_forward_ios_touch_immediately(200.0, prose_y, w));

                    v.set_doc_panel_tab(Some(crate::DocPanelTab::Outline), cx);
                    assert!(v.should_forward_ios_touch_immediately(200.0, prose_y, w));
                    v.set_doc_panel_tab(None, cx);

                    v.dispatch_overlay(
                        OverlayEvent::OpenLinkedDocMenu {
                            block_id: "showcase-intro".into(),
                            query: String::new(),
                        },
                        w,
                        cx,
                    );
                    assert!(v.should_forward_ios_touch_immediately(200.0, prose_y, w));
                    v.overlays.close_linked_doc(101.0);

                    v.overlays.open_link_popup(
                        blocksuite_editor::overlays::LinkPopupTarget::Link {
                            block_id: "showcase-intro".into(),
                            start_utf16: 0,
                            end_utf16: 4,
                            url: "https://affine.pro".into(),
                        },
                        None,
                        None,
                        false,
                        102.0,
                    );
                    assert!(v.should_forward_ios_touch_immediately(200.0, prose_y, w));
                    v.select_document_range(
                        crate::editor_session::DocumentSelection::caret(
                            crate::editor_session::DocPoint::new("showcase-intro", 1),
                        ),
                        w,
                        cx,
                    );
                    assert!(
                        v.document_selection_geometry(w).has_selection,
                        "document_selection_geometry must stay populated while link_popup is open"
                    );
                    v.overlays.close_link_popup(103.0);
                    v.set_form_factor(crate::FormFactor::Phone, w, cx);
                    v.select_document_range(
                        crate::editor_session::DocumentSelection::caret(
                            crate::editor_session::DocPoint::new("showcase-intro", 0),
                        ),
                        w,
                        cx,
                    );
                    let layout = v.flow_layout().unwrap();
                    v.sync_link_popup_for_caret(&layout, 104.0);
                    assert!(
                        v.overlays.link_popup().is_none(),
                        "touch hosts must not auto-open link_popup from caret movement"
                    );
                    v.overlays.reset();
                    assert!(!v.overlays.keyboard_toolbar_visible());
                })
                .unwrap();
        });
    }
}
