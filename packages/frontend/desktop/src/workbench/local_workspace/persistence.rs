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
        let workspace = store.active_workspace().id.as_str();
        let sessions = local.workspaces.sessions.borrow();
        let Some(local_session) = sessions.get(workspace) else {
            return false;
        };
        let mut docs = BTreeMap::new();
        let mut blobs = BTreeMap::new();
        local
            .workspaces
            .store
            .take_stored_changes(workspace, &mut docs, &mut blobs);
        if docs.is_empty() && blobs.is_empty() {
            return false;
        }
        let blobs_changed = !blobs.is_empty();
        if blobs_changed {
            let mut state = local_session.blobs.borrow_mut();
            apply_stored_blobs(&mut self.editor_host, workspace, &mut state, blobs);
        }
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
            &store.workspaces,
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
            &store.workspaces,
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

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]

    use std::{
        cell::{Cell, RefCell},
        sync::Arc,
    };

    use affine_client::WorkspaceSession;
    use affine_store::{LOCAL_USER_ID, workspace_db::WorkspaceDb};
    use ui_tokens::ThemeMode;

    use super::{super::LocalSession, *};
    use crate::{
        DesktopAppState,
        editor_host::tests::open_test_shell,
        workbench::{LOCAL_REGISTRY_WORKSPACE_ID, LocalDocStore, StoredWorkspaces},
    };

    const NOW: i64 = 1_764_400_000_000;

    #[derive(Default)]
    struct FrameStore {
        registry: RefCell<StoredWorkspaces>,
        registry_writes: Cell<usize>,
        reads: Cell<usize>,
        docs: RefCell<BTreeMap<String, Option<Vec<u8>>>>,
        blobs: RefCell<BTreeMap<String, Option<Arc<Vec<u8>>>>>,
    }

    impl LocalDocStore for FrameStore {
        fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
            if workspace_id == LOCAL_REGISTRY_WORKSPACE_ID {
                self.registry_writes.set(self.registry_writes.get() + 1);
                self.registry
                    .borrow_mut()
                    .entry(workspace_id.to_owned())
                    .or_default()
                    .insert(doc_id.to_owned(), vec![update]);
            }
        }

        fn delete_doc(&self, _workspace_id: &str, _doc_id: &str) {}

        fn set_route(&self, _workspace_id: &str, _doc_id: Option<&str>) {}

        fn take_stored_changes(
            &self,
            _workspace_id: &str,
            docs: &mut BTreeMap<String, Option<Vec<u8>>>,
            blobs: &mut BTreeMap<String, Option<Arc<Vec<u8>>>>,
        ) {
            self.reads.set(self.reads.get() + 1);
            docs.append(&mut self.docs.borrow_mut());
            blobs.append(&mut self.blobs.borrow_mut());
        }
    }

    #[test]
    fn frame_saves_the_ordered_registry_only_when_local_metadata_changes() {
        let (state, sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-08",
            NOW,
        )
        .unwrap();
        let (_platform, app, handle, _window) = open_test_shell(state, 800, 600);
        let store = Rc::new(FrameStore::default());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.bind_local_workspaces(sessions, store.clone(), NOW, cx);
                    assert_eq!(store.registry_writes.get(), 1);
                    let extra = DesktopWorkspace {
                        id: "extra".into(),
                        name: "Local".into(),
                        kind: WorkspaceKind::Local,
                    };
                    let workspaces = &mut view.state.store.workspaces;
                    workspaces.push(DesktopWorkspace {
                        id: "cloud".into(),
                        name: "Cloud".into(),
                        kind: WorkspaceKind::Cloud,
                    });
                    view.save_local_workspaces_if_changed();
                    assert_eq!(store.registry_writes.get(), 1);

                    for writes in [2, 3, 4, 5] {
                        let workspaces = &mut view.state.store.workspaces;
                        match writes {
                            2 => workspaces[0].name = "Renamed \"workspace\"".into(),
                            3 => workspaces.push(extra.clone()),
                            4 => {
                                workspaces.rotate_right(1);
                                view.state.store.active_workspace_idx = 1;
                            }
                            _ => {
                                workspaces.remove(0);
                                view.state.store.active_workspace_idx = 0;
                            }
                        }
                        view.save_local_workspaces_if_changed();
                        assert_eq!(store.registry_writes.get(), writes);
                        let saved =
                            registry::decode_workspace_registry(&store.registry.borrow()).unwrap();
                        assert!(
                            saved
                                .iter()
                                .map(|workspace| (&workspace.id, &workspace.name))
                                .eq(view
                                    .state
                                    .store
                                    .workspaces
                                    .iter()
                                    .filter(|workspace| workspace.kind == WorkspaceKind::Local)
                                    .map(|workspace| (&workspace.id, &workspace.name)))
                        );
                        view.save_local_workspaces_if_changed();
                        assert_eq!(store.registry_writes.get(), writes);
                    }
                })
                .unwrap();
        });
    }

    fn peer_title_update(session: &WorkspaceSession, workspace: &str, doc: &str) -> Vec<u8> {
        let mut peer = WorkspaceDb::new(workspace, LOCAL_USER_ID, 3);
        let root = session
            .directory()
            .lock_directory()
            .db()
            .root()
            .encode_update_v1()
            .unwrap();
        peer.apply_remote_root_update(&root).unwrap();
        peer.rename_page(doc, "Title from another window")
            .unwrap()
            .unwrap()
    }

    #[test]
    fn frame_reads_and_merges_other_windows_even_when_the_registry_is_steady() {
        let (state, sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-08",
            NOW,
        )
        .unwrap();
        let workspace = state.store.active_workspace().id.clone();
        let doc = state.store.views().visible[0].clone();
        let title_update = peer_title_update(&sessions[0].1, &workspace, &doc);
        let (_platform, app, handle, _window) = open_test_shell(state, 800, 600);
        let store = Rc::new(FrameStore::default());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.bind_local_workspaces(sessions, store.clone(), NOW, cx);
                    let reads = store.reads.get();
                    view.save_local_workspaces_if_changed();
                    view.save_local_workspaces_if_changed();
                    assert_eq!(store.reads.get(), reads + 2);
                    assert_ne!(
                        view.state.store.get_doc(&doc).unwrap().meta.title,
                        "Title from another window"
                    );

                    store
                        .docs
                        .borrow_mut()
                        .insert(workspace.clone(), Some(title_update));
                    store
                        .blobs
                        .borrow_mut()
                        .insert("peer-blob".into(), Some(Arc::new(vec![42])));
                    view.save_local_workspaces_if_changed();
                    assert_eq!(
                        view.state.store.get_doc(&doc).unwrap().meta.title,
                        "Title from another window"
                    );
                    assert_eq!(
                        view.editor_host.workspace_blobs_snapshot(&workspace)["peer-blob"],
                        [42]
                    );

                    store.blobs.borrow_mut().insert("peer-blob".into(), None);
                    view.save_local_workspaces_if_changed();
                    assert!(
                        !view
                            .editor_host
                            .workspace_blobs_snapshot(&workspace)
                            .contains_key("peer-blob")
                    );
                    assert_eq!(store.registry_writes.get(), 1);
                })
                .unwrap();
        });
    }

    #[test]
    fn frame_keeps_remote_changes_until_the_active_workspace_has_a_session() {
        let (state, sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-08",
            NOW,
        )
        .unwrap();
        let workspace = state.store.active_workspace().id.clone();
        let doc = state.store.views().visible[0].clone();
        let (_, session) = sessions
            .into_iter()
            .find(|(id, _)| *id == workspace)
            .unwrap();
        let title_update = peer_title_update(&session, &workspace, &doc);
        let initial_blobs = BTreeMap::from([("peer-blob".to_owned(), Arc::new(vec![42]))]);

        let (_platform, app, handle, _window) = open_test_shell(state, 800, 600);
        let store = Rc::new(FrameStore::default());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let workspaces = view.bind_local_workspaces(Vec::new(), store.clone(), NOW, cx);
                    view.editor_host
                        .seed_workspace_blobs(&workspace, &initial_blobs);
                    store
                        .docs
                        .borrow_mut()
                        .insert(workspace.clone(), Some(title_update));
                    store.blobs.borrow_mut().insert("peer-blob".into(), None);

                    assert!(!view.apply_active_stored_changes());
                    assert_eq!(store.reads.get(), 0);
                    assert!(store.docs.borrow()[&workspace].is_some());
                    assert_eq!(store.blobs.borrow()["peer-blob"], None);
                    assert_ne!(
                        view.state.store.get_doc(&doc).unwrap().meta.title,
                        "Title from another window"
                    );
                    assert_eq!(
                        view.editor_host.workspace_blobs_snapshot(&workspace)["peer-blob"],
                        [42]
                    );

                    workspaces
                        .sessions
                        .borrow_mut()
                        .insert(workspace.clone(), LocalSession::new(session, initial_blobs));
                    assert!(view.apply_active_stored_changes());
                    assert_eq!(store.reads.get(), 1);
                    assert_eq!(
                        view.state.store.get_doc(&doc).unwrap().meta.title,
                        "Title from another window"
                    );
                    assert!(
                        view.editor_host
                            .workspace_blobs_snapshot(&workspace)
                            .is_empty()
                    );
                    assert!(store.docs.borrow().is_empty());
                    assert!(store.blobs.borrow().is_empty());
                    assert!(!view.apply_active_stored_changes());
                    assert_eq!(store.reads.get(), 2);
                })
                .unwrap();
        });
    }
}
