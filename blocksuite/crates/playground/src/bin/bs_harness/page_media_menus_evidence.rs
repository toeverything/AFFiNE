//! Offscreen PNG evidence for the Page-mode `Turn into` selection, the link card dialog, the
//! attachment toolbar and menus, the table axis menu, and the image Lightbox action bar.

use std::{path::Path, rc::Rc, sync::Arc};

use anyhow::{Result, ensure};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use playground::{
    HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme,
    overlays::{AttachmentToolbarAction, OverlayEvent},
    room_client::DocState,
};

use super::{
    HeadlessSession, element_center,
    s3_evidence_fixtures::{build_two_page_pdf_fixture, save_session_png},
    start_headless_session,
};

fn png(w: u32, h: u32, tint: [u8; 3]) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        let t = ((x + y) % 64) as u8;
        image::Rgba([
            tint[0].saturating_add(t),
            tint[1],
            tint[2].saturating_add(t / 2),
            255,
        ])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .ok();
    out.into_inner()
}

fn build_doc() -> Result<DocState> {
    let mut state = DocState::new("page-media-menus", 93)?;
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Media and menus", 1)?;
    for (id, tint) in [
        ("img-a", [40, 90, 200]),
        ("img-b", [200, 90, 40]),
        ("img-c", [40, 160, 90]),
    ] {
        state.blobs.insert(id.into(), Arc::new(png(480, 300, tint)));
    }
    let pdf = build_two_page_pdf_fixture();
    let pdf_size = pdf.len() as i64;
    state.blobs.insert("att-pdf".into(), Arc::new(pdf));
    let page = state.workspace.ensure_page(HOME_PAGE_ID)?;
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "Media and menus".into(),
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
    let mut blocks = vec![
        (
            "p-h2",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H2,
                text: "Quarterly media review".into(),
            },
        ),
        (
            "p-text",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Attach the files below and keep the table up to date.".into(),
            },
        ),
        (
            "att",
            BlockSpec::Attachment {
                name: "review-assets.pdf".into(),
                size: pdf_size,
                mime_type: "application/pdf".into(),
                source_id: "att-pdf".into(),
                caption: String::new(),
                embed: false,
            },
        ),
        (
            "tbl",
            BlockSpec::Table {
                rows: vec![
                    vec!["Asset".into(), "Owner".into(), "Status".into()],
                    vec!["Cover".into(), "Lin".into(), "Done".into()],
                    vec!["Banner".into(), "Sam".into(), "Review".into()],
                ],
            },
        ),
    ];
    for id in ["img-a", "img-b", "img-c"] {
        blocks.push((
            id,
            BlockSpec::Image {
                source_id: id.into(),
                caption: String::new(),
                width: 480.0,
                height: 300.0,
                xywh: None,
            },
        ));
    }
    for (t, (id, spec)) in blocks.into_iter().enumerate() {
        page.add_block(id, spec, Some("p-note"), None, 3 + t as u64)?;
    }
    Ok(state)
}

fn session(theme: PlaygroundTheme) -> Result<HeadlessSession> {
    let session = start_headless_session(
        1280,
        800,
        PlaygroundOptions {
            theme,
            ..Default::default()
        },
    )?;
    let state = build_doc()?;
    session.view(|v, cx| {
        v.set_attachment_picker(Some(Rc::new(|| {})));
        v.set_on_blob_download(Some(Box::new(|_, _, _| ui::Task::ready(false))));
        v.set_document(state, cx);
    })?;
    session.frame()?;
    session.settle(100);
    Ok(session)
}

fn click(session: &HeadlessSession, id: &str) -> Result<()> {
    let (x, y) = element_center(&session.frame()?, id)?;
    session.pointer_move(x, y, false);
    session.pointer_down(x, y);
    session.pointer_up(x, y);
    session.settle(200);
    Ok(())
}

pub(super) fn render_page_media_menus_evidence(out_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    for (theme, tag) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let save = |session: &HeadlessSession, name: &str| {
            let label = format!("{name}-{tag}");
            save_session_png(session, &out_dir.join(format!("{label}.png")), &label)
        };

        let s = session(theme)?;
        s.select_text("p-h2", "Quarterly media")?;
        s.frame()?;
        s.settle(200);
        click(&s, "overlay.format_toolbar.turn_into")?;
        let menu = s.frame()?;
        ensure!(
            menu.elements
                .get("overlay.format_toolbar.turn_into.h2")
                .is_some_and(|row| row.focused),
            "Turn into must show Heading 2 as the current type"
        );
        save(&s, "turn-into-selected")?;

        let s = session(theme)?;
        s.select("p-text", 0)?;
        s.type_text("/bookmark")?;
        s.settle(200);
        s.key("enter", false, false);
        s.settle(200);
        ensure!(
            s.frame()?
                .elements
                .contains_key("overlay.bookmark_prompt.input"),
            "the Bookmark slash command must open the input"
        );
        save(&s, "link-card-dialog-empty")?;
        s.type_text("https://affine.pro")?;
        s.settle(200);
        save(&s, "link-card-dialog-filled")?;

        let s = session(theme)?;
        s.overlay(OverlayEvent::SelectAttachmentBlock("att".into()))?;
        s.settle(200);
        save(&s, "attachment-toolbar")?;
        if s.frame()?
            .elements
            .contains_key("overlay.attachment_toolbar.view")
        {
            click(&s, "overlay.attachment_toolbar.view")?;
        }
        save(&s, "attachment-view-menu")?;
        s.overlay(OverlayEvent::AttachmentToolbarAction {
            block_id: "att".into(),
            action: AttachmentToolbarAction::EmbedView,
        })?;
        s.settle(200);
        click(&s, "overlay.attachment_toolbar.more")?;
        save(&s, "attachment-more-menu")?;

        for (pill, name) in [
            ("row_pill", "table-row-menu"),
            ("col_pill", "table-column-menu"),
        ] {
            let s = session(theme)?;
            s.scroll_block_to("tbl", 160.0)?;
            let frame = s.frame()?;
            let block = frame.elements["page.block.tbl"].bounds;
            s.pointer_move(block.x + 60.0, block.y + 50.0, false);
            s.settle(200);
            click(&s, &format!("overlay.table_hover.{pill}"))?;
            if pill == "row_pill" {
                let (dx, dy) =
                    element_center(&s.frame()?, "overlay.table_toolbar.axis_menu.delete")?;
                s.pointer_move(dx, dy, false);
                s.settle(200);
            }
            save(&s, name)?;
        }

        let s = session(theme)?;
        s.overlay(OverlayEvent::OpenImageLightbox("img-b".into()))?;
        s.settle(400);
        save(&s, "image-lightbox")?;
    }
    Ok(())
}
