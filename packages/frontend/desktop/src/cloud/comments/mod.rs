mod permissions;
mod state;

use std::{rc::Rc, time::Duration};

use affine_client::{
    AccountAccess,
    remote::{
        CommentDocMode, CommentDraftTarget, CommentPermissionsState, CommentTarget,
        CreateCommentInput, CreateReplyInput, RemoteError, ScopedRequest,
    },
};
use affine_i18n::Key;
use affine_store::AccountScope;
use playground::CommentSelection;
use serde_json::json;
use ui::Context;

use super::RemoteErrorScope;
use affine_client::remote::{
    CommentRows, comment_body, comment_plain_text, with_comment_plain_text,
};
pub use state::CommentContent;
use state::{
    BoundCommentEditor, CommentDocUpdate, CommentEditorBindings, Response, apply_response,
    may_mutate, rejected,
};
pub(crate) use state::{CommentAction, Comments, Composer};

use crate::{
    DesktopShellView, DocInspectorTab,
    split_view::{DocViewMode, PaneId},
};

pub(super) const PAGE_SIZE: u32 = 20;
pub(super) const SYNC_INTERVAL: Duration = Duration::from_secs(2);

impl DesktopShellView {
    pub(super) fn comment_key(&self, doc: &str) -> Option<(AccountScope, CommentTarget)> {
        let (scope, workspace_id, _, _) = self.active_cloud_workspace()?;
        (self.cloud.access(&scope) == AccountAccess::Active
            && self
                .cloud
                .workspace_access
                .get(&(scope.clone(), workspace_id.clone()))
                != Some(&AccountAccess::Sealed)
            && self.state.store.get_doc(doc).is_some())
        .then(|| {
            (
                scope,
                CommentTarget {
                    workspace_id,
                    doc_id: doc.to_owned(),
                },
            )
        })
    }

    /// Whether the account, its sign-in, and the workspace of `target` are still current,
    /// whichever document the panel shows now.
    fn comment_target_current(
        &self,
        request: &ScopedRequest,
        target: &CommentTarget,
        epoch: Option<u64>,
    ) -> bool {
        epoch == self.cloud.auth_generations.get(request.scope()).copied()
            && self.comment_key(&target.doc_id).as_ref()
                == Some(&(request.scope().clone(), target.clone()))
    }

    fn live_comment_context(&self, request: &ScopedRequest, target: &CommentTarget) -> bool {
        self.state.split.active().active_route().doc_id() == Some(target.doc_id.as_str())
            && self.comment_target_current(request, target, self.cloud.comments.account_epoch)
    }

    fn has_comment_key(&self, doc: &str) -> bool {
        let Some(binding) = self
            .cloud
            .active_cloud_binding(&self.state.store.active_workspace().id)
        else {
            return false;
        };
        self.cloud.access(&binding.scope) == AccountAccess::Active
            && !self
                .cloud
                .workspace_access
                .iter()
                .any(|((scope, workspace_id), access)| {
                    *access == AccountAccess::Sealed
                        && scope == &binding.scope
                        && workspace_id == &binding.remote_id
                })
            && self.state.store.get_doc(doc).is_some()
    }

    pub(crate) fn comments_available(&self, doc: &str) -> bool {
        (self.collab_runtime.comments.is_some()
            || self.cloud.comments.session.request().is_some()
            || self.cloud.comments.permissions_inflight)
            && self.has_comment_key(doc)
    }

    pub(crate) fn sync_comments_context(&mut self, cx: &mut Context<Self>) {
        let doc = self.state.split.active().active_route().doc_id();
        let open = self.state.inspector_tab == Some(DocInspectorTab::Comments);
        // Keep in-flight acknowledgements valid when just the panel closes.
        let context = (open || self.cloud.comments.session.request().is_some())
            .then(|| {
                doc.filter(|doc| self.comments_available(doc))
                    .and_then(|doc| self.comment_key(doc))
            })
            .flatten();
        let epoch = context
            .as_ref()
            .and_then(|(scope, _)| self.cloud.auth_generations.get(scope).copied());
        let comments = &mut self.cloud.comments;
        let was_open = comments.panel_was_open;
        let previous = comments
            .session
            .request()
            .map(|(r, t)| (r.scope().clone(), t));
        if previous != context || comments.account_epoch != epoch {
            let epoch_changed = comments.account_epoch.is_some() && comments.account_epoch != epoch;
            let scope_changed = previous
                .as_ref()
                .zip(context.as_ref())
                .is_some_and(|((ps, _), (cs, _))| ps != cs);
            comments.clear_view();
            if context.is_none() || epoch_changed || scope_changed {
                comments.permissions.clear();
            }
            if let Some((scope, target)) = context {
                comments.account_epoch = epoch;
                comments.session.open(scope, target);
            }
        }
        comments.panel_was_open = open;
        let just_opened = !was_open && open;
        let just_closed = was_open && !open;
        if just_opened && comments.error.is_some() {
            comments.error = None;
            comments.retry = None;
            if let Some((request, target)) = comments.session.request() {
                comments
                    .permissions
                    .mark_stale(request.scope(), &target, epoch);
            }
        }
        let focus_needs_page = comments.has_more()
            && comments
                .focused
                .as_ref()
                .is_some_and(|id| !comments.rows.threads.iter().any(|row| &row.entry.id == id));
        if open {
            if (!comments.loaded || focus_needs_page) && comments.error.is_none() {
                self.run_comment_action(CommentAction::List, None, cx);
            } else if comments.loaded
                && comments.error.is_none()
                && comments
                    .session
                    .request()
                    .is_some_and(|(r, t)| comments.permissions.is_stale(r.scope(), &t, epoch))
            {
                let action = if comments.session.changes_query(PAGE_SIZE).is_some() {
                    CommentAction::Sync
                } else {
                    CommentAction::List
                };
                self.run_comment_action(action, None, cx);
            }
            self.schedule_comment_sync(cx);
        } else {
            if just_closed {
                if let Some((request, target)) = comments.session.request() {
                    comments
                        .permissions
                        .mark_stale(request.scope(), &target, epoch);
                }
                comments.error = None;
                comments.retry = None;
            }
            comments.focused = None;
            comments.tick = None;
        }
    }

    pub(crate) fn connect_comment_editor(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        let shell_id = cx.entity_id();
        let Some(editor) = self.editor_host.pane_entity(pane_id) else {
            if cx.has_global::<CommentEditorBindings>() {
                let panes = &self.state.split.panes;
                let bindings = cx.global_mut::<CommentEditorBindings>();
                bindings.panes.remove(&(shell_id, pane_id));
                bindings.prune_shell(shell_id, panes);
            }
            return;
        };
        let Some(pane) = self
            .state
            .split
            .panes
            .iter()
            .find(|pane| pane.id == pane_id)
        else {
            if cx.has_global::<CommentEditorBindings>() {
                let panes = &self.state.split.panes;
                let bindings = cx.global_mut::<CommentEditorBindings>();
                bindings.panes.remove(&(shell_id, pane_id));
                bindings.prune_shell(shell_id, panes);
            }
            return;
        };
        let editor_id = editor.entity_id();
        let tab_id = pane.active_tab().id;
        let Some(doc_id) = pane
            .active_route()
            .doc_id()
            .filter(|doc| self.comments_available(doc))
            .map(str::to_owned)
        else {
            {
                let panes = &self.state.split.panes;
                let bindings = cx.default_global::<CommentEditorBindings>();
                bindings.prune_shell(shell_id, panes);
                if matches!(
                    bindings.panes.get(&(shell_id, pane_id)),
                    Some(BoundCommentEditor::Disconnected { editor_id: prev }) if *prev == editor_id
                ) {
                    return;
                }
                bindings.panes.insert(
                    (shell_id, pane_id),
                    BoundCommentEditor::Disconnected { editor_id },
                );
                bindings.updates += 1;
            }
            editor.update(cx, |view, cx| {
                view.set_comment_handlers(None, None);
                view.set_focused_comment(None, cx);
            });
            return;
        };
        let workspace_id = self.state.store.active_workspace().id.as_str();
        let epoch = self
            .cloud
            .active_cloud_binding(workspace_id)
            .and_then(|binding| self.cloud.auth_generations.get(&binding.scope).copied());
        if let Some((scope, target)) = self.comment_key(&doc_id)
            && self
                .cloud
                .comments
                .permissions
                .needs_prefetch(&scope, &target, epoch)
            && self.state.inspector_tab != Some(DocInspectorTab::Comments)
        {
            self.prefetch_comment_permissions(scope, target, epoch, cx);
        }
        let doc_id = doc_id.as_str();
        let workspace_id = self.state.store.active_workspace().id.as_str();
        let writable = self.comments_writable(doc_id);
        let focused = self.cloud.comments.focused.as_deref().filter(|_| {
            self.cloud
                .comments
                .session
                .request()
                .is_some_and(|(_, target)| target.doc_id == doc_id)
        });
        {
            let panes = &self.state.split.panes;
            let bindings = cx.default_global::<CommentEditorBindings>();
            bindings.prune_shell(shell_id, panes);
            if matches!(
                bindings.panes.get(&(shell_id, pane_id)),
                Some(BoundCommentEditor::Connected {
                    editor_id: prev_editor_id,
                    tab_id: prev_tab_id,
                    workspace_id: prev_workspace_id,
                    doc_id: prev_doc_id,
                    writable: prev_writable,
                    focused: prev_focused,
                    epoch: prev_epoch,
                }) if *prev_editor_id == editor_id
                    && *prev_tab_id == tab_id
                    && prev_workspace_id == workspace_id
                    && prev_doc_id == doc_id
                    && *prev_writable == writable
                    && prev_focused.as_deref() == focused
                    && *prev_epoch == epoch
            ) {
                return;
            }
            bindings.panes.insert(
                (shell_id, pane_id),
                BoundCommentEditor::Connected {
                    editor_id,
                    tab_id,
                    workspace_id: workspace_id.to_owned(),
                    doc_id: doc_id.to_owned(),
                    writable,
                    focused: focused.map(str::to_owned),
                    epoch,
                },
            );
            bindings.updates += 1;
        }
        let doc = doc_id.to_owned();
        let workspace = workspace_id.to_owned();
        let start_shell = cx.weak_entity();
        let focus_shell = start_shell.clone();
        let focus_doc = doc.clone();
        let focus_workspace = workspace.clone();
        let focused = focused.map(str::to_owned);
        editor.update(cx, |view, cx| {
            view.set_comment_handlers(
                writable.then(|| {
                    Rc::new(move |selection: CommentSelection, app: &mut ui::App| {
                        let _ = start_shell.update(app, |shell, cx| {
                            if shell.state.store.active_workspace().id != workspace
                                || shell.state.split.active().id != pane_id
                                || !shell.comments_writable(&selection.document_id)
                            {
                                return;
                            }
                            shell.state.inspector_tab = Some(DocInspectorTab::Comments);
                            shell.sync_comments_context(cx);
                            if let Some((request, target)) = shell.cloud.comments.session.request()
                            {
                                shell
                                    .cloud
                                    .comments
                                    .anchors
                                    .insert((request.scope().clone(), target), selection);
                                shell.open_comment_composer(
                                    Composer::New(CommentDraftTarget::Root),
                                    cx,
                                );
                            }
                        });
                    }) as _
                }),
                Some(Rc::new(move |id, app| {
                    let _ = focus_shell.update(app, |shell, cx| {
                        if shell.state.store.active_workspace().id == focus_workspace
                            && shell.state.split.active().id == pane_id
                        {
                            shell.focus_comment(&focus_doc, id, cx);
                        }
                    });
                })),
            );
            view.set_focused_comment(focused.as_deref(), cx);
        });
    }

    pub(crate) fn focus_comment(&mut self, doc: &str, id: String, cx: &mut Context<Self>) {
        if self.state.split.active().active_route().doc_id() != Some(doc)
            || !self.comments_available(doc)
        {
            return;
        }
        self.state.inspector_tab = Some(DocInspectorTab::Comments);
        self.sync_comments_context(cx);
        let read_denied = self.cloud.comments.session.request().is_some_and(|(r, t)| {
            self.cloud
                .comments
                .permissions
                .state_for(r.scope(), &t, self.cloud.comments.account_epoch)
                .is_read_denied()
        });
        if !read_denied {
            self.cloud.comments.focused = Some(id);
        }
        cx.notify();
    }

    pub(crate) fn reveal_comment(&mut self, id: &str, cx: &mut Context<Self>) {
        self.cloud.comments.focused = Some(id.to_owned());
        if let Some(editor) = self.editor_host.pane_entity(self.state.split.active().id) {
            editor.update(cx, |view, cx| {
                view.scroll_to_comment(id, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn open_comment_composer(&mut self, composer: Composer, cx: &mut Context<Self>) {
        let Some((request, target)) = self.cloud.comments.session.request() else {
            return;
        };
        let perms = self.comment_permissions(&target.doc_id);
        let allowed = match &composer {
            Composer::Edit {
                id,
                parent,
                original,
            } => {
                let owned = self
                    .cloud
                    .comments
                    .rows
                    .entry(id, parent.as_deref())
                    .and_then(|entry| entry.author.as_ref())
                    .is_some_and(|author| author.id == request.scope().user_id);
                perms.can_edit(owned) && comment_plain_text(original).is_some()
            }
            Composer::New(_) => perms.can_create_comment(),
        };
        if allowed {
            self.cloud.comments.composer_revision += 1;
            self.cloud.comments.composer = Some(composer);
            self.cloud.comments.pending_delete = None;
            self.cloud.comments.error = None;
            cx.notify();
        }
    }

    pub(crate) fn set_comment_draft(
        &mut self,
        request: &ScopedRequest,
        target: CommentDraftTarget,
        text: &str,
    ) {
        self.cloud
            .comments
            .session
            .set_draft(request, target, Some(json!(text)));
    }

    pub(crate) fn cancel_comment_composer(&mut self, cx: &mut Context<Self>) {
        let comments = &mut self.cloud.comments;
        if let Some((request, target)) = comments.session.request()
            && let Some(Composer::New(draft)) = comments.composer.take()
        {
            if draft == CommentDraftTarget::Root {
                comments.anchors.remove(&(request.scope().clone(), target));
            }
            comments.session.set_draft(&request, draft, None);
        }
        comments.composer = None;
        comments.error = None;
        comments.retry = None;
        cx.notify();
    }

    pub(crate) fn run_comment_action(
        &mut self,
        action: CommentAction,
        edit_text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let state = &self.cloud.comments;
        let Some((request, target)) = state.session.request() else {
            return;
        };
        if state.busy
            || self.state.inspector_tab != Some(DocInspectorTab::Comments)
            || !self.live_comment_context(&request, &target)
        {
            return;
        }
        let composer = state.composer.clone();
        let in_inbox = matches!(action, CommentAction::List | CommentAction::Sync);
        let perms = self.comment_permissions(&target.doc_id);
        if !in_inbox && !may_mutate(state, request.scope(), perms, &action, composer.as_ref()) {
            return;
        }
        let allow_doc_mark = perms.allows_doc_mark_write(self.can_edit_doc(&target.doc_id));
        let epoch = state.account_epoch;
        let fetch_permissions = state
            .permissions
            .needs_fetch(request.scope(), &target, epoch);
        let retry_text = edit_text.clone();
        let body = edit_text.unwrap_or_else(|| state.composer_text());
        if matches!(action, CommentAction::Submit) && body.trim().is_empty() {
            return;
        }
        // An edit replaces only the text of a plain body and never sends a rewritten body. It
        // also never overwrites a body that changed since the editor opened.
        let edited = match (&action, composer.as_ref()) {
            (
                CommentAction::Submit,
                Some(Composer::Edit {
                    id,
                    parent,
                    original,
                }),
            ) => {
                let current = state.rows.entry(id, parent.as_deref());
                match with_comment_plain_text(original, &body) {
                    Some(edited) if current.is_some_and(|entry| entry.content == *original) => {
                        Some(edited)
                    }
                    _ => {
                        let msg = Key::CollabDiscussionCommentChangedError.t(self.state.locale());
                        self.cloud.comments.error = Some(msg.into());
                        cx.notify();
                        return;
                    }
                }
            }
            _ => None,
        };
        let quote = state.quote().map(str::to_owned);
        let selection = state
            .anchors
            .get(&(request.scope().clone(), target.clone()))
            .cloned();
        let query = state.session.list_query(PAGE_SIZE);
        if matches!(action, CommentAction::List) && query.is_none() {
            return;
        }
        if matches!(action, CommentAction::Sync) && state.session.changes_query(PAGE_SIZE).is_none()
        {
            return;
        }
        let Some(mut port) = self.collab_runtime.comments.take() else {
            return;
        };
        let doc_title = self
            .state
            .store
            .get_doc(&target.doc_id)
            .map(|entry| entry.meta.title.clone())
            .unwrap_or_default();
        let doc_mode = match self.state.split.active().active_mode() {
            DocViewMode::Edgeless => CommentDocMode::Edgeless,
            _ => CommentDocMode::Page,
        };
        let draft_revision = state.composer_revision;
        let auth_origin = self.cloud.auth_origin(request.scope());
        if !in_inbox {
            self.cloud.comments.pending_delete = None;
        }
        self.cloud.comments.busy = true;
        self.cloud.comments.error = None;
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let (fetched_perms, perm_error, result) =
                if matches!(action, CommentAction::Sync | CommentAction::List) {
                    let (perm_state, perm_err) = if fetch_permissions {
                        let res = port.comment_permissions(request.scope(), &target).await;
                        (
                            Some(CommentPermissionsState::from_result(res.as_ref().copied())),
                            res.err(),
                        )
                    } else {
                        (None, None)
                    };
                    let res = if let Some(
                        e @ (RemoteError::SessionExpired | RemoteError::AccountDeleted),
                    ) = &perm_err
                    {
                        Some(Err(e.clone()))
                    } else if perm_state.is_some_and(CommentPermissionsState::is_read_denied) {
                        Some(Ok(Response::ReadDenied))
                    } else if matches!(action, CommentAction::Sync) {
                        match shell.update(cx, |this, _| {
                            let session = &this.cloud.comments.session;
                            (this.live_comment_context(&request, &target)
                                && session.accepts(&request))
                            .then(|| session.sync_changes(&mut *port, PAGE_SIZE))
                        }) {
                            Ok(Some(sync)) => sync.await.map(|receipt| receipt.map(Response::Sync)),
                            _ => None,
                        }
                    } else {
                        request
                            .run(|| async {
                                let Some(query) = query else {
                                    return Err(rejected());
                                };
                                let page =
                                    port.list_comments(request.scope(), &target, &query).await?;
                                Ok(Response::List(query, page))
                            })
                            .await
                    };
                    (perm_state, perm_err, res)
                } else {
                    let work = async {
                        match &action {
                            CommentAction::Submit => {
                                let Some(composer) = &composer else {
                                    return Err(rejected());
                                };
                                match composer {
                                    Composer::New(CommentDraftTarget::Root) => {
                                        let content =
                                            comment_body(&body, quote.as_deref(), doc_mode);
                                        port.create_comment(
                                            request.scope(),
                                            &CreateCommentInput {
                                                doc_id: target.doc_id.clone(),
                                                workspace_id: target.workspace_id.clone(),
                                                doc_title,
                                                doc_mode,
                                                content,
                                                mentions: None,
                                            },
                                        )
                                        .await
                                        .map(|comment| Response::NewComment(comment, selection))
                                    }
                                    Composer::New(CommentDraftTarget::Reply(id)) => {
                                        let content = comment_body(&body, None, doc_mode);
                                        port.create_reply(
                                            request.scope(),
                                            &CreateReplyInput {
                                                comment_id: id.clone(),
                                                doc_title,
                                                doc_mode,
                                                content,
                                                mentions: None,
                                            },
                                        )
                                        .await
                                        .map(Response::NewReply)
                                    }
                                    Composer::Edit { id, parent, .. } => {
                                        let Some(content) = edited.clone() else {
                                            return Err(rejected());
                                        };
                                        let ok = if parent.is_some() {
                                            port.update_reply(request.scope(), id, &content).await?
                                        } else {
                                            port.update_comment(request.scope(), id, &content)
                                                .await?
                                        };
                                        ok.then(|| {
                                            Response::Edit(id.clone(), parent.clone(), content)
                                        })
                                        .ok_or_else(rejected)
                                    }
                                }
                            }
                            CommentAction::Resolve(id, value) => port
                                .resolve_comment(request.scope(), id, *value)
                                .await?
                                .then(|| Response::Resolve(id.clone(), *value))
                                .ok_or_else(rejected),
                            CommentAction::Delete { id, parent } => {
                                let ok = if parent.is_some() {
                                    port.delete_reply(request.scope(), id).await?
                                } else {
                                    port.delete_comment(request.scope(), id).await?
                                };
                                ok.then(|| Response::Delete(id.clone(), parent.clone()))
                                    .ok_or_else(rejected)
                            }
                            CommentAction::List | CommentAction::Sync => Err(rejected()),
                        }
                    };
                    // A mutation reports its result even after the panel moved to another
                    // document, so the receipt can still settle the work that it started.
                    (None, None, Some(work.await))
                };
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.comments.get_or_insert(port);
                if let Some(error) = super::remote_error::most_severe_auth_error(
                    perm_error
                        .as_ref()
                        .into_iter()
                        .chain(result.as_ref().and_then(|res| res.as_ref().err())),
                ) {
                    this.forward_cloud_remote_error(
                        request.scope(),
                        auth_origin,
                        RemoteErrorScope::SessionOnly,
                        error,
                        cx,
                    );
                }
                let same_origin = this.cloud.auth_origin(request.scope()) == auth_origin;
                let current = same_origin && this.comment_target_current(&request, &target, epoch);
                // The server holds the comment mutation now: sync the anchor or mark in its own
                // document even when locked or when the panel moved to another document meanwhile.
                if current
                    && allow_doc_mark
                    && this
                        .comment_permissions(&target.doc_id)
                        .allows_doc_mark_write(this.can_edit_doc(&target.doc_id))
                {
                    let doc_update = match &result {
                        Some(Ok(Response::NewComment(c, Some(sel)))) => Some((
                            sel.document_id.as_str(),
                            CommentDocUpdate::Attach(sel, &c.entry.id),
                        )),
                        Some(Ok(Response::Resolve(id, resolved))) => Some((
                            target.doc_id.as_str(),
                            CommentDocUpdate::Mark(id, Some(!resolved)),
                        )),
                        Some(Ok(Response::Delete(id, None))) => {
                            Some((target.doc_id.as_str(), CommentDocUpdate::Mark(id, None)))
                        }
                        _ => None,
                    };
                    if let Some((doc_id, update)) = doc_update {
                        this.sync_comment_doc_mark(doc_id, update, cx);
                    }
                }
                let accepts = this.cloud.comments.session.accepts(&request);
                let live = same_origin && this.live_comment_context(&request, &target);
                if !live || !accepts {
                    if accepts {
                        this.cloud.comments.busy = false;
                        this.cloud.comments.tick = None;
                    }
                    if current
                        && let Some(Ok(Response::NewComment(..) | Response::NewReply(..))) = &result
                        && let Some(Composer::New(draft)) = &composer
                    {
                        let comments = &mut this.cloud.comments;
                        if *draft == CommentDraftTarget::Root {
                            comments
                                .anchors
                                .remove(&(request.scope().clone(), target.clone()));
                        }
                        comments.session.discard_submitted_draft(
                            request.scope(),
                            &target,
                            draft,
                            &json!(body),
                        );
                    }
                    cx.notify();
                    return;
                }
                this.cloud.comments.busy = false;
                if let Some(perm_state) = fetched_perms {
                    let local_can_edit = this.can_edit_doc(&target.doc_id);
                    this.cloud.comments.commit_fetched_permissions(
                        request.scope(),
                        &target,
                        epoch,
                        perm_state,
                        local_can_edit,
                    );
                }
                match result {
                    Some(Ok(response)) => {
                        this.cloud.comments.retry = None;
                        apply_response(
                            &mut this.cloud.comments,
                            response,
                            &request,
                            &target,
                            epoch,
                            composer.as_ref(),
                            draft_revision,
                        );
                    }
                    Some(Err(error)) => {
                        let revoked = matches!(error, RemoteError::PermissionRevoked);
                        if revoked {
                            this.cloud.comments.permissions.revoke(
                                request.scope().clone(),
                                target.clone(),
                                epoch,
                            );
                            this.cloud.comments.apply_read_denial();
                        }
                        this.cloud.comments.error = Some(error.to_string());
                        this.cloud.comments.tick = None;
                        this.cloud.comments.retry = Some(if revoked {
                            let refresh = if this
                                .cloud
                                .comments
                                .session
                                .changes_query(PAGE_SIZE)
                                .is_some()
                            {
                                CommentAction::Sync
                            } else {
                                CommentAction::List
                            };
                            (refresh, None)
                        } else {
                            (action, retry_text)
                        });
                    }
                    None => {}
                }
                this.schedule_comment_sync(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]
    use std::sync::{Arc, Mutex};

    use affine_client::{
        AccountAccess, HostKind, WorkspaceSession,
        remote::{
            Comment, CommentChangePage, CommentTarget, CommentsPort, CreateCommentInput,
            CreateReplyInput, Page, PageQuery, RemoteFuture, Reply,
        },
    };
    use affine_store::AccountScope;
    use ui::{
        AppContext as _, Application, Bounds, EntityId, HeadlessPlatform, WindowBounds,
        WindowOptions, point, px, size,
    };
    use ui_tokens::ThemeMode;

    use super::CommentEditorBindings;
    use crate::{
        DesktopAppState, DesktopShellView, WorkspaceKind,
        cloud::{CloudBinding, DesktopCollabPorts},
        register_desktop_fonts,
        split_view::DesktopRoute,
    };

    struct StubCommentsPort;

    impl CommentsPort for StubCommentsPort {
        fn list_comments<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            _: &'a CommentTarget,
            _: &'a PageQuery,
        ) -> RemoteFuture<'a, Page<Comment>> {
            let user_id = scope.user_id.clone();
            Box::pin(async move {
                Ok(Page {
                    total_count: 1,
                    items: vec![Comment {
                        entry: affine_client::remote::CommentEntry {
                            id: "c-1".into(),
                            author: Some(affine_client::remote::CommentAuthor {
                                id: user_id,
                                name: "Lin".into(),
                                avatar_url: None,
                            }),
                            content: serde_json::json!({}),
                            created_at_ms: 1,
                            updated_at_ms: 1,
                        },
                        resolved: false,
                        replies: Vec::new(),
                    }],
                    start_cursor: None,
                    end_cursor: None,
                    has_next_page: false,
                })
            })
        }

        fn list_comment_changes<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CommentTarget,
            _: &'a PageQuery,
        ) -> RemoteFuture<'a, CommentChangePage> {
            Box::pin(async {
                Ok(CommentChangePage::Changes(Page {
                    total_count: 0,
                    items: Vec::new(),
                    start_cursor: None,
                    end_cursor: None,
                    has_next_page: false,
                }))
            })
        }

        fn create_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CreateCommentInput,
        ) -> RemoteFuture<'a, Comment> {
            Box::pin(async { Err(super::rejected()) })
        }

        fn update_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a serde_json::Value,
        ) -> RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }

        fn delete_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }

        fn resolve_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: bool,
        ) -> RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }

        fn create_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CreateReplyInput,
        ) -> RemoteFuture<'a, Reply> {
            Box::pin(async { Err(super::rejected()) })
        }

        fn update_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a serde_json::Value,
        ) -> RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }

        fn delete_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }
    }

    #[test]
    fn connect_comment_editor_skips_steady_state_and_rebinds_on_every_key_dimension() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        let docs: Vec<String> = state
            .store
            .docs
            .iter()
            .filter(|(_, entry)| !entry.meta.trashed)
            .map(|(id, _)| id.clone())
            .collect();
        let doc_a = docs[0].clone();
        let doc_b = docs[1].clone();
        state.open_doc_in_active_pane(&doc_a);
        let ws_idx = state.store.active_workspace_idx;
        state.store.workspaces[ws_idx].kind = WorkspaceKind::Cloud;

        let scope = AccountScope {
            origin: "https://example.com".parse().expect("origin"),
            user_id: "lin".into(),
        };
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let scope_init = scope.clone();
        let doc_init = doc_a.clone();
        let wh = app.update(|cx| {
            register_desktop_fonts(cx).expect("fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut shell = DesktopShellView::new(state, cx);
                        let shell_id = shell.state.store.active_workspace().id.clone();
                        let session = WorkspaceSession::new(
                            "team-ws",
                            "lin",
                            1,
                            HostKind::Native,
                            "demo",
                            "https://example.com",
                            1_796_385_600_000,
                        )
                        .expect("session");
                        shell.cloud.active_scope = Some(scope_init.clone());
                        shell
                            .cloud
                            .access
                            .insert(scope_init.clone(), AccountAccess::Active);
                        shell.cloud.auth_generations.insert(scope_init.clone(), 1);
                        shell.cloud.binding = Some(CloudBinding {
                            scope: scope_init,
                            remote_id: "team-ws".into(),
                            shell_id,
                            session: Arc::new(Mutex::new(session)),
                            editor_updates: Default::default(),
                            doc_id: Some(doc_init),
                            collaborators: Vec::new(),
                            #[cfg(target_arch = "wasm32")]
                            web_root_revision: None,
                            #[cfg(target_arch = "wasm32")]
                            web_doc_revisions: Default::default(),
                        });
                        shell.attach_collab_ports(
                            DesktopCollabPorts {
                                comments: Some(Box::new(StubCommentsPort)),
                                ..Default::default()
                            },
                            cx,
                        );
                        shell
                    })
                },
            )
            .expect("window")
        });
        let hw = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");

        let frame = || {
            hw.request_frame();
            platform.run_until_parked();
            hw.request_frame();
        };
        let updates = || app.update(|cx| cx.global::<CommentEditorBindings>().updates);
        let bound_count = |shell_entity: EntityId| {
            app.update(|cx| {
                cx.global::<CommentEditorBindings>()
                    .panes
                    .keys()
                    .filter(|(sid, _)| *sid == shell_entity)
                    .count()
            })
        };

        frame();
        let shell_entity = app.update(|cx| wh.entity(cx).expect("shell").entity_id());
        let initial_updates = updates();
        // Initial bind is fail-closed (`Pending`), then rebinds once prefetch settles (`Unsupported`).
        assert_eq!(initial_updates, 2);

        // Steady state across repeated frames: zero editor.update calls.
        for _ in 0..4 {
            frame();
        }
        assert_eq!(updates(), initial_updates);

        // 1) Focused comment change triggers rebind.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.focus_comment(&doc_a, "c-1".into(), cx);
            })
            .expect("focus change");
        });
        frame();
        assert_eq!(updates(), initial_updates + 1);
        frame();
        assert_eq!(updates(), initial_updates + 1);

        // 2) Writable toggle (write-fence) triggers rebind on/off.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell
                    .cloud
                    .set_workspace_write_fenced(scope.clone(), "team-ws".into(), true);
                cx.notify();
            })
            .expect("fence on");
        });
        frame();
        assert_eq!(updates(), initial_updates + 2);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell
                    .cloud
                    .set_workspace_write_fenced(scope.clone(), "team-ws".into(), false);
                cx.notify();
            })
            .expect("fence off");
        });
        frame();
        assert_eq!(updates(), initial_updates + 3);

        // 3) Doc switch triggers rebind (+1 initial Pending, +1 after prefetch settles).
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state.open_doc_in_active_pane(&doc_b);
                cx.notify();
            })
            .expect("doc switch");
        });
        frame();
        assert_eq!(updates(), initial_updates + 5);
        frame();
        assert_eq!(updates(), initial_updates + 5);

        // 4) Tab open + tab close on the same doc_id triggers rebind via tab_id.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let ws_scope = shell.state.current_scope();
                shell.state.split.panes[0].push_tab(
                    ws_scope,
                    DesktopRoute::Doc(doc_b.clone()),
                    crate::split_view::DocViewMode::Page,
                );
                cx.notify();
            })
            .expect("new tab");
        });
        frame();
        assert_eq!(updates(), initial_updates + 6);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let active_idx = shell.state.split.panes[0].active_tab;
                assert!(shell.state.split.panes[0].close_tab(active_idx));
                cx.notify();
            })
            .expect("close tab");
        });
        frame();
        assert_eq!(updates(), initial_updates + 7);

        // 5) Cloud session epoch / access change triggers rebind & Disconnected steady-state skip.
        // Epoch bump clears cached permissions (+1 Pending, +1 after refresh settles).
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.cloud.auth_generations.insert(scope.clone(), 2);
                cx.notify();
            })
            .expect("epoch bump");
        });
        frame();
        assert_eq!(updates(), initial_updates + 9);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell
                    .cloud
                    .access
                    .insert(scope.clone(), AccountAccess::Sealed);
                cx.notify();
            })
            .expect("seal account");
        });
        frame();
        assert_eq!(updates(), initial_updates + 10);
        frame();
        assert_eq!(updates(), initial_updates + 10);
        // Unseal re-enters fail-closed (+1 Pending, +1 after refresh settles).
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell
                    .cloud
                    .access
                    .insert(scope.clone(), AccountAccess::Active);
                cx.notify();
            })
            .expect("unseal account");
        });
        frame();
        assert_eq!(updates(), initial_updates + 12);

        // 6) Replacing the editor entity triggers rebind when editor.entity_id() changes.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.editor_host.retain_panes(&[], cx);
                cx.notify();
            })
            .expect("drop editor entity");
        });
        frame();
        assert_eq!(updates(), initial_updates + 13);

        // 7) Split pane bind & pane close pruning.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let ws_scope = shell.state.current_scope();
                assert!(shell.state.split.split_active_doc_opposite_mode(ws_scope));
                cx.notify();
            })
            .expect("split pane");
        });
        frame();
        assert_eq!(bound_count(shell_entity), 2);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let active = shell.state.split.active_pane;
                assert!(shell.state.split.close_pane(active));
                cx.notify();
            })
            .expect("close pane");
        });
        frame();
        assert_eq!(bound_count(shell_entity), 1);
    }

    struct AuthErrorCommentsPort {
        perm_result: affine_client::remote::RemoteResult<
            Option<affine_client::remote::DocCommentPermissions>,
        >,
        resolve_err: affine_client::remote::RemoteError,
    }

    impl CommentsPort for AuthErrorCommentsPort {
        fn comment_permissions<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CommentTarget,
        ) -> RemoteFuture<'a, Option<affine_client::remote::DocCommentPermissions>> {
            let res = self.perm_result.clone();
            Box::pin(async move { res })
        }

        fn list_comments<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            _: &'a CommentTarget,
            _: &'a PageQuery,
        ) -> RemoteFuture<'a, Page<Comment>> {
            let user_id = scope.user_id.clone();
            Box::pin(async move {
                Ok(Page {
                    total_count: 1,
                    items: vec![Comment {
                        entry: affine_client::remote::CommentEntry {
                            id: "c-1".into(),
                            author: Some(affine_client::remote::CommentAuthor {
                                id: user_id,
                                name: "Lin".into(),
                                avatar_url: None,
                            }),
                            content: serde_json::json!({}),
                            created_at_ms: 1,
                            updated_at_ms: 1,
                        },
                        resolved: false,
                        replies: Vec::new(),
                    }],
                    start_cursor: None,
                    end_cursor: None,
                    has_next_page: false,
                })
            })
        }

        fn list_comment_changes<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CommentTarget,
            _: &'a PageQuery,
        ) -> RemoteFuture<'a, CommentChangePage> {
            Box::pin(async {
                Ok(CommentChangePage::Changes(Page {
                    total_count: 0,
                    items: Vec::new(),
                    start_cursor: None,
                    end_cursor: None,
                    has_next_page: false,
                }))
            })
        }

        fn create_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CreateCommentInput,
        ) -> RemoteFuture<'a, Comment> {
            let err = self.resolve_err.clone();
            Box::pin(async move { Err(err) })
        }

        fn update_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a serde_json::Value,
        ) -> RemoteFuture<'a, bool> {
            let err = self.resolve_err.clone();
            Box::pin(async move { Err(err) })
        }

        fn delete_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, bool> {
            let err = self.resolve_err.clone();
            Box::pin(async move { Err(err) })
        }

        fn resolve_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: bool,
        ) -> RemoteFuture<'a, bool> {
            let err = self.resolve_err.clone();
            Box::pin(async move { Err(err) })
        }

        fn create_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CreateReplyInput,
        ) -> RemoteFuture<'a, Reply> {
            let err = self.resolve_err.clone();
            Box::pin(async move { Err(err) })
        }

        fn update_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a serde_json::Value,
        ) -> RemoteFuture<'a, bool> {
            let err = self.resolve_err.clone();
            Box::pin(async move { Err(err) })
        }

        fn delete_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, bool> {
            let err = self.resolve_err.clone();
            Box::pin(async move { Err(err) })
        }
    }

    #[test]
    fn prefetch_comment_permissions_forwards_session_errors_and_blocks_reauth_required() {
        use affine_client::remote::{CommentPermissionsState, DocCommentPermissions, RemoteError};

        let scope = AccountScope {
            origin: "https://example.com".parse().expect("origin"),
            user_id: "lin".into(),
        };
        let target = CommentTarget {
            workspace_id: "team-ws".into(),
            doc_id: "doc-arch".into(),
        };

        let open_shell = |port: AuthErrorCommentsPort| {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
            state.open_doc_in_active_pane("doc-arch");
            let ws_idx = state.store.active_workspace_idx;
            state.store.workspaces[ws_idx].kind = WorkspaceKind::Cloud;
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let sc = scope.clone();
            let wh = app.update(|cx| {
                register_desktop_fonts(cx).expect("fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let mut shell = DesktopShellView::new(state, cx);
                            let shell_id = shell.state.store.active_workspace().id.clone();
                            let session = WorkspaceSession::new(
                                "team-ws",
                                "lin",
                                1,
                                HostKind::Native,
                                "demo",
                                "https://example.com",
                                1_796_385_600_000,
                            )
                            .expect("session");
                            shell.cloud.active_scope = Some(sc.clone());
                            shell.cloud.access.insert(sc.clone(), AccountAccess::Active);
                            shell.cloud.auth_generations.insert(sc.clone(), 1);
                            shell.cloud.accounts.insert(
                                sc.clone(),
                                crate::cloud::DesktopCloudAccount {
                                    profile: None,
                                    workspaces: vec![affine_client::remote::RemoteWorkspace {
                                        id: "team-ws".into(),
                                        name: "Team".into(),
                                        read_only: false,
                                    }],
                                },
                            );
                            shell.cloud.binding = Some(CloudBinding {
                                scope: sc,
                                remote_id: "team-ws".into(),
                                shell_id,
                                session: Arc::new(Mutex::new(session)),
                                editor_updates: Default::default(),
                                doc_id: Some("doc-arch".into()),
                                collaborators: Vec::new(),
                            });
                            shell.attach_collab_ports(
                                DesktopCollabPorts {
                                    comments: Some(Box::new(port)),
                                    ..Default::default()
                                },
                                cx,
                            );
                            shell
                        })
                    },
                )
                .expect("window")
            });
            (platform, app, wh)
        };

        // Prefetch comment_permissions forwards SessionExpired and AccountDeleted, and
        // comment_permissions returns NONE under ReauthRequired / Sealed (#3736).
        for (err, want) in [
            (RemoteError::SessionExpired, AccountAccess::ReauthRequired),
            (RemoteError::AccountDeleted, AccountAccess::Sealed),
        ] {
            let (platform, app, wh) = open_shell(AuthErrorCommentsPort {
                perm_result: Err(err),
                resolve_err: RemoteError::TransientNetwork,
            });
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    shell.cloud.comments.permissions.set(
                        scope.clone(),
                        target.clone(),
                        Some(1),
                        CommentPermissionsState::Resolved(DocCommentPermissions::ALL),
                    );
                    assert_eq!(
                        shell.comment_permissions("doc-arch"),
                        DocCommentPermissions::ALL
                    );
                    shell.prefetch_comment_permissions(scope.clone(), target.clone(), Some(1), cx);
                })
                .expect("prefetch");
            });
            platform.run_until_parked();
            app.update(|cx| {
                wh.update(cx, |shell, _, _| {
                    assert_eq!(shell.cloud.access(&scope), want);
                    assert_eq!(
                        shell.comment_permissions("doc-arch"),
                        DocCommentPermissions::NONE
                    );
                })
                .expect("assert");
            });
        }
    }
}
