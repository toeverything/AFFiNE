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
pub(crate) use native::{choose_files, deliver};
#[cfg(target_arch = "wasm32")]
pub(crate) use web::{choose_files, deliver};

use affine_client::ClientError;
use affine_store::directory::{CreateDocId, CreateDocRequest, DocId, DocMode, WorkspaceDirectory};
use anyhow::{Context as _, Result, bail, ensure};
use blocksuite_editor::clipboard::{Slice, SliceBlock, sanitize::sanitize_slice};
use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession, try_random_client_id};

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
    let html = || document::html(entry, store, origin, workspace, images).map(String::into_bytes);
    let (suffix, _mime, bytes) = match format {
        ExportFormat::Snapshot => (
            ".bs.zip",
            "application/zip",
            store.export_document_snapshot(&entry.meta.id, images)?,
        ),
        ExportFormat::CopyMarkdown => (
            ".md",
            "text/markdown;charset=utf-8",
            document::markdown(entry, store, origin, workspace, None, None)?.into_bytes(),
        ),
        ExportFormat::Markdown => {
            let assets = std::cell::RefCell::default();
            let text = document::markdown(entry, store, origin, workspace, images, Some(&assets))?;
            let assets = assets.into_inner();
            if assets.is_empty() {
                (".md", "text/markdown;charset=utf-8", text.into_bytes())
            } else {
                let zip = bundle::encode(vec![(stem.clone(), text)], assets, images)?;
                (".zip", "application/zip", zip)
            }
        }
        // Native PNG and PDF render the editor, so they need only the file name.
        #[cfg(not(target_arch = "wasm32"))]
        ExportFormat::Pdf | ExportFormat::Png => (".html", "text/html;charset=utf-8", Vec::new()),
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
fn file_stem(title: &str) -> String {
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

impl DesktopDocStore {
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
                let entry = self.get_doc(id).context("The document is unavailable.")?;
                let text =
                    document::markdown(entry, self, origin, workspace, images, Some(&assets))?;
                Ok((file_stem(&entry.meta.title), text))
            })
            .collect::<Result<Vec<_>>>()?;
        bundle::encode(docs, assets.into_inner(), images)
    }

    /// Export a document in the active workspace as a BlockSuite ZIP snapshot.
    pub fn export_document_snapshot(
        &self,
        id: &str,
        images: Option<&playground::room_client::BlobMap>,
    ) -> Result<Vec<u8>> {
        let entry = self.get_doc(id).context("The document is unavailable.")?;
        let root = entry
            .snapshot
            .root
            .as_ref()
            .context("The document has no page.")?;
        let meta = self.directory.db().root().get_page(id)?;
        let created_at_ms = meta
            .as_ref()
            .map_or(entry.meta.updated_at_ms, |meta| meta.create_date_ms);
        let tags = meta
            .as_ref()
            .map_or(entry.meta.tags.as_slice(), |meta| meta.tags.as_slice());
        compat_bs_zip_v1::encode(
            &entry.session,
            root,
            &entry.meta.title,
            created_at_ms,
            tags,
            |key| {
                images
                    .and_then(|images| images.get(key))
                    .map(|bytes| bytes.as_ref().clone())
            },
        )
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
