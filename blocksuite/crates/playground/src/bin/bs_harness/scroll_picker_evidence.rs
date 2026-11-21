//! Offscreen PNG evidence renderer for subpixel scrolling, wide Table/Kanban horizontal
//! scrollbars, Database Select 400 px scrollable picker, and `CodeLangPicker` parity.

use std::{collections::BTreeMap, path::Path};

use anyhow::Result;
use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
};
use playground::{
    HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, database::ActiveCellEditor,
    overlays::OverlayEvent, room_client::DocState,
};
use serde_json::json;

use super::{
    s3_evidence_fixtures::{new_doc_state, save_session_png},
    start_headless_session,
};

fn build_code_lang_doc() -> Result<(DocState, String)> {
    let mut state = new_doc_state("Code Language Picker Showcase")?;
    let code_id = "b-code-lang".to_string();
    {
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.add_block(
            "b-intro",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Select a syntax language for the code block below.".into(),
            },
            Some("p-note"),
            None,
            10,
        )?;
        page.add_block(
            &code_id,
            BlockSpec::Code {
                text: "fn accumulate(deltas: &[f32]) -> f32 {\n    deltas.iter().copied().sum()\n}"
                    .into(),
                language: Some("rust".into()),
                caption: String::new(),
            },
            Some("p-note"),
            None,
            11,
        )?;
    }
    Ok((state, code_id))
}

fn build_wide_db_and_select_doc() -> Result<(DocState, String)> {
    let mut state = new_doc_state("Wide Table & Select Scroll Showcase")?;
    let db_id = "db-scroll-showcase".to_string();
    {
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        let options: Vec<serde_json::Value> = (1..=26)
            .map(|i| {
                let colors = [
                    "var(--affine-tag-blue)",
                    "var(--affine-tag-green)",
                    "var(--affine-tag-orange)",
                    "var(--affine-tag-purple)",
                    "var(--affine-tag-red)",
                    "var(--affine-tag-teal)",
                ];
                json!({
                    "id": format!("opt-{i:02}"),
                    "value": format!("Category Option {i:02}"),
                    "color": colors[(i - 1) % colors.len()],
                })
            })
            .collect();
        let mut cells = BTreeMap::new();
        for r in 1..=3 {
            cells.insert(
                format!("row-{r}"),
                BTreeMap::from([
                    (
                        "col-cat".into(),
                        DatabaseCellSpec::Text(format!("opt-0{r}")),
                    ),
                    ("col-a".into(), DatabaseCellSpec::Number((r * 100) as f64)),
                    ("col-b".into(), DatabaseCellSpec::Text(format!("Owner {r}"))),
                    (
                        "col-c".into(),
                        DatabaseCellSpec::Text(format!("Region {r}")),
                    ),
                    (
                        "col-d".into(),
                        DatabaseCellSpec::Text(format!("Service {r}")),
                    ),
                    (
                        "col-e".into(),
                        DatabaseCellSpec::Text(format!("Pipeline {r}")),
                    ),
                ]),
            );
        }
        let table_raw = json!({
            "columns": [
                { "id": "title", "width": 200 },
                { "id": "col-cat", "width": 160 },
                { "id": "col-a", "width": 160 },
                { "id": "col-b", "width": 180 },
                { "id": "col-c", "width": 180 },
                { "id": "col-d", "width": 180 },
                { "id": "col-e", "width": 180 }
            ]
        });
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Release Matrix".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        name: "Task".into(),
                        column_type: "title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-cat".into(),
                        name: "Category".into(),
                        column_type: "select".into(),
                        data: json!({ "options": options }),
                    },
                    DatabaseColumnSpec {
                        id: "col-a".into(),
                        name: "Metric".into(),
                        column_type: "number".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-b".into(),
                        name: "Owner".into(),
                        column_type: "rich-text".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-c".into(),
                        name: "Region".into(),
                        column_type: "rich-text".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-d".into(),
                        name: "Service".into(),
                        column_type: "rich-text".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-e".into(),
                        name: "Pipeline".into(),
                        column_type: "rich-text".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: table_raw,
                }],
                cells,
            }),
            Some("p-note"),
            None,
            10,
        )?;
        for (idx, title) in ["Scroll kernel", "Language picker", "Table scrollbar"]
            .into_iter()
            .enumerate()
        {
            page.add_block(
                &format!("row-{}", idx + 1),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: title.into(),
                },
                Some(&db_id),
                None,
                20 + idx as u64,
            )?;
        }
    }
    Ok((state, db_id))
}

pub(super) fn render_scroll_picker_evidence(out_dir: &Path, prefix: &str) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;

    // 1. CodeLangPicker Light & Dark (default open).
    for (theme, suffix) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let (doc, code_id) = build_code_lang_doc()?;
        let session = start_headless_session(
            1280,
            800,
            PlaygroundOptions {
                theme,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| v.set_document(doc, cx))?;
        session.frame()?;
        session.overlay(OverlayEvent::OpenCodeLangPicker(code_id))?;
        session.settle(200);
        let name = format!("{prefix}-code-lang-picker-{suffix}.png");
        save_session_png(&session, &out_dir.join(&name), &name)?;
    }

    // 2. CodeLangPicker Light with search query "ts".
    {
        let (doc, code_id) = build_code_lang_doc()?;
        let session = start_headless_session(
            1280,
            800,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| v.set_document(doc, cx))?;
        session.frame()?;
        session.overlay(OverlayEvent::OpenCodeLangPicker(code_id))?;
        session.settle(200);
        session.type_text("ts")?;
        session.settle(100);
        let name = format!("{prefix}-code-lang-picker-search-ts-light.png");
        save_session_png(&session, &out_dir.join(&name), &name)?;
    }

    // 3. Wide Database Table hovered & scrolled horizontally.
    {
        let (doc, _db_id) = build_wide_db_and_select_doc()?;
        let session = start_headless_session(
            1000,
            720,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| v.set_document(doc, cx))?;
        session.frame()?;
        session
            .headless_win
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position: ui::point(ui::px(420.0), ui::px(260.0)),
                delta: ui::ScrollDelta::Pixels(ui::point(ui::px(-180.0), ui::px(0.0))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        session.overlay(OverlayEvent::PointerMoved {
            x: 420.0,
            y: 260.0,
            pressed: false,
        })?;
        session.settle(120);
        let name = format!("{prefix}-wide-table-scroll-light.png");
        save_session_png(&session, &out_dir.join(&name), &name)?;
    }

    // 4. Database Select 26-option popover (tests 400 px cap + scrollbar).
    {
        let (doc, db_id) = build_wide_db_and_select_doc()?;
        let session = start_headless_session(
            1280,
            800,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| {
            v.set_document(doc, cx);
            v.update_database_authoring(
                &db_id,
                |auth| {
                    auth.active_cell = Some(ActiveCellEditor {
                        row_id: "row-1".into(),
                        column_id: "col-cat".into(),
                        col_type: "select".into(),
                        draft: String::new(),
                        error: None,
                        select_filter: String::new(),
                        calendar_day_index: None,
                    });
                },
                cx,
            );
        })?;
        session.settle(120);
        let name = format!("{prefix}-db-select-400px-light.png");
        save_session_png(&session, &out_dir.join(&name), &name)?;
    }

    // 5. Wide Table hovered 24px hscrollbar & after 240px thumb drag.
    {
        let mut state = new_doc_state("Wide Table Scrollbar Evidence")?;
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            let row = |r: usize| -> Vec<String> {
                (0..16).map(|c| format!("Row {r} col {c} sample")).collect()
            };
            page.add_block(
                "t-wide",
                BlockSpec::Table {
                    rows: vec![row(0), row(1), row(2)],
                },
                Some("p-note"),
                None,
                10,
            )?;
        }
        let session = start_headless_session(
            1280,
            800,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| v.set_document(state, cx))?;
        let f0 = session.frame()?;
        if let Some(tb) = f0.elements.get("page.block.t-wide").map(|e| e.bounds) {
            let (tx, ty) = (tb.x + tb.width * 0.5, tb.y + tb.height * 0.5);
            session.overlay(OverlayEvent::PointerMoved {
                x: tx,
                y: ty,
                pressed: false,
            })?;
            session.settle(120);
            let f1 = session.frame()?;
            let name = format!("{prefix}-wide-table-hscroll.png");
            save_session_png(&session, &out_dir.join(&name), &name)?;

            if let Some(bar) = f1
                .elements
                .get("page.block.t-wide.hscrollbar")
                .map(|e| e.bounds)
            {
                let (bx, by) = (bar.x + bar.width * 0.2, bar.y + 12.0);
                session
                    .headless_win
                    .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                        position: ui::point(ui::px(bx), ui::px(by)),
                        pressed_button: None,
                        modifiers: ui::Modifiers::default(),
                    }));
                let _ = session.frame();
                session
                    .headless_win
                    .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                        button: ui::MouseButton::Left,
                        position: ui::point(ui::px(bx), ui::px(by)),
                        modifiers: ui::Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }));
                let _ = session.frame();
                for step in 1..=6 {
                    session
                        .headless_win
                        .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                            position: ui::point(ui::px(bx + 40.0 * step as f32), ui::px(by)),
                            pressed_button: Some(ui::MouseButton::Left),
                            modifiers: ui::Modifiers::default(),
                        }));
                    let _ = session.frame();
                }
                session
                    .headless_win
                    .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                        button: ui::MouseButton::Left,
                        position: ui::point(ui::px(bx + 240.0), ui::px(by)),
                        modifiers: ui::Modifiers::default(),
                        click_count: 1,
                    }));
                session.settle(120);
                let name_drag = format!("{prefix}-wide-table-hscroll-dragged.png");
                save_session_png(&session, &out_dir.join(&name_drag), &name_drag)?;
            }
        }
    }

    // 6. CodeLangPicker Plain Text pinned & checked, plus empty state "No matching language".
    {
        let mut state = new_doc_state("Plain Text Code Language Picker")?;
        let code_id = "b-code-plain".to_string();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                &code_id,
                BlockSpec::Code {
                    text: "plain text sample line".into(),
                    language: None,
                    caption: String::new(),
                },
                Some("p-note"),
                None,
                10,
            )?;
        }
        let session = start_headless_session(
            1280,
            800,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| v.set_document(state, cx))?;
        session.frame()?;
        session.overlay(OverlayEvent::OpenCodeLangPicker(code_id))?;
        session.settle(200);
        let name_plain = format!("{prefix}-lang-picker-plain-text.png");
        save_session_png(&session, &out_dir.join(&name_plain), &name_plain)?;

        session.type_text("zzzz")?;
        session.settle(100);
        let name_empty = format!("{prefix}-lang-picker-empty.png");
        save_session_png(&session, &out_dir.join(&name_empty), &name_empty)?;
    }

    // 7. SelectPopover with 26 options + filter showing unclipped pinned Create row at bottom.
    {
        let (doc, db_id) = build_wide_db_and_select_doc()?;
        let session = start_headless_session(
            1280,
            800,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| {
            v.set_document(doc, cx);
            v.update_database_authoring(
                &db_id,
                |auth| {
                    auth.active_cell = Some(ActiveCellEditor {
                        row_id: "row-1".into(),
                        column_id: "col-cat".into(),
                        col_type: "select".into(),
                        draft: String::new(),
                        error: None,
                        select_filter: "Category".into(),
                        calendar_day_index: None,
                    });
                },
                cx,
            );
        })?;
        session.settle(120);
        let name_create = format!("{prefix}-select-popover-create.png");
        save_session_png(&session, &out_dir.join(&name_create), &name_create)?;
    }

    Ok(())
}
