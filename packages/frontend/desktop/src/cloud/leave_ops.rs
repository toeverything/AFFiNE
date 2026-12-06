//! Leave-workspace guard, multi-account scoped removal, and unique local-copy persistence.

use std::{collections::BTreeSet, time::Duration};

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
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        let Some(shell_workspace_id) = self
            .cloud
            .mounted_keys
            .get(&(scope.clone(), remote_workspace_id.clone()))
            .cloned()
        else {
            self.collab_runtime.members = Some(port);
            self.collab.members.error =
                Some("The cloud workspace is no longer mounted.".to_owned());
            cx.notify();
            return;
        };

        if save_local_copy && self.collab_runtime.local_copy_host.is_none() {
            self.collab_runtime.members = Some(port);
            self.collab.members.error = Some(
                "Local copy storage is unavailable. Your membership and drafts were kept; retry or choose another option."
                    .to_owned(),
            );
            cx.notify();
            return;
        }

        let local_copy_bundle = if save_local_copy {
            let local_copy_id = self
                .state
                .store
                .allocate_unique_local_copy_id(&remote_workspace_id);
            let local_name = if workspace_name.trim().is_empty() {
                "Local copy".to_owned()
            } else {
                format!("{workspace_name} (Local copy)")
            };
            let session_guard = self
                .cloud
                .binding
                .as_ref()
                .filter(|b| b.scope == scope && b.remote_id == remote_workspace_id)
                .and_then(|b| b.session.lock().ok());
            let Some((encoded_docs, bucket)) = self.state.store.snapshot_workspace_for_local_copy(
                &shell_workspace_id,
                &local_copy_id,
                session_guard.as_deref(),
            ) else {
                drop(session_guard);
                self.collab_runtime.members = Some(port);
                self.collab.members.error =
                    Some("Could not snapshot workspace for local copy.".to_owned());
                cx.notify();
                return;
            };
            drop(session_guard);
            Some((local_copy_id, local_name, encoded_docs, bucket))
        } else {
            None
        };

        let mut local_copy_host = self.collab_runtime.local_copy_host.take();
        let generation = self.collab.members.generation;
        self.collab.members.busy = true;
        self.collab.members.error = None;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let persist_result = match (local_copy_bundle.as_ref(), local_copy_host.as_mut()) {
                (Some((copy_id, copy_name, docs, _)), Some(host)) => host
                    .persist_local_copy(&scope, &remote_workspace_id, copy_id, copy_name, docs)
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
                this.collab_runtime.members = Some(port);
                this.collab_runtime.local_copy_host = local_copy_host;
                this.collab.members.busy = false;
                if this.collab.members.generation != generation {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                match leave_result {
                    Ok(()) => {
                        this.collab.members.confirm = None;
                        let copied_idx =
                            local_copy_bundle.map(|(copy_id, copy_name, _, bucket)| {
                                this.state
                                    .store
                                    .append_local_workspace_with_bucket(copy_id, copy_name, bucket)
                            });
                        this.remove_left_cloud_workspace(
                            &scope,
                            &remote_workspace_id,
                            copied_idx,
                            cx,
                        );
                    }
                    Err(error) => {
                        this.collab.members.error = Some(error);
                    }
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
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
        if let Some(account) = self.cloud.accounts.get_mut(scope) {
            account
                .workspaces
                .retain(|workspace| workspace.id != remote_workspace_id);
        }
        if let Some(runtime) = self.cloud_runtime.as_mut() {
            runtime.remove_workspace_for_scope(scope, remote_workspace_id);
        }
        self.cloud.workspace_access.remove(&key);
        self.cloud.write_fenced_workspaces.remove(&key);

        let was_active = self.cloud.binding.as_ref().is_some_and(|binding| {
            &binding.scope == scope && binding.remote_id == remote_workspace_id
        });
        if was_active {
            self.state.store.unbind_writer();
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
        self.collab.members.workspace = None;
        self.collab.members.capabilities = None;
        self.collab.members.members.clear();
        self.save_local_workspaces();
        cx.notify();
    }
}
