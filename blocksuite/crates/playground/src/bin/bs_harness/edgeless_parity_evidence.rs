//! Render the Edgeless headers and selected element toolbars in both themes.

use std::path::Path;

use anyhow::{Result, ensure};
use blocksuite_playground_doc::schema::{
    BlockSpec, ConnectorEndpointSpec, MindmapNodeSpec, ParagraphType, SurfaceElementSpec,
};
use playground::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
    edgeless::{EdgelessElementAction, ElementColorSlot, ElementSubMenu},
    room_client::DocState,
};
use y_octo::{Any, SessionValue};

use super::{s3_evidence_fixtures::save_session_png, start_headless_session};

fn fixture() -> Result<DocState> {
    let mut state = DocState::new("edgeless-parity", 912)?;
    for (id, title) in [
        (HOME_PAGE_ID, "Architecture review"),
        ("doc:release-notes", "Release notes"),
    ] {
        state.workspace.create_page(id, title, 1)?;
        let page = state.workspace.ensure_page(id)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: title.into(),
            },
            None,
            None,
            1,
        )?;
        if id != HOME_PAGE_ID {
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )?;
            page.add_block(
                "summary",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Review the navigation and editor changes before the next release."
                        .into(),
                },
                Some("note"),
                None,
                3,
            )?;
        }
    }
    let page = state.workspace.ensure_page(HOME_PAGE_ID)?;
    page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)?;
    page.add_block(
        "note",
        BlockSpec::Note {
            xywh: Some("[80,380,300,200]".into()),
        },
        Some("root"),
        None,
        3,
    )?;
    page.add_block(
        "summary",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Prepare the architecture review.".into(),
        },
        Some("note"),
        None,
        4,
    )?;
    for (id, rect, folded) in [
        ("expanded", [80.0, 144.0, 378.0, 124.0], false),
        ("folded", [80.0, 286.0, 378.0, 48.0], true),
    ] {
        page.add_block(
            id,
            BlockSpec::EmbedSyncedDoc {
                page_id: "doc:release-notes".into(),
                caption: String::new(),
            },
            Some("surface"),
            None,
            5,
        )?;
        page.set_block_xywh(id, rect, 6)?;
        if folded {
            page.set_block_prop(
                id,
                "prop:preFoldHeight",
                SessionValue::Any(Any::Float64(124.0.into())),
                7,
            )?;
        }
    }
    for (id, index, rect, text) in [
        ("shape", "a0", "[590,250,155,85]", "Source"),
        ("target", "a1", "[1030,250,128,85]", "Target"),
        ("mind-root", "a3", "[820,530,140,48]", "Release"),
        ("mind-branch", "a4", "[1030,530,125,48]", "Verify"),
    ] {
        page.add_surface_element(
            "surface",
            id,
            index,
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: rect.into(),
                seed: 8,
                filled: true,
                text: Some(text.into()),
            },
            8,
        )?;
    }
    page.add_surface_element(
        "surface",
        "connector",
        "a2",
        SurfaceElementSpec::Connector {
            mode: 0,
            seed: 9,
            source: ConnectorEndpointSpec::element("shape", Some([1.0, 0.5])),
            target: ConnectorEndpointSpec::element("target", Some([0.0, 0.5])),
            text: Some("Review".into()),
            label_xywh: None,
        },
        9,
    )?;
    page.add_surface_element(
        "surface",
        "mindmap",
        "a5",
        SurfaceElementSpec::Mindmap {
            seed: 10,
            style: 1,
            layout_type: 1,
            children: vec![
                (
                    "mind-root".into(),
                    MindmapNodeSpec {
                        index: "a0".into(),
                        parent: None,
                        collapsed: false,
                    },
                ),
                (
                    "mind-branch".into(),
                    MindmapNodeSpec {
                        index: "a1".into(),
                        parent: Some("mind-root".into()),
                        collapsed: false,
                    },
                ),
            ],
        },
        10,
    )?;
    Ok(state)
}

pub(super) fn render_edgeless_parity_evidence(out: &Path) -> Result<()> {
    std::fs::create_dir_all(out)?;
    for (theme, name) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let session = start_headless_session(
            1280,
            800,
            PlaygroundOptions {
                theme,
                mode: PlaygroundMode::Edgeless,
                ..Default::default()
            },
        )?;
        let doc = fixture()?;
        session.view(|view, cx| {
            view.set_document(doc, cx);
            view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
        })?;
        let save = |state: &str, expected: &[&str]| -> Result<()> {
            session.settle(200);
            let frame = session.frame()?;
            for key in expected {
                ensure!(
                    frame.elements.contains_key(*key),
                    "missing {key} for {state} ({name})"
                );
            }
            let file = format!("{state}-{name}.png");
            save_session_png(&session, &out.join(&file), &file)
        };
        save(
            "synced-doc-header",
            &[
                "edgeless.block.expanded.header.open",
                "edgeless.block.folded.header.toggle",
            ],
        )?;
        for (id, name, action, expected) in [
            (
                "note",
                "note-style",
                Some(EdgelessElementAction::ToggleSubMenu(
                    ElementSubMenu::NoteStyle,
                )),
                "chrome.edgeless_element_toolbar.note_style.radius.slider",
            ),
            (
                "connector",
                "connector-toolbar",
                None,
                "chrome.edgeless_element_toolbar.connector_flip",
            ),
            (
                "shape",
                "shape-color-picker",
                Some(EdgelessElementAction::ToggleColorPicker(
                    ElementColorSlot::Fill,
                )),
                "chrome.edgeless_element_toolbar.color_picker",
            ),
            (
                "mind-root",
                "mindmap-toolbar",
                None,
                "chrome.edgeless_element_toolbar.mindmap_layout",
            ),
        ] {
            session.view(|view, cx| {
                view.edgeless_set_selection([id.to_owned()], cx);
                if let Some(action) = action {
                    view.apply_edgeless_element_action(action, cx);
                }
            })?;
            save(name, &[expected])?;
        }
    }
    Ok(())
}
