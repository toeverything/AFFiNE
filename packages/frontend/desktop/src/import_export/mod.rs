mod base64;
mod bundle;
mod bundle_rewrite;
mod compat_bs_zip_v1;
mod compat_notion_import;
mod document;
mod image_mime;
mod markdown_escape;
mod markdown_import;
mod markdown_inline;
mod mini_zip;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
mod pdf;
mod portable;
#[cfg(target_arch = "wasm32")]
mod web;
mod zip_install;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native::{choose_files, deliver, deliver_visual};
#[cfg(target_arch = "wasm32")]
pub(crate) use web::{choose_files, deliver};

use affine_client::ClientError;
use affine_store::directory::{CreateDocId, CreateDocRequest, DocId, DocMode, WorkspaceDirectory};
use anyhow::{Context as _, Result, bail, ensure};
use blocksuite_editor::clipboard::{Slice, SliceBlock, sanitize::sanitize_slice};
use blocksuite_playground_doc::{
    read::PageSnapshot, schema::BlockSpec, session::PageDocSession, try_random_client_id,
};

use self::portable::{PortableBlob, PortableDoc, PortableDocBundle, SnapshotKind, snapshot_kind};

use crate::{DesktopDocMeta, DesktopDocStore, doc_store::LiveDocEntry};

pub(crate) const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportFormat {
    Markdown,
    Html,
    Snapshot,
}

pub(crate) struct SourceFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportFormat {
    Html,
    Png,
    Markdown,
    CopyMarkdown,
    Pdf,
    Snapshot,
    Print,
}

pub(crate) struct ImportedDoc {
    page: PageDocSession,
    mode: DocMode,
}

pub(super) fn parse_body(format: ImportFormat, source: &str) -> Result<Vec<SliceBlock>> {
    let source = source.trim_start_matches('\u{feff}');
    let body = match format {
        ImportFormat::Markdown => Some(markdown_import::parse(source)?),
        ImportFormat::Html => {
            let body = source
                .to_ascii_lowercase()
                .find("</head>")
                .and_then(|end| source.get(end + "</head>".len()..))
                .unwrap_or(source);
            Slice::from_html(body)
        }
        ImportFormat::Snapshot => bail!("Select a BlockSuite ZIP snapshot."),
    };
    Ok(body.map_or_else(Vec::new, |mut body| {
        sanitize_slice(&mut body);
        body.unwrap_for_note_paste();
        body.content
    }))
}

impl ImportedDoc {
    pub(crate) fn read(format: ImportFormat, file: SourceFile, now_ms: i64) -> Result<Self> {
        ensure!(file.bytes.len() <= MAX_FILE_BYTES, "The file is too large.");
        let source = std::str::from_utf8(&file.bytes).context("The file must use UTF-8 text.")?;
        let body = parse_body(format, source)?;
        let stem = file
            .name
            .rsplit_once('.')
            .map_or(file.name.as_str(), |(stem, _)| stem);
        let client_id = try_random_client_id()?;
        Self::build(format!("doc-{client_id:x}"), client_id, body, stem, now_ms)
    }

    /// Build a Page document from parsed blocks. A leading `h1` becomes the title.
    fn build(
        id: String,
        client_id: u64,
        mut body: Vec<SliceBlock>,
        fallback_title: &str,
        now_ms: i64,
    ) -> Result<Self> {
        let mut page = PageDocSession::new(id, client_id)?;
        let time = now_ms.max(0) as u64;
        let title = if body.first().is_some_and(|block| {
            block.flavour == "affine:paragraph"
                && block.props.get("type").and_then(serde_json::Value::as_str) == Some("h1")
                && !block.plain().trim().is_empty()
        }) {
            let heading = body.remove(0);
            let title = heading.plain();
            body.splice(0..0, heading.children);
            title
        } else if fallback_title.trim().is_empty() {
            "Untitled".into()
        } else {
            fallback_title.into()
        };
        page.add_block("root", BlockSpec::Page { title }, None, None, time)?;
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, time)?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            time,
        )?;
        if body.is_empty() {
            body.push(SliceBlock::plain_block("", 0));
        }
        let mut ids = std::collections::HashMap::new();
        assign_block_ids(&mut body, &mut ids, &mut 0, 0)?;
        for block in &body {
            insert_block(&mut page, block, &ids, "note", time)?;
        }
        Ok(Self {
            page,
            mode: DocMode::Page,
        })
    }

    /// Encode the document for the atomic ZIP import path.
    fn into_portable(self, now_ms: i64) -> Result<PortableDoc> {
        Ok(PortableDoc {
            id: self.page.guid().to_owned(),
            client: self.page.client_id(),
            update_v1: self.page.encode_update_v1()?,
            mode: self.mode,
            create_date_ms: now_ms,
            tags: Vec::new(),
        })
    }

    pub(crate) fn install(self, store: &mut DesktopDocStore, now_ms: i64) -> Result<String> {
        let prepared = self.prepare(now_ms)?;
        prepared.install(store, now_ms)
    }

    fn prepare(self, now_ms: i64) -> Result<PreparedDoc> {
        let Self { page, mode } = self;
        let id = page.guid().to_owned();
        let snapshot = page.read_page_snapshot()?;
        let root = snapshot
            .root
            .as_ref()
            .context("The document has no page.")?;
        let title = snapshot.title().to_owned();
        let note = root
            .children
            .iter()
            .find(|node| node.is_page_visible_note())
            .or_else(|| {
                root.children
                    .iter()
                    .find(|node| node.flavour == "affine:note")
            })
            .map_or_else(String::new, |node| node.id.clone());
        let surface = root
            .children
            .iter()
            .find(|node| node.flavour == "affine:surface")
            .map_or_else(String::new, |node| node.id.clone());
        let update = page.encode_update_v1()?;
        let meta =
            DesktopDocMeta {
                id,
                title,
                summary: root
                    .children
                    .iter()
                    .flat_map(|node| node.walk())
                    .find_map(|node| match &node.content {
                        blocksuite_playground_doc::read::BlockContent::Paragraph {
                            text, ..
                        } if !text.plain.trim().is_empty() => Some(text.plain.clone()),
                        _ => None,
                    })
                    .unwrap_or_default(),
                default_mode: mode,
                page_width: None,
                tags: Vec::new(),
                is_favorite: false,
                trashed: false,
                journal_date: None,
                updated_at_ms: now_ms,
                outgoing_refs: Vec::new(),
            };
        Ok(PreparedDoc {
            meta,
            page,
            note,
            surface,
            update,
            created_at_ms: now_ms,
        })
    }
}

struct PreparedDoc {
    meta: DesktopDocMeta,
    page: PageDocSession,
    note: String,
    surface: String,
    update: Vec<u8>,
    created_at_ms: i64,
}

impl PreparedDoc {
    fn save(
        &self,
        session: &mut affine_client::WorkspaceSession,
        now_ms: i64,
    ) -> affine_client::ClientResult<()> {
        let store_error = |error: &dyn std::fmt::Display| ClientError::Store(error.to_string());
        let id = &self.meta.id;
        let empty = PageDocSession::new(id, self.page.client_id()).map_err(|e| store_error(&e))?;
        self.write_metadata(&mut session.directory().lock_directory())
            .map_err(|e| store_error(&e))?;
        let updates = session.directory_mut().drain_pending_updates();
        session.enqueue_pending_persist_updates(updates.clone());
        for update in updates {
            session.queue_doc_update(&update.doc_id, update.update, now_ms)?;
        }
        session.register_loaded_doc(id.clone(), empty);
        if session.merge_local_doc_update(id, &self.update, now_ms)? {
            Ok(())
        } else {
            Err(ClientError::Store(
                "Cannot save the imported document.".into(),
            ))
        }
    }

    fn write_metadata(&self, directory: &mut WorkspaceDirectory) -> affine_store::StoreResult<()> {
        directory.create_doc(CreateDocRequest {
            id: CreateDocId::explicit(DocId::new(self.meta.id.clone())?),
            title: self.meta.title.clone(),
            mode: self.meta.default_mode,
            now_ms: self.created_at_ms,
        })?;
        if !self.meta.tags.is_empty() {
            directory
                .db_mut()
                .set_page_tags(&self.meta.id, &self.meta.tags)?;
        }
        Ok(())
    }

    fn publish(self, store: &mut DesktopDocStore, bound: bool) -> Result<String> {
        self.write_metadata(&mut store.directory)?;
        let id = self.meta.id.clone();
        if bound {
            store.mark_writer_started(&id);
        }
        store.register_seeded(self.meta, self.page, self.note, self.surface);
        Ok(id)
    }

    fn install(self, store: &mut DesktopDocStore, now_ms: i64) -> Result<String> {
        ensure!(!store.is_readonly_sqlite(), "This workspace is read-only.");
        let bound = if let Some(result) =
            store.with_session(now_ms, |session| self.save(session, now_ms))
        {
            result?;
            true
        } else {
            false
        };
        self.publish(store, bound)
    }
}

fn assign_block_ids(
    blocks: &mut [SliceBlock],
    ids: &mut std::collections::HashMap<String, String>,
    next: &mut usize,
    depth: usize,
) -> Result<()> {
    ensure!(
        blocks.is_empty() || depth + 2 < blocksuite_playground_doc::read::MAX_BLOCK_DEPTH,
        "The blocks are nested too deeply."
    );
    for block in blocks {
        let id = format!("import-{next}");
        *next += 1;
        let old = std::mem::replace(&mut block.id, id.clone());
        ids.entry(old).or_insert(id);
        assign_block_ids(&mut block.children, ids, next, depth + 1)?;
    }
    Ok(())
}

fn insert_block(
    page: &mut PageDocSession,
    block: &SliceBlock,
    ids: &std::collections::HashMap<String, String>,
    parent: &str,
    now_ms: u64,
) -> Result<()> {
    page.add_raw_block(
        &block.id,
        &block.flavour,
        block
            .version
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(1),
        block.properties_with_id_map(ids)?,
        Some(parent),
        None,
        now_ms,
    )?;
    for child in &block.children {
        insert_block(page, child, ids, &block.id, now_ms)?;
    }
    Ok(())
}

pub(crate) struct ExportFile {
    pub name: String,
    #[cfg(target_arch = "wasm32")]
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

pub(crate) fn export(
    entry: &LiveDocEntry,
    format: ExportFormat,
    store: &DesktopDocStore,
    origin: &str,
    workspace: &str,
    images: Option<&playground::room_client::BlobMap>,
) -> Result<ExportFile> {
    ensure!(
        store.active_workspace().id == workspace
            && store
                .get_doc(&entry.meta.id)
                .is_some_and(|active| std::ptr::eq(active, entry)),
        "This document is no longer open in an accessible workspace."
    );
    let stem = file_stem(&entry.meta.title);
    let html = || {
        store
            .with_export_doc(&entry.meta.id, |meta, _, snapshot| {
                document::html(meta, snapshot, store, origin, workspace, images)
            })
            .map(String::into_bytes)
    };
    let (suffix, _mime, bytes) = match format {
        ExportFormat::Snapshot => (
            ".bs.zip",
            "application/zip",
            store.export_document_snapshot(&entry.meta.id, images)?,
        ),
        ExportFormat::CopyMarkdown => (
            ".md",
            "text/markdown;charset=utf-8",
            store
                .with_export_doc(&entry.meta.id, |meta, _, snapshot| {
                    document::markdown(meta, snapshot, store, origin, workspace, None, None)
                })?
                .into_bytes(),
        ),
        ExportFormat::Markdown => {
            let assets = std::cell::RefCell::default();
            let text = store.with_export_doc(&entry.meta.id, |meta, _, snapshot| {
                document::markdown(
                    meta,
                    snapshot,
                    store,
                    origin,
                    workspace,
                    images,
                    Some(&assets),
                )
            })?;
            let assets = assets.into_inner();
            if assets.is_empty() {
                (".md", "text/markdown;charset=utf-8", text.into_bytes())
            } else {
                let zip = encode_markdown_zip(vec![(stem.clone(), text)], assets, images, store)?;
                (".zip", "application/zip", zip)
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        ExportFormat::Png | ExportFormat::Pdf => bail!("Open the document in a pane to export it."),
        #[cfg(target_arch = "wasm32")]
        ExportFormat::Pdf | ExportFormat::Png => (".html", "text/html;charset=utf-8", html()?),
        ExportFormat::Html | ExportFormat::Print => (".html", "text/html;charset=utf-8", html()?),
    };
    Ok(ExportFile {
        name: format!("{stem}{suffix}"),
        #[cfg(target_arch = "wasm32")]
        mime: _mime,
        bytes,
    })
}

/// A file name stem for a document title.
pub(crate) fn file_stem(title: &str) -> String {
    let stem: String = title
        .chars()
        .take(96)
        .map(|ch| {
            if ch.is_control() || "/\\:*?\"<>|".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let stem = stem.trim_matches(|ch: char| ch == '.' || ch.is_whitespace());
    if stem.is_empty() {
        "Untitled".into()
    } else {
        stem.into()
    }
}

fn decode_export_page(id: &str, bytes: &[u8]) -> Result<(PageDocSession, PageSnapshot)> {
    let client_id = try_random_client_id()?;
    let mut page = PageDocSession::new(id, client_id)?;
    if !bytes.is_empty() && bytes != [0, 0] {
        page.apply_remote_update_v1(bytes)
            .with_context(|| format!("failed to apply CRDT update for `{id}`"))?;
    }
    let snapshot = page
        .read_page_snapshot()
        .with_context(|| format!("failed to read page snapshot for `{id}`"))?;
    Ok((page, snapshot))
}

fn encode_markdown_zip(
    docs: Vec<(String, String)>,
    assets: std::collections::BTreeMap<String, String>,
    images: Option<&playground::room_client::BlobMap>,
    store: &DesktopDocStore,
) -> Result<Vec<u8>> {
    let needs_sqlite = assets
        .values()
        .any(|source| images.is_none_or(|map| !map.contains_key(source)));
    if !needs_sqlite {
        return bundle::encode(docs, assets, images);
    }
    let mut resolved = playground::room_client::BlobMap::default();
    for source in assets.values() {
        if resolved.contains_key(source) {
            continue;
        }
        if let Some(bytes) = images.and_then(|map| map.get(source)) {
            resolved.insert(source.clone(), std::sync::Arc::clone(bytes));
        } else if let Some(bytes) = store.load_sqlite_blob(source)? {
            resolved.insert(source.clone(), std::sync::Arc::new(bytes));
        }
    }
    bundle::encode(docs, assets, Some(&resolved))
}

impl DesktopDocStore {
    fn read_export_doc_bytes(&self, id: &str) -> Result<Option<Vec<u8>>> {
        #[cfg(not(target_family = "wasm"))]
        if let Some(backing) = &self.sqlite_backing {
            return backing
                .load_doc_update(id)
                .with_context(|| format!("failed to read SQLite doc `{id}`"));
        }
        Ok(self.session_doc_update_v1(id))
    }

    pub(super) fn load_sqlite_blob(&self, key: &str) -> Result<Option<Vec<u8>>> {
        #[cfg(not(target_family = "wasm"))]
        if let Some(backing) = &self.sqlite_backing {
            return backing
                .load_blob(key)
                .with_context(|| format!("failed to read SQLite blob `{key}`"));
        }
        #[cfg(target_family = "wasm")]
        let _ = key;
        Ok(None)
    }

    pub(super) fn with_export_doc<T>(
        &self,
        id: &str,
        export: impl FnOnce(&DesktopDocMeta, &PageDocSession, &PageSnapshot) -> Result<T>,
    ) -> Result<T> {
        let entry = self.get_doc(id).context("The document is unavailable.")?;
        if entry.is_hydrated() || entry.snapshot.root.is_some() {
            return export(&entry.meta, &entry.session, &entry.snapshot);
        }
        if let Some(bytes) = self.read_export_doc_bytes(id)? {
            let (page, snapshot) = decode_export_page(id, &bytes)?;
            return export(&entry.meta, &page, &snapshot);
        }
        if self.has_readonly_sqlite_backing() || self.saves_active_workspace() {
            bail!("The document is still loading.");
        }
        export(&entry.meta, &entry.session, &entry.snapshot)
    }

    pub(super) fn with_optional_export_snapshot<T>(
        &self,
        id: &str,
        export: impl FnOnce(&PageSnapshot) -> Result<T>,
    ) -> Result<Option<T>> {
        let Some(entry) = self.get_doc(id).filter(|entry| !entry.meta.trashed) else {
            return Ok(None);
        };
        if entry.is_hydrated() || entry.snapshot.root.is_some() {
            return entry
                .snapshot
                .root
                .is_some()
                .then(|| export(&entry.snapshot))
                .transpose();
        }
        let Some(bytes) = self.read_export_doc_bytes(id)? else {
            return Ok(None);
        };
        let (_, snapshot) = decode_export_page(id, &bytes)?;
        snapshot
            .root
            .is_some()
            .then(|| export(&snapshot))
            .transpose()
    }

    /// Export documents of the active workspace as one ZIP of Markdown files and the `assets/*`
    /// files that they link.
    pub fn export_markdown_bundle(
        &self,
        ids: &[&str],
        origin: &str,
        images: Option<&playground::room_client::BlobMap>,
    ) -> Result<Vec<u8>> {
        let workspace = &self.active_workspace().id;
        let assets = std::cell::RefCell::default();
        let docs = ids
            .iter()
            .map(|id| {
                self.with_export_doc(id, |meta, _, snapshot| {
                    let text = document::markdown(
                        meta,
                        snapshot,
                        self,
                        origin,
                        workspace,
                        images,
                        Some(&assets),
                    )?;
                    Ok((file_stem(&meta.title), text))
                })
            })
            .collect::<Result<Vec<_>>>()?;
        encode_markdown_zip(docs, assets.into_inner(), images, self)
    }

    /// Export a document in the active workspace as a BlockSuite ZIP snapshot.
    pub fn export_document_snapshot(
        &self,
        id: &str,
        images: Option<&playground::room_client::BlobMap>,
    ) -> Result<Vec<u8>> {
        self.with_export_doc(id, |meta, session, snapshot| {
            let root = snapshot
                .root
                .as_ref()
                .context("The document has no page.")?;
            let page_meta = self.directory.db().root().get_page(id)?;
            let created_at_ms = page_meta
                .as_ref()
                .map_or(meta.updated_at_ms, |m| m.create_date_ms);
            let tags = page_meta
                .as_ref()
                .map_or(meta.tags.as_slice(), |m| m.tags.as_slice());
            compat_bs_zip_v1::encode(session, root, &meta.title, created_at_ms, tags, |key| {
                images
                    .and_then(|images| images.get(key))
                    .map(|bytes| bytes.as_ref().clone())
                    .or_else(|| self.load_sqlite_blob(key).ok().flatten())
            })
        })
    }
}

pub(crate) fn show_error(
    title: &str,
    error: anyhow::Error,
    window: &mut ui::Window,
    cx: &mut ui::App,
) {
    let _ = window.prompt(
        ui::PromptLevel::Warning,
        title,
        Some(&format!("{error:#}")),
        &["OK"],
        cx,
    );
}

fn check_file_count(count: usize) -> Result<()> {
    if count > 128 {
        bail!("Select up to 128 files.");
    }
    Ok(())
}

#[cfg(test)]
mod bundle_tests;
#[cfg(test)]
mod cloud_tests;
#[cfg(test)]
mod markdown_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod lazy_export_tests {
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    use affine_client::{HostKind, WorkspaceSession};
    use affine_store::{
        blob::compute_blob_key,
        workspace_db::{LOCAL_USER_ID, PageIdSource, WorkspaceDb},
    };
    use anyhow::Result;
    use blocksuite_playground_doc::{
        client_id_from_seed,
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    use super::{bundle_tests::png, *};
    use crate::{
        WorkspaceKind,
        doc_store::{PendingUpdates, SessionWriter, load_workspace},
    };

    fn page_bytes_with_blocks(
        doc_id: &str,
        title: &str,
        blocks: Vec<(&str, BlockSpec)>,
        seed: u64,
    ) -> Result<Vec<u8>> {
        let mut page = PageDocSession::new(doc_id, client_id_from_seed(seed))?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: title.to_owned(),
            },
            None,
            None,
            1,
        )?;
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            3,
        )?;
        for (idx, (id, spec)) in blocks.into_iter().enumerate() {
            page.add_block(id, spec, Some("note"), None, 10 + idx as u64)?;
        }
        Ok(page.encode_update_v1()?)
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn unhydrated_sqlite_exports_body_embedded_child_and_blobs_without_retaining_hydration()
    -> Result<()> {
        use affine_store::sqlite::{SetBlob, SqliteDocStorage};

        let dir = std::env::temp_dir().join(format!(
            "affine-desktop-lazy-export-sqlite-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let db_path = dir.join("lazy-export.affine");

        let chart = png([22, 130, 210])?;
        let spec = b"%PDF-1.4 lazy-spec".to_vec();
        let img_key = compute_blob_key(&chart);
        let att_key = compute_blob_key(&spec);

        let mut ws_db = WorkspaceDb::new("ws-lazy-exp", LOCAL_USER_ID, client_id_from_seed(901));
        ws_db.initialize_meta()?;
        ws_db.create_page(PageIdSource::Explicit("doc-parent"), "Parent", 1_000)?;
        ws_db.create_page(PageIdSource::Explicit("doc-child"), "Child", 1_001)?;
        ws_db.create_page(PageIdSource::Explicit("doc-second"), "Second", 1_002)?;

        let parent_bytes = page_bytes_with_blocks(
            "doc-parent",
            "Parent",
            vec![
                (
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Parent paragraph body".into(),
                    },
                ),
                (
                    "img1",
                    BlockSpec::Image {
                        source_id: img_key.clone(),
                        caption: "Diagram".into(),
                        width: 2.0,
                        height: 2.0,
                        xywh: None,
                    },
                ),
                (
                    "att1",
                    BlockSpec::Attachment {
                        name: "Spec.pdf".into(),
                        source_id: att_key.clone(),
                        mime_type: "application/pdf".into(),
                        size: spec.len() as i64,
                        caption: String::new(),
                        embed: false,
                    },
                ),
                (
                    "emb1",
                    BlockSpec::EmbedSyncedDoc {
                        page_id: "doc-child".into(),
                        caption: String::new(),
                    },
                ),
            ],
            902,
        )?;
        let child_bytes = page_bytes_with_blocks(
            "doc-child",
            "Child",
            vec![(
                "pc",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Embedded synced child body".into(),
                },
            )],
            903,
        )?;
        let second_bytes = page_bytes_with_blocks(
            "doc-second",
            "Second",
            vec![(
                "ps",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Second document body".into(),
                },
            )],
            904,
        )?;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let storage = SqliteDocStorage::new(db_path.to_string_lossy().into_owned());
            storage.connect().await?;
            storage.set_space_id("ws-lazy-exp").await?;
            storage
                .push_update("ws-lazy-exp", ws_db.root().encode_update_v1()?, 1_000)
                .await?;
            storage
                .push_update("doc-parent", parent_bytes, 1_001)
                .await?;
            storage.push_update("doc-child", child_bytes, 1_002).await?;
            storage
                .push_update("doc-second", second_bytes, 1_003)
                .await?;
            storage
                .set_blob(SetBlob {
                    key: img_key.clone(),
                    data: chart.clone(),
                    mime: "image/png".into(),
                })
                .await?;
            storage
                .set_blob(SetBlob {
                    key: att_key.clone(),
                    data: spec.clone(),
                    mime: "application/pdf".into(),
                })
                .await?;
            storage.checkpoint().await?;
            storage.close().await;
            anyhow::Ok(())
        })?;

        let (store, _) = DesktopDocStore::open_sqlite_file(&db_path)?;
        for id in ["doc-parent", "doc-child", "doc-second"] {
            let entry = store.get_doc(id).context("entry")?;
            assert!(!entry.is_hydrated());
            assert!(entry.snapshot.root.is_none());
        }

        let origin = "https://app.example.com";
        let bundle_zip =
            store.export_markdown_bundle(&["doc-parent", "doc-second"], origin, None)?;
        let entries: BTreeMap<_, _> = mini_zip::read(&bundle_zip)?
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        let parent_md = std::str::from_utf8(&entries["Parent.md"])?;
        let second_md = std::str::from_utf8(&entries["Second.md"])?;
        assert!(parent_md.contains("Parent paragraph body"));
        assert!(parent_md.contains("Embedded synced child body"));
        assert!(second_md.contains("Second document body"));
        assert_eq!(entries[&bundle::asset_path(&img_key, "png")], chart);
        assert_eq!(entries[&bundle::asset_path(&att_key, "pdf")], spec);

        let snap_zip = store.export_document_snapshot("doc-parent", None)?;
        let decoded = compat_bs_zip_v1::decode(&snap_zip, 2_000)?;
        assert_eq!(decoded.docs.len(), 1);
        assert_eq!(decoded.blobs[&img_key].bytes, chart);
        assert_eq!(decoded.blobs[&att_key].bytes, spec);
        let (_, snap) = decode_export_page(&decoded.docs[0].id, &decoded.docs[0].update_v1)?;
        assert!(snap.root.as_ref().unwrap().walk().any(|node| {
            matches!(&node.content, BlockContent::Paragraph { text, .. } if text.plain == "Parent paragraph body")
        }));

        let parent_entry = store.get_doc("doc-parent").context("parent")?;
        let html_file = export(
            parent_entry,
            ExportFormat::Html,
            &store,
            origin,
            "ws-lazy-exp",
            None,
        )?;
        let html = std::str::from_utf8(&html_file.bytes)?;
        assert!(html.contains("Parent paragraph body"));
        assert!(html.contains("Embedded synced child body"));
        assert!(html.contains("data:image/png;base64,"));

        let copy_md = export(
            parent_entry,
            ExportFormat::CopyMarkdown,
            &store,
            origin,
            "ws-lazy-exp",
            None,
        )?;
        let copy_text = std::str::from_utf8(&copy_md.bytes)?;
        assert!(copy_text.contains("Parent paragraph body"));
        assert!(copy_text.contains("Embedded synced child body"));
        assert!(!copy_text.contains("<figure>"));

        for id in ["doc-parent", "doc-child", "doc-second"] {
            let entry = store.get_doc(id).context("entry after export")?;
            assert!(!entry.is_hydrated(), "{id} must remain unhydrated");
            assert!(entry.snapshot.root.is_none());
        }

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn unhydrated_cloud_exports_from_connected_session_without_retaining_hydration() -> Result<()> {
        const SPACE: &str = "ws-cloud-lazy-exp";
        const NOW_MS: i64 = 1_764_800_000_000;

        let mut db = WorkspaceDb::new(SPACE, LOCAL_USER_ID, client_id_from_seed(911));
        db.initialize_meta()?;
        db.create_page(PageIdSource::Explicit("doc-parent"), "Cloud Parent", NOW_MS)?;
        db.create_page(
            PageIdSource::Explicit("doc-child"),
            "Cloud Child",
            NOW_MS + 1,
        )?;
        db.create_page(
            PageIdSource::Explicit("doc-missing"),
            "Not Loaded Yet",
            NOW_MS + 2,
        )?;
        let root_bytes = db.root().encode_update_v1()?;

        let session_db = WorkspaceDb::from_root_update_v1(
            SPACE,
            LOCAL_USER_ID,
            client_id_from_seed(912),
            &root_bytes,
            &[],
        )?;
        let mut session = WorkspaceSession::from_local_workspace_db(
            session_db,
            client_id_from_seed(912),
            HostKind::Web,
            NOW_MS,
        )?;
        let parent_bytes = page_bytes_with_blocks(
            "doc-parent",
            "Cloud Parent",
            vec![
                (
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Parent cloud body".into(),
                    },
                ),
                (
                    "emb1",
                    BlockSpec::EmbedSyncedDoc {
                        page_id: "doc-child".into(),
                        caption: String::new(),
                    },
                ),
            ],
            913,
        )?;
        let child_bytes = page_bytes_with_blocks(
            "doc-child",
            "Cloud Child",
            vec![(
                "pc",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Child cloud body".into(),
                },
            )],
            914,
        )?;
        for (id, bytes) in [("doc-parent", parent_bytes), ("doc-child", child_bytes)] {
            let mut page = PageDocSession::new(id, client_id_from_seed(915))?;
            page.apply_remote_update_v1(&bytes)?;
            session.register_loaded_doc(id.to_owned(), page);
        }

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        store.workspaces[0].id = SPACE.to_owned();
        store.workspaces[0].kind = WorkspaceKind::Cloud;
        let loaded = load_workspace(db, client_id_from_seed(916))?;
        store.directory = loaded.directory;
        store.docs = loaded.docs;
        store.folder_rows = loaded.folder_rows;
        store.reindex_all();
        store.bind_writer(SessionWriter::new(
            SPACE,
            Arc::new(Mutex::new(session)),
            PendingUpdates::default(),
            NOW_MS,
        ));

        let bundle_zip =
            store.export_markdown_bundle(&["doc-parent"], "https://app.example.com", None)?;
        let entries: BTreeMap<_, _> = mini_zip::read(&bundle_zip)?
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        let md = std::str::from_utf8(&entries["Cloud Parent.md"])?;
        assert!(md.contains("Parent cloud body"));
        assert!(md.contains("Child cloud body"));

        let snap_zip = store.export_document_snapshot("doc-parent", None)?;
        let decoded = compat_bs_zip_v1::decode(&snap_zip, NOW_MS)?;
        let (_, snap) = decode_export_page(&decoded.docs[0].id, &decoded.docs[0].update_v1)?;
        assert!(snap.root.as_ref().unwrap().walk().any(|node| {
            matches!(&node.content, BlockContent::Paragraph { text, .. } if text.plain == "Parent cloud body")
        }));

        assert!(
            store
                .export_markdown_bundle(&["doc-missing"], "https://app.example.com", None)
                .is_err()
        );
        assert!(store.export_document_snapshot("doc-missing", None).is_err());

        for id in ["doc-parent", "doc-child"] {
            assert!(!store.get_doc(id).unwrap().is_hydrated());
        }
        Ok(())
    }
}
