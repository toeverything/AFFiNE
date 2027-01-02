//! Leave-workspace guard, multi-account scoped removal, and unique local-copy persistence.

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, MutexGuard, TryLockError},
    time::Duration,
};

use affine_client::{AccountAccess, WorkspaceSession};
use affine_store::AccountScope;
use ui::Context;

use super::{LeaveWorkspaceChoice, PreparedLocalCopy, collab::MemberConfirm};
use crate::{
    DesktopRoute, DesktopShellView,
    doc_store::{PendingUpdates, StoredCopy, WorkspaceKind, flush_pending_updates},
};

/// Most reads of the stored pages for one local copy. The workspace takes no edit meanwhile, so
/// only pages that the session closes during a read cause another one.
const COPY_ATTEMPTS: usize = 3;

/// The wait before the next attempt to lock a session that a sync tick holds.
const LOCK_RETRY: Duration = Duration::from_millis(16);

/// What one attempt to copy the workspace gave.
enum CopyStep<T> {
    Done(T),
    /// A sync tick holds the session.
    Busy,
    /// A page changed or went back to the store during the read. The Web reads no store here.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    Changed,
}

fn copy_error(error: anyhow::Error) -> String {
    format!("Cannot copy the workspace. Your membership was kept. {error:#}")
}

impl DesktopShellView {
    /// Lock the session of the workspace that the user leaves, with every editor change in it.
    /// Return `None` while a sync tick holds the session. Fail when the shell shows another
    /// session.
    fn lock_leaving<'a>(
        &self,
        source: &'a Arc<Mutex<WorkspaceSession>>,
        editor_updates: &PendingUpdates,
    ) -> anyhow::Result<Option<MutexGuard<'a, WorkspaceSession>>> {
        anyhow::ensure!(
            self.cloud
                .binding
                .as_ref()
                .is_some_and(|binding| Arc::ptr_eq(&binding.session, source)),
            "The workspace is no longer open"
        );
        let mut session = match source.try_lock() {
            Ok(session) => session,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Poisoned(_)) => anyhow::bail!("Cannot read the workspace session"),
        };
        let now = self.state.store.doc_time_ms(self.state.logical_clock_ms);
        flush_pending_updates(editor_updates, &mut session, now)?;
        Ok(Some(session))
    }

    pub(crate) fn pending_push_count_for_workspace(
        &self,
        scope: &AccountScope,
        remote_workspace_id: &str,
    ) -> usize {
        let Some(binding) = self
            .cloud
            .binding
            .as_ref()
            .filter(|b| &b.scope == scope && b.remote_id == remote_workspace_id)
        else {
            return 0;
        };
        let queued = binding.editor_updates.lock().map_or(1, |queue| queue.len());
        let unpushed = binding.session.lock().map_or(1, |mut session| {
            let now = self.state.store.doc_time_ms(self.state.logical_clock_ms);
            if session.flush_page_edits(now, true).is_err() {
                return 1;
            }
            session.pending_push_doc_ids().len()
        });
        queued.saturating_add(unpushed)
    }

    pub fn request_leave_workspace(&mut self, cx: &mut Context<Self>) {
        if self.collab.members.is_busy() {
            return;
        }
        if self
            .collab
            .members
            .capabilities
            .as_ref()
            .is_some_and(|caps| caps.is_owner)
        {
            return;
        }
        self.sync_editors(cx);
        let Some((scope, workspace_id, _, workspace_name)) = self.active_cloud_workspace() else {
            return;
        };
        let pending_count = self.pending_push_count_for_workspace(&scope, &workspace_id);
        if pending_count > 0 {
            self.collab.members.confirm = Some(MemberConfirm::LeaveGuard {
                scope,
                workspace_id,
                workspace_name,
                pending_count,
                waiting: false,
            });
            cx.notify();
            return;
        }
        self.execute_leave_workspace(scope, workspace_id, workspace_name, false, cx);
    }

    pub fn resolve_leave_workspace(
        &mut self,
        choice: LeaveWorkspaceChoice,
        cx: &mut Context<Self>,
    ) {
        if self.collab.members.is_busy() {
            return;
        }
        let Some(MemberConfirm::LeaveGuard {
            scope,
            workspace_id,
            workspace_name,
            pending_count,
            ..
        }) = self.collab.members.confirm.clone()
        else {
            return;
        };
        match choice {
            LeaveWorkspaceChoice::WaitUntilSynced => {
                self.collab.members.confirm = Some(MemberConfirm::LeaveGuard {
                    scope: scope.clone(),
                    workspace_id: workspace_id.clone(),
                    workspace_name: workspace_name.clone(),
                    pending_count,
                    waiting: true,
                });
                cx.notify();
                let clock = self.cloud_clock.0.clone();
                cx.spawn(async move |shell, cx| {
                    clock.timer(Duration::from_secs(1)).await;
                    let _ = shell.update(cx, |this, cx| {
                        let still_waiting = matches!(
                            &this.collab.members.confirm,
                            Some(MemberConfirm::LeaveGuard {
                                scope: s,
                                workspace_id: w,
                                waiting: true,
                                ..
                            }) if s == &scope && w == &workspace_id
                        );
                        if !still_waiting {
                            return;
                        }
                        let remaining =
                            this.pending_push_count_for_workspace(&scope, &workspace_id);
                        if remaining == 0 {
                            this.execute_leave_workspace(
                                scope,
                                workspace_id,
                                workspace_name,
                                false,
                                cx,
                            );
                        } else {
                            this.collab.members.confirm = Some(MemberConfirm::LeaveGuard {
                                scope,
                                workspace_id,
                                workspace_name,
                                pending_count: remaining,
                                waiting: false,
                            });
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            LeaveWorkspaceChoice::SaveLocalCopyThenLeave => {
                self.execute_leave_workspace(scope, workspace_id, workspace_name, true, cx);
            }
            LeaveWorkspaceChoice::DiscardUnsyncedAndLeave => {
                self.execute_leave_workspace(scope, workspace_id, workspace_name, false, cx);
            }
        }
    }

    fn execute_leave_workspace(
        &mut self,
        scope: AccountScope,
        remote_workspace_id: String,
        workspace_name: String,
        save_local_copy: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(binding) = self.cloud.binding.as_ref().filter(|binding| {
            binding.scope == scope
                && binding.remote_id == remote_workspace_id
                && self.state.store.active_workspace().id == binding.shell_id
                && self.cloud.access(&scope) == AccountAccess::Active
        }) else {
            return;
        };
        if self.collab_runtime.members.is_none() {
            return;
        }
        if save_local_copy && self.collab_runtime.local_copy_host.is_none() {
            self.collab.members.error = Some(
                "Local copy storage is unavailable. Your membership and drafts were kept."
                    .to_owned(),
            );
            cx.notify();
            return;
        }

        let shell_id = binding.shell_id.clone();
        let source =
            save_local_copy.then(|| (binding.session.clone(), binding.editor_updates.clone()));
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        let mut local_copy_host = self.collab_runtime.local_copy_host.take();
        let generation = self.collab.members.generation;
        let auth_origin = self.cloud.auth_origin(&scope);
        self.collab.members.busy = true;
        self.collab.members.error = None;
        self.finish_title_edit(false, cx);
        self.state
            .store
            .set_workspace_frozen(Some(shell_id.clone()));
        self.sync_leave_editors(cx);
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let mut local_copy = None;
            let persist_result = async {
                let Some((source_session, editor_updates)) = source else {
                    return Ok(());
                };
                let host = local_copy_host.as_mut().ok_or_else(|| {
                    "Local copy storage is unavailable. Your membership and drafts were kept."
                        .to_owned()
                })?;
                let PreparedLocalCopy {
                    docs: cold_docs,
                    blobs: remote_blobs,
                } = host
                    .prepare_local_copy_bundle(&scope, &remote_workspace_id)
                    .await
                    .map_err(|error| error.to_string())?;
                let clock = shell
                    .update(cx, |this, _| this.cloud_clock.0.clone())
                    .map_err(|error| error.to_string())?;
                let mut attempts = 0;
                let (id, name, mut snapshot) = 'copy: loop {
                    attempts += 1;
                    // The stored pages and files read on a background thread, without the UI
                    // thread and the session lock.
                    #[cfg(not(target_family = "wasm"))]
                    let (read, mut stored) = {
                        let (read, executor) = loop {
                            let started = shell
                                .update(cx, |this, cx| {
                                    this.sync_editors(cx);
                                    let session =
                                        this.lock_leaving(&source_session, &editor_updates)?;
                                    Ok(session.map(|session| {
                                        let read = crate::doc_store::StoredCopyRead::new(&session);
                                        (read, cx.background_executor().clone())
                                    }))
                                })
                                .map_err(|error| error.to_string())?
                                .map_err(copy_error)?;
                            match started {
                                Some(started) => break started,
                                None => clock.timer(LOCK_RETRY).await,
                            }
                        };
                        executor
                            .spawn(async move {
                                let stored = match &read {
                                    Some(read) => read.read()?,
                                    None => StoredCopy::default(),
                                };
                                Ok::<_, anyhow::Error>((read, stored))
                            })
                            .await
                            .map_err(copy_error)?
                    };
                    #[cfg(target_family = "wasm")]
                    let mut stored = StoredCopy::default();
                    for (id, bytes) in &cold_docs {
                        let page = stored.docs.entry(id.clone());
                        page.or_insert_with(|| bytes.clone());
                    }
                    let mut stored = Some(stored);
                    loop {
                        let step = shell.update(cx, |this, cx| {
                            this.sync_editors(cx);
                            let Some(session) =
                                this.lock_leaving(&source_session, &editor_updates)?
                            else {
                                return Ok(CopyStep::Busy);
                            };
                            // A page that changed or went back to the store during the read needs
                            // a new read.
                            #[cfg(not(target_family = "wasm"))]
                            if (read.as_ref()).is_some_and(|read| !read.is_current(&session)) {
                                return Ok(CopyStep::Changed);
                            }
                            #[cfg(not(target_arch = "wasm32"))]
                            let local_id = this
                                .state
                                .store
                                .allocate_unique_local_copy_id(&remote_workspace_id);
                            #[cfg(target_arch = "wasm32")]
                            let local_id = this.state.store.allocate_unique_local_copy_id(
                                &super::web::web_local_copy_id(&remote_workspace_id)?,
                            );
                            let name = if workspace_name.trim().is_empty() {
                                "Local copy".to_owned()
                            } else {
                                format!("{workspace_name} (Local copy)")
                            };
                            #[cfg(not(target_family = "wasm"))]
                            let mut blobs = this.editor_host.workspace_blobs_snapshot(&shell_id);
                            #[cfg(target_family = "wasm")]
                            let mut blobs = std::collections::BTreeMap::new();
                            blobs.extend(
                                remote_blobs
                                    .iter()
                                    .map(|(key, _, data)| (key.clone(), data.clone())),
                            );
                            let snapshot = this
                                .state
                                .store
                                .snapshot_workspace_for_local_copy_with_stored(
                                    &shell_id,
                                    &local_id,
                                    &session,
                                    stored.take().unwrap_or_default(),
                                    blobs,
                                )?;
                            Ok::<_, anyhow::Error>(CopyStep::Done((local_id, name, snapshot)))
                        });
                        match step
                            .map_err(|error| error.to_string())?
                            .map_err(copy_error)?
                        {
                            CopyStep::Done(copy) => break 'copy copy,
                            CopyStep::Busy => clock.timer(LOCK_RETRY).await,
                            CopyStep::Changed if attempts < COPY_ATTEMPTS => break,
                            CopyStep::Changed => {
                                let error = anyhow::anyhow!("The workspace still changes");
                                return Err(copy_error(error));
                            }
                        }
                    }
                };
                let types = affine_client::collect_btree_map(
                    remote_blobs.into_iter().map(|(key, mime, _)| (key, mime)),
                );
                for (key, mime, _) in &mut snapshot.blobs {
                    if let Some(remote_mime) = types.get(key) {
                        mime.clone_from(remote_mime);
                    }
                }
                host.persist_local_copy(
                    &scope,
                    &remote_workspace_id,
                    &id,
                    &name,
                    &snapshot.docs,
                    &snapshot.blobs,
                )
                .await
                .map_err(|error| error.to_string())?;
                local_copy = Some((id, name, snapshot));
                Ok(())
            }
            .await;

            let still_current = match &persist_result {
                Ok(()) => shell
                    .update(cx, |this, _| {
                        this.cloud.auth_origin(&scope) == auth_origin
                            && this.cloud.access(&scope) == AccountAccess::Active
                            && this.cloud.binding.as_ref().is_some_and(|b| {
                                b.scope == scope
                                    && b.remote_id == remote_workspace_id
                                    && b.shell_id == shell_id
                            })
                    })
                    .unwrap_or(false),
                Err(_) => false,
            };
            let leave_result = match persist_result {
                Ok(()) if still_current => Some(
                    port.leave_workspace(&scope, &remote_workspace_id)
                        .await
                        .map_err(|error| (Some(error.clone()), error.to_string())),
                ),
                Ok(()) => None,
                Err(error) => Some(Err((None, error))),
            };

            let _ = shell.update(cx, |this, cx| {
                this.state.store.set_workspace_frozen(None);
                if this.state.store.active_workspace().id == shell_id {
                    this.sync_leave_editors(cx);
                }
                this.collab_runtime.members = Some(port);
                this.collab_runtime.local_copy_host = local_copy_host;
                this.collab.members.busy = false;
                let copied_idx = local_copy.map(|(copy_id, copy_name, snapshot)| {
                    #[cfg(target_arch = "wasm32")]
                    this.cloud.unbound_web_copies.insert(copy_id.clone());
                    let blobs = affine_client::collect_btree_map(
                        snapshot
                            .blobs
                            .into_iter()
                            .map(|(key, _, bytes)| (key, std::sync::Arc::new(bytes))),
                    );
                    this.editor_host.seed_workspace_blobs(&copy_id, &blobs);
                    this.state.store.append_local_workspace_with_bucket(
                        copy_id,
                        copy_name,
                        snapshot.bucket,
                    )
                });
                if copied_idx.is_some() {
                    this.save_local_workspaces();
                }
                match leave_result {
                    Some(Ok(())) => {
                        if this.cloud.auth_origin(&scope) == auth_origin {
                            this.remove_left_cloud_workspace(
                                &scope,
                                &remote_workspace_id,
                                copied_idx,
                                cx,
                            );
                        }
                    }
                    Some(Err((remote_error, message))) => {
                        if this.collab.members.generation == generation
                            && this.cloud.auth_origin(&scope) == auth_origin
                        {
                            this.collab.members.error = Some(message);
                        }
                        if let Some(error) = remote_error {
                            this.forward_cloud_remote_error(
                                &scope,
                                auth_origin,
                                super::RemoteErrorScope::Workspace(remote_workspace_id),
                                &error,
                                cx,
                            );
                        }
                    }
                    None => {}
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_leave_editors(&mut self, cx: &mut Context<Self>) {
        let workspace_readonly = self.is_workspace_readonly();
        let panes: Vec<_> = self
            .state
            .split
            .panes
            .iter()
            .filter_map(|pane| {
                let editor = self.editor_host.pane_entity(pane.id)?;
                Some((pane.id, pane.active_tab().id, editor))
            })
            .collect();
        for (pane_id, tab_id, editor) in panes {
            let readonly = editor
                .read(cx)
                .active_doc_id()
                .map_or(workspace_readonly, |doc_id| {
                    self.is_pane_readonly(pane_id, tab_id, doc_id)
                });
            editor.update(cx, |view, cx| {
                view.set_readonly_immediate(readonly, cx);
            });
        }
        if let Some(peek) = self.editor_host.peek_entity() {
            let readonly = peek
                .read(cx)
                .active_doc_id()
                .map_or(workspace_readonly, |doc_id| !self.can_edit_doc(doc_id));
            peek.update(cx, |view, cx| {
                view.set_readonly_immediate(readonly, cx);
            });
        }
        self.sync_editors(cx);
    }

    fn remove_left_cloud_workspace(
        &mut self,
        scope: &AccountScope,
        remote_workspace_id: &str,
        switch_to_local: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let key = (scope.clone(), remote_workspace_id.to_owned());
        if let Some(cloud) = self.cloud_runtime.as_mut() {
            cloud.host.close_web_workspace(scope, remote_workspace_id);
        } else {
            self.cloud.web_closed_workspaces.push(key.clone());
        }
        let removed_shell_id = self.cloud.mounted_keys.remove(&key);
        self.record_collab_catalog_change(scope, remote_workspace_id, None);
        self.cloud.workspace_access.remove(&key);
        self.cloud.write_fenced_workspaces.remove(&key);

        let was_active = self.cloud.binding.as_ref().is_some_and(|binding| {
            &binding.scope == scope && binding.remote_id == remote_workspace_id
        });
        if was_active {
            self.state.store.unbind_writer();
            #[cfg(not(target_family = "wasm"))]
            if self
                .state
                .store
                .sqlite_backing
                .as_ref()
                .map(|b| &b.space_id)
                == removed_shell_id.as_ref()
            {
                self.state.store.sqlite_backing = None;
            }
            self.cloud.binding = None;
            let target_idx = switch_to_local
                .or_else(|| {
                    self.state
                        .store
                        .workspaces
                        .iter()
                        .position(|ws| ws.kind == WorkspaceKind::Local)
                })
                .unwrap_or_else(|| {
                    self.state
                        .store
                        .append_local_workspace("Local Workspace".to_owned())
                });
            self.state.switch_workspace(target_idx);
            self.explorer_order_cache.borrow_mut().clear();
            #[cfg(target_arch = "wasm32")]
            if let Err(error) = self.bind_web_local_copy() {
                self.cloud.error = Some(error.to_string());
            }
            self.state.navigate_active_pane(DesktopRoute::AllDocs);
            self.state.peek_view.close();
        }
        if let Some(shell_id) = removed_shell_id {
            let mut removed = BTreeSet::new();
            removed.insert(shell_id.clone());
            self.state.store.remove_cloud_workspaces(&removed);
            self.state.parked_layouts.remove(&shell_id);
        }
        if self.collab.members.workspace.as_ref() == Some(&key) {
            self.collab.members.workspace = None;
            self.collab.members.capabilities = None;
            self.collab.members.members.clear();
            self.collab.members.confirm = None;
        }
        self.save_local_workspaces();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{AccountAccess, remote::RemoteWorkspace};
    use affine_store::AccountScope;
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, WorkspaceKind,
        cloud::CloudBinding,
        doc_store::{PendingUpdates, SessionWriter},
        editor_host::tests::open_test_shell,
        split_view::{DesktopRoute, DocViewMode},
        workbench::StoredWorkspaces,
    };

    #[test]
    fn sync_leave_editors_preserves_viewer_write_fence_and_locked_pane_readonly_on_rollback() {
        const TIME: i64 = 1_796_385_600_000;
        let (mut state, mut sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-03",
            TIME,
        )
        .expect("open workspace");
        let workspace = state.store.active_workspace().id.clone();
        let index = sessions
            .iter()
            .position(|(id, _)| id == &workspace)
            .expect("active session");
        let (_, mut session) = sessions.swap_remove(index);
        let _ = session.drain_persist_updates();
        let session = Arc::new(Mutex::new(session));
        let editor_updates = PendingUpdates::default();
        state.store.bind_writer(SessionWriter::new(
            &workspace,
            session.clone(),
            editor_updates.clone(),
            TIME,
        ));
        state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
        state.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
        state.open_doc_in_split("doc-board");

        let (_platform, app, handle, _window) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let scope = AccountScope {
                        origin: "https://example.com".parse().expect("origin"),
                        user_id: "member-1".into(),
                    };
                    shell.cloud.active_scope = Some(scope.clone());
                    shell
                        .cloud
                        .access
                        .insert(scope.clone(), AccountAccess::Active);
                    shell
                        .cloud
                        .accounts
                        .entry(scope.clone())
                        .or_default()
                        .workspaces
                        .push(RemoteWorkspace {
                            id: "remote-ws-1".into(),
                            name: "Team".into(),
                            read_only: false,
                        });
                    shell.cloud.binding = Some(CloudBinding {
                        scope: scope.clone(),
                        remote_id: "remote-ws-1".into(),
                        shell_id: workspace.clone(),
                        session: session.clone(),
                        editor_updates: editor_updates.clone(),
                        doc_id: None,
                        collaborators: Vec::new(),
                        #[cfg(target_arch = "wasm32")]
                        web_root_revision: None,
                        #[cfg(target_arch = "wasm32")]
                        web_doc_revisions: Default::default(),
                    });

                    let pane0 = shell.state.split.panes[0].id;
                    let tab0 = shell.state.split.panes[0].active_tab().id;
                    let pane1 = shell.state.split.panes[1].id;
                    let ed0 = shell
                        .editor_host
                        .ensure_pane_editor(
                            pane0,
                            "doc-arch",
                            DocViewMode::Page,
                            ThemeMode::Light,
                            false,
                            0.0,
                            0.0,
                            640.0,
                            720.0,
                            &mut shell.state.store,
                            cx,
                        )
                        .expect("pane0 editor");
                    let ed1 = shell
                        .editor_host
                        .ensure_pane_editor(
                            pane1,
                            "doc-board",
                            DocViewMode::Page,
                            ThemeMode::Light,
                            false,
                            0.0,
                            0.0,
                            640.0,
                            720.0,
                            &mut shell.state.store,
                            cx,
                        )
                        .expect("pane1 editor");
                    let peek = shell
                        .editor_host
                        .ensure_peek_editor(
                            "doc-sync",
                            DocViewMode::Page,
                            ThemeMode::Light,
                            false,
                            640.0,
                            680.0,
                            &mut shell.state.store,
                            cx,
                        )
                        .expect("peek editor");

                    // Case 1: Locked pane0 + writable pane1 & peek.
                    assert!(shell.toggle_pane_lock(pane0, tab0, "doc-arch"));
                    // Start leave: freezes workspace, locking every editor.
                    shell
                        .state
                        .store
                        .set_workspace_frozen(Some(workspace.clone()));
                    shell.sync_leave_editors(cx);
                    assert!(ed0.read(cx).page_readonly());
                    assert!(ed1.read(cx).page_readonly());
                    assert!(peek.read(cx).page_readonly());
                    // Rollback leave: locked pane0 stays readonly; unlocked pane1 & peek unlock.
                    shell.state.store.set_workspace_frozen(None);
                    shell.sync_leave_editors(cx);
                    assert!(ed0.read(cx).page_readonly());
                    assert!(!ed1.read(cx).page_readonly());
                    assert!(!peek.read(cx).page_readonly());

                    // Case 2: Cloud viewer (ws.read_only == true) stays readonly on rollback.
                    shell.cloud.accounts.get_mut(&scope).unwrap().workspaces[0].read_only = true;
                    shell
                        .state
                        .store
                        .set_workspace_frozen(Some(workspace.clone()));
                    shell.sync_leave_editors(cx);
                    shell.state.store.set_workspace_frozen(None);
                    shell.sync_leave_editors(cx);
                    assert!(ed0.read(cx).page_readonly());
                    assert!(ed1.read(cx).page_readonly());
                    assert!(peek.read(cx).page_readonly());

                    // Case 3: Write-fenced workspace stays readonly on rollback even if ws.read_only == false.
                    shell.cloud.accounts.get_mut(&scope).unwrap().workspaces[0].read_only = false;
                    shell
                        .cloud
                        .write_fenced_workspaces
                        .insert((scope.clone(), "remote-ws-1".into()));
                    shell
                        .state
                        .store
                        .set_workspace_frozen(Some(workspace.clone()));
                    shell.sync_leave_editors(cx);
                    shell.state.store.set_workspace_frozen(None);
                    shell.sync_leave_editors(cx);
                    assert!(ed0.read(cx).page_readonly());
                    assert!(ed1.read(cx).page_readonly());
                    assert!(peek.read(cx).page_readonly());
                })
                .expect("desktop shell");
        });
    }
}
