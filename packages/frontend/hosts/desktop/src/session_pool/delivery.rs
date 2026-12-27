use std::{collections::BTreeMap, rc::Rc};

use affine_desktop::{DesktopShellView, DesktopWorkspace, LocalDocStore, WorkspaceKind};
use serde_json::Value;
use ui::App;

use super::{Shared, WorkspaceSessionPool};
use crate::local_host::Change;

impl WorkspaceSessionPool {
    pub(super) fn publish(&self, from: Option<u64>, workspace: &str, change: Change) {
        if let Change::DeletedDoc(id) = &change {
            self.deleted_docs
                .borrow_mut()
                .entry(workspace.to_owned())
                .or_default()
                .insert(id.clone());
        }
        self.outbox.borrow_mut().push_back(Shared {
            from,
            workspace: workspace.into(),
            change,
        });
        if let Some(wake) = &*self.wake.borrow() {
            wake();
        }
    }

    pub(super) fn drain_outbox(&self) {
        let changes = self.outbox.take();
        if changes.is_empty() {
            return;
        }
        self.delivery_pending.set(true);
        let windows = self.windows.borrow();
        for Shared {
            from,
            workspace,
            change,
        } in changes
        {
            if matches!(change, Change::Registry) {
                self.registry_dirty.set(true);
                continue;
            }
            if self.store.is_deleted(&workspace) || self.store.is_quarantined(&workspace) {
                continue;
            }
            if let Change::Blob(id) | Change::DeletedBlob(id) = &change {
                self.blobs
                    .borrow_mut()
                    .remove(&(workspace.clone(), id.clone()));
            }
            if matches!(&change, Change::Doc(id) if id == &workspace) {
                self.registry_dirty.set(true);
                self.profile_roots.borrow_mut().insert(workspace.clone());
            }
            for window in windows.iter().filter(|window| from != Some(window.id)) {
                let mut dirty = window.store.dirty.borrow_mut();
                let dirty = dirty.entry(workspace.clone()).or_default();
                match &change {
                    Change::Doc(id) => {
                        dirty.docs.insert(id.clone(), false);
                    }
                    Change::DeletedDoc(id) => {
                        dirty.docs.insert(id.clone(), true);
                    }
                    Change::Blob(id) => {
                        dirty.blobs.insert(id.clone(), false);
                    }
                    Change::DeletedBlob(id) => {
                        dirty.blobs.insert(id.clone(), true);
                    }
                    Change::Registry => {}
                }
            }
        }
    }

    /// Refresh the registry and active workspaces after a committed change.
    pub fn deliver(self: &Rc<Self>, cx: &mut App) {
        self.attach_archive_ports(cx);
        self.drain_outbox();
        if !self.delivery_pending.replace(false) {
            return;
        }
        let windows = self.windows.borrow().clone();
        let registry = self
            .registry_dirty
            .replace(false)
            .then(|| self.store.registry(false).ok())
            .flatten();
        let mut new_workspaces = BTreeMap::new();
        let profiles = crate::cloud::read_committed_local_profile_roots(
            &self.store,
            self.profile_roots.take(),
        );
        for window in &*windows {
            let _ = window.shell.update(cx, |shell, cx| {
                if let Some(entries) = &registry {
                    self.sync_registry(shell, entries, &mut new_workspaces, cx);
                    *window.store.registry.borrow_mut() = entries.clone();
                    window
                        .store
                        .dirty
                        .borrow_mut()
                        .retain(|id, _| !self.store.is_deleted(id));
                    cx.notify();
                }
                shell.refresh_stored_workspace(cx);
                shell.refresh_inactive_workspace_avatar_roots(&profiles, cx);
            });
        }
    }

    fn sync_registry(
        &self,
        shell: &mut DesktopShellView,
        entries: &[Value],
        new_workspaces: &mut BTreeMap<String, affine_desktop::StoredDocs>,
        cx: &mut ui::Context<DesktopShellView>,
    ) {
        for entry in entries {
            let (Some(id), Some(name)) = (entry["id"].as_str(), entry["name"].as_str()) else {
                continue;
            };
            if self.store.is_deleted(id) || self.store.is_quarantined(id) {
                continue;
            }
            if shell.rename_stored_workspace(id, name, cx) {
                continue;
            }
            if !self.store.allows(id) {
                continue;
            }
            let docs = new_workspaces
                .entry(id.to_owned())
                .or_insert_with(|| self.store.read_workspace(id).unwrap_or_default());
            if !docs.contains_key(id) {
                continue;
            }
            let blobs = self.store.load_blobs(id);
            let workspace = DesktopWorkspace {
                id: id.into(),
                name: name.into(),
                kind: WorkspaceKind::Local,
            };
            if let Err(error) =
                shell.append_local_workspace(workspace, docs, &blobs, (self.clock)(), cx)
            {
                eprintln!("AFFiNE could not show workspace `{id}`: {error:#}");
            }
        }
        let deleted: Vec<_> = shell
            .state
            .store
            .workspaces
            .iter()
            .filter(|workspace| self.store.is_deleted(&workspace.id))
            .map(|workspace| workspace.id.clone())
            .collect();
        for id in deleted {
            shell.revoke_stored_workspace(&id, cx);
        }
    }

    /// The number of committed changes that wait for distribution.
    pub fn undelivered(&self) -> usize {
        self.outbox.borrow().len()
    }
}
