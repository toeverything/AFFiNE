//! Capture pointer-driven Edgeless interactions from one deterministic board.

use std::path::Path;

use anyhow::{Context, Result};
use blocksuite_playground_doc::schema::{
    BlockSpec, ConnectorEndpointSpec, MindmapNodeSpec, SurfaceElementSpec,
};
use playground::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, room_client::DocState,
};

use super::{
    HeadlessSession, element_center, s3_evidence_fixtures::save_session_png, start_headless_session,
};

fn fixture() -> Result<DocState> {
    let mut state = DocState::new("edgeless-branches", 318)?;
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Release plan", 1)?;
    let page = state.workspace.ensure_page(HOME_PAGE_ID)?;
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Release plan".into(),
        },
        None,
        None,
        1,
    )?;
    page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)?;
    for (index, id, rect, text) in [
        ("a0", "mind-root", "[420,145,144,52]", "Plan"),
        ("a1", "mind-review", "[730,93,130,50]", "Review"),
        ("a2", "mind-ship", "[730,206,130,50]", "Ship"),
        ("a3", "mind-write", "[125,145,124,50]", "Write"),
        ("a4", "mind-docs", "[985,67,112,44]", "Docs"),
        ("a5", "mind-tests", "[985,151,112,44]", "Tests"),
        ("a6", "source", "[130,365,205,77]", "Start"),
    ] {
        page.add_surface_element(
            "surface",
            id,
            index,
            SurfaceElementSpec::Shape {
                shape_type: "rounded".into(),
                xywh: rect.into(),
                seed: 22,
                filled: true,
                text: Some(text.into()),
            },
            3,
        )?;
    }
    let children = [
        ("mind-root", "a0", None),
        ("mind-review", "a1", Some("mind-root")),
        ("mind-ship", "a2", Some("mind-root")),
        ("mind-write", "a3", Some("mind-root")),
        ("mind-docs", "a4", Some("mind-review")),
        ("mind-tests", "a5", Some("mind-review")),
    ]
    .into_iter()
    .map(|(id, index, parent)| {
        (
            id.into(),
            MindmapNodeSpec {
                index: index.into(),
                parent: parent.map(str::to_owned),
                collapsed: false,
            },
        )
    })
    .collect();
    page.add_surface_element(
        "surface",
        "map",
        "a7",
        SurfaceElementSpec::Mindmap {
            seed: 23,
            style: 1,
            layout_type: 2,
            children,
        },
        4,
    )?;
    for (id, index, line_y, label, label_rect) in [
        (
            "connector",
            "a8",
            505.0,
            Some("In review"),
            Some([608.0, 496.0, 70.0, 18.0]),
        ),
        ("unlabeled", "a9", 600.0, None, None),
    ] {
        page.add_surface_element(
            "surface",
            id,
            index,
            SurfaceElementSpec::Connector {
                mode: 0,
                seed: 24,
                source: ConnectorEndpointSpec::point(388.0, line_y),
                target: ConnectorEndpointSpec::point(898.0, line_y),
                text: label.map(str::to_owned),
                label_xywh: label_rect,
            },
            5,
        )?;
    }
    Ok(state)
}

fn save(session: &HeadlessSession, out: &Path, name: &str) -> Result<()> {
    let file = format!("{name}.png");
    save_session_png(session, &out.join(&file), &file)
}

fn reset(session: &HeadlessSession) -> Result<()> {
    let document = fixture()?;
    session.view(|view, cx| {
        view.set_document(document, cx);
        view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
    })?;
    session.frame()?;
    Ok(())
}

fn select(session: &HeadlessSession, id: &str) -> Result<()> {
    session.view(|view, cx| view.edgeless_set_selection([id.to_owned()], cx))?;
    session.frame()?;
    Ok(())
}

fn position(session: &HeadlessSession, x: f32, y: f32) -> Result<(f32, f32)> {
    session.update(|view, window, _| {
        let (origin, _) = view.canvas_rect(window);
        (x + f32::from(origin.x), y + f32::from(origin.y))
    })
}

fn click(session: &HeadlessSession, x: f32, y: f32) {
    session.pointer_down(x, y);
    session.pointer_up(x, y);
}

fn open_panel(session: &HeadlessSession) -> Result<()> {
    reset(session)?;
    select(session, "source")?;
    let start = element_center(&session.frame()?, "edgeless.auto_complete.e")?;
    let end = position(session, 461.0, 382.0)?;
    session.pointer_down(start.0, start.1);
    session.pointer_move(end.0, end.1, true);
    session.pointer_up(end.0, end.1);
    Ok(())
}

fn save_update(session: &HeadlessSession, out: &Path, name: &str) -> Result<()> {
    let document = session.view(|view, _| -> Result<Vec<u8>> {
        view.document()
            .workspace
            .page(HOME_PAGE_ID)
            .context("evidence page")?
            .encode_update_v1()
            .map_err(Into::into)
    })??;
    std::fs::write(out.join(format!("{name}.yjs")), document)?;
    Ok(())
}

pub(super) fn render_edgeless_interactions(out: &Path) -> Result<()> {
    std::fs::create_dir_all(out)?;
    let session = start_headless_session(
        1280,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    )?;
    reset(&session)?;
    select(&session, "mind-root")?;
    save(&session, out, "mindmap-root")?;
    let hover_dir = out.join("mindmap-button-hover");
    std::fs::create_dir_all(&hover_dir)?;
    let cursor = position(&session, 609.0, 171.0)?;
    session.pointer_move(cursor.0, cursor.1, false);
    for (i, elapsed) in [0, 60, 120, 180, 240, 300].into_iter().enumerate() {
        session.settle(if i == 0 { 0 } else { 60 });
        save(&session, &hover_dir, &format!("{elapsed:03}ms"))?;
    }
    let frame = session.frame()?;
    if let Ok((x, y)) = element_center(&frame, "edgeless.mindmap.add_child_right") {
        click(&session, x, y);
        save_update(&session, out, "mindmap-added-child")?;
        reset(&session)?;
    }
    select(&session, "mind-review")?;
    save(&session, out, "mindmap-branch")?;
    let frame = session.frame()?;
    if let Ok((x, y)) = element_center(&frame, "edgeless.mindmap.add_sibling") {
        click(&session, x, y);
        save_update(&session, out, "mindmap-added-sibling")?;
    }

    reset(&session)?;
    select(&session, "mind-review")?;
    let (x, y) = element_center(&session.frame()?, "edgeless.mindmap.toggle.mind-review")?;
    click(&session, x, y);
    session.view(|view, cx| view.edgeless_set_selection([], cx))?;
    let outside = position(&session, 1110.0, 335.0)?;
    session.pointer_move(outside.0, outside.1, false);
    save(&session, out, "mindmap-collapsed")?;
    save_update(&session, out, "mindmap-collapsed")?;

    reset(&session)?;
    let start = position(&session, 785.0, 225.0)?;
    let end = position(&session, 790.0, 118.0)?;
    session.pointer_down(start.0, start.1);
    session.pointer_move(end.0, end.1, true);
    save(&session, out, "mindmap-drag")?;
    session.pointer_up(end.0, end.1);
    save_update(&session, out, "mindmap-reparented")?;

    for (name, drop) in [("reordered", (745.0, 80.0)), ("detached", (1020.0, 380.0))] {
        reset(&session)?;
        let start = position(&session, 785.0, 225.0)?;
        let end = position(&session, drop.0, drop.1)?;
        session.pointer_down(start.0, start.1);
        session.pointer_move(end.0, end.1, true);
        session.pointer_up(end.0, end.1);
        save_update(&session, out, &format!("mindmap-{name}"))?;
    }

    open_panel(&session)?;
    save(&session, out, "complete-open")?;
    let frame = session.frame()?;
    if let Ok(ellipse) = element_center(&frame, "edgeless.auto_complete.panel.ellipse") {
        session.pointer_move(ellipse.0, ellipse.1, false);
        save(&session, out, "complete-preview")?;
        click(&session, ellipse.0, ellipse.1);
        save_update(&session, out, "complete-ellipse")?;
        for choice in [
            "square",
            "diamond",
            "triangle",
            "rounded_rectangle",
            "text",
            "note",
            "frame",
            "same",
        ] {
            open_panel(&session)?;
            let id = format!("edgeless.auto_complete.panel.{choice}");
            let (x, y) = element_center(&session.frame()?, &id)?;
            click(&session, x, y);
            save_update(&session, out, &format!("complete-{choice}"))?;
        }
        open_panel(&session)?;
        session.key("escape", false, false);
        element_center(&session.frame()?, "edgeless.auto_complete.panel")?;
        let (x, y) = position(&session, 1100.0, 420.0)?;
        click(&session, x, y);
        save_update(&session, out, "complete-closed")?;
    } else {
        save(&session, out, "complete-preview")?;
    }

    reset(&session)?;
    let start = position(&session, 643.0, 505.0)?;
    let end = position(&session, 808.0, 523.0)?;
    save(&session, out, "label-before-drag")?;
    session.pointer_down(start.0, start.1);
    session.pointer_move(end.0, end.1, true);
    save(&session, out, "label-during-drag")?;
    session.pointer_up(end.0, end.1);
    save(&session, out, "label-after-drag")?;
    save_update(&session, out, "label-after-drag")?;
    for x in [490.0, 796.0] {
        reset(&session)?;
        let pos = position(&session, x, 600.0)?;
        session
            .headless_win
            .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(pos.0), ui::px(pos.1)),
                modifiers: ui::Modifiers::default(),
                click_count: 2,
                first_mouse: false,
            }));
        session.pointer_up(pos.0, pos.1);
        save_update(&session, out, &format!("label-new-{x}"))?;
    }
    Ok(())
}
