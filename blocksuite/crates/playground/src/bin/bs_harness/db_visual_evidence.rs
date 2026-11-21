//! Offscreen PNG visual parity evidence renderer for `affine:database`
//! (`Table`, `Kanban`, `Calendar`) in Light & Dark desktop (`1280×860`) and Phone (`390×844`).

use std::{collections::BTreeMap, path::Path};

use anyhow::Result;
use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
};
use playground::{HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, room_client::DocState};
use serde_json::json;

use super::{
    s3_evidence_fixtures::{new_doc_state, save_session_png},
    start_headless_session,
};

fn build_db_visual_doc() -> Result<(DocState, String)> {
    build_db_visual_doc_ext(false)
}

fn build_db_visual_doc_ext(extra_overflow_views: bool) -> Result<(DocState, String)> {
    let mut state = new_doc_state("Database Visual Parity")?;
    let db_id = "db-visual".to_string();
    {
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        let mut cells = BTreeMap::new();
        cells.insert(
            "row-1".into(),
            BTreeMap::from([
                (
                    "col-status".into(),
                    DatabaseCellSpec::Text("opt-doing".into()),
                ),
                (
                    "col-tags".into(),
                    DatabaseCellSpec::MultiSelect(vec![
                        "tag-ui".into(),
                        "tag-rust".into(),
                        "tag-core".into(),
                    ]),
                ),
                ("col-budget".into(), DatabaseCellSpec::Number(4800.0)),
                ("col-progress".into(), DatabaseCellSpec::Integer(72)),
                ("col-done".into(), DatabaseCellSpec::Bool(false)),
                (
                    "col-due".into(),
                    DatabaseCellSpec::Integer(1_773_014_400_000),
                ),
                (
                    "col-end".into(),
                    DatabaseCellSpec::Integer(1_773_187_200_000),
                ),
            ]),
        );
        cells.insert(
            "row-2".into(),
            BTreeMap::from([
                (
                    "col-status".into(),
                    DatabaseCellSpec::Text("opt-todo".into()),
                ),
                (
                    "col-tags".into(),
                    DatabaseCellSpec::MultiSelect(vec!["tag-core".into(), "tag-ui".into()]),
                ),
                ("col-budget".into(), DatabaseCellSpec::Number(2400.0)),
                ("col-progress".into(), DatabaseCellSpec::Integer(35)),
                ("col-done".into(), DatabaseCellSpec::Bool(false)),
                (
                    "col-due".into(),
                    DatabaseCellSpec::Integer(1_773_273_600_000),
                ),
            ]),
        );
        cells.insert(
            "row-3".into(),
            BTreeMap::from([
                (
                    "col-status".into(),
                    DatabaseCellSpec::Text("opt-done".into()),
                ),
                (
                    "col-tags".into(),
                    DatabaseCellSpec::MultiSelect(vec!["tag-rust".into()]),
                ),
                ("col-budget".into(), DatabaseCellSpec::Number(6200.0)),
                ("col-progress".into(), DatabaseCellSpec::Integer(100)),
                ("col-done".into(), DatabaseCellSpec::Bool(true)),
                (
                    "col-due".into(),
                    DatabaseCellSpec::Integer(1_773_532_800_000),
                ),
            ]),
        );

        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Q1 Release Roadmap".into(),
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
                                { "id": "tag-rust", "value": "Rust", "color": "var(--affine-tag-teal)" },
                                { "id": "tag-core", "value": "Core", "color": "var(--affine-tag-yellow)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "col-budget".into(),
                        column_type: "number".into(),
                        name: "Budget".into(),
                        data: json!({ "format": "currencyUSD" }),
                    },
                    DatabaseColumnSpec {
                        id: "col-progress".into(),
                        column_type: "progress".into(),
                        name: "Progress".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-done".into(),
                        column_type: "checkbox".into(),
                        name: "Done".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-due".into(),
                        column_type: "date".into(),
                        name: "Start".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-end".into(),
                        column_type: "date".into(),
                        name: "End".into(),
                        data: json!({}),
                    },
                ],
                views: vec![
                    DatabaseViewSpec {
                        id: "v-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({
                            "columns": [
                                { "id": "title", "width": 220 },
                                { "id": "col-status", "width": 120 },
                                { "id": "col-tags", "width": 160 },
                                { "id": "col-budget", "width": 110 },
                                { "id": "col-progress", "width": 130 },
                                { "id": "col-done", "width": 80 }
                            ]
                        }),
                    },
                    DatabaseViewSpec {
                        id: "v-kanban".into(),
                        name: "Kanban".into(),
                        mode: "kanban".into(),
                        raw: json!({
                            "groupBy": {
                                "type": "groupBy",
                                "columnId": "col-status",
                                "name": "select"
                            },
                            "columns": [
                                { "id": "col-tags" },
                                { "id": "col-progress" },
                                { "id": "col-budget" },
                                { "id": "col-done" }
                            ]
                        }),
                    },
                    DatabaseViewSpec {
                        id: "v-cal".into(),
                        name: "Calendar".into(),
                        mode: "calendar".into(),
                        raw: json!({
                            "date": {
                                "startColumnId": "col-due",
                                "endColumnId": "col-end"
                            }
                        }),
                    },
                ]
                .into_iter()
                .chain(
                    extra_overflow_views
                        .then_some([
                            DatabaseViewSpec {
                                id: "v-roadmap".into(),
                                name: "Release Roadmap".into(),
                                mode: "table".into(),
                                raw: json!({}),
                            },
                            DatabaseViewSpec {
                                id: "v-backlog".into(),
                                name: "Sprint Backlog".into(),
                                mode: "table".into(),
                                raw: json!({}),
                            },
                        ])
                        .into_iter()
                        .flatten(),
                )
                .collect(),
                cells,
            }),
            Some("p-note"),
            None,
            10,
        )?;

        for (idx, (id, title)) in [
            ("row-1", "Column Schema & Type Switcher"),
            ("row-2", "Filter / Sort / Group Controls"),
            ("row-3", "Calendar Quick Add & Reschedule"),
        ]
        .into_iter()
        .enumerate()
        {
            page.add_block(
                id,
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

pub(super) fn render_db_visual_evidence(
    out_dir: &Path,
    prefix: &str,
    include_phone: bool,
) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;

    let views = [
        ("v-table", "table"),
        ("v-kanban", "kanban"),
        ("v-cal", "calendar"),
    ];

    for (theme, theme_name) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        for (view_id, view_name) in views {
            let (state, db_id) = build_db_visual_doc_ext(false)?;
            let session = start_headless_session(
                1280,
                860,
                PlaygroundOptions {
                    theme,
                    ..Default::default()
                },
            )?;
            session.view(|v, cx| {
                v.set_document(state, cx);
                v.set_database_active_view(&db_id, view_id, cx);
            })?;
            session.settle(120);
            let stem = format!("{prefix}-db-{view_name}-{theme_name}");
            save_session_png(&session, &out_dir.join(format!("{stem}.png")), &stem)?;
        }
    }

    if include_phone {
        for (view_id, view_name) in views {
            let (state, db_id) = build_db_visual_doc_ext(false)?;
            let session = start_headless_session(
                390,
                844,
                PlaygroundOptions {
                    theme: PlaygroundTheme::Light,
                    form_factor: playground::FormFactor::Phone,
                    database_readonly: false,
                    ..Default::default()
                },
            )?;
            session.view(|v, cx| {
                v.set_document(state, cx);
                v.set_database_active_view(&db_id, view_id, cx);
            })?;
            session.settle(120);
            let stem = format!("{prefix}-db-phone-{view_name}-light");
            save_session_png(&session, &out_dir.join(format!("{stem}.png")), &stem)?;
        }
        for (theme, theme_name) in [
            (PlaygroundTheme::Light, "light"),
            (PlaygroundTheme::Dark, "dark"),
        ] {
            let (state, db_id) = build_db_visual_doc_ext(true)?;
            let session = start_headless_session(
                390,
                844,
                PlaygroundOptions {
                    theme,
                    form_factor: playground::FormFactor::Phone,
                    database_readonly: false,
                    ..Default::default()
                },
            )?;
            session.view(|v, cx| {
                v.set_document(state, cx);
                v.set_database_active_view(&db_id, "v-roadmap", cx);
            })?;
            session.settle(120);
            let stem = format!("{prefix}-db-phone-tabs-overflow-{theme_name}");
            save_session_png(&session, &out_dir.join(format!("{stem}.png")), &stem)?;

            // Showcase 3-tab strip (`Table View / Kanban View / Calendar View`) at 390x844:
            // verifies `Calendar View` is 100% uncovered when non-overflowing or within 12px threshold.
            let showcase_session = start_headless_session(
                390,
                844,
                PlaygroundOptions {
                    theme,
                    form_factor: playground::FormFactor::Phone,
                    ..Default::default()
                },
            )?;
            showcase_session.view(|v, cx| {
                let _ = v.scroll_to_block("showcase-database", cx);
            })?;
            showcase_session.settle(120);
            let showcase_stem = format!("{prefix}-db-phone-showcase-3views-{theme_name}");
            save_session_png(
                &showcase_session,
                &out_dir.join(format!("{showcase_stem}.png")),
                &showcase_stem,
            )?;
        }
    }

    Ok(())
}

pub(super) fn render_r19_visual_evidence(out_dir: &Path, prefix: &str) -> Result<()> {
    use anyhow::Context as _;
    use playground::database::DatabaseAuthoringHitKind;

    use super::dnd_motion_evidence::db_hit_screen_center;

    std::fs::create_dir_all(out_dir)?;
    let save_r19_png = |session: &super::HeadlessSession, stem: &str| -> Result<()> {
        let path = out_dir.join(format!("{stem}.png"));
        save_session_png(session, &path, stem)
    };

    // 1. R19-P1-1: Calendar in-place title edit (`v-cal`, clicking `row-2` chip).
    {
        let (state, db_id) = build_db_visual_doc()?;
        let session = start_headless_session(
            960,
            680,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| {
            v.set_document(state, cx);
            v.set_database_active_view(&db_id, "v-cal", cx);
        })?;
        session.settle(60);
        session.frame()?;
        let chip_pt = db_hit_screen_center(&session, &db_id, |k| {
            matches!(
                k,
                DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, .. } if row_id == "row-2"
            )
        })
        .or_else(|| {
            db_hit_screen_center(&session, &db_id, |k| {
                matches!(k, DatabaseAuthoringHitKind::CalendarDragEventStart { .. })
            })
        })
        .context("calendar chip not found")?;
        session.pointer_move(chip_pt.0, chip_pt.1, false);
        session.pointer_down(chip_pt.0, chip_pt.1);
        session.settle(16);
        session.pointer_up(chip_pt.0, chip_pt.1);
        session.settle(30);
        let stem = format!("{prefix}-r19-calendar-inline-edit-light");
        save_r19_png(&session, &stem)?;
    }

    // 2. R19-P2-1: Wide Table row drag inside 760px viewport (`TableRowReorder` drop line clipped).
    {
        let (state, db_id) = build_db_visual_doc()?;
        let session = start_headless_session(
            760,
            560,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| {
            v.set_document(state, cx);
            v.set_database_active_view(&db_id, "v-table", cx);
        })?;
        session.settle(60);
        session.frame()?;
        let row1_cell = db_hit_screen_center(&session, &db_id, |k| {
            matches!(
                k,
                DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                    if row_id == "row-1" && column_id == "title"
            )
        })
        .context("row-1 title cell not found")?;
        let row3_cell = db_hit_screen_center(&session, &db_id, |k| {
            matches!(
                k,
                DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                    if row_id == "row-3" && column_id == "title"
            )
        })
        .context("row-3 title cell not found")?;
        session.pointer_move(row1_cell.0, row1_cell.1, false);
        session.settle(32);
        session.frame()?;
        let handle_pt = (row1_cell.0 - 115.0, row1_cell.1);
        session.pointer_move(handle_pt.0, handle_pt.1, false);
        session.settle(16);
        session.pointer_down(handle_pt.0, handle_pt.1);
        session.settle(32);
        for step in 1..=8 {
            let t = step as f32 / 8.0;
            let x = handle_pt.0 + 18.0 * t;
            let y = handle_pt.1 + (row3_cell.1 + 16.0 - handle_pt.1) * t;
            session.pointer_move(x, y, true);
            session.settle(16);
        }
        let stem = format!("{prefix}-r19-table-row-drag-clipped-light");
        save_r19_png(&session, &stem)?;
        session.pointer_up(handle_pt.0 + 18.0, row3_cell.1 + 16.0);
    }

    // 3. R19-P2-2: 390x844 narrow Desktop Kanban view switcher (closed & floating More open, Dark).
    {
        let (state, db_id) = build_db_visual_doc_ext(true)?;
        let session = start_headless_session(
            390,
            844,
            PlaygroundOptions {
                theme: PlaygroundTheme::Dark,
                form_factor: playground::FormFactor::Desktop,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| {
            v.set_document(state, cx);
            v.set_database_active_view(&db_id, "v-kanban", cx);
        })?;
        session.settle(60);
        session.frame()?;
        let stem_closed = format!("{prefix}-r19-narrow-desktop-kanban-dark");
        save_r19_png(&session, &stem_closed)?;

        session.view(|v, cx| {
            let more_rect = v
                .database_hits(&db_id)
                .iter()
                .find(|h| {
                    matches!(
                        h.kind,
                        playground::database::DatabaseHitKind::ToggleMoreViews
                    )
                })
                .map(|h| h.rect);
            if let Some(r) = more_rect {
                let _ = v.click_database_point(&db_id, r.x + r.w * 0.5, r.y + r.h * 0.5, None, cx);
            }
        })?;
        session.settle(60);
        let stem_open = format!("{prefix}-r19-narrow-desktop-kanban-more-dark");
        save_r19_png(&session, &stem_open)?;
    }

    // 4. R19-P2-3: Table `Title` cell first click in middle of string places caret at click X.
    {
        let (state, db_id) = build_db_visual_doc()?;
        let session = start_headless_session(
            960,
            520,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| {
            v.set_document(state, cx);
            v.set_database_active_view(&db_id, "v-table", cx);
        })?;
        session.settle(60);
        session.frame()?;
        let row2_cell = db_hit_screen_center(&session, &db_id, |k| {
            matches!(
                k,
                DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                    if row_id == "row-2" && column_id == "title"
            )
        })
        .context("row-2 title cell not found")?;
        let click_pt = (row2_cell.0 - 44.0, row2_cell.1);
        session.pointer_move(click_pt.0, click_pt.1, false);
        session.pointer_down(click_pt.0, click_pt.1);
        session.settle(16);
        session.pointer_up(click_pt.0, click_pt.1);
        session.settle(30);
        let stem = format!("{prefix}-r19-table-first-click-caret-light");
        save_r19_png(&session, &stem)?;
    }

    Ok(())
}

/// Render desktop hover, row/card ops, title editing, CenterPeek, and Calendar hover evidence
/// PNGs at `1280×860`.
pub fn render_db_hover_evidence(out_dir: &Path) -> Result<()> {
    use super::dnd_motion_evidence::db_hit_screen_center;
    use anyhow::Context as _;
    use blocksuite_editor::database::DatabaseAuthoringHitKind;

    std::fs::create_dir_all(out_dir)?;

    // 1. Table hover with 4x12 grip + title cell OPEN / ... ops.
    {
        let (state, db_id) = build_db_visual_doc_ext(false)?;
        let session = start_headless_session(
            1280,
            860,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| {
            v.set_document(state, cx);
            v.set_database_active_view(&db_id, "v-table", cx);
        })?;
        session.settle(60);
        session.frame()?;
        let row1 = db_hit_screen_center(&session, &db_id, |k| {
            matches!(
                k,
                DatabaseAuthoringHitKind::EditCell { row_id, col_type, .. }
                    if row_id == "row-1" && col_type == "title"
            )
        })
        .context("row-1 title cell")?;
        session.pointer_move(row1.0, row1.1, false);
        session.settle(30);
        save_session_png(
            &session,
            &out_dir.join("after-table-hover-row-ops.png"),
            "after-table-hover-row-ops",
        )?;

        // 1b. Pressing the hovered title in place edits it and hides the row's OPEN / … ops.
        session.pointer_down(row1.0, row1.1);
        session.settle(16);
        session.pointer_up(row1.0, row1.1);
        session.settle(30);
        save_session_png(
            &session,
            &out_dir.join("after-table-title-edit-hides-row-ops.png"),
            "after-table-title-edit-hides-row-ops",
        )?;
        session.key("escape", false, false);
        session.settle(30);

        // 2. Desktop centered Record Peek detail panel, then its title in edit.
        session.view(|v, cx| {
            v.open_database_record_sheet(&db_id, "row-1", cx);
        })?;
        session.settle(30);
        save_session_png(
            &session,
            &out_dir.join("after-desktop-record-peek.png"),
            "after-desktop-record-peek",
        )?;
        let title =
            super::element_center(&session.frame()?, "overlay.database_record_sheet.title")?;
        session.pointer_down(title.0, title.1);
        session.settle(16);
        session.pointer_up(title.0, title.1);
        session.settle(30);
        session.type_text(" (edited)")?;
        session.settle(30);
        save_session_png(
            &session,
            &out_dir.join("after-desktop-record-peek-title-edit.png"),
            "after-desktop-record-peek-title-edit",
        )?;
    }

    // 3. Kanban card & lane header hover ops.
    {
        let (state, db_id) = build_db_visual_doc_ext(false)?;
        let session = start_headless_session(
            1280,
            860,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| {
            v.set_document(state, cx);
            v.set_database_active_view(&db_id, "v-kanban", cx);
        })?;
        session.settle(60);
        session.frame()?;
        let card2 = db_hit_screen_center(&session, &db_id, |k| {
            matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "row-2")
        })
        .context("kanban row-2 card")?;
        session.pointer_move(card2.0, card2.1, false);
        session.settle(30);
        save_session_png(
            &session,
            &out_dir.join("after-kanban-hover-card-ops.png"),
            "after-kanban-hover-card-ops",
        )?;
    }

    // 4. Calendar hover (day + New row) + Calendar idle (no permanent Today +).
    {
        let (state, db_id) = build_db_visual_doc_ext(false)?;
        let session = start_headless_session(
            1280,
            860,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| {
            v.set_document(state, cx);
            v.set_database_active_view(&db_id, "v-cal", cx);
        })?;
        session.settle(60);
        session.frame()?;
        // 4a. Calendar day hover (+ New row) and 4b. Dual-date-col event resize handles.
        let day_pt = db_hit_screen_center(&session, &db_id, |k| {
            matches!(k, DatabaseAuthoringHitKind::CalendarDayDropTarget { .. })
        })
        .context("calendar day cell")?;
        session.pointer_move(day_pt.0, day_pt.1, false);
        session.settle(30);
        save_session_png(
            &session,
            &out_dir.join("after-calendar-hover.png"),
            "after-calendar-hover",
        )?;
        if let Some(ev_pt) = db_hit_screen_center(&session, &db_id, |k| {
            matches!(k, DatabaseAuthoringHitKind::CalendarDragEventStart { .. })
        }) {
            session.pointer_move(ev_pt.0, ev_pt.1, false);
            session.settle(30);
            save_session_png(
                &session,
                &out_dir.join("after-calendar-event-resize-hover.png"),
                "after-calendar-event-resize-hover",
            )?;
        }
    }

    Ok(())
}
