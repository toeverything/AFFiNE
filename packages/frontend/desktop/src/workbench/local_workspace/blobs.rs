//! Blob reads and deletes of the local store for the workspace storage settings.

use std::{collections::BTreeMap, rc::Rc, sync::Arc};

use anyhow::{Result, anyhow};

use super::{DesktopShellView, LocalBlobs, LocalWorkspaces, StoredBlobs};
use crate::editor_host::DesktopEditorHost;

impl DesktopShellView {
    /// The key and byte size of each blob that the local store keeps for `workspace_id`.
    pub(crate) fn stored_blob_metadata(&self, workspace_id: &str) -> Result<Vec<(String, u64)>> {
        match &self.local {
            Some(local) => local.workspaces.store.list_blob_metadata(workspace_id),
            None => Ok(Vec::new()),
        }
    }

    /// Whether a local store keeps the blobs of the local workspaces.
    pub(crate) fn has_local_store(&self) -> bool {
        self.local.is_some()
    }

    /// The bound local workspace handle, when the host attached local persistence.
    pub(crate) fn bound_local_workspaces(&self) -> Option<Rc<LocalWorkspaces>> {
        self.local.as_ref().map(|local| local.workspaces.clone())
    }

    /// Delete the blob `key` of `workspace_id` for good, from the local store and the shell.
    /// When the store cannot delete it, the shell keeps its writes of the blob.
    pub(crate) fn delete_stored_blob(&mut self, workspace_id: &str, key: &str) -> Result<()> {
        let local = self
            .local
            .as_ref()
            .ok_or_else(|| anyhow!("This workspace has no local storage"))?;
        local.workspaces.store.delete_blob(workspace_id, key)?;
        if let Some(session) = local.workspaces.sessions.borrow().get(workspace_id) {
            let mut blobs = session.blobs.borrow_mut();
            blobs.pending.remove(key);
            blobs.submitted.remove(key);
        }
        self.editor_host.remove_workspace_blob(workspace_id, key);
        Ok(())
    }
}

/// Apply the blob changes that other windows stored. New bytes go to the editors. A deleted
/// blob leaves the editors and the writes of this window, unless this window writes it again.
pub(super) fn apply_stored_blobs(
    editor_host: &mut DesktopEditorHost,
    workspace: &str,
    state: &mut LocalBlobs,
    blobs: BTreeMap<String, Option<Arc<Vec<u8>>>>,
) {
    let mut written = StoredBlobs::new();
    for (id, bytes) in blobs {
        if state.pending.contains_key(&id) {
            continue;
        }
        match bytes {
            Some(bytes) => {
                state.submitted.insert(id.clone(), Arc::downgrade(&bytes));
                written.insert(id, bytes);
            }
            None => {
                state.submitted.remove(&id);
                editor_host.remove_workspace_blob(workspace, &id);
            }
        }
    }
    editor_host.seed_workspace_blobs(workspace, &written);
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState,
        editor_host::tests::open_test_shell,
        workbench::{LocalDocStore, StoredWorkspaces},
    };

    const NOW: i64 = 1_764_400_000_000;

    /// A store that deletes a blob only while `deletes` is on.
    #[derive(Default)]
    struct DeleteStore {
        deletes: Cell<bool>,
    }

    impl LocalDocStore for DeleteStore {
        fn push_update(&self, _workspace_id: &str, _doc_id: &str, _update: Vec<u8>) {}
        fn delete_doc(&self, _workspace_id: &str, _doc_id: &str) {}
        fn set_route(&self, _workspace_id: &str, _doc_id: Option<&str>) {}
        fn delete_blob(&self, _workspace_id: &str, _blob_id: &str) -> Result<()> {
            if self.deletes.get() {
                Ok(())
            } else {
                Err(anyhow!("The disk is full"))
            }
        }
    }

    #[test]
    fn a_failed_store_delete_keeps_the_blob_writes_and_a_done_delete_forgets_them() {
        let (state, sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-08",
            NOW,
        )
        .unwrap();
        let workspace = state.store.active_workspace().id.clone();
        let (_platform, app, handle, _window) = open_test_shell(state, 800, 600);
        let store = Rc::new(DeleteStore::default());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let workspaces = view.bind_local_workspaces(sessions, store.clone(), NOW, cx);
                    let tracked = || {
                        let sessions = workspaces.sessions.borrow();
                        let blobs = sessions[&workspace].blobs.borrow();
                        (
                            blobs.pending.contains_key("key"),
                            blobs.submitted.contains_key("key"),
                        )
                    };
                    {
                        let sessions = workspaces.sessions.borrow();
                        let mut blobs = sessions[&workspace].blobs.borrow_mut();
                        let bytes = Arc::new(b"bytes".to_vec());
                        blobs.submitted.insert("key".into(), Arc::downgrade(&bytes));
                        blobs.pending.insert("key".into(), bytes);
                    }
                    for (deletes, result_ok, after) in
                        [(false, false, (true, true)), (true, true, (false, false))]
                    {
                        store.deletes.set(deletes);
                        assert_eq!(
                            view.delete_stored_blob(&workspace, "key").is_ok(),
                            result_ok
                        );
                        assert_eq!(tracked(), after);
                    }
                })
                .unwrap();
        });
    }
}
