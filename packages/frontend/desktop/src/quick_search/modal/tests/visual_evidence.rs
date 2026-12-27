use super::*;
use ui::Window;

#[test]
fn quick_search_saves_evidence_when_requested() {
    let Some(dir) = std::env::var_os("AFFINE_34E1_EVIDENCE_DIR") else {
        return;
    };
    let phase = std::env::var("AFFINE_34E1_EVIDENCE_PHASE").unwrap_or_else(|_| "after".into());
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("create evidence dir");
    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let (app, handle, window) = open_test_shell(theme);
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.open_search(window, cx);
                })
                .expect("desktop view");
        });
        window.request_frame();
        let image = app.update(|cx| {
            handle
                .update(cx, |_, window, _| window.render_to_image().expect("render"))
                .expect("desktop view")
        });
        image
            .save(dir.join(format!("{phase}-qs-{tag}.png")))
            .expect("save quick search evidence");
    }
}

#[test]
fn quick_search_saves_tag_filter_evidence_when_requested() {
    let Some(dir) = std::env::var_os("AFFINE_QS_TAG_EVIDENCE_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("create evidence dir");

    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let (app, handle, mut window) = open_test_shell(theme);
        let set_query = |window: &mut HeadlessWindow, text: &str| {
            let mut input = window.take_input_handler().expect("search input");
            input.replace_text_in_range(None, text);
            window.set_input_handler(input);
            window.request_frame();
        };
        let render = |name: &str| {
            let image = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.render_to_image().expect("render"))
                    .expect("desktop view")
            });
            image
                .save(dir.join(format!("{name}-{tag}.png")))
                .expect("save evidence image");
        };

        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.state.store.create_doc(
                        "Issue #123",
                        DocMode::Page,
                        None,
                        1_764_320_000_000,
                    );
                    shell.open_search(window, cx);
                })
                .expect("desktop view");
        });
        window.request_frame();
        set_query(&mut window, "#123");
        render("literal-hash");

        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| shell.open_search(window, cx))
                .expect("desktop view");
        });
        window.request_frame();
        set_query(&mut window, "filter");
        render("cmd-tag-filter");

        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.enter_tag_filter_mode(window, cx);
                })
                .expect("desktop view");
        });
        window.request_frame();
        render("submode-tag-filter");
        set_query(&mut window, "arch");
        render("submode-tag-filter-typed");
    }
}

#[test]
fn quick_search_single_source_hover_tag_dots_and_journal_icon() {
    use ui::{Background, MouseMoveEvent, PlatformInput};

    let (app, handle, window) = open_test_shell(ThemeMode::Light);
    // Tag dot color resolution: named token, var(), literal #RRGGBB, and fallback.
    let red_expected = crate::theme_tokens_for(ThemeMode::Light)
        .color("--affine-palette-line-red")
        .expect("red token")
        .to_u32()
        >> 8;
    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                let store = &mut shell.state.store;
                for (id, color) in [
                    ("t-red", "var(--affine-v2-chip-label-red)"),
                    ("t-hex", "#12ab34"),
                    ("t-fallback", ""),
                ] {
                    let _ = store.directory.db_mut().edit_navigation(
                        &NavigationEdit::CreateTag(WorkspaceTag {
                            id: id.into(),
                            name: format!("Tag {id}"),
                            color: color.into(),
                        }),
                        1,
                    );
                }
                store.reindex_all();
                assert_eq!(
                    resolve_tag_dot_color("t-red", store, ThemeMode::Light),
                    red_expected
                );
                assert_eq!(
                    resolve_tag_dot_color("t-hex", store, ThemeMode::Light),
                    0x12ab34
                );
                assert_eq!(
                    resolve_tag_dot_color("t-fallback", store, ThemeMode::Light),
                    0x1e96eb
                );

                let j_id = store.create_doc(
                    "2026-12-05",
                    DocMode::Edgeless,
                    Some("2026-12-05".into()),
                    1_764_320_000_000,
                );
                let mut search = QuickSearchState::default();
                search.set_query("2026-12-05");
                let items = search.items(store);
                assert!(items.iter().any(|item| matches!(
                    item,
                    QuickSearchItem::Doc { doc_id, .. } if doc_id == &j_id
                )));
                assert_eq!(
                    search_doc_icon(&shell.state, &j_id),
                    ui_tokens::icons::TOMORROW.svg.as_bytes()
                );
            })
            .expect("desktop view");
    });

    // Open QuickSearch in tag filter mode, verify single-source hover + 8x8 colored dots.
    app.update(|cx| {
        handle
            .update(cx, |shell, window, cx| {
                shell.open_search(window, cx);
                shell.enter_tag_filter_mode(window, cx);
                shell.state.quick_search.set_query("t-");
                cx.notify();
            })
            .expect("desktop view");
    });
    window.request_frame();

    let row2_center = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let b = window.frame_snapshot().elements["desktop.qs.tag.t-red"].bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            })
            .expect("desktop view")
    });
    window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: row2_center,
        pressed_button: None,
        modifiers: ui::Modifiers::default(),
    }));
    window.request_frame();

    let hovered_index = app.update(|cx| {
        handle
            .update(cx, |shell, _, _| shell.state.quick_search.selected_index)
            .expect("desktop view")
    });
    assert!(
        hovered_index > 0,
        "mouse move onto tag row must update selected_index"
    );

    // Pressing up updates selected_index, and stationary mouse re-renders must NOT steal it back.
    app.update(|cx| {
        AnyWindowHandle::from(handle)
            .update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse("up").expect("key"), cx);
            })
            .expect("desktop window");
    });
    window.request_frame();
    app.update(|cx| {
        handle
            .update(cx, |shell, window, _| {
                assert_eq!(shell.state.quick_search.selected_index, hovered_index - 1);
                let scene = window.rendered_scene();
                let dot_bg = Background::from(ui::rgb(red_expected));
                let dot_bounds = window.frame_snapshot().elements["desktop.qs.tag.t-red"].bounds;
                assert!(
                    scene.quads.iter().any(|q| {
                        (q.bounds.size.width.as_f32() - 8.0).abs() < 0.01
                            && (q.bounds.size.height.as_f32() - 8.0).abs() < 0.01
                            && q.background == dot_bg
                            && dot_bounds.y <= q.bounds.origin.y.as_f32()
                    }),
                    "tag row must paint an 8x8 colored dot"
                );
            })
            .expect("desktop view");
    });
}

#[test]
fn quick_search_creation_icons_block_meta_sidebar_copy_and_split_keycaps() {
    use affine_client::search::{BlockSearchHit, SnippetPart};
    use ui::Background;

    let bounds_for = |window: &Window, id: &str| {
        let b = window.frame_snapshot().elements[id].bounds;
        Bounds::new(point(px(b.x), px(b.y)), size(px(b.width), px(b.height))).scale(1.0)
    };

    // Dynamic Collapse/Expand labels and split keycaps in both themes.
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let tokens = crate::theme_tokens_for(theme);
        let keycap_bg = Background::from(rgba_to_hsla(tokens.background_tertiary));
        let (app, handle, mut window) = open_test_shell(theme);

        for (sidebar_open, positive_query, negative_query) in [
            (true, "Collapse left sidebar", "Expand left sidebar"),
            (false, "Expand left sidebar", "Collapse left sidebar"),
        ] {
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.state.sidebar.open = sidebar_open;
                        shell.open_search(window, cx);
                    })
                    .expect("desktop view");
            });
            window.request_frame();

            let mut input = window.take_input_handler().expect("search input");
            input.replace_text_in_range(None, positive_query);
            window.set_input_handler(input);
            window.request_frame();

            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        let state = shell.state();
                        let items = state
                            .quick_search
                            .items_with_split(&state.store, &state.split);
                        let cmd_idx = items
                            .iter()
                            .position(|item| {
                                *item == QuickSearchItem::Command(QuickCommandId::ToggleSidebar)
                            })
                            .expect("ToggleSidebar must match active sidebar label");
                        assert_eq!(
                            items[cmd_idx].group(),
                            ItemGroup::Command(CommandGroup::Layout),
                            "ToggleSidebar sits in Layout controls"
                        );
                        assert_eq!(
                            items.last().map(QuickSearchItem::group),
                            Some(ItemGroup::Creation),
                            "the rows that create a document close the list"
                        );

                        let row_id = format!("desktop.qs.cmd.{cmd_idx}");
                        let row_bounds = bounds_for(window, &row_id);
                        let scene = window.rendered_scene();
                        let mut keycaps: Vec<_> = scene
                            .quads
                            .iter()
                            .filter(|q| {
                                q.background == keycap_bg
                                    && row_bounds.contains(&q.bounds.center())
                            })
                            .collect();
                        keycaps.sort_by(|a, b| {
                            a.bounds.origin.x.as_f32().total_cmp(&b.bounds.origin.x.as_f32())
                        });
                        assert_eq!(
                            keycaps.len(),
                            2,
                            "{theme:?} sidebar_open={sidebar_open}: expected 2 split keycap pills, got {keycaps:?}"
                        );
                        for keycap in &keycaps {
                            let w = keycap.bounds.size.width.as_f32();
                            let h = keycap.bounds.size.height.as_f32();
                            assert!(w >= 24.0, "keycap min_w 24px, got {w}");
                            assert!((h - 20.0).abs() < 0.01, "keycap height 20px, got {h}");
                        }
                        let mac = cx.platform_info().is_mac();
                        assert_eq!(keybinding_fragment("$mod", mac), if mac { "⌘" } else { "CTRL" });
                        let modifier = keycaps[0];
                        let modifier_glyphs = glyph_centers_above(scene, modifier.order)
                            .filter(|center| modifier.bounds.contains(center))
                            .count();
                        assert_eq!(modifier_glyphs, if mac { 1 } else { 4 });
                        let gap = (keycaps[1].bounds.origin.x - modifier.bounds.right()).as_f32();
                        assert!(
                            (gap - 2.0).abs() < 0.5,
                            "expected 2px gap between split keycaps, got {gap}"
                        );
                    })
                    .expect("desktop view");
            });

            let mut input = window.take_input_handler().expect("search input");
            input.replace_text_in_range(
                Some(0..positive_query.encode_utf16().count()),
                negative_query,
            );
            window.set_input_handler(input);
            window.request_frame();

            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        let state = shell.state();
                        let items = state
                            .quick_search
                            .items_with_split(&state.store, &state.split);
                        assert!(
                            !items.iter().any(|item| {
                                *item == QuickSearchItem::Command(QuickCommandId::ToggleSidebar)
                            }),
                            "sidebar_open={sidebar_open} must not match opposite label {negative_query:?}"
                        );
                    })
                    .expect("desktop view");
            });
        }

        // Block and Creation rows paint their icons and Block rows show the updated time.
        let (edgeless_id, journal_id) = app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let e_id = shell.state.store.create_doc(
                        "Board Notes",
                        DocMode::Edgeless,
                        None,
                        1_764_520_000_000,
                    );
                    let j_id = shell.state.store.create_doc(
                        "2026-12-08",
                        DocMode::Page,
                        Some("2026-12-08".into()),
                        1_764_530_000_000,
                    );
                    shell.open_search(window, cx);
                    shell.state.quick_search.set_query("quasar");
                    let ws_id = shell.state.store.active_workspace().id.clone();
                    shell.state.quick_search.apply_block_hits(
                        &shell.state.store,
                        &shell.state.split,
                        &ws_id,
                        vec![
                            BlockSearchHit {
                                doc_id: e_id.clone(),
                                block_id: "blk-e".into(),
                                snippet: vec![SnippetPart {
                                    text: "quasar".into(),
                                    matched: true,
                                }],
                            },
                            BlockSearchHit {
                                doc_id: j_id.clone(),
                                block_id: "blk-j".into(),
                                snippet: vec![SnippetPart {
                                    text: "quasar".into(),
                                    matched: true,
                                }],
                            },
                        ],
                    );
                    cx.notify();
                    (e_id, j_id)
                })
                .expect("desktop view")
        });
        window.request_frame();
        let atlas = window.sprite_atlas();
        app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    let state = shell.state();
                    let items = state
                        .quick_search
                        .items_with_split(&state.store, &state.split);
                    let scene = window.rendered_scene();
                    let assert_icon = |row_id: &str, icon: &[u8]| {
                        let row = bounds_for(window, row_id);
                        let mut hasher = DefaultHasher::new();
                        icon.hash(&mut hasher);
                        let edge =
                            ui::DevicePixels::from((20.0 * ui::SMOOTH_SVG_SCALE_FACTOR) as i32);
                        let params = ui::RenderSvgParams {
                            path: format!("__binary_svg__{}", hasher.finish()).into(),
                            size: size(edge, edge),
                        };
                        let tile = atlas
                            .get_or_insert_with(params.into(), &mut || Ok(None))
                            .expect("SVG atlas lookup")
                            .expect("expected icon rendered");
                        assert!(
                            scene
                                .monochrome_sprites
                                .iter()
                                .any(|sprite| sprite.tile == tile
                                    && row.contains(&sprite.bounds.center())),
                            "{row_id}: wrong icon"
                        );
                        row
                    };

                    for (mode, icon) in [
                        (DocMode::Page, ui_tokens::icons::NEW_XXX_PAGE.svg),
                        (DocMode::Edgeless, ui_tokens::icons::NEW_XXX_EDGELESS.svg),
                    ] {
                        let index = items
                            .iter()
                            .position(|item| *item == QuickSearchItem::Create(mode))
                            .expect("Creation row");
                        assert_icon(&format!("desktop.qs.cmd.{index}"), icon.as_bytes());
                    }

                    let panel = Background::from(rgba_to_hsla(tokens.background_overlay_panel));
                    let modal = bounds_for(window, "desktop.qs.modal");
                    let panel_order = scene
                        .quads
                        .iter()
                        .find(|quad| quad.bounds == modal && quad.background == panel)
                        .expect("Quick Search panel background")
                        .order;

                    for (doc, block, icon, updated_at_ms) in [
                        (&edgeless_id, "blk-e", EDGELESS_ICON_SVG, 1_764_520_000_000),
                        (
                            &journal_id,
                            "blk-j",
                            ui_tokens::icons::TOMORROW.svg.as_bytes(),
                            1_764_530_000_000,
                        ),
                    ] {
                        let row_id = format!("desktop.qs.block.{doc}.{block}");
                        let row = assert_icon(&row_id, icon);
                        let timestamp_glyphs = glyph_centers_above(scene, panel_order)
                            .filter(|center| row.contains(center) && center.x > row.center().x)
                            .count();
                        // `Dec 1, 2025, 4:26:40 PM` paints one glyph for each character
                        // that is not a space.
                        let text = updated_time(updated_at_ms, &shell.local_zone, Locale::En);
                        assert_eq!(
                            timestamp_glyphs,
                            text.chars().filter(|c| !c.is_whitespace()).count(),
                            "{row_id}: timestamp {text}"
                        );
                    }
                })
                .expect("desktop view");
        });
    }
}
