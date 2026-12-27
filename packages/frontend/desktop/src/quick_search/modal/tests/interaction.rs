use super::*;

#[test]
fn quick_search_block_results_open_and_reveal_on_click_or_enter() {
    use affine_client::search::{BlockSearchHit, SnippetPart};

    for (click, stale) in [(true, false), (false, false), (false, true)] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane("doc-sync");
        let doc_id = state
            .store
            .create_doc("Observatory notes", DocMode::Page, None, 10);
        for index in 0..28 {
            let text = format!("Observation {}: Record sky conditions.", index + 1);
            state
                .store
                .append_paragraph(&doc_id, &text, 11 + index)
                .unwrap();
        }
        let live_block = state
            .store
            .append_paragraph(&doc_id, "Observe the violet quasar tonight.", 39)
            .unwrap();
        state
            .store
            .append_paragraph(&doc_id, "Check the telescope before sunset.", 40)
            .unwrap();
        let block_id = if stale { "removed-block" } else { &live_block };
        let (app, handle, window) = open_test_shell_with_state(state);
        let evidence = |name| {
            if click && let Some(dir) = std::env::var_os("AFFINE_P3_D3_EVIDENCE_DIR") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            window
                                .render_to_image()
                                .unwrap()
                                .save(dir.join(name))
                                .unwrap();
                        })
                        .unwrap();
                });
            }
        };
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.open_search(window, cx);
                    shell.state.quick_search.set_query("quasar");
                })
                .expect("desktop view");
        });
        window.request_frame();
        evidence("p3-d3-before.png");
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let state = &mut shell.state;
                    let ws_id = state.store.active_workspace().id.clone();
                    state.quick_search.apply_block_hits(
                        &state.store,
                        &state.split,
                        &ws_id,
                        vec![BlockSearchHit {
                            doc_id: doc_id.clone(),
                            block_id: block_id.into(),
                            snippet: [
                                ("Observe the violet ", false),
                                ("quasar", true),
                                (" tonight.", false),
                            ]
                            .into_iter()
                            .map(|(text, matched)| SnippetPart {
                                text: text.into(),
                                matched,
                            })
                            .collect(),
                        }],
                    );
                    cx.notify();
                })
                .expect("desktop view");
        });
        window.request_frame();
        evidence("p3-d3-search.png");
        let id = format!("desktop.qs.block.{doc_id}.{block_id}");
        if click {
            let point = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let b = window.frame_snapshot().elements[&id].bounds;
                        point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
                    })
                    .expect("block result")
            });
            window.simulate_click(point);
        } else {
            app.update(|cx| {
                AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
                    })
                    .expect("desktop window");
            });
        }
        window.request_frame();
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let pane = shell.state.split.active();
                    assert_eq!(pane.active_route().doc_id(), Some(doc_id.as_str()));
                    assert!(!shell.state.quick_search.open);
                    let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                    let editor = editor.read(cx);
                    if stale {
                        assert!(editor.block_selection().is_empty());
                    } else {
                        assert_eq!(editor.block_selection(), [live_block.as_str()]);
                        assert!(editor.scroll_offset() > 0.0);
                    }
                })
                .expect("desktop view");
        });
        evidence("p3-d3-reveal.png");
    }
}

#[test]
fn quick_search_keeps_keyboard_target_when_block_results_arrive() {
    use affine_client::search::BlockSearchHit;

    for has_hits in [false, true] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state
            .store
            .create_doc("Radar notes", DocMode::Page, None, 10);
        assert!(
            state
                .store
                .rename_collection("col-rust-core", "Radar projects")
        );
        let (app, handle, window) = open_test_shell_with_state(state);
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.open_search(window, cx);
                    shell.state.quick_search.set_query("radar");
                })
                .unwrap();
        });
        window.request_frame();
        let key = |key| {
            app.update(|cx| {
                AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
                    })
                    .unwrap();
            });
        };
        // `Up` wraps to the last row, which the block hits move down.
        key("up");
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let state = &mut shell.state;
                    let qs = &mut state.quick_search;
                    let second = qs.selected_index;
                    let items = qs.items_with_split(&state.store, &state.split);
                    assert_eq!(second, items.len() - 1);
                    assert_eq!(items[second], QuickSearchItem::Create(DocMode::Edgeless));
                    let scroll_y = qs.scroll_y;
                    let hits = has_hits
                        .then(|| BlockSearchHit {
                            doc_id: "doc-arch".into(),
                            block_id: "p-1".into(),
                            snippet: Vec::new(),
                        })
                        .into_iter()
                        .collect();
                    qs.apply_block_hits(
                        &state.store,
                        &state.split,
                        &state.store.active_workspace().id,
                        hits,
                    );
                    assert_eq!(qs.selected_index, second + usize::from(has_hits));
                    assert_eq!(qs.scroll_y, scroll_y);
                    cx.notify();
                })
                .unwrap();
        });
        window.request_frame();
        key("enter");
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let route = shell.state.split.active().active_route();
                    let entry = route
                        .doc_id()
                        .and_then(|id| shell.state.store.get_doc(id))
                        .expect("created document");
                    assert_eq!(
                        (entry.meta.title.as_str(), entry.meta.default_mode),
                        ("radar", DocMode::Edgeless)
                    );
                    assert!(!shell.state.quick_search.open);
                })
                .unwrap();
        });
    }
}

#[test]
fn quick_search_desktop_modal_uses_640_pixels_and_13_percent_top_inset() {
    let (app, handle, window) = open_test_shell(ThemeMode::Light);
    app.update(|cx| {
        handle
            .update(cx, |shell, window, cx| shell.open_search(window, cx))
            .expect("desktop view");
    });
    window.request_frame();
    app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let modal = window.frame_snapshot().elements["desktop.qs.modal"].bounds;
                assert_eq!(modal.width, 640.0);
                assert_eq!(modal.y, 104.0);
            })
            .expect("desktop view");
    });
}

#[test]
fn quick_search_selected_row_and_keycaps_use_secondary_and_tertiary_backgrounds() {
    use ui::Background;
    use ui_tokens::Rgba;

    for (theme, selected, keycap) in [
        (
            ThemeMode::Light,
            Rgba::new(244, 244, 245, 255),
            Rgba::new(238, 238, 238, 255),
        ),
        (
            ThemeMode::Dark,
            Rgba::new(37, 37, 37, 255),
            Rgba::new(48, 48, 48, 255),
        ),
    ] {
        let (app, handle, window) = open_test_shell(theme);
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.open_search(window, cx);
                    shell.state.quick_search.set_query("Collapse left sidebar");
                })
                .expect("desktop view");
        });
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    let state = shell.state();
                    let items = state
                        .quick_search
                        .items_with_split(&state.store, &state.split);
                    let index = state.quick_search.selected_index;
                    let id = match &items[index] {
                        QuickSearchItem::Doc { doc_id, .. } => {
                            format!("desktop.qs.doc.{doc_id}")
                        }
                        QuickSearchItem::Command(_) => format!("desktop.qs.cmd.{index}"),
                        other => {
                            panic!("unexpected result for Collapse left sidebar: {other:?}")
                        }
                    };
                    let elements = &window.frame_snapshot().elements;
                    let scaled = |id: &str| {
                        let b = elements[id].bounds;
                        Bounds::new(point(px(b.x), px(b.y)), size(px(b.width), px(b.height)))
                            .scale(1.0)
                    };
                    let quads = &window.rendered_scene().quads;
                    let row = scaled(&id);
                    let selected = Background::from(rgba_to_hsla(selected));
                    assert!(
                        quads
                            .iter()
                            .any(|quad| quad.bounds == row && quad.background == selected),
                        "{theme:?}: the selected row must paint the secondary background"
                    );
                    let command_rows: Vec<_> = elements
                        .keys()
                        .filter(|id| id.starts_with("desktop.qs.cmd."))
                        .map(|id| scaled(id))
                        .collect();
                    let keycap = Background::from(rgba_to_hsla(keycap));
                    assert!(
                        quads.iter().any(|quad| {
                            quad.background == keycap
                                && command_rows
                                    .iter()
                                    .any(|row| row.contains(&quad.bounds.center()))
                        }),
                        "{theme:?}: command keycaps must paint the tertiary background"
                    );
                })
                .expect("desktop view");
        });
    }
}

#[test]
fn quick_search_submit_and_click_persist_the_query_as_document_title() {
    let (app, handle, window) = open_test_shell(ThemeMode::Light);
    for (click, mode) in [(false, DocMode::Page), (true, DocMode::Edgeless)] {
        let row = app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.open_search(window, cx);
                    shell.state.quick_search.set_query("  tags.  ");
                    if click {
                        let items = shell.state.quick_search.items(&shell.state.store);
                        Some(
                            items
                                .iter()
                                .position(|item| *item == QuickSearchItem::Create(mode))
                                .expect("create action"),
                        )
                    } else {
                        shell.submit_search_create(mode, window, cx);
                        None
                    }
                })
                .expect("desktop view")
        });
        if let Some(row) = row {
            window.request_frame();
            let click_at = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let id = format!("desktop.qs.cmd.{row}");
                        let bounds = window.frame_snapshot().elements[id.as_str()].bounds;
                        point(
                            px(bounds.x + bounds.width * 0.5),
                            px(bounds.y + bounds.height * 0.5),
                        )
                    })
                    .expect("desktop view")
            });
            window.simulate_click(click_at);
            window.request_frame();
        }

        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let route = shell.state.split.active().active_route();
                    let id = route.doc_id().expect("new document route");
                    let entry = shell.state.store.get_doc(id).expect("new document");
                    assert_eq!(entry.meta.title, "tags.");
                    assert_eq!(entry.meta.default_mode, mode);
                    assert_eq!(
                        entry
                            .try_session()
                            .unwrap()
                            .read_page_snapshot()
                            .expect("document snapshot")
                            .title(),
                        "tags."
                    );
                    assert!(!shell.state.quick_search.open);
                })
                .expect("desktop view");
        });
    }
}

#[test]
fn thousand_tag_results_mount_only_viewport_rows_and_click_the_visible_half() {
    let (app, handle, mut window) =
        open_test_shell_with_state(scale_search_state(ThemeMode::Light));
    app.update(|cx| {
        handle
            .update(cx, |shell, window, cx| {
                shell.open_search(window, cx);
                shell.enter_tag_filter_mode(window, cx);
            })
            .expect("desktop view");
    });
    window.request_frame();
    let mut input = window.take_input_handler().expect("search input");
    input.replace_text_in_range(None, "scale");
    window.set_input_handler(input);
    window.request_frame();
    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                let items = shell.state.quick_search.items(&shell.state.store);
                assert_eq!(
                    items
                        .iter()
                        .filter(|item| item.group() == ItemGroup::Tags)
                        .count(),
                    SCALE_TAGS as usize
                );
            })
            .expect("desktop view");
    });
    let bounds = |id: &str| {
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements[id].bounds
                })
                .expect("desktop view")
        })
    };
    let modal = bounds("desktop.qs.modal");
    let list_top = bounds("desktop.qs.input").y + 66.0;
    let scroll = |delta| {
        window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(px(modal.x + 24.0), px(list_top + 12.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(delta))),
            touch_phase: ui::TouchPhase::Moved,
            ..ScrollEvent::default()
        }));
        window.request_frame();
    };
    let middle = 36.0 + 512.0 * 44.0 + 22.0;
    for (delta, expected_count, first_tag) in [
        (0.0, 6, Some(0)),
        (-middle, 8, Some(512)),
        (-100_000.0, 7, None),
        (100_000.0, 6, Some(0)),
        (-middle, 8, Some(512)),
    ] {
        scroll(delta);
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let rows: Vec<_> = window
                        .frame_snapshot()
                        .elements
                        .iter()
                        .filter(|(id, _)| {
                            ["desktop.qs.tag.", "desktop.qs.doc.", "desktop.qs.cmd."]
                                .iter()
                                .any(|prefix| id.starts_with(prefix))
                        })
                        .collect();
                    assert_eq!(rows.len(), expected_count, "{delta}");
                    assert!(rows.iter().all(|(_, row)| {
                        row.bounds.x == modal.x + 6.0
                            && row.bounds.width == 620.0
                            && row.bounds.height == 44.0
                    }));
                    if let Some(first_tag) = first_tag {
                        for tag in first_tag..first_tag + expected_count {
                            let id = format!("desktop.qs.tag.scale-{tag:04}");
                            assert!(rows.iter().any(|(row, _)| row.as_str() == id));
                        }
                    } else {
                        assert!(
                            rows.iter()
                                .all(|(id, _)| !id.starts_with("desktop.qs.tag."))
                        );
                        assert!(rows.iter().all(|(id, _)| id.starts_with("desktop.qs.doc.")));
                    }
                })
                .expect("desktop view");
        });
    }

    let row = bounds("desktop.qs.tag.scale-0512");
    assert_eq!(row.y, list_top - 22.0);
    window.simulate_click(point(px(row.x + 24.0), px(list_top - 1.0)));
    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| assert!(shell.state.quick_search.open))
            .expect("desktop view");
    });
    window.simulate_click(point(px(row.x + 24.0), px(list_top + 1.0)));
    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                assert!(!shell.state.quick_search.open);
                assert_eq!(
                    shell.state.split.active().active_route(),
                    &DesktopRoute::Tag("scale-0512".into())
                );
            })
            .expect("desktop view");
    });
}

#[test]
fn thousand_tag_results_reveal_documents_for_enter_split_and_peek_after_preedit() {
    let (app, handle, mut window) =
        open_test_shell_with_state(scale_search_state(ThemeMode::Light));
    let key = |window: &HeadlessWindow, key| {
        app.update(|cx| {
            AnyWindowHandle::from(handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_event(
                        PlatformInput::KeyDown(ui::KeyDownEvent {
                            keystroke: Keystroke::parse(key).expect("key"),
                            is_held: false,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                })
                .expect("desktop window");
        });
        window.request_frame();
    };
    for (enter, split, peek) in [
        ("enter", false, false),
        ("shift-enter", false, true),
        ("alt-enter", true, false),
    ] {
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.open_search(window, cx);
                    shell.enter_tag_filter_mode(window, cx);
                })
                .expect("desktop view");
        });
        window.request_frame();
        let mut input = window.take_input_handler().expect("search input");
        input.replace_and_mark_text_in_range(None, "scale", Some(5..5));
        window.set_input_handler(input);
        key(&window, "down");
        key(&window, "enter");
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert_eq!(shell.state.quick_search.selected_index, 0);
                    assert_eq!(shell.state.quick_search.query, "scale");
                    assert!(shell.state.quick_search.open);
                    assert!(shell.state.quick_search.tag_filter_mode);
                })
                .expect("desktop view");
        });
        let mut input = window.take_input_handler().expect("search input");
        input.unmark_text();
        window.set_input_handler(input);
        let target = app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let qs = &mut shell.state.quick_search;
                    let items = qs.items(&shell.state.store);
                    let index = SCALE_TAGS as usize;
                    let QuickSearchItem::Doc { doc_id, .. } = &items[index] else {
                        panic!("first document follows the tag group");
                    };
                    qs.selected_index = index - 1;
                    cx.notify();
                    doc_id.clone()
                })
                .expect("desktop view")
        });
        key(&window, "down");
        key(&window, "up");
        key(&window, "down");
        app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    assert_eq!(shell.state.quick_search.selected_index, SCALE_TAGS as usize);
                    assert!(shell.state.quick_search.scroll_y > 40_000.0);
                    let id = format!("desktop.qs.doc.{target}");
                    let row = &window.frame_snapshot().elements[id.as_str()];
                    assert!(row.bounds.y >= row.content_mask.y);
                    assert!(
                        row.bounds.y + row.bounds.height
                            <= row.content_mask.y + row.content_mask.height
                    );
                })
                .expect("desktop view");
        });
        key(&window, enter);
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(!shell.state.quick_search.open);
                    assert_eq!(shell.state.split.is_split(), split);
                    if peek {
                        assert_eq!(
                            shell.state.peek_view.doc_id.as_deref(),
                            Some(target.as_str())
                        );
                    } else {
                        assert_eq!(
                            shell.state.split.active().active_route().doc_id(),
                            Some(target.as_str())
                        );
                    }
                })
                .expect("desktop view");
        });
        if peek {
            key(&window, "escape");
        }
    }
}
