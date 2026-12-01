mod state;

use std::{collections::HashMap, rc::Rc, time::Duration};

use affine_client::{
    AccountAccess,
    remote::{
        CommentDocMode, CommentDraftTarget, CommentTarget, CreateCommentInput, CreateReplyInput,
        ScopedRequest,
    },
};
use affine_store::AccountScope;
use playground::CommentSelection;
use serde_json::json;
use ui::Context;

use affine_client::remote::{
    CommentRows, comment_body, comment_plain_text, with_comment_plain_text,
};
pub use state::CommentContent;
pub(crate) use state::{CommentAction, Comments, Composer, Filter};
use state::{CommentDocUpdate, Response, apply_response, may_mutate, rejected};

use crate::{
    DesktopShellView, DocInspectorTab,
    split_view::{DocViewMode, PaneId},
};

const PAGE_SIZE: u32 = 20;
const SYNC_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
struct CommentEditorBindings {
    panes: HashMap<(ui::EntityId, PaneId), BoundCommentEditor>,
    updates: usize,
}

impl ui::Global for CommentEditorBindings {}

impl CommentEditorBindings {
    fn prune_shell(&mut self, shell_id: ui::EntityId, panes: &[crate::split_view::PaneState]) {
        self.panes
            .retain(|(sid, pid), _| *sid != shell_id || panes.iter().any(|pane| pane.id == *pid));
    }
}

#[derive(Clone, PartialEq, Eq)]
enum BoundCommentEditor {
    Disconnected {
        editor_id: ui::EntityId,
    },
    Connected {
        editor_id: ui::EntityId,
        tab_id: u64,
        workspace_id: String,
        doc_id: String,
        writable: bool,
        focused: Option<String>,
        epoch: Option<u64>,
    },
}

impl DesktopShellView {
    fn comment_key(&self, doc: &str) -> Option<(AccountScope, CommentTarget)> {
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
        (self.collab_runtime.comments.is_some() || self.cloud.comments.session.request().is_some())
            && self.has_comment_key(doc)
    }

    pub(crate) fn comments_writable(&self, doc: &str) -> bool {
        self.comments_available(doc) && self.can_edit_doc(doc)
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
        let previous = comments
            .session
            .request()
            .map(|(r, t)| (r.scope().clone(), t));
        if previous != context || comments.account_epoch != epoch {
            comments.clear_view();
            if let Some((scope, target)) = context {
                comments.account_epoch = epoch;
                comments.session.open(scope, target);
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
            }
            self.schedule_comment_sync(cx);
        } else {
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
        let writable = self.comments_writable(doc_id);
        let focused = self.cloud.comments.focused.as_deref().filter(|_| {
            self.cloud
                .comments
                .session
                .request()
                .is_some_and(|(_, target)| target.doc_id == doc_id)
        });
        let epoch = self
            .cloud
            .active_cloud_binding(workspace_id)
            .and_then(|binding| self.cloud.auth_generations.get(&binding.scope).copied());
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
        self.cloud.comments.filter = Filter::All;
        self.cloud.comments.focused = Some(id);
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
        let Some((_, target)) = self.cloud.comments.session.request() else {
            return;
        };
        let lossless = match &composer {
            Composer::Edit { original, .. } => comment_plain_text(original).is_some(),
            Composer::New(_) => true,
        };
        if lossless && self.comments_writable(&target.doc_id) {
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

    pub(crate) fn retry_comment_action(&mut self, cx: &mut Context<Self>) {
        if let Some((action, text)) = self.cloud.comments.retry.clone() {
            self.run_comment_action(action, text, cx);
        }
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
        if !in_inbox
            && (!self.comments_writable(&target.doc_id)
                || !may_mutate(state, request.scope(), &action, composer.as_ref()))
        {
            return;
        }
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
                        let msg = crate::i18n::comments_notifications(&self.state.display_language)
                            .comment_changed_error;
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
        let epoch = state.account_epoch;
        if !in_inbox {
            self.cloud.comments.pending_delete = None;
        }
        self.cloud.comments.busy = true;
        self.cloud.comments.error = None;
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let result = if matches!(action, CommentAction::Sync) {
                match shell.update(cx, |this, _| {
                    let session = &this.cloud.comments.session;
                    (this.live_comment_context(&request, &target) && session.accepts(&request))
                        .then(|| session.sync_changes(&mut *port, PAGE_SIZE))
                }) {
                    Ok(Some(sync)) => sync.await.map(|receipt| receipt.map(Response::Sync)),
                    _ => None,
                }
            } else {
                let work = async {
                    match &action {
                        CommentAction::List => {
                            let Some(query) = query else {
                                return Err(rejected());
                            };
                            port.list_comments(request.scope(), &target, &query)
                                .await
                                .map(|page| Response::List(query, page))
                        }
                        CommentAction::Submit => {
                            let Some(composer) = &composer else {
                                return Err(rejected());
                            };
                            let content = comment_body(&body, quote.as_deref(), doc_mode);
                            match composer {
                                Composer::New(CommentDraftTarget::Root) => port
                                    .create_comment(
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
                                    .map(|comment| Response::NewComment(comment, selection)),
                                Composer::New(CommentDraftTarget::Reply(id)) => port
                                    .create_reply(
                                        request.scope(),
                                        &CreateReplyInput {
                                            comment_id: id.clone(),
                                            doc_title,
                                            doc_mode,
                                            content: comment_body(&body, None, doc_mode),
                                            mentions: None,
                                        },
                                    )
                                    .await
                                    .map(Response::NewReply),
                                Composer::Edit { id, parent, .. } => {
                                    let Some(content) = edited.clone() else {
                                        return Err(rejected());
                                    };
                                    let ok = if parent.is_some() {
                                        port.update_reply(request.scope(), id, &content).await?
                                    } else {
                                        port.update_comment(request.scope(), id, &content).await?
                                    };
                                    ok.then(|| Response::Edit(id.clone(), parent.clone(), content))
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
                        CommentAction::Sync => Err(rejected()),
                    }
                };
                // A mutation reports its result even after the panel moved to another
                // document, so the receipt can still settle the work that it started.
                if matches!(action, CommentAction::List) {
                    request.run(|| work).await
                } else {
                    Some(work.await)
                }
            };
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.comments.get_or_insert(port);
                let current = this.comment_target_current(&request, &target, epoch);
                // The server holds the comment mutation now: sync the anchor or mark in its own
                // document even when locked or when the panel moved to another document meanwhile.
                if current && this.can_edit_doc(&target.doc_id) {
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
                if !this.live_comment_context(&request, &target)
                    || !this.cloud.comments.session.accepts(&request)
                {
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
                match result {
                    Some(Ok(response)) => {
                        this.cloud.comments.retry = None;
                        apply_response(
                            &mut this.cloud.comments,
                            response,
                            &request,
                            &target,
                            composer.as_ref(),
                            draft_revision,
                        );
                    }
                    Some(Err(error)) => {
                        this.cloud.comments.error = Some(error.to_string());
                        this.cloud.comments.tick = None;
                        this.cloud.comments.retry = Some((action, retry_text));
                    }
                    None => {}
                }
                this.schedule_comment_sync(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Apply a comment anchor or mark in the open unlocked editor, or fall back to the stored
    /// document when the pane is locked or another document is shown.
    fn sync_comment_doc_mark(
        &mut self,
        doc_id: &str,
        update: CommentDocUpdate<'_>,
        cx: &mut Context<Self>,
    ) {
        self.sync_editors(cx);
        let editors: Vec<_> = self
            .state
            .split
            .panes
            .iter()
            .filter(|pane| pane.active_route().doc_id() == Some(doc_id))
            .filter_map(|pane| self.editor_host.pane_entity(pane.id))
            .collect();
        let handled = editors.into_iter().any(|editor| {
            editor.update(cx, |view, cx| {
                match update {
                    CommentDocUpdate::Attach(sel, id) => view.attach_comment(sel, id, cx),
                    CommentDocUpdate::Mark(id, open) => {
                        view.update_comment_mark(doc_id, id, open, cx)
                    }
                }
                .unwrap_or(false)
            })
        });
        let stored = handled
            || match update {
                CommentDocUpdate::Attach(sel, id) => self.state.store.attach_comment(sel, id),
                CommentDocUpdate::Mark(id, open) => {
                    self.state.store.update_comment_mark(doc_id, id, open)
                }
            };
        if stored {
            self.sync_editors(cx);
            self.flush_persistence();
        }
    }

    fn schedule_comment_sync(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.cloud.comments;
        if self.state.inspector_tab != Some(DocInspectorTab::Comments)
            || state.tick.is_some()
            || state.error.is_some()
            || !state.loaded
        {
            return;
        }
        let timer = self.cloud_clock.0.timer(SYNC_INTERVAL);
        state.tick = Some(cx.spawn(async move |shell, cx| {
            timer.await;
            let _ = shell.update(cx, |this, cx| {
                this.cloud.comments.tick = None;
                if this.cloud.comments.busy {
                    this.schedule_comment_sync(cx);
                } else {
                    this.run_comment_action(CommentAction::Sync, None, cx);
                }
            });
        }));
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
            _: &'a AccountScope,
            _: &'a CommentTarget,
            _: &'a PageQuery,
        ) -> RemoteFuture<'a, Page<Comment>> {
            Box::pin(async {
                Ok(Page {
                    total_count: 0,
                    items: Vec::new(),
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
        assert_eq!(initial_updates, 1);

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

        // 3) Doc switch triggers rebind.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state.open_doc_in_active_pane(&doc_b);
                cx.notify();
            })
            .expect("doc switch");
        });
        frame();
        assert_eq!(updates(), initial_updates + 4);
        frame();
        assert_eq!(updates(), initial_updates + 4);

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
        assert_eq!(updates(), initial_updates + 5);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let active_idx = shell.state.split.panes[0].active_tab;
                assert!(shell.state.split.panes[0].close_tab(active_idx));
                cx.notify();
            })
            .expect("close tab");
        });
        frame();
        assert_eq!(updates(), initial_updates + 6);

        // 5) Cloud session epoch / access change triggers rebind & Disconnected steady-state skip.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.cloud.auth_generations.insert(scope.clone(), 2);
                cx.notify();
            })
            .expect("epoch bump");
        });
        frame();
        assert_eq!(updates(), initial_updates + 7);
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
        assert_eq!(updates(), initial_updates + 8);
        frame();
        assert_eq!(updates(), initial_updates + 8);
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
        assert_eq!(updates(), initial_updates + 9);

        // 6) Replacing the editor entity triggers rebind when editor.entity_id() changes.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.editor_host.retain_panes(&[], cx);
                cx.notify();
            })
            .expect("drop editor entity");
        });
        frame();
        assert_eq!(updates(), initial_updates + 10);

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
}
