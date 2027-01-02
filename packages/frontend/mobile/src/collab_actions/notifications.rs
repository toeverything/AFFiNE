//! Async drivers of the notification inbox. The bell of Home shows the unread count of the
//! signed-in cloud account. A silent refresh every 60 seconds repaints the shell only when the
//! inbox changed or the `Notifications` sheet shows it. An opened notification leads to its
//! workspace, document, comment thread, or invitation through the typed `NotificationTarget`.

use std::time::Duration;

use affine_client::remote::{
    InviteToken, Notification, NotificationDocMode, NotificationKind, Page, PageQuery, RemoteError,
    ScopedRequest,
};
use affine_client::{DirectKind, Origin, WorkspaceSyncStatus};
use affine_i18n::Key;
use ui::Context;

use super::{CollabError, HostTurn, wait_for_host};
use crate::{
    MobileShellView,
    cloud_actions::HostCheckout,
    state::{
        CollabMessage, DocMode, MobileSheet, NOTIFICATION_PAGE_SIZE, NotificationJump,
        workspace_account_scope,
    },
};

/// How often the inbox reads its first page again.
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub(crate) enum InboxAction {
    List,
    Read(String),
    ReadAll,
}

enum Receipt {
    Page(PageQuery, Page<Notification>),
    Read(bool),
}

impl MobileShellView {
    /// Follow the signed-in account each frame: a new account starts its inbox, a sign-out
    /// stops it, and an opened notification shows its target once its workspace shows.
    pub(crate) fn sync_notification_inbox(&mut self, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx);
        if self.state.follow_discussion_context(now_ms) {
            self.run_inbox_action(InboxAction::List, cx);
        }
        self.reveal_notification_jump(cx);
    }

    pub(crate) fn run_inbox_action(&mut self, action: InboxAction, cx: &mut Context<Self>) {
        let inbox = &self.state.discussion.inbox;
        if inbox.busy || !inbox.available() {
            return;
        }
        let Some(request) = inbox.session.request() else {
            return;
        };
        let auth_epoch = self.state.cloud.session_epoch_for(request.scope());
        let query = inbox.session.list_query(NOTIFICATION_PAGE_SIZE);
        if matches!(action, InboxAction::List) && query.is_none() {
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let first = HostCheckout::take(&shared);
        // The first page of a new inbox tries again on the next frame.
        if first.is_none() && !inbox.started {
            return;
        }
        let inbox = &mut self.state.discussion.inbox;
        inbox.started = true;
        inbox.busy = true;
        inbox.message = None;
        cx.spawn(async move |view, cx| {
            let turn = wait_for_host(first, &shared, &view, cx, |shell| {
                shell.inbox_accepts(&request)
            })
            .await;
            let mut checkout = match turn {
                HostTurn::Ready(checkout) => Some(checkout),
                HostTurn::Busy => None,
                // Another account or a sign-out started the inbox again.
                HostTurn::Stale => return,
            };
            let host_held = checkout.is_none();
            let port = checkout
                .as_mut()
                .and_then(|checkout| checkout.as_mut())
                .and_then(|host| host.notifications_port());
            let scope = request.scope();
            let result = match (port, &action, query) {
                (None, ..) if host_held => Err(RemoteError::TransientNetwork.into()),
                (None, ..) => Err(CollabError::NotConnected),
                (Some(port), InboxAction::List, Some(query)) => port
                    .list_notifications(scope, &query)
                    .await
                    .map(|page| Receipt::Page(query, page))
                    .map_err(Into::into),
                (Some(port), InboxAction::Read(id), _) => port
                    .read_notification(scope, id)
                    .await
                    .map(Receipt::Read)
                    .map_err(Into::into),
                (Some(port), InboxAction::ReadAll, _) => port
                    .read_all_notifications(scope)
                    .await
                    .map(Receipt::Read)
                    .map_err(Into::into),
                (Some(_), InboxAction::List, None) => Err(CollabError::NotConnected),
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.apply_inbox_receipt(&request, auth_epoch, &action, result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn inbox_accepts(&self, request: &ScopedRequest) -> bool {
        let inbox = &self.state.discussion.inbox;
        inbox.session.accepts(request) && self.state.inbox_scope() == Some(request.scope())
    }

    fn apply_inbox_receipt(
        &mut self,
        request: &ScopedRequest,
        auth_epoch: Option<u64>,
        action: &InboxAction,
        result: Result<Receipt, CollabError>,
        cx: &mut Context<Self>,
    ) {
        if let Err(CollabError::Remote(ref err)) = result {
            let now_ms = self.now_ms(cx);
            self.state
                .forward_remote_auth_error(request.scope(), auth_epoch, None, err, now_ms);
        }
        if !self.inbox_accepts(request)
            || self.state.cloud.session_epoch_for(request.scope()) != auth_epoch
        {
            return;
        }
        let message = match &result {
            Err(error) => Some(self.collab_error_message(error)),
            Ok(Receipt::Read(false)) => Some(self.collab_error_message(&CollabError::Remote(
                RemoteError::Protocol("The notification was not marked as read".into()),
            ))),
            Ok(_) => None,
        };
        let inbox = &mut self.state.discussion.inbox;
        inbox.busy = false;
        inbox.message = message;
        match (result, action) {
            (Ok(Receipt::Page(query, page)), _) => {
                if inbox.session.accept_list_page(request, &query, &page) {
                    inbox.loaded = true;
                    for entry in page.items {
                        match inbox.entries.iter_mut().find(|n| n.id == entry.id) {
                            Some(previous) => *previous = entry,
                            None => inbox.entries.push(entry),
                        }
                    }
                }
            }
            (Ok(Receipt::Read(true)), InboxAction::Read(id)) => {
                if let Some(entry) = inbox.entries.iter_mut().find(|n| &n.id == id) {
                    entry.read = true;
                }
            }
            (Ok(Receipt::Read(true)), InboxAction::ReadAll) => {
                inbox.marked_all = true;
                for entry in &mut inbox.entries {
                    entry.read = true;
                }
            }
            _ => {}
        }
        self.drain_pending_reads(cx);
        self.schedule_inbox_refresh(cx);
    }

    /// Mark the next notification that was opened during another request.
    fn drain_pending_reads(&mut self, cx: &mut Context<Self>) {
        let inbox = &mut self.state.discussion.inbox;
        let entries = &inbox.entries;
        inbox
            .pending_reads
            .retain(|id| entries.iter().any(|entry| &entry.id == id && !entry.read));
        if !inbox.pending_reads.is_empty() {
            let id = inbox.pending_reads.remove(0);
            self.run_inbox_action(InboxAction::Read(id), cx);
        }
    }

    fn schedule_inbox_refresh(&mut self, cx: &mut Context<Self>) {
        let inbox = &mut self.state.discussion.inbox;
        if !inbox.available() || !inbox.started || inbox.refresh.is_some() {
            return;
        }
        let timer = cx.background_executor().timer(REFRESH_INTERVAL);
        inbox.refresh = Some(cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |shell, cx| {
                shell.state.discussion.inbox.refresh = None;
                shell.refresh_inbox(false, cx);
            });
        }));
    }

    /// Read the first page again without a repaint, unless it changed the inbox or the sheet
    /// shows it. Only a refresh that the user started (`user`) reports a failure.
    pub(crate) fn refresh_inbox(&mut self, user: bool, cx: &mut Context<Self>) {
        let inbox = &self.state.discussion.inbox;
        let Some(request) = inbox.session.request().filter(|_| inbox.available()) else {
            return;
        };
        let auth_epoch = self.state.cloud.session_epoch_for(request.scope());
        if inbox.busy {
            self.schedule_inbox_refresh(cx);
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let first = HostCheckout::take(&shared);
        // A silent refresh waits for the next period.
        if first.is_none() && !user {
            self.schedule_inbox_refresh(cx);
            return;
        }
        self.state.discussion.inbox.busy = true;
        let query = PageQuery::new(None, NOTIFICATION_PAGE_SIZE);
        cx.spawn(async move |view, cx| {
            let turn = wait_for_host(first, &shared, &view, cx, |shell| {
                shell.inbox_accepts(&request)
            })
            .await;
            let mut checkout = match turn {
                HostTurn::Ready(checkout) => Some(checkout),
                HostTurn::Busy => None,
                HostTurn::Stale => return,
            };
            let host_held = checkout.is_none();
            let port = checkout
                .as_mut()
                .and_then(|checkout| checkout.as_mut())
                .and_then(|host| host.notifications_port());
            let result = match port {
                Some(port) => port
                    .list_notifications(request.scope(), &query)
                    .await
                    .map_err(CollabError::from),
                None if host_held => Err(RemoteError::TransientNetwork.into()),
                None => Err(CollabError::NotConnected),
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let now_ms = shell.now_ms(cx);
                let changed =
                    shell.merge_refreshed_page(&request, auth_epoch, &query, result, user, now_ms);
                if changed || shell.state.active_sheet == MobileSheet::Notifications {
                    cx.notify();
                }
                if shell.inbox_accepts(&request) {
                    shell.drain_pending_reads(cx);
                    shell.schedule_inbox_refresh(cx);
                }
            });
        })
        .detach();
    }

    /// Merge a refreshed first page. A failure shows only when the user started the refresh.
    /// Return whether the inbox changed.
    fn merge_refreshed_page(
        &mut self,
        request: &ScopedRequest,
        auth_epoch: Option<u64>,
        query: &PageQuery,
        page: Result<Page<Notification>, CollabError>,
        user: bool,
        now_ms: f64,
    ) -> bool {
        let auth_changed = if let Err(CollabError::Remote(ref err)) = page {
            self.state
                .forward_remote_auth_error(request.scope(), auth_epoch, None, err, now_ms)
        } else {
            false
        };
        if !self.inbox_accepts(request)
            || self.state.cloud.session_epoch_for(request.scope()) != auth_epoch
        {
            return auth_changed;
        }
        let page = match page {
            Ok(page) => page,
            Err(error) => {
                self.state.discussion.inbox.busy = false;
                if user {
                    let message = self.collab_error_message(&error);
                    self.state.discussion.inbox.message = Some(message);
                }
                return user || auth_changed;
            }
        };
        let inbox = &mut self.state.discussion.inbox;
        inbox.busy = false;
        let cleared = inbox.message.take().is_some();
        let before = (inbox.loaded, inbox.marked_all, inbox.may_have_more_unread());
        if !inbox.loaded {
            inbox.session.accept_list_page(request, query, &page);
            inbox.loaded = true;
        }
        let mut merged = page.items;
        for previous in &inbox.entries {
            if !merged.iter().any(|entry| entry.id == previous.id) {
                merged.push(previous.clone());
            }
        }
        if merged.iter().any(|entry| !entry.read) {
            inbox.marked_all = false;
        }
        let after = (inbox.loaded, inbox.marked_all, inbox.may_have_more_unread());
        if merged == inbox.entries && before == after {
            return cleared;
        }
        inbox.entries = merged;
        true
    }

    /// Open the `Notifications` sheet and read its first page again.
    pub(crate) fn open_notifications_action(&mut self, cx: &mut Context<Self>) -> bool {
        self.state.discussion.inbox.menu_open = false;
        let now_ms = self.now_ms(cx);
        self.state.open_sheet_from(
            MobileSheet::Notifications,
            Some("mobile.home.notifications_btn"),
            now_ms,
        );
        if !self.state.discussion.inbox.available() {
            return true;
        }
        if self.state.discussion.inbox.started {
            self.refresh_inbox(true, cx);
        } else {
            self.run_inbox_action(InboxAction::List, cx);
        }
        true
    }

    /// Open the notification `id`: mark it as read and show where it leads.
    pub(crate) fn open_notification_action(&mut self, id: &str, cx: &mut Context<Self>) {
        let inbox = &mut self.state.discussion.inbox;
        let Some(scope) = inbox.scope().cloned() else {
            return;
        };
        let Some(notification) = inbox.entries.iter().find(|n| n.id == id).cloned() else {
            return;
        };
        if !notification.read {
            if !inbox.busy {
                self.run_inbox_action(InboxAction::Read(id.to_owned()), cx);
            } else if !inbox.pending_reads.iter().any(|pending| pending == id) {
                inbox.pending_reads.push(id.to_owned());
            }
        }
        let now_ms = self.now_ms(cx);
        let target = &notification.target;
        if notification.kind == NotificationKind::Invitation
            && let Some(invite) = target.invite_id.as_deref()
        {
            self.state.close_sheet(now_ms);
            self.open_invite(scope.origin, InviteToken::new(invite), cx);
            return;
        }
        let members = matches!(
            notification.kind,
            NotificationKind::InvitationAccepted
                | NotificationKind::InvitationReviewRequest
                | NotificationKind::InvitationBlocked
        );
        let (Some(workspace_id), true) = (
            target.workspace_id.clone(),
            target.doc_id.is_some()
                || members
                || notification.kind == NotificationKind::InvitationReviewApproved,
        ) else {
            return;
        };
        let Some(idx) = self.state.workspace_store.iter().position(|ws| {
            ws.summary.id == workspace_id && workspace_account_scope(ws).as_ref() == Some(&scope)
        }) else {
            let text = Key::MobileDiscussionWorkspaceUnavailable.t(self.state.locale());
            self.state.discussion.inbox.message = Some(CollabMessage::info(text));
            return;
        };
        self.state.close_sheet(now_ms);
        if self.state.active_workspace_idx != idx {
            self.state.select_workspace(idx, now_ms);
        }
        let route = self.state.route.clone();
        self.state.discussion.inbox.jump = Some(NotificationJump {
            scope,
            workspace_id,
            doc_id: target.doc_id.clone(),
            comment_id: target.comment_id.clone(),
            mode: target.doc_mode.map(|mode| match mode {
                NotificationDocMode::Page => DocMode::Page,
                NotificationDocMode::Edgeless => DocMode::Edgeless,
            }),
            members,
            route,
        });
        self.reveal_notification_jump(cx);
    }

    /// Show the target of an opened notification once its workspace shows and lists the
    /// document. A move to another route or workspace drops it, and so does a synced
    /// workspace that lists other documents but not this one.
    fn reveal_notification_jump(&mut self, cx: &mut Context<Self>) {
        let Some(jump) = &self.state.discussion.inbox.jump else {
            return;
        };
        let ws = self.state.active_workspace();
        if self.state.route != jump.route || ws.summary.id != jump.workspace_id {
            self.state.discussion.inbox.jump = None;
            return;
        }
        if let Some(doc_id) = &jump.doc_id
            && !ws.docs().iter().any(|doc| &doc.id == doc_id)
        {
            if ws.sync_status == WorkspaceSyncStatus::Synced && !ws.docs().is_empty() {
                self.state.discussion.inbox.jump = None;
                let text = Key::MobileDiscussionDocUnavailable.t(self.state.locale());
                self.state.discussion.inbox.message = Some(CollabMessage::info(text));
            }
            return;
        }
        if workspace_account_scope(ws).as_ref() != Some(&jump.scope) {
            self.state.discussion.inbox.jump = None;
            return;
        }
        let Some(jump) = self.state.discussion.inbox.jump.take() else {
            return;
        };
        let now_ms = self.now_ms(cx);
        match jump.doc_id {
            Some(doc_id) => {
                self.state
                    .open_doc(&doc_id, Origin::Direct(DirectKind::Link));
                if let Some(mode) = jump.mode {
                    self.state.set_page_view_mode(&doc_id, mode, now_ms);
                }
                if let Some(comment) = jump.comment_id
                    && self.open_comments_action(&doc_id, None, cx)
                {
                    self.state.discussion.comments.focus_thread(comment);
                }
            }
            None if jump.members => {
                self.open_members_action(None, cx);
            }
            None => {}
        }
        cx.notify();
    }

    /// Controls of the bell and the `Notifications` sheet, by accessibility ID.
    pub(crate) fn perform_notifications_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if node_id == "mobile.home.notifications_btn" {
            return self.state.active_sheet == MobileSheet::None
                && self.open_notifications_action(cx);
        }
        if self.state.active_sheet != MobileSheet::Notifications {
            return false;
        }
        if node_id == crate::views::NOTIFICATIONS_SIGN_IN_ID {
            if self.state.discussion.inbox.scope().is_some() {
                return false;
            }
            let now_ms = self.now_ms(cx);
            self.state.open_sign_in_sheet(
                None,
                Some(MobileSheet::Notifications),
                Some(node_id),
                now_ms,
            );
            return true;
        }
        let Some(rest) = node_id.strip_prefix("mobile.sheet.notifications.") else {
            return false;
        };
        if rest == "more" {
            let inbox = &mut self.state.discussion.inbox;
            if inbox.busy || (inbox.unread() == 0 && !inbox.may_have_more_unread()) {
                return false;
            }
            inbox.menu_open = !inbox.menu_open;
            return true;
        }
        let inbox = &self.state.discussion.inbox;
        let nth = |idx: &str| inbox.entries.get(idx.parse::<usize>().ok()?);
        let action = match rest {
            "read_all" if inbox.unread() > 0 || inbox.may_have_more_unread() => {
                self.state.discussion.inbox.menu_open = false;
                InboxAction::ReadAll
            }
            "load_more" if inbox.shows_load_more() => InboxAction::List,
            _ => {
                if let Some(idx) = rest.strip_prefix("read.")
                    && let Some(entry) = nth(idx).filter(|entry| !entry.read)
                {
                    InboxAction::Read(entry.id.clone())
                } else if let Some(idx) = rest.strip_prefix("entry.")
                    && let Some(entry) = nth(idx)
                {
                    let id = entry.id.clone();
                    self.open_notification_action(&id, cx);
                    return true;
                } else {
                    return false;
                }
            }
        };
        self.run_inbox_action(action, cx);
        true
    }
}
