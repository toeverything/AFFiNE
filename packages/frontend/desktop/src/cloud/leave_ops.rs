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

            let leave_result = match persist_result {
                Ok(()) => port
                    .leave_workspace(&scope, &remote_workspace_id)
                    .await
                    .map_err(|error| error.to_string()),
                Err(error) => Err(error),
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
                    Ok(()) => {
                        this.remove_left_cloud_workspace(
                            &scope,
                            &remote_workspace_id,
                            copied_idx,
                            cx,
                        );
                    }
                    Err(error) if this.collab.members.generation == generation => {
                        this.collab.members.error = Some(error);
                    }
                    Err(_) => {}
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_leave_editors(&mut self, cx: &mut Context<Self>) {
        let readonly = self.state.store.is_readonly_sqlite();
        for editor in self
            .state
            .split
            .mounted_pane_ids()
            .into_iter()
            .filter_map(|id| self.editor_host.pane_entity(id))
            .chain(self.editor_host.peek_entity())
        {
            editor.update(cx, |view, cx| {
                let trashed = view
                    .active_doc_id()
                    .and_then(|id| self.state.store.get_doc(id))
                    .is_some_and(|doc| doc.meta.trashed);
                view.set_readonly_immediate(readonly || trashed, cx);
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
