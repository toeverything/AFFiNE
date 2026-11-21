//! End-to-end tests for databases inside an Edgeless Active Note: a view switch repaints the
//! Note and moves its hits, the shared Page flow survives Page and Edgeless round trips, and a
//! column resize under zoom writes back while an open popover keeps the blocks under it
//! unhovered. In an embedded Page or Active Note, a Status picker takes window input.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{DatabaseAuthoringHitKind, DatabaseHitKind},
};
use blocksuite_playground_doc::read::BlockContent;
use ui::{AppContext, Modifiers, div, point, prelude::*, px};

use y_octo::{Any, SessionValue};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    showcase::seed_showcase_doc,
};

use super::{
    active_note_interaction_tests::{
        TestHandles, click_pt, enter_note_edit, first_note_id, is_editing_note, mouse,
        spawn_edgeless_view, undo,
    },
    edgeless_canvas_media_tests::{frame, save_evidence},
};

pub(super) const DB: &str = "showcase-database";

struct EmbeddedDatabaseHost {
    editor: ui::Entity<PlaygroundView>,
    origin: (f32, f32),
}

impl ui::Render for EmbeddedDatabaseHost {
    fn render(&mut self, _: &mut ui::Window, _: &mut ui::Context<Self>) -> impl IntoElement {
        div().relative().size_full().child(
            div()
                .absolute()
                .left(px(self.origin.0))
                .top(px(self.origin.1))
                .w(px(1040.0))
                .h(px(714.0))
                .child(self.editor.clone()),
        )
    }
}

#[test]
fn embedded_database_status_picker_scrolls_and_selects_with_one_undo() {
    const ROW: &str = "showcase-db-row-1";
    const COLUMN: &str = "col-status";
    const OPTION: &str = "opt-todo";
    let mut reference = None;
    for (mode, origin, scrollable) in [
        (PlaygroundMode::Edgeless, (0.0, 0.0), false),
        (PlaygroundMode::Edgeless, (240.0, 86.0), false),
        (PlaygroundMode::Page, (240.0, 86.0), true),
        (PlaygroundMode::Edgeless, (240.0, 86.0), true),
    ] {
        let mut doc = seed_showcase_doc().unwrap();
        if scrollable {
            let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
            for i in 0..12 {
                page.upsert_database_select_option(
                    DB,
                    COLUMN,
                    &format!("status-{i}"),
                    &format!("Status {i}"),
                    "red",
                    9_000,
                )
                .unwrap();
            }
        }
        let platform = ui::HeadlessPlatform::new(1440, 900, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            let bounds = ui::Bounds::new(point(px(0.0), px(0.0)), ui::size(px(1440.0), px(900.0)));
            let options = ui::WindowOptions {
                window_bounds: Some(ui::WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            cx.open_window(options, |_, cx| {
                let editor = cx.new(|cx| {
                    let mut view = PlaygroundView::with_options(
                        PlaygroundOptions {
                            mode,
                            hide_chrome: true,
                            ..Default::default()
                        },
                        cx,
                    );
                    view.set_document(doc, cx);
                    view
                });
                cx.new(|_| EmbeddedDatabaseHost { editor, origin })
            })
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        let editor = app.update(|cx| win.read(cx).unwrap().editor.clone());
        let draw = || {
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |_, w, _| w.frame_snapshot().clone())
                    .unwrap()
            })
        };
        draw();
        draw();
        let note_id = "showcase-note";
        app.update(|cx| {
            win.update(cx, |_, w, cx| {
                editor.update(cx, |view, cx| {
                    assert_eq!(view.view_window_offset(), origin);
                    if mode == PlaygroundMode::Edgeless {
                        view.set_edgeless_camera(-80.0, -60.0, 1.0, cx);
                        assert!(view.edgeless_begin_inline_edit(note_id, w, cx));
                    } else {
                        view.scroll_y = view.flow_layout().unwrap().block(DB).unwrap().y - 80.0;
                        cx.notify();
                    }
                });
            })
            .unwrap();
        });
        draw();
        if mode == PlaygroundMode::Edgeless {
            app.update(|cx| {
                editor.update(cx, |view, cx| {
                    let layout = view.flow_layout().unwrap();
                    let note = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == note_id)
                        .unwrap()
                        .rect;
                    view.set_edgeless_camera(
                        note.x - 60.0,
                        note.y + layout.block(DB).unwrap().y - 80.0,
                        1.0,
                        cx,
                    );
                });
            });
            draw();
        }
        let cell =
            app.update(|cx| {
                win.update(cx, |_, w, cx| {
                    editor.read(cx).database_authoring_hit_screen_center(DB, w, |kind| {
                    matches!(kind, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                        if row_id == ROW && column_id == COLUMN)
                })
                })
                .unwrap()
                .expect("Status cell")
            });
        let read_status = || {
            app.update(|cx| {
                let bytes = editor.read(cx).page().unwrap().encode_update_v1().unwrap();
                let mut reopened =
                    blocksuite_playground_doc::session::PageDocSession::new(HOME_PAGE_ID, 918)
                        .unwrap();
                reopened.apply_remote_update_v1(&bytes).unwrap();
                let snapshot = reopened.read_page_snapshot().unwrap();
                let BlockContent::Database(db) = &snapshot.block(DB).unwrap().content else {
                    unreachable!();
                };
                db.cells[&(ROW.into(), COLUMN.into())]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
        };
        assert_eq!(read_status(), "opt-doing");
        click_pt(&platform, &hw, cell.0, cell.1, 1, Modifiers::default());
        let rendered = draw().elements["overlay.database_popover"].bounds;
        if scrollable {
            let (x, y) = super::active_note_interaction_tests::center(&rendered);
            for (delta, expected_scrolled) in [(-96.0, true), (96.0, false)] {
                hw.dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: point(px(x), px(y)),
                    delta: ui::ScrollDelta::Pixels(point(px(0.0), px(delta))),
                    ..Default::default()
                }));
                draw();
                let scroll = app.update(|cx| {
                    editor
                        .read(cx)
                        .flow
                        .database_state
                        .state_for(DB)
                        .authoring
                        .select_scroll_y
                });
                assert_eq!(scroll > 0.0, expected_scrolled, "{mode:?}");
            }
        }
        let (x, y) = app.update(|cx| {
            win.update(cx, |_, w, cx| {
                let view = editor.read(cx);
                let (_, overlay) = view.database_popover_overlay(&view.flow_layout().unwrap(), w).unwrap();
                assert_eq!((overlay.bounds.x, overlay.bounds.y), (rendered.x, rendered.y));
                let option = overlay.hits.iter().find(|hit| {
                    matches!(&hit.kind, DatabaseAuthoringHitKind::SelectToggleOption { option_id, .. } if option_id == OPTION)
                }).unwrap().rect;
                (
                    rendered.x + (option.x - overlay.bounds.x) + option.w * 0.5,
                    rendered.y + (option.y - overlay.bounds.y) + option.h * 0.5,
                )
            }).unwrap()
        });
        if !scrollable {
            let image = app
                .update(|cx| win.update(cx, |_, w, _| w.render_to_image()))
                .unwrap()
                .unwrap();
            if let Ok(dir) = std::env::var("EDGELESS_EVIDENCE_DIR") {
                let file = std::path::Path::new(&dir).join(format!("after-pane-{}.png", origin.0));
                image.save(file).unwrap();
            }
            let crop = image::imageops::crop_imm(
                &image,
                rendered.x as u32 + 8,
                rendered.y as u32 + 8,
                rendered.width as u32 - 16,
                rendered.height as u32 - 16,
            )
            .to_image();
            let point = (x - origin.0, y - origin.1);
            if let Some((reference_point, reference_crop)) = &reference {
                assert_eq!(point, *reference_point);
                assert!(crop == *reference_crop, "painted picker follows the pane");
            } else {
                reference = Some((point, crop));
            }
            eprintln!(
                "pane {origin:?}: picker ({}, {}), option ({x}, {y})",
                rendered.x, rendered.y
            );
        }
        mouse(&hw, &platform, "move", x, y);
        assert_eq!(
            app.update(|cx| editor.read(cx).database_hover.cursor),
            Some(ui::CursorStyle::PointingHand)
        );
        click_pt(&platform, &hw, x, y, 1, Modifiers::default());
        assert_eq!(read_status(), OPTION, "{mode:?}");
        app.update(|cx| {
            editor.update(cx, |view, cx| {
                view.page_mut().unwrap().undo().unwrap();
                view.refresh_document();
                cx.notify();
            });
        });
        assert_eq!(read_status(), "opt-doing", "{mode:?}");
    }
}

/// Edit Note `note_id` at `zoom` with the showcase database in view.
pub(super) fn edit_database_note_at(handles: &TestHandles, note_id: &str, zoom: f32) {
    let (platform, app, win, hw) = handles;
    enter_note_edit(app, *win, hw, platform, note_id, (-80.0, -60.0), zoom);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let (_, layout, _) = v.active_overlay_target().unwrap();
            let db_y = layout.block(DB).unwrap().y;
            let items = &v.edgeless.authoring.painted_items;
            let rect = items.iter().find(|i| i.id == note_id).unwrap().rect;
            v.set_edgeless_camera(rect.x - 60.0, rect.y + db_y - 80.0 / zoom, zoom, cx);
        })
        .unwrap();
    });
    platform.run_until_parked();
    let _ = frame(app, *win, hw);
}

/// Edit the showcase Note, `note_width` wide, at `zoom` with its database in view.
fn edit_database_note_of(note_width: Option<f32>, zoom: f32) -> (TestHandles, String) {
    let mut doc = seed_showcase_doc().unwrap();
    if let Some(w) = note_width {
        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
        let xywh = SessionValue::Any(Any::String(format!("[0,0,{w},1180]")));
        page.set_block_prop("showcase-note", "prop:xywh", xywh, 9_000)
            .unwrap();
    }
    let handles = spawn_edgeless_view(doc, PlaygroundTheme::Light);
    let note_id = first_note_id(&handles.1, handles.2);
    edit_database_note_at(&handles, &note_id, zoom);
    (handles, note_id)
}

pub(super) fn edit_database_note(zoom: f32) -> (TestHandles, String) {
    edit_database_note_of(None, zoom)
}

/// Screen center of the first database view hit matching `pred`.
pub(super) fn database_hit_screen(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    pred: impl Fn(&DatabaseHitKind) -> bool,
) -> Option<(f32, f32)> {
    app.update(|cx| {
        let v = win.read(cx).unwrap();
        let (_, layout, transform) = v.active_overlay_target()?;
        let b = layout.block(DB)?;
        let hit = v.database_hits(DB).iter().find(|h| pred(&h.kind))?;
        let s = transform?.rect_to_screen(&hit.rect.translated(b.x, b.y));
        Some((s.x + s.w * 0.5, s.y + s.h * 0.5))
    })
}

/// Height and screen rect of the database block the canvas paints in the edited Note.
fn painted_database(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
) -> (f32, FlowRect) {
    app.update(|cx| {
        let v = win.read(cx).unwrap();
        let (_, layout, transform) = v.active_overlay_target().unwrap();
        let r = layout.block(DB).unwrap().rect();
        (r.h, transform.unwrap().rect_to_screen(&r))
    })
}

fn rendered(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
) -> image::RgbaImage {
    app.update(|cx| win.update(cx, |_, w, _| w.render_to_image()))
        .unwrap()
        .expect("render_to_image")
}

fn region_differs(a: &image::RgbaImage, b: &image::RgbaImage, r: FlowRect) -> bool {
    let x0 = r.x.max(0.0) as u32;
    let y0 = r.y.max(0.0) as u32;
    let x1 = (r.right() as u32).min(a.width()).min(b.width());
    let y1 = (r.bottom() as u32).min(a.height()).min(b.height());
    (y0..y1).any(|y| (x0..x1).any(|x| a.get_pixel(x, y) != b.get_pixel(x, y)))
}

#[test]
fn active_note_database_view_switch_repaints_the_note_and_moves_its_hits() {
    let ((platform, app, win, hw), note_id) = edit_database_note(1.0);
    let (table_h, table_rect) = painted_database(&app, win);
    let note_h = || {
        app.update(|cx| {
            let items = &win.read(cx).unwrap().edgeless.authoring.painted_items;
            items.iter().find(|i| i.id == note_id).unwrap().rect.h
        })
    };
    let table_note_h = note_h();
    let before = rendered(&app, win);
    save_evidence(&app, win, "active-note-database-table-light.png");
    let (sx, sy) = database_hit_screen(
        &app,
        win,
        |k| matches!(k, DatabaseHitKind::SwitchView { view_id } if view_id == "view-calendar"),
    )
    .expect("Calendar View tab");
    click_pt(&platform, &hw, sx, sy, 1, Modifiers::default());
    let _ = frame(&app, win, &hw);
    assert!(is_editing_note(&app, win));
    let (calendar_h, _) = painted_database(&app, win);
    assert!(
        calendar_h > table_h + 40.0,
        "the canvas paints the Calendar view: {table_h} -> {calendar_h}"
    );
    assert!(
        region_differs(&before, &rendered(&app, win), table_rect),
        "the painted Note changes with the view"
    );
    save_evidence(&app, win, "active-note-database-calendar-light.png");
    assert!(
        note_h() > table_note_h + 100.0,
        "the Note hit and selection box grow with the painted Note"
    );
    let days: Vec<FlowRect> = app.update(|cx| {
        let v = win.read(cx).unwrap();
        v.database_hits(DB)
            .iter()
            .filter(|h| matches!(h.kind, DatabaseHitKind::CalendarSelectDay { .. }))
            .map(|h| h.rect)
            .collect()
    });
    assert!(days.len() >= 28, "the hits are the Calendar day cells");
    assert!(
        days.iter().all(|r| r.bottom() <= calendar_h + 0.5),
        "every day hit lies inside the painted block"
    );
    // A day in the last row, below the Table height, still lands inside the edited Note.
    let last = days.iter().map(|r| r.y).fold(0.0_f32, f32::max);
    let (sx, sy) = app
        .update(|cx| {
            let v = win.read(cx).unwrap();
            let (_, layout, transform) = v.active_overlay_target()?;
            let b = layout.block(DB)?;
            let hit = v.database_hits(DB).iter().find(|h| {
                matches!(h.kind, DatabaseHitKind::CalendarSelectDay { .. }) && h.rect.y == last
            })?;
            let s = transform?.rect_to_screen(&hit.rect.translated(b.x, b.y));
            Some((s.x + s.w * 0.5, s.y + s.h * 0.5))
        })
        .expect("last-row day hit");
    assert!(
        sy > table_rect.bottom(),
        "the day lies below the Table view"
    );
    click_pt(&platform, &hw, sx, sy, 1, Modifiers::default());
    let _ = frame(&app, win, &hw);
    assert!(
        is_editing_note(&app, win),
        "the press stays in the edited Note"
    );
}

#[test]
fn database_hits_survive_page_edgeless_page_edgeless_round_trip() {
    // `set_mode_immediate` dismisses the database popovers on the way, which moves the view
    // revision; a bare mode change keeps every layout key except the shared flow's contents.
    for full_switch in [true, false] {
        // A Note narrower than the Page column, so its database hits differ from the Page's.
        let (handles, note_id) = edit_database_note_of(Some(520.0), 1.0);
        let (platform, app, win, hw) = (&handles.0, &handles.1, handles.2, &handles.3);
        let set_mode = |mode: PlaygroundMode| {
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    if full_switch {
                        v.set_mode_immediate(mode, cx);
                    } else {
                        v.mode = mode;
                        cx.notify();
                    }
                })
                .unwrap()
            });
            platform.run_until_parked();
            let _ = frame(app, win, hw);
        };
        let hits_and_width = || {
            app.update(|cx| {
                let v = win.read(cx).unwrap();
                let hits = v.database_authoring_hits(DB);
                let right = hits.iter().map(|h| h.rect.right()).fold(0.0_f32, f32::max);
                let width = v.flow_layout().unwrap().block(DB).unwrap().body.width;
                (hits.len(), right, width)
            })
        };
        let note = hits_and_width();
        set_mode(PlaygroundMode::Page);
        let page = hits_and_width();
        assert!(
            page.0 > 0 && page.2 >= note.2 + 100.0,
            "{full_switch}: Page lays out {page:?}"
        );

        set_mode(PlaygroundMode::Edgeless);
        if full_switch {
            edit_database_note_at(&handles, &note_id, 1.0);
        }
        assert_eq!(
            hits_and_width(),
            note,
            "{full_switch}: the hits describe the Note"
        );
        set_mode(PlaygroundMode::Page);
        assert_eq!(
            hits_and_width(),
            page,
            "{full_switch}: the Page hits come back in full"
        );

        set_mode(PlaygroundMode::Edgeless);
        if full_switch {
            edit_database_note_at(&handles, &note_id, 1.0);
        }
        assert_eq!(
            hits_and_width(),
            note,
            "{full_switch}: the hits describe the Note"
        );
        let (sx, sy) = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    v.database_authoring_hit_screen_center(DB, w, |k| {
                        matches!(k, DatabaseAuthoringHitKind::EditCell { col_type, .. } if col_type == "select")
                    })
                })
                .unwrap()
            })
            .expect("status cell hit in the Note");
        click_pt(platform, hw, sx, sy, 1, Modifiers::default());
        let snap = frame(app, win, hw);
        assert!(
            snap.elements.contains_key("overlay.database_popover"),
            "{full_switch}: the Note database opens its popover"
        );
        assert!(is_editing_note(app, win));
    }
}

#[test]
fn active_note_database_column_resize_under_zoom_and_popover_shields_block_hover() {
    let ((platform, app, win, hw), _) = edit_database_note(1.5);
    let width_of = |column: &str| {
        app.update(|cx| {
            match &win
                .read(cx)
                .unwrap()
                .page_snapshot()
                .unwrap()
                .block(DB)
                .unwrap()
                .content
            {
                BlockContent::Database(db) => db.views[0]
                    .columns
                    .iter()
                    .find(|c| c.id == column)
                    .and_then(|c| c.width),
                _ => unreachable!(),
            }
        })
    };
    let (column, sx, sy) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let column = v
                    .database_authoring_hits(DB)
                    .iter()
                    .find_map(|h| match &h.kind {
                        DatabaseAuthoringHitKind::ResizeColumnHandle { column_id, .. }
                            if column_id == "col-status" =>
                        {
                            Some(column_id.clone())
                        }
                        _ => None,
                    })?;
                let (sx, sy) = v.database_authoring_hit_screen_center(DB, w, |k| {
                    matches!(k, DatabaseAuthoringHitKind::ResizeColumnHandle { column_id, .. }
                        if *column_id == column)
                })?;
                Some((column, sx, sy))
            })
            .unwrap()
        })
        .expect("Status column resize handle");
    let start = width_of(&column).expect("stored width");
    mouse(&hw, &platform, "down", sx, sy);
    mouse(&hw, &platform, "drag", sx + 30.0, sy);
    mouse(&hw, &platform, "drag", sx + 60.0, sy);
    mouse(&hw, &platform, "up", sx + 60.0, sy);
    assert!(is_editing_note(&app, win));
    assert_eq!(
        width_of(&column),
        Some(start + 40.0),
        "60 screen px at 1.5x widen the column by 40"
    );
    undo(&app, win);
    assert_eq!(width_of(&column), Some(start));

    let _ = frame(&app, win, &hw);
    let (cx_, cy_) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                v.database_authoring_hit_screen_center(DB, w, |k| {
                    matches!(k, DatabaseAuthoringHitKind::EditCell { col_type, .. } if col_type == "select")
                })
            })
            .unwrap()
        })
        .expect("status cell hit");
    click_pt(&platform, &hw, cx_, cy_, 1, Modifiers::default());
    let _ = frame(&app, win, &hw);
    let (px_, py_) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let (_, layout, _) = v.active_overlay_target()?;
                let (_, overlay) = v.database_popover_overlay(&layout, w)?;
                let b = overlay.bounds;
                Some((b.x + b.w * 0.5, b.y + b.h * 0.5))
            })
            .unwrap()
        })
        .expect("open popover");
    mouse(&hw, &platform, "move", px_, py_);
    let snap = frame(&app, win, &hw);
    assert!(
        app.update(|cx| win.read(cx).unwrap().overlays.hovered_block().is_none()),
        "the popover keeps the Note blocks under it unhovered"
    );
    assert!(
        !snap
            .elements
            .keys()
            .any(|k| k.starts_with("overlay.drag_handle"))
    );
}
