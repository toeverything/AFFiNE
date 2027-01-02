//! `DesktopShellView` preference persistence and workspace lifecycle actions.

use affine_client::{HostKind, WorkspaceSession};
use affine_store::{
    directory::DocMode,
    workspace_db::{PendingDocUpdate, WorkspaceDb},
};
use blocksuite_playground_doc::try_random_client_id;

use super::{
    DesktopShellView, SidebarPrefs, editor_prefs, local_workspace, save_language_to, save_sidebar,
};
use crate::{
    doc_store::PageWidth,
    split_view::{DesktopRoute, DocViewMode, SplitLayout},
    state::{EditorFontPreferences, ThemePreference},
};

impl DesktopShellView {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn use_web_chrome(&mut self, host: Option<crate::wasm_entry::WebDesktopHost>) {
        self.state.web_chrome = true;
        self.was_split = self.state.split.is_split();
        self.web_host = host;
    }

    /// Stores the sidebar choices when they differ from the stored ones.
    pub(in crate::workbench) fn save_sidebar_if_changed(&mut self) {
        let prefs = SidebarPrefs::of(&self.state.sidebar, self.docked_sidebar_open);
        // A failed write keeps the old snapshot, so a later frame writes the choices again.
        if prefs != self.saved_sidebar
            && save_sidebar(self.state.prefs_path.as_deref(), self.saved_sidebar, prefs)
        {
            self.saved_sidebar = prefs;
        }
    }

    pub(crate) fn save_preferences(&self, before: (DocMode, ThemePreference)) {
        #[cfg(not(target_arch = "wasm32"))]
        let _ = before;
        #[cfg(target_arch = "wasm32")]
        self.save_host_preferences(before);
    }

    pub(crate) fn save_editor_font_preference(&self, before: &EditorFontPreferences) {
        let font = &self.state.editor_font;
        if before == font {
            return;
        }
        editor_prefs::save_editor_font_to(self.state.prefs_path.as_deref(), before, font);
    }

    pub(crate) fn save_full_width_preference(&self, before: bool) {
        let full_width = self.state.full_width_layout();
        if full_width != before {
            crate::wasm_entry::save_full_width_layout(full_width);
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn save_host_preferences(&self, before: (DocMode, ThemePreference)) {
        if let Some(host) = &self.web_host {
            let mode = self.state.default_doc_mode;
            let theme = self.state.theme_preference;
            let mode = (mode != before.0).then(|| {
                match mode {
                    DocMode::Page => "page",
                    DocMode::Edgeless => "edgeless",
                }
                .to_owned()
            });
            let theme = (theme != before.1).then(|| {
                match theme {
                    ThemePreference::System => "system",
                    ThemePreference::Light => "light",
                    ThemePreference::Dark => "dark",
                }
                .to_owned()
            });
            if mode.is_some() || theme.is_some() {
                host.save_preferences(mode, theme);
            }
        }
    }

    pub(crate) fn apply_doc_page_width(
        &mut self,
        doc_id: &str,
        width: PageWidth,
        cx: &mut ui::Context<Self>,
    ) {
        if !self.can_edit_doc(doc_id) {
            return;
        }
        self.sync_editors(cx);
        if self.state.store.set_doc_page_width(doc_id, width) {
            self.flush_persistence();
            cx.notify();
        }
    }

    pub(crate) fn flush_persistence(&mut self) {
        let _ = self.save_persistence();
    }

    /// Write the local workspaces and the connected session now, and report a failed write of
    /// the connected session.
    pub(crate) fn save_persistence(&mut self) -> affine_client::ClientResult<()> {
        self.save_local_workspaces();
        #[cfg(not(target_family = "wasm"))]
        return self.save_connected_workspace();
        #[cfg(target_family = "wasm")]
        Ok(())
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn set_system_theme(
        &mut self,
        theme: ui_tokens::ThemeMode,
        cx: &mut ui::Context<Self>,
    ) {
        let previous = self.state.theme;
        self.state.set_system_theme(theme);
        if self.state.theme != previous {
            cx.notify();
        }
    }

    pub(crate) fn rename_active_workspace(
        &mut self,
        new_name: &str,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if !self.state.store.rename_workspace(new_name) {
            return false;
        }
        self.flush_persistence();
        cx.notify();
        true
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_async_local_workspace_delete(
        &mut self,
        cx: &mut ui::Context<Self>,
    ) -> Option<
        Result<
            (
                String,
                crate::doc_store::WorkspaceArchiveSnapshot,
                std::rc::Rc<dyn crate::doc_store::WorkspaceArchivePort>,
            ),
            (),
        >,
    > {
        if self.is_workspace_readonly()
            || self.state.store.active_workspace().kind != crate::doc_store::WorkspaceKind::Local
        {
            return None;
        }
        self.sync_editors(cx);
        let port = self.state.store.archive_port()?;
        match self.state.store.prepare_local_workspace_archive() {
            Ok(Some((ws_id, snapshot))) => Some(Ok((ws_id, snapshot, port))),
            Ok(None) => None,
            Err(_) => Some(Err(())),
        }
    }

    pub(crate) fn delete_active_workspace(&mut self, cx: &mut ui::Context<Self>) -> bool {
        let active_id = self.state.store.active_workspace().id.clone();
        self.finish_delete_workspace_by_id(&active_id, cx)
    }

    fn is_cloud_workspace_blocked_for_delete(&self, workspace_id: &str) -> bool {
        use affine_client::auth::AccountAccess;
        let is_blocked = |scope: &affine_store::AccountScope, remote_id: &str| {
            if self.cloud.is_workspace_write_fenced(scope, remote_id) {
                return true;
            }
            let workspace_blocked = self
                .cloud
                .workspace_access
                .iter()
                .find(|((s, id), _)| s == scope && id == remote_id)
                .is_some_and(|(_, access)| {
                    matches!(
                        access,
                        AccountAccess::Sealed
                            | AccountAccess::SignedOut
                            | AccountAccess::VaultLocked
                    )
                });
            let account_blocked = matches!(
                self.cloud.access.get(scope),
                Some(AccountAccess::Sealed | AccountAccess::SignedOut | AccountAccess::VaultLocked)
            );
            let catalog_readonly = self
                .cloud
                .accounts
                .get(scope)
                .and_then(|acct| acct.workspaces.iter().find(|ws| ws.id == remote_id))
                .is_some_and(|ws| ws.read_only);
            workspace_blocked || account_blocked || catalog_readonly
        };
        if let Some(binding) = self
            .cloud
            .binding
            .as_ref()
            .filter(|binding| binding.shell_id == workspace_id)
            && is_blocked(&binding.scope, &binding.remote_id)
        {
            return true;
        }
        self.cloud
            .mounted_keys
            .iter()
            .any(|((scope, remote_id), shell_id)| {
                shell_id == workspace_id && is_blocked(scope, remote_id)
            })
    }

    pub fn finish_delete_workspace_by_id(
        &mut self,
        workspace_id: &str,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.state.store.has_readonly_sqlite_backing()
            || self.state.store.frozen_workspace_id.as_deref() == Some(workspace_id)
        {
            return false;
        }
        let Some(target_kind) = self
            .state
            .store
            .workspaces
            .iter()
            .find(|ws| ws.id == workspace_id)
            .map(|ws| ws.kind)
        else {
            return false;
        };
        let is_active = self.state.store.active_workspace().id == workspace_id;
        if is_active && self.is_workspace_readonly() {
            return false;
        }
        if target_kind == crate::doc_store::WorkspaceKind::Cloud
            && self.is_cloud_workspace_blocked_for_delete(workspace_id)
        {
            return false;
        }
        if is_active {
            self.sync_editors(cx);
        }
        let doc_ids = self.state.store.workspace_doc_ids_for(workspace_id);
        let was_last = is_active && self.state.store.workspaces.len() <= 1;
        if is_active {
            #[cfg(not(target_family = "wasm"))]
            if self.disconnect_workspace().is_err() {
                return false;
            }
        }
        let Some(deleted_id) = self.state.store.commit_delete_workspace_by_id(workspace_id) else {
            return false;
        };
        self.cloud
            .workspace_avatars
            .remove_local_workspace(&deleted_id, cx);
        self.state.parked_layouts.remove(&deleted_id);
        self.editor_host.clear_workspace_blobs(&deleted_id);
        if is_active {
            self.explorer_order_cache.borrow_mut().clear();
            let next_ws = self.state.store.active_workspace().id.clone();
            if was_last {
                self.state.parked_layouts.clear();
                self.state.split = SplitLayout::single(
                    self.state.current_scope(),
                    DesktopRoute::AllDocs,
                    DocViewMode::Page,
                );
            } else {
                let next_layout = self
                    .state
                    .parked_layouts
                    .remove(&next_ws)
                    .unwrap_or_else(|| {
                        let route = self
                            .state
                            .store
                            .visible_docs()
                            .first()
                            .map_or(DesktopRoute::AllDocs, |doc| {
                                DesktopRoute::Doc(doc.id.clone())
                            });
                        SplitLayout::single(self.state.current_scope(), route, DocViewMode::Page)
                    });
                self.state.split = next_layout;
            }
            self.state.peek_view.close();
            self.state.sidebar.scroll_y = 0.0;
            self.state.sidebar.expanded_groups.clear();
            self.state.reconcile_doc_routes();
        }
        if let Some(local) = &mut self.local {
            local.workspaces.sessions.borrow_mut().remove(&deleted_id);
            for doc_id in &doc_ids {
                local.workspaces.store.delete_doc(&deleted_id, doc_id);
            }
            local.workspaces.store.clear_workspace_blobs(&deleted_id);
            local.workspaces.store.set_tabs(&deleted_id, "");
            local.workspaces.store.set_explorer_prefs(&deleted_id, "");
            if was_last
                && let Ok(client_id) = try_random_client_id()
                && let Ok(root_bytes) = self.state.store.directory.db().root().encode_update_v1()
                && let Ok(mut db) = WorkspaceDb::from_root_update_v1(
                    &self.state.store.active_workspace().id,
                    "local-user",
                    client_id,
                    &root_bytes,
                    &[],
                )
            {
                let next_ws = self.state.store.active_workspace().id.clone();
                let _ = db.drain_pending_updates();
                let host_kind = if self.state.web_chrome {
                    HostKind::Web
                } else {
                    HostKind::Native
                };
                if let Ok(mut session) = WorkspaceSession::from_local_workspace_db(
                    db,
                    client_id,
                    host_kind,
                    self.state.logical_clock_ms,
                ) {
                    session.enqueue_pending_persist_updates(vec![PendingDocUpdate {
                        doc_id: next_ws.clone(),
                        update: root_bytes,
                    }]);
                    local.workspaces.sessions.borrow_mut().insert(
                        next_ws,
                        local_workspace::LocalSession::new(session, Default::default()),
                    );
                }
            }
            if is_active {
                local.bound = None;
            }
            self.save_local_workspaces();
            if is_active {
                self.sync_explorer_prefs(cx);
            }
        }
        cx.notify();
        true
    }

    pub(crate) fn sync_root_layout_direction(&mut self, window: &mut ui::Window) {
        let direction = if self.state.locale().is_rtl() {
            ui::Direction::Rtl
        } else {
            ui::Direction::Ltr
        };
        if self.applied_layout_direction != Some(direction) {
            self.applied_layout_direction = Some(direction);
            window.set_root_layout_direction(direction);
        }
    }

    pub(crate) fn set_display_language(
        &mut self,
        code: &str,
        cx: &mut ui::Context<Self>,
    ) -> String {
        let canonical = save_language_to(self.state.prefs_path.as_deref(), code);
        if self.state.display_language != canonical {
            self.state.display_language = canonical.clone();
            self.applied_layout_direction = None;
            #[cfg(target_arch = "wasm32")]
            crate::wasm_entry::language_pools::request_language_pools(ui_i18n::Locale::parse(
                &canonical,
            ));
            cx.notify();
        }
        canonical
    }

    /// Export the active workspace on this thread.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn export_active_workspace_backup(
        &mut self,
        cx: &mut ui::Context<Self>,
    ) -> anyhow::Result<crate::doc_store::WorkspaceBackup> {
        let mut export = self.start_active_workspace_export(cx)?;
        let blobs = self.start_active_workspace_files(&mut export);
        export.into_backup(Some(&blobs), self.state.logical_clock_ms)
    }

    /// Copy the active workspace as the memory holds it, with the changes of the open editors.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start_active_workspace_export(
        &mut self,
        cx: &mut ui::Context<Self>,
    ) -> anyhow::Result<crate::doc_store::WorkspaceExport> {
        self.sync_editors(cx);
        crate::doc_store::WorkspaceExport::start(&mut self.state.store)
    }

    /// Copy the files of the active workspace that the editors hold, and let `export` read the
    /// stored files of a local workspace later. A cloud workspace has none in the local store.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start_active_workspace_files(
        &self,
        export: &mut crate::doc_store::WorkspaceExport,
    ) -> std::collections::BTreeMap<String, Vec<u8>> {
        let ws = self.state.store.active_workspace();
        if let Some(local) = &self.local
            && ws.kind == crate::doc_store::WorkspaceKind::Local
            && export.needs_local_files()
        {
            export.set_local_files(local.workspaces.store.blob_reader(&ws.id));
        }
        self.editor_host.workspace_blobs_snapshot(&ws.id)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{AccountAccess, HostKind, WorkspaceSession, remote::RemoteWorkspace};
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, WorkspaceKind,
        cloud::{CloudBinding, DesktopCloudAccount},
        doc_store::{PageWidth, PendingUpdates},
        editor_host::tests::open_test_shell,
        workbench::DesktopShellView,
    };

    fn bind_cloud_workspace(shell: &mut DesktopShellView, read_only: bool, write_fenced: bool) {
        let account = AccountScope {
            origin: CanonicalOrigin::parse("https://width-ro.example").unwrap(),
            user_id: "user-1".into(),
        };
        let ws_id = shell.state.store.active_workspace().id.clone();
        shell.state.store.workspaces[shell.state.store.active_workspace_idx].kind =
            WorkspaceKind::Cloud;
        let sess = WorkspaceSession::new(
            "remote-width",
            "user-1",
            1,
            HostKind::Native,
            "width-ro-test",
            "https://width-ro.example",
            1,
        )
        .unwrap();
        shell
            .cloud
            .access
            .insert(account.clone(), AccountAccess::Active);
        shell.cloud.accounts.insert(
            account.clone(),
            DesktopCloudAccount {
                profile: None,
                workspaces: vec![RemoteWorkspace {
                    id: "remote-width".into(),
                    name: "Cloud".into(),
                    read_only,
                }],
            },
        );
        shell.cloud.session_epochs.insert(account.clone(), 1);
        shell
            .cloud
            .mounted_keys
            .insert((account.clone(), "remote-width".into()), ws_id.clone());
        shell.cloud.write_fenced_workspaces.clear();
        if write_fenced {
            shell
                .cloud
                .write_fenced_workspaces
                .insert((account.clone(), "remote-width".into()));
        }
        shell.cloud.binding = Some(CloudBinding {
            scope: account,
            remote_id: "remote-width".into(),
            shell_id: ws_id,
            session: Arc::new(Mutex::new(sess)),
            editor_updates: PendingUpdates::default(),
            doc_id: None,
            collaborators: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            web_root_revision: None,
            #[cfg(target_arch = "wasm32")]
            web_doc_revisions: Default::default(),
        });
    }

    #[test]
    fn apply_doc_page_width_rejects_readonly_and_trashed_docs() {
        for case in ["cloud-viewer", "write-fence", "trashed"] {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            let (_, app, handle, _) = open_test_shell(state, 1280, 800);
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let doc_id = shell
                            .state
                            .split
                            .active()
                            .active_route()
                            .doc_id()
                            .expect("active doc")
                            .to_owned();
                        // Baseline: writable doc accepts width update.
                        shell.apply_doc_page_width(&doc_id, PageWidth::Full, cx);
                        assert_eq!(
                            shell
                                .state
                                .store
                                .get_doc(&doc_id)
                                .and_then(|d| d.meta.page_width),
                            Some(PageWidth::Full),
                            "{case}: baseline writable update should apply"
                        );

                        match case {
                            "cloud-viewer" => {
                                bind_cloud_workspace(shell, true, false);
                                assert!(shell.is_workspace_readonly());
                            }
                            "write-fence" => {
                                bind_cloud_workspace(shell, false, true);
                                assert!(shell.is_workspace_readonly());
                            }
                            "trashed" => {
                                let now = shell.state.logical_clock_ms;
                                assert!(shell.state.store.trash_doc(&doc_id, now));
                            }
                            _ => unreachable!(),
                        }

                        shell.apply_doc_page_width(&doc_id, PageWidth::Standard, cx);
                        assert_eq!(
                            shell
                                .state
                                .store
                                .get_doc(&doc_id)
                                .and_then(|d| d.meta.page_width),
                            Some(PageWidth::Full),
                            "{case}: read-only/trashed doc must reject page width mutation"
                        );
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn finish_delete_workspace_rejects_write_fenced_and_cloud_readonly_workspaces() {
        for (read_only, write_fenced, label) in
            [(true, false, "cloud-viewer"), (false, true, "write-fenced")]
        {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            let (_, app, handle, _) = open_test_shell(state, 1280, 800);
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        bind_cloud_workspace(shell, read_only, write_fenced);
                        let ws_id = shell.state.store.active_workspace().id.clone();
                        let count_before = shell.state.store.workspaces.len();
                        assert!(
                            !shell.delete_active_workspace(cx),
                            "{label}: delete_active_workspace must be rejected"
                        );
                        assert!(
                            !shell.finish_delete_workspace_by_id(&ws_id, cx),
                            "{label}: finish_delete_workspace_by_id must be rejected"
                        );
                        assert_eq!(shell.state.store.workspaces.len(), count_before);
                        assert_eq!(shell.state.store.active_workspace().id, ws_id);
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn finish_delete_workspace_rejects_inactive_readonly_and_sealed_cloud_workspaces() {
        for (read_only, access, label) in [
            (true, AccountAccess::Active, "inactive-cloud-viewer"),
            (false, AccountAccess::Sealed, "inactive-cloud-sealed"),
            (false, AccountAccess::SignedOut, "inactive-cloud-signed-out"),
            #[cfg(not(target_arch = "wasm32"))]
            (
                false,
                AccountAccess::VaultLocked,
                "inactive-cloud-vault-locked",
            ),
        ] {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            let (_, app, handle, _) = open_test_shell(state, 1280, 800);
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        bind_cloud_workspace(shell, read_only, false);
                        let cloud_ws_id = shell.state.store.active_workspace().id.clone();
                        let scope = shell
                            .cloud
                            .binding
                            .as_ref()
                            .expect("cloud binding")
                            .scope
                            .clone();
                        shell.cloud.access.insert(scope, access);
                        // Switch away so the cloud workspace is inactive.
                        assert!(shell.state.store.workspaces.len() >= 2);
                        let other_idx = if shell.state.store.active_workspace_idx == 0 {
                            1
                        } else {
                            0
                        };
                        shell.state.switch_workspace(other_idx);
                        assert_ne!(shell.state.store.active_workspace().id, cloud_ws_id);

                        let count_before = shell.state.store.workspaces.len();
                        assert!(
                            !shell.finish_delete_workspace_by_id(&cloud_ws_id, cx),
                            "{label}: inactive blocked cloud workspace must reject deletion"
                        );
                        assert_eq!(shell.state.store.workspaces.len(), count_before);
                    })
                    .unwrap();
            });
        }
    }
}
