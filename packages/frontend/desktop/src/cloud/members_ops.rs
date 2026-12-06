//! Workspace members, leave-workspace guard, and invite-accept async orchestration.

use affine_client::remote::{InviteLinkTtl, MemberQuery, MemberUserId, RemoteError, WorkspaceRole};
use affine_store::AccountScope;
use ui::Context;

use super::{
    DesktopCollabPorts, DesktopCollabState,
    collab::{MEMBERS_PAGE_SIZE, MemberConfirm},
    public_reader::PublicReaderState,
};
use crate::DesktopShellView;

impl DesktopShellView {
    /// Attach optional collaboration ports supplied by the composition root.
    /// `PublicDocReader` is stored in its own physically isolated runtime.
    pub fn attach_collab_ports(&mut self, ports: DesktopCollabPorts, cx: &mut Context<Self>) {
        self.collab.has_members_port = ports.members.is_some();
        self.collab.has_publication_port = ports.publication.is_some();
        self.collab.has_history_port = ports.history.is_some();
        self.collab_runtime.members = ports.members;
        self.collab_runtime.publication = ports.publication;
        self.collab_runtime.history = ports.history;
        self.collab_runtime.local_copy_host = ports.local_copy_host;
        self.public_reader_runtime.set_reader(ports.public_reader);
        cx.notify();
    }

    pub fn collab_state(&self) -> &DesktopCollabState {
        &self.collab
    }

    pub fn public_reader_state(&self) -> &PublicReaderState {
        &self.public_reader
    }

    pub(crate) fn active_cloud_workspace(&self) -> Option<(AccountScope, String, String, String)> {
        let ws = self.state.store.active_workspace();
        let binding = self.cloud.active_cloud_binding(&ws.id)?;
        Some((
            binding.scope.clone(),
            binding.remote_id.clone(),
            binding.shell_id.clone(),
            ws.name.clone(),
        ))
    }

    pub fn load_workspace_members(&mut self, reset: bool, cx: &mut Context<Self>) {
        self.load_workspace_members_inner(reset, false, cx);
    }

    fn reload_workspace_members_preserving_feedback(&mut self, cx: &mut Context<Self>) {
        self.load_workspace_members_inner(true, true, cx);
    }

    fn load_workspace_members_inner(
        &mut self,
        reset: bool,
        preserve_feedback: bool,
        cx: &mut Context<Self>,
    ) {
        if self.collab.members.is_busy() {
            return;
        }
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return;
        };
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        let same_ws =
            self.collab.members.workspace.as_ref() == Some(&(scope.clone(), workspace_id.clone()));
        let reset = reset || !same_ws;
        if reset {
            if same_ws && preserve_feedback {
                self.collab.members.generation = self.collab.members.generation.wrapping_add(1);
                self.collab.members.error = None;
                self.collab.members.confirm = None;
            } else {
                self.collab
                    .members
                    .reset_for(scope.clone(), workspace_id.clone());
            }
        } else {
            self.collab.members.error = None;
            self.collab.members.notice = None;
        }
        let generation = self.collab.members.generation;
        let skip = if reset {
            0
        } else {
            self.collab.members.members.len() as u32
        };
        let query_text = self.collab.members.query.trim().to_owned();
        let query = MemberQuery {
            skip,
            take: MEMBERS_PAGE_SIZE,
            query: (!query_text.is_empty()).then_some(query_text),
        };
        self.collab.members.loading = true;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = async {
                let caps = if reset {
                    Some(port.workspace_capabilities(&scope, &workspace_id).await?)
                } else {
                    None
                };
                let page = port.list_members(&scope, &workspace_id, query).await?;
                let invite_link = if caps.as_ref().is_some_and(|c| c.users_manage) {
                    port.get_invite_link(&scope, &workspace_id)
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                };
                Ok::<_, RemoteError>((caps, page, invite_link))
            }
            .await;

            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                this.collab.members.loading = false;
                if this.collab.members.generation != generation {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok((caps, page, invite_link)) => {
                        if let Some(caps) = caps {
                            this.collab.members.capabilities = Some(caps);
                            this.collab.members.invite_link = invite_link;
                        }
                        if reset {
                            this.collab.members.members = page.members;
                        } else {
                            this.collab.members.members.extend(page.members);
                        }
                        this.collab.members.total_count = page.total_count;
                        this.collab.members.has_more = page.has_more;
                    }
                    Err(error) => {
                        this.collab.members.error = Some(error.to_string());
                    }
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_members_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.collab.members.is_busy() {
            return;
        }
        self.collab.members.query = query;
        self.load_workspace_members(true, cx);
    }

    pub fn set_invite_link_ttl(&mut self, ttl: InviteLinkTtl, cx: &mut Context<Self>) {
        if self.collab.members.is_busy() {
            return;
        }
        self.collab.members.invite_ttl = Some(ttl);
        cx.notify();
    }

    pub fn invite_members_by_emails(&mut self, raw: String, cx: &mut Context<Self>) {
        if self.collab.members.is_busy() {
            return;
        }
        let can_manage = self
            .collab
            .members
            .capabilities
            .as_ref()
            .is_some_and(|caps| caps.users_manage);
        if !can_manage {
            return;
        }
        let emails: Vec<String> = raw
            .split(|ch: char| ch == ',' || ch == ';' || ch.is_whitespace())
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if emails.is_empty() {
            return;
        }
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return;
        };
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        let generation = self.collab.members.generation;
        self.collab.members.busy = true;
        self.collab.members.error = None;
        self.collab.members.notice = None;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port.invite_by_emails(&scope, &workspace_id, &emails).await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                this.collab.members.busy = false;
                if this.collab.members.generation != generation {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(outcomes) => {
                        let invited = outcomes
                            .iter()
                            .filter(|item| {
                                matches!(
                                    item.status,
                                    affine_client::remote::InviteEntryStatus::Invited
                                )
                            })
                            .count();
                        this.collab.members.invite_outcomes = outcomes;
                        this.collab.members.notice = Some(if invited == 1 {
                            "Sent 1 invitation.".to_owned()
                        } else {
                            format!("Sent {invited} invitations.")
                        });
                        if invited > 0 {
                            this.reload_workspace_members_preserving_feedback(cx);
                        }
                    }
                    Err(error) => {
                        this.collab.members.error = Some(error.to_string());
                    }
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn create_workspace_invite_link(&mut self, cx: &mut Context<Self>) {
        if self.collab.members.is_busy() {
            return;
        }
        let can_manage = self
            .collab
            .members
            .capabilities
            .as_ref()
            .is_some_and(|caps| caps.users_manage);
        if !can_manage {
            return;
        }
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return;
        };
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        let ttl = self.collab.members.invite_ttl();
        let generation = self.collab.members.generation;
        self.collab.members.busy = true;
        self.collab.members.error = None;
        self.collab.members.copied_link = false;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port.create_invite_link(&scope, &workspace_id, ttl).await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                this.collab.members.busy = false;
                if this.collab.members.generation != generation {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(info) => {
                        this.collab.members.invite_link = Some(info);
                        this.collab.members.notice = Some("Invite link created.".to_owned());
                    }
                    Err(error) => this.collab.members.error = Some(error.to_string()),
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn revoke_workspace_invite_link(&mut self, cx: &mut Context<Self>) {
        if self.collab.members.is_busy() {
            return;
        }
        let can_manage = self
            .collab
            .members
            .capabilities
            .as_ref()
            .is_some_and(|caps| caps.users_manage);
        if !can_manage {
            return;
        }
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return;
        };
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        let generation = self.collab.members.generation;
        self.collab.members.busy = true;
        self.collab.members.error = None;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port.revoke_invite_link(&scope, &workspace_id).await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                this.collab.members.busy = false;
                if this.collab.members.generation != generation {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(()) => {
                        this.collab.members.invite_link = None;
                        this.collab.members.copied_link = false;
                        this.collab.members.notice = Some("Invite link revoked.".to_owned());
                    }
                    Err(error) => this.collab.members.error = Some(error.to_string()),
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn approve_workspace_member(&mut self, user_id: String, cx: &mut Context<Self>) {
        if self.collab.members.is_busy()
            || !self
                .collab
                .members
                .capabilities
                .as_ref()
                .is_some_and(|caps| caps.users_manage)
        {
            return;
        }
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return;
        };
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        let generation = self.collab.members.generation;
        self.collab.members.busy = true;
        self.collab.members.error = None;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let id = MemberUserId(user_id);
            let result = port.approve_member(&scope, &workspace_id, &id).await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                this.collab.members.busy = false;
                if this.collab.members.generation != generation {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(()) => {
                        this.collab.members.notice = Some("Member approved.".to_owned());
                        this.reload_workspace_members_preserving_feedback(cx);
                    }
                    Err(error) => this.collab.members.error = Some(error.to_string()),
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn update_workspace_member_role(
        &mut self,
        user_id: String,
        role: WorkspaceRole,
        cx: &mut Context<Self>,
    ) {
        if self.collab.members.is_busy()
            || !matches!(role, WorkspaceRole::Admin | WorkspaceRole::Collaborator)
            || !self
                .collab
                .members
                .capabilities
                .as_ref()
                .is_some_and(|caps| caps.administrators_manage)
        {
            return;
        }
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return;
        };
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        let generation = self.collab.members.generation;
        self.collab.members.busy = true;
        self.collab.members.error = None;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let id = MemberUserId(user_id);
            let result = port
                .update_member_role(&scope, &workspace_id, &id, role)
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                this.collab.members.busy = false;
                if this.collab.members.generation != generation {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(()) => {
                        this.collab.members.notice = Some("Member role updated.".to_owned());
                        this.reload_workspace_members_preserving_feedback(cx);
                    }
                    Err(error) => this.collab.members.error = Some(error.to_string()),
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn request_transfer_ownership(
        &mut self,
        user_id: String,
        label: String,
        cx: &mut Context<Self>,
    ) {
        if self.collab.members.is_busy()
            || !self
                .collab
                .members
                .capabilities
                .as_ref()
                .is_some_and(|caps| caps.transfer_owner)
        {
            return;
        }
        self.collab.members.confirm = Some(MemberConfirm::TransferOwnership { user_id, label });
        cx.notify();
    }

    pub fn request_revoke_member(
        &mut self,
        user_id: String,
        label: String,
        cx: &mut Context<Self>,
    ) {
        if self.collab.members.is_busy()
            || !self
                .collab
                .members
                .capabilities
                .as_ref()
                .is_some_and(|caps| caps.users_manage)
        {
            return;
        }
        self.collab.members.confirm = Some(MemberConfirm::RevokeMember { user_id, label });
        cx.notify();
    }

    pub fn cancel_member_confirm(&mut self, cx: &mut Context<Self>) {
        if self.collab.members.is_busy() {
            return;
        }
        self.collab.members.confirm = None;
        cx.notify();
    }

    pub fn confirm_member_action(&mut self, cx: &mut Context<Self>) {
        if self.collab.members.is_busy() {
            return;
        }
        let Some(confirm) = self.collab.members.confirm.take() else {
            return;
        };
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return;
        };
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        let generation = self.collab.members.generation;
        self.collab.members.busy = true;
        self.collab.members.error = None;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let (result, notice) = match confirm {
                MemberConfirm::TransferOwnership { user_id, .. } => {
                    let id = MemberUserId(user_id);
                    (
                        port.transfer_ownership(&scope, &workspace_id, &id).await,
                        "Ownership transferred.",
                    )
                }
                MemberConfirm::RevokeMember { user_id, .. } => {
                    let id = MemberUserId(user_id);
                    (
                        port.revoke_member(&scope, &workspace_id, &id).await,
                        "Member removed.",
                    )
                }
                MemberConfirm::LeaveGuard { .. } => {
                    let _ = shell.update(cx, |this, cx| {
                        this.collab_runtime.members = Some(port);
                        this.collab.members.busy = false;
                        this.drain_pending_invite_preview(cx);
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                this.collab.members.busy = false;
                if this.collab.members.generation != generation {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(()) => {
                        this.collab.members.notice = Some(notice.to_owned());
                        this.reload_workspace_members_preserving_feedback(cx);
                    }
                    Err(error) => this.collab.members.error = Some(error.to_string()),
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
