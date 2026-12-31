use affine_store::{directory::DocMode, workspace_db::derive_page_id_for_op};
use blocksuite_editor::directory::{
    DirectoryError, EditorDocDisplay, EditorDocId, EditorDocMode, EditorDocSummary, JournalDay,
};
use blocksuite_playground_doc::try_random_client_id;

use crate::doc_store::DesktopDocStore;

use super::{CreateRequest, DesktopDirectory, seed_store_doc};

impl DesktopDirectory {
    /// The directory port runs inside the editor update. Commit its requests when that
    /// update returns to the shell, before the source reference joins the writer queue.
    pub(in crate::editor_host) fn commit_creates(&self, store: &mut DesktopDocStore) -> bool {
        let mut catalog = self.catalog.borrow_mut();
        if catalog.pending.is_empty() {
            return false;
        }
        if catalog.readonly {
            let dropped: Vec<_> = catalog.pending.drain(..).collect();
            for request in dropped {
                catalog.docs.remove_pending(request.doc.id.as_str());
                catalog.intents.remove(&request.intent);
                if let Some((date, _)) = &request.journal
                    && catalog.journal_dates.get(date) == Some(&request.doc.id)
                {
                    catalog.journal_dates.remove(date);
                }
            }
            return false;
        }
        let mut changed = false;
        for _ in 0..catalog.pending.len() {
            let Some(request) = catalog.pending.pop_front() else {
                break;
            };
            let mode = match request.doc.mode {
                EditorDocMode::Page => DocMode::Page,
                EditorDocMode::Edgeless => DocMode::Edgeless,
            };
            let now_ms = request.doc.updated_at_ms.max(store.writer_now());
            let id = match &request.journal {
                Some((date, _)) => store.create_linked_journal_doc(
                    request.doc.title.clone(),
                    date.clone(),
                    now_ms,
                    &request.intent,
                ),
                None => store.create_linked_doc(
                    request.doc.title.clone(),
                    mode,
                    now_ms,
                    &request.intent,
                ),
            };
            if id.is_empty() {
                catalog.pending.push_back(request);
                continue;
            }
            debug_assert_eq!(id, request.doc.id.as_str());
            changed = true;
            if let Some(seed) = &request.update_v1 {
                seed_store_doc(store, &id, seed);
            }
        }
        changed
    }

    pub(super) fn create_linked_doc_inner(
        &self,
        title: &str,
        mode: EditorDocMode,
        intent_id: Option<&str>,
        journal: Option<(String, JournalDay)>,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let mut catalog = self.catalog.borrow_mut();
        if catalog.readonly {
            return Err(DirectoryError::Other("Workspace is read-only.".into()));
        }
        if let Some((date, _)) = &journal
            && let Some(id) = catalog.journal_dates.get(date)
            && let Some(doc) = catalog.docs.get(id)
        {
            return Ok(doc);
        }
        let intent = match intent_id.filter(|id| !id.is_empty()) {
            Some(id) => id.to_owned(),
            None => try_random_client_id()
                .map(|id| format!("linked-{id}"))
                .map_err(|err| DirectoryError::Other(err.to_string()))?,
        };
        if let Some((id, _)) = catalog.intents.get(&intent) {
            return catalog
                .docs
                .get(id)
                .ok_or_else(|| DirectoryError::NotFound(id.clone()));
        }
        let id = EditorDocId::new(derive_page_id_for_op(&self.workspace_id, &intent));
        if let Some(doc) = catalog.docs.get(&id) {
            catalog.intents.insert(intent, (id, false));
            return Ok(doc);
        }
        catalog.now_ms = catalog.now_ms.saturating_add(1);
        let doc = EditorDocSummary {
            id: id.clone(),
            title: title.to_owned(),
            mode,
            updated_at_ms: catalog.now_ms.max(1),
        };
        let display = EditorDocDisplay {
            mode,
            journal: journal.as_ref().map(|(_, rel)| *rel),
        };
        if let Some((date, _)) = &journal {
            catalog.journal_dates.insert(date.clone(), id.clone());
        }
        catalog.intents.insert(intent.clone(), (id.clone(), false));
        catalog.docs.insert_pending(doc.clone(), display);
        catalog.pending.push_back(CreateRequest {
            intent,
            doc: doc.clone(),
            update_v1: None,
            journal,
        });
        Ok(doc)
    }
}
