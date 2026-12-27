//! Deterministic tests for the link popup dropdown rows under real clicks, the hover leave
//! delay of the link popup under a moving pointer, the closing of block toolbar submenus, and
//! the copy, link and scroll behavior of the block menu and the formatting toolbar.

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use y_octo::{Any, TextAttributes};

    use crate::{
        BlockLink, HOME_PAGE_ID, PlaygroundTheme, TOPBAR_HEIGHT,
        block_link::ParsedBlockLink,
        editor_session::DocPoint,
        overlays::{
            ActiveSelection, BlockToolbarSubmenu, BookmarkCardStyle, BookmarkToolbarAction,
            CalloutAction, LINK_HOVER_DELAY_MS, OverlayEvent, marks_in_range,
        },
        room_client::DocState,
    };

    use super::super::tests::{Session, element, open};

    /// A page with a note `n` whose blocks `build` adds.
    fn open_page(build: impl FnOnce(&mut PageDocSession)) -> Session {
        open_page_at(1280, build)
    }

    fn open_page_at(width: u32, build: impl FnOnce(&mut PageDocSession)) -> Session {
        open_page_sized(width, 800, &[], build)
    }

    /// A `width` × `height` window on the page of `open_page`, in a workspace that also
    /// holds the `(id, title)` pages of `other_pages`.
    fn open_page_sized(
        width: u32,
        height: u32,
        other_pages: &[(&str, &str)],
        build: impl FnOnce(&mut PageDocSession),
    ) -> Session {
        let session = open(width, height, PlaygroundTheme::Light);
        let mut state = DocState::new("link-popup-submenus", 93).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Page", 1)
            .unwrap();
        for &(id, title) in other_pages {
            state.workspace.create_page(id, title, 1).unwrap();
        }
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

    fn copy_menu_page() -> Session {
        copy_menu_page_sized(1280, 800)
    }

    fn copy_menu_page_sized(width: u32, height: u32) -> Session {
        open_page_sized(width, height, &[], |page| {
            for (id, text) in [("first", "alpha beta"), ("second", "gamma delta")] {
                page.add_block(
                    id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: text.into(),
                    },
                    Some("n"),
                    None,
                    3,
                )
                .unwrap();
            }
            page.format_text(
                "first",
                "prop:text",
                6,
                4,
                TextAttributes::from([("bold".into(), Any::True)]),
                4,
            )
            .unwrap();
        })
    }

    fn select_with_drag_handle(session: &Session, block_id: &str) -> ui::FrameSnapshot {
        let frame = session.settle();
        let bounds = element(&frame, &format!("page.block.{block_id}")).bounds;
        session.pointer(bounds.x + 12.0, bounds.y + 8.0, false);
        session.click(&session.settle(), "overlay.drag_handle");
        let frame = session.settle();
        assert!(frame.elements.contains_key("overlay.format_toolbar"));
        session.view(|v, _| assert!(v.editor.block_selection.iter().any(|id| id == block_id)));
        frame
    }

    fn clipboard(session: &Session) -> Option<String> {
        session
            .app
            .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }

    fn assert_toast(session: &Session, message: &str) {
        assert_eq!(
            element(&session.settle(), "overlay.context_menu.toast")
                .text
                .as_deref(),
            Some(message),
        );
    }

    #[test]
    fn drag_handle_and_text_selection_copy_markdown_and_page_links() {
        let session = copy_menu_page();
        session.view(|v, _| v.set_block_link_origin(Some("https://editor.example.org")));
        for (start, end, markdown, target) in [
            (
                DocPoint::new("first", 6),
                DocPoint::new("first", 10),
                "**beta**",
                "first",
            ),
            (
                DocPoint::new("second", 5),
                DocPoint::new("first", 6),
                "**beta**\ngamma",
                "first%2Csecond",
            ),
        ] {
            for (action, expected, toast) in [
                ("copy_markdown", markdown.to_string(), "Copied as Markdown"),
                (
                    "copy_link",
                    format!(
                        "https://editor.example.org/workspace/link-popup-submenus/doc%3Ahome?blockIds={target}"
                    ),
                    "Copied link to clipboard",
                ),
            ] {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |v, w, cx| {
                            v.select_document_range(
                                crate::editor_session::DocumentSelection {
                                    anchor: start.clone(),
                                    focus: end.clone(),
                                },
                                w,
                                cx,
                            );
                        })
                        .unwrap()
                });
                session.click(&session.settle(), "overlay.format_toolbar.more");
                session.click(
                    &session.settle(),
                    &format!("overlay.format_toolbar.more.{action}"),
                );
                assert_eq!(clipboard(&session).as_deref(), Some(expected.as_str()));
                assert_toast(&session, toast);
                assert!(
                    !session
                        .settle()
                        .elements
                        .contains_key("overlay.format_toolbar.more_menu")
                );
            }
        }

        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.set_block_selection(vec!["second".into(), "first".into()], false, w, cx);
                })
                .unwrap()
        });
        for (entry, expected, toast) in [
            (
                "copy_markdown",
                "alpha **beta**\ngamma delta".to_string(),
                "Copied as Markdown",
            ),
            (
                "copy_link",
                "https://editor.example.org/workspace/link-popup-submenus/doc%3Ahome?blockIds=first%2Csecond".to_string(),
                "Copied link to clipboard",
            ),
        ] {
            session.click(&select_with_drag_handle(&session, "first"), "overlay.format_toolbar.more");
            session.click(
                &session.settle(),
                &format!("overlay.format_toolbar.more.{entry}"),
            );
            assert_eq!(clipboard(&session).as_deref(), Some(expected.as_str()));
            assert_toast(&session, toast);
            assert!(!session.settle().elements.contains_key("overlay.format_toolbar.more_menu"));
        }
    }

    #[test]
    fn drag_handle_and_text_selection_copy_page_references_as_markdown_links() {
        let origin = "https://editor.example.org/workspace/link-popup-submenus";
        let expected = format!(
            "See [Edgeless notes]({origin}/doc%3Aedgeless?mode=edgeless&blockIds=b1%2Cb2), \
             [\\[alias\\]]({origin}/doc%3Aedgeless) and [Untitled]({origin}/missing)."
        );
        let session = open_page_sized(1280, 800, &[("doc:edgeless", "Edgeless notes")], |page| {
            page.add_block(
                "refs",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "See @, @ and @.".into(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            for (offset, page_id, title, params) in [
                (4, "doc:edgeless", None, true),
                (7, "doc:edgeless", Some("[alias]"), false),
                (13, "missing", None, false),
            ] {
                let mut reference = y_octo::AHashMap::from_iter([
                    ("type".into(), Any::String("LinkedPage".into())),
                    ("pageId".into(), Any::String(page_id.into())),
                ]);
                if let Some(title) = title {
                    reference.insert("title".into(), Any::String(title.into()));
                }
                if params {
                    let ids = ["b1", "b2"].map(|id| Any::String(id.into()));
                    let params = y_octo::AHashMap::from_iter([
                        ("mode".into(), Any::String("edgeless".into())),
                        ("blockIds".into(), Any::Array(ids.into())),
                        ("elementIds".into(), Any::Array(Vec::new())),
                    ]);
                    reference.insert("params".into(), Any::Object(Box::new(params)));
                }
                let attrs =
                    TextAttributes::from([("reference".into(), Any::Object(Box::new(reference)))]);
                page.format_text("refs", "prop:text", offset, 1, attrs, 4)
                    .unwrap();
            }
        });
        session.view(|v, _| v.set_block_link_origin(Some("https://editor.example.org")));
        for menu in ["format", "grabber"] {
            session.app.update(|cx| {
                cx.write_to_clipboard(ui::ClipboardItem::new_string(String::new()));
            });
            if menu == "format" {
                session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
                    block_id: "refs".into(),
                    start_utf16: 0,
                    end_utf16: 15,
                })));
                session.click(&session.settle(), "overlay.format_toolbar.more");
                session.click(
                    &session.settle(),
                    "overlay.format_toolbar.more.copy_markdown",
                );
            } else {
                session.click(
                    &select_with_drag_handle(&session, "refs"),
                    "overlay.format_toolbar.more",
                );
                session.click(
                    &session.settle(),
                    "overlay.format_toolbar.more.copy_markdown",
                );
            }
            assert_eq!(
                clipboard(&session).as_deref(),
                Some(expected.as_str()),
                "{menu}"
            );
            assert_toast(&session, "Copied as Markdown");
        }
    }

    #[test]
    fn grabber_and_text_range_copy_table_references_as_markdown() {
        use y_octo::{TextDeltaOp, TextInsert};

        let session = open_page_sized(1280, 800, &[("doc:target", "Target")], |page| {
            for (id, spec) in [
                (
                    "before",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Before".into(),
                    },
                ),
                (
                    "table",
                    BlockSpec::Table {
                        rows: vec![vec!["See ".into(), "control".into()]],
                    },
                ),
                (
                    "after",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "After".into(),
                    },
                ),
            ] {
                page.add_block(id, spec, Some("n"), None, 3).unwrap();
            }
            let snap = page.read_page_snapshot().unwrap();
            let BlockContent::Table(table) = &snap.block("table").unwrap().content else {
                panic!("expected a table");
            };
            let ids = |id: &str| Any::Array(vec![Any::String(id.into())]);
            let params = Any::Object(Box::new(y_octo::AHashMap::from_iter([
                ("mode".into(), Any::String("edgeless".into())),
                ("blockIds".into(), ids("block")),
                ("elementIds".into(), ids("shape")),
            ])));
            let reference = Any::Object(Box::new(y_octo::AHashMap::from_iter([
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("doc:target".into())),
                ("title".into(), Any::String("Alias|Title".into())),
                ("params".into(), params),
            ])));
            page.apply_table_cell_text_delta(
                "table",
                &table.rows[0].row_id,
                &table.columns[0].column_id,
                &[
                    TextDeltaOp::Retain {
                        retain: 4,
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(TextAttributes::from([("reference".into(), reference)])),
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(".\nnext|line".into()),
                        format: None,
                    },
                ],
                4,
            )
            .unwrap();
        });

        for (web, path) in [
            (false, "/workspace/link-popup-submenus/doc%3Atarget?"),
            (
                true,
                "/desktop/?workspace=link-popup-submenus&doc=doc%3Atarget&",
            ),
        ] {
            session.view(|v, _| {
                v.set_block_link_origin(Some("https://editor.example.org"));
                v.set_web_desktop_link_mode(web);
            });
            let expected = format!(
                "| See [Alias\\|Title](https://editor.example.org{path}mode=edgeless&blockIds=block&elementIds=shape).<br>next\\|line | control |\n| --- | --- |"
            );
            session.click(
                &select_with_drag_handle(&session, "table"),
                "overlay.format_toolbar.more",
            );
            session.click(
                &session.settle(),
                "overlay.format_toolbar.more.copy_markdown",
            );
            assert_eq!(clipboard(&session).as_deref(), Some(expected.as_str()));

            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.select_document_range(
                            crate::editor_session::DocumentSelection {
                                anchor: DocPoint::new("before", 0),
                                focus: DocPoint::new("after", 5),
                            },
                            w,
                            cx,
                        );
                    })
                    .unwrap();
            });
            session.click(&session.settle(), "overlay.format_toolbar.more");
            session.click(
                &session.settle(),
                "overlay.format_toolbar.more.copy_markdown",
            );
            assert_eq!(
                clipboard(&session),
                Some(format!("Before\n\n{expected}\n\nAfter"))
            );
        }
    }

    #[test]
    fn drag_handle_keeps_format_toolbar_more_in_short_and_narrow_windows() {
        for (width, height) in [(1280, 260), (320, 600)] {
            let session = copy_menu_page_sized(width, height);
            let frame = select_with_drag_handle(&session, "first");
            let toolbar = element(&frame, "overlay.format_toolbar").bounds;
            let more = element(&frame, "overlay.format_toolbar.more").bounds;
            assert!(
                toolbar.x >= 8.0 && more.x + more.width <= width as f32 - 8.0,
                "{width}x{height}: toolbar={toolbar:?}, More={more:?}"
            );
            assert!(toolbar.y >= crate::TOPBAR_HEIGHT, "{toolbar:?}");
            assert!(
                toolbar.y + toolbar.height <= height as f32 - 8.0,
                "{toolbar:?}"
            );
        }
    }

    #[test]
    fn narrow_drag_handle_more_runs_table_and_linked_document_creation() {
        for action in ["create_table", "create_linked_doc"] {
            let session = copy_menu_page_sized(320, 600);
            let frame = select_with_drag_handle(&session, "first");
            for direct in ["create_table", "create_linked_doc"] {
                assert!(
                    !frame
                        .elements
                        .contains_key(&format!("overlay.format_toolbar.{direct}"))
                );
            }
            session.click(&frame, "overlay.format_toolbar.more");
            let menu = session.settle();
            for item in ["create_table", "create_linked_doc"] {
                assert!(
                    menu.elements
                        .contains_key(&format!("overlay.format_toolbar.more.{item}"))
                );
            }
            session.click(&menu, &format!("overlay.format_toolbar.more.{action}"));

            if action == "create_linked_doc" {
                session.click(&session.settle(), "overlay.bookmark_prompt.apply");
                let note = session.node("n").expect("note");
                let BlockContent::EmbedLinkedDoc { page_id, .. } = &note.children[0].content else {
                    panic!("expected a linked document card");
                };
                assert_ne!(page_id, HOME_PAGE_ID);
                assert!(session.node("first").is_none());
            } else {
                let note = session.node("n").expect("note");
                let database = &note.children[0];
                assert!(matches!(database.content, BlockContent::Database { .. }));
                assert_eq!(database.children.len(), 1);
                assert_eq!(database.children[0].id, "first");
            }
            assert_eq!(session.node("n").expect("note").children[1].id, "second");
            session.undo();
            let note = session.node("n").expect("note");
            assert_eq!(note.children[0].id, "first");
            assert_eq!(note.children[1].id, "second");
        }
    }

    #[test]
    fn copied_multi_block_page_links_open_ordered_ids_in_the_editor() {
        let session = copy_menu_page();
        session.view(|v, _| v.set_block_link_origin(Some("https://editor.example.org")));
        let single_opened = Rc::new(RefCell::new(Vec::new()));
        let single_sink = single_opened.clone();
        session.view(|v, _| {
            v.set_block_link_handler(move |target, url, _| {
                single_sink.borrow_mut().push((target, url.to_owned()));
            });
        });
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.set_block_selection(vec!["first".into(), "second".into()], false, w, cx);
                })
                .unwrap()
        });
        session.click(&session.settle(), "overlay.format_toolbar.more");
        session.click(&session.settle(), "overlay.format_toolbar.more.copy_link");
        let url = clipboard(&session).unwrap();
        let link = BlockLink {
            origin: "https://editor.example.org".into(),
            workspace_id: "link-popup-submenus".into(),
            doc_id: HOME_PAGE_ID.into(),
            block_id: "first".into(),
        };
        let ordered_ids = vec!["first".to_owned(), "second".to_owned()];
        assert_eq!(
            BlockLink::parse(&url),
            Some(ParsedBlockLink::Page {
                link: link.clone(),
                block_ids: ordered_ids.clone(),
            })
        );
        // Without a multi-block handler, fall back to the single-block handler without opening externally.
        session.view(|v, cx| v.open_editor_url(url.clone(), cx));
        assert_eq!(*single_opened.borrow(), [(link.clone(), url.clone())]);
        session.view(|v, _| assert_eq!(v.last_external_opened_url(), None));

        // With a page-block handler, deliver the full ordered IDs and skip both fallback and external open.
        let page_opened = Rc::new(RefCell::new(Vec::new()));
        let page_sink = page_opened.clone();
        session.view(|v, _| {
            v.set_page_block_link_handler(move |target, ids, url, _| {
                page_sink.borrow_mut().push((target, ids, url.to_owned()));
            });
        });
        session.view(|v, cx| v.open_editor_url(url.clone(), cx));
        assert_eq!(*page_opened.borrow(), [(link, ordered_ids, url)]);
        assert_eq!(single_opened.borrow().len(), 1);
        session.view(|v, _| assert_eq!(v.last_external_opened_url(), None));

        // A malformed multi-ID link bypasses both handlers and falls through to external open.
        let malformed = format!(
            "https://editor.example.org/workspace/link-popup-submenus/{HOME_PAGE_ID}?blockIds=first%2C%2Csecond"
        );
        session.view(|v, cx| v.open_editor_url(malformed.clone(), cx));
        assert_eq!(page_opened.borrow().len(), 1);
        assert_eq!(single_opened.borrow().len(), 1);
        session.view(|v, _| assert_eq!(v.last_external_opened_url(), Some(malformed.as_str())));
    }

    #[test]
    fn drag_handle_and_text_selection_hide_block_links_in_active_notes() {
        let session = copy_menu_page();
        session.view(|v, cx| {
            v.set_mode_immediate(crate::PlaygroundMode::Edgeless, cx);
            v.set_edgeless_camera(-200.0, -140.0, 1.0, cx);
        });
        session.settle();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    assert!(v.edgeless_begin_inline_edit("n", w, cx));
                })
                .unwrap()
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: "first".into(),
            start_utf16: 6,
            end_utf16: 10,
        })));
        session.click(&session.settle(), "overlay.format_toolbar.more");
        let format = session.settle();
        assert!(
            !format
                .elements
                .contains_key("overlay.format_toolbar.more.copy_link")
        );
        session.click(&format, "overlay.format_toolbar.more.copy_markdown");
        assert_eq!(clipboard(&session).as_deref(), Some("**beta**"));
        assert_toast(&session, "Copied as Markdown");

        session.overlay(OverlayEvent::DragHandlePress {
            block_id: "first".into(),
            anchor: (240.0, 200.0),
        });
        session.overlay(OverlayEvent::PointerUp);
        session.click(&session.settle(), "overlay.format_toolbar.more");
        let grabber = session.settle();
        assert!(
            !grabber
                .elements
                .contains_key("overlay.format_toolbar.more.copy_link")
        );
        session.click(&grabber, "overlay.format_toolbar.more.copy_markdown");
        assert_eq!(clipboard(&session).as_deref(), Some("alpha **beta**"));
        assert_toast(&session, "Copied as Markdown");
    }

    #[test]
    fn drag_handle_format_toolbar_escapes_menu_then_clears_block_selection() {
        let session = copy_menu_page();
        let frame = select_with_drag_handle(&session, "first");
        session.click(&frame, "overlay.format_toolbar.turn_into");
        assert!(
            session
                .settle()
                .elements
                .contains_key("overlay.format_toolbar.turn_into_menu")
        );
        session.key("escape");
        let frame = session.settle();
        assert!(
            !frame
                .elements
                .contains_key("overlay.format_toolbar.turn_into_menu")
        );
        assert!(frame.elements.contains_key("overlay.format_toolbar"));
        session.key("escape");
        let frame = session.settle();
        assert!(!frame.elements.contains_key("overlay.format_toolbar"));
        session.view(|v, _| assert!(v.editor.block_selection.is_empty()));
    }

    #[test]
    fn drag_handle_and_text_selection_convert_equations_and_callouts() {
        for (menu, conversion) in [
            ("format", "callout"),
            ("format", "equation"),
            ("grabber", "callout"),
            ("grabber", "equation"),
        ] {
            let session = copy_menu_page();
            if menu == "format" {
                session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
                    block_id: "first".into(),
                    start_utf16: 6,
                    end_utf16: 10,
                })));
            } else {
                select_with_drag_handle(&session, "first");
            }
            session.click(&session.settle(), "overlay.format_toolbar.turn_into");
            session.click(
                &session.settle(),
                &format!("overlay.format_toolbar.turn_into.{conversion}"),
            );
            let child = session.view(|v, _| {
                let snapshot = v.page_snapshot().unwrap();
                let replacement = &snapshot.block("n").unwrap().children[0];
                match (&replacement.content, conversion) {
                    (BlockContent::Callout { .. }, "callout") => {
                        let p = &replacement.children[0];
                        let BlockContent::Paragraph {
                            kind: ParagraphType::Text,
                            text,
                            ..
                        } = &p.content
                        else {
                            panic!("missing Callout paragraph");
                        };
                        assert_eq!(text.plain, "alpha beta");
                        assert!(marks_in_range(text, 6, 10).bold);
                        Some(p.id.clone())
                    }
                    (BlockContent::Latex { latex, .. }, "equation") => {
                        assert_eq!(latex, "alpha beta");
                        None
                    }
                    (content, _) => panic!("{menu}: unexpected {content:?} after {conversion}"),
                }
            });
            if let Some(child) = child {
                session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
                    block_id: child,
                    start_utf16: 6,
                    end_utf16: 10,
                })));
                session.click(&session.settle(), "overlay.format_toolbar.turn_into");
                let frame = session.settle();
                assert!(
                    frame
                        .elements
                        .contains_key("overlay.format_toolbar.turn_into_menu")
                );
                assert!(
                    !frame
                        .elements
                        .contains_key("overlay.format_toolbar.turn_into.callout")
                );
            }
            session.undo();
            session.view(|v, _| {
                let snapshot = v.page_snapshot().unwrap();
                assert_eq!(snapshot.block("n").unwrap().children[0].id, "first");
            });
        }
    }

    fn linked_paragraph(
        page: &mut PageDocSession,
        id: &str,
        text: &str,
        link: (u64, u64),
        url: &str,
    ) {
        page.add_block(
            id,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: text.into(),
            },
            Some("n"),
            None,
            3,
        )
        .unwrap();
        page.format_text(
            id,
            "prop:text",
            link.0,
            link.1,
            TextAttributes::from([("link".to_string(), Any::String(url.into()))]),
            4,
        )
        .unwrap();
    }

    #[test]
    fn long_link_actions_fit_and_submenus_align_to_their_buttons() {
        for width in [320, 360, 960] {
            for direction in [ui::Direction::Ltr, ui::Direction::Rtl] {
                let session = open_page_at(width, |page| {
                    linked_paragraph(
                        page,
                        "link",
                        "Read the guide",
                        (9, 5),
                        "https://editor-handbook.example.com/keyboard-shortcuts",
                    );
                });
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |_, window, cx| {
                            window.set_root_layout_direction(direction);
                            cx.notify();
                        })
                        .unwrap()
                });
                session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                    "link", 11,
                ))));
                let frame = session.settle();
                for action in ["open", "edit", "more"] {
                    let bounds = element(&frame, &format!("overlay.link_popup.{action}")).bounds;
                    assert!(
                        bounds.x >= 8.0 && bounds.x + bounds.width <= width as f32 - 8.0,
                        "{width} {direction:?} {action}: {bounds:?}"
                    );
                }
                for action in ["view", "more"] {
                    let trigger = format!("overlay.link_popup.{action}");
                    session.click(&session.settle(), &trigger);
                    let frame = session.settle();
                    let button = element(&frame, &trigger).bounds;
                    let menu = element(&frame, &format!("{trigger}_menu")).bounds;
                    let start = if direction.is_rtl() {
                        button.x + button.width - menu.width
                    } else {
                        button.x
                    };
                    let expected = start.clamp(8.0, width as f32 - menu.width - 8.0);
                    assert!(
                        (menu.x - expected).abs() <= 1.0,
                        "{action} {width} {direction:?} {button:?} {menu:?}"
                    );
                    session.click(&frame, &trigger);
                }
            }
        }
    }

    #[test]
    fn scrolling_an_extra_narrow_link_popup_reveals_more() {
        let session = open_page_at(240, |page| {
            linked_paragraph(
                page,
                "link",
                "Open guide",
                (5, 5),
                "https://example.com/handbook/",
            );
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "link", 7,
        ))));
        let frame = session.settle();
        let bar = element(&frame, "overlay.link_popup").bounds;
        session
            .headless
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position: ui::point(
                    ui::px(bar.x + bar.width / 2.0),
                    ui::px(bar.y + bar.height / 2.0),
                ),
                delta: ui::ScrollDelta::Pixels(ui::point(ui::px(-200.0), ui::px(0.0))),
                modifiers: Default::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        let frame = session.settle();
        let more = element(&frame, "overlay.link_popup.more").bounds;
        assert!(
            more.x >= bar.x && more.x + more.width <= bar.x + bar.width,
            "{more:?} {bar:?}"
        );
        session.click(&frame, "overlay.link_popup.more");
        assert!(
            session
                .settle()
                .elements
                .contains_key("overlay.link_popup.more_menu")
        );
    }

    #[test]
    fn link_popup_view_and_more_rows_act_on_a_real_click() {
        let session = open_page(|page| {
            linked_paragraph(
                page,
                "p-card",
                "Visit AFFiNE docs",
                (6, 6),
                "https://www.affine.pro/docs/",
            );
            linked_paragraph(
                page,
                "p-unlink",
                "Read the guide",
                (9, 5),
                "https://example.com/",
            );
        });

        // `Inline view ▾` -> `Card view`: the press on the row lies outside the capsule.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-card", 8,
        ))));
        let frame = session.settle();
        session.click(&frame, "overlay.link_popup.view");
        let frame = session.settle();
        session.click(&frame, "overlay.link_popup.card");
        let _ = session.settle();
        let note = session.node("n").expect("note");
        let card_at = note
            .children
            .iter()
            .position(|c| matches!(&c.content, BlockContent::Bookmark { url, .. } if url == "https://www.affine.pro/docs/"))
            .expect("Card view adds a bookmark card");
        assert_eq!(
            note.children[card_at - 1].id,
            "p-card",
            "the card goes right below the link"
        );
        assert_eq!(marks_in_range(&session.text("p-card"), 6, 12).link, None);

        // `⋮ More` -> `Remove link`.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-unlink", 11,
        ))));
        let frame = session.settle();
        session.click(&frame, "overlay.link_popup.more");
        let frame = session.settle();
        session.click(&frame, "overlay.link_popup.unlink");
        let _ = session.settle();
        assert_eq!(marks_in_range(&session.text("p-unlink"), 9, 14).link, None);
    }

    #[test]
    fn hover_link_popup_closes_after_leave_delay_while_pointer_keeps_moving() {
        let session = open_page(|page| {
            linked_paragraph(
                page,
                "p-link",
                "Visit AFFiNE site",
                (6, 6),
                "https://affine.pro/",
            );
        });
        let (hx, hy) = session.view(|v, _| {
            let layout = v.flow_layout().unwrap();
            let block = layout.block("p-link").unwrap();
            let geom = v.current_page_geometry(1280.0);
            let caret = block.caret_rect(DocPoint::new("p-link", 8).caret).unwrap();
            (
                geom.column_x + caret.x + 4.0,
                TOPBAR_HEIGHT + caret.y + caret.h * 0.5,
            )
        });
        session.pointer(hx, hy, false);
        session
            .platform
            .advance_clock(Duration::from_millis(LINK_HOVER_DELAY_MS as u64 + 10));
        session.platform.run_until_parked();
        assert!(session.settle().elements.contains_key("overlay.link_popup"));

        // Leave the link and keep moving every 80 ms over empty page space.
        for step in 0..4 {
            session.pointer(1200.0, 700.0 - step as f32 * 6.0, false);
            assert!(
                session.frame().elements.contains_key("overlay.link_popup"),
                "{} ms after leaving the popup is still in its 250 ms leave delay",
                step * 80
            );
            session.platform.advance_clock(Duration::from_millis(80));
            session.platform.run_until_parked();
        }
        assert!(
            !session.settle().elements.contains_key("overlay.link_popup"),
            "320 ms of pointer moves after leaving must close the hover popup"
        );
    }

    #[test]
    fn block_toolbar_submenus_close_on_actions_reselection_and_outside_press() {
        let session = open_page(|page| {
            page.add_block(
                "b-bm",
                BlockSpec::Bookmark {
                    url: "https://affine.pro".into(),
                    title: Some("AFFiNE".into()),
                    description: None,
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "b-callout",
                BlockSpec::Callout {
                    icon: "\u{1F4A1}".into(),
                    background_color: Some("grey".into()),
                },
                Some("n"),
                None,
                4,
            )
            .unwrap();
            page.add_block(
                "b-other",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Other".into(),
                },
                Some("n"),
                None,
                5,
            )
            .unwrap();
        });
        let open_menu = |block: &str, sub: BlockToolbarSubmenu, menu: &str| {
            session.overlay(OverlayEvent::SelectBlock(block.into()));
            session.overlay(OverlayEvent::ToggleBlockSubmenu(sub));
            assert!(session.settle().elements.contains_key(menu), "{menu} opens");
        };
        let cases = [
            (
                "b-bm",
                BlockToolbarSubmenu::BookmarkStyle("b-bm".into()),
                "overlay.bookmark_toolbar.style_menu",
                OverlayEvent::BookmarkToolbarAction {
                    block_id: "b-bm".into(),
                    action: BookmarkToolbarAction::SetStyle(BookmarkCardStyle::List),
                },
            ),
            (
                "b-bm",
                BlockToolbarSubmenu::BookmarkMore("b-bm".into()),
                "overlay.bookmark_toolbar.more_menu",
                OverlayEvent::BookmarkToolbarAction {
                    block_id: "b-bm".into(),
                    action: BookmarkToolbarAction::Copy,
                },
            ),
            (
                "b-callout",
                BlockToolbarSubmenu::CalloutColor("b-callout".into()),
                "overlay.callout_toolbar.color_menu",
                OverlayEvent::CalloutAction {
                    block_id: "b-callout".into(),
                    action: CalloutAction::SetBackground("blue".into()),
                },
            ),
            (
                "b-callout",
                BlockToolbarSubmenu::CalloutMore("b-callout".into()),
                "overlay.callout_toolbar.more_menu",
                OverlayEvent::CalloutAction {
                    block_id: "b-callout".into(),
                    action: CalloutAction::Delete,
                },
            ),
        ];
        for (block, sub, menu, action) in cases {
            open_menu(block, sub, menu);
            session.overlay(action);
            assert!(
                !session.settle().elements.contains_key(menu),
                "{menu} closes after its action"
            );
        }

        // Selecting another block and coming back shows the toolbar without the old submenu.
        open_menu(
            "b-bm",
            BlockToolbarSubmenu::BookmarkMore("b-bm".into()),
            "overlay.bookmark_toolbar.more_menu",
        );
        session.overlay(OverlayEvent::SelectBlock("b-other".into()));
        session.overlay(OverlayEvent::SelectBlock("b-bm".into()));
        let frame = session.settle();
        assert!(frame.elements.contains_key("overlay.bookmark_toolbar"));
        assert!(
            !frame
                .elements
                .contains_key("overlay.bookmark_toolbar.more_menu")
        );

        // A press outside the submenu and its toolbar closes it; a press on the toolbar does not.
        open_menu(
            "b-bm",
            BlockToolbarSubmenu::BookmarkMore("b-bm".into()),
            "overlay.bookmark_toolbar.more_menu",
        );
        let frame = session.settle();
        let bar = element(&frame, "overlay.bookmark_toolbar").bounds;
        session.headless.simulate_click(ui::point(
            ui::px(bar.x + 2.0),
            ui::px(bar.y + bar.height * 0.5),
        ));
        session.platform.run_until_parked();
        assert!(
            session
                .settle()
                .elements
                .contains_key("overlay.bookmark_toolbar.more_menu")
        );
        session
            .headless
            .simulate_click(ui::point(ui::px(1276.0), ui::px(TOPBAR_HEIGHT * 0.5)));
        session.platform.run_until_parked();
        assert!(
            !session
                .settle()
                .elements
                .contains_key("overlay.bookmark_toolbar.more_menu")
        );
    }

    #[test]
    fn destructive_toolbar_menu_icons_turn_danger_red_on_hover() {
        let danger_red_icon_pixels = |session: &Session, row: ui::SnapshotRect| -> usize {
            let mut count = 0usize;
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |_, window, _| {
                        let scale = window.scale_factor();
                        let img = window.render_to_image().expect("render image");
                        let x0 = ((row.x + 8.0) * scale).floor().max(0.0) as u32;
                        let y0 = ((row.y + 5.0) * scale).floor().max(0.0) as u32;
                        let x1 = (((row.x + 28.0) * scale).ceil() as u32).min(img.width());
                        let y1 = (((row.y + 25.0) * scale).ceil() as u32).min(img.height());
                        for y in y0..y1 {
                            for x in x0..x1 {
                                let [r, g, b, _] = img.get_pixel(x, y).0;
                                if r.saturating_sub(g) >= 70 && r.saturating_sub(b) >= 70 {
                                    count += 1;
                                }
                            }
                        }
                    })
                    .unwrap();
            });
            count
        };

        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let session = open_page_sized(1280, 800, &[("doc:linked", "Linked")], |page| {
                page.add_block(
                    "b-para",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Paragraph".into(),
                    },
                    Some("n"),
                    None,
                    3,
                )
                .unwrap();
                page.add_block(
                    "b-link",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "AFFiNE".into(),
                    },
                    Some("n"),
                    None,
                    4,
                )
                .unwrap();
                let attrs = TextAttributes::from([(
                    "link".into(),
                    Any::String("https://affine.pro".into()),
                )]);
                page.format_text("b-link", "prop:text", 0, 6, attrs, 5)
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
                    6,
                )
                .unwrap();
                page.add_block(
                    "b-callout",
                    BlockSpec::Callout {
                        icon: "\u{1F4A1}".into(),
                        background_color: Some("grey".into()),
                    },
                    Some("n"),
                    None,
                    7,
                )
                .unwrap();
                page.add_block(
                    "b-att",
                    BlockSpec::Attachment {
                        name: "report.pdf".into(),
                        size: 128,
                        mime_type: "application/pdf".into(),
                        source_id: "att-src".into(),
                        embed: false,
                        caption: String::new(),
                    },
                    Some("n"),
                    None,
                    8,
                )
                .unwrap();
                page.add_block(
                    "b-img",
                    BlockSpec::Image {
                        source_id: "img-src".into(),
                        caption: String::new(),
                        width: 240.0,
                        height: 160.0,
                        xywh: None,
                    },
                    Some("n"),
                    None,
                    9,
                )
                .unwrap();
                page.add_block(
                    "b-embed",
                    BlockSpec::EmbedLinkedDoc {
                        page_id: "doc:linked".into(),
                        style: "horizontal".into(),
                        caption: String::new(),
                    },
                    Some("n"),
                    None,
                    10,
                )
                .unwrap();
                page.add_block(
                    "b-sref",
                    BlockSpec::SurfaceRef {
                        reference: "frame-1".into(),
                        ref_flavour: "affine:frame".into(),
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
                    .update(cx, |v, _w, cx| {
                        v.set_theme(theme, cx);
                    })
                    .unwrap();
            });
            let _ = session.settle();

            let check_row = |label: &str, row_id: &str| {
                let _ = session.settle();
                session.pointer(1.0, 1.0, false);
                let frame = session.settle();
                let row = element(&frame, row_id).bounds;
                let rest = danger_red_icon_pixels(&session, row);
                assert_eq!(
                    rest, 0,
                    "{theme:?} {label}: rest leading icon must not be danger red (got {rest} px)",
                );

                session.pointer(row.x + row.width * 0.5, row.y + row.height * 0.5, false);
                let _ = session.settle();
                let hovered = danger_red_icon_pixels(&session, row);
                assert!(
                    hovered >= 20,
                    "{theme:?} {label}: hovered leading icon must turn danger red (got {hovered} px)",
                );
            };

            // 1. Format toolbar More -> Delete (paint_toolbar/dropdowns.rs)
            session.click(
                &select_with_drag_handle(&session, "b-para"),
                "overlay.format_toolbar.more",
            );
            check_row("format_toolbar", "overlay.format_toolbar.more.delete");

            // 2..7. Block toolbars (bookmark, callout, attachment, image, embed, surface_ref)
            let block_cases = [
                (
                    "bookmark",
                    "b-bm",
                    BlockToolbarSubmenu::BookmarkMore("b-bm".into()),
                    "overlay.bookmark_toolbar.delete",
                ),
                (
                    "callout",
                    "b-callout",
                    BlockToolbarSubmenu::CalloutMore("b-callout".into()),
                    "overlay.callout_toolbar.delete",
                ),
                (
                    "attachment",
                    "b-att",
                    BlockToolbarSubmenu::AttachmentMore("b-att".into()),
                    "overlay.attachment_toolbar.more.delete",
                ),
                (
                    "image",
                    "b-img",
                    BlockToolbarSubmenu::ImageMore("b-img".into()),
                    "overlay.image_toolbar.delete",
                ),
                (
                    "embed_linked_doc",
                    "b-embed",
                    BlockToolbarSubmenu::EmbedMore("b-embed".into()),
                    "overlay.embed_toolbar.more.delete",
                ),
                (
                    "surface_ref",
                    "b-sref",
                    BlockToolbarSubmenu::EmbedMore("b-sref".into()),
                    "overlay.embed_toolbar.more.delete",
                ),
            ];
            for (name, block, sub, row_id) in block_cases {
                session.overlay(OverlayEvent::SelectBlock(block.into()));
                session.overlay(OverlayEvent::ToggleBlockSubmenu(sub));
                check_row(name, row_id);
            }

            // 8. Link popup More -> Remove link (link_popup/render.rs)
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
                block_id: "b-link".into(),
                start_utf16: 2,
                end_utf16: 2,
            })));
            let _ = session.settle();
            session.overlay(OverlayEvent::ToggleBlockSubmenu(
                BlockToolbarSubmenu::LinkPopupMore,
            ));
            check_row("link_popup", "overlay.link_popup.unlink");
        }
    }
}
