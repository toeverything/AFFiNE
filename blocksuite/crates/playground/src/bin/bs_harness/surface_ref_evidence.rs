//! Offscreen PNG evidence renderer for `affine:surface-ref` Frame, Group, and toolbar parity.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use blocksuite_playground_doc::schema::{
    BlockSpec, ConnectorEndpointSpec, ListType, ParagraphType, SurfaceElementSpec,
};
use playground::{
    HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, overlays::OverlayEvent, room_client::DocState,
};

use super::{s3_evidence_fixtures::save_session_png, start_headless_session};

fn new_clean_doc_state(title: &str) -> Result<DocState> {
    let mut state = DocState::new("surface-ref-evidence", 77)?;
    state
        .workspace
        .create_page(HOME_PAGE_ID, title, 1_795_731_000_000)?;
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
    page.add_block("p-surface", BlockSpec::Surface, Some("p-root"), None, 2)?;
    page.add_block(
        "p-note",
        BlockSpec::Note {
            xywh: Some("[0,600,800,300]".into()),
        },
        Some("p-root"),
        None,
        3,
    )?;
    Ok(state)
}

fn build_frame_with_note_doc() -> Result<DocState> {
    let mut state = new_clean_doc_state("Embedded Canvas Frame Parity")?;
    let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
    page.add_block(
        "frame-arch",
        BlockSpec::Frame {
            title: "Architecture Overview: Embedded Canvas Frame".into(),
            xywh: Some("[0,0,800,450]".into()),
            presentation_index: Some("a0".into()),
        },
        Some("p-surface"),
        None,
        10,
    )?;
    page.add_block(
        "frame-note",
        BlockSpec::Note {
            xywh: Some("[36,36,340,320]".into()),
        },
        Some("p-root"),
        None,
        11,
    )?;
    page.set_block_prop(
        "frame-note",
        "prop:displayMode",
        y_octo::SessionValue::Any(y_octo::Any::String("edgeless".into())),
        11,
    )?;
    page.add_block(
        "fn-h2",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H2,
            text: "Design Goals".into(),
        },
        Some("frame-note"),
        None,
        12,
    )?;
    page.add_block(
        "fn-p1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Notes inside embedded frames render real readable content.".into(),
        },
        Some("frame-note"),
        None,
        13,
    )?;
    page.add_block(
        "fn-l1",
        BlockSpec::List {
            list_type: ListType::Bulleted,
            text: "Full-width aspect-ratio viewport".into(),
            checked: false,
            order: None,
        },
        Some("frame-note"),
        None,
        14,
    )?;
    page.add_block(
        "fn-l2",
        BlockSpec::List {
            list_type: ListType::Todo,
            text: "Verify inner toolbar inset".into(),
            checked: true,
            order: None,
        },
        Some("frame-note"),
        None,
        15,
    )?;
    page.add_surface_element(
        "p-surface",
        "shape-top",
        "a1",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[450,70,220,90]".into(),
            seed: 11,
            filled: true,
            text: Some("Layout Engine".into()),
        },
        16,
    )?;
    page.set_surface_element_field(
        "p-surface",
        "shape-top",
        "fillColor",
        y_octo::SessionValue::Any(y_octo::Any::String("#dbeafe".into())),
        16,
    )?;
    page.set_surface_element_field(
        "p-surface",
        "shape-top",
        "strokeColor",
        y_octo::SessionValue::Any(y_octo::Any::String("#2563eb".into())),
        16,
    )?;
    page.add_surface_element(
        "p-surface",
        "shape-bot",
        "a2",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[450,270,220,90]".into(),
            seed: 12,
            filled: true,
            text: Some("GPU Painter".into()),
        },
        17,
    )?;
    page.set_surface_element_field(
        "p-surface",
        "shape-bot",
        "fillColor",
        y_octo::SessionValue::Any(y_octo::Any::String("#dcfce7".into())),
        17,
    )?;
    page.set_surface_element_field(
        "p-surface",
        "shape-bot",
        "strokeColor",
        y_octo::SessionValue::Any(y_octo::Any::String("#16a34a".into())),
        17,
    )?;
    page.add_surface_element(
        "p-surface",
        "conn-1",
        "a3",
        SurfaceElementSpec::Connector {
            mode: 1,
            seed: 13,
            source: ConnectorEndpointSpec {
                id: Some("shape-top".into()),
                position: Some([0.5, 1.0]),
            },
            target: ConnectorEndpointSpec {
                id: Some("shape-bot".into()),
                position: Some([0.5, 0.0]),
            },
            text: Some("prims".into()),
            label_xywh: None,
        },
        18,
    )?;
    page.add_block(
        "sref-frame",
        BlockSpec::SurfaceRef {
            reference: "frame-arch".into(),
            ref_flavour: "affine:frame".into(),
            caption: "Embedded architecture frame preview".into(),
        },
        Some("p-note"),
        None,
        19,
    )?;
    Ok(state)
}

fn build_group_doc() -> Result<DocState> {
    let mut state = new_clean_doc_state("Embedded Canvas Group Parity")?;
    let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
    page.add_block(
        "grp-note",
        BlockSpec::Note {
            xywh: Some("[40,40,300,220]".into()),
        },
        Some("p-root"),
        None,
        20,
    )?;
    page.set_block_prop(
        "grp-note",
        "prop:displayMode",
        y_octo::SessionValue::Any(y_octo::Any::String("edgeless".into())),
        20,
    )?;
    page.add_block(
        "gn-h2",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H2,
            text: "Group Note".into(),
        },
        Some("grp-note"),
        None,
        21,
    )?;
    page.add_block(
        "gn-p1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Grouped notes and shapes stay padded inside the dot-grid canvas.".into(),
        },
        Some("grp-note"),
        None,
        22,
    )?;
    page.add_surface_element(
        "p-surface",
        "grp-shape",
        "b0",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[380,60,200,120]".into(),
            seed: 21,
            filled: true,
            text: Some("Render Stage".into()),
        },
        23,
    )?;
    page.set_surface_element_field(
        "p-surface",
        "grp-shape",
        "fillColor",
        y_octo::SessionValue::Any(y_octo::Any::String("#fef3c7".into())),
        23,
    )?;
    page.set_surface_element_field(
        "p-surface",
        "grp-shape",
        "strokeColor",
        y_octo::SessionValue::Any(y_octo::Any::String("#d97706".into())),
        23,
    )?;
    page.add_surface_element(
        "p-surface",
        "grp-main",
        "b1",
        SurfaceElementSpec::Group {
            title: "Pipeline Group".into(),
            children: vec!["grp-note".into(), "grp-shape".into()],
            seed: 22,
        },
        24,
    )?;
    page.add_block(
        "sref-group",
        BlockSpec::SurfaceRef {
            reference: "grp-main".into(),
            ref_flavour: "group".into(),
            caption: String::new(),
        },
        Some("p-note"),
        None,
        25,
    )?;
    Ok(state)
}

pub(super) fn run_cli(args: &mut impl Iterator<Item = String>) -> Result<()> {
    let out_dir = PathBuf::from(
        args.next()
            .context("render-surface-ref-evidence requires an output directory")?,
    );
    let prefix = args.next().unwrap_or_else(|| "after".to_string());
    render_surface_ref_evidence(&out_dir, &prefix)
}

fn render_surface_ref_evidence(out_dir: &Path, prefix: &str) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;

    for (theme, tag) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let state = build_frame_with_note_doc()?;
        let session = start_headless_session(
            1040,
            760,
            PlaygroundOptions {
                theme,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| v.set_document(state, cx))?;
        session.settle(200);
        let name = format!("{prefix}-frame-note-{tag}");
        save_session_png(&session, &out_dir.join(format!("{name}.png")), &name)?;

        session.overlay(OverlayEvent::SelectBlock("sref-frame".into()))?;
        session.settle(200);
        let tb_name = format!("{prefix}-toolbar-selected-{tag}");
        save_session_png(&session, &out_dir.join(format!("{tb_name}.png")), &tb_name)?;
    }

    {
        let state = build_group_doc()?;
        let session = start_headless_session(
            1040,
            760,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        )?;
        session.view(|v, cx| v.set_document(state, cx))?;
        session.settle(200);
        let name = format!("{prefix}-group-light");
        save_session_png(&session, &out_dir.join(format!("{name}.png")), &name)?;
    }

    Ok(())
}
