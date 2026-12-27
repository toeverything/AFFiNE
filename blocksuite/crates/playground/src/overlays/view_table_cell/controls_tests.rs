use std::path::PathBuf;

use blocksuite_playground_doc::{read::TableData, schema::BlockSpec};

use crate::{
    FormFactor, HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme,
    overlays::tests::{Session, open_with_options},
    room_client::DocState,
};

pub(super) fn open_table(width: u32, height: u32, options: PlaygroundOptions) -> Session {
    let session = open_with_options(width, height, options);
    let mut state = DocState::new("table-controls", 42).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Simple table", 1)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    for (id, spec, parent) in [
        (
            "root",
            BlockSpec::Page {
                title: "Simple table".into(),
            },
            None,
        ),
        ("note", BlockSpec::Note { xywh: None }, Some("root")),
        (
            "table",
            BlockSpec::Table {
                rows: vec![
                    vec!["Item".into(), "Status".into()],
                    vec!["Draft".into(), "Ready".into()],
                ],
            },
            Some("note"),
        ),
    ] {
        page.add_block(id, spec, parent, None, 2).unwrap();
    }
    session.view(|view, cx| view.set_document(state, cx));
    session.settle();
    session
}

fn save_evidence(session: &Session, filename: &str) {
    let Some(dir) = std::env::var_os("TABLE_EVIDENCE_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    session.app.update(|cx| {
        session
            .window
            .update(cx, |_, window, _| {
                window
                    .render_to_image()
                    .unwrap()
                    .save(dir.join(filename))
                    .unwrap();
            })
            .unwrap();
    });
}

/// Coordinates inside a cell, with an inset from its right and bottom edges.
pub(super) fn cell_point(session: &Session, index: usize, right: f32, bottom: f32) -> (f32, f32) {
    session.view(|view, _| {
        let layout = view.flow_layout().unwrap();
        let block = layout.block("table").unwrap();
        let rect = block.body.table_cells[index].rect;
        let geometry = view.current_page_geometry(view.window_size.0);
        (
            geometry.column_x + block.x + rect.right() - right,
            view.topbar_height() + block.y + rect.bottom() - bottom - view.scroll_y,
        )
    })
}

#[test]
fn table_controls_follow_host_and_embedding_in_narrow_viewports() {
    for (width, height, hide_chrome, form_factor, touch) in [
        (580, 800, true, FormFactor::Desktop, false),
        (560, 800, true, FormFactor::Desktop, false),
        (390, 844, false, FormFactor::Desktop, true),
        (390, 844, true, FormFactor::Phone, true),
    ] {
        let session = open_table(
            width,
            height,
            PlaygroundOptions {
                hide_chrome,
                form_factor,
                ..Default::default()
            },
        );
        let (x, y) = cell_point(&session, 0, 60.0, 18.0);
        session.press(x, y, 1);
        session.release(x, y);
        assert!(session.view(|view, _| view.active_table_cell().is_some()));

        let (x, y) = cell_point(&session, 2, 60.0, 2.0);
        session.pointer(x, y, false);
        let frame = session.settle();
        if width == 580 {
            save_evidence(&session, "narrow-desktop.png");
        }
        assert_eq!(
            frame.elements.contains_key("overlay.table_toolbar"),
            touch,
            "{width}x{height}, {form_factor:?}, hide_chrome={hide_chrome}"
        );
        for id in [
            "overlay.table_hover.row_pill",
            "overlay.table_hover.col_pill",
            "overlay.table_col_resize.col-0",
            "overlay.table_hover.add_row",
        ] {
            assert_eq!(
                frame.elements.contains_key(id),
                !touch,
                "{width}x{height}: {id}"
            );
        }
        let (x, y) = cell_point(&session, 1, 2.0, 18.0);
        session.pointer(x, y, false);
        assert_eq!(
            session
                .settle()
                .elements
                .contains_key("overlay.table_hover.add_col"),
            !touch,
            "{width}x{height}: add column"
        );
    }
}

pub(super) fn table_data(session: &Session) -> TableData {
    session.view(|view, _| {
        view.page()
            .unwrap()
            .read_table_block("table")
            .unwrap()
            .unwrap()
    })
}

#[test]
fn table_axis_swatches_write_v2_keys_and_clear_in_one_undo_step() {
    for (theme, suffix) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let session = open_table(
            580,
            800,
            PlaygroundOptions {
                theme,
                hide_chrome: true,
                form_factor: FormFactor::Desktop,
                ..Default::default()
            },
        );
        let set_color = |pill: &str, slug: &str| {
            let (x, y) = cell_point(&session, 0, 60.0, 18.0);
            session.pointer(x, y, false);
            session.click(&session.settle(), &format!("overlay.table_hover.{pill}"));
            let menu = session.settle();
            session.click(&menu, "overlay.table_toolbar.axis_menu.bg_color");
            let sub = session.settle();
            if pill == "row_pill" && slug == "blue" {
                save_evidence(&session, &format!("palette-{suffix}.png"));
            }
            session.click(&sub, &format!("overlay.table_toolbar.axis_menu.bg_{slug}"));
            session.settle();
        };
        let before = table_data(&session);
        for (pill, is_row) in [("row_pill", true), ("col_pill", false)] {
            let color = || {
                let table = table_data(&session);
                if is_row {
                    table.rows[0].background_color.clone()
                } else {
                    table.columns[0].background_color.clone()
                }
            };
            for slug in [
                "blue", "green", "grey", "orange", "purple", "red", "teal", "yellow",
            ] {
                set_color(pill, slug);
                let key = format!("var(--affine-v2-table-headerBackground-{slug})");
                assert_eq!(color().as_deref(), Some(key.as_str()), "{theme:?} {pill}");
                if is_row && slug == "blue" {
                    save_evidence(&session, &format!("colored-header-{suffix}.png"));
                }
                set_color(pill, "default");
                assert_eq!(color(), None);
                session.undo();
                assert_eq!(color().as_deref(), Some(key.as_str()));
                session.undo();
                assert_eq!(table_data(&session), before);
            }
        }
    }
}

#[test]
fn short_desktop_table_axis_menus_scroll_to_delete() {
    const MENU: &str = "overlay.table_toolbar.axis_menu";
    const DELETE: &str = "overlay.table_toolbar.axis_menu.delete";
    for (pill, is_row) in [("row_pill", true), ("col_pill", false)] {
        let session = open_table(
            560,
            240,
            PlaygroundOptions {
                hide_chrome: true,
                form_factor: FormFactor::Desktop,
                ..Default::default()
            },
        );
        let before = table_data(&session);
        let (x, y) = cell_point(&session, 0, 60.0, 18.0);
        session.pointer(x, y, false);
        session.click(&session.settle(), &format!("overlay.table_hover.{pill}"));
        let frame = session.settle();
        let menu = frame.elements[MENU].bounds;
        assert!(menu.y >= 8.0 && menu.y + menu.height <= 232.0, "{menu:?}");
        let visible_delete = |frame: &ui::FrameSnapshot| {
            frame.elements.get(DELETE).is_some_and(|item| {
                let mid = item.bounds.y + item.bounds.height * 0.5;
                mid >= item.content_mask.y && mid < item.content_mask.y + item.content_mask.height
            })
        };
        assert!(!visible_delete(&frame));
        let initial_delete = frame.elements.get(DELETE).cloned();

        let position = ui::point(
            ui::px(menu.x + menu.width * 0.5),
            ui::px(menu.y + menu.height * 0.5),
        );
        session.pointer(position.x.into(), position.y.into(), false);
        session
            .headless
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position,
                delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(-220.0))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        let frame = session.settle();
        assert!(
            visible_delete(&frame),
            "{pill}: menu={menu:?} initial={initial_delete:?} final={:?}",
            frame.elements.get(DELETE),
        );
        session.click(&frame, DELETE);
        let after = table_data(&session);
        assert_eq!(
            after.rows,
            if is_row {
                &before.rows[1..]
            } else {
                &before.rows[..]
            }
        );
        assert_eq!(
            after.columns,
            if is_row {
                &before.columns[..]
            } else {
                &before.columns[1..]
            }
        );
    }
}

#[test]
fn table_cell_formats_and_wraps_selection_in_single_undo_steps() {
    use ui::{EntityInputHandler, KeyDownEvent, Keystroke, Modifiers, PlatformInput};
    use y_octo::{Any, TextDeltaOp};

    for (theme, name) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let session = open_table(
            1280,
            800,
            PlaygroundOptions {
                theme,
                ..Default::default()
            },
        );
        let (x, y) = cell_point(&session, 0, 60.0, 18.0);
        session.press(x, y, 3);
        session.release(x, y);
        let text = || {
            table_data(&session).cells[&("row-0".into(), "col-0".into())]
                .text
                .clone()
        };
        let has_mark = |mark| {
            text().delta.iter().any(|op| matches!(
            op,
            TextDeltaOp::Insert { format: Some(attrs), .. } if attrs.get(mark) == Some(&Any::True)
        ))
        };
        save_evidence(&session, &format!("before-table-{name}.png"));
        for (key, shift, mark) in [
            ("b", false, "bold"),
            ("i", false, "italic"),
            ("u", false, "underline"),
            ("s", true, "strike"),
            ("e", false, "code"),
        ] {
            let shortcut = || {
                session
                    .headless
                    .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                        keystroke: Keystroke {
                            key: key.into(),
                            modifiers: Modifiers {
                                platform: true,
                                control: true,
                                shift,
                                ..Default::default()
                            },
                            key_char: None,
                        },
                        is_held: false,
                        prefer_character_input: false,
                    }));
                session.settle();
            };
            shortcut();
            assert!(has_mark(mark), "{mark}");
            shortcut();
            assert!(!has_mark(mark), "{mark} toggles off");
            session.undo();
            assert!(has_mark(mark), "{mark} returns in one undo");
        }
        session.settle();
        save_evidence(&session, &format!("after-table-{name}.png"));
        for (open, close) in [
            ("(", ")"),
            ("[", "]"),
            ("{", "}"),
            ("\"", "\""),
            ("'", "'"),
            ("`", "`"),
        ] {
            session.view(|view, _| view.table_cell.as_mut().unwrap().input.select_all());
            session.key(open);
            assert_eq!(text().plain, format!("{open}Item{close}"));
            assert_eq!(
                session.view(|view, _| view.active_table_cell().unwrap().input.selection.clone()),
                1..5
            );
            assert!(has_mark("bold"));
            assert!(has_mark("code"));
            session.undo();
            assert_eq!(text().plain, "Item");
        }

        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.table_cell.as_mut().unwrap().input.select_all();
                    view.replace_and_mark_text_in_range(None, "[", Some(1..1), window, cx);
                })
                .unwrap();
        });
        session.key("[");
        assert_eq!(text().plain, "Item", "preedit must not write a pair");
        session.key("escape");
        session.view(|view, _| view.table_cell.as_mut().unwrap().input.select(4..4));
        session.type_text("[[");
        assert_eq!(text().plain, "Item@");
        assert!(
            session
                .settle()
                .elements
                .contains_key("overlay.linked_doc_menu")
        );
    }
}

#[test]
fn table_cell_implicit_replacement_wraps_and_explicit_replacement_does_not() {
    use ui::EntityInputHandler;

    let session = open_table(900, 540, PlaygroundOptions::default());
    let (x, y) = cell_point(&session, 0, 60.0, 18.0);
    session.press(x, y, 3);
    session.release(x, y);

    for (range, expected, selection) in [(None, "[Item]", 1..5), (Some(0..4), "[", 1..1)] {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.table_cell.as_mut().unwrap().input.select_all();
                    view.replace_text_in_range(range, "[", window, cx);
                })
                .unwrap();
        });
        let text = || {
            table_data(&session).cells[&("row-0".into(), "col-0".into())]
                .text
                .plain
                .clone()
        };
        assert_eq!(text(), expected);
        session.view(|view, _| {
            assert_eq!(view.active_table_cell().unwrap().input.selection, selection);
        });
        session.undo();
        assert_eq!(text(), "Item");
    }
}

#[test]
fn column_axis_menu_opens_below_pill_and_flips_above_without_occlusion() {
    use blocksuite_playground_doc::schema::ParagraphType;
    const MENU: &str = "overlay.table_toolbar.axis_menu";
    const PILL: &str = "overlay.table_hover.col_pill";
    const DELETE: &str = "overlay.table_toolbar.axis_menu.delete";

    for (theme, tag) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        for (spacer_lines, vp_h, expect_below) in
            [(0, 800_u32, true), (14, 800, false), (5, 420, false)]
        {
            let session = open_with_options(
                1280,
                vp_h,
                PlaygroundOptions {
                    theme,
                    form_factor: FormFactor::Desktop,
                    ..Default::default()
                },
            );
            let mut state = DocState::new("table-axis-placement", 42).unwrap();
            state
                .workspace
                .create_page(HOME_PAGE_ID, "Axis placement", 1)
                .unwrap();
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Axis placement".into(),
                },
                None,
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                3,
            )
            .unwrap();
            for i in 0..spacer_lines {
                page.add_block(
                    &format!("p{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Spacer {i}"),
                    },
                    Some("note"),
                    None,
                    4 + i as u64,
                )
                .unwrap();
            }
            page.add_block(
                "table",
                BlockSpec::Table {
                    rows: vec![
                        vec!["Item".into(), "Status".into()],
                        vec!["Draft".into(), "Ready".into()],
                    ],
                },
                Some("note"),
                None,
                50,
            )
            .unwrap();
            session.view(|view, cx| view.set_document(state, cx));
            session.settle();

            let (x, y) = cell_point(&session, 0, 60.0, 18.0);
            session.pointer(x, y, false);
            session.click(&session.settle(), PILL);
            let frame = session.settle();
            let pill = frame.elements[PILL].bounds;
            let menu = frame.elements[MENU].bounds;
            if expect_below {
                assert!(
                    menu.y >= pill.bottom(),
                    "{tag} {spacer_lines} {vp_h}: menu={menu:?} should open below pill={pill:?}"
                );
            } else {
                assert!(
                    menu.bottom() <= pill.y,
                    "{tag} {spacer_lines} {vp_h}: menu={menu:?} should flip above pill={pill:?}"
                );
            }
            assert!(
                menu.y >= 40.0 + 8.0 - 0.5 && menu.bottom() <= vp_h as f32 - 8.0 + 0.5,
                "{tag} {spacer_lines} {vp_h}: menu={menu:?} outside viewport"
            );
            if vp_h == 800 && (spacer_lines == 0 || spacer_lines == 14) {
                let kind = if spacer_lines == 0 { "top" } else { "low" };
                save_evidence(&session, &format!("after-axis-menu-{kind}-{tag}.png"));
            }
            if vp_h == 420 {
                let pos = ui::point(
                    ui::px(menu.x + menu.width * 0.5),
                    ui::px(menu.y + menu.height * 0.5),
                );
                session.pointer(pos.x.into(), pos.y.into(), false);
                session
                    .headless
                    .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                        position: pos,
                        delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(-260.0))),
                        modifiers: ui::Modifiers::default(),
                        touch_phase: ui::TouchPhase::Moved,
                        source: ui::ScrollSource::Pointer,
                    }));
                let scrolled = session.settle();
                let del = &scrolled.elements[DELETE];
                let mid = del.bounds.y + del.bounds.height * 0.5;
                assert!(
                    mid >= del.content_mask.y && mid < del.content_mask.bottom(),
                    "medium-short viewport should scroll to Delete"
                );
            }
        }
    }
}

#[test]
fn edgeless_active_note_column_axis_menu_opens_below_pill_and_flips_without_occlusion() {
    use crate::PlaygroundMode;
    const MENU: &str = "overlay.table_toolbar.axis_menu";
    const PILL: &str = "overlay.table_hover.col_pill";

    for (theme, tag) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        for (pan_y, expect_below, kind) in [(-40.0_f32, true, "top"), (-440.0_f32, false, "low")] {
            let session = open_with_options(
                1280,
                800,
                PlaygroundOptions {
                    theme,
                    mode: PlaygroundMode::Edgeless,
                    ..Default::default()
                },
            );
            let mut state = DocState::new("active-note-axis", 42).unwrap();
            state
                .workspace
                .create_page(HOME_PAGE_ID, "Active note axis", 1)
                .unwrap();
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            for (id, spec, parent) in [
                (
                    "root",
                    BlockSpec::Page {
                        title: "Active note axis".into(),
                    },
                    None,
                ),
                (
                    "note",
                    BlockSpec::Note {
                        xywh: Some("[0,0,640,320]".into()),
                    },
                    Some("root"),
                ),
                (
                    "table",
                    BlockSpec::Table {
                        rows: vec![
                            vec!["Item".into(), "Status".into()],
                            vec!["Draft".into(), "Ready".into()],
                        ],
                    },
                    Some("note"),
                ),
            ] {
                page.add_block(id, spec, parent, None, 2).unwrap();
            }
            session.view(|view, cx| view.set_document(state, cx));
            session.settle();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.set_edgeless_camera(-120.0, pan_y, 1.0, cx);
                        assert!(v.edgeless_begin_inline_edit("note", w, cx));
                    })
                    .unwrap();
            });
            session.settle();

            // Focus cell (0, 0) via active_overlay_target cell rect.
            let (cx_pt, cy_pt) = session.app.update(|cx| {
                session
                    .window
                    .read(cx)
                    .unwrap()
                    .active_overlay_target()
                    .and_then(|(_, l, t)| {
                        let b = l.block("table")?;
                        let c = b.body.table_cells.first()?;
                        let r = t?.rect_to_screen(&crate::block_flow::FlowRect::new(
                            b.x + c.rect.x + c.rect.w * 0.5,
                            b.y + c.rect.y + c.rect.h * 0.5,
                            0.0,
                            0.0,
                        ));
                        Some((r.x, r.y))
                    })
                    .expect("active note table cell")
            });
            session
                .headless
                .simulate_click(ui::point(ui::px(cx_pt), ui::px(cy_pt)));
            session.platform.run_until_parked();
            let frame_before = session.settle();
            assert!(
                frame_before.elements.contains_key(PILL),
                "{tag} {kind}: missing col_pill"
            );
            session.click(&frame_before, PILL);
            let frame = session.settle();
            let pill = frame.elements[PILL].bounds;
            let menu = frame.elements[MENU].bounds;
            if expect_below {
                assert!(
                    menu.y >= pill.bottom() - 0.5,
                    "{tag} {kind}: menu={menu:?} should open below pill={pill:?}"
                );
            } else {
                assert!(
                    menu.bottom() <= pill.y + 0.5,
                    "{tag} {kind}: menu={menu:?} should flip above pill={pill:?}"
                );
            }
            assert!(
                menu.y >= 40.0 + 8.0 - 0.5 && menu.bottom() <= 800.0 - 8.0 + 0.5,
                "{tag} {kind}: menu={menu:?} outside viewport/topbar"
            );
            save_evidence(&session, &format!("after-edgeless-axis-{kind}-{tag}.png"));
        }
    }
}

#[test]
fn table_axis_menu_delete_icon_turns_danger_red_on_hover() {
    const DELETE: &str = "overlay.table_toolbar.axis_menu.delete";
    let approx_eq = |a: ui::Hsla, b: ui::Hsla| {
        let ra = ui::Rgba::from(a);
        let rb = ui::Rgba::from(b);
        (ra.r - rb.r).abs() < 0.02
            && (ra.g - rb.g).abs() < 0.02
            && (ra.b - rb.b).abs() < 0.02
            && (ra.a - rb.a).abs() < 0.02
    };
    for theme in [crate::PlaygroundTheme::Light, crate::PlaygroundTheme::Dark] {
        let palette = theme.palette();
        let session = open_table(
            1280,
            800,
            PlaygroundOptions {
                theme,
                hide_chrome: true,
                form_factor: FormFactor::Desktop,
                ..Default::default()
            },
        );
        let (x, y) = cell_point(&session, 0, 60.0, 18.0);
        session.pointer(x, y, false);
        session.click(&session.settle(), "overlay.table_hover.row_pill");
        let row = session.settle().elements[DELETE].bounds;

        let slot_colors = || {
            let mut colors = Vec::new();
            session.app.update(|cx| {
                let _ = session.window.update(cx, |_, window, _| {
                    let scale = window.scale_factor();
                    for sprite in &window.rendered_scene().monochrome_sprites {
                        let b = crate::test_scene::logical_rect(&sprite.bounds, scale);
                        let cx = b.x + b.w * 0.5;
                        let cy = b.y + b.h * 0.5;
                        if cx >= row.x
                            && cx <= row.x + 32.0
                            && cy >= row.y
                            && cy <= row.y + row.height
                        {
                            colors.push(sprite.color);
                        }
                    }
                });
            });
            colors
        };

        session.pointer(1.0, 1.0, false);
        let _ = session.settle();
        let rest = slot_colors();
        assert!(
            rest.iter().any(|&c| approx_eq(c, palette.icon)),
            "{theme:?}: expected rest icon color {:?}, got {rest:?}",
            palette.icon,
        );

        session.pointer(row.x + row.width * 0.5, row.y + row.height * 0.5, false);
        let _ = session.settle();
        let hovered = slot_colors();
        assert!(
            hovered.iter().any(|&c| approx_eq(c, palette.error)),
            "{theme:?}: expected hover icon color {:?}, got {hovered:?}",
            palette.error,
        );
    }
}
