use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Weak,
    sync::{Arc, Weak as WeakBytes},
};

use affine_desktop::{LOCAL_REGISTRY_WORKSPACE_ID, LocalDocStore, StoredBlobReader, StoredDocs};
use anyhow::Result;
use serde_json::Value;

use super::{DirtyWorkspace, StoredBlobs, WorkspaceSessionPool};
use crate::{local_host::Change, search::local_db};

/// The [`LocalDocStore`] of one window: the shared store, and the updates for the others.
pub(crate) struct WindowStore {
    pub(super) pool: Weak<WorkspaceSessionPool>,
    pub(super) window: u64,
    pub(super) dirty: RefCell<BTreeMap<String, DirtyWorkspace>>,
    pub(super) registry: RefCell<Vec<Value>>,
}

impl WindowStore {
    pub(super) fn remember_registry_entry(&self, entry: Value) {
        let mut baseline = self.registry.borrow_mut();
        baseline.retain(|saved| saved["id"] != entry["id"]);
        baseline.push(entry);
    }

    /// Run `act` on the pool unless the app closed it or the user deleted `workspace`.
    fn live<R: Default>(&self, workspace: &str, act: impl FnOnce(&WorkspaceSessionPool) -> R) -> R {
        match self.pool.upgrade() {
            Some(pool) if !pool.store.is_deleted(workspace) => act(&pool),
            _ => R::default(),
        }
    }
}

impl LocalDocStore for WindowStore {
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
        self.live(workspace_id, |pool| {
            if workspace_id == LOCAL_REGISTRY_WORKSPACE_ID {
                if let Ok(incoming) = serde_json::from_slice::<Vec<Value>>(&update) {
                    let previous = self.registry.replace(incoming.clone());
                    pool.store
                        .merge_window_registry(doc_id, incoming, &previous);
                }
                return;
            }
            if !pool
                .deleted_docs
                .borrow()
                .get(workspace_id)
                .is_some_and(|docs| docs.contains(doc_id))
            {
                pool.store
                    .write_doc(Some(self.window), workspace_id, doc_id, Some(update));
            }
        });
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        self.live(workspace_id, |pool| {
            pool.store
                .write_doc(Some(self.window), workspace_id, doc_id, None)
        });
    }

    fn has_stored_workspace(&self, workspace: &str) -> bool {
        self.live(workspace, |pool| {
            pool.store.allows(workspace) && !pool.store.is_quarantined(workspace)
        })
    }

    fn load_stored_workspace(
        &self,
        workspace: &str,
    ) -> Option<(String, StoredDocs, StoredBlobs, i64)> {
        self.live(workspace, |pool| {
            pool.drain_outbox();
            let entry = pool.store.registered_workspace_entry(workspace)?;
            let name = entry["name"].as_str()?.to_owned();
            let docs = pool.store.read_workspace(workspace).ok()?;
            if !docs.contains_key(workspace) {
                return None;
            }
            let blobs = pool.store.blobs(workspace);
            self.dirty.borrow_mut().remove(workspace);
            self.remember_registry_entry(entry);
            Some((name, docs, blobs, (pool.clock)()))
        })
    }

    fn take_stored_changes(
        &self,
        workspace: &str,
        docs: &mut BTreeMap<String, Option<Vec<u8>>>,
        blobs: &mut BTreeMap<String, Option<Arc<Vec<u8>>>>,
    ) {
        self.live(workspace, |pool| {
            pool.drain_outbox();
            let Some(mut dirty) = self.dirty.borrow_mut().remove(workspace) else {
                return;
            };
            dirty.docs.retain(|id, deleted| {
                if *deleted {
                    docs.insert(id.clone(), None);
                    return false;
                }
                match pool.store.read_doc(workspace, id) {
                    Ok(Some(update)) => {
                        docs.insert(id.clone(), Some(update));
                        false
                    }
                    Ok(None) => false,
                    Err(error) => {
                        eprintln!("AFFiNE could not read document `{id}`: {error:#}");
                        true
                    }
                }
            });
            dirty.blobs.retain(|id, deleted| {
                if *deleted {
                    blobs.insert(id.clone(), None);
                    return false;
                }
                let key = (workspace.to_owned(), id.clone());
                let cached = pool.blobs.borrow().get(&key).and_then(WeakBytes::upgrade);
                match cached.map_or_else(
                    || pool.store.read_blob(workspace, id),
                    |bytes| Ok(Some(bytes)),
                ) {
                    Ok(Some(bytes)) => {
                        pool.blobs.borrow_mut().insert(key, Arc::downgrade(&bytes));
                        blobs.insert(id.clone(), Some(bytes));
                        false
                    }
                    Ok(None) => false,
                    Err(error) => {
                        eprintln!("AFFiNE could not read blob `{id}`: {error:#}");
                        true
                    }
                }
            });
            if !dirty.docs.is_empty() || !dirty.blobs.is_empty() {
                self.dirty.borrow_mut().insert(workspace.to_owned(), dirty);
            }
        });
    }

    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
        self.live(workspace_id, |pool| {
            pool.store.set_route(workspace_id, doc_id)
        });
    }

    fn load_blobs(&self, workspace_id: &str) -> BTreeMap<String, Arc<Vec<u8>>> {
        self.live(workspace_id, |pool| pool.store.blobs(workspace_id))
    }

    fn blob_reader(&self, workspace_id: &str) -> Option<StoredBlobReader> {
        self.live(workspace_id, |pool| pool.store.blob_reader(workspace_id))
    }

    /// A deleted workspace takes the blob as written, so the shell does not wait for it.
    fn put_blob(&self, workspace_id: &str, blob_id: &str, bytes: &[u8]) -> Result<()> {
        self.live(workspace_id, |pool| {
            Some(
                pool.store
                    .write_blob(workspace_id, blob_id, bytes)
                    .map(|()| {
                        pool.publish(
                            Some(self.window),
                            workspace_id,
                            Change::Blob(blob_id.to_owned()),
                        );
                    }),
            )
        })
        .unwrap_or(Ok(()))
    }

    fn list_blob_metadata(&self, workspace_id: &str) -> Result<Vec<(String, u64)>> {
        self.live(workspace_id, |pool| {
            Some(pool.store.blobs_meta(workspace_id))
        })
        .unwrap_or_else(|| Ok(Vec::new()))
    }

    fn delete_blob(&self, workspace_id: &str, blob_id: &str) -> Result<()> {
        self.live(workspace_id, |pool| {
            Some(pool.store.delete_blob(workspace_id, blob_id).map(|()| {
                let change = Change::DeletedBlob(blob_id.to_owned());
                pool.publish(Some(self.window), workspace_id, change);
            }))
        })
        .unwrap_or_else(|| Err(anyhow::anyhow!("The workspace is deleted")))
    }

    fn set_tabs(&self, workspace_id: &str, tabs: &str) {
        self.live(workspace_id, |pool| pool.store.set_tabs(workspace_id, tabs));
    }

    fn tabs(&self, workspace_id: &str) -> Option<String> {
        self.live(workspace_id, |pool| pool.store.tabs(workspace_id))
    }

    fn set_explorer_prefs(&self, workspace_id: &str, prefs: &str) {
        self.live(workspace_id, |pool| {
            pool.store.set_explorer_prefs(workspace_id, prefs);
        });
    }

    fn explorer_prefs(&self, workspace_id: &str) -> Option<String> {
        self.live(workspace_id, |pool| pool.store.explorer_prefs(workspace_id))
    }

    fn clear_workspace_blobs(&self, workspace_id: &str) {
        self.live(workspace_id, |pool| {
            if pool.store.is_quarantined(workspace_id) {
                return;
            }
            if let Some(db) = local_db(pool.store.data_dir(), workspace_id) {
                pool.search.discard(&db);
            }
            pool.store.clear_workspace_blobs(workspace_id);
            pool.blobs
                .borrow_mut()
                .retain(|(workspace, _), _| workspace != workspace_id);
            pool.deleted_docs.borrow_mut().remove(workspace_id);
            pool.publish(None, LOCAL_REGISTRY_WORKSPACE_ID, Change::Registry);
        });
    }
}
