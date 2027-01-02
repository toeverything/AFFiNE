use std::{
    cell::RefCell,
    future::{Future, poll_fn},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
};

use affine_client::{
    AccountAccess, HostKind, WorkspaceSession,
    remote::{
        Comment, CommentAuthor, CommentChange, CommentChangePage, CommentDraftTarget, CommentEntry,
        CommentTarget, CommentsPort, CreateCommentInput, CreateReplyInput, Notification,
        NotificationKind, NotificationLevel, NotificationTarget, NotificationsPort, Page,
        PageQuery, RemoteError, RemoteFuture, Reply,
    },
};
use affine_store::AccountScope;
use blocksuite_playground_doc::{
    comment::inline_comment_key,
    schema::{BlockSpec, ParagraphType},
};
use playground::overlays::{ActiveSelection, OverlayEvent};
use serde_json::{Value, json};
use ui::{
    AppContext as _, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, Window, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;
use y_octo::{Any, TextAttributes};

use crate::{
    DesktopAppState, DesktopShellView, DocInspectorTab, WorkspaceKind,
    cloud::{
        CloudBinding, DesktopCollabPorts,
        comments::{CommentAction, Composer},
    },
    register_desktop_fonts,
};

pub(super) const TIME: i64 = 1_796_385_600_000;
pub(super) const DOC: &str = "doc-sync";
pub(super) const WORKSPACE: &str = "design-team";
pub(super) const QUOTE: &str = "Replay the local edits";
pub(super) const THREAD: &str = "thread";

/// Holds a port request until the test opens it.
#[derive(Clone, Default)]
pub(super) struct Gate(Rc<RefCell<(bool, Option<Waker>)>>);

impl Gate {
    pub(super) fn open(&self) {
        let mut state = self.0.borrow_mut();
        state.0 = true;
        if let Some(waker) = state.1.take() {
            waker.wake();
        }
    }

    pub(super) fn wait(&self) -> impl Future<Output = ()> + use<> {
        let gate = self.clone();
        poll_fn(move |cx| {
            let mut state = gate.0.borrow_mut();
            if state.0 {
                Poll::Ready(())
            } else {
                state.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    }
}

#[derive(Default)]
pub(super) struct DiscussionPorts {
    pub(super) notifications_read: bool,
    /// The threads of the list instead of the two default threads.
    pub(super) threads: Option<Vec<Comment>>,
    /// The ID and body of every `update_comment` and `update_reply` call.
    pub(super) edits: Rc<RefCell<Vec<(String, Value)>>>,
    /// Holds `create_comment`, `resolve_comment`, and `delete_comment` until it opens.
    pub(super) hold: Option<Gate>,
    /// The changes of the next change feed page.
    pub(super) changes: Rc<RefCell<Vec<CommentChange>>>,
    /// Deleted comment or reply IDs recorded by `delete_comment` / `delete_reply`.
    pub(super) deleted: Rc<RefCell<Vec<(String, Option<String>)>>>,
}

pub(super) fn page<T>(items: Vec<T>) -> Page<T> {
    Page {
        total_count: items.len() as u32,
        items,
        start_cursor: Some("latest".into()),
        end_cursor: None,
        has_next_page: false,
    }
}

pub(super) fn comment_entry(
    id: &str,
    user: &str,
    author: &str,
    text: &str,
    preview: Option<&str>,
) -> CommentEntry {
    CommentEntry {
        id: id.into(),
        author: Some(CommentAuthor {
            id: user.into(),
            name: author.into(),
            avatar_url: None,
        }),
        content: json!({
            "preview": preview,
            "snapshot": { "blocks": { "props": { "text": { "delta": [ { "insert": text } ] } } } }
        }),
        created_at_ms: TIME - 1_800_000,
        updated_at_ms: TIME - 1_800_000,
    }
}

impl CommentsPort for DiscussionPorts {
    fn list_comments<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Comment>> {
        let threads = self.threads.clone().unwrap_or_else(default_threads);
        Box::pin(async { Ok(page(threads)) })
    }

    fn list_comment_changes<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, CommentChangePage> {
        let changes = std::mem::take(&mut *self.changes.borrow_mut());
        Box::pin(async { Ok(CommentChangePage::Changes(page(changes))) })
    }

    fn create_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        input: &'a CreateCommentInput,
    ) -> RemoteFuture<'a, Comment> {
        let hold = self.hold.clone();
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.wait().await;
            }
            let mut entry = comment_entry("new", "lin", "Lin Zhao", "", None);
            entry.content = input.content.clone();
            Ok(Comment {
                entry,
                resolved: false,
                replies: Vec::new(),
            })
        })
    }

    fn update_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        self.edits.borrow_mut().push((id.into(), content.clone()));
        Box::pin(async { Ok(true) })
    }

    fn delete_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        let hold = self.hold.clone();
        self.deleted.borrow_mut().push((id.into(), None));
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.wait().await;
            }
            Ok(true)
        })
    }

    fn resolve_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: bool,
    ) -> RemoteFuture<'a, bool> {
        let hold = self.hold.clone();
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.wait().await;
            }
            Ok(true)
        })
    }

    fn create_reply<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CreateReplyInput,
    ) -> RemoteFuture<'a, Reply> {
        Box::pin(async { Err(RemoteError::PermissionRevoked) })
    }

    fn update_reply<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        self.edits.borrow_mut().push((id.into(), content.clone()));
        Box::pin(async { Ok(true) })
    }

    fn delete_reply<'a>(&'a mut self, _: &'a AccountScope, id: &'a str) -> RemoteFuture<'a, bool> {
        self.deleted
            .borrow_mut()
            .push((id.into(), Some(THREAD.into())));
        Box::pin(async { Ok(true) })
    }
}

fn default_threads() -> Vec<Comment> {
    vec![
        Comment {
            entry: comment_entry(
                THREAD,
                "lin",
                "Lin Zhao",
                "Can we say what happens after the connection comes back?",
                Some(QUOTE),
            ),
            resolved: false,
            replies: vec![Reply {
                entry: comment_entry(
                    "reply",
                    "sam",
                    "Sam Lee",
                    "Yes. The client replays only changes the server has not accepted.",
                    None,
                ),
                comment_id: THREAD.into(),
            }],
        },
        Comment {
            entry: comment_entry(
                "resolved",
                "sam",
                "Sam Lee",
                "The examples now cover local and cloud workspaces.",
                None,
            ),
            resolved: true,
            replies: Vec::new(),
        },
    ]
}

impl NotificationsPort for DiscussionPorts {
    fn list_notifications<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>> {
        Box::pin(async move {
            Ok(page(
                [
                    (
                        "mention",
                        NotificationKind::CommentMention,
                        self.notifications_read,
                    ),
                    ("comment", NotificationKind::Comment, true),
                ]
                .into_iter()
                .map(|(id, kind, read)| Notification {
                    id: id.into(),
                    kind,
                    level: NotificationLevel::Default,
                    read,
                    created_at_ms: TIME - 1_800_000,
                    updated_at_ms: TIME - 1_800_000,
                    target: NotificationTarget {
                        workspace_id: Some(WORKSPACE.into()),
                        doc_id: Some(DOC.into()),
                        doc_title: Some("Offline Sync Protocol".into()),
                        comment_id: Some(THREAD.into()),
                        ..Default::default()
                    },
                })
                .collect(),
            ))
        })
    }

    fn read_notification<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, bool> {
        self.notifications_read = true;
        Box::pin(async { Ok(true) })
    }

    fn read_all_notifications<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, bool> {
        self.notifications_read = true;
        Box::pin(async { Ok(true) })
    }
}

pub(super) struct Desktop {
    pub(super) app: ApplicationHandle,
    pub(super) handle: WindowHandle<DesktopShellView>,
    pub(super) platform: Rc<HeadlessPlatform>,
    pub(super) window: HeadlessWindow,
}

impl Desktop {
    fn open(theme: ThemeMode) -> Self {
        Self::open_with(
            theme,
            DiscussionPorts::default(),
            Box::new(DiscussionPorts::default()),
        )
    }

    /// Open the cloud document `DOC` with the comments panel on these ports.
    pub(super) fn open_with(
        theme: ThemeMode,
        comments: impl CommentsPort + 'static,
        notifications: Box<dyn NotificationsPort>,
    ) -> Self {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-03");
        state.open_doc_in_active_pane(DOC);
        state.inspector_tab = Some(DocInspectorTab::Comments);
        let ws_index = state.store.active_workspace_idx;
        state.store.workspaces[ws_index].kind = WorkspaceKind::Cloud;
        let entry = state.store.docs.get_mut(DOC).expect("gallery document");
        let note_id = entry.note_id.clone();
        entry
            .try_session_mut()
            .unwrap()
            .add_block(
                "annotation",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("{QUOTE} when the connection comes back."),
                },
                Some(&note_id),
                None,
                10,
            )
            .expect("anchor paragraph");
        entry
            .try_session_mut()
            .unwrap()
            .format_text(
                "annotation",
                "prop:text",
                0,
                QUOTE.len() as u64,
                TextAttributes::from([
                    (inline_comment_key(THREAD), Any::True),
                    ("bold".into(), Any::True),
                ]),
                11,
            )
            .expect("anchor mark");
        {
            let snap = entry
                .try_session()
                .unwrap()
                .read_page_snapshot_arc()
                .expect("snapshot");
            entry.set_snapshot(snap);
        }
        entry.revision += 1;

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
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
                        let scope = AccountScope {
                            origin: "https://example.com".parse().expect("origin"),
                            user_id: "lin".into(),
                        };
                        let workspace_id = shell.state.store.active_workspace().id.clone();
                        let session = WorkspaceSession::new(
                            WORKSPACE,
                            "lin",
                            1,
                            HostKind::Native,
                            "demo",
                            "https://example.com",
                            TIME,
                        )
                        .expect("cloud session");
                        shell.cloud.active_scope = Some(scope.clone());
                        shell
                            .cloud
                            .access
                            .insert(scope.clone(), AccountAccess::Active);
                        shell.cloud.binding = Some(CloudBinding {
                            scope,
                            remote_id: WORKSPACE.into(),
                            shell_id: workspace_id,
                            session: Arc::new(Mutex::new(session)),
                            editor_updates: Default::default(),
                            doc_id: Some(DOC.into()),
                            collaborators: Vec::new(),
                            #[cfg(target_arch = "wasm32")]
                            web_root_revision: None,
                            #[cfg(target_arch = "wasm32")]
                            web_doc_revisions: Default::default(),
                        });
                        shell.attach_collab_ports(
                            DesktopCollabPorts {
                                comments: Some(Box::new(comments)),
                                notifications: Some(notifications),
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
        let window = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let shell = Self {
            app,
            handle,
            platform,
            window,
        };
        shell.frame();
        shell
    }

    pub(super) fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    pub(super) fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop shell"))
    }

    pub(super) fn has(&self, id: &str) -> bool {
        self.update(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    pub(super) fn hover(&self, id: &str) {
        let position = self.center(id);
        self.window
            .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }));
        self.frame();
    }

    pub(super) fn open_actions(&self, id: &str) {
        self.hover(&format!("desktop.comments.entry.{id}"));
        self.click(&format!("desktop.comments.actions.{id}"));
    }

    pub(super) fn scroll_comments(&self, delta_y: f32) {
        self.window
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position: self.center("desktop.comments"),
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(delta_y))),
                modifiers: Default::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        self.frame();
    }

    pub(super) fn press_key(&self, key: &str) {
        self.window
            .dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: ui::Keystroke {
                    key: key.into(),
                    ..Default::default()
                },
                is_held: false,
                prefer_character_input: false,
            }));
        self.frame();
    }

    fn center(&self, id: &str) -> ui::Point<ui::Pixels> {
        let bounds = self.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .unwrap_or_else(|| panic!("missing snapshot {id}"))
                .bounds
        });
        point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        )
    }

    pub(super) fn click(&self, id: &str) {
        self.window.simulate_click(self.center(id));
        self.frame();
    }

    fn save(&self, file: &str) {
        let Some(out) = std::env::var_os("AFFINE_DISCUSSION_SCREENSHOTS").map(PathBuf::from) else {
            return;
        };
        std::fs::create_dir_all(&out).expect("evidence directory");
        let image = self.update(|_, window, _| window.render_to_image().expect("render desktop"));
        assert_eq!(image.dimensions(), (1280, 800));
        image.save(out.join(file)).expect("save desktop evidence");
    }
}

#[test]
fn comment_toolbar_and_open_menu_fit_in_light_and_dark() {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let desktop = Desktop::open(theme);
        let from = |id| format!("desktop.comments.time.{id}");
        desktop.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let edge = |id| {
                let bounds = frame.elements[&from(id)].bounds;
                bounds.x + bounds.width
            };
            assert_eq!(edge(THREAD), edge("reply"), "{theme:?}");
        });
        desktop.hover("desktop.comments.thread.thread");
        desktop.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let bounds = |id: &str| frame.elements[id].bounds;
            let card = bounds("desktop.comments.thread.thread");
            let quote = bounds("desktop.comments.anchor.thread");
            let resolve = bounds("desktop.comments.resolve.thread");
            let more = bounds("desktop.comments.actions.thread");
            assert_eq!(quote.x + quote.width, card.x + card.width - 11.0);
            assert!(quote.x <= resolve.x, "{theme:?}");
            assert!(resolve.x + resolve.width <= more.x, "{theme:?}");
            assert!(more.x + more.width <= card.x + card.width, "{theme:?}");
            assert_eq!(resolve.y, more.y);
        });
        desktop.open_actions(THREAD);
        desktop.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let bounds = |id: &str| frame.elements[id].bounds;
            let menu = bounds("desktop.comments.action_menu.thread");
            let reply = bounds("desktop.comments.reply.thread");
            let copy = bounds("desktop.comments.copy_link.thread");
            let delete = bounds("desktop.comments.delete.thread");
            assert!(menu.x >= 0.0 && menu.x + menu.width <= 1280.0);
            assert!(reply.y < copy.y && copy.y < delete.y, "{theme:?}");
            assert!(
                delete.y + delete.height <= menu.y + menu.height,
                "{theme:?}"
            );
        });
    }
}

#[test]
fn cloud_comments_and_notifications_use_scoped_port_rows_and_actions() {
    for (theme, label) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let desktop = Desktop::open(theme);
        assert!(desktop.has("desktop.comments.thread.thread"));
        assert!(desktop.has("desktop.comments.entry.reply"));
        desktop.click("desktop.comments.anchor.thread");
        desktop.save(&format!("comments-{label}.png"));

        assert!(!desktop.has("desktop.comments.thread.resolved"));
        desktop.click("desktop.comments.filter");
        desktop.click("desktop.comments.filter.resolved");
        assert!(desktop.has("desktop.comments.thread.thread"));
        assert!(desktop.has("desktop.comments.thread.resolved"));
        desktop.click("desktop.comments.filter");
        desktop.click("desktop.comments.filter.resolved");
        assert!(!desktop.has("desktop.comments.thread.resolved"));

        desktop.click("desktop.notifications.trigger");
        assert!(desktop.has("desktop.notifications.entry.mention"));
        assert!(!desktop.has("desktop.notifications.entry.comment"));
        assert_eq!(
            desktop.update(|shell, _, _| shell.cloud.notifications.unread()),
            1
        );
        desktop.save(&format!("notifications-{label}.png"));
        if theme == ThemeMode::Dark {
            desktop.click("desktop.notifications.actions");
            desktop.click("desktop.notifications.read_all");
            assert!(!desktop.has("desktop.notifications.entry.mention"));
            assert!(!desktop.has("desktop.notifications.actions"));
        } else {
            desktop.click("desktop.notifications.entry.mention");
            assert!(!desktop.has("desktop.notifications"));
            desktop.update(|shell, _, _| {
                assert_eq!(shell.cloud.comments.focused.as_deref(), Some(THREAD));
            });
        }
        assert_eq!(
            desktop.update(|shell, _, _| shell.cloud.notifications.unread()),
            0
        );
    }
}

#[test]
fn clicking_comment_actions_over_the_quote_does_not_reveal_it() {
    for action in ["actions", "resolve"] {
        let gate = Gate::default();
        let desktop = Desktop::open_with(
            ThemeMode::Light,
            DiscussionPorts {
                hold: Some(gate.clone()),
                ..Default::default()
            },
            Box::new(DiscussionPorts::default()),
        );
        let quote = "desktop.comments.anchor.thread";
        let control = format!("desktop.comments.{action}.thread");
        desktop.hover(quote);
        desktop.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let quote = frame.elements[quote].bounds;
            let control = frame.elements[control.as_str()].bounds;
            let x = control.x + control.width / 2.0;
            let y = control.y + control.height / 2.0;
            assert!(x >= quote.x && x < quote.x + quote.width);
            assert!(y >= quote.y && y < quote.y + quote.height);
        });
        desktop.click(&control);
        assert!(desktop.update(|shell, _, _| shell.cloud.comments.focused.is_none()));
        if action == "actions" {
            assert!(desktop.has("desktop.comments.action_menu.thread"));
        } else {
            assert!(desktop.update(|shell, _, _| shell.cloud.comments.busy));
            gate.open();
            desktop.frame();
            assert!(!desktop.has("desktop.comments.thread.thread"));
        }
    }
}

#[test]
fn reply_permission_error_keeps_the_scoped_draft_and_clears_threads() {
    let desktop = Desktop::open(ThemeMode::Light);
    let draft = CommentDraftTarget::Reply(THREAD.into());
    desktop.update(|shell, _, cx| {
        shell.open_comment_composer(Composer::New(draft.clone()), cx);
        let (request, _) = shell
            .cloud
            .comments
            .session
            .request()
            .expect("discussion session");
        shell.set_comment_draft(&request, draft.clone(), "Keep this reply");
        shell.run_comment_action(CommentAction::Submit, None, cx);
    });
    desktop.frame();
    desktop.update(|shell, _, _| {
        let comments = &shell.cloud.comments;
        assert_eq!(comments.error.as_deref(), Some("permission revoked"));
        assert_eq!(
            comments.session.draft(&draft),
            Some(&json!("Keep this reply"))
        );
        assert!(comments.rows.threads.is_empty() && comments.composer.is_none());
        assert!(comments.focused.is_none() && comments.pending_delete.is_none());
    });
}

#[test]
fn submitted_comment_acknowledgement_survives_closing_the_panel_on_the_same_document() {
    let desktop = Desktop::open(ThemeMode::Light);
    desktop.update(|shell, _, cx| {
        let draft = CommentDraftTarget::Root;
        shell.open_comment_composer(Composer::New(draft.clone()), cx);
        let (request, _) = shell
            .cloud
            .comments
            .session
            .request()
            .expect("discussion session");
        shell.set_comment_draft(&request, draft, "Acknowledge this comment");
        shell.run_comment_action(CommentAction::Submit, None, cx);
        shell.state.inspector_tab = None;
        shell.sync_discussion_views(cx);
    });
    desktop.frame();
    desktop.update(|shell, _, _| {
        let comments = &shell.cloud.comments;
        assert!(
            comments
                .rows
                .threads
                .iter()
                .any(|thread| thread.entry.id == "new")
        );
        assert!(comments.session.draft(&CommentDraftTarget::Root).is_none());
    });
}

#[test]
fn switching_documents_preserves_comment_drafts_and_quote_anchors() {
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        DiscussionPorts::default(),
        Box::new(DiscussionPorts::default()),
    );
    desktop.update(|shell, window, cx| {
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .expect("document editor");
        editor.update(cx, |view, cx| {
            view.dispatch_overlay(
                OverlayEvent::SetSelection(Some(ActiveSelection {
                    block_id: "annotation".into(),
                    start_utf16: 0,
                    end_utf16: QUOTE.len(),
                })),
                window,
                cx,
            );
        });
    });
    desktop.frame();
    desktop.click("overlay.format_toolbar.comment");
    let (other, rev_before) = desktop.update(|shell, _, cx| {
        assert_eq!(shell.cloud.comments.quote(), Some(QUOTE));
        let (request, _) = shell.cloud.comments.session.request().expect("panel");
        shell.set_comment_draft(&request, CommentDraftTarget::Root, "Draft before switch");
        let rev = shell.cloud.comments.composer_revision;
        assert!(rev > 0);
        let other = shell
            .state
            .store
            .docs
            .iter()
            .find(|(id, entry)| id.as_str() != DOC && !entry.meta.trashed)
            .map(|(id, _)| id.clone())
            .expect("another document");
        shell.state.open_doc_in_active_pane(&other);
        cx.notify();
        (other, rev)
    });
    desktop.frame();
    desktop.update(|shell, _, cx| {
        assert_eq!(
            shell.cloud.comments.session.request().unwrap().1.doc_id,
            other
        );
        shell.state.open_doc_in_active_pane(DOC);
        cx.notify();
    });
    desktop.frame();
    desktop.update(|shell, _, cx| {
        shell.open_comment_composer(Composer::New(CommentDraftTarget::Root), cx);
        let comments = &shell.cloud.comments;
        assert_eq!(comments.composer_text(), "Draft before switch");
        assert_eq!(comments.quote(), Some(QUOTE));
        assert!(comments.composer_revision > rev_before);
    });
}
