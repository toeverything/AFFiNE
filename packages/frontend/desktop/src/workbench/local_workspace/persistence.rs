//! Saves of the local workspaces to their store, changes from other windows, and the
//! explorer preferences of the local and connected workspaces.

use std::{collections::BTreeMap, rc::Rc};

use ui::{Context, Entity};

use super::{DesktopShellView, SavedTabs, blobs::apply_stored_blobs, registry};
use crate::{
    DesktopWorkspace,
    doc_store::{ExplorerPrefsStore, WorkspaceKind},
};

impl DesktopShellView {
    /// Open a committed local workspace that the shell has not received yet.
    pub fn ensure_stored_workspace(&mut self, id: &str) -> bool {
        if self
            .state
            .store
            .workspaces
            .iter()
            .any(|workspace| workspace.id == id)
        {
            return true;
        }
        let Some((name, docs, blobs, now_ms)) = self
            .local
            .as_ref()
            .and_then(|local| local.workspaces.store.load_stored_workspace(id))
        else {
            return false;
        };
        let workspace = DesktopWorkspace {
            id: id.to_owned(),
            name,
            kind: WorkspaceKind::Local,
        };
        self.append_local_workspace_inner(workspace, &docs, &blobs, now_ms)
            .is_ok()
    }

    /// Apply changes from other windows before reading or editing the active workspace.
    pub fn apply_active_stored_changes(&mut self) -> bool {
        let Some(local) = &self.local else {
            return false;
        };
        let store = &mut self.state.store;
        let workspace = store.active_workspace().id.clone();
        let sessions = local.workspaces.sessions.borrow();
        let Some(local_session) = sessions.get(&workspace) else {
            return false;
        };
        let mut docs = BTreeMap::new();
        let mut blobs = BTreeMap::new();
        local
            .workspaces
            .store
            .take_stored_changes(&workspace, &mut docs, &mut blobs);
        let blobs_changed = !blobs.is_empty();
        let mut state = local_session.blobs.borrow_mut();
        apply_stored_blobs(&mut self.editor_host, &workspace, &mut state, blobs);
        drop(state);
        let changed = !docs.is_empty()
            && store.merge_stored_workspace(
                &mut local_session
                    .session
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()),
                docs,
                &mut local_session.deleted_elsewhere.borrow_mut(),
            );
        drop(sessions);
        if changed {
            self.state.reconcile_doc_routes();
        }
        changed || blobs_changed
    }

    /// Show committed updates from other windows in the active workspace.
    pub fn refresh_stored_workspace(&mut self, cx: &mut Context<Self>) {
        if self.apply_active_stored_changes() {
            self.sync_editors(cx);
            cx.notify();
        }
    }

    /// Show the name from the local registry when the shell already has the workspace.
    pub fn rename_stored_workspace(
        &mut self,
        id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(workspace) = self
            .state
            .store
            .workspaces
            .iter_mut()
            .find(|workspace| workspace.id == id)
        else {
            return false;
        };
        if workspace.kind == WorkspaceKind::Local && workspace.name != name {
            workspace.name = name.to_owned();
            cx.notify();
        }
        true
    }

    /// Remove the local writer and leave the workspace when another window deletes it.
    pub fn revoke_stored_workspace(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(index) = self
            .state
            .store
            .workspaces
            .iter()
            .position(|workspace| workspace.id == id)
        else {
            return;
        };
        if !self.forget_stored_local_session(id) {
            return;
        }
        if self.state.store.active_workspace_idx == index {
            let Some(next) = self
                .state
                .store
                .workspaces
                .iter()
                .position(|workspace| workspace.id != id)
            else {
                self.state.store.set_workspace_frozen(Some(id.to_owned()));
                cx.notify();
                return;
            };
            self.state.switch_workspace(next);
            if self.state.store.active_workspace_idx == index {
                self.state.store.set_workspace_frozen(Some(id.to_owned()));
                cx.notify();
                return;
            }
            self.apply_active_stored_changes();
        }
        self.state.parked_layouts.remove(id);
        let store = &mut self.state.store;
        store.workspaces.remove(index);
        store.workspace_buckets = std::mem::take(&mut store.workspace_buckets)
            .into_iter()
            .filter_map(|(key, bucket)| {
                (key != index).then_some((key - usize::from(key > index), bucket))
            })
            .collect();
        store.active_workspace_idx -= usize::from(store.active_workspace_idx > index);
        store.folders_changed();
        self.sync_editors(cx);
        cx.notify();
    }

    fn forget_stored_local_session(&mut self, id: &str) -> bool {
        let Some(local) = &mut self.local else {
            return false;
        };
        local.workspaces.sessions.borrow_mut().remove(id);
        if local.bound.as_deref() == Some(id) {
            self.state.store.unbind_writer();
            local.bound = None;
        }
        self.editor_host.clear_workspace_blobs(id);
        true
    }

    /// Bind the session of the active workspace as its writer, write every queued update
    /// and deletion to the store, and remember the open document.
    pub(crate) fn save_local_workspaces(&mut self) {
        self.save_local_workspaces_with(false);
    }

    pub(super) fn save_local_workspaces_with(&mut self, flush: bool) {
        self.apply_active_stored_changes();
        // While the start waits to open a cloud workspace, the page keeps its link.
        let restoring = self.poll_workspace_restore_waiting();
        let Some(local) = &mut self.local else {
            return;
        };
        let store = &mut self.state.store;
        let active = store.active_workspace().id.clone();
        registry::sync_registry_update(
            &mut local.saved_registry,
            local.workspaces.store.as_ref(),
            &store
                .workspaces
                .iter()
                .filter(|workspace| workspace.kind == WorkspaceKind::Local)
                .cloned()
                .collect::<Vec<_>>(),
        );
        if self
            .cloud
            .binding
            .as_ref()
            .is_some_and(|binding| binding.shell_id == active)
        {
            local.bound = None;
            if flush {
                local.workspaces.save();
            }
            return;
        }
        if local.bound.as_deref() != Some(active.as_str()) {
            match local.workspaces.writer(&active) {
                Some(writer) => store.bind_writer(writer),
                None => store.unbind_writer(),
            }
            local.bound = Some(active.clone());
        }
        if flush {
            local.workspaces.save();
        } else {
            local.workspaces.save_queued(false);
        }
        let route = self.state.split.active().active_route();
        let view = (active.clone(), store.derived.meta_rev, route.clone());
        if restoring {
            local.saved = None;
        } else {
            if (local.saved.as_ref()).is_none_or(|saved| (&saved.0, &saved.2) != (&view.0, &view.2))
            {
                local.workspaces.store.set_view_route(&view.0, route);
            }
            local.saved = Some(view);
        }
        if let Some(tabs) = SavedTabs::json(&self.state.split)
            && local
                .saved_tabs
                .as_ref()
                .is_none_or(|(id, saved)| (id, saved) != (&active, &tabs))
        {
            local.workspaces.store.set_tabs(&active, &tabs);
            local.saved_tabs = Some((active, tabs));
        }
    }

    /// Save at once when the active workspace, its document list, or the active route
    /// changed since the last save.
    pub(in crate::workbench) fn save_local_workspaces_if_changed(&mut self) {
        self.apply_active_stored_changes();
        let Some(local) = &mut self.local else {
            return;
        };
        let store = &self.state.store;
        registry::sync_registry_update(
            &mut local.saved_registry,
            local.workspaces.store.as_ref(),
            &store
                .workspaces
                .iter()
                .filter(|workspace| workspace.kind == WorkspaceKind::Local)
                .cloned()
                .collect::<Vec<_>>(),
        );
        let route = self.state.split.active().active_route();
        let unchanged = local.saved.as_ref().is_some_and(|(id, rev, saved_route)| {
            *id == store.active_workspace().id
                && *rev == store.derived.meta_rev
                && saved_route == route
        });
        if !unchanged {
            self.save_local_workspaces();
        }
    }

    pub(in crate::workbench) fn new_explorer_prefs(
        cx: &mut Context<Self>,
    ) -> Entity<ExplorerPrefsStore> {
        let prefs = ui::AppContext::new(cx, |_| ExplorerPrefsStore::default());
        cx.observe(&prefs, |_, _, cx| cx.notify()).detach();
        prefs
    }

    pub(in crate::workbench) fn sync_explorer_prefs(&self, cx: &mut Context<Self>) {
        let store = &self.state.store;
        let workspace_id = &store.active_workspace().id;
        self.explorer_prefs.update(cx, |prefs, _| {
            prefs.workspace_prefs_with_local(
                workspace_id,
                store,
                self.explorer_prefs_binding(workspace_id),
                || self.local_explorer_prefs(workspace_id),
                &mut |id, json| self.save_local_explorer_prefs(id, json),
            );
        });
    }

    /// Return the identity of the workspace preference binding without reading it.
    pub(crate) fn explorer_prefs_binding(&self, workspace_id: &str) -> usize {
        #[cfg(not(target_family = "wasm"))]
        if let Some(connection) = &self.connection
            && connection.workspace_id == workspace_id
        {
            return connection.explorer_prefs_binding();
        }
        #[cfg(target_family = "wasm")]
        let _ = workspace_id;
        self.local
            .as_ref()
            .map_or(0, |local| Rc::as_ptr(&local.workspaces) as usize)
    }

    pub(crate) fn local_explorer_prefs(&self, workspace_id: &str) -> Option<String> {
        #[cfg(not(target_family = "wasm"))]
        if let Some(connection) = &self.connection
            && connection.workspace_id == workspace_id
        {
            return connection.explorer_prefs();
        }
        self.local
            .as_ref()?
            .workspaces
            .store
            .explorer_prefs(workspace_id)
    }

    /// Write the explorer preferences to the active workspace binding.
    pub(crate) fn save_local_explorer_prefs(&self, workspace_id: &str, prefs: &str) -> bool {
        if self.state.store.is_readonly_sqlite() {
            return true;
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(connection) = &self.connection
            && connection.workspace_id == workspace_id
        {
            return connection.save_explorer_prefs(prefs);
        }
        if let Some(local) = &self.local {
            local
                .workspaces
                .store
                .set_explorer_prefs(workspace_id, prefs);
        }
        true
    }
}
