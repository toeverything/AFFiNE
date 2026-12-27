//! Deterministic tests for embed view conversions, image downloads through a host channel,
//! `Create Table` from a block selection, table growth from real clicks and drags on the hover
//! add bars (and its cancellation), table area selection and clipboard edits, the axis pill menus and block toolbar dropdown rows under
//! real clicks, toolbar tooltips beside open dropdowns, table column resize handles, read-only
//! embed cards, and the `Highlight` dropdown placement, scroll and clipped row hits.

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_playground_doc::{
        read::{BlockContent, BlockNode, ExternalEmbedKind, TableData},
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use y_octo::{Any, SessionValue, TextDeltaOp};

    use crate::{
        DownloadedBlob, FormFactor, HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme,
        overlays::{
            ActiveSelection, EmbedToolbarAction, FormatAction, ImageToolbarAction, OpenDocRequest,
            OverlayEvent, ReferenceOpenMode,
        },
        room_client::DocState,
    };

    use super::super::tests::{Session, element, open_with_options};

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(48, 32, image::Rgba([40, 120, 220, 255]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("png encode");
        out
    }

    /// A page with a note `n` whose blocks `build` adds, in a 1280 px wide window.
    fn open_page(
        height: u32,
        options: PlaygroundOptions,
        build: impl FnOnce(&mut DocState),
    ) -> Session {
        open_at(1280, height, options, build)
    }

    fn open_at(
        width: u32,
        height: u32,
        options: PlaygroundOptions,
        build: impl FnOnce(&mut DocState),
    ) -> Session {
        let session = open_with_options(width, height, options);
        let mut state = DocState::new("embed-views-tables", 94).unwrap();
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
        }
        build(&mut state);
        session.view(|v, cx| v.set_document(state, cx));
        let _ = session.settle();
        session
    }

    fn home(state: &mut DocState) -> &mut PageDocSession {
        state.workspace.page_mut(HOME_PAGE_ID).unwrap()
    }

    fn add(page: &mut PageDocSession, id: &str, spec: BlockSpec) {
        page.add_block(id, spec, Some("n"), None, 3).unwrap();
    }

    fn paragraph(text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        }
    }

    fn table(rows: &[[&str; 2]]) -> BlockSpec {
        BlockSpec::Table {
            rows: rows
                .iter()
                .map(|r| r.iter().map(|c| c.to_string()).collect())
                .collect(),
        }
    }

    #[test]
    fn imported_table_appends_past_physical_logical_and_cell_only_axis_ids() {
        for nested in [false, true] {
            for row in [true, false] {
                for source in ["descriptor", "logical", "cell", "descriptor-and-cell"] {
                    let (prefix, group, field, other, other_field) = if row {
                        ("row", "rows", "rowId", "columns", "columnId")
                    } else {
                        ("col", "columns", "columnId", "rows", "rowId")
                    };
                    let taken = format!("{prefix}-native-5e-1");
                    let physical = if source.starts_with("descriptor") {
                        &taken
                    } else {
                        "imported"
                    };
                    let logical = if source == "logical" { &taken } else { "alias" };
                    let cell_axis = if source.ends_with("cell") {
                        taken.as_str()
                    } else {
                        logical
                    };
                    let (rid, cid) = if row {
                        (cell_axis, "other")
                    } else {
                        ("other", cell_axis)
                    };
                    let cell = format!("{rid}:{cid}");
                    let val = |s: &str| SessionValue::Any(Any::String(s.to_owned()));
                    let session = open_page(800, PlaygroundOptions::default(), |state| {
                        let props = if nested {
                            let entry = |key: &str, field: &str, id: &str| {
                                SessionValue::Map(vec![(
                                    key.into(),
                                    SessionValue::Map(vec![
                                        (field.into(), val(id)),
                                        ("order".into(), val("a0")),
                                    ]),
                                )])
                            };
                            vec![
                                (format!("prop:{group}"), entry(physical, field, logical)),
                                (
                                    format!("prop:{other}"),
                                    entry("other", other_field, "other"),
                                ),
                                (
                                    "prop:cells".into(),
                                    SessionValue::Map(vec![(
                                        cell.clone(),
                                        SessionValue::Map(vec![("text".into(), val("kept"))]),
                                    )]),
                                ),
                            ]
                        } else {
                            vec![
                                (format!("prop:{group}.{physical}.{field}"), val(logical)),
                                (format!("prop:{group}.{physical}.order"), val("a0")),
                                (format!("prop:{other}.other.order"), val("a0")),
                                (format!("prop:{other}.other.{other_field}"), val("other")),
                                (format!("prop:cells.{cell}.text"), val("kept")),
                            ]
                        };
                        home(state)
                            .add_raw_block("t", "affine:table", 1, props, Some("n"), None, 3)
                            .unwrap();
                    });
                    session.view(|v, _| {
                        let fresh = v.fresh_table_axis_id("t", prefix);
                        assert_eq!(
                            fresh,
                            format!("{prefix}-native-5e-2"),
                            "{source}, nested={nested}"
                        );
                        let page = v.page_mut().unwrap();
                        let append = |page: &mut PageDocSession, id: String| {
                            let ids = [id];
                            if row {
                                page.append_table_rows_and_columns("t", &ids, &[], 4)
                            } else {
                                page.append_table_rows_and_columns("t", &[], &ids, 4)
                            }
                        };
                        assert!(append(page, taken.clone()).is_err());
                        assert!(append(page, fresh.clone()).unwrap().is_some());
                        let table = page.read_table_block("t").unwrap().unwrap();
                        assert_eq!(
                            table.cells[&(rid.to_owned(), cid.to_owned())].text.plain,
                            "kept"
                        );
                        if row {
                            assert!(table.rows.iter().any(|r| r.row_id == *logical));
                            assert!(table.rows.iter().any(|r| r.row_id == fresh));
                        } else {
                            assert!(table.columns.iter().any(|c| c.column_id == *logical));
                            assert!(table.columns.iter().any(|c| c.column_id == fresh));
                        }
                    });
                }
            }
        }
    }

    /// The single inline mark `name` of a paragraph's text.
    fn inline_mark(node: &BlockNode, name: &str) -> Option<Any> {
        let BlockContent::Paragraph { text, .. } = &node.content else {
            return None;
        };
        text.delta.iter().find_map(|op| match op {
            TextDeltaOp::Insert {
                format: Some(f), ..
            } => f.get(name).cloned(),
            _ => None,
        })
    }

    fn object_field(value: &Any, key: &str) -> Option<Any> {
        match value {
            Any::Object(map) => map.get(key).cloned(),
            _ => None,
        }
    }

    #[test]
    fn code_menu_copies_fenced_markdown_and_the_encoded_block_link() {
        let session = open_page(800, Default::default(), |state| {
            add(
                home(state),
                "code&example",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: "// ```".into(),
                    caption: String::new(),
                },
            );
        });
        for (action, expected) in [
            ("copy_markdown", "````rust\n// ```\n````".to_owned()),
            (
                "copy_block_link",
                "https://app.affine.pro/workspace/embed-views-tables/doc%3Ahome?blockIds=code%26example".to_owned(),
            ),
        ] {
            session.overlay(OverlayEvent::ToggleCodeMoreMenu("code&example".into()));
            session.click(
                &session.settle(),
                &format!("overlay.code_more_menu.{action}"),
            );
            assert_eq!(
                session
                    .app
                    .update(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
                Some(expected)
            );
            assert!(
                !session
                    .settle()
                    .elements
                    .contains_key("overlay.code_more_menu")
            );
        }
    }

    fn scroll_toolbar_to_end(session: &Session, id: &str) -> ui::FrameSnapshot {
        let frame = session.settle();
        let bar = element(&frame, id).bounds;
        session
            .headless
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position: ui::point(
                    ui::px(bar.x + bar.width * 0.4),
                    ui::px(bar.y + bar.height * 0.5),
                ),
                delta: ui::ScrollDelta::Pixels(ui::point(ui::px(-400.0), ui::px(0.0))),
                modifiers: Default::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        session.settle()
    }

    #[test]
    fn embed_more_stays_visible_in_narrow_windows_and_docks_on_touch() {
        use crate::FormFactor;
        for width in [360, 390] {
            for form_factor in [FormFactor::Desktop, FormFactor::Phone] {
                let session = open_at(
                    width,
                    800,
                    PlaygroundOptions {
                        form_factor,
                        ..Default::default()
                    },
                    |state| {
                        add(
                            home(state),
                            "linked",
                            BlockSpec::EmbedLinkedDoc {
                                page_id: "a-long-document-title".into(),
                                style: "horizontal".into(),
                                caption: String::new(),
                            },
                        );
                    },
                );
                session.overlay(OverlayEvent::SelectBlock("linked".into()));
                let frame = session.settle();
                let more = element(&frame, "overlay.embed_toolbar.more").bounds;
                assert!(more.x >= 8.0 && more.x + more.width <= width as f32 - 8.0);
                if form_factor == FormFactor::Phone {
                    assert!(
                        more.width >= 44.0 && more.height >= 44.0 && more.y > 700.0,
                        "{more:?}"
                    );
                    assert!(!frame.elements.contains_key("overlay.keyboard_toolbar"));
                }
                let frame = scroll_toolbar_to_end(&session, "overlay.embed_toolbar");
                let caption = element(&frame, "overlay.embed_toolbar.caption").bounds;
                assert!(
                    caption.x >= 8.0 && caption.x + caption.width <= more.x,
                    "{caption:?} {more:?}"
                );
                assert_eq!(element(&frame, "overlay.embed_toolbar.more").bounds, more);
                session.click(&frame, "overlay.embed_toolbar.more");
                assert!(
                    session
                        .settle()
                        .elements
                        .contains_key("overlay.embed_toolbar.more_menu")
                );
            }
        }
    }

    #[test]
    fn desktop_submenus_align_with_their_buttons_in_both_directions() {
        let session = open_page(800, Default::default(), |state| {
            let page = home(state);
            add(page, "p", paragraph("Selected text"));
            add(
                page,
                "bm",
                BlockSpec::Bookmark {
                    url: "https://example.com/".into(),
                    title: None,
                    description: None,
                },
            );
            add(
                page,
                "embed",
                BlockSpec::EmbedLinkedDoc {
                    page_id: "doc".into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
            );
            add(
                page,
                "callout",
                BlockSpec::Callout {
                    icon: "💡".into(),
                    background_color: None,
                },
            );
        });
        for direction in [ui::Direction::Ltr, ui::Direction::Rtl] {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |_, window, cx| {
                        window.set_root_layout_direction(direction);
                        cx.notify();
                    })
                    .unwrap()
            });
            for (block, toolbar, trigger, submenu) in [
                ("p", "format_toolbar", "turn_into", "turn_into_menu"),
                ("p", "format_toolbar", "align", "align_menu"),
                ("bm", "bookmark_toolbar", "card", "view_menu"),
                ("bm", "bookmark_toolbar", "style", "style_menu"),
                ("embed", "embed_toolbar", "view", "view_menu"),
                ("embed", "embed_toolbar", "style", "style_menu"),
                ("callout", "callout_toolbar", "color", "color_menu"),
            ] {
                if block == "p" {
                    session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
                        block_id: block.into(),
                        start_utf16: 0,
                        end_utf16: 5,
                    })));
                } else {
                    session.overlay(OverlayEvent::SelectBlock(block.into()));
                }
                let button_id = format!("overlay.{toolbar}.{trigger}");
                let frame = session.settle();
                let button = element(&frame, &button_id).bounds;
                session.click(&frame, &button_id);
                let frame = session.settle();
                let menu = element(&frame, &format!("overlay.{toolbar}.{submenu}")).bounds;
                let start = if direction.is_rtl() {
                    button.x + button.width - menu.width
                } else {
                    button.x
                };
                assert!(
                    (menu.x - start.clamp(8.0, 1280.0 - menu.width - 8.0)).abs() <= 1.0,
                    "{direction:?} {trigger} {button:?} {menu:?}"
                );
                session.headless.simulate_click(ui::point(
                    ui::px(button.x + button.width / 2.0),
                    ui::px(button.y + button.height / 2.0),
                ));
                session.platform.run_until_parked();
            }
        }
    }

    #[test]
    fn callout_icon_picker_hides_an_open_text_selection_toolbar() {
        let session = open_page(800, Default::default(), |state| {
            let page = home(state);
            add(page, "p", paragraph("Selected text"));
            add(
                page,
                "callout",
                BlockSpec::Callout {
                    icon: "💡".into(),
                    background_color: None,
                },
            );
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: "p".into(),
            start_utf16: 0,
            end_utf16: 5,
        })));
        assert!(
            session
                .settle()
                .elements
                .contains_key("overlay.format_toolbar")
        );
        session.overlay(OverlayEvent::CalloutAction {
            block_id: "callout".into(),
            action: crate::overlays::CalloutAction::ToggleIconPicker,
        });
        let frame = session.settle();
        assert!(frame.elements.contains_key("overlay.callout_icon_picker"));
        assert!(!frame.elements.contains_key("overlay.format_toolbar"));
    }

    #[test]
    fn attachment_name_and_download_use_the_selected_file() {
        use ui::EntityInputHandler;
        let session = open_page(800, Default::default(), |state| {
            state
                .blobs
                .insert("content".into(), std::sync::Arc::new(b"sample".to_vec()));
            add(
                home(state),
                "file",
                BlockSpec::Attachment {
                    name: "original.txt".into(),
                    size: 6,
                    mime_type: "text/plain".into(),
                    source_id: "content".into(),
                    embed: false,
                    caption: String::new(),
                },
            );
            add(
                home(state),
                "missing",
                BlockSpec::Attachment {
                    name: "missing.txt".into(),
                    size: 7,
                    mime_type: "text/plain".into(),
                    source_id: "absent".into(),
                    embed: false,
                    caption: String::new(),
                },
            );
        });
        session.overlay(OverlayEvent::SelectBlock("file".into()));
        let frame = session.settle();
        assert!(
            !frame
                .elements
                .contains_key("overlay.attachment_toolbar.download")
        );
        session.click(&frame, "overlay.attachment_toolbar.rename");
        session.settle();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(Some(0..12), "notes.txt", w, cx);
                })
                .unwrap()
        });
        session.key("enter");
        let sink: Rc<RefCell<Vec<DownloadedBlob>>> = Rc::default();
        let received = sink.clone();
        session.view(|v, cx| {
            v.set_on_blob_download(Some(Box::new(move |blob, _, _| {
                received.borrow_mut().push(blob);
                ui::Task::ready(true)
            })));
            cx.notify();
        });
        assert!(
            matches!(session.node("file").unwrap().content, BlockContent::Attachment {name, ..} if name == "notes.txt")
        );
        session.overlay(OverlayEvent::SelectBlock("missing".into()));
        let missing = session.settle();
        assert!(
            missing
                .elements
                .contains_key("overlay.attachment_toolbar.rename")
        );
        assert!(
            !missing
                .elements
                .contains_key("overlay.attachment_toolbar.download")
        );
        session.overlay(OverlayEvent::SelectBlock("file".into()));
        session.click(&session.settle(), "overlay.attachment_toolbar.download");
        let files = sink.borrow();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].filename, "notes.txt");
        assert_eq!(files[0].bytes, b"sample");
    }

    #[test]
    fn table_more_commits_preedit_and_edits_the_focused_axis() {
        use ui::EntityInputHandler;
        for (column, width) in [(false, 360), (true, 210)] {
            let session = open_at(
                width,
                800,
                PlaygroundOptions {
                    form_factor: crate::FormFactor::Phone,
                    ..Default::default()
                },
                |state| {
                    add(home(state), "t", table(&[["a", "b"], ["c", "d"]]));
                },
            );
            let before = table_data(&session);
            let row = before.rows[0].row_id.clone();
            let col = before.columns[0].column_id.clone();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.focus_table_cell("t".into(), row.clone(), col.clone(), None, w, cx);
                        v.replace_and_mark_text_in_range(None, "編", None, w, cx);
                    })
                    .unwrap()
            });
            let frame = scroll_toolbar_to_end(&session, "overlay.table_toolbar");
            let more = element(&frame, "overlay.table_toolbar.more").bounds;
            assert!(more.x >= 0.0 && more.x + more.width <= width as f32);
            session.click(&frame, "overlay.table_toolbar.more");
            let frame = session.settle();
            assert!(
                table_data(&session).cells[&(row, col)]
                    .text
                    .plain
                    .contains('編')
            );
            if column {
                session.click(&frame, "overlay.table_toolbar.column");
            }
            session.click(
                &session.settle(),
                "overlay.table_toolbar.axis_menu.insert_after",
            );
            let result = table_data(&session);
            assert_eq!(
                (result.rows.len(), result.columns.len()),
                if column { (2, 3) } else { (3, 2) }
            );
        }
    }

    #[test]
    fn table_cell_axis_menu_owns_touch_pan_and_release_in_page_and_edgeless() {
        use std::time::Duration;
        use ui::{PlatformInput, TouchEvent, TouchId, TouchPhase, point, px};

        const PANEL: &str = "overlay.table_toolbar.axis_menu.viewport";
        const DELETE: &str = "overlay.table_toolbar.axis_menu.delete";
        const MORE: &str = "overlay.table_toolbar.more";
        const ROW: &str = "overlay.table_toolbar.row";
        const COLUMN: &str = "overlay.table_toolbar.column";

        use crate::PlaygroundMode::{Edgeless, Page};
        use crate::overlays::TableAxisMenu;
        let mut exit_failures = Vec::new();
        let mut switch_failures = Vec::new();
        for (width, mode, column, exit_button, scroll_menu) in [
            (360, Page, false, DELETE, true),
            (360, Page, true, DELETE, true),
            (360, Edgeless, false, DELETE, true),
            (360, Edgeless, true, DELETE, true),
            (360, Page, false, MORE, true),
            (360, Edgeless, true, MORE, true),
            (360, Page, true, ROW, false),
            (360, Page, true, ROW, true),
            (360, Edgeless, true, ROW, true),
            (768, Page, false, COLUMN, false),
            (768, Edgeless, false, COLUMN, true),
        ] {
            let session = open_at(
                width,
                640,
                PlaygroundOptions {
                    form_factor: FormFactor::Phone,
                    mode,
                    ..Default::default()
                },
                |state| {
                    let page = home(state);
                    add(page, "t", table(&[["A1", "B1"], ["A2", "B2"]]));
                    for i in 0..24 {
                        add(
                            page,
                            &format!("line-{i}"),
                            paragraph(&format!("Document line {i}")),
                        );
                    }
                },
            );
            let data = table_data(&session);
            let finger = |id, phase, x, y| {
                session.platform.advance_clock(Duration::from_millis(16));
                session
                    .headless
                    .dispatch_input(PlatformInput::Touch(TouchEvent {
                        id: TouchId(id),
                        phase,
                        position: point(px(x), px(y)),
                        predicted_position: None,
                        force: None,
                        timestamp_ms: None,
                    }));
                session.frame()
            };
            let tap = |id, bounds: ui::SnapshotRect| {
                let (x, y) = (
                    bounds.x + bounds.width * 0.5,
                    bounds.y + bounds.height * 0.5,
                );
                finger(id, TouchPhase::Started, x, y);
                finger(id, TouchPhase::Ended, x, y)
            };
            let surface = || {
                session.view(|v, _| {
                    let camera = v.edgeless_camera();
                    (v.scroll_y, camera.pan_x, camera.pan_y)
                })
            };
            let id = 100;
            if mode == Edgeless {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |v, w, cx| {
                            v.set_edgeless_camera(8.0, 8.0, 0.5, cx);
                            assert!(v.edgeless_begin_inline_edit("n", w, cx));
                        })
                        .unwrap();
                });
                session.settle();
            }
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.focus_table_cell(
                            "t".into(),
                            data.rows[1].row_id.clone(),
                            data.columns[0].column_id.clone(),
                            None,
                            w,
                            cx,
                        );
                        v.set_host_ime_bottom(360.0);
                        cx.notify();
                    })
                    .unwrap();
            });
            let frame = session.settle();
            assert!(
                frame.elements.contains_key(MORE),
                "missing table toolbar in {mode:?}, column={column}"
            );
            tap(id, element(&frame, MORE).bounds);
            if column {
                let frame = session.settle();
                tap(id + 1, element(&frame, COLUMN).bounds);
            }
            let frame = session.settle();
            let axis_and_offset = || {
                session.view(|v, _| {
                    (
                        v.table_cell.as_ref().and_then(|cell| cell.axis_menu),
                        v.overlays.table_axis_scroll.get(),
                    )
                })
            };
            let initial_axis = if column {
                TableAxisMenu::Column
            } else {
                TableAxisMenu::Row
            };
            assert_eq!(axis_and_offset(), (Some(initial_axis), 0.0));
            let target_axis = match exit_button {
                ROW => Some(TableAxisMenu::Row),
                COLUMN => Some(TableAxisMenu::Column),
                _ => None,
            };
            let mut check_switch = |frame: &ui::FrameSnapshot, target| {
                session.platform.advance_clock(Duration::from_millis(400));
                tap(id + 10, element(frame, exit_button).bounds);
                let opened = session.settle().elements.contains_key(PANEL);
                let (axis, offset) = axis_and_offset();
                if !opened || axis != Some(target) || offset != 0.0 {
                    switch_failures.push((width, mode, scroll_menu, target, axis, offset));
                }
            };
            if !scroll_menu {
                check_switch(&frame, target_axis.unwrap());
                continue;
            }
            let panel = element(&frame, PANEL).bounds;
            let start = surface();
            let x = panel.x + panel.width * 0.5;
            let middle = panel.y + panel.height * 0.5;
            let outside = panel.x - 24.0;

            finger(id + 2, TouchPhase::Started, x, panel.bottom() - 18.0);
            finger(id + 2, TouchPhase::Moved, x, middle);
            assert!(session.view(|v, _| v.overlays.table_axis_scroll.get()) > 0.0);
            finger(id + 2, TouchPhase::Moved, outside, 12.0);
            finger(id + 2, TouchPhase::Ended, outside, 12.0);
            let bottom_frame = session.settle();
            assert_eq!(surface(), start, "{mode:?}, column={column}");
            let delete_bottom = element(&bottom_frame, DELETE).bounds.bottom();
            assert!(delete_bottom <= panel.bottom(), "Delete is clipped");
            if let Some(target) = target_axis {
                check_switch(&bottom_frame, target);
                continue;
            }

            finger(id + 3, TouchPhase::Started, x, middle);
            finger(id + 3, TouchPhase::Moved, x, panel.bottom() - 10.0);
            finger(id + 3, TouchPhase::Moved, x, panel.bottom() + 36.0);
            finger(id + 3, TouchPhase::Ended, x, panel.bottom() + 36.0);
            session.settle();
            assert_eq!(surface(), start, "{mode:?}, column={column}");
            assert_eq!(session.view(|v, _| v.overlays.table_axis_scroll.get()), 0.0);

            finger(id + 4, TouchPhase::Started, x, panel.bottom() - 18.0);
            finger(id + 4, TouchPhase::Moved, x, middle);
            finger(id + 4, TouchPhase::Moved, outside, 12.0);
            finger(id + 4, TouchPhase::Ended, outside, 12.0);
            let frame = session.settle();
            let before = table_data(&session);
            tap(id + 5, element(&frame, exit_button).bounds);
            let frame = session.settle();
            let after = table_data(&session);
            assert_eq!(
                before.rows.len() - after.rows.len(),
                usize::from(exit_button == DELETE && !column)
            );
            assert_eq!(
                before.columns.len() - after.columns.len(),
                usize::from(exit_button == DELETE && column)
            );
            let before = surface();
            finger(id + 6, TouchPhase::Started, 96.0, 235.0);
            finger(id + 6, TouchPhase::Moved, 96.0, 191.0);
            finger(id + 6, TouchPhase::Moved, 96.0, 155.0);
            finger(id + 6, TouchPhase::Ended, 96.0, 155.0);
            let closed = !frame.elements.contains_key(PANEL);
            let moved = surface() != before;
            // The stroke starts on the toolbar, which lets the page scroll and holds the canvas.
            if !closed || moved != (mode == Page) {
                exit_failures.push((mode, column, exit_button, closed, moved));
            }
        }
        assert!(
            exit_failures.is_empty(),
            "menu did not close or release the next gesture (mode, column, exit button, closed, moved): {exit_failures:?}"
        );
        assert!(
            switch_failures.is_empty(),
            "axis switch failed (width, mode, scrolled, target, actual, offset): {switch_failures:?}"
        );
    }

    #[test]
    fn a_press_on_the_content_while_the_docked_axis_menu_still_glides_does_not_panic() {
        use crate::PlaygroundMode::{Edgeless, Page};
        use std::time::Duration;
        use ui::{PlatformInput, TouchEvent, TouchId, TouchPhase, point, px};

        const PANEL: &str = "overlay.table_toolbar.axis_menu.viewport";
        const MORE: &str = "overlay.table_toolbar.more";
        for mode in [Page, Edgeless] {
            let session = open_at(
                360,
                640,
                PlaygroundOptions {
                    form_factor: FormFactor::Phone,
                    mode,
                    ..Default::default()
                },
                |state| {
                    let page = home(state);
                    add(page, "t", table(&[["A1", "B1"], ["A2", "B2"]]));
                    for i in 0..24 {
                        add(page, &format!("line-{i}"), paragraph("Document line"));
                    }
                },
            );
            let data = table_data(&session);
            let finger = |id, phase, x, y| {
                session.platform.advance_clock(Duration::from_millis(16));
                session
                    .headless
                    .dispatch_input(PlatformInput::Touch(TouchEvent {
                        id: TouchId(id),
                        phase,
                        position: point(px(x), px(y)),
                        predicted_position: None,
                        force: None,
                        timestamp_ms: None,
                    }));
            };
            if mode == Edgeless {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |v, w, cx| {
                            v.set_edgeless_camera(8.0, 8.0, 0.5, cx);
                            assert!(v.edgeless_begin_inline_edit("n", w, cx));
                        })
                        .unwrap();
                });
                session.settle();
            }
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.focus_table_cell(
                            "t".into(),
                            data.rows[1].row_id.clone(),
                            data.columns[0].column_id.clone(),
                            None,
                            w,
                            cx,
                        );
                        v.set_host_ime_bottom(360.0);
                        cx.notify();
                    })
                    .unwrap();
            });
            // 1. Tap More to open the row menu above the keyboard.
            let more = element(&session.settle(), MORE).bounds;
            let (x, y) = (more.x + more.width * 0.5, more.y + more.height * 0.5);
            finger(100, TouchPhase::Started, x, y);
            finger(100, TouchPhase::Ended, x, y);
            let frame = session.settle();
            let panel = element(&frame, PANEL).bounds;
            let toolbar = element(&frame, "overlay.table_toolbar").bounds;

            // 2. Flick the menu. Each input gets its frame.
            let x = panel.x + panel.width * 0.5;
            let from = panel.bottom() - 18.0;
            finger(101, TouchPhase::Started, x, from);
            session.frame();
            for i in 1..=4 {
                finger(101, TouchPhase::Moved, x, from - 10.0 * i as f32);
                session.frame();
            }
            finger(101, TouchPhase::Ended, x, from - 40.0);
            session.frame();
            let offset = || session.view(|v, _| v.overlays.table_axis_scroll.get());
            let released = offset();
            session.platform.advance_clock(Duration::from_millis(16));
            session.frame();
            assert!(offset() > released, "{mode:?}: the menu does not glide");

            // 3. Press the content next to the menu while the menu glides.
            finger(102, TouchPhase::Started, 96.0, toolbar.y - 40.0);
            session.frame();
            finger(102, TouchPhase::Ended, 96.0, toolbar.y - 40.0);
            session.settle();
        }
    }

    #[test]
    fn table_cell_docked_menu_routes_dismissal_and_next_touch() {
        use std::time::Duration;
        use ui::{PlatformInput, TouchEvent, TouchId, TouchPhase, point, px};

        const PANEL: &str = "overlay.table_toolbar.axis_menu.viewport";
        const MORE: &str = "overlay.table_toolbar.more";
        const MENU_ITEM: &str = "overlay.table_toolbar.axis_menu.move_earlier";
        const LINK_POPUP: &str = "overlay.link_popup";

        use crate::PlaygroundMode::{Edgeless, Page};
        let mut leaks = Vec::new();
        for (mode, case) in [
            (Page, "menu item"),
            (Page, "outside link"),
            (Page, "toolbar blank"),
            (Page, "offscreen"),
            (Page, "remote deletion"),
            (Page, "outside pan"),
            (Page, "outside hold"),
            (Page, "toolbar pan"),
            (Edgeless, "outside pan"),
            (Edgeless, "outside hold"),
        ] {
            let session = open_at(
                360,
                640,
                PlaygroundOptions {
                    form_factor: FormFactor::Phone,
                    mode,
                    ..Default::default()
                },
                |state| {
                    let page = home(state);
                    add(page, "t", table(&[["A1", "B1"], ["A2", "B2"]]));
                    let text = "Linked text ".repeat(7);
                    add(page, "behind-menu", paragraph(&text));
                    page.format_text(
                        "behind-menu",
                        "prop:text",
                        0,
                        text.len() as u64,
                        y_octo::TextAttributes::from([(
                            "link".into(),
                            Any::String("https://example.com/".into()),
                        )]),
                        4,
                    )
                    .unwrap();
                    for i in 0..24 {
                        add(page, &format!("line-{i}"), paragraph("Document line"));
                    }
                },
            );
            let data = table_data(&session);
            let finger = |id, phase, x, y| {
                session.platform.advance_clock(Duration::from_millis(16));
                session
                    .headless
                    .dispatch_input(PlatformInput::Touch(TouchEvent {
                        id: TouchId(id),
                        phase,
                        position: point(px(x), px(y)),
                        predicted_position: None,
                        force: None,
                        timestamp_ms: None,
                    }));
            };
            let tap = |id, x, y| {
                finger(id, TouchPhase::Started, x, y);
                finger(id, TouchPhase::Ended, x, y);
                session.settle()
            };
            if mode == Edgeless {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |v, w, cx| {
                            v.set_edgeless_camera(8.0, 8.0, 0.5, cx);
                            assert!(v.edgeless_begin_inline_edit("n", w, cx));
                        })
                        .unwrap();
                });
                session.settle();
            }
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.focus_table_cell(
                            "t".into(),
                            data.rows[1].row_id.clone(),
                            data.columns[0].column_id.clone(),
                            None,
                            w,
                            cx,
                        );
                        v.set_host_ime_bottom(360.0);
                        cx.notify();
                    })
                    .unwrap();
            });
            let frame = session.settle();
            let more = element(&frame, MORE).bounds;
            let frame = tap(100, more.x + more.width * 0.5, more.y + more.height * 0.5);

            if matches!(case, "outside pan" | "outside hold" | "toolbar pan") {
                let camera_or_scroll = || {
                    session.view(|v, _| match mode {
                        Page => v.scroll_y,
                        Edgeless => v.edgeless_camera().pan_y,
                    })
                };
                let before = camera_or_scroll();
                let toolbar = element(&frame, "overlay.table_toolbar").bounds;
                let toolbar_pan = case == "toolbar pan";
                let start_y = if toolbar_pan {
                    toolbar.y + toolbar.height * 0.5
                } else {
                    toolbar.y - 40.0
                };
                finger(101, TouchPhase::Started, 96.0, start_y);
                let end_y = if case == "outside hold" {
                    session.platform.advance_clock(Duration::from_millis(600));
                    session.platform.run_until_parked();
                    start_y
                } else {
                    finger(101, TouchPhase::Moved, 96.0, start_y - 60.0);
                    start_y - 60.0
                };
                session.frame();
                finger(101, TouchPhase::Ended, 96.0, end_y);
                let frame = session.settle();
                assert_eq!(
                    frame.elements.contains_key(PANEL),
                    toolbar_pan,
                    "{mode:?} {case}"
                );
                assert_eq!(camera_or_scroll(), before, "{mode:?} {case}");
                if !toolbar_pan {
                    finger(102, TouchPhase::Started, 96.0, start_y);
                    finger(102, TouchPhase::Moved, 96.0, start_y - 60.0);
                    finger(102, TouchPhase::Ended, 96.0, start_y - 60.0);
                    session.settle();
                    assert!(camera_or_scroll() > before, "{mode:?} {case}");
                }
                continue;
            }

            if matches!(case, "offscreen" | "remote deletion") {
                session.view(|v, cx| {
                    if case == "remote deletion" {
                        v.edit_document(cx, |doc| {
                            home(doc).delete_block_subtree("n", "t", 10).unwrap();
                        });
                    } else {
                        v.scroll_y = v.max_scroll * 0.5;
                        v.editor.reveal = false;
                        cx.notify();
                    }
                });
                assert!(!session.settle().elements.contains_key(PANEL), "{case}");
                let before = session.view(|v, _| v.scroll_y);
                finger(101, TouchPhase::Started, 96.0, 228.0);
                finger(101, TouchPhase::Moved, 96.0, 170.0);
                finger(101, TouchPhase::Ended, 96.0, 170.0);
                session.settle();
                if session.view(|v, _| v.scroll_y) <= before {
                    leaks.push(case);
                }
                continue;
            }

            let item_bounds = element(&frame, MENU_ITEM).bounds;
            let bar = element(&frame, "overlay.table_toolbar").bounds;
            let blank = case == "toolbar blank";
            let (x, y) = (
                if blank {
                    bar.x + 55.0
                } else if case == "menu item" {
                    item_bounds.x + item_bounds.width * 0.5
                } else {
                    96.0
                },
                if blank {
                    bar.y + bar.height * 0.5
                } else {
                    item_bounds.y + item_bounds.height * 0.5
                },
            );
            session.view(|v, cx| {
                let layout = v.flow_layout().unwrap();
                let block = layout.block("behind-menu").unwrap();
                let caret = block
                    .caret_rect(crate::editor_session::DocPoint::new("behind-menu", 6).caret)
                    .unwrap();
                v.scroll_y = (v.topbar_height() + caret.y + caret.h * 0.5 - y).round();
                v.editor.reveal = false;
                cx.notify();
            });
            assert!(session.settle().elements.contains_key(PANEL), "{case}");
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, _| {
                        assert!(v.hit_link_popup_target_at(x, y, w).is_some(), "{case}");
                    })
                    .unwrap();
            });
            session.platform.advance_clock(Duration::from_millis(400));
            let frame = tap(101, x, y);
            if blank {
                if !frame.elements.contains_key(PANEL) || frame.elements.contains_key(LINK_POPUP) {
                    leaks.push(case);
                    continue;
                }
                let more = element(&frame, MORE).bounds;
                session.platform.advance_clock(Duration::from_millis(400));
                let frame = tap(102, more.x + more.width * 0.5, more.y + more.height * 0.5);
                assert!(!frame.elements.contains_key(PANEL), "{case}");
                assert!(!frame.elements.contains_key(LINK_POPUP), "{case}");
                let before = session.view(|v, _| v.scroll_y);
                finger(103, TouchPhase::Started, 96.0, bar.y - 16.0);
                finger(103, TouchPhase::Moved, 96.0, bar.y - 76.0);
                finger(103, TouchPhase::Ended, 96.0, bar.y - 76.0);
                session.settle();
                assert!(session.view(|v, _| v.scroll_y) > before, "{case}");
                continue;
            }
            assert!(!frame.elements.contains_key(PANEL), "{case}");
            if frame.elements.contains_key(LINK_POPUP) {
                leaks.push(case);
            } else {
                session.platform.advance_clock(Duration::from_millis(400));
                assert!(tap(102, x, y).elements.contains_key(LINK_POPUP), "{case}");
            }
        }
        assert!(leaks.is_empty(), "docked menu ownership leaked: {leaks:?}");
    }

    #[test]
    fn landscape_keyboard_leaves_table_axis_actions_scrollable_above_the_bar() {
        for (column, inset) in [(false, 150.0), (true, 150.0), (false, 19.0)] {
            let session = open_at(
                568,
                320,
                PlaygroundOptions {
                    form_factor: crate::FormFactor::Phone,
                    ..Default::default()
                },
                |state| add(home(state), "t", table(&[["a", "b"], ["c", "d"]])),
            );
            let before = table_data(&session);
            let row = before.rows[0].row_id.clone();
            let col = before.columns[0].column_id.clone();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.focus_table_cell("t".into(), row.clone(), col.clone(), None, w, cx);
                        ui::EntityInputHandler::replace_and_mark_text_in_range(
                            v, None, "編", None, w, cx,
                        );
                        v.set_host_ime_bottom(inset);
                        cx.notify();
                    })
                    .unwrap()
            });
            session.click(&session.settle(), "overlay.table_toolbar.more");
            if column {
                session.click(&session.settle(), "overlay.table_toolbar.column");
            }
            let frame = session.settle();
            let bar = element(&frame, "overlay.table_toolbar").bounds;
            let panel = element(&frame, "overlay.table_toolbar.axis_menu.viewport").bounds;
            assert!(bar.y + bar.height <= 320.0 - inset, "{bar:?}");
            assert!(
                panel.height > 0.0 && panel.y + panel.height <= bar.y - 8.0,
                "{panel:?} {bar:?}"
            );
            let delete = "overlay.table_toolbar.axis_menu.delete";
            assert!(
                frame
                    .elements
                    .get(delete)
                    .is_none_or(|row| row.bounds.y >= panel.y + panel.height)
            );
            let x = panel.x + panel.width * 0.5;
            if column {
                for id in 1..=16 {
                    for (phase, y) in [
                        (ui::TouchPhase::Started, panel.y + panel.height - 10.0),
                        (ui::TouchPhase::Moved, panel.y + panel.height * 0.6),
                        (ui::TouchPhase::Moved, panel.y + 10.0),
                        (ui::TouchPhase::Ended, panel.y + 10.0),
                    ] {
                        session
                            .headless
                            .dispatch_input(ui::PlatformInput::Touch(ui::TouchEvent {
                                id: ui::TouchId(id),
                                phase,
                                position: ui::point(ui::px(x), ui::px(y)),
                                predicted_position: None,
                                force: None,
                                timestamp_ms: None,
                            }));
                    }
                    session.frame();
                }
            } else {
                session
                    .headless
                    .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                        position: ui::point(ui::px(x), ui::px(panel.y + panel.height * 0.5)),
                        delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(-400.0))),
                        modifiers: Default::default(),
                        touch_phase: ui::TouchPhase::Moved,
                        source: ui::ScrollSource::Pointer,
                    }));
            }
            let frame = session.settle();
            let last = element(&frame, delete).bounds;
            assert!(
                last.y >= panel.y && last.y + last.height <= panel.y + panel.height,
                "{last:?} {panel:?}"
            );
            session.click(&frame, delete);
            let result = table_data(&session);
            assert_eq!(result.rows.iter().any(|r| r.row_id == row), column);
            assert_eq!(result.columns.iter().any(|c| c.column_id == col), !column);
            assert_eq!(
                (result.rows.len(), result.columns.len()),
                if column { (2, 1) } else { (1, 2) }
            );
        }
    }

    #[test]
    fn embed_view_conversions_keep_targets_and_undo_in_one_step() {
        let session = open_page(800, PlaygroundOptions::default(), |state| {
            let page = home(state);
            add(
                page,
                "e-linked",
                BlockSpec::EmbedLinkedDoc {
                    page_id: "doc-a".into(),
                    style: "horizontal".into(),
                    caption: "Linked caption".into(),
                },
            );
            page.set_block_prop(
                "e-linked",
                "prop:params",
                SessionValue::Any(Any::Object(Box::new(
                    [("mode".to_string(), Any::String("edgeless".into()))]
                        .into_iter()
                        .collect(),
                ))),
                4,
            )
            .unwrap();
            add(
                page,
                "e-synced",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "doc-b".into(),
                    caption: "Synced caption".into(),
                },
            );
            add(
                page,
                "e-ext",
                BlockSpec::ExternalEmbed {
                    kind: ExternalEmbedKind::Youtube,
                    url: "https://www.youtube.com/watch?v=abc".into(),
                    title: Some("Clip".into()),
                    description: Some("A short clip".into()),
                    html: None,
                    caption: "Embed caption".into(),
                },
            );
        });
        type Check = fn(&BlockNode);
        let cases: [(&str, EmbedToolbarAction, Check); 6] = [
            ("e-linked", EmbedToolbarAction::ConvertToEmbed, |n| {
                assert!(matches!(&n.content,
                    BlockContent::EmbedSyncedDoc { page_id, caption }
                        if page_id == "doc-a" && caption == "Linked caption"));
                assert_eq!(n.props["prop:params"]["mode"], "edgeless");
            }),
            ("e-synced", EmbedToolbarAction::ConvertToCard, |n| {
                assert!(matches!(&n.content,
                    BlockContent::EmbedLinkedDoc { page_id, caption, .. }
                        if page_id == "doc-b" && caption == "Synced caption"));
            }),
            ("e-linked", EmbedToolbarAction::ConvertToInline, |n| {
                let reference = inline_mark(n, "reference").expect("@reference chip");
                assert_eq!(
                    object_field(&reference, "type"),
                    Some(Any::String("LinkedPage".into()))
                );
                assert_eq!(
                    object_field(&reference, "pageId"),
                    Some(Any::String("doc-a".into()))
                );
                let params = object_field(&reference, "params").expect("params kept");
                assert_eq!(
                    object_field(&params, "mode"),
                    Some(Any::String("edgeless".into()))
                );
            }),
            ("e-synced", EmbedToolbarAction::ConvertToInline, |n| {
                let reference = inline_mark(n, "reference").expect("@reference chip");
                assert_eq!(
                    object_field(&reference, "pageId"),
                    Some(Any::String("doc-b".into()))
                );
            }),
            ("e-ext", EmbedToolbarAction::ConvertToCard, |n| {
                assert!(matches!(&n.content,
                    BlockContent::Bookmark { url, title, description, caption }
                        if url == "https://www.youtube.com/watch?v=abc"
                            && title.as_deref() == Some("Clip")
                            && description.as_deref() == Some("A short clip")
                            && caption == "Embed caption"));
            }),
            ("e-ext", EmbedToolbarAction::ConvertToInline, |n| {
                let BlockContent::Paragraph { text, .. } = &n.content else {
                    panic!("Inline view is a paragraph");
                };
                assert_eq!(text.plain, "Clip");
                assert_eq!(
                    inline_mark(n, "link"),
                    Some(Any::String("https://www.youtube.com/watch?v=abc".into()))
                );
            }),
        ];
        for (block, action, check) in cases {
            let original = session.node(block).expect("embed block");
            let slot = session
                .node("n")
                .unwrap()
                .children
                .iter()
                .position(|c| c.id == block)
                .unwrap();
            session.overlay(OverlayEvent::SelectBlock(block.into()));
            let _ = session.settle();
            session.overlay(OverlayEvent::EmbedToolbarAction {
                block_id: block.into(),
                action,
            });
            let _ = session.settle();
            assert!(
                session.node(block).is_none(),
                "{block} {action:?} replaces the block"
            );
            let converted = session.node("n").unwrap().children[slot].clone();
            check(&converted);
            assert_eq!(
                session.view(|v, _| v.editor.block_selection.clone()),
                vec![converted.id.clone()],
                "{block} {action:?} selects the new block"
            );

            session.undo();
            let restored = session.node("n").unwrap().children[slot].clone();
            assert_eq!(
                restored.id, block,
                "one undo restores {block} after {action:?}"
            );
            assert_eq!(restored.content, original.content);
            assert_eq!(session.node("n").unwrap().children.len(), 3);
        }
    }

    #[test]
    fn image_download_needs_bytes_and_a_host_channel_in_editable_and_readonly_pages() {
        let png = tiny_png();
        let bytes = png.clone();
        let session = open_page(800, PlaygroundOptions::default(), move |state| {
            state.blobs.insert("blob-img".into(), bytes.into());
            add(
                home(state),
                "img",
                BlockSpec::Image {
                    source_id: "blob-img".into(),
                    caption: "Chart".into(),
                    width: 240.0,
                    height: 160.0,
                    xywh: None,
                },
            );
        });
        session.overlay(OverlayEvent::SelectBlock("img".into()));
        let frame = session.settle();
        assert!(frame.elements.contains_key("overlay.image_toolbar"));
        assert!(
            !frame
                .elements
                .contains_key("overlay.image_toolbar.download"),
            "a native host without a download callback hides Download"
        );
        session.overlay(OverlayEvent::ImageToolbarAction {
            block_id: "img".into(),
            action: ImageToolbarAction::Download,
        });
        assert_eq!(
            session.view(|v, _| v.overlays().context_toast_message().map(str::to_string)),
            None,
            "no confirmation when nothing received the bytes"
        );

        let received: Rc<RefCell<Vec<DownloadedBlob>>> = Rc::default();
        let sink = received.clone();
        session.view(|v, cx| {
            v.set_on_blob_download(Some(Box::new(move |blob, _, _| {
                sink.borrow_mut().push(blob);
                ui::Task::ready(true)
            })));
            cx.notify();
        });
        let frame = session.settle();
        session.click(&frame, "overlay.image_toolbar.download");
        let got = received.borrow().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].bytes, png);
        assert_eq!(got[0].filename, "Chart.png");
        assert_eq!(got[0].mime_type, "image/png");
        assert_eq!(
            session.view(|v, _| v.overlays().context_toast_message().map(str::to_string)),
            Some("Image downloaded".to_string())
        );
        session.view(|view, cx| view.set_page_readonly(true, cx));
        session.overlay(OverlayEvent::SelectImageBlock("img".into()));
        let readonly = session.settle();
        for action in ["caption", "align_right", "delete", "duplicate"] {
            assert!(
                !readonly
                    .elements
                    .contains_key(&format!("overlay.image_toolbar.{action}"))
            );
        }
        session.click(&readonly, "overlay.image_toolbar.download");
        assert_eq!(received.borrow().len(), 2);
        session.click(&session.settle(), "overlay.image_toolbar.more");
        let menu = session.settle();
        assert!(menu.elements.contains_key("overlay.image_toolbar.copy"));
        assert!(!menu.elements.contains_key("overlay.image_toolbar.delete"));
    }

    #[test]
    fn create_table_converts_selected_blocks_in_place_and_undo_restores_the_selection() {
        use crate::editor_session::{DocPoint, DocumentSelection};

        for (theme, tag) in [
            (PlaygroundTheme::Light, "light"),
            (PlaygroundTheme::Dark, "dark"),
        ] {
            for is_text_range in [false, true] {
                let session = open_page(
                    800,
                    PlaygroundOptions {
                        theme,
                        ..Default::default()
                    },
                    |state| {
                        let page = home(state);
                        add(page, "p1", paragraph("Roadmap"));
                        add(page, "p2", paragraph("Research"));
                        add(page, "p3", paragraph("Shipping"));
                    },
                );
                if is_text_range {
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |view, window, cx| {
                                view.change_selection(
                                    DocumentSelection {
                                        anchor: DocPoint::new("p1", 3),
                                        focus: DocPoint::new("p2", 3),
                                    },
                                    window,
                                    cx,
                                );
                            })
                            .unwrap()
                    });
                } else {
                    session.overlay(OverlayEvent::SelectBlock("p1".into()));
                }
                let frame = session.settle();
                if is_text_range {
                    save_editor_interaction_evidence(&session, &format!("{tag}-table-before.png"));
                }
                session.click(&frame, "overlay.format_toolbar.create_table");
                let converted = session.settle();
                assert!(!converted.elements.contains_key("overlay.toolbar_tooltip"));
                if is_text_range {
                    save_editor_interaction_evidence(&session, &format!("{tag}-table-after.png"));
                }
                let children = session.node("n").unwrap().children;
                let BlockContent::Database(data) = &children[0].content else {
                    panic!("the database should replace the selection in place");
                };
                assert_eq!(data.views[0].mode.as_str(), "table");
                let titles: Vec<_> = data
                    .rows
                    .iter()
                    .map(|row| row.title.plain.as_str())
                    .collect();
                assert_eq!(
                    titles,
                    if is_text_range {
                        vec!["Roadmap", "Research"]
                    } else {
                        vec!["Roadmap"]
                    }
                );
                assert_eq!(children.last().unwrap().id, "p3");
                assert!(session.view(|v, _| v.editor.block_selection.is_empty()));

                session.undo();
                let restored = session.node("n").unwrap().children;
                assert_eq!(
                    restored.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
                    ["p1", "p2", "p3"]
                );
            }
        }
    }

    #[test]
    fn create_table_moves_whole_block_subtree_as_rows_and_undo_restores_nesting() {
        for (theme, tag) in [
            (PlaygroundTheme::Light, "light"),
            (PlaygroundTheme::Dark, "dark"),
        ] {
            let session = open_page(
                800,
                PlaygroundOptions {
                    theme,
                    ..Default::default()
                },
                |state| {
                    let page = home(state);
                    add(page, "parent", paragraph("Roadmap"));
                    page.add_block("child", paragraph("Research"), Some("parent"), None, 1)
                        .unwrap();
                    page.add_block("grandchild", paragraph("Shipping"), Some("child"), None, 1)
                        .unwrap();
                    add(page, "sibling", paragraph("Outside selection"));
                },
            );
            session.overlay(OverlayEvent::SelectBlock("parent".into()));
            let frame = session.settle();
            save_editor_interaction_evidence(&session, &format!("{tag}-nested-table-before.png"));
            session.click(&frame, "overlay.format_toolbar.create_table");
            let _ = session.settle();
            save_editor_interaction_evidence(&session, &format!("{tag}-nested-table-after.png"));

            let note = session.node("n").unwrap();
            let [database, sibling] = &note.children[..] else {
                panic!("expected the database and the unselected sibling");
            };
            let BlockContent::Database(data) = &database.content else {
                panic!("expected a database");
            };
            let titles: Vec<_> = data
                .rows
                .iter()
                .map(|row| row.title.plain.as_str())
                .collect();
            assert_eq!(titles, ["Roadmap", "Research", "Shipping"]);
            let row_ids: Vec<_> = database
                .children
                .iter()
                .map(|row| row.id.as_str())
                .collect();
            assert_eq!(row_ids, ["parent", "child", "grandchild"]);
            assert_eq!(sibling.id, "sibling");

            session.undo();
            let restored = session.node("n").unwrap();
            assert_eq!(restored.children.len(), 2);
            assert_eq!(restored.children[0].id, "parent");
            assert_eq!(restored.children[0].children[0].id, "child");
            assert_eq!(
                restored.children[0].children[0].children[0].id,
                "grandchild"
            );
            assert_eq!(restored.children[1].id, "sibling");
        }
    }

    #[test]
    fn create_table_rejects_dividers_in_block_subtrees_and_text_ranges() {
        use crate::editor_session::{DocPoint, DocumentSelection};

        let session = open_page(800, PlaygroundOptions::default(), |state| {
            let page = home(state);
            add(page, "parent", paragraph("Roadmap"));
            page.add_block("divider", BlockSpec::Divider, Some("parent"), None, 1)
                .unwrap();
            add(page, "sibling", paragraph("Shipping"));
        });
        let original = session.node("n").unwrap();
        for text_range in [false, true] {
            if text_range {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |view, window, cx| {
                            view.change_selection(
                                DocumentSelection {
                                    anchor: DocPoint::new("parent", 3),
                                    focus: DocPoint::new("sibling", 3),
                                },
                                window,
                                cx,
                            );
                        })
                        .unwrap();
                });
            } else {
                session.overlay(OverlayEvent::SelectBlock("parent".into()));
            }
            let frame = session.settle();
            assert!(frame.elements.contains_key("overlay.format_toolbar"));
            assert!(
                !frame
                    .elements
                    .contains_key("overlay.format_toolbar.create_table")
            );
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        view.run_create_table_from_selection(window, cx).unwrap();
                    })
                    .unwrap();
            });
            assert_eq!(session.node("n").unwrap(), original);
        }
    }

    #[test]
    fn create_table_rejects_blocks_with_a_database_ancestor() {
        use blocksuite_playground_doc::schema::DatabaseSpec;

        let session = open_page(800, PlaygroundOptions::default(), |state| {
            let page = home(state);
            add(
                page,
                "database",
                BlockSpec::Database(DatabaseSpec::default()),
            );
            page.add_block("row", paragraph("Roadmap"), Some("database"), None, 1)
                .unwrap();
            page.add_block("child", paragraph("Research"), Some("row"), None, 1)
                .unwrap();
        });
        let original = session.node("database").unwrap();
        for id in ["row", "child"] {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        view.editor.selection = None;
                        view.editor.block_selection = vec![id.into()];
                        view.run_create_table_from_selection(window, cx).unwrap();
                    })
                    .unwrap();
            });
            assert_eq!(session.node("database").unwrap(), original);
        }
    }

    fn save_editor_interaction_evidence(session: &Session, filename: &str) {
        let Ok(dir) = std::env::var("EDITOR_INTERACTION_EVIDENCE_DIR") else {
            return;
        };
        std::fs::create_dir_all(&dir).expect("evidence directory");
        let frame = session
            .app
            .update(|cx| {
                session
                    .window
                    .update(cx, |_, window, _| window.render_to_image())
                    .expect("window")
            })
            .expect("render evidence");
        frame
            .save(std::path::Path::new(&dir).join(filename))
            .expect("save evidence");
    }

    #[test]
    fn edgeless_more_opens_linked_and_synced_cards_with_host_modes() {
        use crate::PlaygroundMode;

        for (theme, tag, synced, width, same_doc) in [
            (PlaygroundTheme::Light, "light-linked", false, 1280, false),
            (PlaygroundTheme::Dark, "dark-linked", false, 1280, false),
            (PlaygroundTheme::Light, "light-synced", true, 1280, false),
            (PlaygroundTheme::Dark, "dark-synced", true, 1280, false),
            (PlaygroundTheme::Light, "narrow", false, 639, true),
        ] {
            let target = if same_doc { HOME_PAGE_ID } else { "doc:target" };
            let options = PlaygroundOptions {
                theme,
                mode: PlaygroundMode::Edgeless,
                ..Default::default()
            };
            let session = open_at(width, 760, options, |state| {
                if !same_doc {
                    state
                        .workspace
                        .create_page(target, "Release roadmap", 1)
                        .unwrap();
                    let linked = state.workspace.page_mut(target).unwrap();
                    linked
                        .add_block(
                            "target-root",
                            BlockSpec::Page {
                                title: "Release roadmap".into(),
                            },
                            None,
                            None,
                            1,
                        )
                        .unwrap();
                    linked
                        .add_block(
                            "target-note",
                            BlockSpec::Note { xywh: None },
                            Some("target-root"),
                            None,
                            2,
                        )
                        .unwrap();
                    linked
                        .add_block(
                            "target-body",
                            paragraph("Review the release milestones."),
                            Some("target-note"),
                            None,
                            3,
                        )
                        .unwrap();
                }
                let page = home(state);
                add(page, "plan", paragraph("Release planning"));
                page.add_block("surface", BlockSpec::Surface, Some("page-root"), None, 3)
                    .unwrap();
                let spec = if synced {
                    BlockSpec::EmbedSyncedDoc {
                        page_id: target.into(),
                        caption: String::new(),
                    }
                } else {
                    BlockSpec::EmbedLinkedDoc {
                        page_id: target.into(),
                        style: "horizontal".into(),
                        caption: String::new(),
                    }
                };
                page.add_block("card", spec, Some("surface"), None, 4)
                    .unwrap();
                page.set_block_prop(
                    "card",
                    "prop:xywh",
                    SessionValue::Any(Any::String("[960,150,300,140]".into())),
                    5,
                )
                .unwrap();
            });
            let requests = Rc::new(RefCell::new(Vec::<OpenDocRequest>::new()));
            session.view(|v, cx| {
                let received = requests.clone();
                v.set_open_doc_handler(move |request, _, _| received.borrow_mut().push(request));
                v.edgeless.authoring.selection.insert("card".into());
                cx.notify();
            });
            let toolbar = session.settle();
            session.click(&toolbar, "chrome.edgeless_element_toolbar.more");
            let frame = session.settle();
            let item = |suffix: &str| format!("chrome.edgeless_element_toolbar.more.{suffix}");
            assert_eq!(
                frame.elements.contains_key(&item("open_split_view")),
                width >= 640
            );
            if !same_doc {
                save_editor_interaction_evidence(&session, &format!("{tag}-edgeless-open.png"));
            }
            for (suffix, mode) in [
                ("open_this_doc", ReferenceOpenMode::ActiveView),
                ("open_split_view", ReferenceOpenMode::SplitView),
                ("open_new_tab", ReferenceOpenMode::NewTab),
                ("open_center_peek", ReferenceOpenMode::CenterPeek),
            ] {
                if mode == ReferenceOpenMode::SplitView && width < 640 {
                    continue;
                }
                let frame = session.settle();
                let frame = if frame.elements.contains_key(&item(suffix)) {
                    frame
                } else {
                    session.click(&frame, "chrome.edgeless_element_toolbar.more");
                    session.settle()
                };
                let before = requests.borrow().len();
                session.click(&frame, &item(suffix));
                let requests = requests.borrow();
                if same_doc && mode == ReferenceOpenMode::ActiveView {
                    assert_eq!(requests.len(), before);
                } else {
                    assert_eq!(requests.len(), before + 1);
                    assert_eq!(requests[before].doc_id, target);
                    assert_eq!(requests[before].open_mode, mode);
                }
            }
        }
    }

    #[test]
    fn bare_url_space_preserves_the_raw_link_through_markdown_copy_and_two_undos() {
        for (theme, tag, url) in [
            (
                PlaygroundTheme::Light,
                "light",
                "https://example.com/roadmap",
            ),
            (PlaygroundTheme::Dark, "dark", "https://example.com/roadmap"),
            (
                PlaygroundTheme::Light,
                "light-uppercase",
                "HTTPS://EXAMPLE.COM/Roadmap",
            ),
            (
                PlaygroundTheme::Dark,
                "dark-uppercase",
                "HTTP://EXAMPLE.ORG",
            ),
            (
                PlaygroundTheme::Light,
                "light-unicode",
                "https://example.org/東京",
            ),
            (PlaygroundTheme::Light, "light-app", "https://example.app"),
            (
                PlaygroundTheme::Light,
                "light-paired-parentheses",
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
            ),
        ] {
            let session = open_page(
                800,
                PlaygroundOptions {
                    theme,
                    ..Default::default()
                },
                |state| {
                    add(home(state), "url", paragraph(url));
                },
            );
            let url_utf16 = url.encode_utf16().count();
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
                block_id: "url".into(),
                start_utf16: url_utf16,
                end_utf16: url_utf16,
            })));
            let _ = session.settle();
            save_editor_interaction_evidence(&session, &format!("{tag}-url-before.png"));
            session.type_text(" ");
            let _ = session.settle();
            save_editor_interaction_evidence(&session, &format!("{tag}-url-after.png"));
            let text = session.text("url");
            assert_eq!(text.plain, format!("{url} "));
            assert!(matches!(&text.delta[..], [
                TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(value), format: Some(marks),
                },
                TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(space), format: None,
                },
            ] if value == url && marks.get("link") == Some(&Any::String(url.into())) && space == " "));

            session.select("url", url);
            let frame = session.settle();
            session.click(&frame, "overlay.format_toolbar.more");
            let frame = session.settle();
            session.click(&frame, "overlay.format_toolbar.more.copy_markdown");
            let markdown = session
                .view(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
                .expect("copied Markdown");
            let expected = if url.contains('(') {
                format!("[{url}](<{url}>)")
            } else {
                format!("[{url}]({url})")
            };
            assert_eq!(markdown, expected);

            session.undo();
            let text = session.text("url");
            assert_eq!(text.plain, format!("{url} "));
            assert!(
                text.delta
                    .iter()
                    .all(|op| matches!(op, TextDeltaOp::Insert { format: None, .. }))
            );
            session.undo();
            let text = session.text("url");
            assert_eq!(text.plain, url);
            assert!(matches!(
                &text.delta[..],
                [TextDeltaOp::Insert { format: None, .. }]
            ));
        }
    }

    #[test]
    fn bare_url_enter_links_before_the_split_and_undo_restores_the_paragraph() {
        for (url, filename) in [
            ("https://example.app/東京", "light-app-enter.png"),
            (
                "https://example.org/a_(b)",
                "light-paired-parentheses-enter.png",
            ),
        ] {
            let first = format!("😀 ({url}),");
            let original = format!("{first} with more text");
            let session = open_page(800, PlaygroundOptions::default(), |state| {
                add(home(state), "url", paragraph(&original));
            });
            let caret = first.encode_utf16().count();
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
                block_id: "url".into(),
                start_utf16: caret,
                end_utf16: caret,
            })));
            session.key("enter");
            let _ = session.settle();
            save_editor_interaction_evidence(&session, filename);
            let text = session.text("url");
            assert_eq!(text.plain, first);
            assert!(matches!(&text.delta[..], [
                TextDeltaOp::Insert { insert: y_octo::TextInsert::Text(prefix), format: None },
                TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(linked), format: Some(marks),
                },
                TextDeltaOp::Insert { insert: y_octo::TextInsert::Text(suffix), format: None },
            ] if prefix == "😀 (" && linked == url && suffix == "),"
                && marks.get("link") == Some(&Any::String(url.into()))));
            let split_id = session.node("n").unwrap().children[1].id.clone();
            assert_eq!(session.text(&split_id).plain, " with more text");

            session.undo();
            assert!(session.node(&split_id).is_none());
            let text = session.text("url");
            assert_eq!(text.plain, original);
            assert!(matches!(
                &text.delta[..],
                [TextDeltaOp::Insert { format: None, .. }]
            ));
        }
    }

    fn table_data(session: &Session) -> TableData {
        match session.node("t").unwrap().content {
            BlockContent::Table(t) => t,
            _ => panic!("table"),
        }
    }

    /// Screen center of cell (`row`, `col`) of table `t`.
    fn cell_center(session: &Session, row: usize, col: usize) -> (f32, f32) {
        let data = table_data(session);
        let (rid, cid) = (&data.rows[row].row_id, &data.columns[col].column_id);
        session.view(|v, _| {
            let layout = v.flow_layout().unwrap();
            let block = layout.block("t").unwrap();
            let hit = block
                .body
                .table_cells
                .iter()
                .find(|c| &c.row_id == rid && &c.column_id == cid)
                .unwrap();
            let geom = v.current_page_geometry(1280.0);
            (
                geom.column_x + block.x + hit.rect.x + hit.rect.w * 0.5,
                crate::TOPBAR_HEIGHT + block.y + hit.rect.y + hit.rect.h * 0.5 - v.scroll_y,
            )
        })
    }

    fn table_area_tsv(session: &Session) -> String {
        session.view(|v, _| {
            v.table_area_cells()
                .unwrap()
                .iter()
                .map(|row| row.join("\t"))
                .collect::<Vec<_>>()
                .join("\n")
        })
    }

    fn select_table_area_by_drag(session: &Session, from: (f32, f32), to: (f32, f32)) {
        session.press(from.0, from.1, 1);
        session.pointer(to.0, to.1, true);
        session.release(to.0, to.1);
        session.frame();
    }

    fn paste_table_clipboard(session: &Session, item: ui::ClipboardItem) {
        session.view(|_, cx| cx.write_to_clipboard(item));
        session.command("v");
        session.frame();
    }

    fn assert_table_grid(data: &TableData, expected: &[&[&str]]) {
        assert_eq!(data.rows.len(), expected.len());
        assert_eq!(data.columns.len(), expected[0].len());
        for (row, words) in data.rows.iter().zip(expected) {
            for (column, text) in data.columns.iter().zip(*words) {
                let cell = &data.cells[&(row.row_id.clone(), column.column_id.clone())];
                assert_eq!(&cell.text.plain, text);
            }
        }
    }

    #[test]
    fn table_key_sequences_from_slash_insert() {
        use ui::{KeyDownEvent, Keystroke, PlatformInput};

        let cases: &[(&str, &[&str], [[&str; 2]; 2])] = &[
            (
                "t16_cmd_enter",
                &["a", ":cmd-enter", "b"],
                [["ab", ""], ["", ""]],
            ),
            (
                "ctrl_enter",
                &["a", ":ctrl-enter", "b"],
                [["ab", ""], ["", ""]],
            ),
            ("t0_create", &[], [["", ""], ["", ""]]),
            (
                "t1_tab_fill",
                &["a", ":tab", "b", ":tab", "c", ":tab", "d", ":tab", "e"],
                [["a", "b"], ["c", "de"]],
            ),
            (
                "t2_enter_in_cell",
                &["a", ":enter", "b"],
                [["a\nb", ""], ["", ""]],
            ),
            (
                "t3_shift_tab",
                &["a", ":tab", "b", ":shift-tab", "c"],
                [["ac", "b"], ["", ""]],
            ),
            (
                "t4_arrows",
                &["a", ":right", "b", ":down", "c", ":left", "d", ":up", "e"],
                [["a", "be"], ["", "dc"]],
            ),
            (
                "t5_down_from_first",
                &["a", ":down", "b", ":down", "c", ":down", "d"],
                [["a", ""], ["b", ""]],
            ),
            (
                "t6_escape_type",
                &["a", ":escape", "z"],
                [["az", ""], ["", ""]],
            ),
            (
                "t7_escape_bksp",
                &["a", ":tab", "b", ":escape", ":backspace"],
                [["a", ""], ["", ""]],
            ),
            (
                "t8_selall_bksp",
                &["ab", ":mod-a", ":backspace", "c"],
                [["c", ""], ["", ""]],
            ),
            (
                "t9_selall2_bksp",
                &["ab", ":tab", "cd", ":mod-a", ":mod-a", ":backspace"],
                [["ab", ""], ["", ""]],
            ),
            (
                "t10_shift_enter",
                &["a", ":shift-enter", "b"],
                [["a\nb", ""], ["", ""]],
            ),
            (
                "t11_tab_through_end",
                &[":tab", ":tab", ":tab", ":tab", ":tab", ":tab", "x"],
                [["", ""], ["", "x"]],
            ),
            (
                "t12_bksp_empty_first",
                &[":backspace", "z"],
                [["z", ""], ["", ""]],
            ),
            (
                "t13_md_in_cell",
                &["**b** ", "- ", "# "],
                [["**b** - # ", ""], ["", ""]],
            ),
            ("t14_slash_in_cell", &["/"], [["/", ""], ["", ""]]),
            (
                "t15_esc_esc_bksp",
                &["a", ":escape", ":escape", ":backspace"],
                [["", ""], ["", ""]],
            ),
            (
                "t17_up_from_first",
                &["a", ":up", "z"],
                [["a", ""], ["", ""]],
            ),
            (
                "t18_esc_arrows_type",
                &["a", ":escape", ":right", ":down", ":enter", "q"],
                [["a", ""], ["", "\nq"]],
            ),
        ];
        for &(name, keys, expected) in cases {
            let session = open_page(800, PlaygroundOptions::default(), |state| {
                add(home(state), "before", paragraph("Before table"));
                add(home(state), "insert", paragraph(""));
                add(home(state), "after", paragraph("After table"));
            });
            session.click(&session.frame(), "page.block.insert");
            session.type_text("/table");
            session.key("enter");
            assert!(
                session.view(|v, _| v.active_table_cell().is_some()),
                "{name}"
            );
            for key in keys {
                match key.strip_prefix(':') {
                    None => session.type_text(key),
                    Some("mod-a") => session.command("a"),
                    Some(pressed) => {
                        session.frame();
                        session
                            .headless
                            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                                keystroke: Keystroke::parse(pressed).unwrap(),
                                is_held: false,
                                prefer_character_input: false,
                            }));
                        session.platform.run_until_parked();
                    }
                }
            }
            let note = session.node("n").unwrap();
            let [before, table, after] = note.children.as_slice() else {
                panic!("{name}: expected the table between two paragraphs");
            };
            assert_eq!(before.id, "before", "{name}");
            assert_eq!(after.id, "after", "{name}");
            let BlockContent::Table(data) = &table.content else {
                panic!("{name}: expected a table");
            };
            assert_eq!((data.rows.len(), data.columns.len()), (2, 2), "{name}");
            let actual: [[&str; 2]; 2] = std::array::from_fn(|row| {
                std::array::from_fn(|col| {
                    data.cells[&(
                        data.rows[row].row_id.clone(),
                        data.columns[col].column_id.clone(),
                    )]
                        .text
                        .plain
                        .as_str()
                })
            });
            assert_eq!(actual, expected, "{name}");
        }
    }

    #[test]
    fn table_cell_escape_keeps_text_input_in_page() {
        use ui::{PlatformInput, TouchEvent, TouchId, TouchPhase, point, px};

        let cases: &[(&[&str], usize, [&str; 2], usize)] = &[
            (&["a", "tab", "b", "escape", "backspace"], 1, ["a", ""], 0),
            (&["a", "escape", "z"], 0, ["az", ""], 2),
            (&["a", "escape", "escape", "backspace"], 0, ["", ""], 0),
            (&["a", "escape"], 0, ["a", ""], 1),
            (&["a", "escape", "left", "z"], 0, ["za", ""], 1),
            (&["a", "escape", "tab", "b"], 1, ["a", "b"], 1),
            (&["a", "escape", "enter", "b"], 0, ["a\nb", ""], 3),
        ];
        for form_factor in [FormFactor::Desktop, FormFactor::Phone] {
            for &(keys, column, first_row, caret) in cases {
                let session = open_page(
                    800,
                    PlaygroundOptions {
                        form_factor,
                        ..Default::default()
                    },
                    |state| {
                        add(home(state), "t", table(&[["", ""], ["", ""]]));
                        add(home(state), "after", paragraph("After table"));
                    },
                );
                let (x, y) = cell_center(&session, 0, 0);
                if form_factor == FormFactor::Phone {
                    for phase in [TouchPhase::Started, TouchPhase::Ended] {
                        session
                            .headless
                            .dispatch_input(PlatformInput::Touch(TouchEvent {
                                id: TouchId(1),
                                phase,
                                position: point(px(x), px(y)),
                                predicted_position: None,
                                force: None,
                                timestamp_ms: None,
                            }));
                        session.frame();
                    }
                } else {
                    session.press(x, y, 1);
                    session.release(x, y);
                }
                for key in keys {
                    match *key {
                        "a" | "b" | "z" => session.type_text(key),
                        _ => session.key(key),
                    }
                }
                let note = session.node("n").unwrap();
                let ids: Vec<_> = note
                    .children
                    .iter()
                    .map(|block| block.id.as_str())
                    .collect();
                assert_eq!(ids, ["t", "after"], "{form_factor:?} {keys:?}");
                let grid = table_data(&session);
                assert_table_grid(&grid, &[&first_row, &["", ""]]);
                session.view(|v, _| {
                    let cell = v.active_table_cell().expect("cell focus after Escape");
                    assert_eq!(cell.row_id, grid.rows[0].row_id);
                    assert_eq!(cell.column_id, grid.columns[column].column_id);
                    assert_eq!(cell.input.selection, caret..caret);
                    assert!(!v.has_table_area());
                    assert!(v.editor.block_selection.is_empty());
                });
                let frame = session.settle();
                assert!(frame.elements.contains_key("page.table_cell_caret"));
                assert!(!frame.elements.contains_key("overlay.format_toolbar"));
            }
        }
    }

    #[test]
    fn table_cell_escape_reaches_active_note_find_and_host() {
        use crate::PlaygroundMode::{Edgeless, Page};
        use ui::{KeyDownEvent, Keystroke};

        #[derive(Clone, Copy, Debug)]
        enum Target {
            ActiveNote,
            PageFind,
            Host,
        }

        let key_event = |key| KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        for target in [Target::ActiveNote, Target::PageFind, Target::Host] {
            let mode = if matches!(target, Target::ActiveNote) {
                Edgeless
            } else {
                Page
            };
            let session = open_page(
                800,
                PlaygroundOptions {
                    mode,
                    ..Default::default()
                },
                |state| add(home(state), "t", table(&[["", ""], ["", ""]])),
            );
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| match target {
                        Target::ActiveNote => {
                            assert!(v.edgeless_begin_inline_edit("n", w, cx));
                        }
                        Target::PageFind => {
                            assert!(v.page_find_key(&key_event("ctrl-f"), w, cx));
                        }
                        Target::Host => {}
                    })
                    .unwrap();
            });
            session.settle();
            let (x, y) = if mode == Edgeless {
                session.view(|v, _| {
                    let (layout, transform) = v.active_note_table_target().unwrap();
                    let block = layout.block("t").unwrap();
                    let cell = &block.body.table_cells[0];
                    let rect = transform.rect_to_screen(&cell.rect.translated(block.x, block.y));
                    (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
                })
            } else {
                cell_center(&session, 0, 0)
            };
            session.press(x, y, 1);
            session.release(x, y);
            session.type_text("a");
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        assert!(v.editor_input_is_focused(w), "{target:?}");
                        assert!(v.active_table_cell().is_some(), "{target:?}");
                        assert_eq!(v.page_find.is_some(), matches!(target, Target::PageFind));
                        if matches!(target, Target::Host) {
                            assert!(!v.dismiss_transient_on_escape(&key_event("escape"), w, cx));
                        }
                    })
                    .unwrap();
            });
            if !matches!(target, Target::Host) {
                session.key("escape");
            }
            let grid = table_data(&session);
            assert_table_grid(&grid, &[&["a", ""], &["", ""]]);
            session.view(|v, _| {
                assert!(v.page_find.is_none(), "{target:?}");
                assert!(
                    v.edgeless.authoring.editing_spatial_block().is_none(),
                    "{target:?}: Escape must exit the note edit"
                );
                if matches!(target, Target::ActiveNote) {
                    assert!(v.active_table_cell().is_none());
                } else {
                    let cell = v.active_table_cell().expect("cell focus after Escape");
                    assert_eq!(cell.row_id, grid.rows[0].row_id);
                    assert_eq!(cell.column_id, grid.columns[0].column_id);
                    assert_eq!(cell.input.selection, 1..1);
                }
                assert!(v.editor.block_selection.is_empty(), "{target:?}");
            });
        }
    }

    #[test]
    fn table_escape_and_backspace_preserve_read_only_cells_and_dismiss_drag_area() {
        for readonly in [false, true] {
            let session = open_page(
                800,
                PlaygroundOptions {
                    page_readonly: readonly,
                    ..Default::default()
                },
                |state| {
                    add(home(state), "t", table(&[["a", "b"], ["c", "d"]]));
                    add(home(state), "after", paragraph("After table"));
                },
            );
            let first = cell_center(&session, 0, 0);
            let last = cell_center(&session, 1, 1);
            let before = session.written();
            if readonly {
                session.press(first.0, first.1, 1);
                session.release(first.0, first.1);
                session.key("escape");
                session.key("backspace");
                session.type_text("z");
                assert!(session.view(|v, _| v.active_table_cell().is_some()));
            }
            select_table_area_by_drag(&session, first, last);
            assert!(session.view(|v, _| v.has_table_area()));
            session.key("escape");
            session.key("backspace");
            assert!(session.view(|v, _| {
                v.active_table_cell().is_none() && v.editor.block_selection.is_empty()
            }));
            assert_eq!(session.written(), before);
        }
    }

    #[test]
    fn table_area_pointer_and_keyboard_select_copy_cut_and_clear() {
        let session = open_page(720, PlaygroundOptions::default(), |state| {
            add(home(state), "t", table(&[["A", "B"], ["C", "D"]]));
            add(home(state), "after", paragraph("After the table"));
        });
        let first = cell_center(&session, 0, 0);
        let last = cell_center(&session, 1, 1);
        let revision = session.written();
        select_table_area_by_drag(&session, first, first);
        assert!(!session.view(|v, _| v.has_table_area()));
        select_table_area_by_drag(&session, last, first);
        assert!(
            session
                .frame()
                .elements
                .contains_key("page.table_area_selection")
        );
        assert!(
            !session
                .frame()
                .elements
                .contains_key("page.table_cell_caret")
        );

        let shift_click = |(x, y)| {
            session
                .headless
                .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                    button: ui::MouseButton::Left,
                    position: ui::point(ui::px(x), ui::px(y)),
                    modifiers: ui::Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                    click_count: 1,
                    first_mouse: false,
                }));
            session.release(x, y);
        };
        session.key("escape");
        assert!(!session.view(|v, _| v.has_table_area()));
        session.press(first.0, first.1, 1);
        session.release(first.0, first.1);
        shift_click(last);
        let shift_arrow = |key: &str| {
            session.frame();
            session
                .headless
                .dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
                    keystroke: ui::Keystroke {
                        modifiers: ui::Modifiers {
                            shift: true,
                            ..Default::default()
                        },
                        key: key.into(),
                        key_char: None,
                    },
                    is_held: false,
                    prefer_character_input: false,
                }));
            session.platform.run_until_parked();
        };
        shift_arrow("left");
        assert_eq!(table_area_tsv(&session), "A\nC");
        shift_arrow("right");
        assert_eq!(session.written(), revision);
        session.command("c");
        let copied = session.view(|_, cx| cx.read_from_clipboard().unwrap());
        assert_eq!(copied.text().as_deref(), Some("A\tB\nC\tD"));
        let metadata = copied.metadata().unwrap();
        assert!(metadata.contains("border-collapse: collapse"));

        for key in ["x", "backspace", "delete"] {
            if key == "x" {
                session.command(key);
            } else {
                session.key(key);
            }
            assert_table_grid(&table_data(&session), &[&["", ""], &["", ""]]);
            assert!(session.view(|v, _| v.has_table_area()));
            session.undo();
            assert_table_grid(&table_data(&session), &[&["A", "B"], &["C", "D"]]);
            assert!(session.view(|v, _| v.has_table_area()));
        }
        session.key("escape");
        session.press(first.0, first.1, 1);
        session.release(first.0, first.1);
        session.key("home");
        shift_arrow("right");
        assert!(!session.view(|v, _| v.has_table_area()));
        shift_arrow("right");
        shift_arrow("down");
        assert_eq!(table_area_tsv(&session), "A\tB\nC\tD");
        session.click(&session.frame(), "page.block.after");
        assert!(!session.view(|v, _| v.has_table_area()));
    }

    #[test]
    fn table_area_paste_tiles_plain_cells_inside_the_selection_in_one_history_step() {
        let session = open_page(720, PlaygroundOptions::default(), |state| {
            add(
                home(state),
                "t",
                table(&[["A", "B"], ["C", "D"], ["E", "F"]]),
            );
        });
        let first = cell_center(&session, 0, 0);
        let last = cell_center(&session, 2, 1);
        for (item, expected) in [
            (
                ui::ClipboardItem::new_string("  One  \r\n\r\nTwo".into()),
                [["One", "One"], ["Two", "Two"], ["One", "One"]],
            ),
            (
                ui::ClipboardItem::new_string_with_json_metadata(
                    "ignored".into(),
                    serde_json::json!({
                        "text/html": "<table><tr><th><b>🪶</b></th><td><a href='https://example.com'>Y</a></td><td>Z</td></tr><tr><td>P</td></tr></table>"
                    }),
                ),
                [["🪶", "Y"], ["P", ""], ["🪶", "Y"]],
            ),
        ] {
            select_table_area_by_drag(&session, last, first);
            paste_table_clipboard(&session, item);
            let result = table_data(&session);
            assert_table_grid(&result, &[&expected[0], &expected[1], &expected[2]]);
            assert!(session.view(|v, _| v.has_table_area()));
            for cell in result.cells.values() {
                assert!(
                    cell.text
                        .delta
                        .iter()
                        .all(|op| { matches!(op, TextDeltaOp::Insert { format: None, .. }) })
                );
            }
            session.undo();
            assert_table_grid(
                &table_data(&session),
                &[&["A", "B"], &["C", "D"], &["E", "F"]],
            );
            session.command("y");
            session.frame();
            assert_eq!(table_data(&session), result);
            session.undo();
        }
    }

    #[test]
    fn table_area_copy_works_on_a_read_only_page() {
        let session = open_page(
            720,
            PlaygroundOptions {
                page_readonly: true,
                ..Default::default()
            },
            |state| {
                add(home(state), "t", table(&[["A", "B"], ["C", "D"]]));
            },
        );
        let first = cell_center(&session, 0, 0);
        let last = cell_center(&session, 1, 1);
        let revision = session.written();
        select_table_area_by_drag(&session, first, last);
        session.command("c");
        assert_eq!(
            session
                .view(|_, cx| cx.read_from_clipboard().unwrap().text())
                .as_deref(),
            Some("A\tB\nC\tD")
        );
        session.command("x");
        session.key("backspace");
        paste_table_clipboard(&session, ui::ClipboardItem::new_string("X\tY".into()));
        assert_eq!(session.written(), revision);
    }

    #[test]
    fn table_area_drag_and_paste_follow_the_active_note_camera() {
        let session = open_page(
            720,
            PlaygroundOptions {
                mode: crate::PlaygroundMode::Edgeless,
                ..Default::default()
            },
            |state| {
                add(home(state), "t", table(&[["A", "B"], ["C", "D"]]));
            },
        );
        session.app.update(|cx| {
            assert!(
                session
                    .window
                    .update(cx, |v, w, cx| v.edgeless_begin_inline_edit("n", w, cx))
                    .unwrap()
            );
        });
        session.view(|v, cx| v.set_edgeless_zoom(0.75, cx));
        session.settle();
        let (first, last) = session.view(|v, _| {
            let (layout, transform) = v.active_note_table_target().unwrap();
            let block = layout.block("t").unwrap();
            let cell_center = |index: usize| {
                let cell = &block.body.table_cells[index];
                let rect = transform.rect_to_screen(&cell.rect.translated(block.x, block.y));
                (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
            };
            (cell_center(0), cell_center(3))
        });
        select_table_area_by_drag(&session, last, first);
        assert!(
            session
                .frame()
                .elements
                .contains_key("page.table_area_selection")
        );
        assert_eq!(table_area_tsv(&session), "A\tB\nC\tD");
        paste_table_clipboard(&session, ui::ClipboardItem::new_string("1\t2\t3".into()));
        assert_table_grid(&table_data(&session), &[&["1", "2"], &["1", "2"]]);
        session.undo();
        assert_table_grid(&table_data(&session), &[&["A", "B"], &["C", "D"]]);
    }

    fn assert_table_area_copy_after_outside_drag(mode: crate::PlaygroundMode) {
        let session = open_page(
            720,
            PlaygroundOptions {
                mode,
                ..Default::default()
            },
            |state| {
                add(
                    home(state),
                    "t",
                    BlockSpec::Table {
                        rows: [["A1", "B1", "C1"], ["A2", "B2", "C2"]]
                            .into_iter()
                            .map(|row| row.map(str::to_owned).to_vec())
                            .collect(),
                    },
                );
            },
        );
        let cell_at = |row: usize, col: usize| cell_center(&session, row, col);
        let points = if mode == crate::PlaygroundMode::Edgeless {
            session.app.update(|cx| {
                assert!(
                    session
                        .window
                        .update(cx, |v, w, cx| v.edgeless_begin_inline_edit("n", w, cx))
                        .unwrap()
                );
            });
            session.view(|v, cx| v.set_edgeless_zoom(0.75, cx));
            session.settle();
            session.view(|v, _| {
                let (layout, transform) = v.active_note_table_target().unwrap();
                let block = layout.block("t").unwrap();
                [0, 1, 4, 5].map(|index| {
                    let cell = &block.body.table_cells[index];
                    let rect = transform.rect_to_screen(&cell.rect.translated(block.x, block.y));
                    (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
                })
            })
        } else {
            [cell_at(0, 0), cell_at(0, 1), cell_at(1, 1), cell_at(1, 2)]
        };
        let [first, middle_top, middle_bottom, last] = points;
        let dx = middle_top.0 - first.0;
        let dy = middle_bottom.1 - middle_top.1;
        for (anchor, across, outside) in [
            (first, middle_top, (last.0 + dx, last.1 + dy)),
            (last, middle_bottom, (first.0 - dx, first.1 - dy)),
        ] {
            session.press(anchor.0, anchor.1, 1);
            session.pointer(across.0, across.1, true);
            session.pointer(outside.0, outside.1, true);
            session.release(outside.0, outside.1);
            session.command("c");
            assert_eq!(
                session
                    .view(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
                    .as_deref(),
                Some("A1\tB1\tC1\nA2\tB2\tC2"),
                "{mode:?} drag from {anchor:?} to {outside:?}",
            );
        }
    }

    #[test]
    fn table_area_drag_outside_copies_the_full_page_rectangle() {
        assert_table_area_copy_after_outside_drag(crate::PlaygroundMode::Page);
    }

    #[test]
    fn table_area_drag_outside_copies_the_full_active_note_rectangle() {
        assert_table_area_copy_after_outside_drag(crate::PlaygroundMode::Edgeless);
    }

    #[test]
    fn table_area_drag_along_the_bottom_edge_extends_across_both_columns() {
        let session = open_page(720, PlaygroundOptions::default(), |state| {
            add(
                home(state),
                "t",
                table(&[["A", "B"], ["C", "D"], ["E", "F"]]),
            );
        });
        let first = cell_center(&session, 0, 0);
        let bottom_left = cell_center(&session, 2, 0);
        let bottom_right = cell_center(&session, 2, 1);
        let below = bottom_left.1 + 40.0;
        session.press(first.0, first.1, 1);
        session.pointer(bottom_left.0, below, true);
        session.pointer(bottom_right.0, below, true);
        session.release(bottom_right.0, below);
        session.command("c");
        let text = session.view(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(text.as_deref(), Some("A\tB\nC\tD\nE\tF"));
    }

    #[test]
    fn table_area_paste_decodes_html_named_entities() {
        let session = open_page(720, PlaygroundOptions::default(), |state| {
            add(home(state), "t", table(&[["A", "B"], ["C", "D"]]));
        });
        select_table_area_by_drag(
            &session,
            cell_center(&session, 0, 0),
            cell_center(&session, 1, 1),
        );
        for (plain, html, expected) in [
            (
                "Plain text fallback\tOther fallback",
                "<table><tr><td>&euro; 12</td><td>R&amp;D &copy; 2026</td></tr></table>",
                ["€ 12", "R&D © 2026"],
            ),
            (
                "Plain text fallback\tOther fallback",
                "<table><tr><td>Caf&eacute; / &alpha; / &euro;</td><td>Montr&eacute;al / M&uuml;nchen</td></tr></table>",
                ["Café / α / €", "Montréal / München"],
            ),
            (
                "Montréal\tMünchen",
                "<table><tr><td>Montr&eacute;al</td><td>M&uuml;nchen</td></tr></table>",
                ["Montréal", "München"],
            ),
            (
                "Plain text fallback\tOther fallback",
                "<table><tr><td>Montr&#233;al / M&#252;nchen</td><td>Wroc&lstrok;aw / Plze&ncaron;</td></tr></table>",
                ["Montréal / München", "Wrocław / Plzeň"],
            ),
        ] {
            paste_table_clipboard(
                &session,
                ui::ClipboardItem::new_string_with_json_metadata(
                    plain.into(),
                    serde_json::json!({ "text/html": html }),
                ),
            );
            let grid = session
                .view(|v, _| v.page()?.read_table_block("t").ok().flatten())
                .expect("read the pasted table");
            assert_table_grid(&grid, &[&expected, &expected]);
        }
    }

    #[test]
    fn table_area_paste_prefers_html_with_legacy_and_numeric_references() {
        let session = open_page(720, PlaygroundOptions::default(), |state| {
            add(home(state), "t", table(&[["A", "B"], ["C", "D"]]));
        });
        select_table_area_by_drag(
            &session,
            cell_center(&session, 0, 0),
            cell_center(&session, 1, 1),
        );
        let html = concat!(
            "<table><tr><td>&#0000000000233;clair</td><td>&copy2026</td></tr>",
            "<tr><td>&#65 text</td><td>&notin text</td></tr></table>",
        );
        paste_table_clipboard(
            &session,
            ui::ClipboardItem::new_string_with_json_metadata(
                "TSV A\tTSV B\nTSV C\tTSV D".into(),
                serde_json::json!({ "text/html": html }),
            ),
        );
        let grid = session
            .view(|view, _| view.page()?.read_table_block("t").ok().flatten())
            .expect("read the pasted table");
        assert_table_grid(&grid, &[&["éclair", "©2026"], &["A text", "¬in text"]]);
    }

    fn table_edge(session: &Session, bar: &str) -> (f32, f32) {
        session.view(|v, _| {
            let layout = v.flow_layout().unwrap();
            let block = layout.block("t").unwrap();
            let first = &block.body.table_cells.first().unwrap().rect;
            let last = &block.body.table_cells.last().unwrap().rect;
            let x = if bar.ends_with("add_row") {
                first.x + 2.0
            } else {
                last.right() - 2.0
            };
            let y = if bar.ends_with("add_col") {
                first.y + 2.0
            } else {
                last.bottom() - 2.0
            };
            (
                v.current_page_geometry(1280.0).column_x + block.x + x,
                crate::TOPBAR_HEIGHT + block.y + y - v.scroll_y,
            )
        })
    }

    fn center(frame: &ui::FrameSnapshot, id: &str) -> (f32, f32) {
        let b = element(frame, id).bounds;
        (b.x + b.width * 0.5, b.y + b.height * 0.5)
    }

    #[test]
    fn table_hover_add_bars_append_on_a_real_click_or_forward_drag_and_cancel_back_or_backward() {
        let session = open_page(800, PlaygroundOptions::default(), |state| {
            add(home(state), "t", table(&[["a0", "b0"], ["a1", "b1"]]));
        });
        let before = table_data(&session);
        let tip = |frame: &ui::FrameSnapshot| {
            frame
                .elements
                .get("overlay.table_hover.drag_tip")
                .and_then(|e| e.text.clone())
        };
        // (bar, pointer travel after the press, back to the press point before the release,
        // drag tip at the far point, rows × columns after the release)
        let cases: [(&str, (f32, f32), bool, Option<&str>, (usize, usize)); 14] = [
            (
                "overlay.table_hover.add_row",
                (0.0, 0.0),
                false,
                None,
                (3, 2),
            ),
            (
                "overlay.table_hover.add_col",
                (0.0, 0.0),
                false,
                None,
                (2, 3),
            ),
            (
                "overlay.table_hover.add_corner",
                (0.0, 0.0),
                false,
                None,
                (3, 3),
            ),
            (
                "overlay.table_hover.add_row",
                (0.0, 80.0),
                false,
                Some("+2 row"),
                (4, 2),
            ),
            (
                "overlay.table_hover.add_col",
                (170.0, 0.0),
                false,
                Some("+2 col"),
                (2, 4),
            ),
            (
                "overlay.table_hover.add_corner",
                (170.0, 80.0),
                false,
                Some("2×2"),
                (4, 4),
            ),
            (
                "overlay.table_hover.add_row",
                (0.0, 80.0),
                true,
                Some("+2 row"),
                (2, 2),
            ),
            (
                "overlay.table_hover.add_col",
                (170.0, 0.0),
                true,
                Some("+2 col"),
                (2, 2),
            ),
            (
                "overlay.table_hover.add_corner",
                (170.0, 80.0),
                true,
                Some("2×2"),
                (2, 2),
            ),
            // A drag away from the table adds nothing.
            (
                "overlay.table_hover.add_row",
                (0.0, -72.0),
                false,
                None,
                (2, 2),
            ),
            (
                "overlay.table_hover.add_col",
                (-72.0, 0.0),
                false,
                None,
                (2, 2),
            ),
            // A forward drag shorter than one step still adds one.
            (
                "overlay.table_hover.add_col",
                (40.0, 0.0),
                false,
                Some("+1 col"),
                (2, 3),
            ),
            (
                "overlay.table_hover.add_corner",
                (5.0, 5.0),
                false,
                Some("1×1"),
                (3, 3),
            ),
            // A sideways slip along the row bar is still a click.
            (
                "overlay.table_hover.add_row",
                (8.0, 1.0),
                false,
                None,
                (3, 2),
            ),
        ];
        for focused in [false, true] {
            if focused {
                let (x, y) = cell_center(&session, 0, 0);
                session.press(x, y, 1);
                session.release(x, y);
                assert!(
                    session.view(|v, _| v.table_cell.is_some()),
                    "the cell takes focus"
                );
            }
            for (bar, (dx, dy), back, far_tip, dims) in cases {
                let case = format!("{bar} {dx}x{dy} back={back} focused={focused}");
                let written = session.written();
                let can_undo = || session.view(|v, _| v.page().is_some_and(|p| p.can_undo()));
                let could_undo = can_undo();
                let (x, y) = table_edge(&session, bar);
                session.pointer(x, y, false);
                let frame = session.settle();
                let (bx, by) = center(&frame, bar);
                // Crossing the gap from the cell onto the bar keeps the bars mounted.
                for t in [0.25_f32, 0.5, 0.75, 1.0] {
                    session.pointer(x + (bx - x) * t, y + (by - y) * t, false);
                    let frame = session.frame();
                    assert!(
                        frame.elements.contains_key(bar),
                        "{case}: {bar} stays at {t}"
                    );
                }
                session.press(bx, by, 1);
                if (dx, dy) != (0.0, 0.0) {
                    session.pointer(bx + dx * 0.5, by + dy * 0.5, true);
                    session.pointer(bx + dx, by + dy, true);
                }
                assert_eq!(
                    session
                        .frame()
                        .elements
                        .contains_key("overlay.table_hover.grow_preview"),
                    far_tip.is_some(),
                    "{case}"
                );
                assert_eq!(
                    tip(&session.frame()).as_deref(),
                    far_tip,
                    "{case}: held tip"
                );
                let (rx, ry) = if back {
                    session.pointer(bx, by, true);
                    assert_eq!(tip(&session.frame()), None, "{case}: no tip back home");
                    (bx, by)
                } else {
                    (bx + dx, by + dy)
                };
                assert_eq!(
                    session.written(),
                    written,
                    "{case}: 0 writes before release"
                );
                session.release(rx, ry);
                let _ = session.settle();
                let after = table_data(&session);
                assert_eq!((after.rows.len(), after.columns.len()), dims, "{case}");
                assert!(
                    session.view(|v, _| v.overlays.table_hover.add_drag.is_none()),
                    "{case}: the release ends the press"
                );
                if dims == (2, 2) {
                    assert_eq!(
                        session.written(),
                        written,
                        "{case}: a cancelled drag writes 0"
                    );
                    assert_eq!(
                        can_undo(),
                        could_undo,
                        "{case}: a cancelled drag leaves no undo step"
                    );
                    continue;
                }
                assert_eq!(
                    after.rows[..2],
                    before.rows[..],
                    "{case}: rows append at the end"
                );
                assert_eq!(after.columns[..2], before.columns[..], "{case}");
                session.undo();
                assert_eq!(table_data(&session), before, "{case}: one undo step");
            }
        }
    }

    #[test]
    fn table_pills_follow_hover_while_a_different_cell_has_focus() {
        let session = open_page(800, PlaygroundOptions::default(), |state| {
            add(home(state), "t", table(&[["a0", "b0"], ["a1", "b1"]]));
        });
        let (x, y) = cell_center(&session, 0, 0);
        session.press(x, y, 1);
        session.release(x, y);
        for (row, col) in [(1, 0), (0, 1), (1, 1)] {
            let (x, y) = cell_center(&session, row, col);
            session.pointer(x, y, false);
            let frame = session.settle();
            assert!((center(&frame, "overlay.table_hover.col_pill").0 - x).abs() <= 1.0);
            assert!((center(&frame, "overlay.table_hover.row_pill").1 - y).abs() <= 1.0);
        }
    }

    #[test]
    fn table_reverse_drag_stops_at_content_and_undo_restores_the_tail() {
        for (bar, dx, dy, rows, cols) in [
            ("add_row", 0.0, -250.0, 2, 2),
            ("add_col", -300.0, 0.0, 4, 1),
            ("add_corner", -300.0, -250.0, 2, 1),
        ] {
            let session = open_page(800, PlaygroundOptions::default(), |state| {
                add(
                    home(state),
                    "t",
                    table(&[["keep", ""], [" ", ""], ["", ""], ["", ""]]),
                );
            });
            let id = format!("overlay.table_hover.{bar}");
            let before = table_data(&session);
            let (x, y) = table_edge(&session, &id);
            session.pointer(x, y, false);
            let frame = session.settle();
            // The last row reveals the row bar, the last column the column bar, and the last
            // cell all three (`add-button.ts`).
            for other in ["add_row", "add_col", "add_corner"] {
                assert_eq!(
                    frame
                        .elements
                        .contains_key(&format!("overlay.table_hover.{other}")),
                    other == bar || bar == "add_corner",
                    "{bar} hover shows {other}"
                );
            }
            let (x, y) = center(&frame, &id);
            session.press(x, y, 1);
            session.pointer(x + dx, y + dy, true);
            let frame = session.frame();
            assert!(
                frame
                    .elements
                    .contains_key("overlay.table_hover.trim_preview")
            );
            assert_eq!(table_data(&session), before);
            session.release(x + dx, y + dy);
            let after = table_data(&session);
            assert_eq!((after.rows.len(), after.columns.len()), (rows, cols));
            session.undo();
            assert_eq!(table_data(&session), before);
        }
    }

    fn imported_alias_table(nested: bool) -> Session {
        open_page(800, PlaygroundOptions::default(), |state| {
            let mut props = Vec::new();
            let val = |s: &str| SessionValue::Any(Any::String(s.to_owned()));
            for (group, field) in [("rows", "rowId"), ("columns", "columnId")] {
                let mut entries = Vec::new();
                for (key, id, order) in [
                    ("tail", "keep", "a0"),
                    ("imported", "tail", "a1"),
                    ("imported.more", "", "a2"),
                ] {
                    let attrs = [(field, id), ("order", order), ("backgroundColor", "blue")];
                    if nested {
                        entries.push((
                            key.into(),
                            SessionValue::Map(attrs.map(|(k, v)| (k.into(), val(v))).into()),
                        ));
                    } else {
                        props.extend(
                            attrs.map(|(k, v)| (format!("prop:{group}.{key}.{k}"), val(v))),
                        );
                    }
                }
                if nested {
                    props.push((format!("prop:{group}"), SessionValue::Map(entries)));
                }
            }
            let cells = [
                ("keep:keep", "Important"),
                ("tail:keep", ""),
                ("keep:tail", ""),
            ];
            if nested {
                props.push((
                    "prop:cells".into(),
                    SessionValue::Map(
                        cells
                            .map(|(key, text)| {
                                (
                                    key.into(),
                                    SessionValue::Map(vec![("text".into(), val(text))]),
                                )
                            })
                            .into(),
                    ),
                ));
            } else {
                props
                    .extend(cells.map(|(key, text)| (format!("prop:cells.{key}.text"), val(text))));
                props.push(("prop:cells.orphan:tail.backgroundColor".into(), val("blue")));
            }
            home(state)
                .add_raw_block("t", "affine:table", 1, props, Some("n"), None, 3)
                .unwrap();
        })
    }

    #[test]
    fn imported_table_pointer_deletes_preserve_aliased_content_after_reopen_and_undo() {
        for nested in [false, true] {
            for (control, row, col, menu) in [
                ("add_row", true, false, false),
                ("add_col", false, true, false),
                ("add_corner", true, true, false),
                ("row_pill", true, false, true),
                ("col_pill", false, true, true),
            ] {
                let session = imported_alias_table(nested);
                let before = table_data(&session);
                let id = format!("overlay.table_hover.{control}");
                let (x, y) = if menu {
                    cell_center(&session, 1, 1)
                } else {
                    table_edge(&session, &id)
                };
                session.pointer(x, y, false);
                let frame = session.settle();
                if menu {
                    session.click(&frame, &id);
                    session.click(&session.settle(), "overlay.table_toolbar.axis_menu.delete");
                } else {
                    let (x, y) = center(&frame, &id);
                    let rx = if col { x - 300.0 } else { x };
                    let ry = if row { y - 100.0 } else { y };
                    session.press(x, y, 1);
                    session.pointer(rx, ry, true);
                    assert!(
                        session
                            .frame()
                            .elements
                            .contains_key("overlay.table_hover.trim_preview")
                    );
                    session.release(rx, ry);
                }
                session.settle();
                let after = table_data(&session);
                let retained = |id: &str, selected: bool| {
                    !selected || id == "keep" || (menu && id == "imported.more")
                };
                let mut expected = before.clone();
                expected.rows.retain(|r| retained(&r.row_id, row));
                expected.columns.retain(|c| retained(&c.column_id, col));
                expected
                    .cells
                    .retain(|(r, c), _| retained(r, row) && retained(c, col));
                assert_eq!(after, expected, "{control}, nested={nested}");
                session.view(|v, _| {
                    let page = v.page().unwrap();
                    let mut cold = PageDocSession::new(page.guid(), 123).unwrap();
                    cold.apply_remote_update_v1(&page.encode_update_v1().unwrap())
                        .unwrap();
                    let actual = cold.read_table_block("t").unwrap().unwrap();
                    assert_eq!(actual, expected);
                    assert_eq!(
                        actual.cells[&("keep".into(), "keep".into())].text.plain,
                        "Important"
                    );
                    let (rows, cols) = cold.reserved_table_axis_ids("t", &actual).unwrap();
                    assert_eq!(rows.contains("imported"), !row);
                    assert_eq!(cols.contains("imported"), !col);
                    assert_eq!(rows.contains("orphan"), !nested && !col);
                });
                session.undo();
                assert_eq!(table_data(&session), before);
            }
        }
    }

    #[test]
    fn imported_table_axis_edits_use_descriptor_keys_and_reject_reserved_ids() {
        for nested in [false, true] {
            let session = imported_alias_table(nested);
            session.view(|v, _| {
                let page = v.page_mut().unwrap();
                let before = page.encode_update_v1().unwrap();
                for id in ["imported", "keep"] {
                    assert!(page.insert_table_row("t", None, id, 10).is_err());
                    assert!(page.insert_table_row_before("t", None, id, 10).is_err());
                    assert!(page.insert_table_column("t", None, id, 10).is_err());
                    assert!(page.insert_table_column_before("t", None, id, 10).is_err());
                    for row in [false, true] {
                        assert!(page.duplicate_table_axis("t", row, "tail", id, 10).is_err());
                    }
                }
                assert_eq!(page.encode_update_v1().unwrap(), before);
                page.set_table_column_width("t", "tail", 180.0, 11)
                    .unwrap()
                    .unwrap();
                for row in [true, false] {
                    page.set_table_axis_background("t", row, "tail", Some("red"), 12)
                        .unwrap()
                        .unwrap();
                    page.move_table_axis("t", row, "tail", true, 13)
                        .unwrap()
                        .unwrap();
                    page.duplicate_table_axis("t", row, "keep", "copy", 14)
                        .unwrap()
                        .unwrap();
                    page.clear_table_axis("t", row, "tail", 15).unwrap();
                }
                let data = page.read_table_block("t").unwrap().unwrap();
                assert_eq!(data.rows[0].row_id, "tail");
                assert_eq!(data.columns[0].column_id, "tail");
                assert_eq!(data.columns[0].width, Some(180.0));
                assert_eq!(data.rows[0].background_color.as_deref(), Some("red"));
                assert_eq!(data.columns[0].background_color.as_deref(), Some("red"));
                for row in ["keep", "copy"] {
                    for col in ["keep", "copy"] {
                        assert_eq!(
                            data.cells[&(row.into(), col.into())].text.plain,
                            "Important"
                        );
                    }
                }
            });
        }
    }

    #[test]
    fn column_drag_preview_matches_the_committed_cells_in_both_directions() {
        for direction in [ui::Direction::Ltr, ui::Direction::Rtl] {
            let session = open_page(800, PlaygroundOptions::default(), |state| {
                add(home(state), "t", table(&[["A", "B"], ["C", "D"]]));
            });
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |_, w, cx| {
                        w.set_root_layout_direction(direction);
                        cx.notify();
                    })
                    .unwrap()
            });
            session.settle();
            assert_eq!(
                session.view(|v, _| v.flow_layout().unwrap().direction),
                direction
            );
            for growing in [true, false] {
                let id = "overlay.table_hover.add_col";
                let (x, y) = table_edge(&session, id);
                session.pointer(x, y, false);
                let (x, y) = center(&session.settle(), id);
                let rx = x + if growing { 85.0 } else { -125.0 };
                let before = table_data(&session);
                let index = if growing {
                    before.columns.len()
                } else {
                    before.columns.len() - 1
                };
                let expected_center = || cell_center(&session, 0, index).0;
                let old = (!growing).then(expected_center);
                session.press(x, y, 1);
                session.pointer(rx, y, true);
                let frame = session.frame();
                let preview = if growing {
                    "overlay.table_hover.grow_preview"
                } else {
                    "overlay.table_hover.trim_preview"
                };
                let band = element(&frame, preview).bounds;
                session.release(rx, y);
                session.settle();
                assert_eq!(band.width, 120.0);
                assert_eq!(band.height, 72.0);
                assert_eq!(
                    band.x + band.width * 0.5,
                    old.unwrap_or_else(expected_center)
                );
                assert_eq!(band.y + 18.0, cell_center(&session, 0, 0).1);
                assert_eq!(
                    table_data(&session).columns.len(),
                    if growing { 3 } else { 2 }
                );
            }
        }
    }

    #[test]
    fn table_axis_pill_menus_act_on_real_clicks() {
        type Check = fn(&TableData, &TableData) -> bool;
        let cases: [(&str, &str, Check); 16] = [
            ("row_pill", "duplicate", |b, a| {
                a.rows.len() == 3
                    && b.columns.iter().all(|c| {
                        a.cells[&(a.rows[2].row_id.clone(), c.column_id.clone())]
                            == b.cells[&(b.rows[1].row_id.clone(), c.column_id.clone())]
                    })
            }),
            ("col_pill", "duplicate", |b, a| {
                a.columns.len() == 3
                    && b.rows.iter().all(|r| {
                        a.cells[&(r.row_id.clone(), a.columns[2].column_id.clone())]
                            == b.cells[&(r.row_id.clone(), b.columns[1].column_id.clone())]
                    })
            }),
            ("row_pill", "insert_before", |b, a| {
                a.rows.len() == 3 && a.rows[0] == b.rows[0] && a.rows[2] == b.rows[1]
            }),
            ("row_pill", "insert_after", |b, a| {
                a.rows.len() == 3 && a.rows[..2] == b.rows[..]
            }),
            ("row_pill", "move_earlier", |b, a| {
                a.rows[0].row_id == b.rows[1].row_id && a.rows[1].row_id == b.rows[0].row_id
            }),
            ("row_pill", "move_later", |b, a| a == b),
            ("row_pill", "clear", |b, a| {
                let k = |r: usize, c: usize, t: &TableData| {
                    t.cells[&(t.rows[r].row_id.clone(), t.columns[c].column_id.clone())]
                        .text
                        .plain
                        .clone()
                };
                k(1, 0, a).is_empty() && k(1, 1, a).is_empty() && k(0, 0, a) == k(0, 0, b)
            }),
            ("row_pill", "delete", |b, a| {
                a.rows.len() == 1 && a.rows[0] == b.rows[0]
            }),
            ("row_pill", "bg_blue", |_, a| {
                a.rows[1].background_color.is_some()
            }),
            ("col_pill", "insert_before", |b, a| {
                a.columns.len() == 3 && a.columns[0] == b.columns[0] && a.columns[2] == b.columns[1]
            }),
            ("col_pill", "insert_after", |b, a| {
                a.columns.len() == 3 && a.columns[..2] == b.columns[..]
            }),
            ("col_pill", "move_earlier", |b, a| {
                a.columns[0].column_id == b.columns[1].column_id
            }),
            ("col_pill", "move_later", |b, a| a == b),
            ("col_pill", "clear", |b, a| {
                let k = |r: usize, c: usize, t: &TableData| {
                    t.cells[&(t.rows[r].row_id.clone(), t.columns[c].column_id.clone())]
                        .text
                        .plain
                        .clone()
                };
                k(0, 1, a).is_empty() && k(1, 1, a).is_empty() && k(0, 0, a) == k(0, 0, b)
            }),
            ("col_pill", "delete", |b, a| {
                a.columns.len() == 1 && a.columns[0] == b.columns[0]
            }),
            ("col_pill", "bg_blue", |_, a| {
                a.columns[1].background_color.is_some()
            }),
        ];
        let session = open_page(800, PlaygroundOptions::default(), |state| {
            add(home(state), "t", table(&[["a0", "b0"], ["a1", "b1"]]));
        });
        let before = table_data(&session);
        for (pill, item, check) in cases {
            let case = format!("{pill} {item}");
            session.key("escape");
            let (x, y) = cell_center(&session, 1, 1);
            session.pointer(x, y, false);
            let frame = session.settle();
            session.click(&frame, &format!("overlay.table_hover.{pill}"));
            let frame = session.settle();
            assert!(
                frame
                    .elements
                    .contains_key("overlay.table_toolbar.axis_menu"),
                "{case}: the pill opens its menu"
            );
            let band = element(&frame, "overlay.table_toolbar.axis_selection").bounds;
            assert_eq!(
                (band.width, band.height),
                if pill == "row_pill" {
                    (240.0, 36.0)
                } else {
                    (120.0, 72.0)
                }
            );
            let frame = if item == "bg_blue" {
                assert!(
                    !frame
                        .elements
                        .contains_key("overlay.table_toolbar.axis_menu.bg_submenu"),
                    "{case}: bg submenu must be closed initially"
                );
                session.click(&frame, "overlay.table_toolbar.axis_menu.bg_color");
                let sub = session.settle();
                assert!(
                    sub.elements
                        .contains_key("overlay.table_toolbar.axis_menu.bg_submenu"),
                    "{case}: clicking Background color must open bg_submenu"
                );
                assert!(
                    sub.elements
                        .contains_key("overlay.table_toolbar.axis_menu.bg_default.selected"),
                    "{case}: Default must be marked selected initially"
                );
                sub
            } else {
                frame
            };
            session.click(&frame, &format!("overlay.table_toolbar.axis_menu.{item}"));
            let _ = session.settle();
            let after = table_data(&session);
            assert!(check(&before, &after), "{case}: {after:?}");
            if after != before {
                session.undo();
                assert_eq!(table_data(&session), before, "{case}: one undo step");
            }
        }
    }

    #[test]
    fn table_axis_menu_bg_color_submenu_lists_9_colors_with_selection_and_hover() {
        let session = open_page(1000, PlaygroundOptions::default(), |state| {
            add(home(state), "t", table(&[["a0", "b0"], ["a1", "b1"]]));
        });
        let slugs = [
            "default", "blue", "green", "grey", "orange", "purple", "red", "teal", "yellow",
        ];
        for pill in ["col_pill", "row_pill"] {
            let (x, y) = cell_center(&session, 1, 1);
            session.pointer(x, y, false);
            let frame = session.settle();
            session.click(&frame, &format!("overlay.table_hover.{pill}"));
            let frame = session.settle();
            assert!(
                frame
                    .elements
                    .contains_key("overlay.table_toolbar.axis_menu.bg_color"),
                "{pill}: axis menu must show Background color trigger"
            );
            assert!(
                !frame
                    .elements
                    .contains_key("overlay.table_toolbar.axis_menu.bg_blue"),
                "{pill}: inline swatches must not appear before opening submenu"
            );

            // Hovering Background color opens submenu with all 9 rows and Default selected.
            let trigger = element(&frame, "overlay.table_toolbar.axis_menu.bg_color").bounds;
            session.pointer(
                trigger.x + trigger.width * 0.5,
                trigger.y + trigger.height * 0.5,
                false,
            );
            let sub = session.settle();
            assert!(
                sub.elements
                    .contains_key("overlay.table_toolbar.axis_menu.bg_submenu"),
                "{pill}: hovering Background color opens submenu"
            );
            for slug in slugs {
                assert!(
                    sub.elements
                        .contains_key(&format!("overlay.table_toolbar.axis_menu.bg_{slug}")),
                    "{pill}: missing color row {slug}"
                );
            }
            assert!(
                sub.elements
                    .contains_key("overlay.table_toolbar.axis_menu.bg_default.selected"),
                "{pill}: Default must be selected initially"
            );

            // Hovering another action row closes submenu.
            let other = element(&sub, "overlay.table_toolbar.axis_menu.insert_before").bounds;
            session.pointer(
                other.x + other.width * 0.5,
                other.y + other.height * 0.5,
                false,
            );
            let closed = session.settle();
            assert!(
                !closed
                    .elements
                    .contains_key("overlay.table_toolbar.axis_menu.bg_submenu"),
                "{pill}: hovering another row closes bg submenu"
            );

            // Clicking Background color opens submenu; real two-frame MouseDown -> settle -> MouseUp
            // on bg_blue keeps submenu alive on MouseDown and applies Blue on MouseUp!
            session.click(&closed, "overlay.table_toolbar.axis_menu.bg_color");
            let sub2 = session.settle();
            let blue_bounds = element(&sub2, "overlay.table_toolbar.axis_menu.bg_blue").bounds;
            let bx = blue_bounds.x + blue_bounds.width * 0.5;
            let by = blue_bounds.y + blue_bounds.height * 0.5;
            session
                .headless
                .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: ui::point(ui::px(bx), ui::px(by)),
                    pressed_button: None,
                    modifiers: ui::Modifiers::none(),
                }));
            session
                .headless
                .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                    button: ui::MouseButton::Left,
                    position: ui::point(ui::px(bx), ui::px(by)),
                    modifiers: ui::Modifiers::none(),
                    click_count: 1,
                    first_mouse: false,
                }));
            let mid = session.settle();
            assert!(
                mid.elements.contains_key("overlay.table_toolbar.axis_menu")
                    && mid
                        .elements
                        .contains_key("overlay.table_toolbar.axis_menu.bg_submenu"),
                "{pill}: MouseDown on bg_blue must NOT dismiss axis_menu or bg_submenu"
            );
            session
                .headless
                .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                    button: ui::MouseButton::Left,
                    position: ui::point(ui::px(bx), ui::px(by)),
                    modifiers: ui::Modifiers::none(),
                    click_count: 1,
                }));
            let _ = session.settle();
            let colored = table_data(&session);
            let is_blue = if pill == "row_pill" {
                colored.rows[1].background_color.as_deref()
                    == Some("var(--affine-v2-table-headerBackground-blue)")
            } else {
                colored.columns[1].background_color.as_deref()
                    == Some("var(--affine-v2-table-headerBackground-blue)")
            };
            assert!(is_blue, "{pill}: two-frame click on bg_blue must set Blue");

            // Reopen menu: Clear row/column style appears now; opening submenu shows Blue selected.
            let (x, y) = cell_center(&session, 1, 1);
            session.pointer(x, y, false);
            let f2 = session.settle();
            session.click(&f2, &format!("overlay.table_hover.{pill}"));
            let f2 = session.settle();
            assert!(
                f2.elements
                    .contains_key("overlay.table_toolbar.axis_menu.clear_style"),
                "{pill}: Clear style row must appear when background color is set"
            );
            session.click(&f2, "overlay.table_toolbar.axis_menu.bg_color");
            let sub3 = session.settle();
            assert!(
                sub3.elements
                    .contains_key("overlay.table_toolbar.axis_menu.bg_blue.selected"),
                "{pill}: Blue must be marked selected after picking Blue"
            );
            assert!(
                !sub3
                    .elements
                    .contains_key("overlay.table_toolbar.axis_menu.bg_default.selected"),
                "{pill}: Default must not be selected when Blue is active"
            );

            // Pressing Escape while bg_submenu is open closes BOTH axis_menu and bg_submenu.
            session.key("escape");
            let escaped = session.settle();
            assert!(
                !escaped
                    .elements
                    .contains_key("overlay.table_toolbar.axis_menu")
                    && !escaped
                        .elements
                        .contains_key("overlay.table_toolbar.axis_menu.bg_submenu"),
                "{pill}: Escape must close both axis_menu and bg_submenu"
            );

            // Reopen and click Clear column/row style -> clears color in one undo step.
            let (x, y) = cell_center(&session, 1, 1);
            session.pointer(x, y, false);
            let f3 = session.settle();
            session.click(&f3, &format!("overlay.table_hover.{pill}"));
            let f3 = session.settle();
            session.click(&f3, "overlay.table_toolbar.axis_menu.clear_style");
            let _ = session.settle();
            let after = table_data(&session);
            let cleared = if pill == "row_pill" {
                after.rows[1].background_color.is_none()
            } else {
                after.columns[1].background_color.is_none()
            };
            assert!(
                cleared,
                "{pill}: Clear style row must clear background color"
            );
            session.undo();
            let undone = table_data(&session);
            let restored = if pill == "row_pill" {
                undone.rows[1].background_color.is_some()
            } else {
                undone.columns[1].background_color.is_some()
            };
            assert!(restored, "{pill}: Undo restores color after Clear style");
            session.undo();
            let _ = session.settle();
        }
    }

    fn table_cell_pt(session: &Session, row: usize, col: usize) -> (f32, f32) {
        let data = table_data(session);
        let (rid, cid) = (&data.rows[row].row_id, &data.columns[col].column_id);
        session.view(|v, _| {
            let layout = v.flow_layout().unwrap();
            let block = layout.block("t").unwrap();
            let hit = block
                .body
                .table_cells
                .iter()
                .find(|c| &c.row_id == rid && &c.column_id == cid)
                .unwrap();
            let geom = v.current_page_geometry(v.window_size.0);
            (
                geom.column_x + block.x + hit.rect.x + hit.rect.w * 0.5,
                v.topbar_height() + block.y + hit.rect.y + hit.rect.h * 0.5 - v.scroll_y,
            )
        })
    }

    #[test]
    fn table_axis_bg_submenu_falls_back_inline_in_short_and_narrow_viewports() {
        // 1. Short viewport (800x240): inline fallback inside scroll clip reaches Yellow.
        let short = open_at(800, 240, PlaygroundOptions::default(), |state| {
            add(home(state), "t", table(&[["a0", "b0"], ["a1", "b1"]]));
        });
        let (x, y) = table_cell_pt(&short, 0, 0);
        short.pointer(x, y, false);
        let f = short.settle();
        short.click(&f, "overlay.table_hover.col_pill");
        let f = short.settle();
        short.click(&f, "overlay.table_toolbar.axis_menu.bg_color");
        let expanded = short.settle();
        assert!(
            !expanded
                .elements
                .contains_key("overlay.table_toolbar.axis_menu.bg_submenu"),
            "short viewport must expand bg rows inline inside axis_menu scroll clip"
        );
        assert!(
            expanded
                .elements
                .contains_key("overlay.table_toolbar.axis_menu.bg_yellow"),
            "Yellow row must be present in inline expansion"
        );
        let menu_b = element(&expanded, "overlay.table_toolbar.axis_menu").bounds;
        let mut scrolled = expanded;
        for _ in 0..24 {
            let yb = element(&scrolled, "overlay.table_toolbar.axis_menu.bg_yellow").bounds;
            let yc = yb.y + yb.height * 0.5;
            if yc >= menu_b.y + 8.0 && yc <= menu_b.y + menu_b.height - 8.0 {
                break;
            }
            short
                .headless
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: ui::point(
                        ui::px(menu_b.x + menu_b.width * 0.5),
                        ui::px(menu_b.y + menu_b.height * 0.5),
                    ),
                    delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(-24.0))),
                    modifiers: ui::Modifiers::none(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            scrolled = short.settle();
        }
        let yb = element(&scrolled, "overlay.table_toolbar.axis_menu.bg_yellow").bounds;
        assert!(
            yb.y + yb.height * 0.5 >= menu_b.y
                && yb.y + yb.height * 0.5 <= menu_b.y + menu_b.height,
            "bg_yellow ({yb:?}) must scroll into axis_menu ({menu_b:?})"
        );
        short.click(&scrolled, "overlay.table_toolbar.axis_menu.bg_yellow");
        let _ = short.settle();
        assert_eq!(
            table_data(&short).columns[0].background_color.as_deref(),
            Some("var(--affine-v2-table-headerBackground-yellow)"),
            "scrolling inline bg list in 800x240 short viewport must allow selecting Yellow"
        );

        // 2. Narrow desktop viewport (360x600): inline fallback never covers bg_color trigger.
        let narrow = open_at(
            360,
            600,
            PlaygroundOptions {
                hide_chrome: true,
                form_factor: FormFactor::Desktop,
                ..Default::default()
            },
            |state| {
                add(home(state), "t", table(&[["a0", "b0"], ["a1", "b1"]]));
            },
        );
        let (x, y) = table_cell_pt(&narrow, 0, 0);
        narrow.pointer(x, y, false);
        let f = narrow.settle();
        narrow.click(&f, "overlay.table_hover.col_pill");
        let f = narrow.settle();
        narrow.click(&f, "overlay.table_toolbar.axis_menu.bg_color");
        let expanded = narrow.settle();
        assert!(
            !expanded
                .elements
                .contains_key("overlay.table_toolbar.axis_menu.bg_submenu"),
            "narrow desktop window must expand bg rows inline instead of covering trigger"
        );
        let trig = element(&expanded, "overlay.table_toolbar.axis_menu.bg_color").bounds;
        let blue = element(&expanded, "overlay.table_toolbar.axis_menu.bg_blue").bounds;
        assert!(
            blue.y >= trig.y + trig.height - 0.5,
            "inline bg_blue row must sit below bg_color trigger, never covering it"
        );
    }

    #[test]
    fn table_axis_inline_bg_expansion_clamps_remaining_viewport_height() {
        let mid = open_at(
            360,
            600,
            PlaygroundOptions {
                hide_chrome: true,
                form_factor: FormFactor::Desktop,
                ..Default::default()
            },
            |state| {
                let page = home(state);
                for i in 0..4 {
                    add(page, &format!("p{i}"), paragraph("filler paragraph line"));
                }
                add(page, "t", table(&[["a0", "b0"], ["a1", "b1"]]));
            },
        );
        let scroll_item_into_view = |session: &Session, mut frame: ui::FrameSnapshot, id: &str| {
            let menu_b = element(&frame, "overlay.table_toolbar.axis_menu").bounds;
            assert!(
                menu_b.y >= 240.0 && menu_b.y + menu_b.height <= 600.0,
                "mid-lower table axis menu ({menu_b:?}) must stay clamped inside [0, 600]"
            );
            for _ in 0..32 {
                let item_b = element(&frame, id).bounds;
                let top_lim = menu_b.y.max(0.0) + 2.0;
                let bot_lim = (menu_b.y + menu_b.height).min(600.0) - 2.0;
                if item_b.y >= top_lim && item_b.y + item_b.height <= bot_lim {
                    return (frame, menu_b);
                }
                session
                    .headless
                    .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                        position: ui::point(
                            ui::px(menu_b.x + menu_b.width * 0.5),
                            ui::px(menu_b.y + menu_b.height * 0.5),
                        ),
                        delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(-24.0))),
                        modifiers: ui::Modifiers::none(),
                        touch_phase: ui::TouchPhase::Moved,
                        source: ui::ScrollSource::Pointer,
                    }));
                frame = session.settle();
            }
            (frame, menu_b)
        };

        // 1. Open col_pill -> expand bg_color -> scroll bg_yellow into menu_bounds ∩ [0, 600] & click.
        let (x, y) = table_cell_pt(&mid, 0, 0);
        mid.pointer(x, y, false);
        let f = mid.settle();
        mid.click(&f, "overlay.table_hover.col_pill");
        let f = mid.settle();
        mid.click(&f, "overlay.table_toolbar.axis_menu.bg_color");
        let expanded = mid.settle();
        let (scrolled, menu_b) =
            scroll_item_into_view(&mid, expanded, "overlay.table_toolbar.axis_menu.bg_yellow");
        let yb = element(&scrolled, "overlay.table_toolbar.axis_menu.bg_yellow").bounds;
        assert!(
            yb.y >= menu_b.y.max(0.0) && yb.y + yb.height <= (menu_b.y + menu_b.height).min(600.0),
            "bg_yellow ({yb:?}) must be inside menu_bounds ∩ [0, 600] ({menu_b:?})"
        );
        mid.click(&scrolled, "overlay.table_toolbar.axis_menu.bg_yellow");
        let _ = mid.settle();
        assert_eq!(
            table_data(&mid).columns[0].background_color.as_deref(),
            Some("var(--affine-v2-table-headerBackground-yellow)"),
            "clicking scrolled bg_yellow must apply yellow background"
        );

        // 2. Reopen col_pill -> expand bg_color -> scroll delete into menu_bounds ∩ [0, 600] & click.
        let (x, y) = table_cell_pt(&mid, 0, 0);
        mid.pointer(x, y, false);
        let f = mid.settle();
        mid.click(&f, "overlay.table_hover.col_pill");
        let f = mid.settle();
        mid.click(&f, "overlay.table_toolbar.axis_menu.bg_color");
        let expanded = mid.settle();
        let (scrolled, menu_b) =
            scroll_item_into_view(&mid, expanded, "overlay.table_toolbar.axis_menu.delete");
        let db = element(&scrolled, "overlay.table_toolbar.axis_menu.delete").bounds;
        assert!(
            db.y >= menu_b.y.max(0.0) && db.y + db.height <= (menu_b.y + menu_b.height).min(600.0),
            "delete ({db:?}) must be inside menu_bounds ∩ [0, 600] ({menu_b:?})"
        );
        mid.click(&scrolled, "overlay.table_toolbar.axis_menu.delete");
        let _ = mid.settle();
        assert_eq!(
            table_data(&mid).columns.len(),
            1,
            "clicking scrolled delete must delete the column"
        );
    }

    #[test]
    fn block_toolbar_dropdowns_hide_tooltips_and_rows_act_on_real_clicks() {
        let png = tiny_png();
        let session = open_page(800, PlaygroundOptions::default(), move |state| {
            state.blobs.insert("blob-img".into(), png.into());
            let page = home(state);
            add(
                page,
                "bm",
                BlockSpec::Bookmark {
                    url: "https://affine.pro".into(),
                    title: Some("AFFiNE".into()),
                    description: None,
                },
            );
            add(
                page,
                "e-linked",
                BlockSpec::EmbedLinkedDoc {
                    page_id: "doc-a".into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
            );
            add(
                page,
                "e-ext",
                BlockSpec::ExternalEmbed {
                    kind: ExternalEmbedKind::Youtube,
                    url: "https://www.youtube.com/watch?v=abc".into(),
                    title: Some("Clip".into()),
                    description: None,
                    html: None,
                    caption: String::new(),
                },
            );
            add(
                page,
                "img",
                BlockSpec::Image {
                    source_id: "blob-img".into(),
                    caption: String::new(),
                    width: 240.0,
                    height: 160.0,
                    xywh: None,
                },
            );
        });
        // (block, toolbar button, dropdown, row)
        let cases = [
            (
                "bm",
                "bookmark_toolbar.card",
                "bookmark_toolbar.view_menu",
                "bookmark_toolbar.view.inline",
            ),
            (
                "bm",
                "bookmark_toolbar.style",
                "bookmark_toolbar.style_menu",
                "bookmark_toolbar.style.list",
            ),
            (
                "bm",
                "bookmark_toolbar.more",
                "bookmark_toolbar.more_menu",
                "bookmark_toolbar.duplicate",
            ),
            (
                "e-linked",
                "embed_toolbar.view",
                "embed_toolbar.view_menu",
                "embed_toolbar.view.embed",
            ),
            (
                "e-linked",
                "embed_toolbar.style",
                "embed_toolbar.style_menu",
                "embed_toolbar.style.list",
            ),
            (
                "e-linked",
                "embed_toolbar.more",
                "embed_toolbar.more_menu",
                "embed_toolbar.more.duplicate",
            ),
            (
                "e-ext",
                "embed_toolbar.view",
                "embed_toolbar.view_menu",
                "embed_toolbar.view.card",
            ),
            (
                "e-ext",
                "embed_toolbar.more",
                "embed_toolbar.more_menu",
                "embed_toolbar.more.duplicate",
            ),
            (
                "img",
                "image_toolbar.more",
                "image_toolbar.more_menu",
                "image_toolbar.duplicate",
            ),
        ];
        let before = session.node("n").unwrap().children;
        for (block, button, menu, row) in cases {
            let (button, menu, row) = (
                format!("overlay.{button}"),
                format!("overlay.{menu}"),
                format!("overlay.{row}"),
            );
            session.overlay(OverlayEvent::SelectBlock(block.into()));
            let frame = session.settle();
            session.click(&frame, &button);
            let frame = session.settle();
            assert!(frame.elements.contains_key(&menu), "{button} opens {menu}");
            let (bx, by) = center(&frame, &button);
            session.pointer(bx, by + 1.0, false);
            let frame = session.settle();
            assert!(
                !frame.elements.contains_key("overlay.toolbar_tooltip"),
                "{button}: no tooltip beside {menu}"
            );
            session.click(&frame, &row);
            let frame = session.settle();
            assert!(!frame.elements.contains_key(&menu), "{row} closes {menu}");
            assert_ne!(
                session.node("n").unwrap().children,
                before,
                "{row} edits the page"
            );
            session.undo();
            assert_eq!(
                session.node("n").unwrap().children,
                before,
                "{row}: one undo step"
            );
        }
    }

    #[test]
    fn column_resize_handle_of_a_hovered_table_focuses_that_table() {
        let session = open_page(800, PlaygroundOptions::default(), |state| {
            add(home(state), "t", table(&[["a0", "b0"], ["a1", "b1"]]));
        });
        let card = session.view(|v, _| {
            let layout = v.flow_layout().unwrap();
            let block = layout.block("t").unwrap();
            let geom = v.current_page_geometry(1280.0);
            (
                geom.column_x + block.x + 20.0,
                crate::TOPBAR_HEIGHT + block.y + 12.0,
            )
        });
        session.pointer(card.0, card.1, false);
        let frame = session.settle();
        let (_, handle) = frame
            .elements
            .iter()
            .find(|(id, _)| id.starts_with("overlay.table_col_resize."))
            .expect("hovering a table shows its column resize handles");
        let (x, y) = (
            handle.bounds.x + handle.bounds.width * 0.5,
            handle.bounds.y + handle.bounds.height * 0.5,
        );
        session
            .headless
            .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(x), ui::px(y)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        session.platform.run_until_parked();
        let (focused, dragging) = session.view(|v, _| {
            (
                v.table_cell.as_ref().map(|c| c.block_id.clone()),
                v.table_cell
                    .as_ref()
                    .is_some_and(|c| c.col_resize_drag.is_some()),
            )
        });
        assert_eq!(focused.as_deref(), Some("t"));
        assert!(dragging);
    }

    #[test]
    fn read_only_linked_doc_card_opens_its_page_on_a_single_click() {
        let options = PlaygroundOptions {
            page_readonly: true,
            ..PlaygroundOptions::default()
        };
        let session = open_page(800, options, |state| {
            state.workspace.create_page("doc-a", "Target", 2).unwrap();
            add(
                home(state),
                "e-linked",
                BlockSpec::EmbedLinkedDoc {
                    page_id: "doc-a".into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
            );
        });
        let frame = session.settle();
        session.click(&frame, "page.block.e-linked.embed_card");
        let _ = session.settle();
        assert_eq!(
            session
                .view(|v, _| v.last_opened_embed_doc.clone())
                .as_deref(),
            Some("doc-a")
        );
    }

    #[test]
    fn highlight_dropdown_starts_at_its_button_scrolls_to_the_last_row_and_clips_row_hits() {
        let session = open_page(420, PlaygroundOptions::default(), |state| {
            add(home(state), "p1", paragraph("Hello world"));
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: "p1".into(),
            start_utf16: 0,
            end_utf16: 5,
        })));
        let _ = session.settle();
        session.overlay(OverlayEvent::Format(FormatAction::Highlight));
        let frame = session.settle();
        let button = element(&frame, "overlay.format_toolbar.highlight").bounds;
        let menu = element(&frame, "overlay.format_toolbar.highlight_menu").bounds;
        assert_eq!(
            menu.x, button.x,
            "the menu starts at the left edge of `A ▾`"
        );
        assert!(
            menu.y + menu.height <= 420.0,
            "the menu stays inside the window"
        );
        let last = "overlay.format_toolbar.highlight.background.grey";
        assert!(
            frame
                .elements
                .get(last)
                .is_none_or(|row| row.bounds.y + row.bounds.height > menu.y + menu.height),
            "the last row starts below the fold"
        );

        session.overlay(OverlayEvent::HighlightMenuScroll(-2_000.0));
        let frame = session.settle();
        let menu = element(&frame, "overlay.format_toolbar.highlight_menu").bounds;
        let row = element(&frame, last).bounds;
        assert!(
            row.y >= menu.y && row.y + row.height <= menu.y + menu.height,
            "scrolling reveals `{last}` inside the menu"
        );

        // The rows scrolled out above the menu take no clicks.
        let written = session.written();
        session
            .headless
            .simulate_click(ui::point(ui::px(menu.x + 40.0), ui::px(menu.y - 2.0)));
        session.platform.run_until_parked();
        let _ = session.settle();
        assert_eq!(
            session.written(),
            written,
            "no color applied outside the menu"
        );
    }

    #[test]
    fn reopened_table_bars_and_axis_menus_insert_without_overwriting_cell_text() {
        let open_with_state = |state: DocState| -> Session {
            let s = open_with_options(1280, 800, PlaygroundOptions::default());
            s.app.update(|cx| {
                s.window
                    .update(cx, |v, _, cx| v.set_document(state, cx))
                    .unwrap();
            });
            let _ = s.settle();
            s
        };

        // 1. First session with fixed client_id=17: add a row via bottom add bar and write "kept".
        let mut initial = DocState::new("reopen-table-p0", 17).unwrap();
        initial
            .workspace
            .create_page(HOME_PAGE_ID, "Table Reopen", 1)
            .unwrap();
        {
            let page = initial.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Table Reopen".into(),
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
                None,
                2,
            )
            .unwrap();
            page.add_block("t", table(&[["a0", "b0"]]), Some("note"), None, 3)
                .unwrap();
        }

        let s1 = open_with_state(initial);
        let click_bar = |session: &Session, bar_id: &str| {
            let (cx_pt, cy_pt) = table_edge(session, bar_id);
            session.pointer(cx_pt, cy_pt, false);
            let frame = session.settle();
            let (bx, by) = center(&frame, bar_id);
            session.pointer(bx, by, false);
            let _ = session.frame();
            session.press(bx, by, 1);
            session.release(bx, by);
            let _ = session.settle();
        };

        click_bar(&s1, "overlay.table_hover.add_row");
        let after_first = table_data(&s1);
        assert_eq!(after_first.rows.len(), 2);
        let added_row_id = after_first.rows[1].row_id.clone();
        let first_col_id = after_first.columns[0].column_id.clone();
        let (rx, ry) = cell_center(&s1, 1, 0);
        s1.press(rx, ry, 1);
        s1.release(rx, ry);
        let _ = s1.settle();
        s1.type_text("kept");
        let _ = s1.settle();
        assert_eq!(
            table_data(&s1).cells[&(added_row_id.clone(), first_col_id.clone())]
                .text
                .plain,
            "kept"
        );

        // Reopen a brand-new PlaygroundView on the SAME document and awareness client (client_id=17),
        // resetting view-local `id_counter` back to 0.
        let reopened_state = s1.view(|v, _| {
            std::mem::replace(
                &mut v.state,
                DocState::new("reopen-table-placeholder", 99).unwrap(),
            )
        });

        let s2 = open_with_state(reopened_state);
        let before_second = table_data(&s2);
        assert_eq!(before_second.rows.len(), 2);
        assert_eq!(
            before_second.cells[&(added_row_id.clone(), first_col_id.clone())]
                .text
                .plain,
            "kept"
        );

        // 2. Reopened view clicks bottom add_row, right add_col, and corner add_corner:
        //    each must allocate fresh unoccupied axis IDs and preserve "kept".
        for (bar, want_dims) in [
            ("overlay.table_hover.add_row", (3, 2)),
            ("overlay.table_hover.add_col", (3, 3)),
            ("overlay.table_hover.add_corner", (4, 4)),
        ] {
            click_bar(&s2, bar);
            let cur = table_data(&s2);
            assert_eq!(
                (cur.rows.len(), cur.columns.len()),
                want_dims,
                "{bar} on reopened view must append without colliding"
            );
            assert_eq!(
                cur.cells[&(added_row_id.clone(), first_col_id.clone())]
                    .text
                    .plain,
                "kept",
                "{bar} on reopened view must never overwrite existing cell content"
            );
        }

        let state =
            s2.view(|v, _| std::mem::replace(&mut v.state, DocState::new("closed", 99).unwrap()));
        let s3 = open_with_state(state);
        for (pill, action, dims) in [
            ("row_pill", "insert_before", (5, 4)),
            ("col_pill", "insert_after", (5, 5)),
            ("row_pill", "insert_after", (6, 5)),
            ("col_pill", "insert_before", (6, 6)),
        ] {
            s3.key("escape");
            let (x, y) = cell_center(&s3, 0, 0);
            s3.pointer(x, y, false);
            s3.click(&s3.settle(), &format!("overlay.table_hover.{pill}"));
            s3.click(
                &s3.settle(),
                &format!("overlay.table_toolbar.axis_menu.{action}"),
            );
            let _ = s3.settle();
            let cur = table_data(&s3);
            assert_eq!((cur.rows.len(), cur.columns.len()), dims);
            assert_eq!(
                cur.cells[&(added_row_id.clone(), first_col_id.clone())]
                    .text
                    .plain,
                "kept"
            );
        }
    }

    fn insert_reference_paragraph(
        page: &mut PageDocSession,
        id: &str,
        target_id: &str,
        mode: Option<&str>,
        block_ids: &[&str],
        element_ids: &[&str],
    ) {
        add(page, id, paragraph(" "));
        let mut params = y_octo::AHashMap::default();
        if let Some(m) = mode {
            params.insert("mode".to_string(), Any::String(m.to_string()));
        }
        if !block_ids.is_empty() {
            params.insert(
                "blockIds".to_string(),
                Any::Array(
                    block_ids
                        .iter()
                        .map(|b| Any::String((*b).to_string()))
                        .collect(),
                ),
            );
        }
        if !element_ids.is_empty() {
            params.insert(
                "elementIds".to_string(),
                Any::Array(
                    element_ids
                        .iter()
                        .map(|e| Any::String((*e).to_string()))
                        .collect(),
                ),
            );
        }
        let mut ref_obj = y_octo::AHashMap::default();
        ref_obj.insert("type".to_string(), Any::String("LinkedPage".into()));
        ref_obj.insert("pageId".to_string(), Any::String(target_id.to_string()));
        if !params.is_empty() {
            ref_obj.insert("params".to_string(), Any::Object(Box::new(params)));
        }
        page.format_text(
            id,
            "prop:text",
            0,
            1,
            y_octo::TextAttributes::from([(
                "reference".to_string(),
                Any::Object(Box::new(ref_obj)),
            )]),
            10,
        )
        .unwrap();
    }

    fn seed_open_menu_state(state: &mut DocState) {
        state
            .workspace
            .create_page("doc-target", "Target", 2)
            .unwrap();
        let target = state.workspace.page_mut("doc-target").unwrap();
        target
            .add_block(
                "t-root",
                BlockSpec::Page {
                    title: "Target".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        let page = home(state);
        insert_reference_paragraph(page, "p-self", HOME_PAGE_ID, None, &[], &[]);
        insert_reference_paragraph(
            page,
            "p-ref",
            "doc-target",
            Some("edgeless"),
            &["b-1"],
            &["el-1"],
        );
        // Same paragraph containing two chips to HOME_PAGE_ID: first `edgeless` (utf16=0),
        // second default `page` (utf16=2). Used to verify `utf16_offset` discrimination.
        add(
            page,
            "p-multi-self",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "   ".into(),
            },
        );
        for (offset, mode) in [(0u64, Some("edgeless")), (2u64, None)] {
            let mut ref_obj = y_octo::AHashMap::default();
            ref_obj.insert("type".to_string(), Any::String("LinkedPage".into()));
            ref_obj.insert("pageId".to_string(), Any::String(HOME_PAGE_ID.into()));
            if let Some(m) = mode {
                let mut params = y_octo::AHashMap::default();
                params.insert("mode".to_string(), Any::String(m.into()));
                ref_obj.insert("params".to_string(), Any::Object(Box::new(params)));
            }
            page.format_text(
                "p-multi-self",
                "prop:text",
                offset,
                1,
                y_octo::TextAttributes::from([(
                    "reference".to_string(),
                    Any::Object(Box::new(ref_obj)),
                )]),
                11,
            )
            .unwrap();
        }
        add(
            page,
            "e-self",
            BlockSpec::EmbedLinkedDoc {
                page_id: HOME_PAGE_ID.into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
        );
        add(
            page,
            "e-linked",
            BlockSpec::EmbedLinkedDoc {
                page_id: "doc-target".into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
        );
        page.set_block_prop(
            "e-linked",
            "prop:params",
            SessionValue::Any(Any::Object(Box::new(
                [
                    ("mode".to_string(), Any::String("edgeless".into())),
                    (
                        "blockIds".to_string(),
                        Any::Array(vec![Any::String("b-2".into())]),
                    ),
                ]
                .into_iter()
                .collect(),
            ))),
            12,
        )
        .unwrap();
        add(
            page,
            "e-synced",
            BlockSpec::EmbedSyncedDoc {
                page_id: "doc-target".into(),
                caption: String::new(),
            },
        );
    }

    #[test]
    fn reference_open_dropdown_dispatches_all_desktop_modes_and_respects_self_ref_and_escape() {
        let recorded: Rc<RefCell<Vec<OpenDocRequest>>> = Rc::default();
        let session = open_page(800, PlaygroundOptions::default(), seed_open_menu_state);
        let sink = recorded.clone();
        session.view(|v, cx| {
            v.set_open_doc_handler(move |req, _, _| {
                sink.borrow_mut().push(req);
            });
            cx.notify();
        });
        let _ = session.settle();

        // 1. Self-reference disables both left `Open` and dropdown `Open this doc`,
        //    and `Escape` closes only the dropdown first.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-self", 0,
        ))));
        let frame = session.settle();
        assert!(frame.elements.contains_key("overlay.link_popup.open_doc"));
        assert!(frame.elements.contains_key("overlay.link_popup.open_menu"));
        session.click(&frame, "overlay.link_popup.open_doc");
        let _ = session.settle();
        assert!(
            recorded.borrow().is_empty(),
            "disabled self-ref split `Open` button must not fire callback"
        );
        session.click(&frame, "overlay.link_popup.open_menu");
        let open_frame = session.settle();
        assert!(
            open_frame
                .elements
                .contains_key("overlay.link_popup.open_menu_panel")
        );
        assert!(
            open_frame
                .elements
                .contains_key("overlay.link_popup.open_menu.active_view")
        );
        session.click(&open_frame, "overlay.link_popup.open_menu.active_view");
        let _ = session.settle();
        assert!(
            recorded.borrow().is_empty(),
            "disabled self-ref `Open this doc` must not fire callback"
        );
        session.key("escape");
        let after_first_esc = session.settle();
        assert!(
            !after_first_esc
                .elements
                .contains_key("overlay.link_popup.open_menu_panel"),
            "first Escape must close only the Open dropdown"
        );
        assert!(after_first_esc.elements.contains_key("overlay.link_popup"));

        // 1b. Same paragraph with two HOME_PAGE_ID chips (`utf16=0` edgeless vs `utf16=2` page):
        //     `utf16_offset` selects exact chip mode so cross-mode self-ref (`edgeless`) is enabled
        //     while same-mode self-ref (`page`) is disabled.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-multi-self",
            0,
        ))));
        let cross_mode_bar = session.settle();
        session.click(&cross_mode_bar, "overlay.link_popup.open_doc");
        let _ = session.settle();
        let req = recorded
            .borrow_mut()
            .pop()
            .expect("cross-mode self-ref Open should fire");
        assert_eq!(req.doc_id, HOME_PAGE_ID);
        assert_eq!(req.mode, Some(crate::directory::EditorDocMode::Edgeless));
        assert_eq!(req.open_mode, ReferenceOpenMode::ActiveView);

        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-multi-self",
            2,
        ))));
        let same_mode_bar = session.settle();
        session.click(&same_mode_bar, "overlay.link_popup.open_doc");
        let _ = session.settle();
        assert!(
            recorded.borrow().is_empty(),
            "second chip at utf16=2 without mode must stay disabled as same-doc"
        );

        // 2. Left `Open` half of split button directly opens cross-doc target in ActiveView.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-ref", 0,
        ))));
        let direct_bar = session.settle();
        session.click(&direct_bar, "overlay.link_popup.open_doc");
        let _ = session.settle();
        let req = recorded
            .borrow_mut()
            .pop()
            .expect("split left Open fires ActiveView directly");
        assert_eq!(req.doc_id, "doc-target");
        assert_eq!(req.mode, Some(crate::directory::EditorDocMode::Edgeless));
        assert_eq!(req.block_ids, vec!["b-1"]);
        assert_eq!(req.element_ids, vec!["el-1"]);
        assert_eq!(req.open_mode, ReferenceOpenMode::ActiveView);

        // 3. Dropdown menu items dispatch all 4 modes with full params.
        for (item_id, expected_mode) in [
            (
                "overlay.link_popup.open_menu.active_view",
                ReferenceOpenMode::ActiveView,
            ),
            (
                "overlay.link_popup.open_menu.new_tab",
                ReferenceOpenMode::NewTab,
            ),
            (
                "overlay.link_popup.open_menu.split_view",
                ReferenceOpenMode::SplitView,
            ),
            (
                "overlay.link_popup.open_menu.center_peek",
                ReferenceOpenMode::CenterPeek,
            ),
        ] {
            session.overlay(OverlayEvent::SetSelection(None));
            let _ = session.settle();
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                "p-ref", 0,
            ))));
            let bar = session.settle();
            session.click(&bar, "overlay.link_popup.open_menu");
            let menu = session.settle();
            session.click(&menu, item_id);
            let _ = session.settle();
            let req = recorded.borrow_mut().pop().expect("open request fired");
            assert_eq!(req.doc_id, "doc-target");
            assert_eq!(req.mode, Some(crate::directory::EditorDocMode::Edgeless));
            assert_eq!(req.block_ids, vec!["b-1"]);
            assert_eq!(req.element_ids, vec!["el-1"]);
            assert_eq!(req.open_mode, expected_mode);
        }

        // 3. Narrow (< 640px) desktop hides Split View and clamps dropdown inside short viewport.
        let narrow = open_at(500, 240, PlaygroundOptions::default(), seed_open_menu_state);
        narrow.view(|v, cx| {
            v.set_open_doc_handler(move |_, _, _| {});
            cx.notify();
        });
        narrow.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-ref", 0,
        ))));
        let narrow_bar = narrow.settle();
        narrow.click(&narrow_bar, "overlay.link_popup.open_menu");
        let narrow_menu = narrow.settle();
        assert!(
            narrow_menu
                .elements
                .contains_key("overlay.link_popup.open_menu.active_view")
        );
        assert!(
            narrow_menu
                .elements
                .contains_key("overlay.link_popup.open_menu.new_tab")
        );
        assert!(
            !narrow_menu
                .elements
                .contains_key("overlay.link_popup.open_menu.split_view")
        );
        assert!(
            narrow_menu
                .elements
                .contains_key("overlay.link_popup.open_menu.center_peek")
        );
        let panel_b = element(&narrow_menu, "overlay.link_popup.open_menu_panel").bounds;
        assert!(panel_b.y >= 0.0 && panel_b.y + panel_b.height <= 240.0);
        assert!(panel_b.x >= 0.0 && panel_b.x + panel_b.width <= 500.0);
    }

    #[test]
    fn embed_toolbar_open_dropdown_dispatches_modes_and_mobile_hides_desktop_items() {
        let recorded: Rc<RefCell<Vec<OpenDocRequest>>> = Rc::default();
        let session = open_page(800, PlaygroundOptions::default(), seed_open_menu_state);
        let sink = recorded.clone();
        session.view(|v, cx| {
            v.set_open_doc_handler(move |req, _, _| {
                sink.borrow_mut().push(req);
            });
            cx.notify();
        });
        let _ = session.settle();

        // Self-ref EmbedLinkedDoc disables both left `Open` and dropdown `Open this doc`.
        session.overlay(OverlayEvent::SelectBlock("e-self".into()));
        let self_bar = session.settle();
        assert!(self_bar.elements.contains_key("overlay.embed_toolbar.open"));
        assert!(
            self_bar
                .elements
                .contains_key("overlay.embed_toolbar.open_menu_trigger")
        );
        session.click(&self_bar, "overlay.embed_toolbar.open");
        let _ = session.settle();
        assert!(recorded.borrow().is_empty());
        session.click(&self_bar, "overlay.embed_toolbar.open_menu_trigger");
        let self_menu = session.settle();
        session.click(&self_menu, "overlay.embed_toolbar.open_menu.active_view");
        let _ = session.settle();
        assert!(recorded.borrow().is_empty());
        session.key("escape");
        let after_esc = session.settle();
        assert!(
            !after_esc
                .elements
                .contains_key("overlay.embed_toolbar.open_menu")
        );

        // Both EmbedLinkedDoc and Page EmbedSyncedDoc split left `Open` directly fires ActiveView,
        // and right `▾` chevron menu dispatches all 4 modes.
        for block_id in ["e-linked", "e-synced"] {
            session.overlay(OverlayEvent::SelectBlock(block_id.into()));
            let bar = session.settle();
            session.click(&bar, "overlay.embed_toolbar.open");
            let _ = session.settle();
            let req = recorded
                .borrow_mut()
                .pop()
                .expect("embed left Open fires ActiveView");
            assert_eq!(req.doc_id, "doc-target");
            assert_eq!(req.open_mode, ReferenceOpenMode::ActiveView);

            for (item_id, expected_mode) in [
                (
                    "overlay.embed_toolbar.open_menu.active_view",
                    ReferenceOpenMode::ActiveView,
                ),
                (
                    "overlay.embed_toolbar.open_menu.new_tab",
                    ReferenceOpenMode::NewTab,
                ),
                (
                    "overlay.embed_toolbar.open_menu.split_view",
                    ReferenceOpenMode::SplitView,
                ),
                (
                    "overlay.embed_toolbar.open_menu.center_peek",
                    ReferenceOpenMode::CenterPeek,
                ),
            ] {
                session.overlay(OverlayEvent::SelectBlock(block_id.into()));
                let bar = session.settle();
                session.click(&bar, "overlay.embed_toolbar.open_menu_trigger");
                let menu = session.settle();
                session.click(&menu, item_id);
                let _ = session.settle();
                let req = recorded.borrow_mut().pop().expect("embed open request");
                assert_eq!(req.doc_id, "doc-target");
                assert_eq!(req.open_mode, expected_mode);
                if block_id == "e-linked" {
                    assert_eq!(req.mode, Some(crate::directory::EditorDocMode::Edgeless));
                    assert_eq!(req.block_ids, vec!["b-2"]);
                }
            }
        }

        // Mobile compact mode shows single `Open` without chevron on embed_toolbar,
        // and hides Open/chevron completely on `@reference`.
        let mobile = open_at(
            390,
            844,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                form_factor: FormFactor::Phone,
                ..Default::default()
            },
            seed_open_menu_state,
        );
        mobile.view(|v, cx| {
            v.set_open_doc_handler(move |_, _, _| {});
            cx.notify();
        });
        mobile.overlay(OverlayEvent::SelectBlock("e-linked".into()));
        let m_bar = mobile.settle();
        assert!(m_bar.elements.contains_key("overlay.embed_toolbar.open"));
        assert!(
            !m_bar
                .elements
                .contains_key("overlay.embed_toolbar.open_menu_trigger")
        );

        // Mobile `@reference` popup omits Open split button completely.
        mobile.overlay(OverlayEvent::SetSelection(None));
        let _ = mobile.settle();
        let (rx, ry) = mobile.app.update(|cx| {
            mobile
                .window
                .read_with(cx, |v, _| {
                    let layout = v.flow_layout().unwrap();
                    let geom = crate::block_flow::page_geometry_with_full_width(
                        390.0,
                        v.is_current_page_full_width(),
                    );
                    let block = layout.block("p-ref").unwrap();
                    let text = block.body.text.as_ref().unwrap();
                    let crate::block_flow::FlowTextLayout::Rich(rich) = &text.layout else {
                        panic!("expected Rich layout on p-ref");
                    };
                    let deco = rich.inline_decorations().first().unwrap();
                    (
                        geom.column_x + block.x + text.x + f32::from(deco.bounds.center().x),
                        crate::TOPBAR_HEIGHT + block.y + text.y + f32::from(deco.bounds.center().y)
                            - v.scroll_offset(),
                    )
                })
                .unwrap()
        });
        mobile.press(rx, ry, 1);
        mobile.release(rx, ry);
        let m_ref_bar = mobile.settle();
        assert!(
            !m_ref_bar
                .elements
                .contains_key("overlay.link_popup.open_doc")
        );
        assert!(
            !m_ref_bar
                .elements
                .contains_key("overlay.link_popup.open_menu")
        );

        // Unregistered standalone host shows single direct `Open` (no dropdown) and opens via open_linked_doc;
        // `@reference` capsule omits fake 1-item dropdown.
        let standalone = open_page(800, PlaygroundOptions::default(), seed_open_menu_state);
        standalone.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-ref", 0,
        ))));
        let s_ref_bar = standalone.settle();
        assert!(
            !s_ref_bar
                .elements
                .contains_key("overlay.link_popup.open_menu")
        );

        standalone.overlay(OverlayEvent::SelectBlock("e-linked".into()));
        let s_bar = standalone.settle();
        assert!(s_bar.elements.contains_key("overlay.embed_toolbar.open"));
        assert!(
            !s_bar
                .elements
                .contains_key("overlay.embed_toolbar.open_menu_trigger")
        );
        standalone.click(&s_bar, "overlay.embed_toolbar.open");
        let _ = standalone.settle();
        assert!(
            !standalone
                .frame()
                .elements
                .contains_key("overlay.embed_toolbar.open_menu")
        );
        assert_eq!(
            standalone.view(|v, _| v.active_doc_id().map(str::to_string)),
            Some("doc-target".to_string())
        );

        // Edgeless canvas `EmbedSyncedDoc` must not expose `overlay.embed_toolbar.open` or menu.
        let edgeless_synced = open_at(
            800,
            600,
            PlaygroundOptions {
                mode: crate::PlaygroundMode::Edgeless,
                ..Default::default()
            },
            |state| {
                seed_open_menu_state(state);
                let page = home(state);
                page.add_block("surface", BlockSpec::Surface, Some("page-root"), None, 20)
                    .unwrap();
                page.add_block(
                    "c-synced",
                    BlockSpec::EmbedSyncedDoc {
                        page_id: "doc-target".into(),
                        caption: String::new(),
                    },
                    Some("surface"),
                    None,
                    21,
                )
                .unwrap();
                page.set_block_prop(
                    "c-synced",
                    "prop:xywh",
                    SessionValue::Any(Any::String("[120,120,320,200]".into())),
                    22,
                )
                .unwrap();
            },
        );
        edgeless_synced.view(|v, cx| {
            v.set_open_doc_handler(move |_, _, _| {});
            cx.notify();
        });
        edgeless_synced.overlay(OverlayEvent::SelectBlock("c-synced".into()));
        let c_bar = edgeless_synced.settle();
        assert!(!c_bar.elements.contains_key("overlay.embed_toolbar.open"));
        assert!(
            !c_bar
                .elements
                .contains_key("overlay.embed_toolbar.open_menu_trigger")
        );
    }

    #[test]
    fn table_add_bars_follow_the_last_row_and_column_in_both_themes() {
        let bars = [
            "overlay.table_hover.add_row",
            "overlay.table_hover.add_col",
            "overlay.table_hover.add_corner",
        ];
        for (theme, label) in [
            (PlaygroundTheme::Light, "light"),
            (PlaygroundTheme::Dark, "dark"),
        ] {
            let options = PlaygroundOptions {
                theme,
                ..PlaygroundOptions::default()
            };
            let session = open_page(800, options, |state| {
                add(home(state), "t", table(&[["a0", "b0"], ["a1", "b1"]]));
            });
            // (hovered cell, shown bars as `add_row`, `add_col`, `add_corner`)
            for ((row, col), shown) in [
                ((0, 0), [false, false, false]),
                ((1, 0), [true, false, false]),
                ((0, 1), [false, true, false]),
                ((1, 1), [true, true, true]),
            ] {
                let (x, y) = cell_center(&session, row, col);
                session.pointer(x, y, false);
                let frame = session.settle();
                for (bar, expected) in bars.iter().zip(shown) {
                    assert_eq!(
                        frame.elements.contains_key(*bar),
                        expected,
                        "{label}: cell ({row}, {col}) shows {bar}"
                    );
                }
                if (row, col) == (1, 1) {
                    save_editor_interaction_evidence(
                        &session,
                        &format!("table-add-bars-{label}.png"),
                    );
                    let (bx, by) = center(&frame, "overlay.table_hover.add_col");
                    session.pointer(bx, by, false);
                    let frame = session.settle();
                    assert!(frame.elements.contains_key("overlay.table_hover.add_col"));
                    save_editor_interaction_evidence(
                        &session,
                        &format!("table-add-col-hot-{label}.png"),
                    );
                }
            }
        }
    }

    /// The shown add bars and axis pills, as (`add_row`, `add_col`, `add_corner`, pills).
    fn table_controls(frame: &ui::FrameSnapshot) -> [bool; 4] {
        [
            "overlay.table_hover.add_row",
            "overlay.table_hover.add_col",
            "overlay.table_hover.add_corner",
            "overlay.table_hover.col_pill",
        ]
        .map(|id| frame.elements.contains_key(id))
    }

    #[test]
    fn table_add_bars_off_the_cell_grid_show_only_the_bar_under_the_pointer() {
        let session = open_page(800, PlaygroundOptions::default(), |state| {
            add(home(state), "t", table(&[["a0", "b0"], ["a1", "b1"]]));
        });
        let (x01, y01) = cell_center(&session, 0, 1);
        session.pointer(x01, y01, false);
        let frame = session.settle();
        assert_eq!(table_controls(&frame), [false, true, false, true]);
        let col_bar = element(&frame, "overlay.table_hover.add_col").bounds;
        let col_pill = center(&frame, "overlay.table_hover.col_pill");
        let block_right = session.view(|v, _| {
            let layout = v.flow_layout().unwrap();
            let block = layout.block("t").unwrap();
            v.current_page_geometry(1280.0).column_x + block.x + block.body.width
        });
        for (case, (x, y), shown) in [
            (
                "the lower half of the add-column bar beside the last row",
                (
                    col_bar.x + col_bar.width * 0.5,
                    col_bar.y + col_bar.height * 0.75,
                ),
                [false, true, false, true],
            ),
            ("the column pill", col_pill, [false, false, false, true]),
            (
                "the empty block area beside the narrow table",
                (block_right - 24.0, y01),
                [false, false, false, false],
            ),
        ] {
            session.pointer(x, y, false);
            assert_eq!(table_controls(&session.settle()), shown, "{case}");
        }
    }

    #[test]
    fn wide_table_add_bars_stay_inside_the_block_and_add_columns_only_at_its_real_end() {
        let wide: Vec<String> = (0..10).map(|i| format!("col{i} alpha beta")).collect();
        let session = open_page(800, PlaygroundOptions::default(), |state| {
            add(
                home(state),
                "t",
                BlockSpec::Table {
                    rows: vec![wide.clone(), wide],
                },
            );
        });
        // (part of the horizontal scroll range, whether the last column is in view)
        for (part, at_end) in [(0.0, false), (0.5, false), (1.0, true)] {
            let case = format!("scrolled {part}");
            let (left, right, first_y, last_y) = session.view(|v, cx| {
                let layout = v.flow_layout().unwrap();
                let block = layout.block("t").unwrap();
                let cells = &block.body.table_cells;
                let content_right = cells.iter().map(|c| c.rect.right()).fold(0.0_f32, f32::max);
                assert!(
                    content_right > block.body.width + 200.0,
                    "the table is wide"
                );
                let row_y = |r: crate::block_flow::FlowRect| {
                    crate::TOPBAR_HEIGHT + block.y + r.y + r.h * 0.5 - v.scroll_y
                };
                let first = cells
                    .iter()
                    .min_by(|a, b| a.rect.y.total_cmp(&b.rect.y))
                    .unwrap();
                let last = cells
                    .iter()
                    .max_by(|a, b| a.rect.bottom().total_cmp(&b.rect.bottom()))
                    .unwrap();
                let left = v.current_page_geometry(1280.0).column_x + block.x;
                let out = (
                    left,
                    left + block.body.width,
                    row_y(first.rect),
                    row_y(last.rect),
                );
                let scroll_x = (content_right - block.body.width) * part;
                drop(layout);
                v.overlays.set_code_scroll_x("t", scroll_x);
                cx.notify();
                out
            });
            session.settle();

            // Beside the end of the block, level with the first row.
            session.pointer(right + 10.0, first_y, false);
            let frame = session.settle();
            assert_eq!(
                frame.elements.contains_key("overlay.table_hover.add_col"),
                at_end,
                "{case}: add-column bar"
            );
            assert!(
                !frame
                    .elements
                    .contains_key("overlay.table_hover.add_corner"),
                "{case}: corner handle"
            );

            // A cell of the last row in view.
            session.pointer(left + 40.0, last_y, false);
            let frame = session.settle();
            let bar = element(&frame, "overlay.table_hover.add_row").bounds;
            assert!(
                bar.x >= left && bar.x + bar.width <= right,
                "{case}: add-row bar {bar:?} leaves the visible table {left}..{right}"
            );
            if at_end {
                let rows = table_data(&session).rows.len();
                session.click(&frame, "overlay.table_hover.add_row");
                session.settle();
                assert_eq!(table_data(&session).rows.len(), rows + 1, "{case}: add row");

                session.pointer(right + 10.0, first_y, false);
                let frame = session.settle();
                let columns = table_data(&session).columns.len();
                session.click(&frame, "overlay.table_hover.add_col");
                session.settle();
                assert_eq!(
                    table_data(&session).columns.len(),
                    columns + 1,
                    "{case}: add column"
                );
            }
        }
    }
}
