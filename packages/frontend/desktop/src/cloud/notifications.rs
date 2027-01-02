use std::time::Duration;

use affine_client::{
    AccountAccess,
    remote::{
        InviteToken, Notification, NotificationDocMode, NotificationInboxSession, NotificationKind,
        Page, PageQuery, RemoteError,
    },
};
use affine_store::AccountScope;
use ui::Context;

use crate::{
    DesktopShellView,
    split_view::{DesktopRoute, DocViewMode},
};

const PAGE_SIZE: u32 = 20;
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct Inbox {
    session: NotificationInboxSession,
    pub(crate) visible: bool,
    pub(crate) menu_open: bool,
    pub(crate) entries: Vec<Notification>,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
    started: bool,
    loaded: bool,
    has_extra_pages: bool,
    account_origin: Option<super::AuthErrorOrigin>,
    marked_all: bool,
    next_request_id: u64,
    in_flight_id: Option<u64>,
    /// Unread notifications that were opened while another request ran. They are marked as
    /// read when it settles. A new account or sign-in drops the whole inbox with them.
    pending_reads: Vec<String>,
    pending_target: Option<PendingTarget>,
    pub(super) refresh_tick: Option<ui::Task<()>>,
}

/// Where an opened notification leads once its workspace is active.
struct PendingTarget {
    scope: AccountScope,
    workspace: String,
    open: PendingOpen,
}

enum PendingOpen {
    Document(PendingDocument),
    Members,
    AllDocs,
}

struct PendingDocument {
    id: String,
    comment: Option<String>,
    mode: Option<DocViewMode>,
    block: Option<String>,
    element: Option<String>,
}

impl PendingTarget {
    fn from_notification(scope: AccountScope, notification: &Notification) -> Option<Self> {
        let target = &notification.target;
        let mode = target.doc_mode.map(|mode| match mode {
            NotificationDocMode::Page => DocViewMode::Page,
            NotificationDocMode::Edgeless => DocViewMode::Edgeless,
        });
        // Notifications without a document lead where they do in `0.27.5`.
        let open = match (target.doc_id.clone(), &notification.kind) {
            (Some(id), _) => PendingOpen::Document(PendingDocument {
                id,
                comment: target.comment_id.clone(),
                mode,
                block: target.block_id.clone(),
                element: target.element_id.clone(),
            }),
            (
                None,
                NotificationKind::InvitationAccepted
                | NotificationKind::InvitationReviewRequest
                | NotificationKind::InvitationBlocked,
            ) => PendingOpen::Members,
            (None, NotificationKind::InvitationReviewApproved) => PendingOpen::AllDocs,
            (None, _) => return None,
        };
        Some(Self {
            scope,
            workspace: target.workspace_id.clone()?,
            open,
        })
    }
}

impl Inbox {
    pub(crate) fn close(&mut self) {
        self.visible = false;
        self.menu_open = false;
    }

    pub(crate) fn available(&self) -> bool {
        self.session.request().is_some()
    }

    pub(crate) fn has_more(&self) -> bool {
        self.loaded && self.session.list_query(PAGE_SIZE).is_some()
    }

    pub(crate) fn may_have_more_unread(&self) -> bool {
        self.has_more() && !self.marked_all
    }

    pub(crate) fn unread(&self) -> usize {
        self.entries
            .iter()
            .filter(|notification| !notification.read)
            .count()
    }

    fn begin_request(&mut self) -> u64 {
        self.next_request_id = self.next_request_id.wrapping_add(1);
        let id = self.next_request_id;
        self.in_flight_id = Some(id);
        self.busy = true;
        id
    }

    fn finish_request(&mut self, request_id: u64) {
        if self.in_flight_id == Some(request_id) {
            self.in_flight_id = None;
            self.busy = false;
        }
    }
}

#[derive(Clone)]
pub(crate) enum InboxAction {
    List,
    Read(String),
    ReadAll,
}

enum Receipt {
    Page(Page<Notification>),
    Read(bool),
}

impl DesktopShellView {
    fn inbox_scope(&self) -> Option<&AccountScope> {
        self.cloud
            .active_scope
            .as_ref()
            .filter(|scope| self.cloud.access(scope) == AccountAccess::Active)
    }

    pub(crate) fn sync_notification_inbox(&mut self, cx: &mut Context<Self>) {
        let scope = self.inbox_scope().cloned();
        let origin = scope.as_ref().map(|scope| self.cloud.auth_origin(scope));
        let inbox = &mut self.cloud.notifications;
        if inbox.session.request().as_ref().map(|r| r.scope()) != scope.as_ref()
            || inbox.account_origin != origin
        {
            let next_request_id = inbox.next_request_id;
            *inbox = Inbox {
                next_request_id,
                ..Inbox::default()
            };
        }
        if !inbox.available()
            && self.collab_runtime.notifications.is_some()
            && let Some(scope) = scope
        {
            inbox.account_origin = origin;
            inbox.session.open(scope);
        }
        if !inbox.started {
            self.run_inbox_action(InboxAction::List, cx);
        }
        self.schedule_notification_refresh(cx);
        self.reveal_pending_notification(cx);
    }

    pub(crate) fn toggle_notifications(&mut self, cx: &mut Context<Self>) {
        let inbox = &mut self.cloud.notifications;
        if inbox.visible {
            inbox.close();
            cx.notify();
            return;
        }
        inbox.menu_open = false;
        inbox.visible = true;
        if !inbox.busy
            && let Some(request) = inbox.session.request()
        {
            if inbox.loaded {
                self.refresh_notification_inbox(true, cx);
            } else {
                inbox.session.open(request.scope().clone());
                inbox.entries.clear();
                inbox.has_extra_pages = false;
                inbox.marked_all = false;
                inbox.started = false;
                self.run_inbox_action(InboxAction::List, cx);
            }
        }
        cx.notify();
    }

    fn reveal_pending_notification(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.cloud.notifications.pending_target.as_ref() else {
            return;
        };
        let Some((scope, workspace, shell_workspace, _)) = self.active_cloud_workspace() else {
            return;
        };
        if target.scope != scope
            || target.workspace != workspace
            || matches!(&target.open, PendingOpen::Document(doc)
                if self.state.store.get_doc(&doc.id).is_none())
        {
            return;
        }
        let Some(target) = self.cloud.notifications.pending_target.take() else {
            return;
        };
        let doc = match target.open {
            PendingOpen::Document(doc) => doc,
            PendingOpen::Members => {
                self.state.open_workspace_members();
                cx.notify();
                return;
            }
            PendingOpen::AllDocs => {
                self.state.navigate_active_pane(DesktopRoute::AllDocs);
                cx.notify();
                return;
            }
        };
        self.state
            .open_doc_in_active_pane_with_mode(&doc.id, doc.mode);
        if self.state.split.active().active_route().doc_id() != Some(&doc.id) {
            return;
        }
        if let Some(comment) = doc.comment {
            self.focus_comment(&doc.id, comment, cx);
        } else if doc.block.is_some() || doc.element.is_some() {
            let edgeless = self.state.split.active().active_mode() == DocViewMode::Edgeless;
            self.reveal_link_targets(
                shell_workspace,
                doc.id,
                doc.block.into_iter().collect(),
                doc.element.into_iter().collect(),
                edgeless,
            );
        }
    }

    pub(crate) fn run_inbox_action(&mut self, action: InboxAction, cx: &mut Context<Self>) {
        let inbox = &mut self.cloud.notifications;
        if inbox.busy {
            return;
        }
        let Some(request) = inbox.session.request() else {
            return;
        };
        let mut replace_first_page = false;
        if matches!(action, InboxAction::List)
            && inbox.session.list_query(PAGE_SIZE).is_none()
            && inbox.error.is_some()
        {
            inbox.session.open(request.scope().clone());
            replace_first_page = true;
        }
        let Some(request) = inbox.session.request() else {
            return;
        };
        let query = inbox.session.list_query(PAGE_SIZE);
        if matches!(action, InboxAction::List) && query.is_none() {
            return;
        }
        let Some(mut port) = self.collab_runtime.notifications.take() else {
            return;
        };
        inbox.started = true;
        let request_id = inbox.begin_request();
        inbox.error = None;
        let auth_origin = self.cloud.auth_origin(request.scope());
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let result = request
                .run(|| async {
                    match &action {
                        InboxAction::List => match &query {
                            Some(query) => port
                                .list_notifications(request.scope(), query)
                                .await
                                .map(Receipt::Page),
                            None => Err(RemoteError::Protocol("Missing inbox page query".into())),
                        },
                        InboxAction::Read(id) => port
                            .read_notification(request.scope(), id)
                            .await
                            .map(Receipt::Read),
                        InboxAction::ReadAll => port
                            .read_all_notifications(request.scope())
                            .await
                            .map(Receipt::Read),
                    }
                })
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.notifications.get_or_insert(port);
                if let Some(Err(error)) = &result {
                    this.forward_cloud_remote_error(
                        request.scope(),
                        auth_origin,
                        super::RemoteErrorScope::SessionOnly,
                        error,
                        cx,
                    );
                }
                let active_scope = this.inbox_scope() == Some(request.scope())
                    && this.cloud.notifications.account_origin == Some(auth_origin)
                    && this.cloud.auth_origin(request.scope()) == auth_origin;
                let inbox = &mut this.cloud.notifications;
                let accepted = active_scope && inbox.session.accepts(&request);
                inbox.finish_request(request_id);
                if accepted {
                    match result {
                        Some(Ok(Receipt::Page(page))) => {
                            if let Some(query) = &query
                                && inbox.session.accept_list_page(&request, query, &page)
                            {
                                inbox.error = None;
                                inbox.loaded = true;
                                if replace_first_page {
                                    inbox.entries = page.items;
                                    inbox.marked_all = false;
                                    inbox.has_extra_pages = false;
                                } else {
                                    if query.after().is_some() {
                                        inbox.has_extra_pages = true;
                                    }
                                    for entry in page.items {
                                        if let Some(previous) =
                                            inbox.entries.iter_mut().find(|n| n.id == entry.id)
                                        {
                                            *previous = entry;
                                        } else {
                                            inbox.entries.push(entry);
                                        }
                                    }
                                }
                            }
                        }
                        Some(Ok(Receipt::Read(true))) => match &action {
                            InboxAction::Read(id) => {
                                if let Some(entry) = inbox.entries.iter_mut().find(|n| &n.id == id)
                                {
                                    entry.read = true;
                                }
                            }
                            InboxAction::ReadAll => {
                                inbox.marked_all = true;
                                for entry in &mut inbox.entries {
                                    entry.read = true;
                                }
                            }
                            InboxAction::List => {}
                        },
                        Some(Err(error)) => inbox.error = Some(error.to_string()),
                        Some(Ok(Receipt::Read(false))) => {
                            inbox.error = Some(
                                affine_i18n::Key::CollabDiscussionMarkReadFailed
                                    .t(this.state.locale())
                                    .to_owned(),
                            )
                        }
                        None => {}
                    }
                    let entries = &inbox.entries;
                    inbox
                        .pending_reads
                        .retain(|id| entries.iter().any(|entry| &entry.id == id && !entry.read));
                    if !inbox.pending_reads.is_empty() {
                        let id = inbox.pending_reads.remove(0);
                        this.run_inbox_action(InboxAction::Read(id), cx);
                    }
                    this.schedule_notification_refresh(cx);
                } else if this.inbox_scope().is_some() && !this.cloud.notifications.started {
                    this.sync_notification_inbox(cx);
                } else if this.inbox_scope().is_none() {
                    this.cloud.notifications.refresh_tick = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn schedule_notification_refresh(&mut self, cx: &mut Context<Self>) {
        if self.inbox_scope().is_none() {
            self.cloud.notifications.refresh_tick = None;
            return;
        }
        let inbox = &mut self.cloud.notifications;
        if !inbox.available() || !inbox.started || inbox.refresh_tick.is_some() {
            return;
        }
        let timer = self.cloud_clock.0.timer(REFRESH_INTERVAL);
        inbox.refresh_tick = Some(cx.spawn(async move |shell, cx| {
            timer.await;
            let _ = shell.update(cx, |this, cx| {
                this.cloud.notifications.refresh_tick = None;
                if this.cloud.notifications.busy {
                    this.schedule_notification_refresh(cx);
                } else {
                    this.refresh_notification_inbox(false, cx);
                }
            });
        }));
    }

    fn refresh_notification_inbox(&mut self, reset_pagination: bool, cx: &mut Context<Self>) {
        let inbox = &mut self.cloud.notifications;
        if inbox.busy || !inbox.available() {
            return;
        }
        let Some(request) = inbox.session.request() else {
            return;
        };
        let Some(mut port) = self.collab_runtime.notifications.take() else {
            return;
        };
        let query = PageQuery::new(None, PAGE_SIZE);
        let request_id = inbox.begin_request();
        let auth_origin = self.cloud.auth_origin(request.scope());
        cx.spawn(async move |shell, cx| {
            let result = request
                .run(|| async { port.list_notifications(request.scope(), &query).await })
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.notifications.get_or_insert(port);
                if let Some(Err(error)) = &result {
                    this.forward_cloud_remote_error(
                        request.scope(),
                        auth_origin,
                        super::RemoteErrorScope::SessionOnly,
                        error,
                        cx,
                    );
                }
                let active_scope = this.inbox_scope() == Some(request.scope())
                    && this.cloud.notifications.account_origin == Some(auth_origin)
                    && this.cloud.auth_origin(request.scope()) == auth_origin;
                let inbox = &mut this.cloud.notifications;
                let mut changed = false;
                let visible = inbox.visible;
                let accepted = active_scope && inbox.session.accepts(&request);
                inbox.finish_request(request_id);
                if accepted {
                    match result {
                        Some(Ok(page)) => {
                            let had_error = inbox.error.take().is_some();
                            let was_loaded = inbox.loaded;
                            let was_marked_all = inbox.marked_all;
                            let was_has_more = inbox.has_more();
                            let was_may_have_more_unread = inbox.may_have_more_unread();
                            let sync_first_page = reset_pagination
                                || !inbox.loaded
                                || (!inbox.has_extra_pages
                                    && inbox.entries.len() <= PAGE_SIZE as usize);
                            let merged = if sync_first_page {
                                inbox.session.open(request.scope().clone());
                                if let Some(fresh) = inbox.session.request() {
                                    let _ = inbox.session.accept_list_page(&fresh, &query, &page);
                                }
                                inbox.loaded = true;
                                inbox.has_extra_pages = false;
                                page.items
                            } else {
                                let mut merged = page.items;
                                for previous in &inbox.entries {
                                    if !merged.iter().any(|entry| entry.id == previous.id) {
                                        merged.push(previous.clone());
                                    }
                                }
                                merged
                            };
                            if merged.iter().any(|entry| !entry.read) {
                                inbox.marked_all = false;
                            }
                            if had_error
                                || merged != inbox.entries
                                || was_loaded != inbox.loaded
                                || was_has_more != inbox.has_more()
                                || was_marked_all != inbox.marked_all
                                || was_may_have_more_unread != inbox.may_have_more_unread()
                            {
                                inbox.entries = merged;
                                changed = true;
                            }
                        }
                        Some(Err(error)) => {
                            if !inbox.loaded
                                || inbox.entries.is_empty()
                                || visible
                                || reset_pagination
                            {
                                inbox.error = Some(error.to_string());
                                if inbox.entries.is_empty() {
                                    inbox.loaded = false;
                                    inbox.has_extra_pages = false;
                                    inbox.session.open(request.scope().clone());
                                }
                                changed = true;
                            }
                        }
                        None => {}
                    }
                    let entries = &inbox.entries;
                    inbox
                        .pending_reads
                        .retain(|id| entries.iter().any(|entry| &entry.id == id && !entry.read));
                    if !inbox.pending_reads.is_empty() {
                        let id = inbox.pending_reads.remove(0);
                        this.run_inbox_action(InboxAction::Read(id), cx);
                    }
                    this.schedule_notification_refresh(cx);
                } else if this.inbox_scope().is_some() && !this.cloud.notifications.started {
                    this.sync_notification_inbox(cx);
                } else if this.inbox_scope().is_none() {
                    this.cloud.notifications.refresh_tick = None;
                }
                if changed || visible || !accepted {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_notification(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(scope) = self.inbox_scope().cloned() else {
            return;
        };
        let inbox = &self.cloud.notifications;
        if inbox
            .session
            .request()
            .as_ref()
            .is_none_or(|request| request.scope() != &scope)
        {
            return;
        }
        let Some(notification) = inbox.entries.iter().find(|n| n.id == id).cloned() else {
            return;
        };
        if !notification.read {
            let inbox = &mut self.cloud.notifications;
            if !inbox.busy {
                self.run_inbox_action(InboxAction::Read(id.to_owned()), cx);
            } else if !inbox.pending_reads.iter().any(|pending| pending == id) {
                inbox.pending_reads.push(id.to_owned());
            }
        }
        if notification.kind == NotificationKind::Invitation
            && let Some(invite) = notification.target.invite_id.as_deref()
        {
            self.cloud.notifications.close();
            self.open_invite(scope.origin, InviteToken::new(invite), cx);
        } else if let Some(target) = PendingTarget::from_notification(scope.clone(), &notification)
        {
            let active = self
                .active_cloud_workspace()
                .is_some_and(|(current, remote, _, _)| {
                    scope == current && target.workspace == remote
                });
            let remote = self
                .cloud
                .accounts
                .get(&scope)
                .and_then(|account| {
                    account
                        .workspaces
                        .iter()
                        .find(|entry| entry.id == target.workspace)
                })
                .cloned();
            if active || remote.is_some() {
                self.cloud.notifications.close();
                self.cloud.notifications.pending_target = Some(target);
                if !active && let Some(remote) = remote {
                    self.select_cloud_workspace(scope, remote.id, remote.name, cx);
                }
                self.reveal_pending_notification(cx);
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
        rc::Rc,
        task::{Context as TaskContext, Poll, Waker},
    };

    use affine_client::remote::{
        NotificationLevel, NotificationTarget, NotificationsPort, RemoteFuture, RemoteResult,
    };
    use affine_store::CanonicalOrigin;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, cloud::DesktopCollabPorts, editor_host::tests::open_test_shell};

    fn scope() -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse("https://app.example.test").expect("origin"),
            user_id: "lin".into(),
        }
    }

    fn sample_notification(id: &str) -> Notification {
        Notification {
            id: id.into(),
            kind: NotificationKind::Mention,
            level: NotificationLevel::Default,
            read: false,
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_000_000,
            target: NotificationTarget {
                workspace_id: Some("ws-1".into()),
                workspace_name: Some("Team".into()),
                doc_id: Some("doc-1".into()),
                doc_title: Some("Spec".into()),
                ..Default::default()
            },
        }
    }

    #[derive(Default)]
    struct Gate {
        open: Cell<bool>,
        wakers: RefCell<Vec<Waker>>,
    }

    impl Gate {
        fn release(&self) {
            self.open.set(true);
            for waker in self.wakers.borrow_mut().drain(..) {
                waker.wake();
            }
        }
        async fn wait(&self) {
            std::future::poll_fn(|cx: &mut TaskContext<'_>| {
                if self.open.get() {
                    Poll::Ready(())
                } else {
                    self.wakers.borrow_mut().push(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await;
        }
    }

    struct ScriptedNotifications {
        responses: Rc<RefCell<VecDeque<RemoteResult<Page<Notification>>>>>,
        queries: Rc<RefCell<Vec<Option<String>>>>,
        gate: Option<Rc<Gate>>,
    }

    impl NotificationsPort for ScriptedNotifications {
        fn list_notifications<'a>(
            &'a mut self,
            _: &'a AccountScope,
            query: &'a PageQuery,
        ) -> RemoteFuture<'a, Page<Notification>> {
            self.queries
                .borrow_mut()
                .push(query.after().map(str::to_owned));
            let next = self.responses.borrow_mut().pop_front().unwrap_or_else(|| {
                Ok(Page {
                    items: Vec::new(),
                    start_cursor: None,
                    end_cursor: None,
                    has_next_page: false,
                    total_count: 0,
                })
            });
            let gate = self.gate.clone();
            Box::pin(async move {
                if let Some(gate) = gate {
                    gate.wait().await;
                }
                next
            })
        }
        fn read_notification<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }
        fn read_all_notifications<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }
    }

    fn open_inbox_shell_with_queries(
        responses: Vec<RemoteResult<Page<Notification>>>,
        gate: Option<Rc<Gate>>,
    ) -> (
        Rc<ui::HeadlessPlatform>,
        ui::ApplicationHandle,
        ui::WindowHandle<DesktopShellView>,
        ui::HeadlessWindow,
        Rc<RefCell<Vec<Option<String>>>>,
    ) {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let queue = Rc::new(RefCell::new(VecDeque::from(responses)));
        let queries = Rc::new(RefCell::new(Vec::new()));
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.cloud.active_scope = Some(scope());
                    view.cloud.access.insert(scope(), AccountAccess::Active);
                    view.cloud.auth_generations.insert(scope(), 1);
                    view.attach_collab_ports(
                        DesktopCollabPorts {
                            notifications: Some(Box::new(ScriptedNotifications {
                                responses: queue,
                                queries: queries.clone(),
                                gate,
                            })),
                            ..Default::default()
                        },
                        cx,
                    );
                    view.sync_notification_inbox(cx);
                })
                .expect("view")
        });
        platform.run_until_parked();
        (platform, app, handle, window, queries)
    }

    fn open_inbox_shell(
        responses: Vec<RemoteResult<Page<Notification>>>,
        gate: Option<Rc<Gate>>,
    ) -> (
        Rc<ui::HeadlessPlatform>,
        ui::ApplicationHandle,
        ui::WindowHandle<DesktopShellView>,
        ui::HeadlessWindow,
    ) {
        let (platform, app, handle, window, _) = open_inbox_shell_with_queries(responses, gate);
        (platform, app, handle, window)
    }

    #[test]
    fn notifications_empty_and_loaded_reopen_exit_loading_and_keep_entries() {
        let empty = Page {
            items: Vec::new(),
            start_cursor: None,
            end_cursor: None,
            has_next_page: false,
            total_count: 0,
        };
        let one = Page {
            items: vec![sample_notification("n-1")],
            start_cursor: Some("c-1".into()),
            end_cursor: Some("c-1".into()),
            has_next_page: false,
            total_count: 1,
        };
        let (platform, app, handle, _window) =
            open_inbox_shell(vec![Ok(empty.clone()), Ok(one.clone()), Ok(one)], None);

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert!(!view.cloud.notifications.busy);
                    assert!(view.cloud.notifications.loaded);
                    assert!(view.cloud.notifications.error.is_none());
                    assert!(view.cloud.notifications.entries.is_empty());
                    view.toggle_notifications(cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        // Now loaded with n-1; close and reopen must NOT wipe entries while refreshing.
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert!(!view.cloud.notifications.busy);
                    assert_eq!(view.cloud.notifications.entries.len(), 1);
                    view.toggle_notifications(cx);
                    assert!(!view.cloud.notifications.visible);
                    view.toggle_notifications(cx);
                    assert!(view.cloud.notifications.visible);
                    assert_eq!(
                        view.cloud.notifications.entries.len(),
                        1,
                        "reopening loaded inbox must preserve entries instead of flashing empty loading"
                    );
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(!view.cloud.notifications.busy);
                    assert!(view.cloud.notifications.error.is_none());
                    assert_eq!(view.cloud.notifications.entries.len(), 1);
                })
                .expect("view")
        });
    }

    #[test]
    fn notifications_error_exits_loading_and_retry_recovers() {
        let empty = Page {
            items: Vec::new(),
            start_cursor: None,
            end_cursor: None,
            has_next_page: false,
            total_count: 0,
        };
        let recovered = Page {
            items: vec![sample_notification("n-2")],
            start_cursor: Some("c-2".into()),
            end_cursor: Some("c-2".into()),
            has_next_page: false,
            total_count: 1,
        };
        let (platform, app, handle, _window) = open_inbox_shell(
            vec![Ok(empty), Err(RemoteError::TransientNetwork), Ok(recovered)],
            None,
        );

        // Open on empty loaded inbox -> refresh fails -> must exit loading and show error.
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| view.toggle_notifications(cx))
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert!(!view.cloud.notifications.busy);
                    assert!(view.cloud.notifications.error.is_some());
                    // Retry button invokes run_inbox_action(InboxAction::List).
                    view.run_inbox_action(InboxAction::List, cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(!view.cloud.notifications.busy);
                    assert!(view.cloud.notifications.loaded);
                    assert!(view.cloud.notifications.error.is_none());
                    assert_eq!(view.cloud.notifications.entries.len(), 1);
                    assert_eq!(view.cloud.notifications.entries[0].id, "n-2");
                })
                .expect("view")
        });
    }

    #[test]
    fn notifications_stale_completion_never_leaves_inbox_busy_stuck() {
        let gate = Rc::new(Gate::default());
        let page = Page {
            items: vec![sample_notification("n-3")],
            start_cursor: Some("c-3".into()),
            end_cursor: Some("c-3".into()),
            has_next_page: false,
            total_count: 1,
        };
        let (platform, app, handle, _window) =
            open_inbox_shell(vec![Ok(page.clone()), Ok(page)], Some(gate.clone()));

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(view.cloud.notifications.busy);
                    // Simulate auth generation bump while request is in flight.
                    view.cloud.auth_generations.insert(scope(), 2);
                })
                .expect("view")
        });

        gate.release();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert!(
                        !view.cloud.notifications.busy,
                        "stale completion must clear busy after returning port"
                    );
                    assert!(view.collab_runtime.notifications.is_some());
                    view.sync_notification_inbox(cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(!view.cloud.notifications.busy);
                    assert!(view.cloud.notifications.loaded);
                    assert_eq!(view.cloud.notifications.entries.len(), 1);
                })
                .expect("view")
        });
    }

    #[test]
    fn notifications_reopen_refresh_error_preserves_entries_and_retry_reloads_first_page() {
        let initial = Page {
            items: vec![sample_notification("n-1")],
            start_cursor: Some("c-1".into()),
            end_cursor: Some("c-1".into()),
            has_next_page: false,
            total_count: 1,
        };
        let refreshed = Page {
            items: vec![sample_notification("n-2"), sample_notification("n-1")],
            start_cursor: Some("c-2".into()),
            end_cursor: Some("c-1".into()),
            has_next_page: false,
            total_count: 2,
        };
        let (platform, app, handle, _window) = open_inbox_shell(
            vec![
                Ok(initial),
                Err(RemoteError::TransientNetwork),
                Ok(refreshed),
            ],
            None,
        );

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| view.toggle_notifications(cx))
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert!(!view.cloud.notifications.busy);
                    assert_eq!(view.cloud.notifications.entries.len(), 1);
                    assert!(
                        view.cloud.notifications.error.is_some(),
                        "reopen refresh failure must surface a retryable error while keeping entries"
                    );
                    assert!(!view.cloud.notifications.has_more());
                    view.run_inbox_action(InboxAction::List, cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(!view.cloud.notifications.busy);
                    assert!(view.cloud.notifications.error.is_none());
                    assert_eq!(view.cloud.notifications.entries.len(), 2);
                    assert_eq!(view.cloud.notifications.entries[0].id, "n-2");
                })
                .expect("view")
        });
    }

    #[test]
    fn notifications_reopen_refresh_syncs_new_has_more_and_paginates_to_second_page() {
        let initial = Page {
            items: vec![sample_notification("n-1")],
            start_cursor: Some("c-1".into()),
            end_cursor: Some("c-1".into()),
            has_next_page: false,
            total_count: 1,
        };
        let page1 = Page {
            items: vec![sample_notification("n-20"), sample_notification("n-19")],
            start_cursor: Some("c-20".into()),
            end_cursor: Some("cursor-page-1".into()),
            has_next_page: true,
            total_count: 25,
        };
        let page2 = Page {
            items: vec![sample_notification("n-1")],
            start_cursor: Some("c-1".into()),
            end_cursor: Some("c-1".into()),
            has_next_page: false,
            total_count: 25,
        };
        let (platform, app, handle, _window, queries) =
            open_inbox_shell_with_queries(vec![Ok(initial), Ok(page1), Ok(page2)], None);

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert!(!view.cloud.notifications.has_more());
                    view.toggle_notifications(cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert!(
                        view.cloud.notifications.has_more(),
                        "reopen refresh must sync has_more() and next cursor to session"
                    );
                    assert_eq!(view.cloud.notifications.entries.len(), 2);
                    view.run_inbox_action(InboxAction::List, cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(!view.cloud.notifications.busy);
                    assert!(!view.cloud.notifications.has_more());
                    assert_eq!(view.cloud.notifications.entries.len(), 3);
                    assert_eq!(view.cloud.notifications.entries[2].id, "n-1");
                })
                .expect("view")
        });
        assert_eq!(
            *queries.borrow(),
            vec![None, None, Some("cursor-page-1".to_owned())]
        );
    }

    #[test]
    fn notifications_stale_completion_wakes_new_account_and_never_clears_newer_busy() {
        let gate = Rc::new(Gate::default());
        let page1 = Page {
            items: vec![sample_notification("n-old")],
            start_cursor: Some("c-old".into()),
            end_cursor: Some("c-old".into()),
            has_next_page: false,
            total_count: 1,
        };
        let page2 = Page {
            items: vec![sample_notification("n-new")],
            start_cursor: Some("c-new".into()),
            end_cursor: Some("c-new".into()),
            has_next_page: false,
            total_count: 1,
        };
        let (platform, app, handle, _window) =
            open_inbox_shell(vec![Ok(page1), Ok(page2)], Some(gate.clone()));

        let bob = AccountScope {
            origin: CanonicalOrigin::parse("https://app.example.test").expect("origin"),
            user_id: "bob".into(),
        };
        let before_reset_id = app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert!(view.cloud.notifications.busy);
                    let id = view.cloud.notifications.next_request_id;
                    assert!(id >= 1);
                    // Switch account while first request holds the sole port.
                    view.cloud.active_scope = Some(bob.clone());
                    view.cloud.access.insert(bob.clone(), AccountAccess::Active);
                    view.cloud.auth_generations.insert(bob.clone(), 1);
                    view.sync_notification_inbox(cx);
                    assert!(!view.cloud.notifications.started);
                    assert_eq!(
                        view.cloud.notifications.next_request_id, id,
                        "resetting Inbox must preserve monotonic next_request_id"
                    );
                    id
                })
                .expect("view")
        });

        gate.release();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(!view.cloud.notifications.busy);
                    assert!(view.cloud.notifications.loaded);
                    assert!(view.cloud.notifications.next_request_id > before_reset_id);
                    assert_eq!(view.cloud.notifications.entries.len(), 1);
                    assert_eq!(view.cloud.notifications.entries[0].id, "n-new");
                })
                .expect("view")
        });
    }

    #[test]
    fn notifications_background_refresh_preserves_loaded_second_page() {
        let page1_items: Vec<Notification> = (6..=25)
            .rev()
            .map(|idx| sample_notification(&format!("n-{idx}")))
            .collect();
        let page2_items: Vec<Notification> = (1..=5)
            .rev()
            .map(|idx| sample_notification(&format!("n-{idx}")))
            .collect();
        let fresh_page1_items: Vec<Notification> = (7..=26)
            .rev()
            .map(|idx| sample_notification(&format!("n-{idx}")))
            .collect();
        let page1 = Page {
            items: page1_items,
            start_cursor: Some("c-25".into()),
            end_cursor: Some("cursor-page-1".into()),
            has_next_page: true,
            total_count: 25,
        };
        let page2 = Page {
            items: page2_items,
            start_cursor: Some("c-5".into()),
            end_cursor: Some("cursor-page-2".into()),
            has_next_page: false,
            total_count: 25,
        };
        let fresh_page1 = Page {
            items: fresh_page1_items,
            start_cursor: Some("c-26".into()),
            end_cursor: Some("cursor-fresh".into()),
            has_next_page: true,
            total_count: 26,
        };
        let (platform, app, handle, _window, queries) =
            open_inbox_shell_with_queries(vec![Ok(page1), Ok(page2), Ok(fresh_page1)], None);

        // User loads page 2 (exhausting has_more).
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert_eq!(view.cloud.notifications.entries.len(), 20);
                    assert!(view.cloud.notifications.has_more());
                    view.run_inbox_action(InboxAction::List, cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        // 60s background silent refresh runs while user has page 2 loaded and !has_more().
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert_eq!(view.cloud.notifications.entries.len(), 25);
                    assert!(!view.cloud.notifications.has_more());
                    view.refresh_notification_inbox(false, cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(!view.cloud.notifications.busy);
                    assert!(!view.cloud.notifications.has_more());
                    assert_eq!(
                        view.cloud.notifications.entries.len(),
                        26,
                        "background refresh must keep all loaded page-2 entries intact"
                    );
                    assert_eq!(view.cloud.notifications.entries[0].id, "n-26");
                    assert_eq!(view.cloud.notifications.entries[20].id, "n-6");
                    assert_eq!(view.cloud.notifications.entries[25].id, "n-1");
                })
                .expect("view")
        });
        assert_eq!(
            *queries.borrow(),
            vec![None, Some("cursor-page-1".to_owned()), None]
        );
    }

    #[test]
    fn notifications_explicit_reopen_resets_pagination_and_updates_first_page_cursor() {
        let page1_items: Vec<Notification> = (6..=25)
            .rev()
            .map(|idx| sample_notification(&format!("n-{idx}")))
            .collect();
        let page2_items: Vec<Notification> = (1..=5)
            .rev()
            .map(|idx| sample_notification(&format!("n-{idx}")))
            .collect();
        let reopen_page1_items: Vec<Notification> = (7..=26)
            .rev()
            .map(|idx| sample_notification(&format!("n-{idx}")))
            .collect();
        let reopen_page2_items: Vec<Notification> = (1..=6)
            .rev()
            .map(|idx| sample_notification(&format!("n-{idx}")))
            .collect();
        let page1 = Page {
            items: page1_items,
            start_cursor: Some("c-25".into()),
            end_cursor: Some("cursor-page-1".into()),
            has_next_page: true,
            total_count: 25,
        };
        let page2 = Page {
            items: page2_items,
            start_cursor: Some("c-5".into()),
            end_cursor: Some("cursor-page-2".into()),
            has_next_page: false,
            total_count: 25,
        };
        let reopen_page1 = Page {
            items: reopen_page1_items,
            start_cursor: Some("c-26".into()),
            end_cursor: Some("cursor-reopen".into()),
            has_next_page: true,
            total_count: 26,
        };
        let reopen_page2 = Page {
            items: reopen_page2_items,
            start_cursor: Some("c-6".into()),
            end_cursor: Some("cursor-end".into()),
            has_next_page: false,
            total_count: 26,
        };
        let (platform, app, handle, _window, queries) = open_inbox_shell_with_queries(
            vec![Ok(page1), Ok(page2), Ok(reopen_page1), Ok(reopen_page2)],
            None,
        );

        // Load page 2 so !has_more() and 25 entries are present.
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.run_inbox_action(InboxAction::List, cx)
                })
                .expect("view")
        });
        platform.run_until_parked();

        // Explicit reopen must reset to fresh first page and sync its new cursor.
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert_eq!(view.cloud.notifications.entries.len(), 25);
                    assert!(!view.cloud.notifications.has_more());
                    view.toggle_notifications(cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert_eq!(view.cloud.notifications.entries.len(), 20);
                    assert_eq!(view.cloud.notifications.entries[0].id, "n-26");
                    assert!(
                        view.cloud.notifications.has_more(),
                        "explicit reopen must update has_more() and cursor from the fresh first page"
                    );
                    view.run_inbox_action(InboxAction::List, cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(!view.cloud.notifications.busy);
                    assert!(!view.cloud.notifications.has_more());
                    assert_eq!(view.cloud.notifications.entries.len(), 26);
                    assert_eq!(view.cloud.notifications.entries[25].id, "n-1");
                })
                .expect("view")
        });
        assert_eq!(
            *queries.borrow(),
            vec![
                None,
                Some("cursor-page-1".to_owned()),
                None,
                Some("cursor-reopen".to_owned()),
            ]
        );
    }
}
