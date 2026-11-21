//! The block index of one workspace database.
//!
//! The index is a cache that [`WorkspaceBlockIndex::reconcile`] makes equal to the database.
//! It reads the database through the read API of `SqliteDocStorage` and writes nothing to it.
//! The pages of the root document that are not in the trash and not deleted are the pages to
//! index. The clock of a page is the stamp of its content: a page whose stamp differs from the
//! indexed one is read again, also when the stamp is older, and no other page is decoded.

mod sidecar;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use affine_block_search::{BlockIndex, searchable_blocks};
use affine_store::{
    sqlite::{SqliteDocStorage, naive_utc_to_millis},
    workspace_db::root_doc::WorkspaceRootDoc,
};
use blocksuite_playground_doc::session::PageDocSession;

pub use affine_block_search::BlockIndexOptions;
pub use sidecar::{remove_sidecar, sidecar_path};

use crate::{ClientError, ClientResult, search::BlockSearchHit};

/// The stamp of a page that has no clock in the database.
const NO_CLOCK: i64 = i64::MIN;
/// The client ID of the sessions that decode a document. They never write.
const READER_CLIENT_ID: u64 = 1;
/// The most characters of a hit snippet.
const SNIPPET_CHARS: usize = 120;

fn store_error(error: impl std::fmt::Display) -> ClientError {
    ClientError::Store(error.to_string())
}

/// What one [`WorkspaceBlockIndex::reconcile`] changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reconciled {
    /// The pages that left the index.
    pub removed: usize,
    /// The pages that the call decoded and indexed again.
    pub indexed: usize,
}

pub struct WorkspaceBlockIndex {
    index: BlockIndex,
    /// The index file. `None` keeps the index in memory only.
    sidecar: Option<PathBuf>,
    /// The pages to index, as the root document of this stamp lists them.
    pages: Option<(i64, BTreeSet<String>)>,
}

impl WorkspaceBlockIndex {
    /// Open the index of `sidecar`, or an empty one when the file is absent or does not load.
    /// Without `sidecar` the index stays in memory and no file is read or written.
    pub fn open(sidecar: Option<PathBuf>, options: BlockIndexOptions) -> ClientResult<Self> {
        let loaded = sidecar
            .as_deref()
            .and_then(|path| sidecar::load(path, options));
        let index = match loaded {
            Some(index) => index,
            None => BlockIndex::new(options).map_err(store_error)?,
        };
        Ok(Self {
            index,
            sidecar,
            pages: None,
        })
    }

    pub fn index(&self) -> &BlockIndex {
        &self.index
    }

    /// Make the index equal to the database of workspace `workspace_id`.
    pub async fn reconcile(
        &mut self,
        storage: &SqliteDocStorage,
        workspace_id: &str,
    ) -> ClientResult<Reconciled> {
        let clocks: BTreeMap<String, i64> = storage
            .get_doc_clocks(None)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|clock| (clock.doc_id, naive_utc_to_millis(clock.timestamp)))
            .collect();
        let stamp_of = |doc_id: &str| clocks.get(doc_id).copied().unwrap_or(NO_CLOCK);

        // Without a readable root document or deletion list, no page leaves the index and no
        // new page enters it. The indexed pages still follow their clocks.
        let deleted = self
            .refresh_live_pages(storage, workspace_id, stamp_of(workspace_id))
            .await;
        let mut report = Reconciled::default();
        if let (Some((_, pages)), Some(deleted)) = (&self.pages, &deleted) {
            let gone: Vec<String> = self
                .index
                .stamps()
                .keys()
                .filter(|doc_id| !pages.contains(*doc_id) || deleted.contains(*doc_id))
                .cloned()
                .collect();
            for doc_id in gone {
                self.index.remove_doc(&doc_id).map_err(store_error)?;
                report.removed += 1;
            }
        }
        let changed: Vec<(String, i64)> = match (&self.pages, &deleted) {
            (Some((_, pages)), Some(deleted)) => pages
                .iter()
                .filter(|doc_id| !deleted.contains(*doc_id))
                .filter_map(|doc_id| {
                    let stamp = stamp_of(doc_id);
                    (self.index.stamps().get(doc_id) != Some(&stamp))
                        .then(|| (doc_id.clone(), stamp))
                })
                .collect(),
            _ => self
                .index
                .stamps()
                .iter()
                .filter_map(|(doc_id, indexed_stamp)| {
                    let stamp = stamp_of(doc_id);
                    (*indexed_stamp != stamp).then(|| (doc_id.clone(), stamp))
                })
                .collect(),
        };
        for (doc_id, stamp) in changed {
            let record = storage
                .get_doc_readonly(&doc_id)
                .await
                .map_err(store_error)?;
            // A page without content, or with content that does not decode, keeps a marker
            // with no block, so only a new clock reads it again.
            let blocks = record
                .and_then(|record| {
                    let mut page = PageDocSession::new(doc_id.as_str(), READER_CLIENT_ID).ok()?;
                    page.apply_remote_update_v1(&record.bin).ok()?;
                    searchable_blocks(&page).ok()
                })
                .unwrap_or_default();
            self.index
                .replace_doc(&doc_id, stamp, blocks)
                .map_err(store_error)?;
            report.indexed += 1;
        }
        Ok(report)
    }

    /// Update the cached root pages when `root_stamp` changed, and read the permanently deleted
    /// document IDs. `None` when the database does not give them.
    async fn refresh_live_pages(
        &mut self,
        storage: &SqliteDocStorage,
        workspace_id: &str,
        root_stamp: i64,
    ) -> Option<BTreeSet<String>> {
        if !matches!(&self.pages, Some((stamp, _)) if *stamp == root_stamp) {
            self.pages = None;
            let root = storage.get_doc_readonly(workspace_id).await.ok()??;
            let root =
                WorkspaceRootDoc::from_update_v1(workspace_id, READER_CLIENT_ID, &root.bin).ok()?;
            let pages = root
                .list_pages()
                .ok()?
                .into_iter()
                .filter(|page| {
                    !page.trashed
                        && page.id != workspace_id
                        && !page.id.starts_with("db$")
                        && !page.id.starts_with("userdata$")
                })
                .map(|page| page.id)
                .collect();
            self.pages = Some((root_stamp, pages));
        }
        let deleted: BTreeSet<String> = storage
            .list_permanently_deleted_doc_ids()
            .await
            .ok()?
            .into_iter()
            .collect();
        Some(deleted)
    }

    /// The best blocks for `query`.
    pub fn search(&self, query: &str) -> ClientResult<Vec<BlockSearchHit>> {
        self.index.search(query, SNIPPET_CHARS).map_err(store_error)
    }

    /// Write the index to its file when it changed since the last write. Returns whether it
    /// wrote the file.
    pub fn persist(&mut self) -> ClientResult<bool> {
        let Some(sidecar) = &self.sidecar else {
            return Ok(false);
        };
        if !self.index.has_unpersisted_changes() && sidecar.exists() {
            return Ok(false);
        }
        let (sequence, bytes) = self.index.checkpoint().map_err(store_error)?;
        sidecar::store(sidecar, &bytes).map_err(store_error)?;
        self.index.mark_persisted(sequence);
        Ok(true)
    }
}
