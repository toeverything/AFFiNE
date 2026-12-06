//! Leave-workspace guard, multi-account scoped removal, and unique local-copy persistence.

use std::{collections::BTreeSet, time::Duration};

use affine_client::AccountAccess;
use affine_store::AccountScope;
use ui::Context;

use super::{LeaveWorkspaceChoice, collab::MemberConfirm};
use crate::{DesktopRoute, DesktopShellView, doc_store::WorkspaceKind};

impl DesktopShellView {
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
        let unpushed = binding
            .session
            .lock()
            .map_or(1, |session| session.pending_push_doc_ids().len());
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
        let local_copy = if save_local_copy {
            let source_session = binding.session.clone();
            let editor_updates = binding.editor_updates.clone();
            self.sync_editors(cx);
            let local_copy_id = self
                .state
                .store
                .allocate_unique_local_copy_id(&remote_workspace_id);
            let local_name = if workspace_name.trim().is_empty() {
                "Local copy".to_owned()
            } else {
                format!("{workspace_name} (Local copy)")
            };
            #[cfg(not(target_family = "wasm"))]
            let shell_blobs = self.editor_host.workspace_blobs_snapshot(&shell_id);
            #[cfg(target_family = "wasm")]
            let shell_blobs = Default::default();
            let snapshot = (|| {
                let mut session = source_session
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Cannot read the workspace session"))?;
                crate::doc_store::merge_pending_updates(
                    &editor_updates,
                    &mut session,
                    self.state.logical_clock_ms,
                )?;
                self.state.store.snapshot_workspace_for_local_copy(
                    &shell_id,
                    &local_copy_id,
                    &session,
                    shell_blobs,
                )
            })();
            match snapshot {
                Ok(snapshot) => Some((local_copy_id, local_name, snapshot)),
                Err(error) => {
                    self.collab.members.error = Some(format!(
                        "Could not copy the workspace. Your membership was kept. {error:#}"
                    ));
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };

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
            let persist_result = match (local_copy.as_ref(), local_copy_host.as_mut()) {
                (Some((copy_id, copy_name, snapshot)), Some(host)) => host
                    .persist_local_copy(
                        &scope,
                        &remote_workspace_id,
                        copy_id,
                        copy_name,
                        &snapshot.docs,
                        &snapshot.blobs,
                    )
                    .await
                    .map_err(|error| error.to_string()),
                (Some(_), None) => Err(
                    "Local copy storage is unavailable. Your membership and drafts were kept."
                        .to_owned(),
                ),
                (None, _) => Ok(()),
            };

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
                // The server applied the leave: keep the copy and drop the workspace even when
                // the panel changed since, but report to the panel only while it is current.
                match leave_result {
                    Ok(()) => {
                        let copied_idx = local_copy.map(|(copy_id, copy_name, snapshot)| {
                            let blobs = snapshot
                                .blobs
                                .into_iter()
                                .map(|(key, _, bytes)| (key, std::sync::Arc::new(bytes)))
                                .collect();
                            this.editor_host.seed_workspace_blobs(&copy_id, &blobs);
                            this.state.store.append_local_workspace_with_bucket(
                                copy_id,
                                copy_name,
                                snapshot.bucket,
                            )
                        });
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
