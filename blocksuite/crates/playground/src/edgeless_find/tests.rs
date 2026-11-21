use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
use ui::{AppContext, Keystroke, Modifiers};

use crate::{
    PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
    tests::{Session, open},
};

fn key(session: &Session, key: &str, modifiers: Modifiers) -> bool {
    session.app.update(|cx| {
        cx.update_window(session.window.into(), |_, window, cx| {
            window.dispatch_keystroke(
                Keystroke {
                    key: key.into(),
                    key_char: None,
                    modifiers,
                },
                cx,
            )
        })
        .unwrap()
    })
}

fn start_find(session: &Session, query: &str) {
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.editor_focus.focus(window, cx);
            })
            .unwrap();
    });
    session.frame();
    assert!(key(
        session,
        "f",
        Modifiers {
            control: true,
            ..Modifiers::default()
        }
    ));
    set_query(session, query);
}

fn set_query(session: &Session, query: &str) {
    session.view(|view, cx| {
        let input = view.page_find.as_ref().unwrap().input.clone();
        input.update(cx, |field, cx| field.select_query(Some(query.into()), cx));
    });
    session.frame();
}

#[test]
fn edgeless_find_searches_canvas_and_note_text_refreshes_from_peer_and_closes() {
    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    start_find(&session, "gpu");
    assert_eq!(
        session.view(|view, _| view.page_find.as_ref().unwrap().canvas.matches.count()),
        (1, 2)
    );
    let state_before = session.view(|view, _| view.page().unwrap().encode_update_v1().unwrap());
    assert!(key(&session, "enter", Modifiers::default()));
    assert_eq!(
        session.view(|view, _| view.page_find.as_ref().unwrap().canvas.matches.count()),
        (2, 2)
    );
    assert!(key(
        &session,
        "enter",
        Modifiers {
            shift: true,
            ..Modifiers::default()
        }
    ));
    assert_eq!(
        session.view(|view, _| view.page_find.as_ref().unwrap().canvas.matches.count()),
        (1, 2)
    );
    assert_eq!(
        session.view(|view, _| view.page().unwrap().encode_update_v1().unwrap()),
        state_before
    );

    for (query, expected) in [
        ("collect", "collect"),
        ("synthesize", "handoff"),
        ("workspace overview", "showcase-frame"),
        ("rotated", "showcase-edgeless-text"),
    ] {
        set_query(&session, query);
        session.view(|view, _| {
            let hit = view
                .page_find
                .as_ref()
                .unwrap()
                .canvas
                .matches
                .active()
                .unwrap();
            assert_eq!(hit.element, expected);
        });
    }
    set_query(&session, "peerstring");
    assert_eq!(
        session.view(|view, _| view.page_find.as_ref().unwrap().canvas.matches.count()),
        (0, 0)
    );
    session.view(|view, _| {
        let page = view.page_mut().unwrap();
        let mut peer = PageDocSession::new(page.guid(), 4242).unwrap();
        peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
            .unwrap();
        let commit = peer
            .insert_text(
                "showcase-edgeless-note-h",
                "prop:text",
                0,
                "peerstring ",
                1_000,
            )
            .unwrap()
            .unwrap();
        page.apply_remote_update_v1(&commit.update).unwrap();
        view.refresh_document();
    });
    let (frame, _) = session.frame();
    assert_eq!(
        frame.elements["overlay.page_find.count"].text.as_deref(),
        Some("1 / 1")
    );
    assert!(
        !frame
            .elements
            .contains_key("overlay.page_find.toggle_replace")
    );

    assert!(key(&session, "escape", Modifiers::default()));
    assert!(!session.frame().0.elements.contains_key("overlay.page_find"));
    start_find(&session, "gpu");
    session.view(|view, cx| view.set_mode_immediate(PlaygroundMode::Page, cx));
    assert!(!session.frame().0.elements.contains_key("overlay.page_find"));
}

#[test]
fn edgeless_find_whole_word_and_case_cover_a_folded_note_table() {
    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    session.view(|view, _| {
        let page = view.page_mut().unwrap();
        page.add_block(
            "find-table",
            BlockSpec::Table {
                rows: vec![vec!["Signal signals SIGNAL".into()]],
            },
            Some("showcase-edgeless-note"),
            None,
            900,
        )
        .unwrap();
        page.set_block_prop(
            "showcase-edgeless-note",
            "prop:edgeless.collapse",
            y_octo::SessionValue::Any(y_octo::Any::True),
            1_000,
        )
        .unwrap();
        view.refresh_document();
    });
    start_find(&session, "Signal");
    let count = |expected| {
        session.view(|view, _| {
            let matches = &view.page_find.as_ref().unwrap().canvas.matches;
            assert_eq!(matches.count(), (1, expected));
            let hit = matches.active().unwrap();
            assert_eq!(hit.block.as_deref(), Some("find-table"));
            assert!(hit.cell.is_some());
        })
    };
    let toggle = |action| {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.edgeless_find_action(action, window, cx);
                })
                .unwrap();
        });
        session.frame();
    };
    count(3);
    toggle(super::FindBarAction::ToggleWholeWord);
    count(2);
    toggle(super::FindBarAction::ToggleCase);
    count(1);
}

#[test]
fn edgeless_find_light_dark_evidence() {
    let Ok(out) = std::env::var("EDGELESS_FIND_EVIDENCE_DIR") else {
        return;
    };
    for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
        let session = open(
            1280,
            800,
            PlaygroundOptions {
                mode: PlaygroundMode::Edgeless,
                theme,
                ..Default::default()
            },
        );
        let (_, before) = session.frame();
        before
            .save(format!("{out}/before-edgeless-find-{}.png", theme.as_str()))
            .unwrap();
        start_find(&session, "GPU");
        session.advance_clock(std::time::Duration::from_millis(180));
        let (_, after) = session.frame();
        after
            .save(format!("{out}/after-edgeless-find-{}.png", theme.as_str()))
            .unwrap();
    }
}

#[test]
fn edgeless_find_centers_distinct_ranges_on_a_rotated_surface_label() {
    use blocksuite_playground_doc::schema::SurfaceElementSpec;
    use y_octo::{Any, SessionValue, TextDeltaOp, TextInsert, TypePath, TypeTarget};

    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    let text = "🎯 zap first line\nSecond line before zap";
    session.view(|view, cx| {
        let page = view.page_mut().unwrap();
        page.add_surface_element(
            "showcase-surface",
            "find-rotated",
            "aZ",
            SurfaceElementSpec::Text {
                seed: 13,
                text: text.into(),
                xywh: "[1480,400,420,160]".into(),
            },
            900,
        )
        .unwrap();
        for (field, value) in [("rotate", 24.0_f64), ("fontSize", 32.0)] {
            page.set_surface_element_field(
                "showcase-surface",
                "find-rotated",
                field,
                SessionValue::Any(Any::Float64(value.into())),
                901,
            )
            .unwrap();
        }
        view.refresh_document();
        view.set_edgeless_camera(1200.0, 140.0, 1.0, cx);
    });
    start_find(&session, "zap");
    let scene = |index: usize| {
        session.advance_clock(std::time::Duration::from_millis(180));
        let (frame, image) = session.frame();
        assert_eq!(
            frame.elements["overlay.page_find.count"].text.as_deref(),
            Some(if index == 0 { "1 / 2" } else { "2 / 2" })
        );
        let (rects, camera, element) = session.view(|view, _| {
            let matches = &view.page_find.as_ref().unwrap().canvas.matches;
            let item = view
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| item.id == "find-rotated")
                .unwrap();
            let hits = matches.hits();
            assert_eq!(hits.len(), 2);
            let start = if index == 0 {
                "🎯 ".encode_utf16().count()
            } else {
                "🎯 zap first line\nSecond line before "
                    .encode_utf16()
                    .count()
            };
            assert_eq!(matches.active().unwrap().range, start..start + 3);
            (
                [
                    super::hit_rect(&view.edgeless, item, &hits[0]),
                    super::hit_rect(&view.edgeless, item, &hits[1]),
                ],
                view.edgeless.camera,
                item.rect,
            )
        });
        assert!(!rects[0].intersects(rects[1]));
        let (cx, cy) = element.center();
        let local = rects.map(|rect| {
            assert!(rect.w > 0.0 && rect.w < 100.0);
            let (x, y) = rect.center();
            crate::edgeless::rotate_point_around(x, y, cx, cy, -24.0)
        });
        assert!(local[0].0 >= element.x && local[1].0 > local[0].0);
        assert!(local[0].1 - element.y < 32.0);
        assert!(local[1].1 - local[0].1 > 26.0);
        let (x, y) = rects[index].center();
        assert!(((x - camera.pan_x) * camera.zoom - 640.0).abs() < 0.5);
        let screen_y = (y - camera.pan_y) * camera.zoom + crate::TOPBAR_HEIGHT;
        assert!((screen_y - (800.0 + crate::TOPBAR_HEIGHT) * 0.5 - 4.0).abs() < 0.5);
        let left = ((rects[index].x - camera.pan_x) * camera.zoom - 2.0).round() as u32;
        let top = ((rects[index].y - camera.pan_y) * camera.zoom + crate::TOPBAR_HEIGHT - 3.0)
            .round() as u32;
        let orange_border = (top..top + 5).any(|y| {
            (left + 4..left + 20).any(|x| {
                let [red, green, blue, _] = image.get_pixel(x, y).0;
                red > 225 && (101..195).contains(&green) && blue < 95
            })
        });
        assert!(
            orange_border,
            "active match border is missing from its projected bounds"
        );
        if let Ok(out) = std::env::var("EDGELESS_FIND_R2_EVIDENCE_DIR") {
            image
                .save(format!("{out}/edgeless-find-range-{}.png", index + 1))
                .unwrap();
        }
        (camera.pan_x, camera.pan_y)
    };
    let first = scene(0);
    assert!(key(&session, "enter", Modifiers::default()));
    let second = scene(1);
    assert!((second.1 - first.1).abs() > 20.0);

    session.view(|view, cx| {
        let target = TypeTarget::Path(
            TypePath::root("blocks")
                .key("showcase-surface")
                .key("prop:elements")
                .key("value")
                .key("find-rotated")
                .key("text"),
        );
        let page = view.page_mut().unwrap();
        page.inner_mut()
            .text_insert_embed(&target, 0, Any::True)
            .unwrap();
        assert!(matches!(
            page.inner().read_text_delta(&target).unwrap().first(),
            Some(TextDeltaOp::Insert {
                insert: TextInsert::Embed(_),
                ..
            })
        ));
        view.refresh_document();
        cx.notify();
    });
    session.frame();
    session.view(|view, _| {
        let matches = &view.page_find.as_ref().unwrap().canvas.matches;
        assert_eq!(matches.count(), (2, 2));
        let hits = matches.hits();
        assert_eq!(hits[0].range.start, 1 + "🎯 ".encode_utf16().count());
        assert_eq!(
            hits[1].range.start,
            1 + "🎯 zap first line\nSecond line before "
                .encode_utf16()
                .count()
        );
    });
}

#[test]
fn edgeless_find_aligns_embed_and_mention_highlights_in_note_and_edgeless_text() {
    use blocksuite_playground_doc::read::BlockContent;
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    let prefix = "Alpha ";
    let suffix = "embedtarget";
    let mention_attrs = TextAttributes::from([(
        "reference".to_owned(),
        Any::Object(Box::new(
            [
                ("type".to_owned(), Any::String("LinkedPage".to_owned())),
                ("pageId".to_owned(), Any::String("showcase-page".to_owned())),
            ]
            .into_iter()
            .collect(),
        )),
    )]);
    let at = prefix.encode_utf16().count() as u64;
    let delta = vec![
        TextDeltaOp::Retain {
            retain: at,
            format: None,
        },
        TextDeltaOp::Insert {
            insert: TextInsert::Embed(vec![Any::True]),
            format: None,
        },
        TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".into()),
            format: Some(mention_attrs),
        },
    ];
    session.view(|view, cx| {
        let page = view.page_mut().unwrap();
        page.add_block(
            "find-embed-table",
            BlockSpec::Table {
                rows: vec![vec![format!("{prefix}{suffix}")]],
            },
            Some("showcase-edgeless-note"),
            None,
            900,
        )
        .unwrap();
        page.insert_text(
            "showcase-edgeless-note-h",
            "prop:text",
            0,
            &format!("{prefix}{suffix} "),
            901,
        )
        .unwrap();
        page.insert_text(
            "showcase-edgeless-text-p",
            "prop:text",
            0,
            &format!("{prefix}{suffix} "),
            902,
        )
        .unwrap();

        let (row_id, col_id) = match &page
            .read_page_snapshot()
            .unwrap()
            .block("find-embed-table")
            .unwrap()
            .content
        {
            BlockContent::Table(table) => (
                table.rows[0].row_id.clone(),
                table.columns[0].column_id.clone(),
            ),
            _ => unreachable!(),
        };
        page.apply_text_delta("showcase-edgeless-note-h", "prop:text", &delta, 903)
            .unwrap();
        page.apply_table_cell_text_delta("find-embed-table", &row_id, &col_id, &delta, 904)
            .unwrap();
        page.apply_text_delta("showcase-edgeless-text-p", "prop:text", &delta, 905)
            .unwrap();
        view.refresh_document();
        cx.notify();
    });

    start_find(&session, suffix);
    let expected_start = prefix.encode_utf16().count() + 2;
    let expected_range = expected_start..expected_start + suffix.encode_utf16().count();
    let expected_targets = [
        ("showcase-edgeless-text", "showcase-edgeless-text-p", false),
        ("showcase-edgeless-note", "showcase-edgeless-note-h", false),
        ("showcase-edgeless-note", "find-embed-table", true),
    ];

    for (index, (element, block_id, is_cell)) in expected_targets.into_iter().enumerate() {
        session.advance_clock(std::time::Duration::from_millis(180));
        let (frame, image) = session.frame();
        assert_eq!(
            frame.elements["overlay.page_find.count"].text.as_deref(),
            Some(format!("{} / 3", index + 1).as_str())
        );
        let (rect, unshifted_rect, camera) = session.view(|view, _| {
            let matches = &view.page_find.as_ref().unwrap().canvas.matches;
            let hit = matches.active().unwrap();
            assert_eq!(hit.element, element);
            assert_eq!(hit.block.as_deref(), Some(block_id));
            assert_eq!(hit.cell.is_some(), is_cell);
            assert_eq!(hit.range, expected_range);

            let item = view
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| item.id == element)
                .unwrap();
            let rect = super::hit_rect(&view.edgeless, item, hit);
            let mut plain_hit = hit.clone();
            plain_hit.range =
                (expected_start - 1)..(expected_start - 1 + suffix.encode_utf16().count());
            let unshifted_rect = super::hit_rect(&view.edgeless, item, &plain_hit);
            (rect, unshifted_rect, view.edgeless.camera)
        });
        assert!(!rect.is_empty());
        assert!(
            rect.x > unshifted_rect.x + 1.0 || rect.y > unshifted_rect.y + 1.0,
            "aligned rect {rect:?} must advance past unshifted range {unshifted_rect:?}"
        );
        assert!(rect.w > 20.0);

        let left = ((rect.x - camera.pan_x) * camera.zoom - 2.0)
            .round()
            .max(0.0) as u32;
        let right = ((rect.right() - camera.pan_x) * camera.zoom + 2.0).round() as u32;
        let top = ((rect.y - camera.pan_y) * camera.zoom + crate::TOPBAR_HEIGHT - 3.0)
            .round()
            .max(0.0) as u32;
        let orange_border = (top..top + 6).any(|y| {
            (left + 2..right.saturating_sub(2).max(left + 3)).any(|x| {
                let [red, green, blue, _] = image.get_pixel(x, y).0;
                red > 225 && (101..195).contains(&green) && blue < 95
            })
        });
        assert!(
            orange_border,
            "active embed-aligned match border missing for {block_id} at {rect:?}"
        );

        if index + 1 < expected_targets.len() {
            assert!(key(&session, "enter", Modifiers::default()));
        }
    }
}

#[test]
fn edgeless_find_navigates_clipped_rotated_offscreen_shape_without_full_box_highlight() {
    use blocksuite_playground_doc::schema::SurfaceElementSpec;
    use y_octo::{Any, SessionValue};

    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    session.view(|view, cx| {
        let page = view.page_mut().unwrap();
        page.add_surface_element(
            "showcase-surface",
            "find-clipped-rotated",
            "aZ",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[3200,1400,180,36]".into(),
                seed: 17,
                filled: true,
                text: Some("Line 1\nLine 2\nLine 3\nclippedtarget".into()),
            },
            900,
        )
        .unwrap();
        page.set_surface_element_field(
            "showcase-surface",
            "find-clipped-rotated",
            "rotate",
            SessionValue::Any(Any::Float64(30.0.into())),
            901,
        )
        .unwrap();
        view.refresh_document();
        view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
    });

    start_find(&session, "clippedtarget");
    session.advance_clock(std::time::Duration::from_millis(180));
    let (frame, image) = session.frame();
    assert_eq!(
        frame.elements["overlay.page_find.count"].text.as_deref(),
        Some("1 / 1")
    );

    let (bounds, camera) = session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, _| {
                let matches = &view.page_find.as_ref().unwrap().canvas.matches;
                assert_eq!(matches.count(), (1, 1));
                let hit = matches.active().unwrap();
                assert_eq!(hit.element, "find-clipped-rotated");

                let item = view
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == "find-clipped-rotated")
                    .unwrap();
                assert!(
                    super::hit_rect(&view.edgeless, item, hit).is_empty(),
                    "clipped label must keep strict empty highlight rect"
                );
                let palette = view.theme.palette();
                let viewport = view.canvas_rect(window).1;
                assert!(
                    view.edgeless_find_highlights(&palette, viewport).is_empty(),
                    "clipped shape without glyph bounds must emit zero highlight boxes"
                );
                (
                    crate::edgeless::rotated_bounds(item.rect, item.rotate_deg),
                    view.edgeless.camera,
                )
            })
            .unwrap()
    });

    let (cx, cy) = bounds.center();
    assert!(((cx - camera.pan_x) * camera.zoom - 640.0).abs() < 0.5);
    let screen_y = (cy - camera.pan_y) * camera.zoom + crate::TOPBAR_HEIGHT;
    assert!((screen_y - (800.0 + crate::TOPBAR_HEIGHT) * 0.5 - 4.0).abs() < 0.5);

    let top = ((bounds.y - camera.pan_y) * camera.zoom + crate::TOPBAR_HEIGHT - 2.0)
        .round()
        .max(0.0) as u32;
    let left = ((bounds.x - camera.pan_x) * camera.zoom - 2.0)
        .round()
        .max(0.0) as u32;
    let right = ((bounds.right() - camera.pan_x) * camera.zoom + 2.0).round() as u32;
    let fake_orange_border = (top..top + 4).any(|y| {
        (left + 4..right.saturating_sub(4)).any(|x| {
            let [red, green, blue, _] = image.get_pixel(x, y).0;
            red > 225 && (101..195).contains(&green) && blue < 95
        })
    });
    assert!(
        !fake_orange_border,
        "clipped shape must not paint a fallback orange highlight over its full bounds"
    );
}
