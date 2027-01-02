//! Async drivers of the `Comments` sheet. Each request checks out the `MobileCloudHost`, calls
//! its `CommentsPort`, and applies the answer only while `CommentPanelSession` still shows the
//! account and document of the request. The embedded editor marks the commented text, and a
//! resolve or a delete updates the mark only in the editor that shows the document.

mod editor;

use std::time::Duration;

use affine_client::remote::{
    Comment, CommentChange, CommentDocMode, CommentDraftTarget, CommentPermissionsState,
    CommentSync, CommentSyncReceipt, CommentTarget, CreateCommentInput, CreateReplyInput, Page,
    PageQuery, RemoteError, Reply, ScopedRequest, comment_body, with_comment_plain_text,
};
use affine_i18n::Key;
use playground::PlaygroundView;
use serde_json::Value;
use ui::Context;

use super::{CollabError, HOST_RETRY, HostTurn, wait_for_host};
use crate::{
    MobileShellView,
    cloud_actions::HostCheckout,
    state::{
        COMMENT_PAGE_SIZE, CollabMessage, CommentComposer, CommentFilter, CommentRef, DocMode,
        MobileRoute, MobileSheet,
    },
};

/// How often an open `Comments` sheet reads the change feed.
const SYNC_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub(crate) enum CommentAction {
    List,
    Sync,
    Submit,
    Resolve(String, bool),
    Delete(CommentRef),
}

enum Answer {
    List(PageQuery, Page<Comment>),
    Sync(CommentSyncReceipt),
    ReadDenied,
    NewComment(Comment),
    NewReply(Reply),
    Edit(CommentRef, Value),
    Resolve(String, bool),
    Delete(CommentRef),
}

/// Split `reply.<index>.<control>` into the index of the reply and its control.
pub(super) fn split_reply(control: &str) -> Option<(usize, &str)> {
    let (idx, control) = control.strip_prefix("reply.")?.split_once('.')?;
    Some((idx.parse().ok()?, control))
}

fn rejected() -> CollabError {
    CollabError::Remote(RemoteError::Protocol(
        "The comment action was not accepted".into(),
    ))
}

impl MobileShellView {
    /// Open `Comments` for `doc_id`, read its first page, and follow its change feed while
    /// the sheet shows.
    pub(crate) fn open_comments_action(
        &mut self,
        doc_id: &str,
        trigger: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        let now_ms = self.now_ms(cx);
        if !self.state.open_comments_sheet(doc_id, trigger, now_ms) {
            return false;
        }
        let action = if self.state.discussion.comments.loaded
            && self
                .state
                .discussion
                .comments
                .session
                .changes_query(COMMENT_PAGE_SIZE)
                .is_some()
        {
            CommentAction::Sync
        } else {
            CommentAction::List
        };
        self.run_comment_action(action, cx);
        true
    }

    fn comment_context_current(&self, request: &ScopedRequest, target: &CommentTarget) -> bool {
        self.state.comment_key(&target.doc_id) == Some((request.scope().clone(), target.clone()))
    }

    /// Whether `action` may change the server under `Doc_Comments_Create` /
    /// `Doc_Comments_Moderate` and local document guards.
    fn may_mutate_comments(&self, action: &CommentAction, target: &CommentTarget) -> bool {
        let comments = &self.state.discussion.comments;
        let perms = self.state.comment_permissions(&target.doc_id);
        match (action, &comments.composer) {
            (CommentAction::Delete((id, parent)), _) => {
                comments.can_delete(perms, (id, parent.as_deref()))
            }
            (CommentAction::Submit, CommentComposer::Edit { id, parent, .. }) => {
                comments.can_edit(perms, (id, parent.as_deref()))
            }
            (CommentAction::Submit, CommentComposer::New(CommentDraftTarget::Reply(id))) => {
                perms.can_create_comment()
                    && comments.thread(id).is_some_and(|thread| !thread.resolved)
            }
            (CommentAction::Submit, CommentComposer::New(CommentDraftTarget::Root)) => {
                perms.can_create_comment()
            }
            (CommentAction::Resolve(id, _), _) => {
                perms.can_resolve() && comments.thread(id).is_some()
            }
            (CommentAction::List | CommentAction::Sync, _) => true,
        }
    }

    pub(crate) fn run_comment_action(&mut self, action: CommentAction, cx: &mut Context<Self>) {
        let comments = &self.state.discussion.comments;
        let Some((request, target)) = comments.session.request() else {
            return;
        };
        if comments.busy || !self.comment_context_current(&request, &target) {
            return;
        }
        let mutation = !matches!(action, CommentAction::List | CommentAction::Sync);
        if mutation && !self.may_mutate_comments(&action, &target) {
            return;
        }
        let query = match action {
            CommentAction::List => comments.session.list_query(COMMENT_PAGE_SIZE),
            CommentAction::Sync => comments.session.changes_query(COMMENT_PAGE_SIZE),
            _ => None,
        };
        if !mutation && query.is_none() {
            return;
        }
        let epoch = self.state.cloud.session_epoch_for(request.scope());
        let fetch_permissions = comments
            .permissions
            .needs_fetch(request.scope(), &target, epoch);
        let allow_doc_mark = self
            .state
            .comment_permissions(&target.doc_id)
            .allows_doc_mark_write(
                self.state
                    .can_write_doc(self.state.active_workspace_id(), &target.doc_id)
                    && self
                        .state
                        .doc_by_id(&target.doc_id)
                        .is_some_and(|doc| !doc.trashed),
            );
        let composer = comments.composer.clone();
        let sent_raw = self.state.discussion.comment_field.text.clone();
        let body = sent_raw.trim().to_owned();
        if matches!(action, CommentAction::Submit) && body.is_empty() {
            return;
        }
        // An edit replaces only the text of a plain body, and never a body that changed since
        // the field took it.
        let edited = match (&action, &composer) {
            (
                CommentAction::Submit,
                CommentComposer::Edit {
                    id,
                    parent,
                    original,
                },
            ) => {
                let current = comments.rows.entry(id, parent.as_deref());
                match with_comment_plain_text(original, &body) {
                    Some(edited) if current.is_some_and(|entry| entry.content == *original) => {
                        Some(edited)
                    }
                    _ => {
                        let text = Key::MobileDiscussionCommentChanged.t(self.state.locale());
                        self.state.discussion.comments.message = Some(CollabMessage::error(text));
                        cx.notify();
                        return;
                    }
                }
            }
            _ => None,
        };
        let quote = comments.quote().map(str::to_owned);
        let revision = comments.composer_revision;
        let doc_title = self
            .state
            .doc_by_id(&target.doc_id)
            .map(|doc| doc.title.clone())
            .unwrap_or_default();
        let doc_mode = match self.state.page_view_mode(&target.doc_id) {
            DocMode::Page => CommentDocMode::Page,
            DocMode::Edgeless => CommentDocMode::Edgeless,
        };
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let first = HostCheckout::take(&shared);
        if first.is_none() && !mutation {
            // Another request holds the host: a read tries again later.
            self.schedule_comment_read(action, cx);
            return;
        }
        let comments = &mut self.state.discussion.comments;
        comments.busy = true;
        if mutation {
            comments.message = None;
            comments.confirm_delete = None;
        }
        cx.spawn(async move |view, cx| {
            // A change waits for the host while its panel still shows its account and document.
            let turn = wait_for_host(first, &shared, &view, cx, |shell| {
                shell.comment_context_current(&request, &target)
                    && shell.state.discussion.comments.session.accepts(&request)
            })
            .await;
            let mut checkout = match turn {
                HostTurn::Ready(checkout) => Some(checkout),
                HostTurn::Busy => None,
                // The panel started again and is not busy any more.
                HostTurn::Stale => return,
            };
            let host_held = checkout.is_none();
            let port = checkout
                .as_mut()
                .and_then(|checkout| checkout.as_mut())
                .and_then(|host| host.comments_port());
            let (fetched_perms, result) = match (port, &action) {
                (None, _) if host_held => (None, Some(Err(RemoteError::TransientNetwork.into()))),
                (None, _) => (None, Some(Err(CollabError::NotConnected))),
                (Some(port), CommentAction::Sync) => {
                    let (perm_state, perm_err) = if fetch_permissions {
                        let res = port.comment_permissions(request.scope(), &target).await;
                        let auth_err = res.as_ref().err().cloned().filter(|err| {
                            matches!(
                                err,
                                RemoteError::SessionExpired | RemoteError::AccountDeleted
                            )
                        });
                        (
                            Some(CommentPermissionsState::from_result(res.as_ref().copied())),
                            auth_err,
                        )
                    } else {
                        (None, None)
                    };
                    if let Some(err) = perm_err {
                        (perm_state, Some(Err(CollabError::Remote(err))))
                    } else if perm_state.is_some_and(CommentPermissionsState::is_read_denied) {
                        (perm_state, Some(Ok(Answer::ReadDenied)))
                    } else {
                        let current = request.clone();
                        let sync = view.update(cx, move |shell, _| {
                            let session = &shell.state.discussion.comments.session;
                            if session.accepts(&current) {
                                Some(session.sync_changes(port, COMMENT_PAGE_SIZE))
                            } else {
                                None
                            }
                        });
                        let res = match sync {
                            Ok(Some(sync)) => sync.await.map(|receipt| {
                                receipt.map(Answer::Sync).map_err(CollabError::from)
                            }),
                            _ => None,
                        };
                        (perm_state, res)
                    }
                }
                (Some(port), CommentAction::List) => {
                    let scope = request.scope();
                    let (perm_state, perm_err) = if fetch_permissions {
                        let res = port.comment_permissions(scope, &target).await;
                        let auth_err = res.as_ref().err().cloned().filter(|err| {
                            matches!(
                                err,
                                RemoteError::SessionExpired | RemoteError::AccountDeleted
                            )
                        });
                        (
                            Some(CommentPermissionsState::from_result(res.as_ref().copied())),
                            auth_err,
                        )
                    } else {
                        (None, None)
                    };
                    let res = if let Some(err) = perm_err {
                        Some(Err(CollabError::Remote(err)))
                    } else if perm_state.is_some_and(CommentPermissionsState::is_read_denied) {
                        Some(Ok(Answer::ReadDenied))
                    } else {
                        let work = async {
                            let query = query.clone().ok_or_else(rejected)?;
                            let page = port.list_comments(scope, &target, &query).await?;
                            Ok::<_, CollabError>(Answer::List(query, page))
                        };
                        Some(work.await)
                    };
                    (perm_state, res)
                }
                (Some(port), action) => {
                    let scope = request.scope();
                    let work = async {
                        Ok::<_, CollabError>(match action {
                            CommentAction::Submit => match &composer {
                                CommentComposer::New(CommentDraftTarget::Root) => {
                                    let content = comment_body(&body, quote.as_deref(), doc_mode);
                                    let input = CreateCommentInput {
                                        workspace_id: target.workspace_id.clone(),
                                        doc_id: target.doc_id.clone(),
                                        doc_title: doc_title.clone(),
                                        doc_mode,
                                        content,
                                        mentions: None,
                                    };
                                    Answer::NewComment(port.create_comment(scope, &input).await?)
                                }
                                CommentComposer::New(CommentDraftTarget::Reply(id)) => {
                                    let content = comment_body(&body, None, doc_mode);
                                    let input = CreateReplyInput {
                                        comment_id: id.clone(),
                                        doc_title: doc_title.clone(),
                                        doc_mode,
                                        content,
                                        mentions: None,
                                    };
                                    Answer::NewReply(port.create_reply(scope, &input).await?)
                                }
                                CommentComposer::Edit { id, parent, .. } => {
                                    let content = edited.clone().ok_or_else(rejected)?;
                                    let ok = match parent {
                                        Some(_) => port.update_reply(scope, id, &content).await?,
                                        None => port.update_comment(scope, id, &content).await?,
                                    };
                                    if !ok {
                                        return Err(rejected());
                                    }
                                    Answer::Edit((id.clone(), parent.clone()), content)
                                }
                            },
                            CommentAction::Resolve(id, resolved) => {
                                if !port.resolve_comment(scope, id, *resolved).await? {
                                    return Err(rejected());
                                }
                                Answer::Resolve(id.clone(), *resolved)
                            }
                            CommentAction::Delete((id, parent)) => {
                                let ok = match parent {
                                    Some(_) => port.delete_reply(scope, id).await?,
                                    None => port.delete_comment(scope, id).await?,
                                };
                                if !ok {
                                    return Err(rejected());
                                }
                                Answer::Delete((id.clone(), parent.clone()))
                            }
                            CommentAction::List | CommentAction::Sync => return Err(rejected()),
                        })
                    };
                    // A change reports its answer also after the sheet moved to another
                    // document, so its draft and its mark can still settle.
                    (None, Some(work.await))
                }
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.apply_comment_answer(
                    fetched_perms,
                    result,
                    (&request, &target, epoch),
                    &composer,
                    (revision, &sent_raw),
                    allow_doc_mark,
                    cx,
                );
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_comment_answer(
        &mut self,
        fetched_perms: Option<CommentPermissionsState>,
        result: Option<Result<Answer, CollabError>>,
        (request, target, epoch): (&ScopedRequest, &CommentTarget, Option<u64>),
        composer: &CommentComposer,
        (revision, sent_raw): (u64, &str),
        allow_doc_mark: bool,
        cx: &mut Context<Self>,
    ) {
        let epoch_current = epoch == self.state.cloud.session_epoch_for(request.scope());
        if !epoch_current {
            return;
        }
        let now_ms = self.now_ms(cx);
        if let Some(Err(CollabError::Remote(ref err))) = result {
            self.state
                .forward_remote_auth_error(request.scope(), epoch, None, err, now_ms);
        }
        let current = self.comment_context_current(request, target)
            && self.state.discussion.comments.session.accepts(request);
        // A created comment uses up its quote, also in another workspace.
        let anchor = match &result {
            Some(Ok(Answer::NewComment(_))) => {
                let key = (request.scope().clone(), target.clone());
                self.state.discussion.comments.anchors.remove(&key)
            }
            _ => None,
        };
        // The server holds the change now: mark the editor that shows its document only when
        // epoch, local & server document edit permissions allow mutating CRDT marks.
        let can_mark_doc = epoch_current
            && allow_doc_mark
            && self
                .state
                .comment_permissions(&target.doc_id)
                .allows_doc_mark_write(
                    self.state
                        .can_write_doc(self.state.active_workspace_id(), &target.doc_id)
                        && self
                            .state
                            .doc_by_id(&target.doc_id)
                            .is_some_and(|doc| !doc.trashed),
                );
        if self.comment_context_current(request, target) && can_mark_doc {
            match &result {
                Some(Ok(Answer::NewComment(comment))) => {
                    if let Some(selection) = anchor {
                        self.mark_comment_in_editor(target, cx, |view, cx| {
                            let _ = view.attach_comment(&selection, &comment.entry.id, cx);
                        });
                    }
                }
                Some(Ok(Answer::Resolve(id, resolved))) => {
                    let open = Some(!resolved);
                    self.mark_comment_in_editor(target, cx, |view, cx| {
                        let _ = view.update_comment_mark(&target.doc_id, id, open, cx);
                    });
                }
                Some(Ok(Answer::Delete((id, None)))) => {
                    self.mark_comment_in_editor(target, cx, |view, cx| {
                        let _ = view.update_comment_mark(&target.doc_id, id, None, cx);
                    });
                }
                _ => {}
            }
        }
        let comments = &mut self.state.discussion.comments;
        if !current {
            if let (
                Some(Ok(Answer::NewComment(_) | Answer::NewReply(_))),
                CommentComposer::New(draft),
            ) = (&result, composer)
            {
                comments.session.discard_submitted_draft(
                    request.scope(),
                    target,
                    draft,
                    &Value::String(sent_raw.to_owned()),
                );
            }
            return;
        }
        comments.busy = false;
        if let Some(perm_state) = fetched_perms {
            comments
                .permissions
                .set(request.scope().clone(), target.clone(), epoch, perm_state);
            if perm_state.is_read_denied() {
                self.state.flush_comment_draft_before_denial();
                self.state.discussion.comments.loaded = true;
                self.state.discussion.comments.apply_read_denial();
                self.state.discussion.comment_field.clear();
            } else if !self
                .state
                .comment_permissions(&target.doc_id)
                .can_create_comment()
            {
                self.state.flush_comment_draft_before_denial();
                let comments = &mut self.state.discussion.comments;
                comments.composer = CommentComposer::default();
                comments.composer_revision += 1;
                self.state.discussion.comment_field.clear();
            }
        }
        let comments = &mut self.state.discussion.comments;
        let answer = match result {
            Some(Ok(answer)) => answer,
            Some(Err(error)) => {
                let revoked = matches!(error, CollabError::Remote(RemoteError::PermissionRevoked));
                let message = self.collab_error_message(&error);
                if revoked {
                    self.state.flush_comment_draft_before_denial();
                    let comments = &mut self.state.discussion.comments;
                    comments
                        .permissions
                        .revoke(request.scope().clone(), target.clone(), epoch);
                    comments.apply_read_denial();
                    self.state.discussion.comment_field.clear();
                }
                let comments = &mut self.state.discussion.comments;
                comments.message = Some(message);
                comments.sync_tick = None;
                return;
            }
            None => return,
        };
        let submitted = matches!(
            answer,
            Answer::NewComment(_) | Answer::NewReply(_) | Answer::Edit(..)
        );
        match answer {
            Answer::ReadDenied => {
                self.state.flush_comment_draft_before_denial();
                let comments = &mut self.state.discussion.comments;
                comments.loaded = true;
                comments.apply_read_denial();
                self.state.discussion.comment_field.clear();
                return;
            }
            Answer::List(query, page) => {
                if comments
                    .permissions
                    .state_for(request.scope(), target, epoch)
                    .is_read_denied()
                {
                    self.state.flush_comment_draft_before_denial();
                    let comments = &mut self.state.discussion.comments;
                    comments.loaded = true;
                    comments.apply_read_denial();
                    self.state.discussion.comment_field.clear();
                    return;
                }
                let focused_was_missing = comments
                    .focused
                    .as_ref()
                    .is_some_and(|id| comments.thread(id).is_none());
                if comments.session.accept_list_page(request, &query, &page) {
                    comments.loaded = true;
                    comments.rows.merge_page(page.items);
                }
                // The page that brings the selected thread shows the filter that holds it.
                if focused_was_missing && let Some(id) = comments.focused.clone() {
                    comments.focus_thread(id);
                }
                // A thread that a notification selected loads with the pages before it.
                let focused_missing = comments
                    .focused
                    .as_ref()
                    .is_some_and(|id| comments.thread(id).is_none());
                if focused_missing && comments.has_more() {
                    self.clear_composer_if_thread_resolved();
                    self.run_comment_action(CommentAction::List, cx);
                    return;
                }
                self.clear_composer_if_thread_resolved();
            }
            Answer::Sync(receipt) => {
                if comments
                    .permissions
                    .state_for(request.scope(), target, epoch)
                    .is_read_denied()
                {
                    self.state.flush_comment_draft_before_denial();
                    self.state.discussion.comments.apply_read_denial();
                    self.state.discussion.comment_field.clear();
                    return;
                }
                match comments.session.accept_change_sync(receipt) {
                    Some(CommentSync::Changes(page)) => {
                        for change in page.items {
                            comments.rows.project(change);
                        }
                    }
                    Some(CommentSync::Snapshot(snapshot)) => comments.rows.replace(snapshot),
                    None => {}
                }
                self.clear_composer_if_thread_resolved();
            }
            Answer::NewComment(thread) => {
                comments.focused = Some(thread.entry.id.clone());
                comments.filter = CommentFilter::Open;
                comments.rows.threads.insert(0, thread);
            }
            Answer::NewReply(reply) => comments.rows.project(CommentChange::UpdateReply(reply)),
            Answer::Edit((id, parent), content) => {
                if let Some(entry) = comments.rows.entry_mut(&id, parent.as_deref()) {
                    entry.content = content;
                }
            }
            Answer::Resolve(id, resolved) => {
                if let Some(thread) = comments.rows.threads.iter_mut().find(|t| t.entry.id == id) {
                    thread.resolved = resolved;
                }
                self.clear_composer_if_thread_resolved();
            }
            Answer::Delete((id, parent)) => {
                let editing_deleted = match &comments.composer {
                    CommentComposer::Edit { id: edited, .. } => *edited == id,
                    CommentComposer::New(CommentDraftTarget::Reply(thread)) => {
                        parent.is_none() && *thread == id
                    }
                    CommentComposer::New(CommentDraftTarget::Root) => false,
                };
                comments.rows.project(match parent {
                    Some(comment_id) => CommentChange::DeleteReply { id, comment_id },
                    None => CommentChange::DeleteComment { id },
                });
                if editing_deleted {
                    self.state.cancel_comment_composer();
                }
            }
        }
        let comments = &mut self.state.discussion.comments;
        // Text typed while the request ran stays in the field.
        if submitted
            && comments.composer_revision == revision
            && comments.composer == *composer
            && self.state.discussion.comment_field.text == sent_raw
        {
            if let CommentComposer::New(draft) = composer {
                comments.session.set_draft(request, draft.clone(), None);
            }
            self.state.discussion.comment_field.clear();
            self.state.set_comment_composer(CommentComposer::default());
        }
        self.schedule_comment_sync(cx);
    }

    /// Clear an active `Reply` or `Edit` composer when its target thread is resolved.
    fn clear_composer_if_thread_resolved(&mut self) {
        let comments = &self.state.discussion.comments;
        let target_thread = match &comments.composer {
            CommentComposer::New(CommentDraftTarget::Reply(thread)) => Some(thread.as_str()),
            CommentComposer::Edit { id, parent, .. } => {
                Some(parent.as_deref().unwrap_or(id.as_str()))
            }
            CommentComposer::New(CommentDraftTarget::Root) => None,
        };
        if target_thread.is_some_and(|tid| comments.thread(tid).is_some_and(|t| t.resolved)) {
            self.state.set_comment_composer(CommentComposer::default());
        }
    }

    /// Change the comment mark in the editor while it shows the document of `target`. A
    /// document that no editor shows keeps its stored marks.
    fn mark_comment_in_editor(
        &self,
        target: &CommentTarget,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut PlaygroundView, &mut Context<PlaygroundView>),
    ) {
        if self.state.route != MobileRoute::Page(target.doc_id.clone()) {
            return;
        }
        if let Some(editor) = self.page_editor() {
            editor.update(cx, update);
        }
    }

    fn schedule_comment_sync(&mut self, cx: &mut Context<Self>) {
        let comments = &self.state.discussion.comments;
        let read_denied = comments.session.request().is_some_and(|(r, t)| {
            comments
                .permissions
                .state_for(r.scope(), &t, comments.account_epoch)
                .is_read_denied()
        });
        if comments.loaded && !read_denied && !comments.message.as_ref().is_some_and(|m| m.error) {
            self.schedule_comment_read(CommentAction::Sync, cx);
        }
    }

    /// Read the change feed (`Sync`) after `SYNC_INTERVAL`, or the first page (`List`) after
    /// `HOST_RETRY`, while the sheet shows. A read during another request waits for the next
    /// period.
    fn schedule_comment_read(&mut self, action: CommentAction, cx: &mut Context<Self>) {
        let comments = &mut self.state.discussion.comments;
        if self.state.active_sheet != MobileSheet::Comments || comments.sync_tick.is_some() {
            return;
        }
        let delay = match action {
            CommentAction::List => HOST_RETRY,
            _ => SYNC_INTERVAL,
        };
        let timer = cx.background_executor().timer(delay);
        comments.sync_tick = Some(cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |shell, cx| {
                shell.state.discussion.comments.sync_tick = None;
                if shell.state.discussion.comments.busy {
                    shell.schedule_comment_read(action, cx);
                } else {
                    shell.run_comment_action(action, cx);
                }
            });
        }));
    }

    /// Show the commented text of thread `id` in the page and close the sheet. A thread whose
    /// text left the document keeps the sheet open with a note, and changes nothing.
    pub(crate) fn reveal_comment_action(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((_, target)) = self.state.discussion.comments.key() else {
            return;
        };
        self.state.discussion.comments.focused = Some(id.to_owned());
        let shown = self.state.route == MobileRoute::Page(target.doc_id.clone());
        let revealed = shown
            && self
                .page_editor()
                .cloned()
                .is_some_and(|editor| editor.update(cx, |view, cx| view.scroll_to_comment(id, cx)));
        if revealed {
            let now_ms = self.now_ms(cx);
            self.state.close_sheet(now_ms);
        } else {
            let text = Key::MobileDiscussionAnchorMissing.t(self.state.locale());
            self.state.discussion.comments.message = Some(CollabMessage::info(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use affine_client::remote::{
        Comment, CommentAuthor, CommentChange, CommentDocMode, CommentDraftTarget, CommentEntry,
        Reply, comment_body,
    };
    use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions};
    use ui_tokens::ThemeMode;

    use crate::{
        Locale, MobileShellView, register_mobile_fonts, seed_showcase_state, state::CommentComposer,
    };

    #[test]
    fn remote_resolve_clears_active_edit_and_reply_composers() {
        let author = Some(CommentAuthor {
            id: "author-1".into(),
            name: "Lin".into(),
            avatar_url: None,
        });
        let make_thread = |resolved: bool| Comment {
            entry: CommentEntry {
                id: "c-1".into(),
                author: author.clone(),
                content: comment_body("Root", None, CommentDocMode::Page),
                created_at_ms: 1_000,
                updated_at_ms: 1_000,
            },
            resolved,
            replies: vec![Reply {
                entry: CommentEntry {
                    id: "r-1".into(),
                    author: author.clone(),
                    content: comment_body("Reply", None, CommentDocMode::Page),
                    created_at_ms: 2_000,
                    updated_at_ms: 2_000,
                },
                comment_id: "c-1".into(),
            }],
        };

        let composers = [
            CommentComposer::Edit {
                id: "c-1".into(),
                parent: None,
                original: comment_body("Root", None, CommentDocMode::Page),
            },
            CommentComposer::Edit {
                id: "r-1".into(),
                parent: Some("c-1".into()),
                original: comment_body("Reply", None, CommentDocMode::Page),
            },
            CommentComposer::New(CommentDraftTarget::Reply("c-1".into())),
        ];

        for composer in composers {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-02");
            state.discussion.comments.rows.threads = vec![make_thread(false)];
            state.discussion.comments.composer = composer;

            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|cx| {
                register_mobile_fonts(cx).unwrap();
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap()
            });
            app.update(|cx| {
                shell
                    .update(cx, |view, _, _| {
                        let resolved_entry = make_thread(true).entry;
                        view.state
                            .discussion
                            .comments
                            .rows
                            .project(CommentChange::UpdateComment {
                                entry: resolved_entry,
                                resolved: true,
                            });
                        view.clear_composer_if_thread_resolved();
                        assert_eq!(
                            view.state.discussion.comments.composer,
                            CommentComposer::default()
                        );
                    })
                    .unwrap();
            });
        }
    }
}
