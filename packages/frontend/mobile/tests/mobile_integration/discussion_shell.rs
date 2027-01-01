//! Comments and notifications of the mobile shell against in-memory host ports: the `Comments`
//! sheet creates, replies to, edits, resolves, and deletes (after a confirmation) comments,
//! keeps its threads and drafts per document, waits for a host that another request holds, and
//! closes for a sealed account. The bell of Home shows the unread count, refreshes every 60
//! seconds without a repaint, and leads to the target of a notification until the user moves on.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    future::{Future, ready},
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Context as TaskContext, Poll, Waker},
    time::Duration,
};

use affine_client::{
    Scope, WorkspaceSyncStatus,
    remote::{
        Comment, CommentAuthor, CommentChangePage, CommentEntry, CommentTarget, CommentsPort,
        CreateCommentInput, CreateReplyInput, DocCommentPermissions, Notification,
        NotificationDocMode, NotificationKind, NotificationLevel, NotificationTarget,
        NotificationsPort, Page, PageQuery, RemoteError, RemoteFuture, Reply, comment_text,
    },
};
use affine_i18n::Key;
use affine_mobile::{
    BackOutcome, Locale, MobileA11yAction, MobileAppState, MobileBackCoordinator, MobileDocRecord,
    MobileRoute, MobileSheet, MobileShellView, WorkspaceData, WorkspaceSummary,
    register_mobile_fonts, seed_showcase_state,
    state::{CommentComposer, CommentFilter, DocMode, MobileCloudHost, NotificationInbox},
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::Value;
use ui::{
    Application, ApplicationHandle, Bounds, HeadlessPlatform, WindowBounds, WindowHandle,
    WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

const WS: &str = "ws-team";
const DOC: &str = "doc-plan";
const OTHER_DOC: &str = "doc-notes";

/// A future that stays pending until the test opens it.
#[derive(Clone, Default)]
struct Gate(Arc<Mutex<(bool, Option<Waker>)>>);

impl Gate {
    fn open(&self) {
        let mut inner = self.0.lock().unwrap();
        inner.0 = true;
        if let Some(waker) = inner.1.take() {
            waker.wake();
        }
    }
}

impl Future for Gate {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        let mut inner = self.0.lock().unwrap();
        if inner.0 {
            Poll::Ready(())
        } else {
            inner.1 = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

/// What the in-memory server holds and which changes the shell sent.
#[derive(Default)]
struct Server {
    threads: Vec<(String, Comment)>,
    next_id: usize,
    calls: Vec<String>,
    lists: usize,
    changes: usize,
    inbox_pages: VecDeque<Vec<Notification>>,
    inbox_responses: VecDeque<Result<Page<Notification>, RemoteError>>,
    inbox_reads: usize,
    /// Holds the next inbox page, and so the host, until the test opens it.
    inbox_gate: Option<Gate>,
    /// Holds the answer of the next created comment until the test opens it.
    create_gate: Option<Gate>,
    /// Optional server-reported per-document comment permissions (or an error to fail closed).
    permissions: Option<Result<DocCommentPermissions, RemoteError>>,
    permission_calls: usize,
    changes_err: Option<RemoteError>,
    create_err: Option<RemoteError>,
}

#[derive(Clone, Default)]
struct Ports(Arc<Mutex<Server>>);

fn open_gate() -> Gate {
    let gate = Gate::default();
    gate.open();
    gate
}

fn done<'a, T: 'a>(value: Result<T, RemoteError>) -> RemoteFuture<'a, T> {
    Box::pin(ready(value))
}

fn entry(id: &str, author: &str, content: Value) -> CommentEntry {
    CommentEntry {
        id: id.into(),
        author: Some(CommentAuthor {
            id: author.into(),
            name: author.to_uppercase(),
            avatar_url: None,
        }),
        content,
        created_at_ms: 1_796_640_000_000,
        updated_at_ms: 1_796_640_000_000,
    }
}

fn page<T>(items: Vec<T>, start: &str) -> Page<T> {
    Page {
        items,
        start_cursor: Some(start.into()),
        end_cursor: None,
        has_next_page: false,
        total_count: 0,
    }
}

impl Ports {
    fn server(&self) -> std::sync::MutexGuard<'_, Server> {
        self.0.lock().unwrap()
    }

    fn change(&self, call: String, apply: impl FnOnce(&mut Server)) -> RemoteFuture<'_, bool> {
        let mut server = self.server();
        server.calls.push(call);
        apply(&mut server);
        done(Ok(true))
    }
}

impl CommentsPort for Ports {
    fn comment_permissions<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
    ) -> RemoteFuture<'a, Option<DocCommentPermissions>> {
        let mut server = self.server();
        server.permission_calls += 1;
        let res = match server.permissions.clone() {
            Some(Ok(perms)) => Ok(Some(perms)),
            Some(Err(err)) => Err(err),
            None => Ok(None),
        };
        done(res)
    }

    fn list_comments<'a>(
        &'a mut self,
        _: &'a AccountScope,
        target: &'a CommentTarget,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Comment>> {
        let mut server = self.server();
        server.lists += 1;
        let threads = server
            .threads
            .iter()
            .filter(|(doc, _)| *doc == target.doc_id)
            .map(|(_, thread)| thread.clone())
            .collect();
        done(Ok(page(threads, "feed-start")))
    }

    fn list_comment_changes<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, CommentChangePage> {
        let mut server = self.server();
        server.changes += 1;
        if let Some(err) = server.changes_err.take() {
            return done(Err(err));
        }
        let mut changes = page(Vec::new(), "feed-start");
        changes.end_cursor = query.after().map(str::to_owned);
        done(Ok(CommentChangePage::Changes(changes)))
    }

    fn create_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        input: &'a CreateCommentInput,
    ) -> RemoteFuture<'a, Comment> {
        let mut server = self.server();
        if let Some(err) = server.create_err.take() {
            return done(Err(err));
        }
        server.next_id += 1;
        let id = format!("c-{}", server.next_id);
        let text = comment_text(&input.content);
        server
            .calls
            .push(format!("comment {} {text}", input.doc_id));
        let thread = Comment {
            entry: entry(&id, "alice", input.content.clone()),
            resolved: false,
            replies: Vec::new(),
        };
        server.threads.push((input.doc_id.clone(), thread.clone()));
        let gate = server.create_gate.take().unwrap_or_else(open_gate);
        Box::pin(async move {
            gate.await;
            Ok(thread)
        })
    }

    fn update_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        self.change(format!("edit {id} {}", comment_text(content)), |_| {})
    }

    fn delete_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        self.change(format!("delete {id}"), |server| {
            server.threads.retain(|(_, thread)| thread.entry.id != id)
        })
    }

    fn resolve_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
        resolved: bool,
    ) -> RemoteFuture<'a, bool> {
        self.change(format!("resolve {id} {resolved}"), |_| {})
    }

    fn create_reply<'a>(
        &'a mut self,
        _: &'a AccountScope,
        input: &'a CreateReplyInput,
    ) -> RemoteFuture<'a, Reply> {
        let mut server = self.server();
        if let Some(err) = server.create_err.take() {
            return done(Err(err));
        }
        server.next_id += 1;
        let id = format!("r-{}", server.next_id);
        let text = comment_text(&input.content);
        server
            .calls
            .push(format!("reply {} {text}", input.comment_id));
        done(Ok(Reply {
            entry: entry(&id, "alice", input.content.clone()),
            comment_id: input.comment_id.clone(),
        }))
    }

    fn update_reply<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        self.change(format!("edit reply {id} {}", comment_text(content)), |_| {})
    }

    fn delete_reply<'a>(&'a mut self, _: &'a AccountScope, id: &'a str) -> RemoteFuture<'a, bool> {
        self.change(format!("delete reply {id}"), |_| {})
    }
}

impl NotificationsPort for Ports {
    fn list_notifications<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>> {
        let mut server = self.server();
        server.calls.push("inbox".into());
        let response = if !server.inbox_responses.is_empty() {
            Some(server.inbox_responses.pop_front().unwrap())
        } else {
            None
        };
        let items = if response.is_some() {
            Vec::new()
        } else if server.inbox_pages.len() > 1 {
            server.inbox_pages.pop_front().unwrap_or_default()
        } else {
            server.inbox_pages.front().cloned().unwrap_or_default()
        };
        let gate = server.inbox_gate.take().unwrap_or_else(open_gate);
        Box::pin(async move {
            gate.await;
            response.unwrap_or_else(|| Ok(page(items, "inbox")))
        })
    }

    fn read_notification<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        self.change(format!("read {id}"), |server| server.inbox_reads += 1)
    }

    fn read_all_notifications<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, bool> {
        self.change("read all".into(), |server| server.inbox_reads += 1)
    }
}

/// A host with the comment port, and the notification port when `inbox` is set.
struct Host {
    ports: Ports,
    inbox: bool,
}

impl MobileCloudHost for Host {
    fn comments_port(&mut self) -> Option<&mut dyn CommentsPort> {
        Some(&mut self.ports)
    }

    fn notifications_port(&mut self) -> Option<&mut dyn NotificationsPort> {
        self.inbox.then_some(&mut self.ports as _)
    }
}

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: Rc<ApplicationHandle>,
    view: WindowHandle<MobileShellView>,
}

impl Shell {
    fn new(state: MobileAppState, host: Host) -> Self {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::new(RefCell::new(None));
        let out = cell.clone();
        let state = RefCell::new(Some(state));
        let host = RefCell::new(Some(host));
        let app = Rc::new(
            Application::with_platform(platform.clone()).run_embedded(move |cx| {
                register_mobile_fonts(cx).unwrap();
                let win = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(390.0), px(844.0)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| {
                            cx.new(|cx| {
                                let mut view =
                                    MobileShellView::new(state.borrow_mut().take().unwrap(), cx);
                                view.set_cloud_host(Box::new(host.borrow_mut().take().unwrap()));
                                view
                            })
                        },
                    )
                    .unwrap();
                *out.borrow_mut() = Some(win);
            }),
        );
        let view = cell.borrow_mut().take().unwrap();
        let shell = Self {
            platform,
            app,
            view,
        };
        shell.settle();
        shell
    }

    /// Draw a frame and run ready work, without moving the clock.
    fn frame(&self) {
        self.platform.windows()[0].request_frame();
        self.platform.run_until_parked();
    }

    /// Draw, let sheet transitions finish, and run ready work.
    fn settle(&self) {
        self.frame();
        self.platform.advance_clock(Duration::from_millis(400));
        self.platform.run_until_parked();
        self.frame();
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut MobileShellView, &mut Context<MobileShellView>) -> R,
    ) -> R {
        let out = self
            .app
            .update(|cx| {
                self.view.update(cx, |v, _, cx| {
                    let out = f(v, cx);
                    cx.notify();
                    out
                })
            })
            .unwrap();
        self.platform.run_until_parked();
        out
    }

    fn read<R>(&self, f: impl FnOnce(&MobileShellView) -> R) -> R {
        self.app
            .update(|cx| self.view.update(cx, |v, _, _| f(v)))
            .unwrap()
    }

    /// Activate `id` as a screen reader does.
    fn activate(&self, id: &str) {
        let handled =
            self.update(|v, cx| v.perform_a11y_action(id, MobileA11yAction::Activate, cx));
        assert!(handled, "{id}");
        self.settle();
    }

    fn has_node(&self, id: &str) -> bool {
        self.read(|v| v.published_a11y_tree().nodes.contains_key(id))
    }

    fn node_name(&self, id: &str) -> String {
        self.read(|v| v.published_a11y_tree().nodes[id].name.clone())
    }

    fn type_comment(&self, text: &str) {
        self.update(|v, _| v.state.discussion.comment_field.set(text));
    }

    /// The text of the visible threads with their replies.
    fn threads(&self) -> Vec<(String, Vec<String>)> {
        self.read(|v| {
            v.state
                .discussion
                .comments
                .visible_threads()
                .map(|thread| {
                    (
                        comment_text(&thread.entry.content),
                        thread
                            .replies
                            .iter()
                            .map(|reply| comment_text(&reply.entry.content))
                            .collect(),
                    )
                })
                .collect()
        })
    }
}

fn scope() -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".into(),
    }
}

fn doc(id: &str, title: &str) -> MobileDocRecord {
    MobileDocRecord {
        id: id.into(),
        title: title.into(),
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

/// The showcase with Alice signed in and her cloud workspace `ws-team` with two documents.
fn cloud_state() -> MobileAppState {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    let scope = scope();
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
    state.close_sheet(0.0);
    let mut ws = WorkspaceData::empty(
        Scope::new("alice", scope.origin.as_str(), WS),
        WorkspaceSummary {
            id: WS.into(),
            name: "Team Space".into(),
            doc_count: 2,
            is_cloud: true,
        },
        Locale::En,
    );
    ws.sync_status = WorkspaceSyncStatus::Synced;
    ws.docs_mut()
        .extend([doc(DOC, "Plan"), doc(OTHER_DOC, "Notes")]);
    state.workspace_store.push(ws);
    let idx = state.workspace_store.len() - 1;
    state.select_workspace(idx, 0.0);
    state.settle_animations(1_000.0);
    state
}

/// Open `doc_id` and its `Comments` sheet from `DocActions`.
fn open_comments(shell: &Shell, doc_id: &str) {
    shell.update(|v, _| {
        v.state.close_sheet(0.0);
        v.state.open_document(doc_id, 0.0);
        v.state.open_sheet(MobileSheet::DocActions, 0.0);
    });
    shell.settle();
    shell.activate("mobile.sheet.doc_action.comments");
    assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::Comments);
}

#[test]
fn comments_sheet_creates_replies_resolves_and_deletes_after_a_confirmation() {
    let ports = Ports::default();
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: false,
        },
    );
    open_comments(&shell, DOC);
    assert_eq!(ports.server().lists, 1);
    assert!(shell.has_node("mobile.sheet.comments.field"));

    shell.type_comment("Ship the vault first");
    shell.activate("mobile.sheet.comments.send");
    assert_eq!(shell.threads(), [("Ship the vault first".into(), vec![])]);
    assert!(shell.read(|v| v.state.discussion.comment_field.text.is_empty()));

    shell.activate("mobile.sheet.comments.thread.0.reply");
    assert!(shell.node_name("mobile.sheet.comments.field") == "Reply");
    shell.type_comment("Agreed");
    shell.activate("mobile.sheet.comments.send");
    assert_eq!(
        shell.threads(),
        [("Ship the vault first".into(), vec!["Agreed".to_owned()])]
    );
    assert_eq!(
        shell.read(|v| v.state.discussion.comments.composer.clone()),
        CommentComposer::default()
    );

    shell.activate("mobile.sheet.comments.thread.0.edit");
    shell.type_comment("Ship the vault this week");
    shell.activate("mobile.sheet.comments.send");
    assert_eq!(shell.threads()[0].0, "Ship the vault this week");

    // A delete waits for its confirmation. `Escape`, the back gesture, and `Cancel` drop it
    // and keep the sheet.
    for cancel in ["back", "cancel"] {
        shell.activate("mobile.sheet.comments.thread.0.reply.0.delete");
        assert!(shell.has_node("mobile.sheet.comments.delete_confirm"));
        if cancel == "back" {
            let outcome =
                shell.update(|v, _| MobileBackCoordinator::handle_back(&mut v.state, 0.0));
            assert_eq!(outcome, BackOutcome::CancelledConfirmation);
            shell.settle();
        } else {
            shell.activate("mobile.sheet.comments.delete_cancel");
        }
        assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::Comments);
        assert!(!shell.has_node("mobile.sheet.comments.delete_confirm"));
    }
    shell.activate("mobile.sheet.comments.thread.0.reply.0.delete");
    shell.activate("mobile.sheet.comments.delete_confirm");
    assert_eq!(
        shell.threads(),
        [("Ship the vault this week".into(), vec![])]
    );

    shell.activate("mobile.sheet.comments.thread.0.resolve");
    assert!(shell.threads().is_empty());
    shell.activate("mobile.sheet.comments.filter.resolved");
    assert_eq!(
        shell.read(|v| v.state.discussion.comments.filter),
        CommentFilter::Resolved
    );
    assert_eq!(shell.threads().len(), 1);
    // A resolved thread takes no reply.
    assert!(!shell.has_node("mobile.sheet.comments.thread.0.reply"));
    shell.activate("mobile.sheet.comments.thread.0.delete");
    shell.activate("mobile.sheet.comments.delete_confirm");
    assert!(shell.threads().is_empty());

    assert_eq!(
        ports.server().calls,
        [
            format!("comment {DOC} Ship the vault first"),
            "reply c-1 Agreed".into(),
            "edit c-1 Ship the vault this week".into(),
            "delete reply r-2".into(),
            "resolve c-1 true".into(),
            "delete c-1".into(),
        ]
    );
}

#[test]
fn comment_threads_and_drafts_stay_with_their_document() {
    let ports = Ports::default();
    ports.server().threads.push((
        OTHER_DOC.into(),
        Comment {
            entry: entry("c-notes", "bob", comment_body("Notes thread")),
            resolved: false,
            replies: Vec::new(),
        },
    ));
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: false,
        },
    );
    open_comments(&shell, DOC);
    shell.type_comment("Draft for the plan");
    // Bob wrote the thread of the other document. With default moderator fallback on a writable
    // document, Alice can reply, resolve, and delete Bob's thread, but cannot edit it.
    open_comments(&shell, OTHER_DOC);
    assert_eq!(shell.threads(), [("Notes thread".into(), vec![])]);
    assert!(shell.read(|v| v.state.discussion.comment_field.text.is_empty()));
    assert!(shell.has_node("mobile.sheet.comments.thread.0.reply"));
    assert!(shell.has_node("mobile.sheet.comments.thread.0.resolve"));
    assert!(!shell.has_node("mobile.sheet.comments.thread.0.edit"));
    assert!(shell.has_node("mobile.sheet.comments.thread.0.delete"));

    let lists = ports.server().lists;
    open_comments(&shell, DOC);
    assert_eq!(
        shell.read(|v| v.state.discussion.comment_field.text.clone()),
        "Draft for the plan"
    );
    assert!(shell.threads().is_empty());
    // The plan reads its first page again because the notes replaced it.
    assert_eq!(ports.server().lists, lists + 1);
}

fn comment_body(text: &str) -> Value {
    affine_client::remote::comment_body(text, None, affine_client::remote::CommentDocMode::Page)
}

fn notification(id: &str, read: bool) -> Notification {
    Notification {
        id: id.into(),
        kind: NotificationKind::CommentMention,
        level: NotificationLevel::Default,
        read,
        created_at_ms: 1_796_640_000_000,
        updated_at_ms: 1_796_640_000_000,
        target: NotificationTarget {
            workspace_id: Some(WS.into()),
            doc_id: Some(DOC.into()),
            doc_title: Some("Plan".into()),
            doc_mode: Some(NotificationDocMode::Page),
            comment_id: Some("c-7".into()),
            ..NotificationTarget::default()
        },
    }
}

#[test]
fn bell_counts_unread_refreshes_silently_every_60_seconds_opens_the_target_and_asks_for_a_sign_in()
{
    let ports = Ports::default();
    ports.server().inbox_pages = VecDeque::from([
        vec![notification("n1", false)],
        vec![notification("n1", false)],
        vec![notification("n2", false), notification("n1", false)],
    ]);
    // The comment of `n1` is resolved: its thread shows under `Resolved`.
    ports.server().threads.push((
        DOC.into(),
        Comment {
            entry: entry("c-7", "bob", comment_body("Done")),
            resolved: true,
            replies: Vec::new(),
        },
    ));
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: true,
        },
    );
    shell.update(|v, _| {
        v.state.close_sheet(0.0);
        v.state.switch_tab(affine_mobile::MobileTab::Home, 0.0);
    });
    shell.settle();
    let inbox_calls = || {
        ports
            .server()
            .calls
            .iter()
            .filter(|call| *call == "inbox")
            .count()
    };
    assert_eq!(inbox_calls(), 1);
    assert_eq!(
        shell.node_name("mobile.home.notifications_btn"),
        "Notifications, 1 unread"
    );

    let notifies = Rc::new(Cell::new(0usize));
    let count = Rc::clone(&notifies);
    shell.app.update(|cx| {
        let entity = shell.view.root(cx).unwrap();
        cx.observe(&entity, move |_, _| count.set(count.get() + 1))
            .detach();
    });
    notifies.set(0);
    shell.platform.advance_clock(Duration::from_secs(59));
    shell.frame();
    assert_eq!((inbox_calls(), notifies.get()), (1, 0));
    // The same page again changes nothing, so the shell does not repaint.
    shell.platform.advance_clock(Duration::from_secs(1));
    shell.frame();
    assert_eq!((inbox_calls(), notifies.get()), (2, 0));
    // A new notification repaints the badge.
    shell.platform.advance_clock(Duration::from_secs(60));
    shell.frame();
    assert_eq!(inbox_calls(), 3);
    assert!(notifies.get() > 0);
    assert_eq!(
        shell.node_name("mobile.home.notifications_btn"),
        "Notifications, 2 unread"
    );

    shell.activate("mobile.home.notifications_btn");
    assert_eq!(
        shell.read(|v| v.state.active_sheet),
        MobileSheet::Notifications
    );
    // `n1` is the second row: it opens the plan and its comment thread.
    shell.activate("mobile.sheet.notifications.entry.1");
    shell.settle();
    assert!(ports.server().calls.contains(&"read n1".to_owned()));
    assert_eq!(
        shell.read(|v| v.state.route.clone()),
        MobileRoute::Page(DOC.into())
    );
    assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::Comments);
    assert_eq!(
        shell.read(|v| v.state.discussion.comments.focused.clone()),
        Some("c-7".into())
    );
    assert_eq!(
        shell.read(|v| v.state.discussion.comments.filter),
        CommentFilter::Resolved
    );
    assert_eq!(shell.read(|v| v.state.discussion.inbox.unread()), 1);

    // A sign-out stops the refresh and drops the badge; the bell stays.
    shell.update(|v, _| v.state.cloud.active_account = None);
    shell.settle();
    let calls = inbox_calls();
    shell.platform.advance_clock(Duration::from_secs(180));
    shell.frame();
    assert_eq!(inbox_calls(), calls);
    assert!(!shell.read(|v| v.state.discussion.inbox.available()));
    shell.update(|v, _| {
        v.state.close_sheet(0.0);
        v.state.switch_tab(affine_mobile::MobileTab::Home, 0.0);
    });
    shell.settle();
    assert_eq!(
        shell.node_name("mobile.home.notifications_btn"),
        "Notifications"
    );
    // Without an account the bell asks for a sign-in, as `NotificationSignIn` does.
    shell.activate("mobile.home.notifications_btn");
    assert_eq!(
        shell.read(|v| v.state.active_sheet),
        MobileSheet::Notifications
    );
    assert_eq!(inbox_calls(), calls);
    assert!(shell.has_node("mobile.sheet.notifications.sign_in"));
    assert!(!shell.has_node("mobile.sheet.notifications.read_all"));
    shell.activate("mobile.sheet.notifications.sign_in");
    assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::SignIn);
}

#[test]
fn notifications_sheet_lists_only_unread_and_deletes_via_menu_and_row() {
    let ports = Ports::default();
    ports.server().inbox_pages = VecDeque::from([vec![
        notification("n-read", true),
        notification("n-u1", false),
        notification("n-u2", false),
    ]]);
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: true,
        },
    );
    shell.update(|v, _| v.state.close_sheet(0.0));
    shell.settle();
    shell.activate("mobile.home.notifications_btn");
    assert!(!shell.has_node("mobile.sheet.notifications.entry.0"));
    assert!(shell.has_node("mobile.sheet.notifications.entry.1"));
    assert!(shell.has_node("mobile.sheet.notifications.entry.2"));
    assert!(shell.has_node("mobile.sheet.notifications.more"));
    assert!(!shell.has_node("mobile.sheet.notifications.read_all"));
    let more_bounds =
        shell.read(|v| v.published_a11y_tree().nodes["mobile.sheet.notifications.more"].bounds);
    assert!(
        more_bounds.width >= 36.0 && more_bounds.height >= 36.0,
        "notifications more button hit target too small: {more_bounds:?}"
    );

    // Per-row delete marks `n-u1` as read and removes it from the list.
    shell.activate("mobile.sheet.notifications.read.1");
    shell.settle();
    assert!(ports.server().calls.contains(&"read n-u1".to_owned()));
    assert!(!shell.has_node("mobile.sheet.notifications.entry.1"));
    assert!(shell.has_node("mobile.sheet.notifications.entry.2"));

    // Overflow menu exposes "Delete all notifications" and resets on sheet close.
    shell.activate("mobile.sheet.notifications.more");
    assert!(shell.has_node("mobile.sheet.notifications.read_all"));
    shell.update(|v, _| {
        v.state.close_sheet(0.0);
        v.state.settle_animations(500.0);
    });
    assert!(!shell.read(|v| v.state.discussion.inbox.menu_open));
    shell.activate("mobile.home.notifications_btn");
    shell.activate("mobile.sheet.notifications.more");
    assert!(shell.has_node("mobile.sheet.notifications.read_all"));
    shell.activate("mobile.sheet.notifications.read_all");
    shell.settle();
    assert!(ports.server().calls.contains(&"read all".to_owned()));
    assert!(!shell.has_node("mobile.sheet.notifications.entry.2"));
    assert!(!shell.has_node("mobile.sheet.notifications.more"));
}

#[test]
fn bell_badge_counts_up_to_99_and_then_shows_99_plus() {
    for (unread, badge) in [
        (0, None),
        (1, Some("1")),
        (99, Some("99")),
        (100, Some("99+")),
    ] {
        let mut inbox = NotificationInbox::default();
        inbox.entries = (0..unread)
            .map(|i| notification(&format!("n{i}"), false))
            .chain([notification("read", true)])
            .collect();
        assert_eq!(inbox.badge().as_deref(), badge, "{unread}");
    }
}

#[test]
fn comment_reads_wait_for_the_host_that_another_request_holds() {
    let ports = Ports::default();
    ports.server().inbox_pages = VecDeque::from([vec![notification("n1", false)]]);
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: true,
        },
    );
    // A refresh of the inbox holds the host while `Comments` reads its first page.
    let gate = Gate::default();
    ports.server().inbox_gate = Some(gate.clone());
    shell.update(|v, cx| {
        v.perform_a11y_action(
            "mobile.home.notifications_btn",
            MobileA11yAction::Activate,
            cx,
        )
    });
    open_comments(&shell, DOC);
    assert_eq!(ports.server().lists, 0);
    assert!(!shell.read(|v| v.state.discussion.comments.loaded));
    gate.open();
    shell.settle();
    assert_eq!(ports.server().lists, 1);
    assert!(shell.read(|v| v.state.discussion.comments.loaded));

    // The change feed keeps its period while the 60 s refresh holds the host.
    let gate = Gate::default();
    ports.server().inbox_gate = Some(gate.clone());
    let inbox_calls = || {
        ports
            .server()
            .calls
            .iter()
            .filter(|c| *c == "inbox")
            .count()
    };
    let before = inbox_calls();
    for _ in 0..40 {
        shell.platform.advance_clock(Duration::from_secs(2));
        shell.frame();
        if inbox_calls() > before {
            break;
        }
    }
    assert_eq!(inbox_calls(), before + 1, "the refresh holds the host");
    let changes = ports.server().changes;
    shell.platform.advance_clock(Duration::from_secs(4));
    shell.frame();
    assert_eq!(ports.server().changes, changes);
    gate.open();
    shell.frame();
    shell.platform.advance_clock(Duration::from_secs(2));
    shell.frame();
    assert!(ports.server().changes > changes);
}

#[test]
fn a_send_keeps_text_typed_meanwhile_and_drops_its_sent_draft() {
    let ports = Ports::default();
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: false,
        },
    );
    open_comments(&shell, DOC);
    // The field clears after the answer only while it still holds the sent text.
    let gate = Gate::default();
    ports.server().create_gate = Some(gate.clone());
    shell.type_comment("First");
    shell.activate("mobile.sheet.comments.send");
    shell.type_comment("Second");
    gate.open();
    shell.settle();
    assert_eq!(shell.threads().len(), 1);
    assert_eq!(
        shell.read(|v| v.state.discussion.comment_field.text.clone()),
        "Second"
    );

    // Text with spaces at its ends is sent trimmed, and its draft does not come back.
    shell.type_comment("  Ship it  ");
    shell.activate("mobile.sheet.comments.send");
    assert_eq!(shell.threads()[0].0, "Ship it");
    open_comments(&shell, OTHER_DOC);
    open_comments(&shell, DOC);
    assert!(shell.read(|v| v.state.discussion.comment_field.text.is_empty()));
}

#[test]
fn a_notification_target_drops_after_the_user_moves_on_and_a_sign_out_closes_comments() {
    let ports = Ports::default();
    let mut later = notification("n-later", false);
    later.target.doc_id = Some("doc-later".into());
    ports.server().inbox_pages = VecDeque::from([vec![later]]);
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: true,
        },
    );
    // The workspace still syncs, so the jump waits for the document.
    shell.update(|v, _| {
        v.state.active_workspace_mut().sync_status =
            WorkspaceSyncStatus::Syncing { pending_updates: 1 }
    });
    shell.settle();
    shell.activate("mobile.home.notifications_btn");
    shell.activate("mobile.sheet.notifications.entry.0");
    // The document is not listed yet, so the jump waits. The user then opens another tab.
    assert_ne!(
        shell.read(|v| v.state.route.clone()),
        MobileRoute::Page("doc-later".into())
    );
    shell.update(|v, _| v.state.switch_tab(affine_mobile::MobileTab::Journals, 0.0));
    shell.settle();
    shell.update(|v, _| {
        v.state
            .active_workspace_mut()
            .docs_mut()
            .push(doc("doc-later", "Later"))
    });
    shell.settle();
    assert_ne!(
        shell.read(|v| v.state.route.clone()),
        MobileRoute::Page("doc-later".into())
    );

    // A sealed account closes the open `Comments` and drops its draft.
    open_comments(&shell, DOC);
    shell.type_comment("Unsent");
    shell.update(|v, _| {
        v.state.cloud.shadow_sealed.insert((scope(), None));
    });
    shell.settle();
    assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::None);
    assert!(shell.read(|v| v.state.discussion.comments.key().is_none()));
    assert!(shell.read(|v| v.state.discussion.comment_field.text.is_empty()));
    shell.update(|v, _| {
        v.state.cloud.shadow_sealed.clear();
    });
    shell.settle();
    open_comments(&shell, DOC);
    assert!(shell.read(|v| v.state.discussion.comment_field.text.is_empty()));
}

#[test]
fn signed_in_unavailable_notifications_never_fall_back_to_empty_inbox_state() {
    let ports = Ports::default();
    let unavailable = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: false,
        },
    );
    unavailable.activate("mobile.home.notifications_btn");
    assert_eq!(
        unavailable.read(|v| v.state.active_sheet),
        MobileSheet::Notifications
    );
    assert!(unavailable.read(|v| {
        v.state.discussion.inbox.scope().is_some() && !v.state.discussion.inbox.available()
    }));
    assert_eq!(
        unavailable.read(|v| {
            v.published_a11y_tree()
                .node("mobile.sheet.notifications.status")
                .map(|n| n.name.clone())
        }),
        Some(
            Key::MobileDiscussionNotificationsUnavailable
                .t(Locale::En)
                .to_owned()
        )
    );

    ports.server().inbox_pages = VecDeque::from([vec![]]);
    let loaded_empty = Shell::new(cloud_state(), Host { ports, inbox: true });
    loaded_empty.activate("mobile.home.notifications_btn");
    assert!(loaded_empty.read(|v| {
        let inbox = &v.state.discussion.inbox;
        inbox.scope().is_some() && inbox.available() && inbox.loaded && inbox.entries.is_empty()
    }));
    assert_eq!(
        Key::MobileDiscussionNotificationsEmpty.t(Locale::En),
        "No new notifications"
    );
    assert_eq!(
        loaded_empty.read(|v| {
            v.published_a11y_tree()
                .node("mobile.sheet.notifications.status")
                .map(|n| n.name.clone())
        }),
        Some(
            Key::MobileDiscussionNotificationsEmpty
                .t(Locale::En)
                .to_owned()
        )
    );
}

#[test]
fn notifications_initial_fetch_failure_exposes_a11y_error_and_retry_without_loading_status() {
    let ports = Ports::default();
    ports.server().inbox_responses = VecDeque::from([
        // Call 1: initial background sync during `Shell::new`.
        Err(RemoteError::Protocol("connection lost".into())),
        // Call 2: user refresh when `open_notifications_action` opens the sheet.
        Err(RemoteError::Protocol("connection lost".into())),
        // Call 3: retry via activating `mobile.sheet.notifications.load_more`.
        Ok(page(vec![notification("n-recovered", false)], "inbox")),
    ]);
    let shell = Shell::new(cloud_state(), Host { ports, inbox: true });
    shell.activate("mobile.home.notifications_btn");

    assert!(shell.read(|v| {
        let inbox = &v.state.discussion.inbox;
        !inbox.loaded && !inbox.busy && inbox.message.is_some()
    }));
    shell.read(|v| {
        let tree = v.published_a11y_tree();
        let message = tree
            .node("mobile.sheet.notifications.message")
            .expect("error banner published in a11y tree");
        assert!(!message.name.is_empty());
        assert!(
            tree.node("mobile.sheet.notifications.status").is_none(),
            "failed first fetch must not emit reader_loading or empty status"
        );
        let retry = tree
            .node("mobile.sheet.notifications.load_more")
            .expect("retry button published in a11y tree");
        assert!(!retry.state.disabled);
    });

    shell.activate("mobile.sheet.notifications.load_more");
    assert!(shell.read(|v| v.state.discussion.inbox.loaded));
    assert!(shell.has_node("mobile.sheet.notifications.entry.0"));
    assert!(!shell.has_node("mobile.sheet.notifications.message"));
    assert!(!shell.has_node("mobile.sheet.notifications.status"));
}

#[test]
fn notifications_read_only_first_page_with_more_keeps_load_more_until_last_page() {
    let ports = Ports::default();
    let page1 = || Page {
        items: vec![notification("n-read-1", true)],
        start_cursor: Some("inbox-1".into()),
        end_cursor: Some("cursor-2".into()),
        has_next_page: true,
        total_count: 2,
    };
    ports.server().inbox_responses = VecDeque::from([
        // Call 1 (initial sync) and Call 2 (sheet open refresh) both return page 1.
        Ok(page1()),
        Ok(page1()),
        // Call 3 (`load_more` pagination) returns page 2 with an unread notification.
        Ok(Page {
            items: vec![notification("n-unread-2", false)],
            start_cursor: Some("cursor-2".into()),
            end_cursor: None,
            has_next_page: false,
            total_count: 2,
        }),
    ]);
    let shell = Shell::new(cloud_state(), Host { ports, inbox: true });
    shell.activate("mobile.home.notifications_btn");

    assert!(shell.read(|v| {
        let inbox = &v.state.discussion.inbox;
        inbox.loaded && inbox.has_more() && inbox.unread() == 0
    }));
    assert!(
        !shell.has_node("mobile.sheet.notifications.status"),
        "page 1 with has_more() must not declare No new notifications"
    );
    assert!(shell.has_node("mobile.sheet.notifications.load_more"));

    shell.activate("mobile.sheet.notifications.load_more");
    assert!(shell.has_node("mobile.sheet.notifications.entry.1"));
    assert!(!shell.has_node("mobile.sheet.notifications.load_more"));
    assert!(!shell.has_node("mobile.sheet.notifications.status"));
}

#[test]
fn mobile_comment_permissions_matrix_gates_moderator_commenter_viewer_and_local_guards() {
    let cases = [
        (
            "moderator",
            DocCommentPermissions::ALL,
            false,
            false,
            true,  // composer + reply
            true,  // resolve
            true,  // edit own
            false, // edit other
            true,  // delete own
            true,  // delete other root & reply
        ),
        (
            "commenter-only on readonly doc",
            DocCommentPermissions {
                can_read: true,
                can_create: true,
                can_moderate: false,
                can_update_doc: false,
            },
            false,
            false,
            true,
            false,
            true,
            false,
            true,
            false,
        ),
        (
            "moderator-without-create",
            DocCommentPermissions {
                can_read: true,
                can_create: false,
                can_moderate: true,
                can_update_doc: false,
            },
            false,
            false,
            false,
            true,
            false,
            false,
            false,
            true,
        ),
        (
            "viewer",
            DocCommentPermissions {
                can_read: true,
                can_create: false,
                can_moderate: false,
                can_update_doc: false,
            },
            false,
            false,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "trashed overrides server all",
            DocCommentPermissions::ALL,
            true,
            false,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "write-fenced overrides server all",
            DocCommentPermissions::ALL,
            false,
            true,
            false,
            false,
            false,
            false,
            false,
            false,
        ),
    ];

    for (
        label,
        perms,
        trashed,
        fenced,
        expect_create,
        expect_resolve,
        expect_edit_own,
        expect_edit_other,
        expect_delete_own,
        expect_delete_other,
    ) in cases
    {
        let ports = Ports::default();
        ports.server().permissions = Some(Ok(perms));
        ports.server().threads = vec![
            (
                DOC.into(),
                Comment {
                    entry: entry("own-root", "alice", comment_body("Alice root")),
                    resolved: false,
                    replies: vec![Reply {
                        entry: entry("other-reply", "bob", comment_body("Bob reply")),
                        comment_id: "own-root".into(),
                    }],
                },
            ),
            (
                DOC.into(),
                Comment {
                    entry: entry("other-root", "bob", comment_body("Bob root")),
                    resolved: false,
                    replies: Vec::new(),
                },
            ),
        ];
        let mut state = cloud_state();
        if label.contains("readonly doc") {
            state
                .active_workspace_mut()
                .set_doc_role(DOC, affine_mobile::state::DocRole::Reader);
        }
        if trashed {
            state
                .active_workspace_mut()
                .doc_mut(DOC)
                .expect("doc")
                .trashed = true;
        }
        if fenced {
            state.cloud.local_write_fenced_ws_id = Some(WS.into());
        }
        let shell = Shell::new(
            state,
            Host {
                ports: ports.clone(),
                inbox: false,
            },
        );
        open_comments(&shell, DOC);

        assert_eq!(
            shell.has_node("mobile.sheet.comments.field"),
            expect_create,
            "{label}: field"
        );
        assert_eq!(
            shell.has_node("mobile.sheet.comments.thread.0.reply"),
            expect_create,
            "{label}: reply own thread"
        );
        assert_eq!(
            shell.has_node("mobile.sheet.comments.thread.0.resolve"),
            expect_resolve,
            "{label}: resolve own thread"
        );
        assert_eq!(
            shell.has_node("mobile.sheet.comments.thread.0.edit"),
            expect_edit_own,
            "{label}: edit own root"
        );
        assert_eq!(
            shell.has_node("mobile.sheet.comments.thread.0.delete"),
            expect_delete_own,
            "{label}: delete own root"
        );
        assert_eq!(
            shell.has_node("mobile.sheet.comments.thread.0.reply.0.edit"),
            expect_edit_other,
            "{label}: edit other reply"
        );
        assert_eq!(
            shell.has_node("mobile.sheet.comments.thread.0.reply.0.delete"),
            expect_delete_other,
            "{label}: delete other reply"
        );
        assert_eq!(
            shell.has_node("mobile.sheet.comments.thread.1.edit"),
            expect_edit_other,
            "{label}: edit other root"
        );
        assert_eq!(
            shell.has_node("mobile.sheet.comments.thread.1.delete"),
            expect_delete_other,
            "{label}: delete other root"
        );
        assert_eq!(
            shell.has_node("mobile.sheet.comments.thread.1.resolve"),
            expect_resolve,
            "{label}: resolve other root"
        );

        if expect_delete_other {
            shell.activate("mobile.sheet.comments.thread.0.reply.0.delete");
            assert!(
                shell.has_node("mobile.sheet.comments.delete_confirm"),
                "{label}: confirm other reply delete"
            );
            shell.activate("mobile.sheet.comments.delete_confirm");
            shell.activate("mobile.sheet.comments.thread.1.delete");
            shell.activate("mobile.sheet.comments.delete_confirm");
            assert_eq!(
                ports.server().calls,
                vec!["delete reply other-reply", "delete other-root"],
                "{label}: moderator delete calls"
            );
        }
    }
}

#[test]
fn mobile_comment_permissions_fail_closed_and_clear_rows_on_reopen_revocation() {
    for (label, err) in [
        ("protocol error", RemoteError::Protocol("bad".into())),
        ("transport error", RemoteError::TransientNetwork),
    ] {
        let ports = Ports::default();
        ports.server().permissions = Some(Err(err));
        ports.server().threads = vec![(
            DOC.into(),
            Comment {
                entry: entry("own-root", "alice", comment_body("Alice root")),
                resolved: false,
                replies: Vec::new(),
            },
        )];
        let shell = Shell::new(
            cloud_state(),
            Host {
                ports: ports.clone(),
                inbox: false,
            },
        );
        open_comments(&shell, DOC);
        assert!(
            !shell.has_node("mobile.sheet.comments.field"),
            "{label}: must fail closed on locally editable doc"
        );
        assert!(
            !shell.has_node("mobile.sheet.comments.thread.0.resolve"),
            "{label}: must not fall back to moderator"
        );
        // Closing the sheet after a failed permission fetch must not spin-retry during render.
        shell.update(|view, cx| {
            view.state.close_sheet(0.0);
            cx.notify();
        });
        shell.frame();
        let calls_after_fail = ports.server().permission_calls;
        for _ in 0..4 {
            shell.frame();
        }
        assert_eq!(
            ports.server().permission_calls,
            calls_after_fail,
            "{label}: Failed state must not retry comment_permissions during render"
        );
    }

    // Reopening the same document refreshes permissions; explicit !can_read clears rows and
    // stops sync while preserving isolated drafts, and later recovery reloads via List.
    let ports = Ports::default();
    ports.server().permissions = Some(Ok(DocCommentPermissions::ALL));
    ports.server().threads = vec![(
        DOC.into(),
        Comment {
            entry: entry("own-root", "alice", comment_body("Alice root")),
            resolved: false,
            replies: Vec::new(),
        },
    )];
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: false,
        },
    );
    open_comments(&shell, DOC);
    assert!(shell.has_node("mobile.sheet.comments.thread.0"));
    shell.update(|view, cx| {
        view.state.discussion.comment_field.set("Mobile draft");
        view.state.close_sheet(0.0);
        cx.notify();
    });
    shell.frame();

    ports.server().permissions = Some(Ok(DocCommentPermissions::NONE));
    open_comments(&shell, DOC);
    assert!(!shell.has_node("mobile.sheet.comments.thread.0"));
    assert!(!shell.has_node("mobile.sheet.comments.field"));
    assert!(shell.read(|v| {
        v.state.discussion.comments.rows.threads.is_empty()
            && !v.state.discussion.comments.has_more()
            && v.state
                .discussion
                .comments
                .session
                .draft(&affine_client::remote::CommentDraftTarget::Root)
                .and_then(Value::as_str)
                == Some("Mobile draft")
    }));

    // Server restores permissions; closing and reopening reloads all threads via List.
    shell.update(|view, cx| {
        view.state.close_sheet(0.0);
        cx.notify();
    });
    shell.frame();
    ports.server().permissions = Some(Ok(DocCommentPermissions::ALL));
    open_comments(&shell, DOC);
    assert!(
        shell.has_node("mobile.sheet.comments.thread.0"),
        "restored read permissions must reload threads on reopen"
    );
}

#[test]
fn mobile_first_open_reuses_prefetched_commenter_permissions_without_duplicate_fetch() {
    let ports = Ports::default();
    ports.server().permissions = Some(Ok(DocCommentPermissions {
        can_read: true,
        can_create: true,
        can_moderate: false,
        can_update_doc: false,
    }));
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: false,
        },
    );
    // Open the page so render-time prefetch populates permissions before Comments ever opens.
    shell.update(|v, cx| {
        v.state.open_document(DOC, 0.0);
        cx.notify();
    });
    shell.frame();
    assert_eq!(ports.server().permission_calls, 1);

    open_comments(&shell, DOC);
    assert_eq!(
        ports.server().permission_calls,
        1,
        "first open of Comments must reuse prefetched permissions without duplicate fetch"
    );
    assert!(
        shell.has_node("mobile.sheet.comments.field"),
        "commenter-only must show comment field immediately on first open"
    );
}

#[test]
fn mobile_commits_downgraded_permissions_on_sync_error_and_preserves_open_draft_on_read_denial() {
    let ports = Ports::default();
    ports.server().permissions = Some(Ok(DocCommentPermissions::ALL));
    ports.server().threads = vec![(
        DOC.into(),
        Comment {
            entry: entry("own-root", "alice", comment_body("Alice root")),
            resolved: false,
            replies: Vec::new(),
        },
    )];
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: false,
        },
    );
    open_comments(&shell, DOC);
    assert!(shell.has_node("mobile.sheet.comments.field"));

    // Type into the open comment field without closing the sheet, then periodic Sync hits
    // ReadDenied: active draft must be flushed into session before clearing the field.
    shell.update(|view, cx| {
        view.state
            .discussion
            .comment_field
            .set("Live unsaved draft");
        let (scope, target) = view.state.comment_key(DOC).expect("key");
        let epoch = view.state.cloud.session_epoch_for(&scope);
        view.state
            .discussion
            .comments
            .permissions
            .mark_stale(&scope, &target, epoch);
        cx.notify();
    });
    ports.server().permissions = Some(Ok(DocCommentPermissions::NONE));
    shell.platform.advance_clock(Duration::from_secs(2));
    shell.platform.run_until_parked();
    shell.frame();
    assert!(!shell.has_node("mobile.sheet.comments.field"));
    assert!(shell.read(|v| !v.state.discussion.comments.has_more()));

    // Restore permissions and reopen: the typed draft is recovered!
    shell.update(|view, cx| {
        view.state.close_sheet(0.0);
        cx.notify();
    });
    shell.frame();
    ports.server().permissions = Some(Ok(DocCommentPermissions::ALL));
    open_comments(&shell, DOC);
    assert_eq!(
        shell.read(|v| v.state.discussion.comment_field.text.clone()),
        "Live unsaved draft"
    );

    // Downgrade to read-only while subsequent Sync fails with a network error: cache must still
    // commit read-only and hide the write field.
    shell.update(|view, cx| {
        view.state.close_sheet(0.0);
        cx.notify();
    });
    shell.frame();
    ports.server().permissions = Some(Ok(DocCommentPermissions {
        can_read: true,
        can_create: false,
        can_moderate: false,
        can_update_doc: false,
    }));
    ports.server().changes_err = Some(RemoteError::TransientNetwork);
    open_comments(&shell, DOC);
    assert!(
        !shell.has_node("mobile.sheet.comments.field"),
        "downgraded read-only permissions must commit even when Sync fails"
    );
}

#[test]
fn mobile_comment_permissions_invalidate_when_same_account_session_epoch_bumps() {
    let ports = Ports::default();
    ports.server().permissions = Some(Ok(DocCommentPermissions::ALL));
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: false,
        },
    );
    shell.update(|v, cx| {
        v.state.open_document(DOC, 0.0);
        cx.notify();
    });
    shell.frame();
    assert_eq!(ports.server().permission_calls, 1);
    assert!(shell.read(|v| v.state.comments_writable(DOC)));

    // Same account signs in again (session_epoch increments with no intermediate non-Active
    // frame) and the new session only has read permissions.
    ports.server().permissions = Some(Ok(DocCommentPermissions {
        can_read: true,
        can_create: false,
        can_moderate: false,
        can_update_doc: false,
    }));
    shell.update(|v, cx| {
        let scope = v.state.cloud.active_account.clone().expect("account");
        let next = v.state.cloud.session_epoch_for(&scope).unwrap_or(0) + 1;
        v.state.cloud.account_session_epochs.insert(scope, next);
        cx.notify();
    });
    shell.frame();
    assert_eq!(
        ports.server().permission_calls,
        2,
        "bumping session_epoch must invalidate cached permissions and trigger a fresh prefetch"
    );
    assert!(
        !shell.read(|v| v.state.comments_writable(DOC)),
        "old-epoch Create=true must not survive session_epoch increment"
    );
}

#[test]
fn mobile_submit_403_preserves_unsaved_draft_across_close_and_reopen_without_replaying() {
    let ports = Ports::default();
    ports.server().permissions = Some(Ok(DocCommentPermissions::ALL));
    let shell = Shell::new(
        cloud_state(),
        Host {
            ports: ports.clone(),
            inbox: false,
        },
    );
    open_comments(&shell, DOC);
    assert!(shell.has_node("mobile.sheet.comments.field"));

    // Type a new comment and submit; server returns 403 PermissionRevoked.
    ports.server().create_err = Some(RemoteError::PermissionRevoked);
    shell.update(|view, cx| {
        view.state.discussion.comment_field.set("Draft before 403");
        cx.notify();
    });
    shell.activate("mobile.sheet.comments.send");
    assert!(!shell.has_node("mobile.sheet.comments.field"));
    assert!(ports.server().calls.is_empty());

    // Close and reopen after permissions are restored: draft survives and write is not replayed.
    shell.update(|view, cx| {
        view.state.close_sheet(0.0);
        cx.notify();
    });
    shell.frame();
    ports.server().permissions = Some(Ok(DocCommentPermissions::ALL));
    open_comments(&shell, DOC);
    assert_eq!(
        shell.read(|v| v.state.discussion.comment_field.text.clone()),
        "Draft before 403"
    );
    assert!(
        ports.server().calls.is_empty(),
        "reopening after Submit 403 must not replay the failed write"
    );
}
