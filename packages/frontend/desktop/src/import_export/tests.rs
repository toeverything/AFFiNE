use std::sync::{Arc, Mutex};

use blocksuite_playground_doc::{
    read::{BlockContent, SurfaceElementKind},
    schema::SurfaceElementSpec,
};
use ui_tokens::ThemeMode;

use super::{zip_install::MediaTarget, *};
use crate::{DesktopAppState, StoredWorkspaces, doc_store::SessionWriter};

pub(super) const TIME: i64 = 1_764_500_000_000;
pub(super) const TODAY: &str = "2026-12-02";

pub(super) fn file(name: &str, text: &str) -> SourceFile {
    SourceFile {
        name: name.into(),
        bytes: text.as_bytes().to_vec(),
    }
}

#[test]
fn imported_markdown_html_and_snapshot_survive_a_cold_reopen() -> Result<()> {
    let (mut state, mut sessions) =
        DesktopAppState::open_local(&StoredWorkspaces::new(), ThemeMode::Light, TODAY, TIME)?;
    let space = state.store.active_workspace().id.clone();
    let index = sessions
        .iter()
        .position(|(id, _)| id == &space)
        .context("Open workspace")?;
    let (_, session) = sessions.swap_remove(index);
    let session = Arc::new(Mutex::new(session));
    state.store.bind_writer(SessionWriter::new(
        &space,
        session.clone(),
        Arc::default(),
        TIME,
    ));
    let md_id = ImportedDoc::read(
        ImportFormat::Markdown,
        file("source.md", "# Imported Markdown\n\n**Important** notes\n\n- [x] Done\n\n| Name | Value |\n| --- | --- |\n| One | Two |\n"),
        TIME,
    )?.install(&mut state.store, TIME)?;
    let html_id = ImportedDoc::read(
        ImportFormat::Html,
        file("source.html", "<!doctype html><html><head><title>Ignored title</title></head><body><h1>Imported HTML</h1><p><strong>Details</strong> &amp; more.</p><ul><li>Parent<ul><li>Child</li></ul></li></ul></body></html>"),
        TIME,
    )?.install(&mut state.store, TIME)?;

    let mut page = PageDocSession::new("board-source", 12345)?;
    page.add_block(
        "title",
        BlockSpec::Page {
            title: "Board".into(),
        },
        None,
        None,
        1,
    )?;
    page.add_block("canvas", BlockSpec::Surface, Some("title"), None, 2)?;
    page.add_surface_element(
        "canvas",
        "shape",
        "a0",
        SurfaceElementSpec::Shape {
            shape_type: "ellipse".into(),
            xywh: "[30,40,120,120]".into(),
            seed: 1,
            filled: true,
            text: Some("Sketch".into()),
        },
        3,
    )?;
    let snapshot = page.read_page_snapshot()?;
    let root = snapshot.root.as_ref().context("Board root")?;
    let bytes = compat_bs_zip_v1::encode(&page, root, "Board", 1, &[], |_| None)?;
    let bundle = compat_bs_zip_v1::decode(&bytes, TIME)?;
    let (board_id, _) = super::zip_install::commit_validated_zip_import(
        &mut state.store,
        bundle,
        MediaTarget::Local,
        TIME,
    )?;

    let mut stored = StoredWorkspaces::new();
    let docs = stored.entry(space.clone()).or_default();
    let mut session = session.lock().unwrap();
    for write in session.drain_persist_updates() {
        docs.entry(write.doc_id).or_default().push(write.update);
    }
    drop(session);
    drop(state);
    let (mut cold, _) = DesktopAppState::open_local(&stored, ThemeMode::Light, TODAY, TIME)?;
    for (id, title) in [
        (&md_id, "Imported Markdown"),
        (&html_id, "Imported HTML"),
        (&board_id, "Board"),
    ] {
        assert!(
            cold.store
                .ensure_doc_hydrated(id)
                .map_err(anyhow::Error::msg)?
        );
        assert!(
            cold.store
                .visible_docs()
                .iter()
                .any(|meta| meta.id == *id && meta.title == title)
        );
    }
    let md = cold.store.get_doc(&md_id).context("Imported Markdown")?;
    let html = cold.store.get_doc(&html_id).context("Imported HTML")?;
    let board = cold.store.get_doc(&board_id).context("Imported snapshot")?;
    let md_body = md.snapshot.root.as_ref().context("Markdown root")?;
    let html_body = html.snapshot.root.as_ref().context("HTML root")?;
    assert!(md_body.walk().any(|b| matches!(&b.content, BlockContent::Paragraph { text, .. } if text.plain == "Important notes")));
    assert!(
        md_body
            .walk()
            .any(|b| matches!(&b.content, BlockContent::Table(table) if table.rows.len() == 2))
    );
    assert!(html_body.walk().any(|b| matches!(&b.content, BlockContent::Paragraph { text, .. } if text.plain == "Details & more.")));
    assert!(html_body.walk().any(|b| matches!(&b.content, BlockContent::List { text, .. } if text.plain == "Parent")
        && b.children.iter().any(|child| matches!(&child.content, BlockContent::List { text, .. } if text.plain == "Child"))));
    assert_eq!(board.meta.default_mode, DocMode::Edgeless);
    let root = board
        .snapshot
        .root
        .as_ref()
        .context("Imported board root")?;
    assert!(root.walk().any(|block| match &block.content {
        BlockContent::Surface { elements, .. } => elements.iter().any(|element| {
            matches!(&element.kind, SurfaceElementKind::Shape(shape) if shape.text.plain == "Sketch")
        }),
        _ => false,
    }));
    Ok(())
}

#[test]
fn exported_files_keep_document_content_and_escape_html() -> Result<()> {
    let mut store = DesktopDocStore::seed_showcase(TODAY);
    let id = ImportedDoc::read(
        ImportFormat::Markdown,
        file("test.md", "# Invoice\n\n**Total**\n\n<img src=x onerror=alert(1)>\n\n| Plan | Price |\n| --- | --- |\n| Basic | 10 |"),
        TIME,
    )?.install(&mut store, TIME)?;
    let entry = store.get_doc(&id).context("Imported document")?;
    let origin = "https://app.affine.pro";
    let workspace = &store.active_workspace().id;
    let html = export(entry, ExportFormat::Html, &store, origin, workspace, None)?;
    let md = export(
        entry,
        ExportFormat::Markdown,
        &store,
        origin,
        workspace,
        None,
    )?;
    assert_eq!(html.name, "Invoice.html");
    assert_eq!(md.name, "Invoice.md");
    let html = String::from_utf8(html.bytes)?;
    let md = String::from_utf8(md.bytes)?;
    assert!(html.contains("<strong>Total</strong>"));
    assert!(html.contains("<th>Plan</th><th>Price</th>"));
    assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;"));
    assert!(!html.contains("<img src=x"));
    assert!(md.contains("**Total**"));
    assert!(md.contains("| Basic | 10 |"));
    Ok(())
}

#[test]
fn visual_exports_embed_uncaptioned_images_with_the_original_pixels() -> Result<()> {
    use image::ImageEncoder as _;

    let mut store = DesktopDocStore::seed_showcase(TODAY);
    let id = ImportedDoc::read(
        ImportFormat::Markdown,
        file("Palette.md", "# Palette"),
        TIME,
    )?
    .install(&mut store, TIME)?;
    let entry = store.get_doc(&id).context("Imported document")?;
    let mut edit = PageDocSession::new(&id, 285)?;
    edit.apply_remote_update_v1(&entry.session.encode_update_v1()?)?;
    edit.add_block(
        "swatch",
        BlockSpec::Image {
            source_id: "swatch-png".into(),
            caption: String::new(),
            width: 48.0,
            height: 32.0,
            xywh: None,
        },
        Some(&entry.note_id),
        None,
        TIME as u64,
    )?;
    assert!(store.apply_remote_doc_update(&id, &edit.encode_update_v1()?));
    let entry = store.get_doc(&id).context("Document with a swatch")?;
    let color = [220, 24, 42];
    let pixels = color.repeat(48 * 32);
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png).write_image(
        &pixels,
        48,
        32,
        image::ExtendedColorType::Rgb8,
    )?;
    let mut images = playground::room_client::BlobMap::default();
    images.insert("swatch-png".into(), Arc::new(png));
    let space = &store.active_workspace().id;
    // Native PNG and PDF render the editor; the HTML formats carry the image bytes.
    for format in [ExportFormat::Html, ExportFormat::Print] {
        let output = export(
            entry,
            format,
            &store,
            "https://app.affine.pro",
            space,
            Some(&images),
        )?;
        let html = std::str::from_utf8(&output.bytes)?;
        let marker = r#"<img alt="" width="48" height="32" src="data:image/png;base64,"#;
        let (_, tail) = html
            .split_once(marker)
            .context("Uncaptioned inline image")?;
        let (data, _) = tail.split_once('"').context("End of image source")?;
        let decoded = base64::decode(data)?;
        let rgb = image::load_from_memory(&decoded)?.to_rgb8();
        assert_eq!(rgb.dimensions(), (48, 32));
        assert_eq!(rgb.as_raw(), &pixels);
        assert!(!html.contains("<figcaption>"));
    }
    Ok(())
}

#[test]
fn visual_exports_embed_avif_and_report_unsupported_images() -> Result<()> {
    let mut store = DesktopDocStore::seed_showcase(TODAY);
    let id = ImportedDoc::read(
        ImportFormat::Markdown,
        file("Palette.md", "# Palette"),
        TIME,
    )?
    .install(&mut store, TIME)?;
    let entry = store.get_doc(&id).context("Document")?;
    let mut edit = PageDocSession::new(&id, 285)?;
    edit.apply_remote_update_v1(&entry.session.encode_update_v1()?)?;
    edit.add_block(
        "swatch",
        BlockSpec::Image {
            source_id: "swatch".into(),
            caption: String::new(),
            width: 16.0,
            height: 16.0,
            xywh: None,
        },
        Some(&entry.note_id),
        None,
        TIME as u64,
    )?;
    assert!(store.apply_remote_doc_update(&id, &edit.encode_update_v1()?));
    let entry = store.get_doc(&id).context("Document with a swatch")?;
    let space = &store.active_workspace().id;

    // The same 100 by 100 red image with an mdat or a meta/idat payload.
    let mdat = base64::decode(concat!(
        "AAAAHGZ0eXBhdmlmAAAAAG1pZjFhdmlmbWlhZgAAANZtZXRhAAAAAAAAACFoZGxyAAAAAAAAAABw",
        "aWN0AAAAAAAAAAAAAAAAAAAAACJpbG9jAAAAAERAAAEAAQAAAAAA+gABAAAAAAAAADkAAAAjaWlu",
        "ZgAAAAAAAQAAABVpbmZlAgAAAAABAABhdjAxAAAAAA5waXRtAAAAAAABAAAAVmlwcnAAAAA4aXBj",
        "bwAAAAxhdjFDgUBsAAAAABRpc3BlAAAAAAAAAGQAAABkAAAAEHBpeGkAAAAAAwwMDAAAABZpcG1h",
        "AAAAAAAAAAEAAQOBAgMAAABBbWRhdBIACgpYGbHja0BDQbhAMikSUeHhiGJpppmgBUDPzAxgvgqC",
        "6HbhczE4Sq54fOFcbaMRog1YRW9b9Q==",
    ))?;
    let idat = base64::decode(concat!(
        "AAAAHGZ0eXBhdmlmAAAAAG1pZjFhdmlmbWlhZgAAARVtZXRhAAAAAAAAACFoZGxyAAAAAAAAAABw",
        "aWN0AAAAAAAAAAAAAAAAAAAAACBpbG9jAQAAAEQAAAEAAQABAAAAAQAAAAAAAAA5AAAAI2lpbmYA",
        "AAAAAAEAAAAVaW5mZQIAAAAAAQAAYXYwMQAAAAAOcGl0bQAAAAAAAQAAAFZpcHJwAAAAOGlwY28A",
        "AAAMYXYxQ4FAbAAAAAAUaXNwZQAAAAAAAABkAAAAZAAAABBwaXhpAAAAAAMMDAwAAAAWaXBtYQAA",
        "AAAAAAABAAEDgQIDAAAAQWlkYXQSAAoKWBmx42tAQ0G4QDIpElHh4YhiaaaZoAVAz8wMYL4Kguh2",
        "4XMxOEqueHzhXG2jEaINWEVvW/U=",
    ))?;
    // A 16 by 16 AVIF sequence with two frames.
    let avis = base64::decode(concat!(
        "AAAALGZ0eXBhdmlzAAAAAGF2aXNhdmlmbXNmMWlzbzhtaWYxbWlhZk1BMUIAAAD5bWV0YQAAAAAA",
        "AAAvaGRscgAAAAAAAAAAcGljdAAAAAAAAAAAAAAAAFBpY3R1cmVIYW5kbGVyAAAAAA5waXRtAAAA",
        "AAABAAAAHmlsb2MAAAAARAAAAQABAAAAAQAAA+gAAAAiAAAAKGlpbmYAAAAAAAEAAAAaaW5mZQIA",
        "AAAAAQAAYXYwMUNvbG9yAAAAAGppcHJwAAAAS2lwY28AAAAUaXNwZQAAAAAAAAAQAAAAEAAAABBw",
        "aXhpAAAAAAMICAgAAAAMYXYxQ4EADAAAAAATY29scm5jbHgAAgACAAIAAAAAF2lwbWEAAAAAAAAA",
        "AQABBAECgwQAAAK7bW9vdgAAAGxtdmhkAAAAAAAAAAAAAAAAAAAD6AAAA+gAAQAAAQAAAAAAAAAA",
        "AAAAAAEAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "AAAAAAAAAAAAAgAAAkd0cmFrAAAAaHRraGQBAAADAAAAAAAAAAAAAAAAAAAAAAAAAAEAAAAAf///",
        "//////8AAAAAAAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAABAAAAA",
        "ABAAAAAQAAAAAAAkZWR0cwAAABxlbHN0AAAAAQAAAAEAAAPoAAAAAAABAAAAAAGzbWRpYQAAACBt",
        "ZGhkAAAAAAAAAAAAAAAAAABAAAAAQABVxAAAAAAAL2hkbHIAAAAAAAAAAHBpY3QAAAAAAAAAAAAA",
        "AABQaWN0dXJlSGFuZGxlcgAAAAFcbWluZgAAABR2bWhkAAAAAQAAAAAAAAAAAAAAJGRpbmYAAAAc",
        "ZHJlZgAAAAAAAAABAAAADHVybCAAAAABAAABHHN0YmwAAACcc3RzZAAAAAAAAAABAAAAjGF2MDEA",
        "AAAAAAAAAQAAAAAAAAAAAAAAAAAAAAAAEAAQAEgAAABIAAAAAAAAAAEYTGF2YzYxLjE5LjEwMSBs",
        "aWJhb20tYXYxAAAAAAAAAAAY//8AAAAMYXYxQ4EADAAAAAAKZmllbAEAAAAAEHBhc3AAAAABAAAA",
        "AQAAABBjY3N0AAAAAHwAAAAAAAAYc3R0cwAAAAAAAAABAAAAAgAAIAAAAAAUc3RzcwAAAAAAAAAB",
        "AAAAAQAAABxzdHNjAAAAAAAAAAEAAAABAAAAAgAAAAEAAAAcc3RzegAAAAAAAAAAAAAAAgAAACIA",
        "AAAUAAAAFHN0Y28AAAAAAAAAAQAAA+gAAAA+bWRhdAoKAAAAAZ/5tfMAgDIUEADAAAACgAAAAKmO",
        "bLaqsca2hUAyEjADwIAAAAbAAAACgAAAgAB2kA==",
    ))?;
    let samples = [("mdat", &mdat), ("meta/idat", &idat), ("avis", &avis)];
    for (storage, sample) in samples {
        assert_eq!(image_mime::sniff(sample), Some("image/avif"), "{storage}");
    }
    let mut images = playground::room_client::BlobMap::default();
    let vector_image = concat!("<", "svg xmlns='http://www.w3.org/2000/svg'/>");
    for (name, format) in [("HTML", ExportFormat::Html), ("Print", ExportFormat::Print)] {
        let render = |images: &playground::room_client::BlobMap| {
            export(
                entry,
                format,
                &store,
                "https://app.affine.pro",
                space,
                Some(images),
            )
        };
        images.remove("swatch");
        let missing = String::from_utf8(render(&images)?.bytes)?;
        assert!(!missing.contains("<img"));
        for (storage, sample) in samples {
            images.insert("swatch".into(), Arc::new(sample.clone()));
            let output =
                render(&images).with_context(|| format!("{name} export with {storage}"))?;
            let html = String::from_utf8(output.bytes)?;
            let (_, tail) = html
                .split_once(r#"<img alt="" width="16" height="16" src="data:image/avif;base64,"#)
                .context("Uncaptioned AVIF image")?;
            let (data, _) = tail.split_once('"').context("End of image source")?;
            assert_eq!(base64::decode(data)?, *sample);
            assert!(!html.contains("<figcaption>"));
        }

        for unsupported in [
            b"unknown format".as_slice(),
            vector_image.as_bytes(),
            b"\0\0\0\x0cftypavis",
            b"\0\0\0\x0dftypavif\0",
            &mdat[..27],
            &mdat[..28],
        ] {
            images.insert("swatch".into(), Arc::new(unsupported.to_vec()));
            let Err(error) = render(&images) else {
                bail!("Visual export accepted an unsupported image format.");
            };
            assert!(error.to_string().contains("unsupported image format"));
        }
    }
    Ok(())
}

#[test]
fn markdown_roundtrip_keeps_punctuation_emphasis_and_link_targets() -> Result<()> {
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    let mut store = DesktopDocStore::seed_showcase(TODAY);
    let id = ImportedDoc::read(ImportFormat::Markdown, file("Review.md", "# Review"), TIME)?
        .install(&mut store, TIME)?;
    let entry = store.get_doc(&id).context("Document")?;
    let mut edit = PageDocSession::new(&id, 285)?;
    edit.apply_remote_update_v1(&entry.session.encode_update_v1()?)?;
    edit.add_block(
        "body",
        BlockSpec::Paragraph {
            paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
            text: String::new(),
        },
        Some(&entry.note_id),
        None,
        TIME as u64,
    )?;
    let insert = |text: &str, format| TextDeltaOp::Insert {
        insert: TextInsert::Text(text.into()),
        format,
    };
    let reference = Any::Object(Box::new(
        [
            ("type".into(), Any::String("LinkedPage".into())),
            ("pageId".into(), Any::String("doc-board".into())),
            ("title".into(), Any::String("Board".into())),
        ]
        .into_iter()
        .collect(),
    ));
    edit.apply_text_delta(
        "body",
        "prop:text",
        &[
            insert("Side-by-side v1.0 & SHA-256! A < B > C + D.", None),
            insert(
                " Important ",
                Some(TextAttributes::from([("bold".into(), Any::True)])),
            ),
            insert(
                "Details",
                Some(TextAttributes::from([(
                    "link".into(),
                    Any::String("https://example.com/some path(a)<b>".into()),
                )])),
            ),
            insert(" and ", None),
            insert(
                " ",
                Some(TextAttributes::from([("reference".into(), reference)])),
            ),
        ],
        TIME as u64,
    )?;
    assert!(store.apply_remote_doc_update(&id, &edit.encode_update_v1()?));
    let origin = "https://app.affine.pro";
    let space = store.active_workspace().id.clone();
    let entry = store.get_doc(&id).context("Edited document")?;
    let details = "https://example.com/some%20path%28a%29%3Cb%3E";
    let board = format!("{origin}/workspace/{space}/doc-board");
    let md = export(entry, ExportFormat::Markdown, &store, origin, &space, None)?;
    assert_eq!(
        std::str::from_utf8(&md.bytes)?
            .lines()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>(),
        [
            "# Review".to_owned(),
            format!(
                "Side-by-side v1.0 & SHA-256! A < B > C + D. **Important** [Details]({details}) and [Board]({board})"
            )
        ]
    );

    let imported = ImportedDoc::read(
        ImportFormat::Markdown,
        SourceFile {
            name: md.name,
            bytes: md.bytes,
        },
        TIME,
    )?
    .install(&mut store, TIME)?;
    let entry = store.get_doc(&imported).context("Reimported document")?;
    let root = entry.snapshot.root.as_ref().context("Root")?;
    let text = root
        .walk()
        .find_map(|block| match &block.content {
            BlockContent::Paragraph { text, .. } if !text.plain.is_empty() => Some(text),
            _ => None,
        })
        .context("Reimported body")?;
    assert_eq!(
        text.plain,
        "Side-by-side v1.0 & SHA-256! A < B > C + D. Important Details and Board"
    );
    let marks: Vec<_> = text
        .delta
        .iter()
        .filter_map(|it| match it {
            TextDeltaOp::Insert {
                insert: TextInsert::Text(text),
                format: Some(attrs),
            } => Some((text.as_str(), attrs)),
            _ => None,
        })
        .collect();
    assert!(
        marks
            .iter()
            .any(|(label, attrs)| *label == "Important" && attrs.get("bold") == Some(&Any::True))
    );
    for (expected_label, expected_url) in [("Details", details), ("Board", &board)] {
        assert!(marks.iter().any(|(label, attrs)| {
            *label == expected_label && attrs.get("link") == Some(&Any::String(expected_url.into()))
        }));
    }
    Ok(())
}

#[test]
fn markdown_roundtrip_keeps_list_continuations_children_and_long_code_fences() -> Result<()> {
    let mut store = DesktopDocStore::seed_showcase(TODAY);
    let original = "# Notes\n\n- Parent  \n  \\# continuation\n    1. Child\n        - [x] Grandchild\n- Sibling\n\n````markdown\nExample:\n```rust\nfn main() {}\n```\n````\n\n~~~text\nTilde fence\n~~~\n";
    let first = ImportedDoc::read(ImportFormat::Markdown, file("Notes.md", original), TIME)?
        .install(&mut store, TIME)?;
    let entry = store.get_doc(&first).context("First import")?;
    let md = export(
        entry,
        ExportFormat::Markdown,
        &store,
        "https://app.affine.pro",
        &store.active_workspace().id,
        None,
    )?;
    let text = std::str::from_utf8(&md.bytes)?;
    assert!(text.contains("- Parent  \n  \\# continuation\n  1. Child\n     - [x] Grandchild"));
    assert!(text.contains("````markdown\nExample:\n```rust\nfn main() {}\n```\n````"));
    let second = ImportedDoc::read(
        ImportFormat::Markdown,
        SourceFile {
            name: md.name,
            bytes: md.bytes,
        },
        TIME,
    )?
    .install(&mut store, TIME)?;
    for id in [first, second] {
        let entry = store.get_doc(&id).context("Imported entry")?;
        let root = entry.snapshot.root.as_ref().context("Root")?;
        let parent = root.walk().find(|block| matches!(&block.content, BlockContent::List { text, .. } if text.plain == "Parent\n# continuation")).context("Parent")?;
        let child = parent.children.first().context("Child")?;
        let grandchild = child.children.first().context("Grandchild")?;
        assert_eq!(parent.children.len(), 1);
        assert_eq!(child.children.len(), 1);
        use blocksuite_playground_doc::schema::ListType;
        assert!(
            matches!(&child.content, BlockContent::List { kind: ListType::Numbered, text, .. } if text.plain == "Child")
        );
        assert!(
            matches!(&grandchild.content, BlockContent::List { kind: ListType::Todo, checked: true, text, .. } if text.plain == "Grandchild")
        );
        let codes: Vec<_> = root
            .walk()
            .filter_map(|node| match &node.content {
                BlockContent::Code { language, text, .. } => {
                    Some((language.as_str(), text.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            codes,
            [
                ("markdown", "Example:\n```rust\nfn main() {}\n```"),
                ("text", "Tilde fence")
            ]
        );
    }
    Ok(())
}

#[test]
fn document_exports_link_cards_and_expand_synced_content_one_level() -> Result<()> {
    let mut store = DesktopDocStore::seed_showcase(TODAY);
    let parent = ImportedDoc::read(ImportFormat::Markdown, file("Parent.md", "# Parent"), TIME)?
        .install(&mut store, TIME)?;
    let child = ImportedDoc::read(
        ImportFormat::Markdown,
        file("Shared.md", "# Shared & Notes\n\nShared body"),
        TIME,
    )?
    .install(&mut store, TIME)?;
    let synced = |id: &str| BlockSpec::EmbedSyncedDoc {
        page_id: id.into(),
        caption: String::new(),
    };
    for (id, specs) in [
        (
            &parent,
            vec![
                BlockSpec::EmbedLinkedDoc {
                    page_id: child.clone(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
                synced(&child),
                synced(&parent),
                synced("missing"),
            ],
        ),
        (&child, vec![synced(&parent)]),
    ] {
        let entry = store.get_doc(id).context("Document")?;
        let mut edit = PageDocSession::new(id, 285)?;
        edit.apply_remote_update_v1(&entry.session.encode_update_v1()?)?;
        for (index, spec) in specs.into_iter().enumerate() {
            edit.add_block(
                &format!("card-{index}"),
                spec,
                Some(&entry.note_id),
                None,
                TIME as u64,
            )?;
        }
        assert!(store.apply_remote_doc_update(id, &edit.encode_update_v1()?));
    }

    let entry = store.get_doc(&parent).context("Parent")?;
    let origin = "https://app.affine.pro";
    let space = &store.active_workspace().id;
    for format in [ExportFormat::Markdown, ExportFormat::Html] {
        let file = export(entry, format, &store, origin, space, None)?;
        let content = std::str::from_utf8(&file.bytes)?;
        let link = |id: &str, title: &str| {
            let url = format!("{origin}/workspace/{space}/{id}");
            if format == ExportFormat::Html {
                format!("<p><a href=\"{url}\">{title}</a></p>")
            } else {
                format!("[{title}]({url})")
            }
        };
        let child_title = if format == ExportFormat::Html {
            "Shared &amp; Notes"
        } else {
            "Shared & Notes"
        };
        assert_eq!(content.matches("Shared body").count(), 1);
        assert_eq!(content.matches(&link(&child, child_title)).count(), 1);
        assert_eq!(content.matches(&link(&parent, "Parent")).count(), 2);
        assert!(content.contains(&link("missing", "Untitled")));
        assert!(content.find(&link(&child, child_title)) < content.find("Shared body"));
    }
    Ok(())
}

#[test]
fn connected_workspace_rejects_snapshot_assets_before_writing() -> Result<()> {
    let (mut state, mut sessions) =
        DesktopAppState::open_local(&StoredWorkspaces::new(), ThemeMode::Light, TODAY, TIME)?;
    let workspace = state.store.active_workspace().id.clone();
    let index = sessions
        .iter()
        .position(|(id, _)| id == &workspace)
        .context("Open workspace")?;
    let (_, session) = sessions.swap_remove(index);
    let mut session = session;
    let _ = session.drain_persist_updates();
    let session = Arc::new(Mutex::new(session));
    state.store.bind_writer(SessionWriter::new(
        &workspace,
        session.clone(),
        Arc::default(),
        TIME,
    ));
    let before = state.store.visible_docs().len();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../templates/onboarding/onboarding.zip");
    let bytes = std::fs::read(fixture)?;
    let bundle = compat_bs_zip_v1::decode(&bytes, TIME)?;
    let ids: Vec<_> = bundle.docs.iter().map(|doc| doc.id.clone()).collect();
    let keys: Vec<_> = bundle.blobs.keys().cloned().collect();
    let error = match super::zip_install::commit_validated_zip_import(
        &mut state.store,
        bundle,
        MediaTarget::Rejected,
        TIME,
    ) {
        Ok(_) => bail!("Import accepted attachments without a storage port."),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("cannot store imported attachments")
    );
    assert_eq!(state.store.visible_docs().len(), before);
    let mut session = session
        .lock()
        .map_err(|_| anyhow::anyhow!("Cannot lock the session."))?;
    assert!(session.drain_persist_updates().is_empty());
    assert!(ids.iter().all(|id| !session.is_doc_loaded(id)));
    assert!(keys.iter().all(|key| session.blob_bytes(key).is_none()));
    Ok(())
}

#[test]
fn a_partial_snapshot_write_removes_pages_from_the_session_root() -> Result<()> {
    let (_, mut workspaces) =
        DesktopAppState::open_local(&StoredWorkspaces::new(), ThemeMode::Light, TODAY, TIME)?;
    let (_, mut session) = workspaces.pop().context("Open workspace")?;
    let _ = session.drain_persist_updates();
    let input = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../templates/onboarding/onboarding.zip");
    let bundle = compat_bs_zip_v1::decode(&std::fs::read(input)?, TIME)?;
    let mut prepared = bundle
        .docs
        .into_iter()
        .map(|doc| {
            let mut page = PageDocSession::new(doc.id, doc.client)?;
            page.apply_remote_update_v1(&doc.update_v1)?;
            ImportedDoc {
                page,
                mode: doc.mode,
            }
            .prepare(TIME)
        })
        .collect::<Result<Vec<_>>>()?;
    prepared
        .last_mut()
        .context("Second document")?
        .update
        .clear();
    let result = portable::apply_batch(
        &mut session,
        &prepared,
        |session, doc| doc.save(session, TIME).map_err(Into::into),
        |session, doc| {
            session
                .delete_document_permanently(&doc.meta.id, TIME)
                .map(|_| ())
                .map_err(Into::into)
        },
    );
    assert!(result.is_err());
    let writes = session.drain_persist_updates();
    let directory = session.directory().lock_directory();
    for doc in prepared {
        assert!(directory.db().root().get_page(&doc.meta.id)?.is_none());
        assert!(!session.is_doc_loaded(&doc.meta.id));
        assert!(!writes.iter().any(|write| write.doc_id == doc.meta.id));
    }
    assert!(
        bundle
            .blobs
            .keys()
            .all(|key| session.blob_bytes(key).is_none())
    );
    Ok(())
}

#[test]
fn repeated_local_zip_import_keeps_both_document_groups_and_reuses_asset_keys() -> Result<()> {
    let (mut state, _) =
        DesktopAppState::open_local(&StoredWorkspaces::new(), ThemeMode::Light, TODAY, TIME)?;
    let before = state.store.visible_docs().len();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../templates/onboarding/onboarding.zip");
    let bytes = std::fs::read(path)?;
    let input = compat_bs_zip_v1::decode(&bytes, TIME)?;
    let first = super::zip_install::commit_validated_zip_import(
        &mut state.store,
        input,
        MediaTarget::Local,
        TIME,
    )?;
    let input = compat_bs_zip_v1::decode(&bytes, TIME)?;
    let second = super::zip_install::commit_validated_zip_import(
        &mut state.store,
        input,
        MediaTarget::Local,
        TIME,
    )?;

    assert_ne!(first.0, second.0);
    assert!(state.store.get_doc(&first.0).is_some());
    assert!(state.store.get_doc(&second.0).is_some());
    assert_eq!(state.store.visible_docs().len(), before + 4);
    assert_eq!(first.1.len(), 19);
    assert_eq!(first.1, second.1);
    Ok(())
}

#[test]
fn compat_bs_zip_v1_decodes_snapshot_with_omitted_optional_meta_fields() -> Result<()> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../templates/onboarding/onboarding.zip");
    let raw_bytes = std::fs::read(path)?;
    let raw = mini_zip::read(&raw_bytes)?;
    let (snap_path, snap) = raw
        .iter()
        .find(|(p, _)| p.ends_with(".snapshot.json"))
        .context("Snapshot")?;
    let mut val: serde_json::Value = serde_json::from_slice(snap)?;
    let pack = |v: &serde_json::Value| -> Result<Vec<u8>> {
        let s = serde_json::to_vec(v)?;
        mini_zip::write(
            raw.iter()
                .filter(|(p, _)| p == snap_path || p.starts_with("assets/"))
                .map(|(p, b)| {
                    (
                        (*p).to_owned(),
                        if p == snap_path { s.clone() } else { b.clone() },
                    )
                })
                .collect(),
        )
    };
    val["meta"].as_object_mut().context("Meta")?.remove("tags");
    let bundle = compat_bs_zip_v1::decode(&pack(&val)?, TIME)?;
    assert!(bundle.docs.len() == 1 && bundle.docs[0].tags.is_empty());
    let mut store = DesktopDocStore::seed_showcase(TODAY);
    let (id, _) = super::zip_install::commit_validated_zip_import(
        &mut store,
        bundle,
        MediaTarget::Local,
        TIME,
    )?;
    assert!(store.get_doc(&id).is_some());
    let meta = val["meta"].as_object_mut().context("Meta")?;
    meta.remove("title");
    meta.remove("createDate");
    let minimal = compat_bs_zip_v1::decode(&pack(&val)?, TIME)?;
    assert_eq!(minimal.docs[0].create_date_ms, TIME);
    assert!(minimal.docs[0].tags.is_empty());
    Ok(())
}
