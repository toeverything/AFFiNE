use std::rc::Rc;

use affine_client::remote::{
    CommentDraftTarget, CommentPermissionsState, CommentTarget, RemoteError,
};
use affine_store::AccountScope;
use playground::CommentSelection;
use ui::Context;

use super::{CommentAction, split_reply};
use crate::{
    MobileShellView,
    cloud_actions::HostCheckout,
    state::{CommentComposer, CommentFilter, CommentRef, MobileSheet},
};

impl MobileShellView {
    fn prefetch_comment_permissions(
        &mut self,
        scope: AccountScope,
        target: CommentTarget,
        epoch: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.state.discussion.comments.busy
            || self.state.discussion.comments.permissions_inflight
        {
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            return;
        };
        self.state.discussion.comments.permissions_inflight = true;
        cx.spawn(async move |view, cx| {
            let (perm_state, perm_auth_err) =
                match checkout.as_mut().and_then(|host| host.comments_port()) {
                    Some(port) => {
                        let res = port.comment_permissions(&scope, &target).await;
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
                    }
                    None => (None, None),
                };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.state.discussion.comments.permissions_inflight = false;
                if let Some(ref err) = perm_auth_err {
                    let now_ms = shell.now_ms(cx);
                    shell
                        .state
                        .forward_remote_auth_error(&scope, epoch, None, err, now_ms);
                }
                if let Some(perm_state) = perm_state
                    && epoch == shell.state.cloud.session_epoch_for(&scope)
                    && shell.state.comment_key(&target.doc_id)
                        == Some((scope.clone(), target.clone()))
                {
                    shell.state.discussion.comments.permissions.set(
                        scope.clone(),
                        target.clone(),
                        epoch,
                        perm_state,
                    );
                    if perm_state.is_read_denied()
                        && shell.state.discussion.comments.key() == Some((scope, target))
                    {
                        shell.state.flush_comment_draft_before_denial();
                        shell.state.discussion.comments.apply_read_denial();
                        shell.state.discussion.comment_field.clear();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Give the embedded editor the comment handlers of its document: a comment on the
    /// selected text opens the sheet with a quote, and a tap on a comment mark selects its
    /// thread. Runs each frame and changes the editor only when its document or rights change.
    pub(crate) fn sync_comment_editor(&mut self, cx: &mut Context<Self>) {
        let page_doc = self.state.page_doc_id();
        if let Some(doc) = page_doc
            && self.state.active_sheet != MobileSheet::Comments
            && let Some(scope) = self.state.active_workspace_comment_scope()
        {
            let ws = self.state.active_workspace();
            let ws_id = ws.summary.id.as_str();
            if ws.docs().iter().any(|d| d.id == doc) {
                let epoch = self.state.cloud.session_epoch_for(&scope);
                if self
                    .state
                    .discussion
                    .comments
                    .permissions
                    .needs_prefetch_parts(&scope, ws_id, doc, epoch)
                {
                    let scope = scope.into_owned();
                    let target = CommentTarget {
                        workspace_id: ws_id.to_owned(),
                        doc_id: doc.to_owned(),
                    };
                    self.prefetch_comment_permissions(scope, target, epoch, cx);
                }
            }
        }
        let Some(editor) = self.page_editor() else {
            self.state.discussion.comments.editor_hook = None;
            return;
        };
        let editor_id = editor.entity_id();
        let state = &self.state;
        let context = state.discussion_context_key();
        let page_doc = state.page_doc_id();
        let local = page_doc.is_some_and(|doc| state.comments_writable(doc));
        // A steady frame compares the hook by reference and allocates nothing.
        if let Some((id, doc, writable, key)) = &state.discussion.comments.editor_hook
            && *id == editor_id
            && doc.as_deref() == page_doc
            && *writable == local
            && *key == context
        {
            return;
        }
        let editor = editor.clone();
        let page_doc = page_doc.map(str::to_owned);
        let doc = page_doc
            .clone()
            .filter(|doc| self.state.comment_key(doc).is_some());
        let writable = local && doc.is_some();
        self.state.discussion.comments.editor_hook = Some((editor_id, page_doc, local, context));
        let Some(doc) = doc else {
            editor.update(cx, |view, cx| {
                view.set_comment_handlers(None, None);
                view.set_focused_comment(None, cx);
            });
            return;
        };
        let start_shell = cx.weak_entity();
        let focus_shell = start_shell.clone();
        let start_doc = doc.clone();
        let start = writable.then(|| {
            Rc::new(move |selection: CommentSelection, app: &mut ui::App| {
                let _ = start_shell.update(app, |shell, cx| {
                    if selection.document_id != start_doc
                        || !shell.state.comments_writable(&start_doc)
                    {
                        return;
                    }
                    if shell.open_comments_action(&start_doc, Some("mobile.page.editor"), cx)
                        && let Some(key) = shell.state.discussion.comments.key()
                    {
                        shell
                            .state
                            .discussion
                            .comments
                            .anchors
                            .insert(key, selection);
                        shell.state.set_comment_composer(CommentComposer::default());
                    }
                    cx.notify();
                });
            }) as Rc<dyn Fn(CommentSelection, &mut ui::App)>
        });
        let focus = Rc::new(move |id: String, app: &mut ui::App| {
            let _ = focus_shell.update(app, |shell, cx| {
                if shell.open_comments_action(&doc, Some("mobile.page.editor"), cx) {
                    shell.state.discussion.comments.focus_thread(id);
                }
                cx.notify();
            });
        }) as Rc<dyn Fn(String, &mut ui::App)>;
        editor.update(cx, |view, _| view.set_comment_handlers(start, Some(focus)));
    }

    /// The thread at `idx` of the visible list, as a `(thread ID, resolved)` pair.
    fn visible_thread(&self, idx: &str) -> Option<(String, bool)> {
        let idx: usize = idx.parse().ok()?;
        let thread = self.state.discussion.comments.visible_threads().nth(idx)?;
        Some((thread.entry.id.clone(), thread.resolved))
    }

    /// Controls of the `Comments` sheet, by accessibility ID.
    pub(crate) fn perform_comments_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(rest) = node_id.strip_prefix("mobile.sheet.comments.") else {
            return false;
        };
        let comments = &mut self.state.discussion.comments;
        match rest {
            "filter.open" | "filter.resolved" => {
                comments.filter = if rest == "filter.open" {
                    CommentFilter::Open
                } else {
                    CommentFilter::Resolved
                };
                comments.confirm_delete = None;
                return true;
            }
            "send" => {
                self.run_comment_action(CommentAction::Submit, cx);
                return true;
            }
            "composer_cancel" => {
                self.state.cancel_comment_composer();
                return true;
            }
            "load_more" => {
                comments.message = None;
                self.run_comment_action(CommentAction::List, cx);
                return true;
            }
            "retry" => {
                comments.message = None;
                if let Some((request, target)) = comments.session.request()
                    && comments
                        .permissions
                        .state_for(request.scope(), &target, comments.account_epoch)
                        .is_read_denied()
                {
                    comments.permissions.mark_stale(
                        request.scope(),
                        &target,
                        comments.account_epoch,
                    );
                }
                self.run_comment_action(CommentAction::List, cx);
                return true;
            }
            "delete_cancel" => return comments.confirm_delete.take().is_some(),
            "delete_confirm" => {
                let Some(target) = comments.confirm_delete.clone() else {
                    return false;
                };
                self.run_comment_action(CommentAction::Delete(target), cx);
                return true;
            }
            _ => {}
        }
        let Some(rest) = rest.strip_prefix("thread.") else {
            return false;
        };
        let (idx, control) = rest.split_once('.').unwrap_or((rest, ""));
        let Some((thread, resolved)) = self.visible_thread(idx) else {
            return false;
        };
        let perms = self.state.active_comment_permissions();
        let comments = &mut self.state.discussion.comments;
        let (target, control): (CommentRef, &str) = match split_reply(control) {
            Some((ridx, control)) => {
                let Some(reply) = comments.thread(&thread).and_then(|t| t.replies.get(ridx)) else {
                    return false;
                };
                ((reply.entry.id.clone(), Some(thread.clone())), control)
            }
            None => ((thread.clone(), None), control),
        };
        // A reply offers only its edit and its delete.
        if target.1.is_some() && !matches!(control, "edit" | "delete") {
            return false;
        }
        let entry = (target.0.as_str(), target.1.as_deref());
        match control {
            "" => {
                self.reveal_comment_action(&thread, cx);
                true
            }
            "reply" if perms.can_create_comment() && !resolved => {
                comments.focused = Some(thread.clone());
                let composer = CommentComposer::New(CommentDraftTarget::Reply(thread));
                self.state.set_comment_composer(composer);
                true
            }
            "resolve" if perms.can_resolve() => {
                self.run_comment_action(CommentAction::Resolve(thread, !resolved), cx);
                true
            }
            "edit" if comments.can_edit(perms, entry) => {
                let Some(original) = comments
                    .rows
                    .entry(entry.0, entry.1)
                    .map(|e| e.content.clone())
                else {
                    return false;
                };
                let (id, parent) = target;
                self.state.set_comment_composer(CommentComposer::Edit {
                    id,
                    parent,
                    original,
                });
                true
            }
            "delete" if comments.can_delete(perms, entry) => {
                comments.confirm_delete = Some(target);
                true
            }
            _ => false,
        }
    }
}
