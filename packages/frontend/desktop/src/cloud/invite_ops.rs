//! Workspace invitation accept async orchestration (`open_invite`, sign-in return, `accept_invite`).

use affine_client::{
    auth::AccountAccess,
    remote::{AcceptInviteOutcome, InviteToken, MemberInviteStatus, RemoteError, RemoteWorkspace},
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::Context;

use super::{InviteModalState, InviteOutcomeKind};
use crate::DesktopShellView;

impl DesktopShellView {
    pub(crate) fn active_scope_for_origin(&self, origin: &CanonicalOrigin) -> Option<AccountScope> {
        if let Some(scope) = &self.cloud.active_scope
            && &scope.origin == origin
            && self.cloud.access(scope) == AccountAccess::Active
        {
            return Some(scope.clone());
        }
        self.cloud.access.iter().find_map(|(scope, access)| {
            (&scope.origin == origin && *access == AccountAccess::Active).then(|| scope.clone())
        })
    }

    /// Open the workspace invitation modal for `(origin, token)`.
    /// When signed out on `origin`, renders the signed-out prompt with zero network requests.
    pub fn open_invite(
        &mut self,
        origin: CanonicalOrigin,
        token: InviteToken,
        cx: &mut Context<Self>,
    ) {
        self.state.sidebar.dismiss_popups();
        self.collab.next_invite_generation =
            self.collab.next_invite_generation.wrapping_add(1).max(1);
        let generation = self.collab.next_invite_generation;
        self.collab.pending_invite_preview = None;
        let signed_in_scope = self.active_scope_for_origin(&origin);
        let missing_port = signed_in_scope.is_some() && !self.collab.has_members_port;
        let should_load = signed_in_scope.is_some() && self.collab.has_members_port;
        self.collab.invite = Some(InviteModalState {
            origin: origin.clone(),
            token: token.clone(),
            loading: should_load,
            accepting: false,
            preview: None,
            outcome: None,
            error: missing_port.then(|| {
                affine_i18n::Key::CollabSurfacesInviteUnavailable
                    .t(self.state.locale())
                    .to_owned()
            }),
            pending_confirmation: None,
            generation,
        });
        cx.notify();

        if let Some(scope) = signed_in_scope
            && self.collab.has_members_port
        {
            self.fetch_invite_preview(scope, token, generation, cx);
        }
    }

    pub fn start_sign_in_for_invite(&mut self, cx: &mut Context<Self>) {
        if self.cloud.busy {
            return;
        }
        let Some(invite) = self.collab.invite.take() else {
            return;
        };
        let origin = invite.origin.clone();
        self.collab.pending_invite = Some((invite.origin, invite.token));
        self.open_cloud_sign_in(Some(origin), None, String::new(), cx);
    }

    pub(crate) fn resume_pending_invite_after_sign_in(
        &mut self,
        scope: &AccountScope,
        cx: &mut Context<Self>,
    ) {
        let matches = self
            .collab
            .pending_invite
            .as_ref()
            .is_some_and(|(origin, _)| origin == &scope.origin);
        if matches && let Some((origin, token)) = self.collab.pending_invite.take() {
            self.open_invite(origin, token, cx);
        }
    }

    pub fn close_invite_modal(&mut self, cx: &mut Context<Self>) {
        self.collab.invite = None;
        self.collab.pending_invite = None;
        self.collab.pending_invite_preview = None;
        cx.notify();
    }

    pub(crate) fn drain_pending_invite_preview(&mut self, cx: &mut Context<Self>) {
        if self.collab_runtime.members.is_none() {
            return;
        }
        let Some((scope, token, generation)) = self.collab.pending_invite_preview.take() else {
            return;
        };
        if self
            .collab
            .invite
            .as_ref()
            .is_some_and(|invite| invite.generation == generation)
        {
            self.fetch_invite_preview(scope, token, generation, cx);
        }
    }

    fn fetch_invite_preview(
        &mut self,
        scope: AccountScope,
        token: InviteToken,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(mut port) = self.collab_runtime.members.take() else {
            if self.collab.has_members_port {
                self.collab.pending_invite_preview = Some((scope, token, generation));
                if let Some(invite) = self.collab.invite.as_mut()
                    && invite.generation == generation
                {
                    invite.loading = true;
                    invite.error = None;
                }
            } else if let Some(invite) = self.collab.invite.as_mut() {
                invite.loading = false;
                invite.error = Some(
                    affine_i18n::Key::CollabSurfacesInviteUnavailable
                        .t(self.state.locale())
                        .to_owned(),
                );
            }
            cx.notify();
            return;
        };
        let auth_origin = self.cloud.auth_origin(&scope);
        cx.spawn(async move |shell, cx| {
            let result = port.preview_invite(&scope, &token).await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                if let Err(error) = &result {
                    // Invite previews carry no workspace membership; never forward
                    // `PermissionRevoked` with `workspace_id: None`.
                    this.forward_cloud_remote_error(
                        &scope,
                        auth_origin,
                        super::RemoteErrorScope::SessionOnly,
                        error,
                        cx,
                    );
                }
                let same_auth = this.cloud.auth_origin(&scope) == auth_origin;
                let Some(invite) = this.collab.invite.as_mut() else {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                };
                if invite.generation != generation || !same_auth {
                    if invite.generation == generation {
                        invite.loading = false;
                    }
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                invite.loading = false;
                match result {
                    Ok(preview) => {
                        invite.preview = Some(preview);
                        invite.error = None;
                    }
                    Err(RemoteError::InvalidOrExpiredInvite) => {
                        invite.outcome = Some(InviteOutcomeKind::ExpiredOrRevoked);
                    }
                    Err(RemoteError::InviteAccountMismatch) => {
                        invite.outcome = Some(InviteOutcomeKind::OtherAccount);
                    }
                    Err(error) => {
                        invite.error = Some(error.to_string());
                    }
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Accept the open invitation, or, after an unconfirmed accept, read its status again.
    pub fn accept_current_invite(&mut self, cx: &mut Context<Self>) {
        let Some(invite) = self.collab.invite.as_ref() else {
            return;
        };
        if invite.is_busy() || invite.outcome.is_some() {
            return;
        }
        let Some(scope) = self.active_scope_for_origin(&invite.origin) else {
            return;
        };
        let token = invite.token.clone();
        let key = (scope.clone(), token.as_str().to_owned());
        let confirm_workspace = self.collab.invite_confirmations.get(&key).cloned();
        let generation = invite.generation;
        let preview = invite
            .preview
            .as_ref()
            .map(|p| (p.workspace_id.clone(), p.workspace_name.clone()));
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        let auth_origin = self.cloud.auth_origin(&scope);
        if let Some(invite) = self.collab.invite.as_mut() {
            invite.accepting = true;
            invite.error = None;
        }
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let known_workspace = preview.as_ref().map(|(id, _)| id.as_str());
            let result = match confirm_workspace.as_deref() {
                Some(workspace_id) => {
                    port.confirm_invite_acceptance(&scope, &token, workspace_id)
                        .await
                }
                None => {
                    port.accept_invite_outcome(&scope, &token, known_workspace)
                        .await
                }
            };
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                if let Err(error) = &result {
                    // Invite acceptance permission denials must never seal the whole account.
                    this.forward_cloud_remote_error(
                        &scope,
                        auth_origin,
                        super::RemoteErrorScope::SessionOnly,
                        error,
                        cx,
                    );
                }
                let same_auth = this.cloud.auth_origin(&scope) == auth_origin;
                if same_auth {
                    match &result {
                        Ok(AcceptInviteOutcome::PendingConfirmation { workspace_id, .. }) => {
                            this.collab
                                .invite_confirmations
                                .insert(key, workspace_id.clone());
                        }
                        Ok(_) => {
                            this.collab.invite_confirmations.remove(&key);
                        }
                        Err(
                            RemoteError::AlreadyMember
                            | RemoteError::SeatLimitExceeded
                            | RemoteError::InvalidOrExpiredInvite
                            | RemoteError::InviteAccountMismatch,
                        ) => {
                            this.collab.invite_confirmations.remove(&key);
                        }
                        Err(_) => {}
                    }
                }
                let is_current_account = same_auth
                    && this.active_scope_for_origin(&scope.origin).as_ref() == Some(&scope);
                if is_current_account
                    && let Ok(AcceptInviteOutcome::Accepted { workspace_id }) = &result
                {
                    let name = preview
                        .as_ref()
                        .filter(|(id, _)| id == workspace_id)
                        .and_then(|(_, name)| name.clone());
                    this.add_joined_workspace(&scope, workspace_id, name.as_deref());
                }
                let current = this
                    .collab
                    .invite
                    .as_mut()
                    .filter(|invite| invite.generation == generation);
                if let Some(invite) = current {
                    invite.accepting = false;
                    if is_current_account {
                        apply_accept_result(invite, &scope, result, preview, confirm_workspace);
                    }
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Add the workspace that `scope` joined to its account. A signed-out or locked account
    /// gets nothing, so a late answer never writes into another account.
    fn add_joined_workspace(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
        name: Option<&str>,
    ) {
        if self.cloud.access(scope) != AccountAccess::Active {
            return;
        }
        let remote = RemoteWorkspace {
            id: workspace_id.to_owned(),
            name: name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Workspace")
                .to_owned(),
            read_only: false,
        };
        self.record_collab_catalog_change(scope, workspace_id, Some(remote));
    }
}

fn apply_accept_result(
    invite: &mut InviteModalState,
    scope: &AccountScope,
    result: Result<AcceptInviteOutcome, RemoteError>,
    preview: Option<(String, Option<String>)>,
    confirm_workspace: Option<String>,
) {
    invite.pending_confirmation = None;
    match result {
        Ok(AcceptInviteOutcome::Accepted { workspace_id }) => {
            let name = preview
                .filter(|(id, _)| id == &workspace_id)
                .and_then(|(_, name)| name);
            invite.outcome = Some(InviteOutcomeKind::Accepted(name));
        }
        Ok(AcceptInviteOutcome::PendingReview { status, .. }) => {
            invite.outcome = Some(InviteOutcomeKind::Status(status));
        }
        Ok(AcceptInviteOutcome::NeedMoreSeat { .. }) => {
            invite.outcome = Some(InviteOutcomeKind::Status(MemberInviteStatus::NeedMoreSeat));
        }
        Ok(AcceptInviteOutcome::PendingConfirmation { workspace_id, .. }) => {
            invite.pending_confirmation = Some((scope.clone(), workspace_id));
            invite.error = Some(
                "The server did not confirm that you joined yet. Accept again to check.".to_owned(),
            );
        }
        Err(RemoteError::AlreadyMember) => {
            invite.outcome = Some(InviteOutcomeKind::AlreadyMember);
        }
        Err(RemoteError::SeatLimitExceeded) => {
            invite.outcome = Some(InviteOutcomeKind::SeatLimitReached);
        }
        Err(RemoteError::InvalidOrExpiredInvite) => {
            invite.outcome = Some(InviteOutcomeKind::ExpiredOrRevoked);
        }
        Err(RemoteError::InviteAccountMismatch) => {
            invite.outcome = Some(InviteOutcomeKind::OtherAccount);
        }
        Err(error) => {
            invite.pending_confirmation = confirm_workspace.map(|id| (scope.clone(), id));
            invite.error = Some(error.to_string());
        }
    }
}
