//! Document history timeline, read-only snapshot preview, and forward-compensating restore.

use std::sync::Arc;

use affine_client::{
    WorkspaceSession,
    history::{HistoryPreviewSession, HistoryRevertError, prepare_revert},
    remote::{DocHistoryEntry, DocHistoryPort},
};
use ui::Context;

use super::collab::{HISTORY_PAGE_SIZE, HistoryModalState};
use crate::DesktopShellView;

impl DesktopShellView {
    /// Clear the history recovery session whenever the account, workspace, or active doc changes.
    pub(crate) fn sync_history_recovery_context(&mut self) {
        let scope = self.cloud.active_scope.as_ref();
        let workspace_id = self.state.store.active_workspace().id.as_str();
        if self.collab.history.as_ref().is_some_and(|history| {
            scope != Some(&history.scope)
                || self
                    .cloud
                    .active_cloud_binding(workspace_id)
                    .is_none_or(|binding| {
                        binding.scope != history.scope || binding.remote_id != history.workspace_id
                    })
        }) {
            self.collab.history = None;
            self.collab.pending_history_list = false;
        }
        let doc_id = self.state.split.active().active_route().doc_id();
        let unchanged = self.collab.history_recovery_key.as_ref().is_some_and(
            |(cached_scope, cached_workspace, cached_doc)| {
                cached_scope.as_ref() == scope
                    && cached_workspace == workspace_id
                    && cached_doc.as_deref() == doc_id
            },
        );
        if !unchanged {
            self.collab.history_recovery.clear();
            self.collab.history_recovery_key = Some((
                scope.cloned(),
                workspace_id.to_owned(),
                doc_id.map(str::to_owned),
            ));
        }
    }

    /// Open the document history modal for `doc_id` in the active cloud workspace.
    pub fn open_doc_history(&mut self, doc_id: &str, cx: &mut Context<Self>) {
        self.sync_history_recovery_context();
        if !self.collab.has_history_port {
            return;
        }
        let Some((scope, workspace_id, shell_workspace_id, _)) = self.active_cloud_workspace()
        else {
            return;
        };
        let target_key = (
            Some(scope.clone()),
            shell_workspace_id.clone(),
            Some(doc_id.to_owned()),
        );
        if self.collab.history_recovery_key.as_ref() != Some(&target_key) {
            self.collab.history_recovery.clear();
            self.collab.history_recovery_key = Some(target_key);
        }
        let doc_title = self
            .state
            .store
            .get_doc(doc_id)
            .map(|entry| entry.meta.title.clone())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Untitled".to_owned());

        self.collab.next_history_generation =
            self.collab.next_history_generation.wrapping_add(1).max(1);
        let generation = self.collab.next_history_generation;
        if let Some(mut old) = self.collab.history.take() {
            old.preview_session.close();
        }
        self.collab.pending_history_list = false;
        self.collab.history = Some(HistoryModalState {
            scope,
            workspace_id,
            shell_workspace_id,
            doc_id: doc_id.to_owned(),
            doc_title,
            entries: Vec::new(),
            has_more: false,
            selected_idx: None,
            pending_select_idx: None,
            preview_session: HistoryPreviewSession::default(),
            selected_snapshot: None,
            loading_list: false,
            loading_snapshot: false,
            restoring: false,
            confirm_restore: false,
            error: None,
            generation,
        });
        self.fetch_doc_history_page(false, cx);
    }

    pub fn close_doc_history(&mut self, cx: &mut Context<Self>) {
        self.collab.pending_history_list = false;
        if let Some(mut state) = self.collab.history.take() {
            state.preview_session.close();
            cx.notify();
        }
    }

    pub fn load_more_doc_history(&mut self, cx: &mut Context<Self>) {
        let can_load = self
            .collab
            .history
            .as_ref()
            .is_some_and(|h| !h.is_busy() && h.has_more);
        if can_load {
            self.fetch_doc_history_page(true, cx);
        }
    }

    fn fetch_doc_history_page(&mut self, append: bool, cx: &mut Context<Self>) {
        let Some(state) = self.collab.history.as_mut() else {
            return;
        };
        if state.is_busy() {
            return;
        }
        let Some(mut port) = self.collab_runtime.history.take() else {
            if !append {
                state.loading_list = true;
                self.collab.pending_history_list = true;
                cx.notify();
            }
            return;
        };
        let scope = state.scope.clone();
        let workspace_id = state.workspace_id.clone();
        let doc_id = state.doc_id.clone();
        let before = append
            .then(|| state.next_cursor().map(ToOwned::to_owned))
            .flatten();
        let generation = state.generation;
        state.loading_list = true;
        state.error = None;
        let auth_origin = self.cloud.auth_origin(&scope);
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port
                .list_doc_histories(
                    &scope,
                    &workspace_id,
                    &doc_id,
                    before.as_deref(),
                    HISTORY_PAGE_SIZE,
                )
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.history = Some(port);
                if let Err(error) = &result {
                    this.forward_cloud_remote_error(
                        &scope,
                        auth_origin,
                        super::RemoteErrorScope::Workspace(workspace_id.clone()),
                        error,
                        cx,
                    );
                }
                let same_auth = this.cloud.auth_origin(&scope) == auth_origin;
                let Some(state) = this.collab.history.as_mut() else {
                    cx.notify();
                    return;
                };
                if state.generation != generation || !same_auth {
                    state.loading_list = false;
                    if this.collab.pending_history_list {
                        this.collab.pending_history_list = false;
                        this.fetch_doc_history_page(false, cx);
                        return;
                    }
                    cx.notify();
                    return;
                }
                state.loading_list = false;
                match result {
                    Ok(page) => {
                        if append {
                            state.entries.extend(page.entries);
                        } else {
                            state.entries = page.entries;
                        }
                        state.has_more = page.has_more;
                        if let Some(next_idx) = state.pending_select_idx.take()
                            && next_idx < state.entries.len()
                        {
                            this.start_fetch_history_snapshot(next_idx, cx);
                            return;
                        }
                        let auto_select =
                            !append && state.selected_idx.is_none() && !state.entries.is_empty();
                        if auto_select {
                            this.select_history_entry(0, cx);
                            return;
                        }
                    }
                    Err(error) => {
                        state.error = Some(error.to_string());
                        if let Some(next_idx) = state.pending_select_idx.take()
                            && next_idx < state.entries.len()
                        {
                            this.start_fetch_history_snapshot(next_idx, cx);
                            return;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Select a version from the timeline. If another snapshot fetch is in flight,
    /// queues the latest index so it loads automatically once the port returns.
    pub fn select_history_entry(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(state) = self.collab.history.as_mut() else {
            return;
        };
        if state.restoring || idx >= state.entries.len() {
            return;
        }
        state.confirm_restore = false;
        state.error = None;
        if state.loading_snapshot || state.loading_list {
            state.preview_session.close();
            state.selected_snapshot = None;
            state.pending_select_idx = Some(idx);
            state.selected_idx = Some(idx);
            cx.notify();
            return;
        }
        self.start_fetch_history_snapshot(idx, cx);
    }

    fn start_fetch_history_snapshot(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(state) = self.collab.history.as_mut() else {
            return;
        };
        let Some(entry) = state.entries.get(idx).cloned() else {
            return;
        };
        let Some(mut port) = self.collab_runtime.history.take() else {
            state.pending_select_idx = Some(idx);
            cx.notify();
            return;
        };
        state.selected_idx = Some(idx);
        state.pending_select_idx = None;
        state.preview_session.close();
        state.selected_snapshot = None;
        state.loading_snapshot = true;
        let scope = state.scope.clone();
        let workspace_id = state.workspace_id.clone();
        let doc_id = state.doc_id.clone();
        let generation = state.generation;
        let auth_origin = self.cloud.auth_origin(&scope);
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port
                .fetch_history_snapshot(&scope, &workspace_id, &doc_id, &entry)
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.history = Some(port);
                if let Err(error) = &result {
                    this.forward_cloud_remote_error(
                        &scope,
                        auth_origin,
                        super::RemoteErrorScope::Workspace(workspace_id.clone()),
                        error,
                        cx,
                    );
                }
                let same_auth = this.cloud.auth_origin(&scope) == auth_origin;
                let Some(state) = this.collab.history.as_mut() else {
                    cx.notify();
                    return;
                };
                if state.generation != generation || !same_auth {
                    state.loading_snapshot = false;
                    if this.collab.pending_history_list {
                        this.collab.pending_history_list = false;
                        state.loading_list = false;
                        this.fetch_doc_history_page(false, cx);
                        return;
                    }
                    cx.notify();
                    return;
                }
                state.loading_snapshot = false;

                if let Some(next_idx) = state.pending_select_idx.take() {
                    this.start_fetch_history_snapshot(next_idx, cx);
                    return;
                }

                match result {
                    Ok(snapshot) => match state.preview_session.open(&doc_id, &snapshot) {
                        Ok(_) => {
                            state.selected_snapshot = Some(snapshot);
                            state.error = None;
                        }
                        Err(error) => {
                            state.preview_session.close();
                            state.error = Some(error.to_string());
                        }
                    },
                    Err(error) => {
                        state.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn request_restore_history(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.collab.history.as_mut() else {
            return;
        };
        if state.is_busy() || state.selected_snapshot.is_none() {
            return;
        }
        state.confirm_restore = true;
        state.error = None;
        cx.notify();
    }

    pub fn cancel_restore_history(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.collab.history.as_mut()
            && !state.restoring
        {
            state.confirm_restore = false;
            cx.notify();
        }
    }

    /// Confirm restoration after enforcing all 3 fail-closed pre-restore guards:
    /// 1. No unpushed local changes (`!has_pending_push(&doc_id)` and empty pending queue)
    /// 2. Workspace is not write-fenced (`!is_workspace_write_fenced(&scope, &ws)`)
    /// 3. Active `WorkspaceSession` matches `space_id == ws` and doc is not permanently deleted.
    pub fn confirm_restore_history(&mut self, cx: &mut Context<Self>) -> bool {
        self.sync_editors(cx);
        self.sync_history_recovery_context();
        let (scope, workspace_id, doc_id, entry, snapshot, generation) = {
            let Some(state) = self.collab.history.as_ref() else {
                return false;
            };
            if state.is_busy() {
                return false;
            }
            let Some(entry) = state.selected_entry().cloned() else {
                return false;
            };
            let Some(snapshot) = state.selected_snapshot.clone() else {
                return false;
            };
            (
                state.scope.clone(),
                state.workspace_id.clone(),
                state.doc_id.clone(),
                entry,
                snapshot,
                state.generation,
            )
        };

        let locale = self.state.locale();
        // Guard 2: reject write-protected workspaces or non-editable/trashed docs before archiving.
        if self.state.store.is_readonly_sqlite()
            || self.is_cloud_workspace_readonly()
            || self.cloud.is_workspace_write_fenced(&scope, &workspace_id)
        {
            if let Some(state) = self.collab.history.as_mut() {
                state.confirm_restore = false;
                state.error = Some(
                    affine_i18n::Key::DocHistoryErrWriteProtected
                        .t(locale)
                        .to_owned(),
                );
            }
            cx.notify();
            return false;
        }
        if !self.can_edit_doc(&doc_id) {
            if let Some(state) = self.collab.history.as_mut() {
                state.confirm_restore = false;
                state.error = Some(affine_i18n::Key::DocHistoryErrReadOnly.t(locale).to_owned());
            }
            cx.notify();
            return false;
        }

        // Guard 3 & Guard 1: verify active binding, space_id, permanent deletion, and pending push.
        let Some(binding) = self
            .cloud
            .active_cloud_binding(&self.state.store.active_workspace().id)
            .filter(|b| b.scope == scope && b.remote_id == workspace_id)
        else {
            if let Some(state) = self.collab.history.as_mut() {
                state.confirm_restore = false;
                state.error = Some(
                    affine_i18n::Key::DocHistoryErrWorkspaceInactive
                        .t(locale)
                        .to_owned(),
                );
            }
            cx.notify();
            return false;
        };

        let has_queued_for_doc = binding
            .editor_updates
            .lock()
            .is_ok_and(|queue| queue.iter().any(|(id, _)| id == &doc_id));
        if has_queued_for_doc {
            if let Some(state) = self.collab.history.as_mut() {
                state.confirm_restore = false;
                state.error = Some(
                    affine_i18n::Key::MobileCollabHistoryUnsynced
                        .t(locale)
                        .to_owned(),
                );
            }
            cx.notify();
            return false;
        }

        let Some(auth_generation) = self.cloud.auth_generation(&scope) else {
            if let Some(state) = self.collab.history.as_mut() {
                state.confirm_restore = false;
                state.error = Some(
                    affine_i18n::Key::MobileCollabHistoryAuthChanged
                        .t(locale)
                        .to_owned(),
                );
            }
            cx.notify();
            return false;
        };
        let prepared = {
            let Ok(mut session) = binding.session.lock() else {
                return false;
            };
            if session.space_id() != workspace_id {
                if let Some(state) = self.collab.history.as_mut() {
                    state.confirm_restore = false;
                    state.error = Some(
                        affine_i18n::Key::DocHistoryErrWorkspaceInactive
                            .t(locale)
                            .to_owned(),
                    );
                }
                cx.notify();
                return false;
            }
            if session.is_permanently_deleted(&doc_id) {
                if let Some(state) = self.collab.history.as_mut() {
                    state.confirm_restore = false;
                    state.error = Some(
                        affine_i18n::Key::MobileCollabHistoryDeleted
                            .t(locale)
                            .to_owned(),
                    );
                }
                cx.notify();
                return false;
            }
            if session.has_pending_push(&doc_id) {
                if let Some(state) = self.collab.history.as_mut() {
                    state.confirm_restore = false;
                    state.error = Some(
                        affine_i18n::Key::MobileCollabHistoryUnsynced
                            .t(locale)
                            .to_owned(),
                    );
                }
                cx.notify();
                return false;
            }
            let Ok(live) = session.open_document(&doc_id) else {
                if let Some(state) = self.collab.history.as_mut() {
                    state.confirm_restore = false;
                    state.error = Some(affine_i18n::Key::DocHistoryErrOpenDoc.t(locale).to_owned());
                }
                cx.notify();
                return false;
            };
            prepare_revert(
                &self.collab.history_recovery,
                live,
                &scope,
                auth_generation,
                &workspace_id,
                &entry,
                snapshot,
            )
        };

        let prepared = match prepared {
            Ok(Some(prepared)) => prepared,
            Ok(None) => {
                self.close_doc_history(cx);
                return false;
            }
            Err(error) => {
                if let Some(state) = self.collab.history.as_mut() {
                    state.confirm_restore = false;
                    state.error = Some(format_revert_error(&error, locale));
                }
                cx.notify();
                return false;
            }
        };

        let original_session = Arc::clone(&binding.session);
        let Some(mut port) = self.collab_runtime.history.take() else {
            return false;
        };
        if let Some(state) = self.collab.history.as_mut() {
            state.restoring = true;
            state.confirm_restore = false;
            state.error = None;
        }
        cx.notify();

        let auth_origin = self.cloud.auth_origin(&scope);
        cx.spawn(async move |shell, cx| {
            let archived = archive_with_dyn_port(prepared, port.as_mut()).await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.history = Some(port);
                if let Err(error) = &archived {
                    this.forward_cloud_remote_error(
                        &scope,
                        auth_origin,
                        super::RemoteErrorScope::Workspace(workspace_id.clone()),
                        error,
                        cx,
                    );
                }
                this.sync_history_recovery_context();
                let Some(state) = this.collab.history.as_mut() else {
                    cx.notify();
                    return;
                };
                if state.generation != generation
                    || state.scope != scope
                    || state.workspace_id != workspace_id
                {
                    if this.collab.pending_history_list {
                        this.collab.pending_history_list = false;
                        state.loading_list = false;
                        this.fetch_doc_history_page(false, cx);
                        return;
                    }
                    cx.notify();
                    return;
                }
                this.sync_editors(cx);
                let now_ms = this.cloud_now_ms().max(1);
                let readonly = this.state.store.is_readonly_sqlite()
                    || this.is_cloud_workspace_readonly()
                    || this.cloud.is_workspace_write_fenced(&scope, &workspace_id);
                let can_edit = this.can_edit_doc(&doc_id);
                let Some(state) = this.collab.history.as_mut() else {
                    cx.notify();
                    return;
                };
                let Some(binding) = this
                    .cloud
                    .active_cloud_binding(&this.state.store.active_workspace().id)
                    .filter(|b| Arc::ptr_eq(&b.session, &original_session))
                else {
                    this.close_doc_history(cx);
                    return;
                };
                state.restoring = false;

                let archived = match archived {
                    Ok(archived) => archived,
                    Err(error) => {
                        state.error = Some(error.to_string());
                        cx.notify();
                        return;
                    }
                };

                let locale = this.state.locale();
                if readonly {
                    state.error = Some(
                        affine_i18n::Key::DocHistoryErrWriteProtected
                            .t(locale)
                            .to_owned(),
                    );
                    cx.notify();
                    return;
                }
                if !can_edit {
                    state.error =
                        Some(affine_i18n::Key::DocHistoryErrReadOnly.t(locale).to_owned());
                    cx.notify();
                    return;
                }

                let Some(active_scope) = this.cloud.active_scope.clone() else {
                    state.error = Some(
                        affine_i18n::Key::MobileCollabHistoryAuthChanged
                            .t(locale)
                            .to_owned(),
                    );
                    cx.notify();
                    return;
                };
                let Some(active_auth_generation) = this.cloud.auth_generation(&active_scope) else {
                    state.error = Some(
                        affine_i18n::Key::MobileCollabHistoryAuthChanged
                            .t(locale)
                            .to_owned(),
                    );
                    cx.notify();
                    return;
                };
                let (applied, updated_bytes) = {
                    let Ok(mut session) = binding.session.lock() else {
                        state.error =
                            Some(affine_i18n::Key::SettingsCloudErrBusy.t(locale).to_owned());
                        cx.notify();
                        return;
                    };
                    // The host can drain the editor queue only while it holds this session lock.
                    if !binding
                        .editor_updates
                        .lock()
                        .is_ok_and(|queue| queue.iter().all(|(id, _)| id != &doc_id))
                        || session.has_pending_push(&doc_id)
                    {
                        state.error = Some(format_revert_error(
                            &HistoryRevertError::ConcurrentModification,
                            locale,
                        ));
                        cx.notify();
                        return;
                    }
                    let before_revision = session.doc_revision(&doc_id);
                    let applied = archived.apply_and_commit(
                        &mut session,
                        &active_scope,
                        active_auth_generation,
                        now_ms,
                    );
                    let updated_bytes =
                        restored_doc_update(&session, &doc_id, before_revision, &applied);
                    (applied, updated_bytes)
                };

                let projected = updated_bytes.is_some_and(|bytes| {
                    let projected = this.state.store.apply_restored_doc_state(&doc_id, &bytes);
                    this.sync_editors(cx);
                    projected
                });
                if this
                    .collab
                    .history
                    .as_ref()
                    .is_none_or(|state| state.generation != generation)
                {
                    cx.notify();
                    return;
                }
                match applied {
                    Ok(false) => this.close_doc_history(cx),
                    Ok(true) if projected => this.close_doc_history(cx),
                    result => {
                        let title = projected
                            .then(|| this.state.store.get_doc(&doc_id))
                            .flatten()
                            .map(|live| &live.meta.title);
                        if let Some(state) = this.collab.history.as_mut() {
                            if let Some(title) = title {
                                state.doc_title.clone_from(title);
                            }
                            state.error = Some(match result {
                                Err(error) => format_revert_error(&error, locale),
                                Ok(_) => affine_i18n::Key::MobileCollabRequestFailed
                                    .t(locale)
                                    .to_owned(),
                            });
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        true
    }
}

fn restored_doc_update(
    session: &WorkspaceSession,
    doc_id: &str,
    before_revision: Option<u64>,
    result: &Result<bool, HistoryRevertError>,
) -> Option<Vec<u8>> {
    // A queued update can reach persistence before the live document changes.
    let live_changed = matches!(result, Ok(true))
        || matches!(result, Err(HistoryRevertError::QueuedRecovery(_)))
            && session.doc_revision(doc_id) != before_revision;
    live_changed
        .then(|| session.doc_update_v1(doc_id))
        .flatten()
}

struct DynHistoryPort<'a>(&'a mut dyn DocHistoryPort);

impl DocHistoryPort for DynHistoryPort<'_> {
    fn list_doc_histories<'a>(
        &'a mut self,
        scope: &'a affine_store::AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        before: Option<&'a str>,
        take: u32,
    ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::DocHistoryPage> {
        self.0
            .list_doc_histories(scope, workspace_id, doc_id, before, take)
    }

    fn fetch_history_snapshot<'a>(
        &'a mut self,
        scope: &'a affine_store::AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::DocHistorySnapshot> {
        self.0
            .fetch_history_snapshot(scope, workspace_id, doc_id, entry)
    }

    fn archive_before_recover<'a>(
        &'a mut self,
        scope: &'a affine_store::AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> affine_client::remote::RemoteFuture<'a, ()> {
        self.0
            .archive_before_recover(scope, workspace_id, doc_id, entry)
    }
}

async fn archive_with_dyn_port(
    prepared: affine_client::history::PreparedHistoryRevert,
    port: &mut dyn DocHistoryPort,
) -> affine_client::remote::RemoteResult<affine_client::history::ArchivedHistoryRevert> {
    let mut adapter = DynHistoryPort(port);
    prepared.archive_before_recover(&mut adapter).await
}

fn format_revert_error(error: &HistoryRevertError, locale: ui_i18n::Locale) -> String {
    match error {
        HistoryRevertError::ConcurrentModification => affine_i18n::Key::MobileCollabHistoryConflict
            .t(locale)
            .to_owned(),
        HistoryRevertError::AuthChanged => affine_i18n::Key::MobileCollabHistoryAuthChanged
            .t(locale)
            .to_owned(),
        HistoryRevertError::QueuedRecovery(_) => affine_i18n::Key::MobileCollabHistoryQueued
            .t(locale)
            .to_owned(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{ClientError, HostKind};
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, editor_host::tests::open_test_shell};

    #[test]
    fn queued_recovery_projects_only_a_changed_live_revision() {
        let mut session = WorkspaceSession::new(
            "space",
            "user",
            1,
            HostKind::Native,
            "srv",
            "https://example.com",
            1,
        )
        .unwrap();
        let mut page = PageDocSession::new("doc", 1).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Current".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        session.register_loaded_doc("doc", page);
        let before = session.doc_revision("doc");
        let queued = Err(HistoryRevertError::QueuedRecovery(ClientError::Store(
            "test error".into(),
        )));
        assert!(restored_doc_update(&session, "doc", before, &queued).is_none());

        session.open_document("doc").unwrap();
        session
            .active_doc_mut()
            .unwrap()
            .set_block_title_text("root", "Restored", 2)
            .unwrap();
        assert_eq!(
            restored_doc_update(&session, "doc", before, &queued),
            session.doc_update_v1("doc"),
        );
        assert!(restored_doc_update(&session, "doc", before, &Ok(false)).is_none());
    }

    #[test]
    fn unchanged_history_context_keeps_its_owned_key() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
        let (_platform, app, window, _headless) = open_test_shell(state, 640, 480);
        app.update(|cx| {
            window
                .update(cx, |view, _, _| {
                    view.sync_history_recovery_context();
                    let old_workspace = view
                        .collab
                        .history_recovery_key
                        .as_ref()
                        .unwrap()
                        .1
                        .as_ptr();
                    view.sync_history_recovery_context();
                    assert_eq!(
                        view.collab
                            .history_recovery_key
                            .as_ref()
                            .unwrap()
                            .1
                            .as_ptr(),
                        old_workspace,
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn format_revert_error_localizes_all_variants() {
        for locale in [ui_i18n::Locale::ZhHans, ui_i18n::Locale::Ja] {
            for err in [
                HistoryRevertError::ConcurrentModification,
                HistoryRevertError::AuthChanged,
                HistoryRevertError::QueuedRecovery(ClientError::Store("queued".into())),
            ] {
                let en = format_revert_error(&err, ui_i18n::Locale::En);
                let got = format_revert_error(&err, locale);
                assert_ne!(got, en, "{err:?} {locale:?} must localize");
            }
        }
    }
}
