//! End-to-end tests for Edgeless Active Note interactions under camera zoom and pan, and the
//! shared harness the Active Note media tests reuse:
//! - Page controls (to-do, code language picker, inline link popup)
//! - Simple Table pointer mapping, drag selection, controls, and focus release
//! - Database `Status` popover and `+ New record` writes, V1 reopen, and one-step undo

use std::time::Duration;

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{DatabaseAuthoringHitKind, DatabaseHitKind},
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ListType, ParagraphType},
    session::WorkspaceSession,
};
use ui::{
    AppContext, Application, HeadlessPlatform, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, WindowOptions, point, px,
};
use y_octo::{Any, TextAttributes};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    room_client::DocState, showcase::seed_showcase_doc,
};

use super::edgeless_canvas_media_tests::{frame, keystroke, save_evidence};

pub(super) type TestHandles = (
    std::rc::Rc<HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
);

pub(super) fn is_editing_note(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
) -> bool {
    app.update(|cx| {
        win.read(cx)
            .unwrap()
            .edgeless
            .authoring
            .editing_spatial_block()
            .is_some()
    })
}

pub(super) fn spawn_edgeless_view(doc: DocState, theme: PlaygroundTheme) -> TestHandles {
    spawn_edgeless_view_with(doc, theme, false)
}

pub(super) fn spawn_edgeless_view_with(
    doc: DocState,
    theme: PlaygroundTheme,
    edgeless_readonly: bool,
) -> TestHandles {
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app
        .update(|cx| {
            cx.open_window(WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    let mut view = PlaygroundView::with_options(
                        PlaygroundOptions {
                            theme,
                            mode: PlaygroundMode::Edgeless,
                            edgeless_readonly,
                            ..Default::default()
                        },
                        cx,
                    );
                    view.set_document(doc, cx);
                    view
                })
            })
        })
        .unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    platform.run_until_parked();
    let _ = frame(&app, win, &hw);
    (platform, app, win, hw)
}

pub(super) fn click_pt(
    platform: &HeadlessPlatform,
    hw: &ui::HeadlessWindow,
    x: f32,
    y: f32,
    click_count: usize,
    modifiers: Modifiers,
) {
    let pos = point(px(x), px(y));
    hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: pos,
        modifiers,
        click_count,
        first_mouse: false,
    }));
    hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: pos,
        modifiers,
        click_count,
    }));
    platform.run_until_parked();
}

pub(super) fn mouse(
    hw: &ui::HeadlessWindow,
    platform: &HeadlessPlatform,
    kind: &str,
    x: f32,
    y: f32,
) {
    let position = point(px(x), px(y));
    let modifiers = Modifiers::default();
    hw.dispatch_input(match kind {
        "down" => PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        "up" => PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count: 1,
        }),
        pressed => PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: (pressed == "drag").then_some(MouseButton::Left),
            modifiers,
        }),
    });
    platform.run_until_parked();
}

pub(super) fn center(b: &ui::SnapshotRect) -> (f32, f32) {
    (b.x + b.width * 0.5, b.y + b.height * 0.5)
}

pub(super) fn undo(app: &ui::ApplicationHandle, win: ui::WindowHandle<PlaygroundView>) {
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let _ = v.page_mut().unwrap().undo();
            v.refresh_document();
            cx.notify();
        })
        .unwrap();
    });
}

pub(super) fn reopen_v1(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
) -> blocksuite_playground_doc::read::PageSnapshot {
    let v1 = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .page()
            .unwrap()
            .encode_update_v1()
            .unwrap()
    });
    let mut reopened = WorkspaceSession::new("reopen", 97).unwrap();
    let page = reopened.ensure_page(HOME_PAGE_ID).unwrap();
    page.apply_remote_update_v1(&v1).unwrap();
    page.read_page_snapshot().unwrap()
}

pub(super) fn child_ids(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    id: &str,
) -> Vec<String> {
    app.update(|cx| {
        let snap = win.read(cx).unwrap().page_snapshot().unwrap().clone();
        snap.block(id)
            .unwrap()
            .children
            .iter()
            .map(|c| c.id.clone())
            .collect()
    })
}

pub(super) fn first_note_id(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
) -> String {
    app.update(|cx| {
        win.read(cx)
            .unwrap()
            .page_snapshot()
            .unwrap()
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|c| matches!(c.content, BlockContent::Note { .. }))
            .map(|c| c.id.clone())
            .unwrap()
    })
}

pub(super) fn type_ascii(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    hw: &ui::HeadlessWindow,
    platform: &HeadlessPlatform,
    text: &str,
) {
    for ch in text.chars() {
        keystroke(
            app,
            win,
            hw,
            platform,
            &ch.to_string(),
            Modifiers::default(),
        );
    }
}

pub(super) fn new_page_doc(room: &str, client_id: u64) -> DocState {
    let mut doc = DocState::new(room, client_id).unwrap();
    doc.workspace
        .create_page(HOME_PAGE_ID, "Active Note Test", 1)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    let _ = page.add_block(
        "root",
        BlockSpec::Page {
            title: "Active Note Test".into(),
        },
        None,
        None,
        1,
    );
    doc
}

pub(super) fn enter_note_edit(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    hw: &ui::HeadlessWindow,
    platform: &HeadlessPlatform,
    note_id: &str,
    pan: (f32, f32),
    zoom: f32,
) {
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_edgeless_camera(pan.0, pan.1, zoom, cx);
            assert!(v.edgeless_begin_inline_edit(note_id, w, cx));
        })
        .unwrap();
    });
    platform.run_until_parked();
    let _ = frame(app, win, hw);
}

#[test]
fn active_note_controls_at_multiple_zooms_and_pan() {
    let mut doc = new_page_doc("active-note-zoom", 51);
    let _ = doc
        .workspace
        .page_mut(HOME_PAGE_ID)
        .unwrap()
        .structural_edit(100, |p| {
            p.add_block(
                "note-1",
                BlockSpec::Note {
                    xywh: Some("[0,0,640,480]".into()),
                },
                Some("root"),
                None,
                100,
            )?;
            p.add_block(
                "todo-1",
                BlockSpec::List {
                    list_type: ListType::Todo,
                    text: "Ship Active Note".into(),
                    checked: false,
                    order: None,
                },
                Some("note-1"),
                None,
                100,
            )?;
            p.add_block(
                "code-1",
                BlockSpec::Code {
                    language: Some("Rust".into()),
                    text: "fn main() {}".into(),
                    caption: String::new(),
                },
                Some("note-1"),
                None,
                100,
            )?;
            p.add_block(
                "link-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Visit AFFiNE".into(),
                },
                Some("note-1"),
                None,
                100,
            )?;
            let mut attrs = TextAttributes::new();
            attrs.insert("link".into(), Any::String("https://affine.pro".into()));
            p.format_text("link-p", "prop:text", 6, 6, attrs, 100)?;
            Ok(())
        });

    let (platform, app, win, hw) = spawn_edgeless_view(doc, PlaygroundTheme::Light);
    let mut expected_checked = false;

    for (idx, (zoom, pan_x, pan_y)) in [
        (0.75_f32, -140.0_f32, -90.0_f32),
        (1.0_f32, -40.0_f32, -30.0_f32),
        (1.5_f32, -30.0_f32, -20.0_f32),
    ]
    .into_iter()
    .enumerate()
    {
        enter_note_edit(&app, win, &hw, &platform, "note-1", (pan_x, pan_y), zoom);

        let snap = frame(&app, win, &hw);
        let cb = snap
            .elements
            .get("page.block.todo-1.checkbox")
            .unwrap_or_else(|| panic!("missing todo checkbox at zoom={zoom}"))
            .bounds;
        click_pt(
            &platform,
            &hw,
            cb.x + cb.width * 0.5,
            cb.y + cb.height * 0.5,
            1,
            Modifiers::default(),
        );
        expected_checked = !expected_checked;
        let v1_bytes = app.update(|cx| {
            win.read(cx)
                .unwrap()
                .page()
                .unwrap()
                .encode_update_v1()
                .unwrap()
        });
        let mut reopened = WorkspaceSession::new("reopen", 99).unwrap();
        let reopened_page = reopened.ensure_page(HOME_PAGE_ID).unwrap();
        reopened_page.apply_remote_update_v1(&v1_bytes).unwrap();
        match &reopened_page
            .read_page_snapshot()
            .unwrap()
            .block("todo-1")
            .unwrap()
            .content
        {
            BlockContent::List { checked, .. } => {
                assert_eq!(*checked, expected_checked, "todo mismatch at zoom={zoom}");
            }
            other => panic!("expected List, got {other:?}"),
        }

        let code_screen = app
            .update(|cx| {
                win.read(cx)
                    .unwrap()
                    .active_overlay_target()
                    .and_then(|(_, l, t)| Some(t?.rect_to_screen(&l.block("code-1")?.rect())))
            })
            .expect("code rect");
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(code_screen.x + 40.0), px(code_screen.y + 18.0)),
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        platform.run_until_parked();
        let snap = frame(&app, win, &hw);
        let lang_b = snap
            .elements
            .get("page.block.code-1.toolbar.language")
            .unwrap_or_else(|| panic!("missing code language button at zoom={zoom}"))
            .bounds;
        click_pt(
            &platform,
            &hw,
            lang_b.x + lang_b.width * 0.5,
            lang_b.y + lang_b.height * 0.5,
            1,
            Modifiers::default(),
        );
        platform.advance_clock(Duration::from_millis(200));
        let _ = frame(&app, win, &hw);
        assert!(
            app.update(|cx| {
                win.read(cx)
                    .unwrap()
                    .overlays()
                    .code_lang_picker()
                    .is_some()
            }),
            "code lang picker should open at zoom={zoom}"
        );
        if idx == 0 {
            save_evidence(&app, win, "active-note-controls-zoom075-light.png");
        } else if idx == 1 {
            save_evidence(&app, win, "active-note-controls-zoom100-light.png");
            app.update(|cx| {
                win.update(cx, |v, _, cx| v.set_theme(PlaygroundTheme::Dark, cx))
                    .unwrap();
            });
            platform.run_until_parked();
            let _ = frame(&app, win, &hw);
            save_evidence(&app, win, "active-note-controls-zoom100-dark.png");
            app.update(|cx| {
                win.update(cx, |v, _, cx| v.set_theme(PlaygroundTheme::Light, cx))
                    .unwrap();
            });
            platform.run_until_parked();
        }
        keystroke(&app, win, &hw, &platform, "escape", Modifiers::default());
        let _ = frame(&app, win, &hw);

        let link_screen = app
            .update(|cx| {
                win.read(cx)
                    .unwrap()
                    .active_overlay_target()
                    .and_then(|(_, l, t)| {
                        let b = l.block("link-p")?;
                        let txt = b.body.text.as_ref()?;
                        let deco = txt.layout.decorations().first()?;
                        Some(t?.rect_to_screen(&FlowRect::new(
                            b.x + txt.x + f32::from(deco.bounds.origin.x),
                            b.y + txt.y + f32::from(deco.bounds.origin.y),
                            f32::from(deco.bounds.size.width),
                            f32::from(deco.bounds.size.height),
                        )))
                    })
            })
            .expect("link rect");
        click_pt(
            &platform,
            &hw,
            link_screen.x + link_screen.w * 0.5,
            link_screen.y + link_screen.h * 0.5,
            1,
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
        );
        let _ = frame(&app, win, &hw);
        assert!(
            app.update(|cx| win.read(cx).unwrap().overlays().link_popup().is_some()),
            "link popup should open on Alt-click at zoom={zoom}"
        );
    }
}

#[test]
fn active_note_simple_table_maps_pointer_through_camera_and_releases_focus_outside() {
    let mut doc = new_page_doc("active-note-table", 52);
    let _ = doc
        .workspace
        .page_mut(HOME_PAGE_ID)
        .unwrap()
        .structural_edit(200, |p| {
            p.add_block(
                "note-tbl",
                BlockSpec::Note {
                    xywh: Some("[0,0,640,420]".into()),
                },
                Some("root"),
                None,
                200,
            )?;
            p.add_block(
                "tbl-1",
                BlockSpec::Table {
                    rows: vec![
                        vec!["Hello World".into(), "".into()],
                        vec!["".into(), "".into()],
                    ],
                },
                Some("note-tbl"),
                None,
                200,
            )?;
            p.add_block(
                "para-after",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Outside ".into(),
                },
                Some("note-tbl"),
                None,
                200,
            )?;
            Ok(())
        });

    let (platform, app, win, hw) = spawn_edgeless_view(doc, PlaygroundTheme::Light);
    enter_note_edit(&app, win, &hw, &platform, "note-tbl", (-60.0, -40.0), 0.75);

    // Screen point of UTF-16 offset `off` in the first cell, through the camera.
    let caret_screen = |off: usize| {
        app.update(|cx| {
            let v = win.read(cx).unwrap();
            let (_, l, t) = v.active_overlay_target()?;
            let b = l.block("tbl-1")?;
            let c = b.body.table_cells.first()?;
            let (x, line) = c.text.caret(off);
            let lh = c.text.line_height();
            let r = t?.rect_to_screen(&FlowRect::new(
                b.x + c.text_origin.0 + x,
                b.y + c.text_origin.1 + line as f32 * lh + lh * 0.5,
                0.0,
                0.0,
            ));
            Some((r.x, r.y, c.row_id.clone(), c.column_id.clone()))
        })
        .expect("table cell")
    };
    let selection = || {
        app.update(|cx| {
            win.read(cx)
                .unwrap()
                .active_table_cell()
                .map(|c| c.input.shown_selection().0)
        })
    };

    // Click lands on the clicked character, not on Page-column geometry.
    let (x5, y5, row_id, col_id) = caret_screen(5);
    click_pt(&platform, &hw, x5, y5, 1, Modifiers::default());
    assert_eq!(selection(), Some(5..5));

    // A drag across the text selects it all.
    let (x0, y0, ..) = caret_screen(0);
    let (x11, y11, ..) = caret_screen(11);
    mouse(&hw, &platform, "down", x0 + 0.5, y0);
    mouse(&hw, &platform, "drag", (x0 + x11) * 0.5, y11);
    mouse(&hw, &platform, "drag", x11 + 2.0, y11);
    mouse(&hw, &platform, "up", x11 + 2.0, y11);
    assert_eq!(selection(), Some(0..11));

    let snap = frame(&app, win, &hw);
    for id in [
        "page.table_cell_focus",
        "page.selection",
        "overlay.table_hover.add_row",
        "overlay.table_hover.add_col",
        "overlay.table_hover.add_corner",
        "overlay.table_hover.col_pill",
        "overlay.table_hover.row_pill",
    ] {
        assert!(snap.elements.contains_key(id), "missing {id}");
    }
    save_evidence(&app, win, "active-note-table-zoom075-light.png");

    // The add-row bar appends one row in one undo step.
    let rows = |app: &ui::ApplicationHandle| {
        app.update(|cx| {
            match &win
                .read(cx)
                .unwrap()
                .page_snapshot()
                .unwrap()
                .block("tbl-1")
                .unwrap()
                .content
            {
                BlockContent::Table(t) => t.rows.len(),
                other => panic!("expected Table, got {other:?}"),
            }
        })
    };
    let (ax, ay) = center(&snap.elements["overlay.table_hover.add_row"].bounds);
    click_pt(&platform, &hw, ax, ay, 1, Modifiers::default());
    assert_eq!(rows(&app), 3);
    undo(&app, win);
    assert_eq!(rows(&app), 2);

    // A click outside the table releases the cell so typing goes to the paragraph.
    let _ = frame(&app, win, &hw);
    let (px_o, py_o) = app
        .update(|cx| {
            let v = win.read(cx).unwrap();
            let (_, l, t) = v.active_overlay_target()?;
            let r = t?.rect_to_screen(&l.block("para-after")?.rect());
            Some((r.x + r.w - 4.0, r.y + r.h * 0.5))
        })
        .expect("para rect");
    click_pt(&platform, &hw, px_o, py_o, 1, Modifiers::default());
    assert!(app.update(|cx| win.read(cx).unwrap().active_table_cell().is_none()));
    type_ascii(&app, win, &hw, &platform, "OK");
    let _ = frame(&app, win, &hw);

    let (cell_text, para_text) = app.update(|cx| {
        let snap = win.read(cx).unwrap().page_snapshot().unwrap();
        let cell_text = match &snap.block("tbl-1").unwrap().content {
            BlockContent::Table(t) => t
                .cells
                .get(&(row_id.clone(), col_id.clone()))
                .map(|c| c.text.plain.clone())
                .unwrap_or_default(),
            other => panic!("expected Table, got {other:?}"),
        };
        let para_text = match &snap.block("para-after").unwrap().content {
            BlockContent::Paragraph { text, .. } => text.plain.clone(),
            other => panic!("expected Paragraph, got {other:?}"),
        };
        (cell_text, para_text)
    });
    assert_eq!(cell_text, "Hello World");
    assert!(para_text.contains("OK"));
}

#[test]
fn active_note_database_status_and_new_record_persist_and_undo_in_one_step() {
    let (platform, app, win, hw) =
        spawn_edgeless_view(seed_showcase_doc().unwrap(), PlaygroundTheme::Light);
    let note_id = first_note_id(&app, win);
    enter_note_edit(&app, win, &hw, &platform, &note_id, (-80.0, -60.0), 1.0);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            if let Some((_, layout, _)) = v.active_overlay_target()
                && let Some(db_block) = layout.block("showcase-database")
                && let Some(info) = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == note_id)
            {
                v.set_edgeless_camera(info.rect.x - 60.0, info.rect.y + db_block.y - 80.0, 1.0, cx);
            }
        })
        .unwrap();
    });
    platform.run_until_parked();
    let _ = frame(&app, win, &hw);

    let db = |app: &ui::ApplicationHandle| {
        app.update(|cx| {
            match &win
                .read(cx)
                .unwrap()
                .page_snapshot()
                .unwrap()
                .block("showcase-database")
                .unwrap()
                .content
            {
                BlockContent::Database(db) => db.clone(),
                _ => unreachable!(),
            }
        })
    };
    let (sx, sy, row_id, column_id) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let (row_id, column_id) = v
                    .database_authoring_hits("showcase-database")
                    .iter()
                    .find_map(|h| match &h.kind {
                        DatabaseAuthoringHitKind::EditCell {
                            row_id,
                            column_id,
                            col_type,
                        } if col_type == "select" => Some((row_id.clone(), column_id.clone())),
                        _ => None,
                    })?;
                let (sx, sy) = v.database_authoring_hit_screen_center("showcase-database", w, |k| {
                    matches!(k, DatabaseAuthoringHitKind::EditCell { col_type, .. } if col_type == "select")
                })?;
                Some((sx, sy, row_id, column_id))
            })
            .unwrap()
        })
        .expect("status cell hit");
    click_pt(&platform, &hw, sx, sy, 1, Modifiers::default());
    let snap_pop = frame(&app, win, &hw);
    assert!(snap_pop.elements.contains_key("overlay.database_popover"));
    assert!(is_editing_note(&app, win));
    save_evidence(&app, win, "active-note-database-popover-light.png");

    let before = db(&app)
        .cells
        .get(&(row_id.clone(), column_id.clone()))
        .cloned();
    let (ox, oy, popover_top) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let (_, layout, _) = v.active_overlay_target()?;
                let (_, overlay) = v.database_popover_overlay(&layout, w)?;
                let opt = overlay.hits.iter().find(|h| {
                    matches!(&h.kind, DatabaseAuthoringHitKind::SelectToggleOption { option_id, .. }
                        if !format!("{before:?}").contains(option_id.as_str()))
                })?;
                Some((
                    opt.rect.x + opt.rect.w * 0.5,
                    opt.rect.y + opt.rect.h * 0.5,
                    overlay.bounds.y,
                ))
            })
            .unwrap()
        })
        .expect("select option");
    assert!(
        popover_top >= sy - 40.0,
        "popover anchors at the cell, not the Page column"
    );
    click_pt(&platform, &hw, ox, oy, 1, Modifiers::default());
    let _ = frame(&app, win, &hw);
    assert!(is_editing_note(&app, win));
    let after = db(&app)
        .cells
        .get(&(row_id.clone(), column_id.clone()))
        .cloned();
    assert_ne!(after, before, "picking an option writes the cell");
    match &reopen_v1(&app, win)
        .block("showcase-database")
        .unwrap()
        .content
    {
        BlockContent::Database(d) => {
            assert_eq!(
                d.cells.get(&(row_id.clone(), column_id.clone())),
                after.as_ref()
            );
        }
        _ => unreachable!(),
    }
    undo(&app, win);
    assert_eq!(
        db(&app)
            .cells
            .get(&(row_id.clone(), column_id.clone()))
            .cloned(),
        before,
        "one undo restores the cell"
    );

    let _ = frame(&app, win, &hw);
    let rows_before = db(&app).rows.len();
    let (ax, ay) = app
        .update(|cx| {
            let v = win.read(cx).unwrap();
            let (_, layout, transform) = v.active_overlay_target()?;
            let db_block = layout.block("showcase-database")?;
            let hit = v
                .database_hits("showcase-database")
                .iter()
                .find(|h| matches!(h.kind, DatabaseHitKind::AddRow))?;
            let s = transform?.rect_to_screen(&hit.rect.translated(db_block.x, db_block.y));
            Some((s.x + s.w * 0.5, s.y + s.h * 0.5))
        })
        .expect("+ New record hit");
    click_pt(&platform, &hw, ax, ay, 1, Modifiers::default());
    let _ = frame(&app, win, &hw);
    assert_eq!(db(&app).rows.len(), rows_before + 1);
    assert!(is_editing_note(&app, win));
    match &reopen_v1(&app, win)
        .block("showcase-database")
        .unwrap()
        .content
    {
        BlockContent::Database(d) => assert_eq!(d.rows.len(), rows_before + 1),
        _ => unreachable!(),
    }
    undo(&app, win);
    platform.run_until_parked();
    assert_eq!(db(&app).rows.len(), rows_before);
}
