//! Async drivers of the collaboration sheets. Each request checks out the `MobileCloudHost`,
//! calls one host port with real `async fn` futures, and applies the answer only while its
//! generation is current (`state::CollabState`).

mod history;
mod members;

use affine_client::{
    ArchivedHistoryRevert,
    remote::{
        AcceptInviteOutcome, DocHistoryPage, DocHistoryPort, DocHistorySnapshot,
        DocPublicationPort, DocShareState, InviteLinkInfo, InviteOutcome, InvitePreview,
        MemberPage, PublicDocViewMode, RemoteError, RemoteResult, WorkspaceCapabilities,
        WorkspaceMembersPort,
    },
};
use ui::{ClipboardItem, Context};

use crate::{
    MobileShellView,
    cloud_actions::HostCheckout,
    state::{
        CollabMessage, HostFuture, MobileCloudHost, MobileSheet, WorkspaceData, collab_error_text,
    },
};

pub(crate) enum CollabError {
    NotConnected,
    /// The host could not store the local copy of a workspace.
    LocalCopy,
    Remote(RemoteError),
}

impl From<RemoteError> for CollabError {
    fn from(error: RemoteError) -> Self {
        Self::Remote(error)
    }
}

pub(crate) enum CollabReply {
    Members {
        capabilities: WorkspaceCapabilities,
        page: MemberPage,
        link: Option<InviteLinkInfo>,
    },
    MemberPage(MemberPage),
    Done,
    Link(InviteLinkInfo),
    Invited(Vec<InviteOutcome>),
    Preview(InvitePreview),
    Accepted(AcceptInviteOutcome),
    Left(Vec<WorkspaceData>),
    Share(DocShareState),
    History(DocHistoryPage),
    Snapshot(DocHistorySnapshot),
    Archived(ArchivedHistoryRevert),
}

type CollabResult = Result<CollabReply, CollabError>;
type CollabRequest = Box<
    dyn for<'a> FnOnce(&'a mut (dyn MobileCloudHost + 'static)) -> HostFuture<'a, CollabResult>,
>;
type CollabApply =
    Box<dyn FnOnce(&mut MobileShellView, CollabResult, &mut Context<MobileShellView>)>;
/// Applies the answer of a request that changed the server. `current` is `false` when a newer
/// panel replaced the panel of the request: the change still lands, the panel does not.
type CollabCommit =
    Box<dyn FnOnce(&mut MobileShellView, CollabResult, bool, &mut Context<MobileShellView>)>;

pub(crate) fn members_port(
    host: &mut dyn MobileCloudHost,
) -> Result<&mut dyn WorkspaceMembersPort, CollabError> {
    host.members_port().ok_or(CollabError::NotConnected)
}

pub(crate) fn publication_port(
    host: &mut dyn MobileCloudHost,
) -> Result<&mut dyn DocPublicationPort, CollabError> {
    host.publication_port().ok_or(CollabError::NotConnected)
}

pub(crate) fn history_port(
    host: &mut dyn MobileCloudHost,
) -> Result<&mut dyn DocHistoryPort, CollabError> {
    host.history_port().ok_or(CollabError::NotConnected)
}

/// The history port of a host as the sized port that `PreparedHistoryRevert` takes.
pub(crate) struct HostHistoryPort<'a>(pub(crate) &'a mut dyn DocHistoryPort);

impl DocHistoryPort for HostHistoryPort<'_> {
    fn list_doc_histories<'a>(
        &'a mut self,
        scope: &'a affine_store::AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        before: Option<&'a str>,
        take: u32,
    ) -> affine_client::remote::RemoteFuture<'a, DocHistoryPage> {
        self.0
            .list_doc_histories(scope, workspace_id, doc_id, before, take)
    }

    fn fetch_history_snapshot<'a>(
        &'a mut self,
        scope: &'a affine_store::AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a affine_client::remote::DocHistoryEntry,
    ) -> affine_client::remote::RemoteFuture<'a, DocHistorySnapshot> {
        self.0
            .fetch_history_snapshot(scope, workspace_id, doc_id, entry)
    }

    fn archive_before_recover<'a>(
        &'a mut self,
        scope: &'a affine_store::AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a affine_client::remote::DocHistoryEntry,
    ) -> affine_client::remote::RemoteFuture<'a, ()> {
        self.0
            .archive_before_recover(scope, workspace_id, doc_id, entry)
    }
}

impl MobileShellView {
    /// Run `request` on the cloud host and give its answer to `apply` while the request is
    /// current. A tap during another collaboration request does nothing.
    pub(crate) fn spawn_collab(
        &mut self,
        request: CollabRequest,
        apply: CollabApply,
        cx: &mut Context<Self>,
    ) {
        self.spawn_collab_commit(
            request,
            Box::new(|shell, result, current, cx| {
                if current {
                    apply(shell, result, cx);
                }
            }),
            cx,
        );
    }

    /// Run `request` as `spawn_collab` does, and give every answer to `commit`, also after a
    /// newer panel replaced the panel of the request.
    pub(crate) fn spawn_collab_commit(
        &mut self,
        request: CollabRequest,
        commit: CollabCommit,
        cx: &mut Context<Self>,
    ) {
        let Some(shared) = self.cloud_host.clone() else {
            commit(self, Err(CollabError::NotConnected), true, cx);
            return;
        };
        let Some(generation) = self.state.collab.begin() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.collab.finish(generation);
            commit(
                self,
                Err(CollabError::Remote(RemoteError::TransientNetwork)),
                true,
                cx,
            );
            return;
        };
        cx.spawn(async move |view, cx| {
            let result = match checkout.as_mut() {
                Some(host) => request(host).await,
                None => Err(CollabError::NotConnected),
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let current = shell.state.collab.finish(generation);
                commit(shell, result, current, cx);
                shell.resume_collab_sheet(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn resume_collab_sheet(&mut self, cx: &mut Context<Self>) {
        let collab = &self.state.collab;
        if collab.is_busy() {
            return;
        }
        match self.state.active_sheet {
            MobileSheet::Members
                if collab.members.as_ref().is_some_and(|panel| {
                    panel.capabilities.is_none() && panel.message.is_none()
                }) =>
            {
                self.load_members_action(cx)
            }
            MobileSheet::Share
                if collab
                    .share
                    .as_ref()
                    .is_some_and(|panel| panel.share.is_none() && panel.message.is_none()) =>
            {
                self.load_share_action(cx)
            }
            MobileSheet::History => {
                if collab
                    .history
                    .as_ref()
                    .is_some_and(|panel| !panel.loaded && panel.message.is_none())
                {
                    self.load_history_action(false, cx);
                } else {
                    self.resume_queued_history(cx);
                }
            }
            MobileSheet::InviteAccept => self.resume_invite_preview(cx),
            _ => {}
        }
    }

    pub(crate) fn collab_error_message(&self, error: &CollabError) -> CollabMessage {
        let strings = self.state.locale().strings();
        CollabMessage::error(match error {
            CollabError::NotConnected => strings.collab.not_connected.to_string(),
            CollabError::LocalCopy => strings.collab.request_failed.to_string(),
            CollabError::Remote(error) => collab_error_text(error, strings),
        })
    }

    pub(crate) fn copy_to_clipboard(&self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Open `Share` for `doc_id` and read its publication state.
    pub(crate) fn open_share_action(&mut self, doc_id: &str, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx);
        if self
            .state
            .open_share_sheet(doc_id, Some("mobile.page.more_btn"), now_ms)
        {
            self.load_share_action(cx);
        }
    }

    fn load_share_action(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &self.state.collab.share else {
            return;
        };
        let (scope, ws, doc) = (
            panel.scope.clone(),
            panel.workspace_id.clone(),
            panel.doc_id.clone(),
        );
        self.spawn_collab(
            Box::new(move |host| {
                Box::pin(async move {
                    let port = publication_port(host)?;
                    Ok(CollabReply::Share(
                        port.get_doc_share_state(&scope, &ws, &doc).await?,
                    ))
                })
            }),
            Box::new(Self::apply_share_reply),
            cx,
        );
    }

    /// Publish the document in `mode`, or stop publishing it when `mode` is `None`.
    pub(crate) fn set_publication_action(
        &mut self,
        mode: Option<PublicDocViewMode>,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = &self.state.collab.share else {
            return;
        };
        // Publishing needs `can_publish` and a revoke needs `can_unpublish`, as the server
        // reported them for this document.
        let allowed = panel.share.as_ref().is_some_and(|share| match mode {
            Some(_) => share.can_publish,
            None => share.can_unpublish,
        });
        if !allowed
            || self.state.collab.is_busy()
            || !self.state.can_write_doc(&panel.workspace_id, &panel.doc_id)
        {
            return;
        }
        let (scope, ws, doc) = (
            panel.scope.clone(),
            panel.workspace_id.clone(),
            panel.doc_id.clone(),
        );
        self.spawn_collab(
            Box::new(move |host| {
                Box::pin(async move {
                    let port = publication_port(host)?;
                    let state: RemoteResult<DocShareState> = match mode {
                        Some(mode) => port.publish_doc(&scope, &ws, &doc, mode).await,
                        None => port.revoke_public_doc(&scope, &ws, &doc).await,
                    };
                    Ok(CollabReply::Share(state?))
                })
            }),
            Box::new(Self::apply_share_reply),
            cx,
        );
    }

    fn apply_share_reply(&mut self, result: CollabResult, _cx: &mut Context<Self>) {
        let message = match &result {
            Err(error) => Some(self.collab_error_message(error)),
            Ok(_) => None,
        };
        let Some(panel) = &mut self.state.collab.share else {
            return;
        };
        match result {
            Ok(CollabReply::Share(share)) => {
                panel.share = Some(share);
                panel.message = None;
            }
            Ok(_) => {}
            Err(_) => panel.message = message,
        }
    }

    /// Copy the public link of the document of `Share`.
    pub(crate) fn copy_public_link_action(&mut self, cx: &mut Context<Self>) {
        let strings = self.state.locale().strings();
        let Some(panel) = &mut self.state.collab.share else {
            return;
        };
        if let Some(url) = panel.address().to_share_url() {
            panel.message = Some(CollabMessage::info(strings.collab.link_copied));
            self.copy_to_clipboard(url, cx);
        }
    }

    /// Accessibility activation of the collaboration controls, which start host requests.
    pub(crate) fn perform_collab_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.public_view.is_some() {
            return match node_id {
                "mobile.public_doc.back_btn" | "mobile.public_doc.unavailable_back" => {
                    self.close_public_doc();
                    true
                }
                "mobile.public_doc.next_section" => self.turn_public_outline(true),
                "mobile.public_doc.previous_section" => self.turn_public_outline(false),
                _ => false,
            };
        }
        match (self.state.active_sheet, node_id) {
            (MobileSheet::DocActions, "mobile.sheet.doc_action.share") => {
                let Some(doc_id) = self.state.page_doc_id().map(str::to_string) else {
                    return false;
                };
                if !self
                    .state
                    .can_write_doc(self.state.active_workspace_id(), &doc_id)
                {
                    return false;
                }
                self.open_share_action(&doc_id, cx);
                true
            }
            (MobileSheet::DocActions, "mobile.sheet.doc_action.history") => {
                let Some(doc_id) = self.state.page_doc_id().map(str::to_string) else {
                    return false;
                };
                if !self
                    .state
                    .can_write_doc(self.state.active_workspace_id(), &doc_id)
                {
                    return false;
                }
                self.open_history_action(&doc_id, cx);
                true
            }
            (MobileSheet::WorkspaceSelector, "mobile.sheet.ws.members_btn")
                if self.state.active_workspace_is_cloud() =>
            {
                self.open_members_action(Some("mobile.sheet.ws.members_btn"), cx);
                true
            }
            (MobileSheet::Share, "mobile.sheet.share.publish_toggle") => {
                let public = self
                    .state
                    .collab
                    .share
                    .as_ref()
                    .and_then(|p| p.share.as_ref())
                    .map(|s| (s.public, s.mode));
                match public {
                    Some((true, _)) => self.set_publication_action(None, cx),
                    Some((false, mode)) => self.set_publication_action(Some(mode), cx),
                    None => return false,
                }
                true
            }
            (MobileSheet::Share, "mobile.sheet.share.mode.page") => {
                self.set_publish_mode_action(PublicDocViewMode::Page, cx);
                true
            }
            (MobileSheet::Share, "mobile.sheet.share.mode.edgeless") => {
                self.set_publish_mode_action(PublicDocViewMode::Edgeless, cx);
                true
            }
            (MobileSheet::Share, "mobile.sheet.share.copy_link") => {
                self.copy_public_link_action(cx);
                true
            }
            (MobileSheet::Members, id) => self.perform_members_a11y_action(id, cx),
            (MobileSheet::InviteAccept, "mobile.sheet.invite.accept_btn") => {
                self.accept_invite_action(cx);
                true
            }
            (MobileSheet::History, id) => self.perform_history_a11y_action(id, cx),
            _ => false,
        }
    }
}
