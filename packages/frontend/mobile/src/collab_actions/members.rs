//! Members, invitations, invitation links, and `Leave workspace`.

use affine_client::remote::{
    AcceptInviteOutcome, InviteEntryStatus, InviteToken, MemberInviteStatus, MemberQuery,
    MemberRowAction, MemberUserId, WorkspaceRole,
};
use affine_i18n::Key;
use affine_store::CanonicalOrigin;
use ui::Context;

use super::{CollabAuthTarget, CollabError, CollabReply, CollabResult, members_port};
use crate::{
    MobileShellView,
    state::{
        CollabMessage, InviteResult, LeaveChoice, LeaveStep, MEMBER_PAGE_SIZE, MemberAction,
        MobileSheet, workspace_pending_updates,
    },
};

impl MobileShellView {
    /// Open `Members` for the active cloud workspace and read its first page.
    pub(crate) fn open_members_action(&mut self, trigger: Option<&str>, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx);
        if self.state.open_members_sheet(trigger, now_ms) {
            self.load_members_action(cx);
        }
    }

    /// Read the capabilities, the first member page, and the invitation link again.
    pub(crate) fn load_members_action(&mut self, cx: &mut Context<Self>) {
        self.read_members_action(None, cx);
    }

    pub(crate) fn load_more_members_action(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &self.state.collab.members else {
            return;
        };
        let (scope, ws) = (panel.scope.clone(), panel.workspace_id.clone());
        let skip = panel.members.len() as u32;
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    let query = MemberQuery {
                        skip,
                        take: MEMBER_PAGE_SIZE,
                        query: None,
                    };
                    let port = members_port(host)?;
                    Ok(CollabReply::MemberPage(
                        port.list_members(&scope, &ws, query).await?,
                    ))
                })
            }),
            Box::new(|shell, result, _| shell.apply_members_reply(result, None)),
            cx,
        );
    }

    /// Apply a members answer. `done` is the message of a change that succeeded.
    fn apply_members_reply(&mut self, result: CollabResult, done: Option<CollabMessage>) {
        let error = match &result {
            Err(error) => Some(self.collab_error_message(error)),
            Ok(_) => None,
        };
        let Some(panel) = &mut self.state.collab.members else {
            return;
        };
        match result {
            Ok(CollabReply::Members {
                capabilities,
                page,
                link,
            }) => {
                panel.capabilities = Some(capabilities);
                panel.total_count = page.total_count;
                panel.has_more = page.has_more;
                panel.members = page.members;
                panel.invite_link = link;
                panel.selected = None;
                panel.confirm = None;
                if done.is_some() {
                    panel.message = done;
                }
            }
            Ok(CollabReply::MemberPage(page)) => {
                panel.total_count = page.total_count;
                panel.has_more = page.has_more;
                panel.members.extend(page.members);
            }
            Ok(CollabReply::Link(link)) => {
                panel.invite_link = Some(link);
                panel.message = None;
            }
            Ok(_) => panel.message = done,
            Err(_) => panel.message = error,
        }
    }

    fn can_manage_member_invites(&self) -> bool {
        if self.state.collab.is_busy() || self.state.active_sheet != MobileSheet::Members {
            return false;
        }
        let Some(panel) = &self.state.collab.members else {
            return false;
        };
        let target = self.state.active_cloud_target();
        target.as_ref().map(|(scope, ws, _)| (scope, ws))
            == Some((&panel.scope, &panel.workspace_id))
            && self.state.cloud.effective_access(&panel.scope)
                == affine_client::AccountAccess::Active
            && panel.can_invite()
    }

    /// Invite the address in the invitation field.
    pub(crate) fn send_invite_action(&mut self, cx: &mut Context<Self>) {
        if !self.can_manage_member_invites() {
            return;
        }
        let locale = self.state.locale();
        let email = self.state.collab.invite_email.text.trim().to_string();
        let Some(panel) = &mut self.state.collab.members else {
            return;
        };
        if !email.contains('@') || email.starts_with('@') || email.ends_with('@') {
            panel.message = Some(CollabMessage::error(
                Key::MobileCollabInvalidEmail.t(locale),
            ));
            return;
        }
        let (scope, ws) = (panel.scope.clone(), panel.workspace_id.clone());
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    let port = members_port(host)?;
                    let emails = [email];
                    Ok(CollabReply::Invited(
                        port.invite_by_emails(&scope, &ws, &emails).await?,
                    ))
                })
            }),
            Box::new(|shell, result, cx| {
                let locale = shell.state.locale();
                let done = match &result {
                    Ok(CollabReply::Invited(outcomes)) => {
                        outcomes.first().map(|o| match &o.status {
                            InviteEntryStatus::Invited => CollabMessage::info(
                                affine_i18n::mobile_collab_invite_sent(locale, &o.email),
                            ),
                            InviteEntryStatus::Failed(error) => CollabMessage::error(format!(
                                "{} · {}",
                                affine_i18n::mobile_collab_invite_failed(locale, &o.email),
                                crate::state::collab_error_text(error, locale)
                            )),
                        })
                    }
                    _ => None,
                };
                let invited = done.as_ref().is_some_and(|m| !m.error);
                shell.apply_members_reply(result, done);
                if invited {
                    shell.state.collab.invite_email.clear();
                    shell.load_members_after_change(None, cx);
                }
            }),
            cx,
        );
    }

    /// Read the members again after a change, and keep `done` as the message.
    fn load_members_after_change(&mut self, done: Option<CollabMessage>, cx: &mut Context<Self>) {
        let keep = done.or_else(|| {
            self.state
                .collab
                .members
                .as_ref()
                .and_then(|p| p.message.clone())
        });
        self.read_members_action(keep, cx);
    }

    fn read_members_action(&mut self, keep: Option<CollabMessage>, cx: &mut Context<Self>) {
        let Some(panel) = &self.state.collab.members else {
            return;
        };
        let (scope, ws) = (panel.scope.clone(), panel.workspace_id.clone());
        let permission_generation = self.mention_permission_generation(&scope, &ws);
        let permission = std::rc::Rc::new(std::cell::RefCell::new(None));
        let fetched_permission = permission.clone();
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    let port = members_port(host)?;
                    let capabilities = port.workspace_capabilities(&scope, &ws).await?;
                    *fetched_permission.borrow_mut() = Some(capabilities.clone());
                    let query = MemberQuery {
                        skip: 0,
                        take: MEMBER_PAGE_SIZE,
                        query: None,
                    };
                    let page = port.list_members(&scope, &ws, query).await?;
                    let link = if capabilities.users_manage {
                        port.get_invite_link(&scope, &ws).await?
                    } else {
                        None
                    };
                    Ok(CollabReply::Members {
                        capabilities,
                        page,
                        link,
                    })
                })
            }),
            Box::new(move |shell, result, cx| {
                if let Some(caps) = permission.take() {
                    shell.sync_mention_invite_permission(
                        permission_generation,
                        caps.users_manage,
                        cx,
                    );
                    if let Some(panel) = &mut shell.state.collab.members {
                        panel.capabilities = Some(caps);
                    }
                }
                shell.apply_members_reply(result, keep);
            }),
            cx,
        );
    }

    pub(crate) fn create_invite_link_action(&mut self, cx: &mut Context<Self>) {
        if !self.can_manage_member_invites() {
            return;
        }
        let Some(panel) = &self.state.collab.members else {
            return;
        };
        let (scope, ws, ttl) = (
            panel.scope.clone(),
            panel.workspace_id.clone(),
            panel.link_ttl,
        );
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    let port = members_port(host)?;
                    Ok(CollabReply::Link(
                        port.create_invite_link(&scope, &ws, ttl).await?,
                    ))
                })
            }),
            Box::new(|shell, result, _| shell.apply_members_reply(result, None)),
            cx,
        );
    }

    pub(crate) fn revoke_invite_link_action(&mut self, cx: &mut Context<Self>) {
        if !self.can_manage_member_invites() {
            return;
        }
        let Some(panel) = &self.state.collab.members else {
            return;
        };
        let (scope, ws) = (panel.scope.clone(), panel.workspace_id.clone());
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    members_port(host)?.revoke_invite_link(&scope, &ws).await?;
                    Ok(CollabReply::Done)
                })
            }),
            Box::new(|shell, result, _| {
                let revoked = result.is_ok();
                shell.apply_members_reply(result, None);
                if revoked && let Some(panel) = &mut shell.state.collab.members {
                    panel.invite_link = None;
                }
            }),
            cx,
        );
    }

    pub(crate) fn copy_invite_link_action(&mut self, cx: &mut Context<Self>) {
        let copied = Key::MobileCollabLinkCopied.t(self.state.locale());
        let Some(panel) = &mut self.state.collab.members else {
            return;
        };
        if let Some(link) = panel.invite_link.as_ref().map(|l| l.link.clone()) {
            panel.message = Some(CollabMessage::info(copied));
            self.copy_to_clipboard(link, cx);
        }
    }

    /// Run `action` on the member at `idx`. A transfer or a removal asks first.
    pub(crate) fn member_action(
        &mut self,
        idx: usize,
        action: MemberAction,
        cx: &mut Context<Self>,
    ) {
        // A request in flight keeps the confirmation and the selection as they are.
        if self.state.collab.is_busy() {
            return;
        }
        let target = self.state.active_cloud_target();
        let Some(panel) = &mut self.state.collab.members else {
            return;
        };
        let permission = match action {
            MemberAction::Approve => MemberRowAction::Approve,
            MemberAction::MakeAdmin => MemberRowAction::MakeAdmin,
            MemberAction::MakeCollaborator => MemberRowAction::MakeCollaborator,
            MemberAction::TransferOwner => MemberRowAction::TransferOwner,
            MemberAction::Remove => MemberRowAction::Remove,
        };
        if self.state.active_sheet != MobileSheet::Members
            || target.as_ref().map(|(scope, ws, _)| (scope, ws))
                != Some((&panel.scope, &panel.workspace_id))
            || self.state.cloud.effective_access(&panel.scope)
                != affine_client::AccountAccess::Active
            || !panel.action_permissions(idx).contains(permission)
        {
            return;
        }
        if action.needs_confirm() && panel.confirm != Some((idx, action)) {
            panel.confirm = Some((idx, action));
            return;
        }
        panel.confirm = None;
        let Some(user) = panel
            .members
            .get(idx)
            .and_then(|m| m.user_id.clone())
            .map(MemberUserId)
        else {
            return;
        };
        let (scope, ws) = (panel.scope.clone(), panel.workspace_id.clone());
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    let port = members_port(host)?;
                    match action {
                        MemberAction::Approve => port.approve_member(&scope, &ws, &user).await,
                        MemberAction::MakeAdmin => {
                            port.update_member_role(&scope, &ws, &user, WorkspaceRole::Admin)
                                .await
                        }
                        MemberAction::MakeCollaborator => {
                            port.update_member_role(&scope, &ws, &user, WorkspaceRole::Collaborator)
                                .await
                        }
                        MemberAction::TransferOwner => {
                            port.transfer_ownership(&scope, &ws, &user).await
                        }
                        MemberAction::Remove => port.revoke_member(&scope, &ws, &user).await,
                    }?;
                    Ok(CollabReply::Done)
                })
            }),
            Box::new(|shell, result, cx| {
                let done = result.is_ok();
                shell.apply_members_reply(result, None);
                if done {
                    shell.load_members_after_change(None, cx);
                }
            }),
            cx,
        );
    }

    /// The `Leave workspace` button and its choices.
    pub(crate) fn leave_workspace_action(
        &mut self,
        choice: Option<LeaveChoice>,
        cx: &mut Context<Self>,
    ) {
        let locale = self.state.locale();
        if self.state.collab.is_busy() {
            return;
        }
        let Some((active_scope, active_id, _)) = self.state.active_cloud_target() else {
            return;
        };
        if self.state.active_sheet != MobileSheet::Members
            || self.state.cloud.effective_access(&active_scope)
                != affine_client::AccountAccess::Active
        {
            return;
        }
        let pending = workspace_pending_updates(self.state.active_workspace());
        let Some(panel) = &mut self.state.collab.members else {
            return;
        };
        if panel.scope != active_scope || panel.workspace_id != active_id || !panel.can_leave() {
            return;
        }
        let choice = match (panel.leave, choice) {
            (None, _) => {
                panel.leave = Some(LeaveStep::Confirm);
                return;
            }
            (Some(_), None) => {
                panel.leave = None;
                return;
            }
            (Some(LeaveStep::Confirm), Some(LeaveChoice::Leave)) if pending > 0 => {
                panel.leave = Some(LeaveStep::Unsynced { pending });
                return;
            }
            (Some(LeaveStep::Unsynced { .. }), Some(LeaveChoice::Leave)) => {
                // `Wait for sync` keeps the workspace and its changes.
                panel.leave = None;
                panel.message = Some(CollabMessage::info(Key::MobileCollabLeaveWaiting.t(locale)));
                return;
            }
            (Some(_), Some(choice)) => choice,
        };
        let (scope, ws) = (panel.scope.clone(), panel.workspace_id.clone());
        let copies = if choice == LeaveChoice::SaveLocalCopy {
            let copies = self.state.build_local_copy_of_workspace(&scope, &ws);
            if copies.is_empty() {
                if let Some(panel) = &mut self.state.collab.members {
                    panel.message = Some(CollabMessage::error(
                        Key::MobileCollabRequestFailed.t(locale),
                    ));
                }
                return;
            }
            copies
        } else {
            Vec::new()
        };
        let (left_scope, left_ws) = (scope.clone(), ws.clone());
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab_commit(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    if !copies.is_empty() {
                        host.persist_local_copy(&scope, &copies)
                            .await
                            .map_err(|_| CollabError::LocalCopy)?;
                    }
                    members_port(host)?.leave_workspace(&scope, &ws).await?;
                    Ok(CollabReply::Left(copies))
                })
            }),
            // The server applied the leave: keep the copies and drop the workspace of this
            // account also when the sheet closed since.
            Box::new(move |shell, result, current, cx| match result {
                Ok(CollabReply::Left(copies)) => {
                    let now_ms = shell.now_ms(cx);
                    shell
                        .state
                        .leave_cloud_workspace(&left_scope, &left_ws, copies, now_ms);
                    #[cfg(not(target_family = "wasm"))]
                    let _ = shell.detach_inactive_workspace(now_ms);
                }
                other if current => shell.apply_members_reply(other, None),
                _ => {}
            }),
            cx,
        );
    }

    /// Open the invitation `token` of the server at `origin`, and preview it when an account
    /// of that server is signed in.
    pub fn open_invite(
        &mut self,
        origin: CanonicalOrigin,
        token: InviteToken,
        cx: &mut Context<Self>,
    ) {
        let now_ms = self.now_ms(cx);
        self.state.open_invite_sheet(origin, token, now_ms);
        self.resume_invite_preview(cx);
        cx.notify();
    }

    /// Preview the open invitation once an account of its server is signed in, also when the
    /// sign-in that the invitation started returns to it.
    pub(crate) fn resume_invite_preview(&mut self, cx: &mut Context<Self>) {
        if self.state.active_sheet != MobileSheet::InviteAccept || self.state.collab.is_busy() {
            return;
        }
        let Some(panel) = self
            .state
            .collab
            .invite
            .as_ref()
            .filter(|p| p.preview.is_none() && p.result.is_none())
        else {
            return;
        };
        let token = panel.token.clone();
        let Some(scope) = self.state.account_for_origin(&panel.origin) else {
            return;
        };
        let auth_target = CollabAuthTarget::account(scope.clone());
        self.spawn_collab(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    Ok(CollabReply::Preview(
                        members_port(host)?.preview_invite(&scope, &token).await?,
                    ))
                })
            }),
            Box::new(Self::apply_invite_reply),
            cx,
        );
    }

    /// Accept the open invitation, or, after an unconfirmed accept, read its status again.
    pub(crate) fn accept_invite_action(&mut self, cx: &mut Context<Self>) {
        if self.state.active_sheet != MobileSheet::InviteAccept || self.state.collab.is_busy() {
            return;
        }
        let Some(panel) = &self.state.collab.invite else {
            return;
        };
        if panel.result.as_ref().is_some_and(InviteResult::is_final) {
            return;
        }
        let token = panel.token.clone();
        let Some(scope) = self.state.account_for_origin(&panel.origin) else {
            let now_ms = self.now_ms(cx);
            self.state.open_sign_in_sheet(
                None,
                Some(MobileSheet::InviteAccept),
                Some("mobile.sheet.invite.accept_btn"),
                now_ms,
            );
            return;
        };
        let key = (scope.clone(), token.as_str().to_owned());
        let confirm = self.state.collab.invite_confirmations.get(&key).cloned();
        let confirm_workspace = confirm.clone();
        let preview = panel
            .preview
            .as_ref()
            .map(|p| (p.workspace_id.clone(), p.workspace_name.clone()));
        let known = preview.as_ref().map(|(id, _)| id.clone());
        let owner = scope.clone();
        let origin = panel.origin.clone();
        let auth_target = CollabAuthTarget::account(scope.clone());
        self.spawn_collab_commit(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    let port = members_port(host)?;
                    let outcome = match &confirm {
                        Some(ws) => port.confirm_invite_acceptance(&scope, &token, ws).await?,
                        None => {
                            port.accept_invite_outcome(&scope, &token, known.as_deref())
                                .await?
                        }
                    };
                    Ok(CollabReply::Accepted(outcome))
                })
            }),
            // A joined workspace lands also when the sheet closed since.
            Box::new(move |shell, result, current, cx| {
                let terminal_error = matches!(&result, Err(CollabError::Remote(error))
                    if InviteResult::from_error(error).is_final());
                match &result {
                    Ok(CollabReply::Accepted(AcceptInviteOutcome::PendingConfirmation {
                        workspace_id,
                        ..
                    })) => {
                        shell
                            .state
                            .collab
                            .invite_confirmations
                            .insert(key, workspace_id.clone());
                    }
                    Ok(CollabReply::Accepted(outcome)) => {
                        if let AcceptInviteOutcome::Accepted { workspace_id } = outcome {
                            let name = preview
                                .filter(|(id, _)| id == workspace_id)
                                .and_then(|(_, name)| name);
                            shell.state.add_joined_workspace(&owner, workspace_id, name);
                        }
                        shell.state.collab.invite_confirmations.remove(&key);
                    }
                    _ if terminal_error => {
                        shell.state.collab.invite_confirmations.remove(&key);
                    }
                    _ => {}
                }
                if current && shell.state.account_for_origin(&origin).as_ref() == Some(&owner) {
                    if result.is_err()
                        && !terminal_error
                        && let Some(workspace_id) = confirm_workspace
                        && let Some(panel) = &mut shell.state.collab.invite
                    {
                        panel.result = Some(InviteResult::PendingConfirmation {
                            scope: owner,
                            workspace_id,
                        });
                    } else {
                        shell.apply_invite_reply(result, cx);
                    }
                }
            }),
            cx,
        );
    }

    fn apply_invite_reply(&mut self, result: CollabResult, _cx: &mut Context<Self>) {
        let Some(panel) = &mut self.state.collab.invite else {
            return;
        };
        match result {
            Ok(CollabReply::Preview(preview)) => {
                // A first visit to a public link has no membership yet (`status: None`).
                panel.result = match preview.status {
                    None | Some(MemberInviteStatus::Pending) => None,
                    Some(MemberInviteStatus::Accepted) => Some(InviteResult::AlreadyMember),
                    Some(status) => Some(InviteResult::from_status(status)),
                };
                panel.preview = Some(preview);
            }
            Ok(CollabReply::Accepted(outcome)) => {
                panel.result = Some(InviteResult::from_outcome(outcome));
            }
            Ok(_) => {}
            Err(CollabError::Remote(error)) => {
                panel.result = Some(InviteResult::from_error(&error))
            }
            Err(_) => panel.result = Some(InviteResult::Failed),
        }
    }

    pub(crate) fn perform_members_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        match node_id {
            "mobile.sheet.members.invite_btn" => self.send_invite_action(cx),
            "mobile.sheet.members.load_more" => self.load_more_members_action(cx),
            "mobile.sheet.members.link_create" => self.create_invite_link_action(cx),
            "mobile.sheet.members.link_copy" => self.copy_invite_link_action(cx),
            "mobile.sheet.members.link_revoke" => self.revoke_invite_link_action(cx),
            "mobile.sheet.members.leave_btn" => self.leave_workspace_action(None, cx),
            "mobile.sheet.members.leave.confirm" => {
                self.leave_workspace_action(Some(LeaveChoice::Leave), cx)
            }
            "mobile.sheet.members.leave.wait" => {
                self.leave_workspace_action(Some(LeaveChoice::Leave), cx)
            }
            "mobile.sheet.members.leave.save_local" => {
                self.leave_workspace_action(Some(LeaveChoice::SaveLocalCopy), cx)
            }
            "mobile.sheet.members.leave.discard" => {
                self.leave_workspace_action(Some(LeaveChoice::Discard), cx)
            }
            id if id.starts_with("mobile.sheet.members.ttl.") => {
                let key = id.trim_start_matches("mobile.sheet.members.ttl.");
                let ttl = crate::state::INVITE_LINK_TTLS
                    .into_iter()
                    .find(|ttl| crate::state::ttl_key(*ttl) == key);
                match (ttl, &mut self.state.collab.members) {
                    (Some(ttl), Some(panel)) => panel.link_ttl = ttl,
                    _ => return false,
                }
            }
            id => {
                let Some(rest) = id.strip_prefix("mobile.sheet.members.member.") else {
                    return false;
                };
                let (idx, action) = rest.split_once('.').unwrap_or((rest, ""));
                let Ok(idx) = idx.parse::<usize>() else {
                    return false;
                };
                let action = [
                    MemberAction::Approve,
                    MemberAction::MakeAdmin,
                    MemberAction::MakeCollaborator,
                    MemberAction::TransferOwner,
                    MemberAction::Remove,
                ]
                .into_iter()
                .find(|a| a.key() == action);
                match (action, &mut self.state.collab.members) {
                    (Some(action), _) => self.member_action(idx, action, cx),
                    (None, Some(panel)) => {
                        panel.selected = (panel.selected != Some(idx)).then_some(idx);
                        panel.confirm = None;
                    }
                    (None, None) => return false,
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{
        AccountAccess,
        remote::{InviteLinkTtl, WorkspaceCapabilities},
    };
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions};
    use ui_tokens::ThemeMode;

    use crate::{
        Locale, MobileShellView, register_mobile_fonts, seed_showcase_state,
        state::{MembersPanel, MobileAccountInfo, MobileSheet},
    };

    #[test]
    fn invite_actions_enforce_sheet_target_access_busy_and_can_invite() {
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://example.com").expect("origin"),
            user_id: "u-owner".into(),
        };
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
        let remote_id = state.active_workspace_id().to_owned();
        let ws = state.active_workspace_mut();
        ws.summary.is_cloud = true;
        ws.scope.account_id = "u-owner".into();
        ws.scope.server_endpoint = "https://example.com".into();
        state.cloud.accounts.insert(
            scope.clone(),
            MobileAccountInfo {
                scope: scope.clone(),
                display_name: "Owner".into(),
                email: "owner@example.com".into(),
                server_id: "srv-1".into(),
                plan_label: "Pro".into(),
                access: AccountAccess::Active,
            },
        );
        state.active_sheet = MobileSheet::Members;

        state.collab.members = Some(MembersPanel {
            workspace_id: remote_id.clone(),
            workspace_name: "Team".into(),
            scope: scope.clone(),
            capabilities: Some(WorkspaceCapabilities {
                users_read: true,
                users_manage: true,
                administrators_manage: false,
                transfer_owner: false,
                is_owner: false,
                is_admin: true,
                seat_limit: None,
                member_count: 1,
                is_team: true,
                is_selfhosted: false,
            }),
            members: Vec::new(),
            total_count: 1,
            has_more: false,
            invite_link: None,
            link_ttl: InviteLinkTtl::OneDay,
            selected: None,
            confirm: None,
            leave: None,
            message: None,
        });
        // Invalid email so an unguarded send_invite_action would mutate `panel.message`.
        state.collab.invite_email.text = "not-an-email".into();

        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let shell = app.update(|cx| {
            register_mobile_fonts(cx).expect("mobile fonts");
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| MobileShellView::new(state, cx))
            })
            .expect("mobile window")
        });

        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    assert!(view.can_manage_member_invites());

                    // 1. Missing invite capability blocks all three actions.
                    view.state
                        .collab
                        .members
                        .as_mut()
                        .unwrap()
                        .capabilities
                        .as_mut()
                        .unwrap()
                        .users_manage = false;
                    assert!(!view.can_manage_member_invites());
                    view.send_invite_action(cx);
                    view.create_invite_link_action(cx);
                    view.revoke_invite_link_action(cx);
                    assert!(
                        view.state
                            .collab
                            .members
                            .as_ref()
                            .unwrap()
                            .message
                            .is_none()
                    );
                    assert!(!view.state.collab.is_busy());
                    view.state
                        .collab
                        .members
                        .as_mut()
                        .unwrap()
                        .capabilities
                        .as_mut()
                        .unwrap()
                        .users_manage = true;

                    // 2. SignedOut account access blocks all three actions.
                    view.state.cloud.accounts.get_mut(&scope).unwrap().access =
                        AccountAccess::SignedOut;
                    assert!(!view.can_manage_member_invites());
                    view.send_invite_action(cx);
                    view.create_invite_link_action(cx);
                    view.revoke_invite_link_action(cx);
                    assert!(
                        view.state
                            .collab
                            .members
                            .as_ref()
                            .unwrap()
                            .message
                            .is_none()
                    );
                    view.state.cloud.accounts.get_mut(&scope).unwrap().access =
                        AccountAccess::Active;

                    // 3. Wrong active sheet blocks all three actions.
                    view.state.active_sheet = MobileSheet::None;
                    assert!(!view.can_manage_member_invites());
                    view.send_invite_action(cx);
                    view.create_invite_link_action(cx);
                    view.revoke_invite_link_action(cx);
                    assert!(
                        view.state
                            .collab
                            .members
                            .as_ref()
                            .unwrap()
                            .message
                            .is_none()
                    );
                    view.state.active_sheet = MobileSheet::Members;

                    // 4. Stale panel workspace target blocks all three actions.
                    view.state.collab.members.as_mut().unwrap().workspace_id = "ws-other".into();
                    assert!(!view.can_manage_member_invites());
                    view.send_invite_action(cx);
                    view.create_invite_link_action(cx);
                    view.revoke_invite_link_action(cx);
                    assert!(
                        view.state
                            .collab
                            .members
                            .as_ref()
                            .unwrap()
                            .message
                            .is_none()
                    );
                    view.state.collab.members.as_mut().unwrap().workspace_id = remote_id.clone();

                    // 5. In-flight collab request (`is_busy`) blocks all three actions.
                    let in_flight = view.state.collab.begin().expect("begin collab");
                    assert!(!view.can_manage_member_invites());
                    view.send_invite_action(cx);
                    view.create_invite_link_action(cx);
                    view.revoke_invite_link_action(cx);
                    assert!(
                        view.state
                            .collab
                            .members
                            .as_ref()
                            .unwrap()
                            .message
                            .is_none()
                    );
                    view.state.collab.finish(in_flight);

                    assert!(view.can_manage_member_invites());
                })
                .expect("window update");
        });
    }
}
