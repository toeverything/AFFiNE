//! Deterministic 60 fps frame-by-frame motion evidence recorder for drag-and-drop interactions
//! across Kanban, Page block tree, Database Table (rows/columns), and Edgeless (snap/frame/HUD).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
    SurfaceElementSpec,
};
use playground::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
    database::DatabaseAuthoringHitKind, room_client::DocState,
};
use serde_json::json;

use super::{
    HeadlessSession, demo::DemoRecorder, element_center, s3_evidence_fixtures::save_session_png,
    start_headless_session,
};

fn build_empty_page_doc(title: &str) -> Result<DocState> {
    let mut state = DocState::new("dnd-motion", 88)?;
    state.workspace.create_page(HOME_PAGE_ID, title, 1)?;
    let page = state.workspace.ensure_page(HOME_PAGE_ID)?;
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: title.into(),
        },
        None,
        None,
        1,
    )?;
    page.add_block(
        "p-note",
        BlockSpec::Note { xywh: None },
        Some("p-root"),
        None,
        2,
    )?;
    Ok(state)
}

fn build_kanban_motion_doc() -> Result<(DocState, String)> {
    let mut state = build_empty_page_doc("Kanban Drag & Drop Motion")?;
    let db_id = "db-kanban-motion".to_string();
    {
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        let mut cells = BTreeMap::new();
        for (row_id, status, tag, prog) in [
            ("k-r1", "opt-todo", "tag-ui", 25),
            ("k-r2", "opt-todo", "tag-core", 40),
            ("k-r3", "opt-todo", "tag-rust", 15),
            ("k-r4", "opt-doing", "tag-ui", 65),
            ("k-r5", "opt-doing", "tag-rust", 80),
            ("k-r6", "opt-done", "tag-core", 100),
        ] {
            cells.insert(
                row_id.into(),
                BTreeMap::from([
                    ("col-status".into(), DatabaseCellSpec::Text(status.into())),
                    (
                        "col-tags".into(),
                        DatabaseCellSpec::MultiSelect(vec![tag.into()]),
                    ),
                    ("col-progress".into(), DatabaseCellSpec::Integer(prog)),
                ]),
            );
        }
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Sprint Board".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Task".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({
                            "options": [
                                { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                                { "id": "opt-doing", "value": "In Progress", "color": "var(--affine-tag-orange)" },
                                { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "col-tags".into(),
                        column_type: "multi-select".into(),
                        name: "Tags".into(),
                        data: json!({
                            "options": [
                                { "id": "tag-ui", "value": "UI", "color": "var(--affine-tag-purple)" },
                                { "id": "tag-core", "value": "Core", "color": "var(--affine-tag-teal)" },
                                { "id": "tag-rust", "value": "Rust", "color": "var(--affine-tag-red)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "col-progress".into(),
                        column_type: "progress".into(),
                        name: "Progress".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-kanban".into(),
                    name: "Board".into(),
                    mode: "kanban".into(),
                    raw: json!({
                        "groupBy": {
                            "type": "groupBy",
                            "columnId": "col-status",
                            "name": "select"
                        },
                        "columns": [
                            { "id": "title" },
                            { "id": "col-tags" },
                            { "id": "col-progress" }
                        ]
                    }),
                }],
                cells,
            }),
            Some("p-note"),
            None,
            10,
        )?;
        for (idx, (row_id, title)) in [
            ("k-r1", "Design ghost card elevation"),
            ("k-r2", "Wire drop slot indicator"),
            ("k-r3", "Verify single-step Undo"),
            ("k-r4", "Implement ease-out settle"),
            ("k-r5", "Edge auto-scroll controller"),
            ("k-r6", "Audit 60 fps frame continuity"),
        ]
        .into_iter()
        .enumerate()
        {
            page.add_block(
                row_id,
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

fn build_page_table_motion_doc() -> Result<(DocState, String)> {
    let mut state = build_empty_page_doc("Page & Table Drag Motion")?;
    let db_id = "db-table-motion".to_string();
    {
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        for (idx, (id, text)) in [
            ("p-1", "First draggable paragraph block"),
            ("p-2", "Second paragraph anchor block"),
            ("p-3", "Third paragraph anchor block"),
        ]
        .into_iter()
        .enumerate()
        {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: text.into(),
                },
                Some("p-note"),
                None,
                10 + idx as u64,
            )?;
        }
        let mut cells = BTreeMap::new();
        for (row_id, status, pts) in [
            ("t-r1", "opt-todo", 3.0),
            ("t-r2", "opt-doing", 5.0),
            ("t-r3", "opt-done", 8.0),
        ] {
            cells.insert(
                row_id.into(),
                BTreeMap::from([
                    ("col-status".into(), DatabaseCellSpec::Text(status.into())),
                    ("col-pts".into(), DatabaseCellSpec::Number(pts)),
                ]),
            );
        }
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Sprint Backlog".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Task".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({
                            "options": [
                                { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                                { "id": "opt-doing", "value": "Doing", "color": "var(--affine-tag-orange)" },
                                { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "col-pts".into(),
                        column_type: "number".into(),
                        name: "Points".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "columns": [
                            { "id": "title", "width": 220 },
                            { "id": "col-status", "width": 140 },
                            { "id": "col-pts", "width": 120 }
                        ]
                    }),
                }],
                cells,
            }),
            Some("p-note"),
            None,
            20,
        )?;
        for (idx, (row_id, title)) in [
            ("t-r1", "Row Alpha — Drag handle reorder"),
            ("t-r2", "Row Beta — Column drag reorder"),
            ("t-r3", "Row Gamma — Resize guide line"),
        ]
        .into_iter()
        .enumerate()
        {
            page.add_block(
                row_id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: title.into(),
                },
                Some(&db_id),
                None,
                30 + idx as u64,
            )?;
        }
    }
    Ok((state, db_id))
}

fn build_edgeless_motion_doc() -> Result<DocState> {
    let mut state = build_empty_page_doc("Edgeless Snap & HUD Motion")?;
    {
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.add_block("p-surface", BlockSpec::Surface, Some("p-root"), None, 10)?;
        page.add_block(
            "frame-1",
            BlockSpec::Frame {
                title: "Target Frame".into(),
                xywh: Some("[520,120,320,240]".into()),
                presentation_index: None,
            },
            Some("p-surface"),
            None,
            11,
        )?;
        page.add_surface_element(
            "p-surface",
            "shape-anchor",
            "a1",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[160,260,140,90]".into(),
                seed: 11,
                filled: true,
                text: Some("Anchor".into()),
            },
            12,
        )?;
        page.add_surface_element(
            "p-surface",
            "shape-mover",
            "a2",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[110,120,140,90]".into(),
                seed: 22,
                filled: true,
                text: Some("Drag Me".into()),
            },
            13,
        )?;
    }
    Ok(state)
}

pub(super) fn db_hit_screen_center<F>(
    session: &HeadlessSession,
    block_id: &str,
    pred: F,
) -> Option<(f32, f32)>
where
    F: Fn(&DatabaseAuthoringHitKind) -> bool,
{
    let mut out = None;
    let _ = session.app.update(|cx| {
        let _ = session.window_handle.update(cx, |view, window, _| {
            out = view.database_authoring_hit_screen_center(block_id, window, &pred);
        });
    });
    out
}

/// Record 60 fps PNG frames for `kanban`, `page-table`, or `edgeless` drag-and-drop motion evidence.
pub(super) fn record_dnd_evidence(scene: &str, out_dir: PathBuf) -> Result<()> {
    std::fs::create_dir_all(&out_dir)?;
    match scene {
        "kanban" => record_kanban_motion(&out_dir),
        "page-table" => record_page_table_motion(&out_dir),
        "edgeless" => record_edgeless_motion(&out_dir),
        other => anyhow::bail!(
            "unknown dnd evidence scene {other:?} (expected kanban|page-table|edgeless)"
        ),
    }
}

fn record_kanban_motion(out_dir: &Path) -> Result<()> {
    let (doc, db_id) = build_kanban_motion_doc()?;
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

    let mut demo = DemoRecorder::new(&session, out_dir.to_path_buf(), (360.0, 220.0));
    demo.hold(10)?;

    // 1. Same-lane drag: move card k-r1 below card k-r3 in Todo lane.
    let card1 = db_hit_screen_center(&session, &db_id, |k| {
        matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "k-r1")
    })
    .context("k-r1 card drag region not found")?;
    let card3 = db_hit_screen_center(&session, &db_id, |k| {
        matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "k-r3")
    })
    .context("k-r3 card drag region not found")?;

    demo.move_to(card1, 8)?;
    demo.press();
    demo.hold(3)?;
    demo.move_to((card3.0 + 14.0, card3.1 + 36.0), 26)?;
    save_session_png(
        &session,
        &out_dir.join("still-kanban-same-lane-mid-drag.png"),
        "kanban-same-lane-mid-drag",
    )?;
    demo.release();
    demo.hold(16)?;

    // 2. Cross-lane drag: move card k-r2 into the middle of In Progress lane (between k-r4 and k-r5).
    let card2 = db_hit_screen_center(&session, &db_id, |k| {
        matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "k-r2")
    })
    .context("k-r2 card drag region not found")?;
    let card5 = db_hit_screen_center(&session, &db_id, |k| {
        matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "k-r5")
    })
    .context("k-r5 card drag region not found")?;

    demo.move_to(card2, 10)?;
    demo.press();
    demo.hold(3)?;
    demo.move_to((card5.0, card5.1 - 24.0), 30)?;
    save_session_png(
        &session,
        &out_dir.join("still-kanban-cross-lane-mid-drag.png"),
        "kanban-cross-lane-mid-drag",
    )?;
    demo.release();
    demo.hold(18)?;
    save_session_png(
        &session,
        &out_dir.join("still-kanban-after-drop.png"),
        "kanban-after-drop",
    )?;

    println!(
        "record-dnd-evidence kanban wrote {} frames at 60 fps",
        demo.frame_count()
    );
    Ok(())
}

fn record_page_table_motion(out_dir: &Path) -> Result<()> {
    let (doc, db_id) = build_page_table_motion_doc()?;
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

    let mut demo = DemoRecorder::new(&session, out_dir.to_path_buf(), (400.0, 180.0));
    demo.hold(8)?;

    // 1. Page block tree drag: hover p-1, grab drag handle, drag below p-3.
    let snap = session.frame()?;
    let p1 = element_center(&snap, "page.block.p-1")?;
    let p3 = element_center(&snap, "page.block.p-3")?;
    demo.move_to(p1, 8)?;
    let snap = session.frame()?;
    if let Ok(handle) = element_center(&snap, "overlay.drag_handle") {
        demo.move_to(handle, 6)?;
        demo.press();
        demo.hold(2)?;
        demo.move_to((p3.0 + 30.0, p3.1 + 18.0), 24)?;
        save_session_png(
            &session,
            &out_dir.join("still-page-tree-mid-drag.png"),
            "page-tree-mid-drag",
        )?;
        demo.release();
        demo.hold(10)?;
    }

    // 2. Table row drag reorder (move t-r1 below t-r3).
    if let Some(row1_cell) = db_hit_screen_center(
        &session,
        &db_id,
        |k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "t-r1" && column_id == "title"),
    ) && let Some(row3_cell) = db_hit_screen_center(
        &session,
        &db_id,
        |k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "t-r3" && column_id == "title"),
    ) {
        demo.move_to(row1_cell, 8)?;
        let snap = session.frame()?;
        let handle_pt = element_center(&snap, "overlay.table_row_drag_handle")
            .context("overlay.table_row_drag_handle must appear on row hover")?;
        demo.move_to(handle_pt, 6)?;
        demo.press();
        demo.hold(2)?;
        demo.move_to((handle_pt.0 + 16.0, row3_cell.1 + 16.0), 22)?;
        let drag_snap = session.frame()?;
        anyhow::ensure!(
            drag_snap
                .elements
                .contains_key("overlay.table_row_drop_indicator"),
            "overlay.table_row_drop_indicator must be present during table row drag"
        );
        save_session_png(
            &session,
            &out_dir.join("still-table-row-mid-drag.png"),
            "table-row-mid-drag",
        )?;
        demo.release();
        demo.hold(10)?;
    }

    // 3. Table column header drag reorder (drag col-status past col-pts).
    if let Some(col_status) = db_hit_screen_center(
        &session,
        &db_id,
        |k| matches!(k, DatabaseAuthoringHitKind::OpenColumnMenu { column_id } if column_id == "col-status"),
    ) && let Some(col_pts) = db_hit_screen_center(
        &session,
        &db_id,
        |k| matches!(k, DatabaseAuthoringHitKind::OpenColumnMenu { column_id } if column_id == "col-pts"),
    ) {
        demo.move_to(col_status, 8)?;
        demo.press();
        demo.hold(2)?;
        demo.move_to((col_pts.0 + 40.0, col_pts.1), 22)?;
        save_session_png(
            &session,
            &out_dir.join("still-table-col-mid-drag.png"),
            "table-col-mid-drag",
        )?;
        demo.release();
        demo.hold(12)?;
    }

    println!(
        "record-dnd-evidence page-table wrote {} frames at 60 fps",
        demo.frame_count()
    );
    Ok(())
}

fn record_edgeless_motion(out_dir: &Path) -> Result<()> {
    let doc = build_edgeless_motion_doc()?;
    let session = start_headless_session(
        1280,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    )?;
    session.view(|v, cx| v.set_document(doc, cx))?;
    session.frame()?;

    let mut demo = DemoRecorder::new(&session, out_dir.to_path_buf(), (400.0, 300.0));
    demo.hold(8)?;

    let snap = session.frame()?;
    if let Ok(mover) = element_center(&snap, "edgeless.surface.shape-mover")
        && let Ok(anchor) = element_center(&snap, "edgeless.surface.shape-anchor")
        && let Ok(frame) = element_center(&snap, "edgeless.frame.frame-1")
    {
        // 1. Drag mover horizontally into X-alignment with anchor (triggers Snap Guidelines).
        demo.move_to(mover, 8)?;
        demo.press();
        demo.hold(2)?;
        demo.move_to((anchor.0, mover.1), 20)?;
        save_session_png(
            &session,
            &out_dir.join("still-edgeless-snap-guide.png"),
            "edgeless-snap-guide",
        )?;
        // 2. Continue dragging into Frame (triggers Frame highlight).
        demo.move_to((frame.0, frame.1), 22)?;
        save_session_png(
            &session,
            &out_dir.join("still-edgeless-frame-highlight.png"),
            "edgeless-frame-highlight",
        )?;
        demo.release();
        demo.hold(8)?;

        // 3. Resize via SE handle (shows live W x H HUD).
        let snap = session.frame()?;
        if let Ok(se) = element_center(&snap, "edgeless.handle.se") {
            demo.move_to(se, 8)?;
            demo.press();
            demo.move_to((se.0 + 48.0, se.1 + 32.0), 18)?;
            save_session_png(
                &session,
                &out_dir.join("still-edgeless-resize-hud.png"),
                "edgeless-resize-hud",
            )?;
            demo.release();
            demo.hold(8)?;
        }

        // 4. Rotate via Rotate handle (shows live angle HUD).
        let snap = session.frame()?;
        if let Ok(rot) = element_center(&snap, "edgeless.handle.rotate") {
            demo.move_to(rot, 8)?;
            demo.press();
            demo.move_to((rot.0 + 42.0, rot.1 + 22.0), 18)?;
            save_session_png(
                &session,
                &out_dir.join("still-edgeless-rotate-hud.png"),
                "edgeless-rotate-hud",
            )?;
            demo.release();
            demo.hold(10)?;
        }
    }

    println!(
        "record-dnd-evidence edgeless wrote {} frames at 60 fps",
        demo.frame_count()
    );
    Ok(())
}
