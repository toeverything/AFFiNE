//! Offscreen PNG evidence renderer for Edgeless selection box micro-interactions
//! (Shape, Note, and Image selected states in Light and Dark themes at 1280x800).

use std::path::Path;

use anyhow::Result;
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType, SurfaceElementSpec};
use playground::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, room_client::DocState,
};
use y_octo::{Any, SessionValue};

use super::{s3_evidence_fixtures::save_session_png, start_headless_session};

fn build_selection_scene_doc() -> Result<DocState> {
    let mut state = DocState::new("edgeless-selection-evidence", 107)?;
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Edgeless Selection Evidence", 1)?;

    // Build a deterministic 240x160 gradient PNG blob for the spatial Image block.
    let mut img = image::RgbaImage::new(240, 160);
    for (x, y, px_out) in img.enumerate_pixels_mut() {
        let r = (48 + (x * 160 / 240)) as u8;
        let g = (110 + (y * 110 / 160)) as u8;
        let b = (210 - (x * 70 / 240)) as u8;
        *px_out = image::Rgba([r, g, b, 255]);
    }
    let mut png_bytes = Vec::new();
    image::DynamicImage::ImageRgba8(img).write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )?;
    state
        .blobs
        .insert("sel-evidence-image".to_string(), png_bytes.into());

    let page = state.workspace.ensure_page(HOME_PAGE_ID)?;
    page.add_block(
        "sel-root",
        BlockSpec::Page {
            title: "Edgeless Selection Evidence".into(),
        },
        None,
        None,
        1,
    )?;
    page.add_block("sel-surf", BlockSpec::Surface, Some("sel-root"), None, 2)?;
    page.add_surface_element(
        "sel-surf",
        "sel-shape",
        "a0",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[120,140,220,140]".into(),
            seed: 19,
            filled: true,
            text: Some("Architecture Node".into()),
        },
        3,
    )?;
    page.add_block(
        "sel-note",
        BlockSpec::Note {
            xywh: Some("[420,120,280,180]".into()),
        },
        Some("sel-root"),
        None,
        4,
    )?;
    page.add_block(
        "sel-note-p1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H3,
            text: "Design Notes".into(),
        },
        Some("sel-note"),
        None,
        5,
    )?;
    page.add_block(
        "sel-note-p2",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Drag either vertical edge to resize note width smoothly.".into(),
        },
        Some("sel-note"),
        None,
        6,
    )?;
    page.add_block(
        "sel-image",
        BlockSpec::Image {
            source_id: "sel-evidence-image".into(),
            width: 240.0,
            height: 160.0,
            caption: String::new(),
            xywh: Some("[780,130,240,160]".into()),
        },
        Some("sel-surf"),
        None,
        7,
    )?;
    page.set_block_prop(
        "sel-image",
        "prop:index",
        SessionValue::Any(Any::String("a2".into())),
        8,
    )?;
    Ok(state)
}

pub(super) fn render_edgeless_selection_evidence(out_dir: &Path, prefix: &str) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    for (theme, theme_tag) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        for (target_id, kind_tag) in [
            ("sel-shape", "shape"),
            ("sel-note", "note"),
            ("sel-image", "image"),
        ] {
            let doc = build_selection_scene_doc()?;
            let session = start_headless_session(
                1280,
                800,
                PlaygroundOptions {
                    theme,
                    mode: PlaygroundMode::Edgeless,
                    ..Default::default()
                },
            )?;
            session.view(|v, cx| {
                v.set_document(doc, cx);
                v.set_edgeless_camera(-40.0, -60.0, 1.0, cx);
            })?;
            session.frame()?;
            session.view(|v, cx| {
                v.edgeless_set_selection([target_id.to_string()], cx);
            })?;
            session.settle(200);
            let filename = format!("{prefix}-edgeless-selected-{kind_tag}-{theme_tag}.png");
            save_session_png(&session, &out_dir.join(&filename), &filename)?;
        }
    }
    Ok(())
}
