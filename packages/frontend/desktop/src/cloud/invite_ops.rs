//! Workspace invitation accept async orchestration (`open_invite`, sign-in return, `accept_invite`).

use affine_client::{
    auth::AccountAccess,
    remote::{InviteToken, MemberInviteStatus, RemoteError, RemoteWorkspace},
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
            error: missing_port
                .then(|| "Workspace invitations are unavailable in this session.".to_owned()),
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
                invite.error =
                    Some("Workspace invitations are unavailable in this session.".to_owned());
            }
            cx.notify();
            return;
        };
        cx.spawn(async move |shell, cx| {
            let result = port.preview_invite(&scope, &token).await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                let Some(invite) = this.collab.invite.as_mut() else {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                };
                if invite.generation != generation {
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

    pub fn accept_current_invite(&mut self, cx: &mut Context<Self>) {
        let Some(invite) = self.collab.invite.as_ref() else {
            return;
        };
        if invite.is_busy() {
            return;
        }
        let Some(scope) = self.active_scope_for_origin(&invite.origin) else {
            return;
        };
        let token = invite.token.clone();
        let generation = invite.generation;
        let preview_ws = invite
            .preview
            .as_ref()
            .map(|p| (p.workspace_id.clone(), p.workspace_name.clone()));
        let Some(mut port) = self.collab_runtime.members.take() else {
            return;
        };
        if let Some(invite) = self.collab.invite.as_mut() {
            invite.accepting = true;
            invite.error = None;
        }
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port.accept_invite(&scope, &token).await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.members = Some(port);
                let Some(invite) = this.collab.invite.as_mut() else {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                };
                if invite.generation != generation {
                    this.drain_pending_invite_preview(cx);
                    cx.notify();
                    return;
                }
                invite.accepting = false;
                match result {
                    Ok(MemberInviteStatus::Accepted) => {
                        let ws_name = preview_ws.as_ref().and_then(|(_, name)| name.clone());
                        if let Some((ws_id, name)) = preview_ws {
                            let display_name = name
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or("Workspace")
                                .to_owned();
                            let remote = RemoteWorkspace {
                                id: ws_id.clone(),
                                name: display_name,
                                read_only: false,
                            };
                            let account = this.cloud.accounts.entry(scope.clone()).or_default();
                            if let Some(existing) =
                                account.workspaces.iter_mut().find(|w| w.id == ws_id)
                            {
                                *existing = remote.clone();
                            } else {
                                account.workspaces.push(remote.clone());
                            }
                            if let Some(runtime) = this.cloud_runtime.as_mut() {
                                runtime.add_workspace_for_scope(&scope, remote);
                            }
                        }
                        invite.outcome = Some(InviteOutcomeKind::Accepted(ws_name));
                    }
                    Ok(other) => {
                        invite.outcome = Some(InviteOutcomeKind::Status(other));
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
                        invite.error = Some(error.to_string());
                    }
                }
                this.drain_pending_invite_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
