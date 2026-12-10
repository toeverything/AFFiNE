use std::{collections::HashMap, rc::Rc, sync::Arc};

#[cfg(not(target_arch = "wasm32"))]
use std::collections::BTreeMap;

use ui::Context;

use super::DesktopEditorHost;
use crate::{
    doc_store::DesktopDocStore,
    workbench::{DesktopShellView, LocalWorkspaces, StoredBlobs},
};

type BlobEntry = (String, Arc<Vec<u8>>);

#[derive(Default)]
pub(super) struct BlobEntries {
    // Revisions increase even when an entry is removed.
    ordered: Vec<(usize, Option<BlobEntry>)>,
    live: usize,
}

impl BlobEntries {
    fn get(&self, revision: usize) -> Option<&BlobEntry> {
        let index = self
            .ordered
            .binary_search_by_key(&revision, |(key, _)| *key)
            .ok()?;
        self.ordered[index].1.as_ref()
    }

    fn push(&mut self, revision: usize, entry: BlobEntry) {
        self.ordered.push((revision, Some(entry)));
        self.live += 1;
    }

    fn remove(&mut self, revision: usize) {
        let Ok(index) = self
            .ordered
            .binary_search_by_key(&revision, |(key, _)| *key)
        else {
            return;
        };
        self.ordered[index].1 = None;
        self.live -= 1;
        // Keep at most one empty slot per live entry without moving the tail on each removal.
        let live = self.len();
        if self.ordered.len() - live > live {
            self.ordered.retain(|(_, entry)| entry.is_some());
        }
    }

    pub(super) fn len(&self) -> usize {
        self.live
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &BlobEntry> {
        self.ordered.iter().filter_map(|(_, entry)| entry.as_ref())
    }

    fn changes_since(&self, revision: usize) -> impl Iterator<Item = &BlobEntry> {
        let start = self.ordered.partition_point(|(key, _)| *key <= revision);
        self.ordered[start..]
            .iter()
            .filter_map(|(_, entry)| entry.as_ref())
    }
}

#[derive(Default)]
pub(super) struct WorkspaceBlobs {
    pub(super) revision: usize,
    // Keep one buffer per source and index it by its most recent change.
    pub(super) entries: BlobEntries,
    sources: HashMap<String, usize>,
}

impl WorkspaceBlobs {
    fn get(&self, source: &str) -> Option<&Arc<Vec<u8>>> {
        let revision = self.sources.get(source)?;
        self.entries.get(*revision).map(|(_, bytes)| bytes)
    }

    fn put(&mut self, source: String, bytes: Arc<Vec<u8>>) {
        self.revision += 1;
        if let Some(previous) = self.sources.insert(source.clone(), self.revision) {
            self.entries.remove(previous);
        }
        self.entries.push(self.revision, (source, bytes));
    }
}

impl DesktopEditorHost {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn workspace_blobs_snapshot(&self, workspace_id: &str) -> BTreeMap<String, Vec<u8>> {
        self.workspace_blobs
            .get(workspace_id)
            .map(|blobs| {
                blobs
                    .entries
                    .values()
                    .map(|(source, bytes)| (source.clone(), bytes.as_ref().clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A number that changes whenever the editor blobs of `workspace_id` change.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn workspace_blob_revision(&self, workspace_id: &str) -> usize {
        self.workspace_blobs
            .get(workspace_id)
            .map_or(0, |blobs| blobs.revision)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn workspace_blob_stats(&self, workspace_id: &str) -> (usize, usize) {
        self.workspace_blobs
            .get(workspace_id)
            .map_or((0, 0), |blobs| {
                (
                    blobs.entries.len(),
                    blobs.entries.values().map(|(_, bytes)| bytes.len()).sum(),
                )
            })
    }

    /// The source and size of each blob that the editors of `workspace_id` hold.
    pub fn workspace_blob_sizes(&self, workspace_id: &str) -> Vec<(String, usize)> {
        self.workspace_blobs
            .get(workspace_id)
            .map(|blobs| {
                blobs
                    .entries
                    .values()
                    .map(|(source, bytes)| (source.clone(), bytes.len()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn remove_workspace_blob(&mut self, workspace_id: &str, source: &str) {
        if let Some(blobs) = self.workspace_blobs.get_mut(workspace_id)
            && let Some(revision) = blobs.sources.remove(source)
        {
            blobs.entries.remove(revision);
            blobs.revision += 1;
        }
    }

    pub(crate) fn clear_workspace_blobs(&mut self, workspace_id: &str) {
        self.workspace_blobs.remove(workspace_id);
    }

    pub(crate) fn seed_workspace_blobs(&mut self, workspace_id: &str, blobs: &StoredBlobs) {
        if blobs.is_empty() {
            return;
        }
        let cache = self
            .workspace_blobs
            .entry(workspace_id.to_owned())
            .or_default();
        for (source, bytes) in blobs {
            cache.put(source.clone(), bytes.clone());
        }
    }

    pub(crate) fn bind_local_media(
        &mut self,
        workspaces: &Rc<LocalWorkspaces>,
        cx: &mut Context<DesktopShellView>,
    ) {
        self.local_workspaces = Rc::downgrade(workspaces);
        self.broadcast_blobs(cx);
    }

    pub(crate) fn sync_blobs(
        &mut self,
        store: &DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> bool {
        if !self.workspace_blobs.is_empty() {
            self.workspace_blobs
                .retain(|id, _| store.workspaces.iter().any(|workspace| &workspace.id == id));
        }

        let mut changes = Vec::new();
        for mounted in self
            .pane_editors
            .values_mut()
            .chain(self.peek_editor.iter_mut())
        {
            if !store
                .workspaces
                .iter()
                .any(|workspace| workspace.id == mounted.workspace_id)
            {
                mounted.blob_cursor = 0;
                mounted.seen_blob_seq = 0;
                mounted.resync_all_blobs = true;
                continue;
            }
            let workspace_id = mounted.workspace_id.as_str();
            let blobs = &mounted.entity.read(cx).document().blobs;
            if !mounted.resync_all_blobs && blobs.last_seq() == mounted.seen_blob_seq {
                continue;
            }
            if mounted.resync_all_blobs {
                changes.extend(
                    blobs
                        .iter()
                        .map(|(source, bytes)| (0, workspace_id, source.clone(), bytes.clone())),
                );
                mounted.resync_all_blobs = false;
            } else {
                changes.extend(blobs.changes_since(mounted.seen_blob_seq).map(
                    |(seq, source, bytes)| (seq, workspace_id, source.to_owned(), bytes.clone()),
                ));
            }
            mounted.seen_blob_seq = blobs.last_seq();
        }
        if changes.is_empty() {
            return self.broadcast_blobs(cx);
        }

        changes.sort_by_key(|(seq, ..)| *seq);
        let local = self.local_workspaces.upgrade();
        for (_, workspace, source, bytes) in changes {
            let blobs = self
                .workspace_blobs
                .entry(workspace.to_owned())
                .or_default();
            if blobs
                .get(&source)
                .is_some_and(|current| Arc::ptr_eq(current, &bytes))
            {
                continue;
            }
            if let Some(local) = &local {
                local.record_blob(workspace, source.clone(), bytes.clone());
            }
            blobs.put(source, bytes);
        }
        self.broadcast_blobs(cx)
    }

    fn broadcast_blobs(&mut self, cx: &mut Context<DesktopShellView>) -> bool {
        let mut changed = false;
        for mounted in self
            .pane_editors
            .values_mut()
            .chain(self.peek_editor.iter_mut())
        {
            let Some(blobs) = self.workspace_blobs.get(&mounted.workspace_id) else {
                continue;
            };
            if mounted.blob_cursor == blobs.revision {
                continue;
            }
            let doc = mounted.entity.read(cx).document();
            let updates: Vec<_> = blobs
                .entries
                .changes_since(mounted.blob_cursor)
                .filter(|(source, bytes)| {
                    doc.blobs
                        .get(source)
                        .is_none_or(|current| !Arc::ptr_eq(current, bytes))
                })
                .cloned()
                .collect();
            mounted.blob_cursor = blobs.revision;
            if !updates.is_empty() {
                mounted.entity.update(cx, |view, cx| {
                    view.edit_document(cx, |doc| doc.blobs.extend_synced(updates));
                });
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_changes_keep_revision_order_across_replacements_and_compaction() {
        let mut blobs = WorkspaceBlobs::default();
        for (source, byte) in [("a", 1), ("b", 2), ("c", 3), ("a", 4), ("b", 5)] {
            blobs.put(source.into(), Arc::new(vec![byte]));
        }
        let revision = blobs.sources.remove("c").unwrap();
        blobs.entries.remove(revision);
        blobs.revision += 1;

        assert_eq!(blobs.entries.ordered.len(), 2);
        assert_eq!(blobs.entries.len(), 2);
        assert!(blobs.get("c").is_none());
        assert_eq!(blobs.get("a").unwrap().as_slice(), &[4]);
        assert_eq!(blobs.get("b").unwrap().as_slice(), &[5]);
        for (cursor, expected) in [(0, &["a", "b"][..]), (4, &["b"][..]), (5, &[][..])] {
            let sources: Vec<_> = blobs
                .entries
                .changes_since(cursor)
                .map(|(source, _)| source.as_str())
                .collect();
            assert_eq!(sources, expected);
        }
    }
}
