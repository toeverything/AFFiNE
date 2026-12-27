use std::{collections::BTreeMap, time::Duration};

use blocksuite_editor::{
    block_flow::{FlowRect, FormFactor},
    database::{
        ActiveToolbarPanel, DatabaseAuthoringHitKind as Hit, DatabaseHitKind,
        DatabasePopoverOverlay, PopoverTarget,
    },
};
use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
};
use serde_json::json;
use ui::{
    EntityInputHandler, Modifiers, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource,
    TouchEvent, TouchId, TouchPhase, WindowInsets, point, px,
};

use crate::{
    HOME_PAGE_ID, PlaygroundOptions,
    room_client::DocState,
    tests::{Session, open},
};

use super::tests::{key_event, read_db};

const WIDTH: u32 = 412;
const HEIGHT: u32 = 914;
const KEYBOARD: f32 = 334.0;
const DB: &str = "roadmap";
const ROW: &str = "row-7";
const LAST_OPTION: &str = "option-23";

fn paragraph(text: &str) -> BlockSpec {
    BlockSpec::Paragraph {
        paragraph_type: ParagraphType::Text,
        text: text.into(),
    }
}

fn document() -> DocState {
    document_with_options(24)
}

fn document_with_options(count: usize) -> DocState {
    let mut state = DocState::new("database-ime", 77).expect("document");
    state.workspace.initialize_meta().unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Planning", 0)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Planning".into(),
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
    for i in 0..10 {
        page.add_block(
            &format!("before-{i}"),
            paragraph("Roadmap notes"),
            Some("note"),
            None,
            3,
        )
        .unwrap();
    }
    let options: Vec<_> = (0..count)
        .map(|i| {
            json!({
                "id": format!("option-{i}"),
                "value": format!("Option {i}"),
                "color": "var(--affine-tag-blue)",
            })
        })
        .collect();
    page.add_block(
        DB,
        BlockSpec::Database(DatabaseSpec {
            title: "Sprint Board".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({ "options": options }),
                },
            ],
            views: vec![DatabaseViewSpec {
                id: "table".into(),
                name: "Table".into(),
                mode: "table".into(),
                raw: json!({
                    "columns": [{"id": "title", "width": 144}, {"id": "tags", "width": 112}],
                }),
            }],
            cells: BTreeMap::new(),
        }),
        Some("note"),
        None,
        4,
    )
    .unwrap();
    for i in 1..=8 {
        page.add_database_row_with_cells(
            DB,
            &format!("row-{i}"),
            &format!("Task {i}"),
            vec![("tags".into(), DatabaseCellSpec::MultiSelect(Vec::new()))],
            5,
        )
        .unwrap();
    }
    for i in 0..25 {
        page.add_block(
            &format!("after-{i}"),
            paragraph("River"),
            Some("note"),
            None,
            6,
        )
        .unwrap();
    }
    state
}

fn editor(form_factor: FormFactor) -> Session {
    let session = open(
        WIDTH,
        HEIGHT,
        PlaygroundOptions::for_form_factor(form_factor),
    );
    session.view(|view, cx| {
        view.set_document(document(), cx);
        view.set_database_mobile_readonly(false, cx);
    });
    session.frame();
    session
}

fn cell(session: &Session, row: &str, column: &str) -> FlowRect {
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, _| {
                let cell = view
                    .flow
                    .database_authoring_hits(DB)
                    .iter()
                    .find(|hit| {
                        matches!(&hit.kind, Hit::EditCell { row_id, column_id, .. }
                    if row_id == row && column_id == column)
                    })
                    .expect("cell hit");
                view.database_local_rect_to_screen(DB, cell.rect, cell.scrolls_x, window)
                    .expect("screen cell")
            })
            .unwrap()
    })
}

fn click(session: &Session, rect: FlowRect) {
    session
        .headless
        .simulate_click(point(px(rect.x + rect.w * 0.5), px(rect.y + rect.h * 0.5)));
    session.frame();
}

fn keyboard(session: &Session, bottom: f32) {
    let mut insets = WindowInsets::default();
    insets.ime.bottom = px(bottom);
    session.headless.set_insets(insets);
    session.view(|_, cx| cx.notify());
    session.frame();
}

fn key(session: &Session, key: &str) {
    session
        .headless
        .dispatch_input(PlatformInput::KeyDown(key_event(
            key,
            None,
            Modifiers::default(),
        )));
    session.frame();
}

fn insert_text(session: &Session, text: &str) {
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.replace_text_in_range(None, text, window, cx);
            })
            .unwrap();
    });
    session.frame();
}

fn input_rect(session: &Session) -> FlowRect {
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, _| {
                view.database_inline_screen_box(window)
                    .expect("database input")
                    .0
            })
            .unwrap()
    })
}

fn overlay(session: &Session) -> DatabasePopoverOverlay {
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, _| {
                view.database_popover_overlay(&view.flow_layout().unwrap(), window)
                    .expect("database popover")
                    .1
            })
            .unwrap()
    })
}

fn wheel(session: &Session, x: f32, y: f32, delta: f32) {
    session
        .headless
        .dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(px(x), px(y)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-delta))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        }));
    session.frame();
}

fn option_rect(overlay: &DatabasePopoverOverlay, id: &str) -> Option<FlowRect> {
    overlay.hits.iter().find_map(|hit| {
        matches!(&hit.kind, Hit::SelectToggleOption { option_id, .. } if option_id == id)
            .then_some(hit.rect)
    })
}

#[test]
fn database_keyboard_reveals_existing_cells_and_keeps_picker_scrollable() {
    let session = editor(FormFactor::Phone);
    let initial_title = cell(&session, ROW, "title");
    let keyboard_top = HEIGHT as f32 - KEYBOARD;
    assert!(initial_title.y > keyboard_top && initial_title.bottom() < HEIGHT as f32);
    click(&session, initial_title);
    keyboard(&session, KEYBOARD);
    let title = input_rect(&session);
    insert_text(&session, "x");

    let tags = cell(&session, ROW, "tags");
    click(&session, tags);
    let picker = overlay(&session);
    assert!(
        title.bottom() <= keyboard_top,
        "Title {title:?} is behind the keyboard"
    );
    assert!(
        tags.bottom() <= keyboard_top,
        "Tags {tags:?} is behind the keyboard"
    );
    assert!(
        picker.bounds.bottom() <= keyboard_top,
        "picker {picker_bounds:?} must stay above the keyboard ({keyboard_top})",
        picker_bounds = picker.bounds
    );
    assert!(picker.text_input_rect.unwrap().bottom() <= keyboard_top);
    assert!(option_rect(&picker, "option-0").is_some());

    let grew = KEYBOARD + 80.0;
    keyboard(&session, grew);
    let picker = overlay(&session);
    assert!(cell(&session, ROW, "title").bottom() <= HEIGHT as f32 - grew);
    assert!(picker.bounds.bottom() <= HEIGHT as f32 - grew);
    assert!(option_rect(&picker, LAST_OPTION).is_none());
    let page_scroll = session.view(|view, _| view.scroll_y);

    let x = picker.bounds.x + 30.0;
    let y = picker.bounds.bottom() - 16.0;
    wheel(&session, x, y, 2000.0);
    assert!(option_rect(&overlay(&session), LAST_OPTION).is_some());
    wheel(&session, x, y, -2000.0);

    for (phase, dy) in [
        (TouchPhase::Started, 0.0),
        (TouchPhase::Moved, 90.0),
        (TouchPhase::Moved, 150.0),
        (TouchPhase::Ended, 155.0),
    ] {
        session.advance_clock(Duration::from_millis(16));
        session
            .headless
            .dispatch_input(PlatformInput::Touch(TouchEvent {
                id: TouchId(17),
                phase,
                position: point(px(x), px(y - dy)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
        session.frame();
    }
    assert!(session.view(|view, _| view.popover_scroll_fling.is_some()));
    session.advance_clock(Duration::from_millis(1000));
    session.frame();
    assert!(option_rect(&overlay(&session), LAST_OPTION).is_some());
    assert_eq!(session.view(|view, _| view.scroll_y), page_scroll);

    keyboard(&session, 0.0);
    assert_eq!(session.view(|view, _| view.scroll_y), page_scroll);
    let picker = overlay(&session);
    assert!(option_rect(&picker, LAST_OPTION).is_some());
    assert!(
        picker
            .hits
            .iter()
            .all(|hit| hit.rect.bottom() <= picker.bounds.bottom())
    );

    keyboard(&session, KEYBOARD);
    insert_text(&session, "Option 23");
    let picker = overlay(&session);
    let last = option_rect(&picker, LAST_OPTION).expect("filtered candidate");
    let target = picker.target_at(last.x + last.w * 0.5, last.y + last.h * 0.5);
    assert!(matches!(target, Some(PopoverTarget::Item(_))));
    click(&session, last);
    let data = session.view(|view, _| read_db(view, DB));
    assert!(
        data.rows
            .iter()
            .any(|row| row.row_id == ROW && row.title.plain.contains('x'))
    );
    assert_eq!(
        data.cells[&(ROW.to_string(), "tags".into())].as_string_list(),
        [LAST_OPTION],
    );
}

#[test]
fn database_keyboard_reveals_new_rows_and_following_paragraph() {
    let session = editor(FormFactor::Phone);
    let add_rect = || {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, _| {
                    let hit = view
                        .flow
                        .database_hits(DB)
                        .iter()
                        .find(|hit| hit.kind == DatabaseHitKind::AddRow)
                        .expect("Add Row");
                    view.database_clipped_local_rect_to_screen(DB, hit.rect, hit.scrolls_x, window)
                        .expect("Add Row rect")
                })
                .unwrap()
        })
    };
    let add = add_rect();
    if add.bottom() > HEIGHT as f32 - 24.0 {
        wheel(&session, 80.0, 250.0, add.bottom() - HEIGHT as f32 + 24.0);
    }
    let add = add_rect();
    assert!(
        add.bottom() < HEIGHT as f32,
        "Add Row must be visible: {add:?}"
    );
    click(&session, add);
    let added = session.view(|view, _| read_db(view, DB));
    assert_eq!(added.rows.len(), 9, "Add Row must create a record");
    keyboard(&session, KEYBOARD);
    assert!(input_rect(&session).bottom() <= HEIGHT as f32 - KEYBOARD);
    insert_text(&session, "x");
    assert_eq!(
        session
            .view(|view, _| read_db(view, DB))
            .rows
            .last()
            .unwrap()
            .title
            .plain,
        "x"
    );
    key(&session, "escape");
    keyboard(&session, 0.0);

    let paragraph_rect = || {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, _| {
                    let layout = view.flow_layout().unwrap();
                    let block = layout.block("after-1").unwrap();
                    let (origin, size) = view.canvas_rect(window);
                    let geom = view.current_page_geometry(f32::from(size.width));
                    block.rect().translated(
                        f32::from(origin.x) + geom.column_x,
                        f32::from(origin.y) - view.scroll_y,
                    )
                })
                .unwrap()
        })
    };
    let paragraph = paragraph_rect();
    if paragraph.bottom() > HEIGHT as f32 - 24.0 {
        wheel(
            &session,
            80.0,
            250.0,
            paragraph.bottom() - HEIGHT as f32 + 24.0,
        );
    }
    let paragraph = paragraph_rect();
    assert!(
        paragraph.bottom() < HEIGHT as f32,
        "paragraph must be visible: {paragraph:?}"
    );
    let scroll = session.view(|view, _| view.scroll_y);
    click(
        &session,
        FlowRect::new(paragraph.x, paragraph.y, 32.0, paragraph.h),
    );
    keyboard(&session, KEYBOARD + 80.0);
    assert!(session.view(|view, _| view.scroll_y) > scroll);
}

#[test]
fn database_keyboard_reveals_filter_but_keeps_desktop_and_record_sheet_scroll() {
    let mobile = editor(FormFactor::Phone);
    mobile.view(|view, cx| {
        view.update_database_authoring(
            DB,
            |auth| {
                auth.toolbar_panel = Some(ActiveToolbarPanel::Filter);
                auth.filter_draft.column_id = "title".into();
            },
            cx,
        );
    });
    keyboard(&mobile, KEYBOARD + 150.0);
    assert!(input_rect(&mobile).bottom() <= HEIGHT as f32 - KEYBOARD - 150.0);

    let desktop = editor(FormFactor::Desktop);
    let old_scroll = desktop.view(|view, _| view.scroll_y);
    click(&desktop, cell(&desktop, ROW, "title"));
    assert_eq!(desktop.view(|view, _| view.scroll_y), old_scroll);

    let record = editor(FormFactor::Phone);
    record.view(|view, cx| view.open_database_record_sheet(DB, ROW, cx));
    record.frame();
    let scroll = record.view(|view, _| view.scroll_y);
    keyboard(&record, KEYBOARD);
    assert!(record.view(|view, _| view.database_record_sheet.is_some()));
    assert_eq!(record.view(|view, _| view.scroll_y), scroll);
}

#[test]
fn database_keyboard_keeps_fixed_option_menu_actions_visible_and_clickable() {
    use blocksuite_editor::database::{
        DatabasePopoverGeometry, DatabasePrim, layout_database_popover_overlay,
    };

    let session = editor(FormFactor::Phone);
    let top = session.view(|view, _| view.topbar_height());
    keyboard(&session, HEIGHT as f32 - top - 280.0);
    let initial = cell(&session, ROW, "tags");
    wheel(
        &session,
        8.0,
        top + 100.0,
        initial.y + initial.h / 2.0 - top - 140.0,
    );
    let tags = cell(&session, ROW, "tags");
    assert!((tags.y + tags.h / 2.0 - top - 140.0).abs() <= 2.0);
    click(&session, tags);
    let picker = overlay(&session);
    let more = picker.hits.iter().find(|hit| {
        matches!(&hit.kind, Hit::SelectOptionMenu { option_id } if option_id == "option-0")
    }).expect("option editor button");
    click(&session, more.rect);

    let layout_menu = |viewport_height| {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, _| {
                    let geometry = DatabasePopoverGeometry {
                        anchor: FlowRect::new(100.0, viewport_height / 2.0 - 18.0, 112.0, 36.0),
                        viewport: FlowRect::new(0.0, 0.0, WIDTH as f32, viewport_height),
                        avoid_keyboard: true,
                        fit_option_menu_to_viewport: true,
                        show_copy_link: true,
                    };
                    if viewport_height == 280.0 {
                        assert_eq!(geometry.select_height_limit(), 264.0);
                    }
                    let state = view.flow.database_state.state_for(DB);
                    layout_database_popover_overlay(
                        view.database_data(DB).unwrap(),
                        &state,
                        320.0,
                        geometry,
                        &[],
                        view.theme,
                        window.layout_direction(),
                        view.locale,
                        FormFactor::Phone,
                        false,
                        0,
                        &|_| 0,
                        &view.page_titles,
                        window.mouse_position(),
                        window,
                    )
                })
                .unwrap()
        })
    };
    for (viewport, height, input, colors, has_delete) in [
        (450.0, 425.0, true, 10, true),
        (280.0, 264.0, true, 5, true),
        (126.0, 110.0, true, 0, true),
        (82.0, 66.0, true, 0, false),
    ] {
        let panel = layout_menu(viewport).unwrap();
        assert_eq!(panel.bounds.h, height);
        assert!(panel.bounds.bottom() <= viewport - 8.0);
        assert_eq!(panel.text_input_rect.is_some(), input);
        let mut painted_colors = 0;
        let mut painted_delete = 0;
        for prim in &panel.prims {
            match prim {
                DatabasePrim::Quad { rect, .. } => {
                    assert!(rect.y >= panel.bounds.y && rect.bottom() <= panel.bounds.bottom());
                    painted_colors += usize::from(rect.h == 20.0 && rect.w == 20.0);
                }
                DatabasePrim::Text {
                    clip: Some(clip), ..
                } => {
                    assert!(clip.y >= panel.bounds.y && clip.bottom() <= panel.bounds.bottom());
                }
                DatabasePrim::Icon { rect, .. } => {
                    assert!(rect.y >= panel.bounds.y && rect.bottom() <= panel.bounds.bottom());
                    if rect.x < panel.bounds.x + 40.0 {
                        painted_delete += 1;
                    }
                }
                _ => panic!("unexpected primitive in the option editor"),
            }
        }
        assert_eq!(
            (painted_colors, painted_delete == 1),
            (colors, has_delete),
            "viewport={viewport}"
        );
        assert_eq!(panel.hits.len(), colors + usize::from(has_delete));
        for (index, hit) in panel.hits.iter().enumerate() {
            assert!(hit.rect.y >= panel.bounds.y && hit.rect.bottom() <= panel.bounds.bottom());
            assert_eq!(
                panel.target_at(hit.rect.x + hit.rect.w / 2.0, hit.rect.y + hit.rect.h / 2.0),
                Some(PopoverTarget::Item(index)),
            );
        }
    }
    for viewport in [36.0, 16.0] {
        assert!(layout_menu(viewport).is_none());
    }

    let options = || {
        session.view(|view, _| {
            read_db(view, DB)
                .columns
                .iter()
                .find(|col| col.id == "tags")
                .unwrap()
                .select_options()
                .len()
        })
    };
    let menu = overlay(&session);
    let delete = menu.hits.iter().find(|hit| {
        matches!(&hit.kind, Hit::SelectDeleteOption { option_id, .. } if option_id == "option-0")
    }).unwrap().rect;
    assert!(delete.bottom() <= menu.bounds.bottom());
    let padding = FlowRect::new(menu.bounds.x + 2.0, menu.bounds.y + 40.0, 1.0, 1.0);
    click(&session, padding);
    assert_eq!(options(), 24);
    wheel(&session, padding.x, padding.y, 500.0);
    assert_eq!(overlay(&session).bounds, menu.bounds);
    assert_eq!(options(), 24);
    click(&session, delete);
    assert_eq!(options(), 23);
}

#[cfg(test)]
mod picker {
    use super::*;

    #[test]
    fn database_keyboard_hides_picker_that_cannot_fit_input_and_preserves_preedit() {
        let session = editor(FormFactor::Phone);
        let top = session.view(|view, _| view.topbar_height());
        let inset = |net: f32| keyboard(&session, HEIGHT as f32 - top - net);
        let tags = cell(&session, ROW, "tags");
        wheel(
            &session,
            8.0,
            top + 90.0,
            tags.y + tags.h * 0.5 - top - 105.0,
        );
        click(&session, cell(&session, ROW, "tags"));
        insert_text(&session, "Opt");
        inset(280.0);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.replace_and_mark_text_in_range(Some(0..3), "Opt編", None, window, cx);
                })
                .unwrap();
        });
        session.frame();

        let input_state = || {
            session.view(|view, _| {
                let input = &view.database_input.as_ref().unwrap().anchored.input;
                (
                    input.text().to_owned(),
                    input.display_text(),
                    input.composing(),
                )
            })
        };
        let before = input_state();
        assert_eq!(before, ("Opt".into(), "Opt編".into(), true));
        let document =
            || session.view(|view, _| view.page().unwrap().encode_state_vector_v1().unwrap());
        let original = document();
        let input_bounds = || {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        assert!(view.editor_focus.is_focused(window));
                        let origin = point(px(0.0), px(0.0));
                        view.bounds_for_range(
                            0..0,
                            ui::Bounds::new(origin, ui::size(px(0.0), px(0.0))),
                            window,
                            cx,
                        )
                    })
                    .unwrap()
            })
        };

        for net in [16.0, 36.0] {
            inset(net);
            assert!(
                !session
                    .frame()
                    .0
                    .elements
                    .contains_key("overlay.database_popover")
            );
            assert!(input_bounds().is_none());
            assert_eq!(input_state(), before);
            assert_eq!(document(), original);
            keyboard(&session, 0.0);
            assert!(input_bounds().is_some());
            assert!(overlay(&session).text_input_rect.is_some());
            assert_eq!(input_state(), before);
            assert_eq!(document(), original);
        }
    }

    #[test]
    fn database_keyboard_keeps_create_empty_state_and_scroll_inside_picker() {
        use blocksuite_editor::database::DatabasePrim;

        for (limit, query) in [(0, ""), (24, "tion 2"), (24, "Untagged sample")] {
            let session = editor(FormFactor::Phone);
            if limit == 0 {
                session.view(|view, cx| {
                    view.set_document(document_with_options(0), cx);
                    view.set_database_mobile_readonly(false, cx);
                });
                session.frame();
            }
            let top = session.view(|view, _| view.topbar_height());
            let tags = cell(&session, ROW, "tags");
            wheel(
                &session,
                8.0,
                top + 90.0,
                tags.y + tags.h * 0.5 - top - 105.0,
            );
            click(&session, cell(&session, ROW, "tags"));
            if !query.is_empty() {
                insert_text(&session, query);
            }

            let create_hit = |picker: &DatabasePopoverOverlay| {
                picker.hits.iter().find_map(|hit| {
                    matches!(hit.kind, Hit::SelectCreateOption { .. }).then_some(hit.rect)
                })
            };
            let closed = overlay(&session);
            if let Some(create) = create_hit(&closed) {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |view, window, cx| {
                            view.update_database_hover(
                                Some((create.x + 10.0, create.y + 10.0)),
                                window,
                                cx,
                            );
                        })
                        .unwrap();
                });
            }

            let net = if query == "tion 2" { 88.0 } else { 66.0 };
            keyboard(&session, HEIGHT as f32 - top - net);
            let small = overlay(&session);
            assert!(small.bounds.bottom() <= top + net);
            assert!(small.text_input_rect.unwrap().bottom() <= small.bounds.bottom());
            assert!(create_hit(&small).is_none(), "{query}");
            let paint_bounds = |prim: &DatabasePrim| match prim {
                DatabasePrim::Quad { rect, .. }
                | DatabasePrim::Icon { rect, .. }
                | DatabasePrim::Chevron { rect, .. } => *rect,
                DatabasePrim::Text {
                    clip: Some(clip), ..
                } => *clip,
                _ => panic!("expected clipped picker primitive"),
            };
            assert!(small.prims.iter().map(paint_bounds).all(|rect| {
                rect.y >= small.bounds.y && rect.bottom() <= small.bounds.bottom()
            }));
            assert!(
                small.hits.iter().all(|hit| hit.rect.y >= small.bounds.y
                    && hit.rect.bottom() <= small.bounds.bottom())
            );
            if query == "tion 2" {
                assert!(option_rect(&small, "option-2").is_some());
                let max_scroll = session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |view, window, _| {
                            view.database_select_popover_scroll_limit(DB, window)
                                .unwrap()
                        })
                        .unwrap()
                });
                let scroll = session.view(|view, _| view.scroll_y);
                wheel(
                    &session,
                    small.bounds.x + 20.0,
                    small.bounds.bottom() - 8.0,
                    5_000.0,
                );
                assert!(option_rect(&overlay(&session), LAST_OPTION).is_some());
                session.view(|view, _| {
                    assert_eq!(
                        view.flow
                            .database_state
                            .state_for(DB)
                            .authoring
                            .select_scroll_y,
                        max_scroll
                    );
                    assert_eq!(view.scroll_y, scroll);
                });
            } else {
                assert!(small.hits.is_empty());
            }

            let option_count = || {
                session.view(|view, _| {
                    read_db(view, DB)
                        .columns
                        .iter()
                        .find(|col| col.id == "tags")
                        .unwrap()
                        .select_options()
                        .len()
                })
            };
            assert_eq!(option_count(), limit);
            if query == "Untagged sample" {
                let tap = |x, y| {
                    for phase in [TouchPhase::Started, TouchPhase::Ended] {
                        session
                            .headless
                            .dispatch_input(PlatformInput::Touch(TouchEvent {
                                id: TouchId(103),
                                phase,
                                position: point(px(x), px(y)),
                                predicted_position: None,
                                force: None,
                                timestamp_ms: None,
                            }));
                    }
                    session.frame();
                };
                tap(small.bounds.x + small.bounds.w * 0.5, top + 54.5);
                assert_eq!(option_count(), limit, "old Create strip must be inert");
                keyboard(&session, 0.0);
                let restored = overlay(&session);
                let create = create_hit(&restored).expect("Create restored after keyboard closes");
                tap(create.x + create.w * 0.5, create.y + create.h * 0.5);
                assert_eq!(option_count(), limit + 1);
            }
        }
    }
}
