//! Async drivers of the collaboration sheets. Each request checks out the `MobileCloudHost`,
//! calls one host port with real `async fn` futures, and applies the answer only while its
//! generation is current (`state::CollabState`). The `Comments` sheet and the notification
//! inbox keep sessions of their own (`state::DiscussionState`).

mod comments;
mod history;
mod members;
mod notifications;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use affine_client::{
    ArchivedHistoryRevert,
    remote::{
        AcceptInviteOutcome, DocHistoryPage, DocHistoryPort, DocHistorySnapshot,
        DocPublicationPort, DocShareState, InviteLinkInfo, InviteOutcome, InvitePreview,
        MemberPage, PublicDocViewMode, RemoteError, RemoteResult, WorkspaceCapabilities,
        WorkspaceMembersPort,
    },
};
use affine_i18n::Key;
use affine_store::AccountScope;
use ui::{AsyncApp, ClipboardItem, Context, WeakEntity};

use crate::{
    MobileShellView,
    cloud_actions::HostCheckout,
    state::{
        CollabMessage, HostFuture, MobileCloudHost, MobileSheet, WorkspaceData, collab_error_text,
    },
};

/// How soon a user action tries again for the host that another request holds.
pub(crate) const HOST_RETRY: Duration = Duration::from_millis(250);
/// How many times a user action tries again before it reports a network failure (3 s).
const HOST_RETRIES: u32 = 12;

type SharedHost = Arc<Mutex<Option<Box<dyn MobileCloudHost>>>>;

/// The host for a user action.
pub(crate) enum HostTurn {
    Ready(HostCheckout),
    /// Another request held the host during all of the wait.
    Busy,
    /// The action does not apply any more: its panel, document, or account changed.
    Stale,
}

/// Get the host for a user action. A background read (the change feed of `Comments`, the
/// refresh of the inbox) holds the host during its network call, so a tap in that window does
/// not fail at once. `first` is the checkout of the tap. While another request holds the
/// host, wait `HOST_RETRY` and try again, at most `HOST_RETRIES` times. Before each try,
/// `current` tells whether the action still applies; when it does not, stop at once.
pub(crate) async fn wait_for_host(
    first: Option<HostCheckout>,
    shared: &SharedHost,
    view: &WeakEntity<MobileShellView>,
    cx: &mut AsyncApp,
    mut current: impl FnMut(&mut MobileShellView) -> bool,
) -> HostTurn {
    if let Some(checkout) = first {
        return HostTurn::Ready(checkout);
    }
    for _ in 0..HOST_RETRIES {
        cx.background_executor().timer(HOST_RETRY).await;
        if !view.update(cx, |shell, _| current(shell)).unwrap_or(false) {
            return HostTurn::Stale;
        }
        if let Some(checkout) = HostCheckout::take(shared) {
            return HostTurn::Ready(checkout);
        }
    }
    HostTurn::Busy
}

/// Account and optional workspace ownership of a collaboration request, used to forward
/// `SessionExpired`, `AccountDeleted`, and workspace-scoped `PermissionRevoked` errors to
/// `MobileAppState::forward_remote_auth_error`.
#[derive(Clone, Debug)]
pub(crate) struct CollabAuthTarget {
    pub(crate) scope: AccountScope,
    pub(crate) workspace_id: Option<String>,
}

impl CollabAuthTarget {
    pub(crate) fn workspace(scope: AccountScope, workspace_id: String) -> Self {
        Self {
            scope,
            workspace_id: Some(workspace_id),
        }
    }

    pub(crate) fn account(scope: AccountScope) -> Self {
        Self {
            scope,
            workspace_id: None,
        }
    }
}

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
    /// current. A tap during another collaboration request does nothing. A request waits for
    /// the host that a background read holds (`wait_for_host`).
    pub(crate) fn spawn_collab(
        &mut self,
        auth_target: CollabAuthTarget,
        request: CollabRequest,
        apply: CollabApply,
        cx: &mut Context<Self>,
    ) {
        self.spawn_collab_commit(
            auth_target,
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
        auth_target: CollabAuthTarget,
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
        let auth_epoch = self.state.cloud.session_epoch_for(&auth_target.scope);
        let first = HostCheckout::take(&shared);
        cx.spawn(async move |view, cx| {
            let mut generation = generation;
            let turn = wait_for_host(first, &shared, &view, cx, |shell| {
                // A closed or replaced panel ends the request before it starts. Else the
                // request continues under a new generation, so the panel stays busy.
                let collab = &mut shell.state.collab;
                if !collab.finish(generation) {
                    return false;
                }
                let Some(next) = collab.begin() else {
                    return false;
                };
                generation = next;
                true
            })
            .await;
            let result = match turn {
                HostTurn::Ready(mut checkout) => Some(match checkout.as_mut() {
                    Some(host) => request(host).await,
                    None => Err(CollabError::NotConnected),
                }),
                HostTurn::Busy => Some(Err(RemoteError::TransientNetwork.into())),
                HostTurn::Stale => None,
            };
            let _ = view.update(cx, |shell, cx| {
                let current = shell.state.collab.finish(generation);
                if let Some(result) = result {
                    if let Err(CollabError::Remote(ref err)) = result {
                        let now_ms = shell.now_ms(cx);
                        shell.state.forward_remote_auth_error(
                            &auth_target.scope,
                            auth_epoch,
                            auth_target.workspace_id.as_deref(),
                            err,
                            now_ms,
                        );
                    }
                    commit(shell, result, current, cx);
                }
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

    /// Keep the notification inbox and the comment handlers of the editor in step with the
    /// signed-in account and the shown document. Runs each frame.
    pub(crate) fn sync_discussion(&mut self, cx: &mut Context<Self>) {
        self.sync_notification_inbox(cx);
        self.sync_comment_editor(cx);
        self.sync_inline_mention_context(cx);
    }

    pub(crate) fn collab_error_message(&self, error: &CollabError) -> CollabMessage {
        let locale = self.state.locale();
        CollabMessage::error(match error {
            CollabError::NotConnected => Key::MobileCollabNotConnected.t(locale).to_string(),
            CollabError::LocalCopy => Key::MobileCollabRequestFailed.t(locale).to_string(),
            CollabError::Remote(error) => collab_error_text(error, locale),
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
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab(
            auth_target,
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
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab(
            auth_target,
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

    /// Copy the link of the document of `Share`, appending `?mode=edgeless` in Edgeless view.
    pub(crate) fn copy_public_link_action(&mut self, cx: &mut Context<Self>) {
        let locale = self.state.locale();
        let Some((doc_id, base_url)) = self
            .state
            .collab
            .share
            .as_ref()
            .and_then(|panel| Some((panel.doc_id.clone(), panel.address().to_share_url()?)))
        else {
            return;
        };
        let url = match self.state.page_view_mode(&doc_id) {
            crate::state::DocMode::Edgeless => format!("{base_url}?mode=edgeless"),
            crate::state::DocMode::Page => base_url,
        };
        if let Some(panel) = &mut self.state.collab.share {
            panel.message = Some(CollabMessage::info(Key::MobileCollabLinkCopied.t(locale)));
        }
        self.copy_to_clipboard(url, cx);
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
            (MobileSheet::Share, "mobile.sheet.share.access_trigger") => {
                let busy = self.state.collab.is_busy();
                let Some(panel) = &mut self.state.collab.share else {
                    return false;
                };
                let Some(share) = &panel.share else {
                    return false;
                };
                let can_toggle = if share.public {
                    share.can_unpublish
                } else {
                    share.can_publish
                };
                if busy || !can_toggle {
                    return false;
                }
                panel.access_menu_open = !panel.access_menu_open;
                true
            }
            (MobileSheet::Share, "mobile.sheet.share.access.no_access") => {
                let busy = self.state.collab.is_busy();
                let Some(panel) = &mut self.state.collab.share else {
                    return false;
                };
                panel.access_menu_open = false;
                if busy {
                    return false;
                }
                if panel.share.as_ref().is_some_and(|s| s.public) {
                    self.set_publication_action(None, cx);
                }
                true
            }
            (MobileSheet::Share, "mobile.sheet.share.access.read_only") => {
                let busy = self.state.collab.is_busy();
                let (doc_id, should_publish) = {
                    let Some(panel) = &mut self.state.collab.share else {
                        return false;
                    };
                    panel.access_menu_open = false;
                    if busy {
                        return false;
                    }
                    (
                        panel.doc_id.clone(),
                        panel.share.as_ref().is_some_and(|s| !s.public),
                    )
                };
                if should_publish {
                    let mode = match self.state.page_view_mode(&doc_id) {
                        crate::state::DocMode::Edgeless => PublicDocViewMode::Edgeless,
                        crate::state::DocMode::Page => PublicDocViewMode::Page,
                    };
                    self.set_publication_action(Some(mode), cx);
                }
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
            (MobileSheet::DocActions, "mobile.sheet.doc_action.comments") => {
                let Some(doc_id) = self.state.page_doc_id().map(str::to_string) else {
                    return false;
                };
                self.open_comments_action(&doc_id, Some("mobile.page.more_btn"), cx)
            }
            (MobileSheet::Comments, id) => self.perform_comments_a11y_action(id, cx),
            (MobileSheet::None | MobileSheet::Notifications, id) => {
                self.perform_notifications_a11y_action(id, cx)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{future::ready, rc::Rc};

    use affine_client::{
        Scope, WorkspaceSyncStatus,
        remote::{
            Comment, CommentAuthor, CommentChangePage, CommentDocMode, CommentEntry, CommentTarget,
            CommentsPort, CreateCommentInput, CreateReplyInput, Notification, NotificationKind,
            NotificationLevel, NotificationTarget, NotificationsPort, Page, PageQuery,
            RemoteFuture, Reply, comment_body,
        },
    };
    use affine_store::{AccountScope, CanonicalOrigin};
    use serde_json::Value;
    use ui::{
        AppContext, Application, ApplicationHandle, HeadlessPlatform, WindowHandle, WindowOptions,
    };
    use ui_tokens::ThemeMode;

    use super::{comments::CommentAction, notifications::InboxAction, *};
    use crate::{Locale, MobileDocRecord, WorkspaceSummary, seed_showcase_state, state::DocMode};

    const DOC: &str = "doc-plan";
    const OTHER_DOC: &str = "doc-notes";

    /// An in-memory server that records the changes it receives.
    #[derive(Clone, Default)]
    struct Server(Arc<Mutex<Vec<String>>>);

    impl Server {
        fn calls(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }

        fn change(&self, call: String) -> RemoteFuture<'_, bool> {
            self.0.lock().unwrap().push(call);
            Box::pin(ready(Ok(true)))
        }
    }

    fn page<T>(items: Vec<T>) -> Page<T> {
        Page {
            items,
            start_cursor: Some("start".into()),
            end_cursor: None,
            has_next_page: false,
            total_count: 0,
        }
    }

    fn comment(id: &str) -> Comment {
        Comment {
            entry: CommentEntry {
                id: id.into(),
                author: Some(CommentAuthor {
                    id: "alice".into(),
                    name: "Alice".into(),
                    avatar_url: None,
                }),
                content: comment_body("Plan", None, CommentDocMode::Page),
                created_at_ms: 1_796_640_000_000,
                updated_at_ms: 1_796_640_000_000,
            },
            resolved: false,
            replies: Vec::new(),
        }
    }

    impl CommentsPort for Server {
        fn list_comments<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CommentTarget,
            _: &'a PageQuery,
        ) -> RemoteFuture<'a, Page<Comment>> {
            Box::pin(ready(Ok(page(vec![comment("c-1")]))))
        }

        fn list_comment_changes<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CommentTarget,
            query: &'a PageQuery,
        ) -> RemoteFuture<'a, CommentChangePage> {
            let mut changes = page(Vec::new());
            changes.end_cursor = query.after().map(str::to_owned);
            Box::pin(ready(Ok(CommentChangePage::Changes(changes))))
        }

        fn create_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CreateCommentInput,
        ) -> RemoteFuture<'a, Comment> {
            self.0.lock().unwrap().push("comment".into());
            Box::pin(ready(Ok(comment("c-2"))))
        }

        fn update_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            id: &'a str,
            _: &'a Value,
        ) -> RemoteFuture<'a, bool> {
            self.change(format!("edit {id}"))
        }

        fn delete_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            id: &'a str,
        ) -> RemoteFuture<'a, bool> {
            self.change(format!("delete {id}"))
        }

        fn resolve_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            id: &'a str,
            resolved: bool,
        ) -> RemoteFuture<'a, bool> {
            self.change(format!("resolve {id} {resolved}"))
        }

        fn create_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            input: &'a CreateReplyInput,
        ) -> RemoteFuture<'a, Reply> {
            self.0.lock().unwrap().push("reply".into());
            Box::pin(ready(Ok(Reply {
                entry: comment("r-1").entry,
                comment_id: input.comment_id.clone(),
            })))
        }

        fn update_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            id: &'a str,
            _: &'a Value,
        ) -> RemoteFuture<'a, bool> {
            self.change(format!("edit reply {id}"))
        }

        fn delete_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            id: &'a str,
        ) -> RemoteFuture<'a, bool> {
            self.change(format!("delete reply {id}"))
        }
    }

    impl NotificationsPort for Server {
        fn list_notifications<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a PageQuery,
        ) -> RemoteFuture<'a, Page<Notification>> {
            let unread = Notification {
                id: "n-1".into(),
                kind: NotificationKind::CommentMention,
                level: NotificationLevel::Default,
                read: false,
                created_at_ms: 1_796_640_000_000,
                updated_at_ms: 1_796_640_000_000,
                target: NotificationTarget::default(),
            };
            Box::pin(ready(Ok(page(vec![unread]))))
        }

        fn read_notification<'a>(
            &'a mut self,
            _: &'a AccountScope,
            id: &'a str,
        ) -> RemoteFuture<'a, bool> {
            self.change(format!("read {id}"))
        }

        fn read_all_notifications<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, bool> {
            self.change("read all".into())
        }
    }

    impl MobileCloudHost for Server {
        fn comments_port(&mut self) -> Option<&mut dyn CommentsPort> {
            Some(self)
        }

        fn notifications_port(&mut self) -> Option<&mut dyn NotificationsPort> {
            Some(self)
        }
    }

    fn scope() -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice".into(),
        }
    }

    fn doc(id: &str) -> MobileDocRecord {
        MobileDocRecord {
            id: id.into(),
            title: id.into(),
            body_preview: String::new(),
            tags: Vec::new(),
            updated_date_ms: Some(1_764_310_000_000),
            updated_at_ms: 1_764_310_000_000,
            is_favorite: false,
            trashed: false,
            journal_date: None,
            primary_mode: DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        }
    }

    /// The showcase with Alice signed in and her cloud workspace with two documents.
    fn cloud_state() -> crate::MobileAppState {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
        let scope = scope();
        state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
        state.close_sheet(0.0);
        let mut ws = WorkspaceData::empty(
            Scope::new("alice", scope.origin.as_str(), "ws-team"),
            WorkspaceSummary {
                id: "ws-team".into(),
                name: "Team Space".into(),
                doc_count: 2,
                is_cloud: true,
            },
            Locale::En,
        );
        ws.sync_status = WorkspaceSyncStatus::Synced;
        ws.docs_mut().extend([doc(DOC), doc(OTHER_DOC)]);
        state.workspace_store.push(ws);
        let idx = state.workspace_store.len() - 1;
        state.select_workspace(idx, 0.0);
        state.settle_animations(1_000.0);
        state
    }

    struct Shell {
        platform: Rc<HeadlessPlatform>,
        app: ApplicationHandle,
        view: WindowHandle<MobileShellView>,
    }

    impl Shell {
        fn new(server: Server) -> Self {
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let window = Rc::new(std::cell::Cell::new(None));
            let out = window.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_mobile_fonts(cx).unwrap();
                let handle = cx
                    .open_window(WindowOptions::default(), |_, cx| {
                        cx.new(|cx| {
                            let mut view = MobileShellView::new(cloud_state(), cx);
                            view.set_cloud_host(Box::new(server));
                            view
                        })
                    })
                    .unwrap();
                out.set(Some(handle));
            });
            let view = window.take().unwrap();
            Self {
                platform,
                app,
                view,
            }
        }

        fn update<R>(
            &self,
            f: impl FnOnce(&mut MobileShellView, &mut Context<MobileShellView>) -> R,
        ) -> R {
            let out = self
                .app
                .update(|cx| self.view.update(cx, |view, _, cx| f(view, cx)))
                .unwrap();
            self.platform.run_until_parked();
            out
        }

        fn advance(&self, by: Duration) {
            self.platform.advance_clock(by);
            self.platform.run_until_parked();
        }
    }

    #[test]
    fn mention_invite_opens_members_sheet_for_the_cloud_workspace() {
        use affine_client::{DirectKind, Origin};
        use ui::EntityInputHandler;

        const INVITE: &str = "overlay.linked_doc_menu.item.invite_members";
        let shell = Shell::new(Server::default());
        let window = shell.platform.windows().into_iter().next().unwrap();
        shell.update(|view, cx| {
            view.state
                .open_doc(DOC, Origin::Direct(DirectKind::AllDocs));
            view.sync_inline_mention_context(cx);
            cx.notify();
        });
        window.request_frame();
        shell.app.update(|cx| {
            shell
                .view
                .update(cx, |view, window, cx| {
                    let editor = view
                        .page_editor_entity()
                        .cloned()
                        .expect("mounted document editor");
                    editor.update(cx, |editor, cx| {
                        editor.focus_first_text_block(window, cx);
                        editor.replace_text_in_range(None, "@", window, cx);
                    });
                })
                .unwrap();
        });
        window.request_frame();
        shell.app.update(|cx| {
            shell
                .view
                .update(cx, |view, window, cx| {
                    assert!(!window.frame_snapshot().elements.contains_key(INVITE));
                    let generation = view.mention_permission_generation(&scope(), "ws-team");
                    assert!(generation.is_some());
                    view.sync_mention_invite_permission(generation, true, cx);
                })
                .unwrap();
        });
        let old_editor = shell.update(|view, _| view.page_editor_entity().unwrap().entity_id());
        shell.update(|view, cx| {
            view.set_native_selection_ui(crate::views::NativeSelectionUi {
                native_suppresses_gpu_caret_and_selection: true,
                ..Default::default()
            });
            cx.notify();
        });
        window.request_frame();
        shell.app.update(|cx| {
            shell
                .view
                .update(cx, |view, window, cx| {
                    let editor = view.page_editor_entity().cloned().unwrap();
                    assert_ne!(editor.entity_id(), old_editor);
                    editor.update(cx, |view, cx| {
                        view.focus_first_text_block(window, cx);
                        view.replace_text_in_range(None, "@", window, cx);
                        assert!(
                            view.overlays()
                                .linked_doc_menu()
                                .unwrap()
                                .shows_invite_members()
                        );
                    });
                })
                .unwrap();
        });
        window.request_frame();
        let position = shell.app.update(|cx| {
            shell
                .view
                .update(cx, |_, window, _| {
                    let bounds = window.frame_snapshot().elements[INVITE].bounds;
                    ui::point(
                        ui::px(bounds.x + bounds.width / 2.0),
                        ui::px(bounds.y + bounds.height / 2.0),
                    )
                })
                .unwrap()
        });
        window.simulate_click(position);
        shell.update(|view, _| {
            assert_eq!(view.state.active_sheet, crate::state::MobileSheet::Members)
        });

        shell.update(|view, cx| {
            view.state.select_workspace(0, 0.0);
            view.state
                .open_doc("doc-arch", Origin::Direct(DirectKind::AllDocs));
            view.sync_inline_mention_context(cx);
            cx.notify();
        });
        window.request_frame();
        shell.app.update(|cx| {
            shell
                .view
                .update(cx, |view, window, cx| {
                    let editor = view
                        .page_editor_entity()
                        .cloned()
                        .expect("local document editor");
                    editor.update(cx, |editor, cx| {
                        editor.focus_first_text_block(window, cx);
                        editor.replace_text_in_range(None, "@", window, cx);
                        assert!(editor.mention_menu_request().is_some());
                    });
                })
                .unwrap();
        });
        window.request_frame();
        shell.app.update(|cx| {
            shell
                .view
                .update(cx, |_, window, _| {
                    assert!(!window.frame_snapshot().elements.contains_key(INVITE));
                })
                .unwrap();
        });
    }

    /// What happens to the host after a user action starts while another request holds it.
    #[derive(Clone, Copy, Debug)]
    enum Then {
        /// The other request ends: the action runs.
        Released,
        /// The panel or the account changes, and then the other request ends.
        Stale,
        /// The other request holds the host during all of the wait.
        Held,
    }

    #[test]
    fn user_actions_wait_for_the_host_that_a_background_read_holds() {
        let inbox = |action: &str| action == "read all";
        for (action, call) in [
            ("submit", "comment"),
            ("resolve", "resolve c-1 true"),
            ("delete", "delete c-1"),
            ("read all", "read all"),
        ] {
            for then in [Then::Released, Then::Stale, Then::Held] {
                let case = format!("{action} {then:?}");
                let server = Server::default();
                let shell = Shell::new(server.clone());
                // The first inbox page holds the host while `Comments` reads its first page,
                // which tries again after `HOST_RETRY`.
                shell.update(|view, cx| {
                    view.sync_discussion(cx);
                    view.open_comments_action(DOC, None, cx);
                });
                shell.advance(HOST_RETRY);
                let busy = |view: &MobileShellView| match inbox(action) {
                    true => view.state.discussion.inbox.busy,
                    false => view.state.discussion.comments.busy,
                };
                let error = |view: &MobileShellView| {
                    let discussion = &view.state.discussion;
                    match inbox(action) {
                        true => discussion.inbox.message.as_ref(),
                        false => discussion.comments.message.as_ref(),
                    }
                    .is_some_and(|message| message.error)
                };
                assert!(
                    shell.update(|view, _| view.state.discussion.comments.loaded
                        && view.state.discussion.inbox.loaded),
                    "{case}"
                );

                // A background read holds the host when the user acts.
                let held = shell.update(|view, cx| {
                    let held = view.cloud_host.as_ref().and_then(HostCheckout::take);
                    match action {
                        "submit" => {
                            view.state.discussion.comment_field.set("Ship it");
                            view.run_comment_action(CommentAction::Submit, cx);
                        }
                        "resolve" => {
                            view.run_comment_action(CommentAction::Resolve("c-1".into(), true), cx)
                        }
                        "delete" => {
                            view.run_comment_action(CommentAction::Delete(("c-1".into(), None)), cx)
                        }
                        _ => view.run_inbox_action(InboxAction::ReadAll, cx),
                    }
                    held
                });
                assert!(held.is_some(), "{case}");
                shell.advance(HOST_RETRY);
                assert!(shell.update(|view, _| busy(view)), "{case}");
                assert!(server.calls().is_empty(), "{case}");

                match then {
                    Then::Released => {
                        drop(held);
                        shell.advance(HOST_RETRY);
                        assert_eq!(server.calls(), [call], "{case}");
                        assert!(!shell.update(|view, _| busy(view) || error(view)), "{case}");
                    }
                    Then::Stale => {
                        shell.update(|view, _| match inbox(action) {
                            true => view.state.cloud.active_account = None,
                            false => {
                                view.state.open_comments_sheet(OTHER_DOC, None, 0.0);
                            }
                        });
                        drop(held);
                        shell.advance(HOST_RETRY * HOST_RETRIES);
                        assert!(server.calls().is_empty(), "{case}");
                        assert!(!shell.update(|view, _| error(view)), "{case}");
                    }
                    Then::Held => {
                        shell.advance(HOST_RETRY * (HOST_RETRIES - 2));
                        assert!(shell.update(|view, _| busy(view)), "{case}");
                        shell.advance(HOST_RETRY);
                        assert!(server.calls().is_empty(), "{case}");
                        assert!(shell.update(|view, _| !busy(view) && error(view)), "{case}");
                        drop(held);
                    }
                }
            }
        }
    }
}
