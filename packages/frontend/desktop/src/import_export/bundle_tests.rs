use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use affine_store::blob::compute_blob_key;
use anyhow::Result;
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};
use ui_tokens::ThemeMode;
use y_octo::{Any, TextDeltaOp};

use super::{
    tests::{TIME, TODAY},
    zip_install::{MediaTarget, commit_validated_zip_import},
    *,
};
use crate::{DesktopAppState, StoredWorkspaces, doc_store::SessionWriter};

const HOME: &str = "Home 0123456789abcdef0123456789abcdef";
const SUB: &str = "Sub aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TASKS: &str = "Tasks bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

pub(super) fn png(color: [u8; 3]) -> Result<Vec<u8>> {
    use image::ImageEncoder as _;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png).write_image(
        &color.repeat(4),
        2,
        2,
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(png)
}

fn zip(entries: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    mini_zip::write(
        entries
            .iter()
            .map(|(path, bytes)| ((*path).to_owned(), bytes.to_vec()))
            .collect(),
    )
}

fn entries(zip: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    Ok(mini_zip::read(zip)?
        .into_iter()
        .map(|(path, bytes)| (path.to_owned(), bytes))
        .collect())
}

fn doc_by_title<'a>(store: &'a DesktopDocStore, title: &str) -> Result<&'a LiveDocEntry> {
    let id = store
        .visible_docs()
        .into_iter()
        .find(|meta| meta.title == title)
        .map(|meta| meta.id.clone())
        .with_context(|| format!("Document {title}"))?;
    store.get_doc(&id).context("Document entry")
}

/// The `(kind, value)` of each reference, link, image, and attachment in a document.
fn targets(entry: &LiveDocEntry) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for block in entry.snapshot.root.iter().flat_map(|root| root.walk()) {
        match &block.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                for op in &text.delta {
                    let TextDeltaOp::Insert {
                        format: Some(attrs),
                        ..
                    } = op
                    else {
                        continue;
                    };
                    if let Some(Any::Object(reference)) = attrs.get("reference")
                        && let Some(Any::String(page)) = reference.get("pageId")
                    {
                        out.push(("ref", page.clone()));
                    }
                    if let Some(Any::String(link)) = attrs.get("link") {
                        out.push(("link", link.clone()));
                    }
                }
            }
            BlockContent::Image {
                source_id, caption, ..
            } => out.push(("image", format!("{source_id} {caption}"))),
            BlockContent::Attachment {
                name,
                source_id,
                mime_type,
                size,
                ..
            } => out.push((
                "attachment",
                format!("{source_id} {name} {mime_type} {size}"),
            )),
            _ => {}
        }
    }
    out
}

#[test]
fn markdown_zip_round_trip_keeps_asset_bytes_and_links_through_a_cold_reopen() -> Result<()> {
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
    let chart = png([12, 120, 200])?;
    let spec = b"%PDF-1.4 spec".to_vec();
    let (chart_key, spec_key) = (compute_blob_key(&chart), compute_blob_key(&spec));
    let input = zip(&[
        (
            "Notes.md",
            b"# Notes\n\n![Chart \\[1\\]](assets/chart.png)\n\nSee [Other](Other%20Doc.md) and [web](https://example.com/a).\n\n[Spec.pdf](assets/spec.pdf)\n",
        ),
        ("Other Doc.md", b"# Other\n\nBack to [Notes](./Notes.md)\n"),
        ("assets/chart.png", &chart),
        ("assets/spec.pdf", &spec),
        ("assets/unused.bin", b"unused"),
    ])?;
    let package = bundle::decode_markdown_zip(entries(&input)?, TIME)?;
    let (_, blobs) =
        commit_validated_zip_import(&mut state.store, package, MediaTarget::Local, TIME)?;
    assert_eq!(
        blobs.keys().cloned().collect::<Vec<_>>(),
        BTreeMap::from([(chart_key.clone(), ()), (spec_key.clone(), ())])
            .into_keys()
            .collect::<Vec<_>>()
    );

    let mut stored = StoredWorkspaces::new();
    let docs = stored.entry(space.clone()).or_default();
    for write in session
        .lock()
        .map_err(|_| anyhow::anyhow!("Cannot lock the session."))?
        .drain_persist_updates()
    {
        docs.entry(write.doc_id).or_default().push(write.update);
    }
    drop(state);
    let (mut cold, _) = DesktopAppState::open_local(&stored, ThemeMode::Light, TODAY, TIME)?;
    let ids: Vec<_> = ["Notes", "Other"]
        .into_iter()
        .map(|title| {
            let id = cold
                .store
                .visible_docs()
                .into_iter()
                .find(|meta| meta.title == title)
                .map(|meta| meta.id.clone())
                .context("Imported document")?;
            cold.store
                .ensure_doc_hydrated(&id)
                .map_err(anyhow::Error::msg)?;
            Ok(id)
        })
        .collect::<Result<_>>()?;
    let notes = cold.store.get_doc(&ids[0]).context("Notes")?;
    assert_eq!(
        targets(notes),
        [
            ("image", format!("{chart_key} Chart [1]")),
            ("ref", ids[1].clone()),
            ("link", "https://example.com/a".into()),
            (
                "attachment",
                format!("{spec_key} Spec.pdf application/pdf {}", spec.len())
            ),
        ]
    );
    let other = cold.store.get_doc(&ids[1]).context("Other")?;
    assert_eq!(targets(other), [("ref", ids[0].clone())]);

    let mut images = playground::room_client::BlobMap::default();
    for (key, bytes) in blobs {
        images.insert(key, bytes);
    }
    let id_refs: Vec<_> = ids.iter().map(String::as_str).collect();
    let output =
        cold.store
            .export_markdown_bundle(&id_refs, "https://app.example.com", Some(&images))?;
    let exported: BTreeMap<_, _> = entries(&output)?.into_iter().collect();
    let names: Vec<_> = exported.keys().cloned().collect();
    assert_eq!(
        names,
        [
            "Notes.md".to_owned(),
            "Other.md".into(),
            bundle::asset_path(&chart_key, "png"),
            bundle::asset_path(&spec_key, "pdf"),
        ]
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
    );
    assert_eq!(exported[&bundle::asset_path(&chart_key, "png")], chart);
    assert_eq!(exported[&bundle::asset_path(&spec_key, "pdf")], spec);

    let again = bundle::decode_markdown_zip(entries(&output)?, TIME)?;
    assert_eq!(again.docs.len(), 2);
    assert_eq!(
        again
            .blobs
            .iter()
            .map(|(key, blob)| (key.clone(), blob.bytes.clone()))
            .collect::<Vec<_>>(),
        BTreeMap::from([(chart_key, chart), (spec_key, spec)])
            .into_iter()
            .collect::<Vec<_>>()
    );
    Ok(())
}

pub(super) fn notion_export() -> Result<Vec<u8>> {
    let pic = png([200, 30, 30])?;
    let pic2 = png([30, 200, 30])?;
    let home = format!(
        "# Home\n\n![](Home%200123456789abcdef0123456789abcdef/pic.png)\n\n- [Sub](Home%200123456789abcdef0123456789abcdef/{}.html)\n\n[Tasks](Home%200123456789abcdef0123456789abcdef/{}.csv)\n\n[Notion](https://www.notion.so/x)\n",
        SUB.replace(' ', "%20"),
        TASKS.replace(' ', "%20"),
    );
    let sub = format!(
        "<html><head><title>Sub</title></head><body><h1>Sub</h1><p><a href=\"../{}.md\">Up</a></p><figure><a href=\"pic2.png\"><img src=\"pic2.png\"></a></figure></body></html>",
        HOME.replace(' ', "%20")
    );
    let inner = zip(&[
        (&format!("{HOME}.md"), home.as_bytes()),
        (&format!("{HOME}/{SUB}.html"), sub.as_bytes()),
        (&format!("{HOME}/pic.png"), &pic),
        (&format!("{HOME}/pic2.png"), &pic2),
        (
            &format!("{HOME}/{TASKS}.csv"),
            b"Name,Done\n\"A, 1\",Yes\nB,No\n",
        ),
        (
            &format!("{HOME}/{TASKS}_all.csv"),
            b"Name,Done\n\"A, 1\",Yes\nB,No\n",
        ),
    ])?;
    zip(&[("Export-1234-Part-1.zip", &inner)])
}

#[test]
fn notion_nested_zip_strips_page_ids_and_maps_links_media_and_csv_tables() -> Result<()> {
    let (mut state, _) =
        DesktopAppState::open_local(&StoredWorkspaces::new(), ThemeMode::Light, TODAY, TIME)?;
    let before = state.store.visible_docs().len();
    let input = entries(&notion_export()?)?;
    assert!(compat_notion_import::detect(&input));
    let package = compat_notion_import::decode(input, TIME)?;
    let (first, blobs) =
        commit_validated_zip_import(&mut state.store, package, MediaTarget::Local, TIME)?;
    assert_eq!(state.store.visible_docs().len(), before + 3);
    assert_eq!(blobs.len(), 2);

    let store = &state.store;
    let home = doc_by_title(store, "Home")?;
    let sub = doc_by_title(store, "Sub")?;
    let tasks = doc_by_title(store, "Tasks")?;
    assert_eq!(first, home.meta.id);
    let pic = compute_blob_key(&png([200, 30, 30])?);
    let pic2 = compute_blob_key(&png([30, 200, 30])?);
    assert_eq!(
        targets(home),
        [
            ("image", format!("{pic} ")),
            ("ref", sub.meta.id.clone()),
            ("ref", tasks.meta.id.clone()),
            ("link", "https://www.notion.so/x".into()),
        ]
    );
    assert_eq!(
        targets(sub),
        [("ref", home.meta.id.clone()), ("image", format!("{pic2} "))]
    );
    let table = tasks
        .snapshot
        .root
        .iter()
        .flat_map(|root| root.walk())
        .find_map(|block| match &block.content {
            BlockContent::Table(table) => Some(table),
            _ => None,
        })
        .context("Tasks table")?;
    assert_eq!(table.rows.len(), 3);
    Ok(())
}

#[test]
fn notion_import_refuses_escaping_paths_and_parts_that_pass_the_shared_budget() -> Result<()> {
    let slip = zip(&[("ok.md", b"# Ok")])?;
    let mut evil = slip.clone();
    // Rename `ok.md` to `../a` in both headers: the reader must reject the escaping path.
    for at in (0..evil.len() - 5).rev() {
        if &evil[at..at + 5] == b"ok.md" {
            evil[at..at + 5].copy_from_slice(b"../ab");
        }
    }
    let outer = zip(&[("Export-1-Part-1.zip", &evil)])?;
    let error = compat_notion_import::decode(entries(&outer)?, TIME)
        .err()
        .context("The escaping path was accepted.")?;
    assert!(error.to_string().contains("invalid path"), "{error:#}");

    let page = vec![b'a'; 40 * 1024 * 1024];
    // Each part stays within the reader limits; together they pass the total.
    let first = zip(&[("a.md", &page), ("b.md", &page)])?;
    let second = zip(&[("c.md", &page), ("d.md", &page)])?;
    let outer = zip(&[
        ("Export-1-Part-1.zip", &first),
        ("Export-1-Part-2.zip", &second),
    ])?;
    let error = compat_notion_import::decode(entries(&outer)?, TIME)
        .err()
        .context("The oversized export was accepted.")?;
    assert!(error.to_string().contains("beyond its limits"), "{error:#}");

    // 2 parts of 1100 entries: each part is within the entry limit, both together are not.
    let part = |prefix: &str| -> Result<Vec<u8>> {
        mini_zip::write(
            (0..1100)
                .map(|index| (format!("{prefix}{index}.bin"), Vec::new()))
                .collect(),
        )
    };
    let outer = zip(&[
        ("Export-1-Part-1.zip", &part("a")?),
        ("Export-1-Part-2.zip", &part("b")?),
    ])?;
    let error = compat_notion_import::decode(entries(&outer)?, TIME)
        .err()
        .context("The export with too many entries was accepted.")?;
    assert!(error.to_string().contains("limits"), "{error:#}");
    Ok(())
}

/// The `(flavour, text)` of each block, with each reference as `@<page ID>`.
fn blocks(snapshot: &PageSnapshot) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for block in snapshot.root.iter().flat_map(|root| root.walk()) {
        let text = match &block.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => text
                .delta
                .iter()
                .map(|op| match op {
                    TextDeltaOp::Insert {
                        format: Some(attrs),
                        ..
                    } if attrs.contains_key("reference") => match attrs.get("reference") {
                        Some(Any::Object(reference)) => match reference.get("pageId") {
                            Some(Any::String(page)) => format!("@{page}"),
                            _ => String::new(),
                        },
                        _ => String::new(),
                    },
                    TextDeltaOp::Insert {
                        insert: y_octo::TextInsert::Text(text),
                        ..
                    } => text.clone(),
                    _ => String::new(),
                })
                .collect(),
            BlockContent::Code { text, .. } => text.trim_end().to_owned(),
            BlockContent::Image { source_id, .. } => source_id.clone(),
            _ => continue,
        };
        out.push((block.flavour.clone(), text));
    }
    out
}

#[test]
fn links_in_code_stay_literal_and_a_reference_keeps_its_paragraph_beside_media() -> Result<()> {
    use affine_client::{HostKind, SqliteWorkspaceStore};

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let image = png([9, 9, 9])?;
    let key = compute_blob_key(&image);
    let guide = "# Guide\n\n[Sub](Sub.md) ![diagram](assets/a.png)\n\n```markdown\n[Example](Sub.md)\n![diagram](assets/a.png)\n```\n\n~~~\n[Tilde](Sub.md)\n~~~\n\nUse `[Inline](Sub.md)` or `![x](assets/a.png)`.\n\nBefore `sample\n[Span](Sub.md)` after\n[Sub](Sub.md)\n";
    let notion_guide = guide.replace("Sub.md", "Sub%20aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.md");
    let markdown = zip(&[
        ("Guide.md", guide.as_bytes()),
        ("Sub.md", b"# Sub\n"),
        ("assets/a.png", &image),
    ])?;
    // The guide and the page that it links are in different parts of the export.
    let left = zip(&[
        (
            "Guide 0123456789abcdef0123456789abcdef.md",
            notion_guide.as_bytes(),
        ),
        ("assets/a.png", &image),
    ])?;
    let right = zip(&[("Sub aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.md", b"# Sub\n")])?;
    let notion = zip(&[
        ("Export-1-Part-1.zip", &left),
        ("Export-1-Part-2.zip", &right),
    ])?;
    for (label, package, sub_path) in [
        (
            "markdown",
            bundle::decode_markdown_zip(entries(&markdown)?, TIME)?,
            "Sub.md",
        ),
        (
            "notion",
            compat_notion_import::decode(entries(&notion)?, TIME)?,
            "Sub%20aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.md",
        ),
    ] {
        let (mut state, sessions) =
            DesktopAppState::open_local(&StoredWorkspaces::new(), ThemeMode::Light, TODAY, TIME)?;
        let (space, session) = sessions
            .into_iter()
            .find(|(id, _)| id == &state.store.active_workspace().id)
            .context("Open workspace")?;
        let session = Arc::new(Mutex::new(session));
        state.store.bind_writer(SessionWriter::new(
            &space,
            session.clone(),
            Arc::default(),
            TIME,
        ));
        commit_validated_zip_import(&mut state.store, package, MediaTarget::Local, TIME)?;
        let sub = doc_by_title(&state.store, "Sub")?.meta.id.clone();
        let guide = doc_by_title(&state.store, "Guide")?.meta.id.clone();
        drop(state);
        let mut session = Arc::into_inner(session)
            .context("Release the workspace writer")?
            .into_inner()
            .map_err(|_| anyhow::anyhow!("Cannot lock the session."))?;

        let dir =
            std::env::temp_dir().join(format!("affine-zip-code-{}-{label}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let snapshot = runtime.block_on(async {
            let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", &space).await?;
            store
                .flush_session_mutations(&mut session, None, TIME)
                .await?;
            store.close().await;

            let reopened = SqliteWorkspaceStore::open(&dir, "workspace", "local", &space).await?;
            let mut cold = reopened
                .load_workspace_session("user", 102, HostKind::Native, "", "", TIME)
                .await?;
            reopened
                .open_or_hydrate_document(&mut cold, &guide, TIME)
                .await?;
            let snapshot = cold.doc_snapshot(&guide).context("Reopened guide");
            reopened.close().await;
            snapshot
        });
        std::fs::remove_dir_all(dir)?;
        let paragraph = |text: String| ("affine:paragraph".to_owned(), text);
        let code = |text: String| ("affine:code".to_owned(), text);
        assert_eq!(
            blocks(&snapshot?),
            [
                paragraph(format!("@{sub} ")),
                ("affine:image".to_owned(), key.clone()),
                code(format!("[Example]({sub_path})\n![diagram](assets/a.png)")),
                code(format!("[Tilde]({sub_path})")),
                paragraph(format!("Use [Inline]({sub_path}) or ![x](assets/a.png).")),
                paragraph(format!("Before sample\n[Span]({sub_path}) after")),
                paragraph(format!("@{sub}")),
            ],
            "{label}"
        );
    }
    Ok(())
}
