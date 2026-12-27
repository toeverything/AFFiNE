//! The pages that the mounted editors show, which the store must not release.

use std::collections::{BTreeSet, HashSet, VecDeque};

use super::{Catalog, DesktopDirectory, MAX_SYNCED_DEPTH, shown_references};
use crate::{
    doc_store::DesktopDocStore,
    editor_host::{DesktopEditorHost, MountedEditor},
};

impl DesktopEditorHost {
    /// The documents of the active workspace that the mounted editors show: their own pages, and
    /// the pages whose content their embeds, cards, and surface references draw.
    pub(crate) fn shown_doc_ids(&self, store: &DesktopDocStore) -> BTreeSet<String> {
        let workspace = &store.active_workspace().id;
        let mounted = self
            .pane_editors
            .values()
            .chain(self.peek_editor.iter())
            .filter(|mounted| &mounted.workspace_id == workspace)
            .map(MountedEditor::projection_root);
        let mut shown: BTreeSet<String> = mounted.map(|root| root.doc_id.to_owned()).collect();
        if let Some(directory) = self.directories.get(workspace) {
            directory.add_drawn_docs(store, &mut shown);
        }
        shown
    }
}

impl DesktopDirectory {
    /// Add the documents whose content the pages in `shown` draw.
    fn add_drawn_docs(&self, store: &DesktopDocStore, shown: &mut BTreeSet<String>) {
        let mut catalog = self.catalog.borrow_mut();
        let Catalog {
            scanned, projected, ..
        } = &mut *catalog;
        let mut visited = HashSet::new();
        let mut pending: VecDeque<_> = shown.iter().map(|id| (id.clone(), 0)).collect();
        while let Some((id, depth)) = pending.pop_front() {
            if visited.contains(&id) {
                continue;
            }
            if let Some(references) = shown_references(scanned, store, &id) {
                if depth < MAX_SYNCED_DEPTH {
                    let synced = references.synced.iter();
                    pending.extend(synced.map(|target| (target.to_string(), depth + 1)));
                }
                shown.extend(references.vertical.iter().map(|target| target.to_string()));
            }
            shown.insert(id.clone());
            visited.insert(id);
        }
        shown.extend(projected.dependencies.keys().cloned());
        let content = projected.roots.values().flat_map(|refs| &refs.content);
        shown.extend(content.cloned());
    }
}
