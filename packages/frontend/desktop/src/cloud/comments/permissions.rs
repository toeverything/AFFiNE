use affine_client::remote::{CommentPermissionsState, CommentTarget, DocCommentPermissions};
use affine_store::AccountScope;
use ui::Context;

use super::{
    PAGE_SIZE, SYNC_INTERVAL,
    state::{CommentAction, CommentDocUpdate},
};
use crate::{DesktopShellView, DocInspectorTab};

impl DesktopShellView {
    pub(crate) fn comment_permissions(&self, doc: &str) -> DocCommentPermissions {
        if !self.comments_available(doc)
            || self.state.store.is_readonly_sqlite()
            || self.is_workspace_write_fenced()
            || self
                .state
                .store
                .get_doc(doc)
                .is_none_or(|entry| entry.meta.trashed)
        {
            return DocCommentPermissions::NONE;
        }
        if let Some(binding) = self
            .cloud
            .active_cloud_binding(&self.state.store.active_workspace().id)
        {
            use affine_client::auth::AccountAccess as Access;
            let blocked = |a: &Access| {
                matches!(
                    a,
                    Access::Sealed
                        | Access::SignedOut
                        | Access::VaultLocked
                        | Access::ReauthRequired
                )
            };
            if self
                .cloud
                .workspace_access
                .iter()
                .any(|((s, id), a)| s == &binding.scope && id == &binding.remote_id && blocked(a))
                || self.cloud.access.get(&binding.scope).is_some_and(blocked)
            {
                return DocCommentPermissions::NONE;
            }
        }
        let Some((scope, target)) = self.comment_key(doc) else {
            return DocCommentPermissions::NONE;
        };
        let epoch = self.cloud.auth_generations.get(&scope).copied();
        self.cloud
            .comments
            .permissions
            .state_for(&scope, &target, epoch)
            .effective(self.can_edit_doc(doc))
    }

    pub(crate) fn comments_writable(&self, doc: &str) -> bool {
        self.comment_permissions(doc).can_create_comment()
    }

    pub(super) fn prefetch_comment_permissions(
        &mut self,
        scope: AccountScope,
        target: CommentTarget,
        epoch: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.cloud.comments.busy || self.cloud.comments.permissions_inflight {
            return;
        }
        let Some(mut port) = self.collab_runtime.comments.take() else {
            return;
        };
        let auth_origin = self.cloud.auth_origin(&scope);
        self.cloud.comments.permissions_inflight = true;
        cx.spawn(async move |shell, cx| {
            let res = port.comment_permissions(&scope, &target).await;
            let perm_state = CommentPermissionsState::from_result(res.as_ref().copied());
            let perm_error = res.err();
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.comments.get_or_insert(port);
                this.cloud.comments.permissions_inflight = false;
                if let Some(error) = perm_error {
                    this.forward_cloud_remote_error(
                        &scope,
                        auth_origin,
                        super::RemoteErrorScope::SessionOnly,
                        &error,
                        cx,
                    );
                }
                if epoch == this.cloud.auth_generations.get(&scope).copied()
                    && this.comment_key(&target.doc_id).as_ref()
                        == Some(&(scope.clone(), target.clone()))
                {
                    this.cloud.comments.permissions.set(
                        scope.clone(),
                        target.clone(),
                        epoch,
                        perm_state,
                    );
                    if perm_state.is_read_denied()
                        && this
                            .cloud
                            .comments
                            .session
                            .request()
                            .is_some_and(|(r, t)| r.scope() == &scope && t == target)
                    {
                        this.cloud.comments.apply_read_denial();
                    }
                }
                // Always wake render after returning `port` so an open Comments panel on another
                // workspace that waited for the port can start its initial `List`.
                cx.notify();
            });
        })
        .detach();
    }

    /// Apply a comment anchor or mark in the open unlocked editor, or fall back to the stored
    /// document when the pane is locked or another document is shown.
    pub(super) fn sync_comment_doc_mark(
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

    pub(crate) fn retry_comment_action(&mut self, cx: &mut Context<Self>) {
        let Some((mut action, text)) = self.cloud.comments.retry.clone() else {
            return;
        };
        let comments = &mut self.cloud.comments;
        if let Some((request, target)) = comments.session.request()
            && comments
                .permissions
                .state_for(request.scope(), &target, comments.account_epoch)
                .is_read_denied()
        {
            comments
                .permissions
                .mark_stale(request.scope(), &target, comments.account_epoch);
        }
        if matches!(action, CommentAction::Sync)
            && comments.session.changes_query(PAGE_SIZE).is_none()
        {
            action = CommentAction::List;
        }
        self.run_comment_action(action, text, cx);
    }

    pub(super) fn schedule_comment_sync(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.cloud.comments;
        let epoch = state.account_epoch;
        let read_denied = state.session.request().is_some_and(|(r, t)| {
            state
                .permissions
                .state_for(r.scope(), &t, epoch)
                .is_read_denied()
        });
        if self.state.inspector_tab != Some(DocInspectorTab::Comments)
            || state.tick.is_some()
            || state.error.is_some()
            || !state.loaded
            || read_denied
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
