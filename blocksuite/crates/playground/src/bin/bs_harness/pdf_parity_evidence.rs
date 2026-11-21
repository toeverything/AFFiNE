//! Offscreen evidence generator for portrait A4 PDF embedded preview parity,
//! `Card` / `Embed` switching, and `CenterPeek` multi-page viewer with thumbnails.

use std::path::Path;

use anyhow::{Context as _, Result};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use playground::{
    HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme,
    overlays::{OverlayEvent, PdfViewerEvent},
    room_client::DocState,
};
use ui::{audit_frame_snapshot, point, px};

use super::{HeadlessSession, element_center, start_headless_session};

/// Builds a valid 4-page portrait A4 (`595 x 842` pt) PDF 1.4 fixture with
/// title banner, section headings, multi-line body text, visual diagram box,
/// and page footer on every page.
pub(crate) fn build_portrait_a4_four_page_pdf() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets = vec![0usize];
    let mut push_obj = |body: &str| {
        offsets.push(out.len());
        let id = offsets.len() - 1;
        out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    };

    push_obj("<< /Type /Catalog /Pages 2 0 R >>");
    push_obj("<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>");
    for content_id in 9..=12 {
        push_obj(&format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
             /Resources << /Font << /F1 7 0 R /F2 8 0 R >> >> /Contents {content_id} 0 R >>"
        ));
    }
    push_obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    push_obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>");

    let pages = [
        (
            "0.12 0.42 0.88",
            "Design Specification",
            "1. Document Overview",
            "Portrait A4 layout preserves exact 595 x 842 point geometry.",
            "Every page renders at native aspect ratio without distortion.",
            "Section 1: Embedded preview and floating navigation controls.",
            "Page 1 of 4",
        ),
        (
            "0.10 0.56 0.46",
            "Typography & Spacing",
            "2. Visual Hierarchy",
            "Headings, body paragraphs, and callout boxes align cleanly.",
            "Footer displays the attachment title and compact page counter.",
            "Section 2: Card view and Embed view single-step conversion.",
            "Page 2 of 4",
        ),
        (
            "0.52 0.28 0.78",
            "Multi-Page Reading",
            "3. Virtualized Scroll",
            "CenterPeek renders only visible pages plus adjacent buffers.",
            "Memory stays bounded even for hundred-page technical manuals.",
            "Section 3: Smooth wheel scrolling and keyboard navigation.",
            "Page 3 of 4",
        ),
        (
            "0.80 0.36 0.14",
            "Thumbnail Navigation",
            "4. Quick Page Jump",
            "Collapsible bottom-right strip previews active document pages.",
            "Clicking any thumbnail jumps directly to the selected page.",
            "Section 4: Read-only viewing support with zero CRDT writes.",
            "Page 4 of 4",
        ),
    ];

    for (accent, title, heading, line1, line2, note, footer) in pages {
        let stream = format!(
            "1 1 1 rg 0 0 595 842 re f \
             {accent} rg 48 704 499 90 re f \
             1 1 1 rg BT /F2 26 Tf 72 752 Td ({title}) Tj ET \
             0.88 0.92 0.98 rg BT /F1 13 Tf 72 724 Td (AFFiNE Portable Document Reference) Tj ET \
             0.12 0.14 0.18 rg BT /F2 18 Tf 48 648 Td ({heading}) Tj ET \
             0.22 0.25 0.30 rg BT /F1 13 Tf 48 614 Td ({line1}) Tj ET \
             0.22 0.25 0.30 rg BT /F1 13 Tf 48 590 Td ({line2}) Tj ET \
             0.95 0.96 0.98 rg 48 340 499 210 re f \
             {accent} rg 48 340 8 210 re f \
             0.18 0.20 0.25 rg BT /F2 14 Tf 76 510 Td (Key Layout Invariant) Tj ET \
             0.28 0.31 0.36 rg BT /F1 12 Tf 76 480 Td ({note}) Tj ET \
             0.82 0.86 0.92 rg 76 376 440 76 re f \
             0.20 0.24 0.30 rg BT /F1 12 Tf 96 410 Td (Aspect Ratio = 595 : 842  |  ISO 216 A4 Portrait) Tj ET \
             0.22 0.25 0.30 rg BT /F1 12 Tf 48 286 Td (Additional body paragraph confirming crisp vertical proportion.) Tj ET \
             0.22 0.25 0.30 rg BT /F1 12 Tf 48 264 Td (Headers, margins, and diagrams stay centered and legible.) Tj ET \
             0.85 0.87 0.90 rg 48 84 499 1 re f \
             0.45 0.48 0.54 rg BT /F1 11 Tf 48 60 Td (Quarterly Architecture Notes) Tj ET \
             0.45 0.48 0.54 rg BT /F1 11 Tf 486 60 Td ({footer}) Tj ET"
        );
        push_obj(&format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }

    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    out
}

fn save_png(session: &HeadlessSession, path: &Path, label: &str) -> Result<()> {
    let snapshot = session.frame()?;
    let violations = audit_frame_snapshot(&snapshot);
    anyhow::ensure!(
        violations.is_empty(),
        "audit violations in {label}: {violations:#?}"
    );
    let image = session.app.update(|cx| {
        session
            .window_handle
            .update(cx, |_, window, _| window.render_to_image())
    })??;
    image
        .save(path)
        .with_context(|| format!("saving {}", path.display()))?;
    println!(
        "saved {} ({}x{})",
        path.display(),
        image.width(),
        image.height()
    );
    Ok(())
}

fn build_pdf_doc(embed: bool) -> Result<DocState> {
    let mut state = DocState::new("pdf-parity", 91)?;
    state
        .workspace
        .create_page(HOME_PAGE_ID, "PDF Viewer Parity", 1)?;
    state.blobs.insert(
        "blob-a4-spec".into(),
        build_portrait_a4_four_page_pdf().into(),
    );
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID)?;
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "PDF Viewer Parity".into(),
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
        page.add_block(
            "p-intro",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Embedded portrait A4 PDF attachment preview:".into(),
            },
            Some("p-note"),
            None,
            3,
        )?;
        page.add_block(
            "b-pdf",
            BlockSpec::Attachment {
                name: "Design-Specification-A4.pdf".into(),
                size: 245_760,
                mime_type: "application/pdf".into(),
                source_id: "blob-a4-spec".into(),
                caption: String::new(),
                embed,
            },
            Some("p-note"),
            None,
            4,
        )?;
    }
    Ok(state)
}

pub(crate) fn render_pdf_parity_evidence(out_dir: &Path, mode: &str) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;

    // 1. Embedded portrait A4 PDF (`embed: true`)
    let session = start_headless_session(
        1280,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
    )?;
    let doc_embed = build_pdf_doc(true)?;
    session.view(|v, cx| v.set_document(doc_embed, cx))?;
    session.settle(200);

    if mode == "before" {
        save_png(
            &session,
            &out_dir.join("before-embedded-portrait.png"),
            "before-embedded-portrait",
        )?;
        return Ok(());
    }

    save_png(
        &session,
        &out_dir.join("after-embedded-portrait.png"),
        "after-embedded-portrait",
    )?;

    // 2. Selected Embed view showing floating `overlay.attachment_toolbar`
    session.app.update(|cx| {
        let _ = session.window_handle.update(cx, |v, w, cx| {
            v.dispatch_overlay(OverlayEvent::SelectAttachmentBlock("b-pdf".into()), w, cx);
        });
    });
    session.settle(200);
    save_png(
        &session,
        &out_dir.join("after-embed-view-selected.png"),
        "after-embed-view-selected",
    )?;

    // 3. Click `CenterPeek` button to open independent multi-page `PDFViewer` + open thumbnail strip
    let snap_embed = session.frame()?;
    let (px_x, px_y) = element_center(&snap_embed, "page.block.b-pdf.pdf_peek")
        .context("expected page.block.b-pdf.pdf_peek button")?;
    session
        .headless_win
        .simulate_click(point(px(px_x), px(px_y)));
    session.settle(150);
    session.app.update(|cx| {
        let _ = session.window_handle.update(cx, |v, w, cx| {
            v.dispatch_overlay(
                OverlayEvent::PdfViewer(PdfViewerEvent::ToggleThumbnails),
                w,
                cx,
            );
            v.dispatch_overlay(
                OverlayEvent::PdfViewer(PdfViewerEvent::JumpToPage(1)),
                w,
                cx,
            );
        });
    });
    session.settle(200);
    let desk_snap = session.frame()?;
    let desk_name = desk_snap
        .elements
        .get("overlay.pdf_viewer.filename")
        .and_then(|e| e.text.as_deref())
        .unwrap_or("");
    anyhow::ensure!(
        desk_name == "Design-Specification-A4.pdf",
        "desktop PDF viewer filename should not truncate on 1280px, got {desk_name:?}"
    );
    save_png(
        &session,
        &out_dir.join("after-center-peek.png"),
        "after-center-peek",
    )?;

    // 4. `embed: false` Card view (selected with toolbar)
    let session_card = start_headless_session(
        1280,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
    )?;
    let doc_card = build_pdf_doc(false)?;
    session_card.view(|v, cx| v.set_document(doc_card, cx))?;
    session_card.settle(150);
    session_card.app.update(|cx| {
        let _ = session_card.window_handle.update(cx, |v, w, cx| {
            v.dispatch_overlay(OverlayEvent::SelectAttachmentBlock("b-pdf".into()), w, cx);
        });
    });
    session_card.settle(200);
    save_png(
        &session_card,
        &out_dir.join("after-card-view.png"),
        "after-card-view",
    )?;

    // 5. 360x800 Phone viewport: compact toolbar + iOS 27 bottom-sheet PDFViewer
    let session_phone = start_headless_session(
        360,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            form_factor: playground::FormFactor::Phone,
            ..Default::default()
        },
    )?;
    let doc_phone = build_pdf_doc(false)?;
    session_phone.view(|v, cx| v.set_document(doc_phone, cx))?;
    session_phone.settle(150);
    session_phone.app.update(|cx| {
        let _ = session_phone.window_handle.update(cx, |v, w, cx| {
            v.dispatch_overlay(OverlayEvent::SelectAttachmentBlock("b-pdf".into()), w, cx);
        });
    });
    session_phone.settle(150);
    save_png(
        &session_phone,
        &out_dir.join("after-phone-toolbar.png"),
        "after-phone-toolbar",
    )?;
    session_phone.app.update(|cx| {
        let _ = session_phone.window_handle.update(cx, |v, w, cx| {
            v.dispatch_overlay(
                OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                    block_id: "b-pdf".into(),
                }),
                w,
                cx,
            );
        });
    });
    session_phone.settle(150);
    let phone_snap = session_phone.frame()?;
    let phone_name = phone_snap
        .elements
        .get("overlay.pdf_viewer.filename")
        .and_then(|e| e.text.as_deref())
        .unwrap_or("");
    anyhow::ensure!(
        phone_name.starts_with("Design"),
        "phone PDF viewer filename truncated too aggressively on 360px, got {phone_name:?}"
    );
    save_png(
        &session_phone,
        &out_dir.join("after-phone-center-peek.png"),
        "after-phone-center-peek",
    )?;

    Ok(())
}
