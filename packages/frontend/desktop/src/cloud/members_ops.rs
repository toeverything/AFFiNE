//! Workspace members, leave-workspace guard, and invite-accept async orchestration.

use affine_client::remote::{
    InviteLinkTtl, MemberQuery, MemberRowAction, MemberUserId, RemoteError, RemoteWorkspace,
    WorkspaceRole, member_action_permissions,
};
use affine_store::AccountScope;
use ui::Context;

use super::{
    DesktopCollabPorts, DesktopCollabState, DocFactsPorts,
    collab::{MEMBERS_PAGE_SIZE, MemberConfirm},
    public_reader::PublicReaderState,
};
use crate::DesktopShellView;

pub(super) fn member_label(name: Option<&str>, email: Option<&str>) -> Option<String> {
    name.into_iter()
        .chain(email)
        .map(str::trim)
        .find(|label| !label.is_empty())
        .map(str::to_owned)
}

impl DesktopShellView {
    /// Attach optional collaboration ports supplied by the composition root.
    /// `PublicDocReader` is stored in its own physically isolated runtime.
    pub fn attach_collab_ports(&mut self, ports: DesktopCollabPorts, cx: &mut Context<Self>) {
        self.collab_runtime.comments = ports.comments;
        self.collab_runtime.notifications = ports.notifications;
        self.collab.has_members_port = ports.members.is_some();
        self.collab.has_publication_port = ports.publication.is_some();
        self.collab.has_history_port = ports.history.is_some();
        self.collab_runtime.members = ports.members;
        self.collab_runtime.publication = ports.publication;
        self.collab_runtime.history = ports.history;
        self.collab_runtime.local_copy_host = ports.local_copy_host;
        self.collab_runtime.blob_management = ports.blob_management;
        self.collab_runtime.catalog_ports = ports.catalog_ports;
        self.collab_runtime.workspace_name_store = ports.workspace_name_store;
        self.collab_runtime.workspace_profile_store = ports.workspace_profile_store;
        self.collab_runtime.workspace_blob_ports = ports.workspace_blob_ports;
        self.collab_runtime.stream_ports = ports.stream_ports;
        self.collab_runtime.link_preview_ports = ports.link_preview_ports;
        self.collab_runtime.opaque_events = ports.opaque_events;
        self.public_reader_runtime.set_reader(ports.public_reader);
        self.apply_cached_workspace_names();
        self.observe_collab_changes(cx);
        // A share menu that opened before the host gave a publication port reads now.
        self.start_pending_share_load(cx);
        cx.notify();
    }

    /// Attach ports for background document facts and start reading the active workspace.
    pub fn attach_doc_facts_ports(&mut self, ports: DocFactsPorts, cx: &mut Context<Self>) {
        let facts = &mut self.cloud.doc_facts;
        facts.forget_reads();
        facts.ports_generation = facts.ports_generation.wrapping_add(1);
        self.collab_runtime.doc_facts_members = ports.members;
        self.collab_runtime.doc_facts_publication = ports.publication;
        self.observe_collab_changes(cx);
        self.sync_cloud_doc_facts(cx);
        cx.notify();
    }

    fn observe_collab_changes(&mut self, cx: &mut Context<Self>) {
        if self.collab_runtime.catalog_observer.is_some() {
            return;
        }
        self.collab_runtime.catalog_observer = Some(cx.observe(&cx.entity(), |shell, _, cx| {
            let catalog_changed = shell.apply_collab_catalog_changes();
            shell.sync_cloud_doc_facts(cx);
            if shell.sync_actor_member_label() || catalog_changed {
                cx.notify();
            }
        }));
    }

    fn sync_actor_member_label(&mut self) -> bool {
        let Some((scope, _, _, _)) = self.active_cloud_workspace() else {
            return self.state.store.clear_member_labels();
        };
        if self.cloud.access(&scope) != affine_client::AccountAccess::Active {
            return self.state.store.clear_member_labels();
        }
        let profile = self
            .cloud
            .accounts
            .get(&scope)
            .and_then(|account| account.profile.as_ref());
        let label = profile
            .and_then(|profile| member_label(profile.name.as_deref(), profile.email.as_deref()));
        label.is_some_and(|label| self.state.store.set_member_labels([(scope.user_id, label)]))
    }

    /// Keep a server receipt until the cloud controller is available to update its catalog.
    pub(crate) fn record_collab_catalog_change(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
        workspace: Option<RemoteWorkspace>,
    ) {
        if workspace.is_none() {
            // The account left or deleted the workspace.
            self.forget_cloud_workspace(|last| {
                last.scope == *scope && last.workspace_id == workspace_id
            });
        }
        self.collab_runtime
            .catalog_changes
            .insert((scope.clone(), workspace_id.to_owned()), workspace);
        self.apply_collab_catalog_changes();
    }

    fn apply_collab_catalog_changes(&mut self) -> bool {
        let Some(runtime) = &mut self.cloud_runtime else {
            return false;
        };
        let changes = std::mem::take(&mut self.collab_runtime.catalog_changes);
        let mut changed = false;
        for ((scope, workspace_id), workspace) in changes {
            if self.cloud.access(&scope) != affine_client::AccountAccess::Active {
                continue;
            }
            let Some(account) = self.cloud.accounts.get_mut(&scope) else {
                continue;
            };
            if let Some(workspace) = workspace {
                if !account.workspaces.iter().any(|ws| ws.id == workspace_id) {
                    account.workspaces.push(workspace.clone());
                    runtime.add_workspace_for_scope(&scope, workspace);
                    changed = true;
                }
            } else {
                account.workspaces.retain(|ws| ws.id != workspace_id);
                runtime.remove_workspace_for_scope(&scope, &workspace_id);
                changed = true;
            }
        }
        changed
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

    /// Whether the signed-in account may run `action` on the listed member `user_id`, by the
    /// shared member permission matrix. The panel must show the active cloud workspace.
    pub(crate) fn member_action_allowed(&self, user_id: &str, action: MemberRowAction) -> bool {
        let panel = &self.collab.members;
        let Some((scope, workspace_id)) = panel.workspace.as_ref() else {
            return false;
        };
        let active = self.active_cloud_workspace();
        if scope.user_id.trim().is_empty()
            || self.cloud.access(scope) != affine_client::AccountAccess::Active
            || active.as_ref().map(|(s, w, _, _)| (s, w)) != Some((scope, workspace_id))
        {
            return false;
        }
        let member = panel
            .members
            .iter()
            .find(|member| member.user_id.as_deref() == Some(user_id));
        match (panel.capabilities.as_ref(), member) {
            (Some(caps), Some(member)) => {
                member_action_permissions(caps, member, &scope.user_id).contains(action)
            }
            _ => false,
        }
    }

    pub fn load_workspace_members(&mut self, reset: bool, cx: &mut Context<Self>) {
        self.load_workspace_members_inner(reset, false, cx);
    }

    pub(super) fn reload_workspace_members_preserving_feedback(&mut self, cx: &mut Context<Self>) {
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
        let auth_origin = self.cloud.auth_origin(&scope);
        let permission_generation = self.mention_permission_generation(&scope, &workspace_id);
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
            let mut caps = None;
            let result = async {
                if reset {
                    caps = Some(port.workspace_capabilities(&scope, &workspace_id).await?);
                }
                let page = port.list_members(&scope, &workspace_id, query).await?;
                let invite_link = if caps.as_ref().is_some_and(|c| c.users_manage) {
                    match port.get_invite_link(&scope, &workspace_id).await {
                        Ok(link) => link,
                        Err(err @ (RemoteError::SessionExpired | RemoteError::AccountDeleted)) => {
                            return Err(err);
                        }
                        Err(_) => None,
                    }
                } else {
                    None
                };
                Ok::<_, RemoteError>((page, invite_link))
            }
            .await;

            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                this.collab.members.loading = false;
                let current = this.collab.members.generation == generation
                    && this.cloud.auth_origin(&scope) == auth_origin;
                if !current {
                    if let Err(error) = &result {
                        this.forward_cloud_remote_error(
                            &scope,
                            auth_origin,
                            super::RemoteErrorScope::Workspace(workspace_id.clone()),
                            error,
                            cx,
                        );
                    }
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                if let Some(caps) = caps {
                    this.sync_mention_invite_permission(
                        permission_generation,
                        caps.users_manage,
                        cx,
                    );
                    this.collab.members.capabilities = Some(caps);
                    this.state.quick_search.can_manage_trash =
                        crate::views_extra::can_manage_trash(this);
                }
                match result {
                    Ok((page, invite_link)) => {
                        if this
                            .active_cloud_workspace()
                            .is_some_and(|(active, id, _, _)| active == scope && id == workspace_id)
                            && this.cloud.access(&scope) == affine_client::AccountAccess::Active
                        {
                            this.state
                                .store
                                .set_member_labels(page.members.iter().filter_map(|member| {
                                    Some((
                                        member.user_id.clone()?,
                                        member_label(
                                            member.name.as_deref(),
                                            member.email.as_deref(),
                                        )?,
                                    ))
                                }));
                        }
                        if reset {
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
                        this.forward_cloud_remote_error(
                            &scope,
                            auth_origin,
                            super::RemoteErrorScope::Workspace(workspace_id.clone()),
                            &error,
                            cx,
                        );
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
        let emails = match super::collab::parse_invite_emails(&raw) {
            Ok(emails) if emails.is_empty() => return,
            Ok(emails) => emails,
            Err(message) => {
                self.collab.members.error = Some(message);
                self.collab.members.notice = None;
                cx.notify();
                return;
            }
        };
        // Mirrors `0.27.5` `cloud-members-panel.tsx:204-216`: pre-check seat limits for
        // non-team workspaces only; team workspaces allow inviting past the current seat count.
        if let Some(caps) = self.collab.members.capabilities.as_ref()
            && !caps.is_team
            && let Some(limit) = caps.seat_limit
        {
            let remaining = limit.saturating_sub(caps.member_count) as usize;
            if emails.len() > remaining {
                self.collab.members.error = Some(format!(
                    "Seat limit exceeded: {} of {limit} seats used.",
                    caps.member_count
                ));
                self.collab.members.notice = None;
                cx.notify();
                return;
            }
        }
        let Some((scope, workspace_id, mut port, generation, auth_generation)) =
            self.begin_members_op(cx)
        else {
            return;
        };
        self.collab.members.notice = None;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port.invite_by_emails(&scope, &workspace_id, &emails).await;
            let _ = shell.update(cx, |this, cx| {
                this.finish_members_op(
                    port,
                    &scope,
                    &workspace_id,
                    generation,
                    auth_generation,
                    result,
                    true,
                    |this, outcomes, cx| {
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
                        if invited > 0 {
                            this.collab.members.invite_clear_seq =
                                this.collab.members.invite_clear_seq.wrapping_add(1);
                            this.collab.members.notice = Some(if invited == 1 {
                                "Sent 1 invitation.".to_owned()
                            } else {
                                format!("Sent {invited} invitations.")
                            });
                            this.reload_workspace_members_preserving_feedback(cx);
                        }
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub fn create_workspace_invite_link(&mut self, cx: &mut Context<Self>) {
        let can_manage = self
            .collab
            .members
            .capabilities
            .as_ref()
            .is_some_and(|caps| caps.users_manage);
        if !can_manage {
            return;
        }
        let ttl = self.collab.members.invite_ttl();
        let Some((scope, workspace_id, mut port, generation, auth_generation)) =
            self.begin_members_op(cx)
        else {
            return;
        };
        self.collab.members.copied_link = false;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port.create_invite_link(&scope, &workspace_id, ttl).await;
            let _ = shell.update(cx, |this, cx| {
                this.finish_members_op(
                    port,
                    &scope,
                    &workspace_id,
                    generation,
                    auth_generation,
                    result,
                    false,
                    |this, info, _| {
                        this.collab.members.invite_link = Some(info);
                        this.collab.members.notice = Some(
                            affine_i18n::Key::SettingsWorkspaceInviteLinkCreated
                                .t(this.state.locale())
                                .to_owned(),
                        );
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub fn revoke_workspace_invite_link(&mut self, cx: &mut Context<Self>) {
        let can_manage = self
            .collab
            .members
            .capabilities
            .as_ref()
            .is_some_and(|caps| caps.users_manage);
        if !can_manage {
            return;
        }
        let Some((scope, workspace_id, mut port, generation, auth_generation)) =
            self.begin_members_op(cx)
        else {
            return;
        };

        cx.spawn(async move |shell, cx| {
            let result = port.revoke_invite_link(&scope, &workspace_id).await;
            let _ = shell.update(cx, |this, cx| {
                this.finish_members_op(
                    port,
                    &scope,
                    &workspace_id,
                    generation,
                    auth_generation,
                    result,
                    false,
                    |this, (), _| {
                        this.collab.members.invite_link = None;
                        this.collab.members.copied_link = false;
                        this.collab.members.notice = Some(
                            affine_i18n::Key::SettingsWorkspaceInviteLinkRevoked
                                .t(this.state.locale())
                                .to_owned(),
                        );
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub fn approve_workspace_member(&mut self, user_id: String, cx: &mut Context<Self>) {
        if !self.member_action_allowed(&user_id, MemberRowAction::Approve) {
            return;
        }
        let Some((scope, workspace_id, mut port, generation, auth_generation)) =
            self.begin_members_op(cx)
        else {
            return;
        };

        cx.spawn(async move |shell, cx| {
            let id = MemberUserId(user_id);
            let result = port.approve_member(&scope, &workspace_id, &id).await;
            let _ = shell.update(cx, |this, cx| {
                this.finish_members_op(
                    port,
                    &scope,
                    &workspace_id,
                    generation,
                    auth_generation,
                    result,
                    false,
                    |this, (), cx| {
                        this.collab.members.notice = Some(
                            affine_i18n::Key::SettingsWorkspaceMemberApproved
                                .t(this.state.locale())
                                .to_owned(),
                        );
                        this.reload_workspace_members_preserving_feedback(cx);
                    },
                    cx,
                );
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
        let action = match role {
            WorkspaceRole::Admin => MemberRowAction::MakeAdmin,
            WorkspaceRole::Collaborator => MemberRowAction::MakeCollaborator,
            WorkspaceRole::Owner | WorkspaceRole::External => return,
        };
        if !self.member_action_allowed(&user_id, action) {
            return;
        }
        let Some((scope, workspace_id, mut port, generation, auth_generation)) =
            self.begin_members_op(cx)
        else {
            return;
        };

        cx.spawn(async move |shell, cx| {
            let id = MemberUserId(user_id);
            let result = port
                .update_member_role(&scope, &workspace_id, &id, role)
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.finish_members_op(
                    port,
                    &scope,
                    &workspace_id,
                    generation,
                    auth_generation,
                    result,
                    false,
                    |this, (), cx| {
                        this.collab.members.notice = Some(
                            affine_i18n::Key::SettingsWorkspaceMemberRoleUpdated
                                .t(this.state.locale())
                                .to_owned(),
                        );
                        this.reload_workspace_members_preserving_feedback(cx);
                    },
                    cx,
                );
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
            || !self.member_action_allowed(&user_id, MemberRowAction::TransferOwner)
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
            || !self.member_action_allowed(&user_id, MemberRowAction::Remove)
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
        let (user_id, action) = match confirm {
            MemberConfirm::TransferOwnership { user_id, .. } => {
                (user_id, MemberRowAction::TransferOwner)
            }
            MemberConfirm::RevokeMember { user_id, .. } => (user_id, MemberRowAction::Remove),
            MemberConfirm::LeaveGuard { .. } => return,
        };
        if !self.member_action_allowed(&user_id, action) {
            cx.notify();
            return;
        }
        let Some((scope, workspace_id, mut port, generation, auth_generation)) =
            self.begin_members_op(cx)
        else {
            return;
        };

        cx.spawn(async move |shell, cx| {
            let id = MemberUserId(user_id);
            let (result, notice) = if action == MemberRowAction::TransferOwner {
                (
                    port.transfer_ownership(&scope, &workspace_id, &id).await,
                    "Ownership transferred.",
                )
            } else {
                (
                    port.revoke_member(&scope, &workspace_id, &id).await,
                    "Member removed.",
                )
            };
            let _ = shell.update(cx, |this, cx| {
                this.finish_members_op(
                    port,
                    &scope,
                    &workspace_id,
                    generation,
                    auth_generation,
                    result,
                    false,
                    |this, (), cx| {
                        this.collab.members.notice = Some(notice.to_owned());
                        this.reload_workspace_members_preserving_feedback(cx);
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    #[allow(clippy::type_complexity)]
    fn begin_members_op(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(
        AccountScope,
        String,
        Box<dyn affine_client::remote::WorkspaceMembersPort>,
        u64,
        super::AuthErrorOrigin,
    )> {
        if self.collab.members.is_busy() {
            return None;
        }
        let (scope, workspace_id, _, _) = self.active_cloud_workspace()?;
        let port = self.collab_runtime.members.take()?;
        let generation = self.collab.members.generation;
        let auth_origin = self.cloud.auth_origin(&scope);
        self.collab.members.busy = true;
        self.collab.members.error = None;
        cx.notify();
        Some((scope, workspace_id, port, generation, auth_origin))
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_members_op<T>(
        &mut self,
        port: Box<dyn affine_client::remote::WorkspaceMembersPort>,
        scope: &affine_store::AccountScope,
        workspace_id: &str,
        generation: u64,
        auth_origin: super::AuthErrorOrigin,
        result: Result<T, RemoteError>,
        require_same_workspace: bool,
        on_ok: impl FnOnce(&mut Self, T, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        self.collab_runtime.members = Some(port);
        self.collab.members.busy = false;
        let same_auth = self.cloud.auth_origin(scope) == auth_origin;
        let same_workspace = !require_same_workspace
            || self
                .active_cloud_workspace()
                .is_some_and(|(s, ws, _, _)| s == *scope && ws == workspace_id);
        let current = self.collab.members.generation == generation && same_auth && same_workspace;
        match result {
            Ok(value) if current => on_ok(self, value, cx),
            Ok(_) => {}
            Err(error) => {
                if current {
                    self.collab.members.error = Some(error.to_string());
                }
                self.forward_cloud_remote_error(
                    scope,
                    auth_origin,
                    super::RemoteErrorScope::Workspace(workspace_id.to_owned()),
                    &error,
                    cx,
                );
            }
        }
        self.drain_pending_invite_preview(cx);
        cx.notify();
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod invite_validation_tests {
    use affine_client::{
        AccountAccess, HostKind, WorkspaceSession,
        remote::{RemoteWorkspace, WorkspaceCapabilities},
    };
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point,
        px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, DesktopShellView, WorkspaceKind, cloud::DesktopCloudAccount,
        register_desktop_fonts,
    };

    #[test]
    fn invite_members_validates_emails_and_seat_limit_without_clearing_input() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .unwrap()
        });

        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let scope = AccountScope {
                        origin: CanonicalOrigin::parse("https://cloud.example.com/").unwrap(),
                        user_id: "owner-1".into(),
                    };
                    let idx = shell.state.store.active_workspace_idx;
                    let ws_id = shell.state.store.workspaces[idx].id.clone();
                    shell.state.store.workspaces[idx].kind = WorkspaceKind::Cloud;
                    let session = WorkspaceSession::new(
                        "ws-cloud",
                        "owner-1",
                        1,
                        HostKind::Native,
                        "invite-test",
                        "https://cloud.example.com/",
                        1,
                    )
                    .unwrap();
                    shell
                        .cloud
                        .access
                        .insert(scope.clone(), AccountAccess::Active);
                    shell.cloud.accounts.insert(
                        scope.clone(),
                        DesktopCloudAccount {
                            profile: None,
                            workspaces: vec![RemoteWorkspace {
                                id: "ws-cloud".into(),
                                name: "Team".into(),
                                read_only: false,
                            }],
                        },
                    );
                    shell.cloud.binding = Some(crate::cloud::CloudBinding {
                        scope: scope.clone(),
                        remote_id: "ws-cloud".into(),
                        shell_id: ws_id,
                        session: std::sync::Arc::new(std::sync::Mutex::new(session)),
                        editor_updates: crate::doc_store::PendingUpdates::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                    });
                    shell.collab.members.workspace = Some((scope, "ws-cloud".into()));
                    shell.collab.members.capabilities = Some(WorkspaceCapabilities {
                        users_read: true,
                        users_manage: true,
                        administrators_manage: true,
                        transfer_owner: true,
                        is_owner: true,
                        is_admin: true,
                        seat_limit: Some(2),
                        member_count: 1,
                        is_team: false,
                        is_selfhosted: false,
                    });

                    // Table-driven JS email-regex parity checks.
                    for (addr, expected) in [
                        ("alice@example.com", true),
                        ("first.last+tag@sub-domain.co.uk", true),
                        ("not-an-email", false),
                        ("a@x..com", false),
                        ("a@example.c", false),
                        ("a@x_1.com", false),
                        ("a..b@example.com", false),
                        (".a@example.com", false),
                    ] {
                        assert_eq!(
                            super::super::collab::is_valid_invite_email(addr),
                            expected,
                            "email validation mismatch for {addr}"
                        );
                    }

                    let seq_before = shell.collab.members.invite_clear_seq;

                    // Invalid email sets error and must NOT bump invite_clear_seq.
                    shell.invite_members_by_emails("a@x..com".into(), cx);
                    assert!(shell.collab.members.error.is_some());
                    assert_eq!(shell.collab.members.invite_clear_seq, seq_before);

                    // Non-team workspace: exceeding remaining seats (1 remaining, 2 distinct
                    // emails) sets error and must NOT bump invite_clear_seq.
                    shell.collab.members.error = None;
                    shell.invite_members_by_emails("a@example.com, b@example.com".into(), cx);
                    assert!(shell.collab.members.error.is_some());
                    assert_eq!(shell.collab.members.invite_clear_seq, seq_before);

                    // Case-insensitive duplicate emails deduplicate to 1 email (within seat limit),
                    // so validation passes without setting an error.
                    shell.collab.members.error = None;
                    shell.invite_members_by_emails(
                        "Alice@Example.com, alice@example.com".into(),
                        cx,
                    );
                    assert!(
                        shell.collab.members.error.is_none(),
                        "duplicate emails should deduplicate to 1 and pass seat limit check"
                    );
                    assert_eq!(shell.collab.members.invite_clear_seq, seq_before);

                    // Team workspace (`is_team == true`): seat_limit pre-check is skipped, matching
                    // JS `0.27.5` `cloud-members-panel.tsx:204-216`.
                    shell.collab.members.capabilities.as_mut().unwrap().is_team = true;
                    shell.collab.members.error = None;
                    shell.invite_members_by_emails("a@example.com, b@example.com".into(), cx);
                    assert!(
                        shell.collab.members.error.is_none(),
                        "team workspace must not pre-block invites by seat_limit"
                    );
                    assert_eq!(shell.collab.members.invite_clear_seq, seq_before);
                })
                .unwrap();
        });
    }
}
