//! Document export (Markdown, HTML, BlockSuite ZIP snapshot) and lazy snapshot loading.

use anyhow::{Context as _, Result, bail, ensure};
use blocksuite_playground_doc::{
    read::PageSnapshot, session::PageDocSession, try_random_client_id,
};

use super::{ExportFormat, bundle, compat_bs_zip_v1, document};
use crate::{DesktopDocMeta, DesktopDocStore, doc_store::LiveDocEntry};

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

pub(super) fn decode_export_page(id: &str, bytes: &[u8]) -> Result<(PageDocSession, PageSnapshot)> {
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

    fn with_export_doc<T>(
        &self,
        id: &str,
        export: impl FnOnce(&DesktopDocMeta, &PageDocSession, &PageSnapshot) -> Result<T>,
    ) -> Result<T> {
        let entry = self.get_doc(id).context("The document is unavailable.")?;
        if let Some(session) = entry.try_session()
            && (entry.is_hydrated() || entry.snapshot().root.is_some())
        {
            return export(&entry.meta, session, entry.snapshot());
        }
        if let Some(bytes) = self.read_export_doc_bytes(id)? {
            let (page, snapshot) = decode_export_page(id, &bytes)?;
            return export(&entry.meta, &page, &snapshot);
        }
        if self.has_readonly_sqlite_backing() || self.saves_active_workspace() {
            bail!("The document is still loading.");
        }
        if let Some(session) = entry.try_session() {
            return export(&entry.meta, session, entry.snapshot());
        }
        let temp_session = PageDocSession::new(&entry.meta.id, entry.client_id())?;
        let temp_snapshot = temp_session.read_page_snapshot_arc()?;
        export(&entry.meta, &temp_session, &temp_snapshot)
    }

    pub(super) fn with_optional_export_snapshot<T>(
        &self,
        id: &str,
        export: impl FnOnce(&PageSnapshot) -> Result<T>,
    ) -> Result<Option<T>> {
        let Some(entry) = self.get_doc(id).filter(|entry| !entry.meta.trashed) else {
            return Ok(None);
        };
        if entry.is_hydrated() || entry.snapshot().root.is_some() {
            return entry
                .snapshot()
                .root
                .is_some()
                .then(|| export(entry.snapshot()))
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
