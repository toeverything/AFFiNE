use std::collections::{BTreeSet, HashSet};

use affine_store::{
    error::StoreError,
    sqlite::DocClock,
    workspace_db::{PendingDocUpdate, WorkspaceRootDoc},
};
use blocksuite_playground_doc::session::PageDocSession;

use crate::{
    ClientError, ClientResult,
    search::{BlockSearchHit, searchable_blocks},
};

use super::SqliteWorkspaceStore;

#[derive(Default)]
pub(super) struct BlockIndex {
    ready: bool,
    caught_up: bool,
    root_changed: bool,
    visible: HashSet<String>,
    pending: BTreeSet<String>,
}

impl BlockIndex {
    pub(super) fn queue<'a>(
        &mut self,
        workspace_id: &str,
        doc_ids: impl IntoIterator<Item = &'a str>,
    ) {
        for id in doc_ids {
            if id == workspace_id {
                self.root_changed = true;
            } else {
                self.pending.insert(id.to_owned());
            }
        }
    }
}

impl SqliteWorkspaceStore {
    /// Persist a batch of pending CRDT updates in one `BEGIN IMMEDIATE` WAL transaction.
    pub async fn persist_pending_updates(
        &self,
        updates: &[PendingDocUpdate],
        peer: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<usize> {
        let mut index = self.block_index.lock().await;
        index.queue(
            &self.space_id,
            updates.iter().map(|update| update.doc_id.as_str()),
        );
        let committed = self
            .storage
            .push_updates_batch(updates, peer, now_ms)
            .await?;
        if !committed.is_empty() {
            let _ = self.refresh_block_index(&mut index, false).await;
        }
        Ok(committed.len())
    }

    /// Persist a single incremental CRDT update for `doc_id`.
    pub async fn persist_doc_update(
        &self,
        doc_id: &str,
        update_v1: &[u8],
        now_ms: i64,
    ) -> ClientResult<()> {
        let mut index = self.block_index.lock().await;
        index.queue(&self.space_id, [doc_id]);
        self.storage.push_update(doc_id, update_v1, now_ms).await?;
        let _ = self.refresh_block_index(&mut index, false).await;
        Ok(())
    }

    pub async fn search_blocks(
        &self,
        query: &str,
        limit: u32,
    ) -> ClientResult<Vec<BlockSearchHit>> {
        if self.storage.is_read_only() || query.trim().is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let mut index = self.block_index.lock().await;
        self.refresh_block_index(&mut index, true).await?;
        Ok(self.storage.search_blocks(query, limit).await?)
    }

    pub(super) async fn refresh_block_index(
        &self,
        index: &mut BlockIndex,
        catch_up: bool,
    ) -> ClientResult<()> {
        if self.storage.is_read_only() {
            return Ok(());
        }
        if !index.ready {
            self.storage.prepare_block_search().await?;
        }
        if !index.ready || index.root_changed {
            let visible: HashSet<_> = match self.storage.get_doc_readonly(&self.space_id).await? {
                Some(root) => WorkspaceRootDoc::from_update_v1(&self.space_id, 1, &root.bin)?
                    .list_pages()?
                    .into_iter()
                    .filter(|page| !page.trashed)
                    .map(|page| page.id)
                    .collect(),
                None => HashSet::new(),
            };
            if index.ready {
                index
                    .pending
                    .extend(visible.symmetric_difference(&index.visible).cloned());
            } else if index.root_changed {
                index.pending.extend(
                    self.storage
                        .indexed_block_search_docs()
                        .await?
                        .into_iter()
                        .filter(|id| !visible.contains(id)),
                );
            }
            index.visible = visible;
            index.ready = true;
            index.root_changed = false;
        }

        if catch_up && !index.caught_up {
            index.pending.extend(
                self.storage
                    .pending_block_search_docs()
                    .await?
                    .into_iter()
                    .filter(|id| index.visible.contains(id)),
            );
            index.pending.extend(
                self.storage
                    .indexed_block_search_docs()
                    .await?
                    .into_iter()
                    .filter(|id| !index.visible.contains(id)),
            );
            index.caught_up = true;
        }

        while let Some(doc_id) = index.pending.first() {
            let record = if index.visible.contains(doc_id) {
                match self.storage.get_doc_readonly(doc_id).await {
                    Ok(record) => record,
                    Err(StoreError::InvalidBinary(_) | StoreError::YOcto(_)) => None,
                    Err(error) => return Err(error.into()),
                }
            } else {
                None
            };
            if let Some(record) = record {
                let mut page = PageDocSession::new(doc_id, 1)
                    .map_err(|error| ClientError::Store(error.to_string()))?;
                let blocks = if record.bin.is_empty()
                    || record.bin == [0, 0]
                    || page.apply_remote_update_v1(&record.bin).is_err()
                {
                    Vec::new()
                } else {
                    searchable_blocks(&page).unwrap_or_default()
                };
                let replaced = self
                    .storage
                    .replace_block_search_doc(
                        &DocClock {
                            doc_id: record.doc_id,
                            timestamp: record.timestamp,
                        },
                        &blocks,
                    )
                    .await?;
                if !replaced {
                    break;
                }
            } else {
                self.storage.remove_block_search_doc(doc_id).await?;
            }
            index.pending.pop_first();
        }
        Ok(())
    }
}
