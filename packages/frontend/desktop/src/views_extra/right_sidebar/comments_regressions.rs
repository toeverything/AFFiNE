use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
};

use affine_client::remote::{
    Comment, CommentChange, CommentDraftTarget, CommentEntry, Notification, NotificationKind,
    NotificationLevel, NotificationTarget, NotificationsPort, Page, PageQuery, RemoteFuture, Reply,
};
use affine_store::AccountScope;
use blocksuite_playground_doc::{
    comment::inline_comments,
    read::{BlockContent, BlockNode},
};
use playground::overlays::{ActiveSelection, OverlayEvent};
use serde_json::{Value, json};
use ui_tokens::ThemeMode;
use y_octo::TextDeltaOp;

use super::comments_tests::{
    DOC, Desktop, DiscussionPorts, Gate, QUOTE, THREAD, TIME, WORKSPACE, comment_entry, page,
};
use crate::{
    DesktopModal,
    cloud::{
        comments::{CommentAction, Composer},
        notifications::InboxAction,
    },
    split_view::DesktopRoute,
};

const PARAGRAPH_DELTA: &str = "/snapshot/blocks/children/0/children/0/props/text/delta";

/// A comment body as the `0.27.5` comment editor writes it.
fn body(delta: Value) -> Value {
    let text = |delta| json!({ "$blocksuite:internal:text$": true, "delta": delta });
    json!({
        "mode": "page",
        "preview": QUOTE,
        "snapshot": {
            "type": "page",
            "meta": { "id": "comment-doc", "title": "", "createDate": TIME, "tags": [] },
            "blocks": {
                "type": "block", "id": "page-root", "flavour": "affine:page", "version": 2,
                "props": { "title": text(json!([])) },
                "children": [{
                    "type": "block", "id": "note-1", "flavour": "affine:note", "version": 1,
                    "props": { "displayMode": "both" },
                    "children": [{
                        "type": "block", "id": "paragraph-1", "flavour": "affine:paragraph",
                        "version": 1, "props": { "type": "text", "text": text(delta) },
                        "children": []
                    }]
                }]
            }
        }
    })
}

/// An inbox of two pages. The second page waits for `hold`.
struct PagedInbox {
    first: Vec<Notification>,
    hold: Gate,
    reads: Rc<RefCell<Vec<String>>>,
}

fn notification(id: &str, kind: NotificationKind, target: NotificationTarget) -> Notification {
    Notification {
        id: id.into(),
        kind,
        level: NotificationLevel::Default,
        read: false,
        created_at_ms: TIME,
        updated_at_ms: TIME,
        target,
    }
}

impl NotificationsPort for PagedInbox {
    fn list_notifications<'a>(
        &'a mut self,
        _: &'a AccountScope,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>> {
        let first = query.after().is_none();
        let items = if first {
            self.first.clone()
        } else {
            vec![Notification {
                read: true,
                ..notification(
                    "older",
                    NotificationKind::Comment,
                    NotificationTarget::default(),
                )
            }]
        };
        let hold = self.hold.clone();
        Box::pin(async move {
            if !first {
                hold.wait().await;
            }
            Ok(Page {
                end_cursor: first.then(|| "first-page".into()),
                has_next_page: first,
                ..page(items)
            })
        })
    }

    fn read_notification<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        self.reads.borrow_mut().push(id.into());
        Box::pin(async { Ok(true) })
    }

    fn read_all_notifications<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, bool> {
        Box::pin(async { Ok(true) })
    }
}

fn open_with_inbox(first: Vec<Notification>) -> (Desktop, Gate, Rc<RefCell<Vec<String>>>) {
    let hold = Gate::default();
    let reads = Rc::default();
    let inbox = PagedInbox {
        first,
        hold: hold.clone(),
        reads: Rc::clone(&reads),
    };
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        DiscussionPorts::default(),
        Box::new(inbox),
    );
    (desktop, hold, reads)
}

/// The comment IDs and open states that mark the text of each block of a stored document.
fn comment_mark_states(desktop: &Desktop, doc: &str) -> Vec<(String, String, bool)> {
    fn visit(block: &BlockNode, marks: &mut Vec<(String, String, bool)>) {
        if let BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } =
            &block.content
        {
            for operation in &text.delta {
                if let TextDeltaOp::Insert {
                    format: Some(attrs),
                    ..
                } = operation
                {
                    for (id, open) in inline_comments(attrs) {
                        marks.push((block.id.clone(), id.to_owned(), open));
                    }
                }
            }
        }
        for child in &block.children {
            visit(child, marks);
        }
    }
    desktop.update(|shell, _, _| {
        let mut marks = Vec::new();
        let entry = shell.state.store.docs.get(doc).expect("stored document");
        if let Some(root) = &entry.snapshot().root {
            visit(root, &mut marks);
        }
        marks
    })
}

pub(super) fn comment_marks(desktop: &Desktop, doc: &str) -> Vec<(String, String)> {
    comment_mark_states(desktop, doc)
        .into_iter()
        .map(|(block, id, _)| (block, id))
        .collect()
}

#[test]
fn editing_a_comment_keeps_a_plain_body_and_never_rewrites_a_rich_body() {
    let plain = body(json!([{ "insert": "Ship " }, { "insert": "it" }]));
    let rich = body(json!([{ "insert": "See " }, { "insert": "guide",
        "attributes": { "bold": true, "link": "https://example.org/guide" } }]));
    let thread = |id: &str, content: &Value| Comment {
        entry: {
            let mut entry = comment_entry(id, "lin", "Lin Zhao", "", None);
            entry.content = content.clone();
            entry
        },
        resolved: false,
        replies: Vec::new(),
    };
    let comments = DiscussionPorts {
        threads: Some(vec![thread("plain", &plain), thread("rich", &rich)]),
        ..Default::default()
    };
    let edits = Rc::clone(&comments.edits);
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        comments,
        Box::new(DiscussionPorts::default()),
    );
    desktop.open_actions("plain");
    assert!(desktop.has("desktop.comments.edit.plain"));
    desktop.press_key("escape");
    assert!(!desktop.has("desktop.comments.edit.plain"));
    desktop.open_actions("rich");
    assert!(!desktop.has("desktop.comments.edit.rich"));
    assert!(desktop.has("desktop.comments.delete.rich"));

    let edit = |id: &str, original: &Value| Composer::Edit {
        id: id.into(),
        parent: None,
        original: original.clone(),
    };
    desktop.update(|shell, _, cx| {
        // The state machine refuses a rich body that reaches it without the button.
        shell.open_comment_composer(edit("rich", &rich), cx);
        assert!(shell.cloud.comments.composer.is_none());
        shell.cloud.comments.composer = Some(edit("rich", &rich));
        shell.run_comment_action(CommentAction::Submit, Some("See guide".into()), cx);
        assert!(!shell.cloud.comments.busy);
        shell.cloud.comments.composer = None;

        shell.open_comment_composer(edit("plain", &plain), cx);
        assert_eq!(shell.cloud.comments.composer_text(), "Ship it");
        shell.run_comment_action(CommentAction::Submit, Some("Ship it today".into()), cx);
    });
    desktop.frame();

    // The block IDs, the quote, and the mode stay. Only the text changes.
    let mut expected = plain.clone();
    if let Some(delta) = expected.pointer_mut(PARAGRAPH_DELTA) {
        *delta = json!([{ "insert": "Ship it today" }]);
    }
    assert_eq!(*edits.borrow(), [("plain".to_owned(), expected.clone())]);
    desktop.update(|shell, _, _| {
        let comments = &shell.cloud.comments;
        assert!(comments.composer.is_none());
        let threads = &comments.rows.threads;
        let content = |id: &str| {
            threads
                .iter()
                .find(|thread| thread.entry.id == id)
                .map(|thread| thread.entry.content.clone())
        };
        assert_eq!(content("plain"), Some(expected));
        assert_eq!(content("rich"), Some(rich));
    });
}

#[test]
fn a_comment_created_before_switching_documents_anchors_in_its_own_document() {
    let hold = Gate::default();
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        DiscussionPorts {
            hold: Some(hold.clone()),
            ..Default::default()
        },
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
    let other = desktop.update(|shell, _, cx| {
        assert_eq!(shell.cloud.comments.quote(), Some(QUOTE));
        let (request, _) = shell.cloud.comments.session.request().expect("panel");
        shell.set_comment_draft(&request, CommentDraftTarget::Root, "Say when");
        shell.run_comment_action(CommentAction::Submit, None, cx);
        assert!(shell.cloud.comments.busy);

        let other = shell
            .state
            .store
            .docs
            .iter()
            .find(|(id, entry)| id.as_str() != DOC && !entry.meta.trashed)
            .map(|(id, _)| id.clone())
            .expect("another document");
        assert_ne!(other, DOC);
        shell.state.open_doc_in_active_pane(&other);
        cx.notify();
        other
    });
    desktop.frame();
    let before = comment_marks(&desktop, DOC);
    assert!(!before.iter().any(|(_, id)| id == "new"));
    let other_before = comment_marks(&desktop, &other);

    hold.open();
    desktop.frame();
    desktop.update(|shell, _, _| {
        let (_, target) = shell.cloud.comments.session.request().expect("panel");
        assert_eq!(target.doc_id, other);
    });
    let marks = comment_marks(&desktop, DOC);
    assert!(marks.contains(&("annotation".to_owned(), "new".to_owned())));
    assert!(marks.contains(&("annotation".to_owned(), THREAD.to_owned())));
    assert_eq!(comment_marks(&desktop, &other), other_before);

    // The sent draft and its selection do not come back with the document.
    desktop.update(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(DOC);
        cx.notify();
    });
    desktop.frame();
    desktop.update(|shell, _, _| {
        let comments = &shell.cloud.comments;
        assert!(comments.session.draft(&CommentDraftTarget::Root).is_none());
        assert!(comments.quote().is_none());
    });
}

#[test]
fn opening_an_unread_notification_while_a_page_loads_marks_it_read_after_the_page() {
    let (desktop, hold, reads) = open_with_inbox(vec![notification(
        "mention",
        NotificationKind::CommentMention,
        NotificationTarget {
            workspace_id: Some(WORKSPACE.into()),
            doc_id: Some(DOC.into()),
            comment_id: Some(THREAD.into()),
            ..Default::default()
        },
    )]);
    desktop.update(|shell, _, cx| {
        assert!(shell.cloud.notifications.has_more());
        shell.run_inbox_action(InboxAction::List, cx);
        assert!(shell.cloud.notifications.busy);
        shell.cloud.comments.focused = None;
        shell.open_notification("mention", cx);
        assert_eq!(shell.cloud.comments.focused.as_deref(), Some(THREAD));
    });
    desktop.frame();
    assert!(reads.borrow().is_empty());

    hold.open();
    desktop.frame();
    assert_eq!(*reads.borrow(), ["mention"]);
    desktop.update(|shell, _, _| {
        let inbox = &shell.cloud.notifications;
        assert_eq!(inbox.unread(), 0);
        assert_eq!(inbox.entries.len(), 2);
        assert!(!inbox.busy);
    });
}

#[test]
fn invitation_notifications_open_their_workspace_page_and_mark_them_read() {
    let by_id = NotificationTarget {
        workspace_id: Some(WORKSPACE.into()),
        ..Default::default()
    };
    let named = NotificationTarget {
        workspace_id: Some(WORKSPACE.into()),
        workspace_name: Some("Design".into()),
        ..Default::default()
    };
    for (kind, target, members) in [
        (NotificationKind::InvitationAccepted, &by_id, true),
        (NotificationKind::InvitationReviewRequest, &named, true),
        (NotificationKind::InvitationBlocked, &by_id, true),
        (NotificationKind::InvitationReviewApproved, &named, false),
    ] {
        let label = format!("{kind:?}");
        let (desktop, _, reads) =
            open_with_inbox(vec![notification("invite", kind, target.clone())]);
        desktop.click("desktop.notifications.trigger");
        desktop.click("desktop.notifications.entry.invite");
        assert_eq!(*reads.borrow(), ["invite"], "{label}");
        assert!(!desktop.has("desktop.notifications"), "{label}");
        desktop.update(|shell, _, _| {
            assert_eq!(shell.cloud.notifications.unread(), 0, "{label}");
            if members {
                assert_eq!(shell.state.modal, Some(DesktopModal::Settings), "{label}");
            } else {
                assert_eq!(shell.state.modal, None, "{label}");
                assert_eq!(
                    *shell.state.split.active().active_route(),
                    DesktopRoute::AllDocs,
                    "{label}"
                );
            }
        });
        assert_eq!(
            desktop.has("desktop.settings.members.summary"),
            members,
            "{label}"
        );
    }
}

#[test]
fn saving_an_edit_after_another_device_changed_the_body_sends_nothing() {
    let plain = body(json!([{ "insert": "Ship it" }]));
    let rich = body(json!([{ "insert": "Ship it", "attributes": { "bold": true } }]));
    let entry = |id: &str| {
        let mut entry = comment_entry(id, "lin", "Lin Zhao", "", None);
        entry.content = plain.clone();
        entry
    };
    let changed = |id: &str| CommentEntry {
        content: rich.clone(),
        updated_at_ms: TIME,
        ..entry(id)
    };
    let reply_change = CommentChange::UpdateReply(Reply {
        entry: changed("answer"),
        comment_id: "plain".into(),
    });
    let root_change = CommentChange::UpdateComment {
        entry: changed("plain"),
        resolved: false,
    };
    for (id, parent, change) in [
        ("plain", None, root_change),
        ("answer", Some("plain"), reply_change),
    ] {
        let comments = DiscussionPorts {
            threads: Some(vec![Comment {
                entry: entry("plain"),
                resolved: false,
                replies: vec![Reply {
                    entry: entry("answer"),
                    comment_id: "plain".into(),
                }],
            }]),
            ..Default::default()
        };
        let (edits, changes) = (Rc::clone(&comments.edits), Rc::clone(&comments.changes));
        let desktop = Desktop::open_with(
            ThemeMode::Light,
            comments,
            Box::new(DiscussionPorts::default()),
        );
        let composer = Composer::Edit {
            id: id.into(),
            parent: parent.map(str::to_owned),
            original: plain.clone(),
        };
        desktop.update(|shell, _, cx| {
            shell.open_comment_composer(composer.clone(), cx);
            changes.borrow_mut().push(change);
            shell.run_comment_action(CommentAction::Sync, None, cx);
        });
        desktop.frame();
        desktop.update(|shell, _, cx| {
            let thread = &shell.cloud.comments.rows.threads[0];
            let current = match parent {
                Some(_) => &thread.replies[0].entry.content,
                None => &thread.entry.content,
            };
            assert_eq!(*current, rich, "{id}");
            shell.run_comment_action(CommentAction::Submit, Some("Ship it today".into()), cx);
            let comments = &shell.cloud.comments;
            assert!(!comments.busy, "{id}");
            assert!(comments.error.is_some(), "{id}");
            assert!(comments.composer.as_ref() == Some(&composer), "{id}");
        });
        desktop.frame();
        assert!(edits.borrow().is_empty(), "{id}");
    }
}

#[test]
fn resolving_or_deleting_a_comment_syncs_document_marks_when_locked_or_switched() {
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        DiscussionPorts::default(),
        Box::new(DiscussionPorts::default()),
    );
    desktop.update(|shell, _, cx| {
        let pane = shell.state.split.active();
        assert!(shell.toggle_pane_lock(pane.id, pane.active_tab().id, DOC));
        cx.notify();
    });
    desktop.frame();
    assert!(comment_mark_states(&desktop, DOC).contains(&(
        "annotation".into(),
        THREAD.into(),
        true
    )));

    desktop.hover("desktop.comments.thread.thread");
    desktop.click("desktop.comments.resolve.thread");
    assert!(comment_mark_states(&desktop, DOC).contains(&(
        "annotation".into(),
        THREAD.into(),
        false
    )));

    assert!(!desktop.has("desktop.comments.resolve.thread"));
    desktop.click("desktop.comments.filter");
    desktop.click("desktop.comments.filter.resolved");
    desktop.hover("desktop.comments.thread.thread");
    desktop.click("desktop.comments.resolve.thread");
    assert!(comment_mark_states(&desktop, DOC).contains(&(
        "annotation".into(),
        THREAD.into(),
        true
    )));

    desktop.open_actions("thread");
    desktop.click("desktop.comments.delete.thread");
    desktop.click("desktop.comments.delete.confirm.thread");
    assert!(
        !comment_marks(&desktop, DOC)
            .iter()
            .any(|(_, id)| id == THREAD)
    );

    for delete in [false, true] {
        let hold = Gate::default();
        let desktop = Desktop::open_with(
            ThemeMode::Light,
            DiscussionPorts {
                hold: Some(hold.clone()),
                ..Default::default()
            },
            Box::new(DiscussionPorts::default()),
        );
        let other = desktop.update(|shell, _, cx| {
            let action = if delete {
                CommentAction::Delete {
                    id: THREAD.into(),
                    parent: None,
                }
            } else {
                CommentAction::Resolve(THREAD.into(), true)
            };
            shell.run_comment_action(action, None, cx);
            assert!(shell.cloud.comments.busy);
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
            other
        });
        desktop.frame();
        let other_before = comment_marks(&desktop, &other);
        assert!(comment_mark_states(&desktop, DOC).contains(&(
            "annotation".into(),
            THREAD.into(),
            true
        )));

        hold.open();
        desktop.frame();
        let marks = comment_mark_states(&desktop, DOC);
        if delete {
            assert!(!marks.iter().any(|(_, id, _)| id == THREAD));
        } else {
            assert!(marks.contains(&("annotation".into(), THREAD.into(), false)));
        }
        assert_eq!(comment_marks(&desktop, &other), other_before);
    }
}

#[test]
fn deleting_a_comment_or_reply_requires_inline_confirmation_and_cancels_on_cancel_or_escape() {
    let ports = DiscussionPorts {
        threads: Some(vec![Comment {
            entry: comment_entry(THREAD, "lin", "Lin Zhao", "Root comment", Some(QUOTE)),
            resolved: false,
            replies: vec![Reply {
                entry: comment_entry("lin-reply", "lin", "Lin Zhao", "Own reply", None),
                comment_id: THREAD.into(),
            }],
        }]),
        ..Default::default()
    };
    let deleted = Rc::clone(&ports.deleted);
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        ports,
        Box::new(DiscussionPorts::default()),
    );

    for id in ["lin-reply", THREAD] {
        let delete_btn = format!("desktop.comments.delete.{id}");
        let bar = format!("desktop.comments.delete.bar.{id}");
        let cancel_btn = format!("desktop.comments.delete.cancel.{id}");
        let confirm_btn = format!("desktop.comments.delete.confirm.{id}");
        let count_before = deleted.borrow().len();

        desktop.open_actions(id);
        desktop.click(&delete_btn);
        assert!(desktop.has(&bar), "{id}");
        assert!(desktop.has(&confirm_btn), "{id}");
        assert!(desktop.has(&cancel_btn), "{id}");
        assert_eq!(deleted.borrow().len(), count_before, "{id}");

        desktop.click(&cancel_btn);
        assert!(!desktop.has(&bar), "{id}");
        assert!(!desktop.has(&delete_btn), "{id}");
        assert_eq!(deleted.borrow().len(), count_before, "{id}");

        desktop.open_actions(id);
        desktop.click(&delete_btn);
        assert!(desktop.has(&bar), "{id}");
        desktop.press_key("escape");
        assert!(!desktop.has(&bar), "{id}");
        assert!(!desktop.has(&delete_btn), "{id}");
        assert_eq!(deleted.borrow().len(), count_before, "{id}");

        desktop.open_actions(id);
        desktop.click(&delete_btn);
        desktop.click(&confirm_btn);
        assert!(!desktop.has(&bar), "{id}");
        assert_eq!(deleted.borrow().len(), count_before + 1, "{id}");
        assert_eq!(deleted.borrow().last().unwrap().0, id);
        assert!(
            !desktop.has(&format!("desktop.comments.entry.{id}")),
            "{id}"
        );
    }
}

struct RefreshInbox {
    pages: Rc<RefCell<VecDeque<Vec<Notification>>>>,
    calls: Rc<RefCell<usize>>,
}

impl NotificationsPort for RefreshInbox {
    fn list_notifications<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>> {
        *self.calls.borrow_mut() += 1;
        let items = self.pages.borrow_mut().pop_front().unwrap_or_default();
        Box::pin(async move { Ok(page(items)) })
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

#[test]
fn notification_badge_refreshes_silently_every_60s_and_notifies_only_on_change() {
    let initial = vec![notification(
        "n1",
        NotificationKind::CommentMention,
        NotificationTarget {
            workspace_id: Some(WORKSPACE.into()),
            doc_id: Some(DOC.into()),
            ..Default::default()
        },
    )];
    let updated = vec![
        notification(
            "n2",
            NotificationKind::Mention,
            NotificationTarget {
                workspace_id: Some(WORKSPACE.into()),
                doc_id: Some(DOC.into()),
                ..Default::default()
            },
        ),
        initial[0].clone(),
    ];
    let pages = Rc::new(RefCell::new(VecDeque::from([
        initial.clone(),
        initial.clone(),
        initial.clone(),
        initial,
        updated,
    ])));
    let calls = Rc::new(RefCell::new(0));
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        DiscussionPorts::default(),
        Box::new(RefreshInbox {
            pages,
            calls: Rc::clone(&calls),
        }),
    );
    let notifies = Rc::new(Cell::new(0usize));
    let count = Rc::clone(&notifies);
    let shell_entity = desktop.update(|_, _, cx| cx.entity());
    desktop.app.update(|cx| {
        cx.observe(&shell_entity, move |_, _| {
            count.set(count.get() + 1);
        })
        .detach();
    });
    assert_eq!(*calls.borrow(), 1);
    assert_eq!(
        desktop.update(|shell, _, _| shell.cloud.notifications.unread()),
        1
    );
    desktop.update(|shell, _, cx| {
        shell.state.inspector_tab = None;
        shell.sync_discussion_views(cx);
    });
    desktop.frame();

    notifies.set(0);
    desktop.platform.advance_clock(Duration::from_secs(59));
    desktop.frame();
    assert_eq!(*calls.borrow(), 1);
    assert_eq!(notifies.get(), 0);

    desktop.platform.advance_clock(Duration::from_secs(1));
    desktop.frame();
    assert_eq!(*calls.borrow(), 2);
    assert_eq!(
        desktop.update(|shell, _, _| shell.cloud.notifications.unread()),
        1
    );
    assert_eq!(notifies.get(), 0);

    desktop.click("desktop.notifications.trigger");
    assert!(desktop.has("desktop.notifications"));
    assert_eq!(*calls.borrow(), 3);
    notifies.set(0);
    desktop.platform.advance_clock(Duration::from_secs(60));
    desktop.frame();
    assert_eq!(*calls.borrow(), 4);
    assert!(notifies.get() > 0);
    assert!(desktop.update(|shell, _, _| !shell.cloud.notifications.busy));

    desktop.update(|shell, _, cx| shell.toggle_notifications(cx));
    desktop.frame();
    assert!(!desktop.has("desktop.notifications"));
    notifies.set(0);
    desktop.platform.advance_clock(Duration::from_secs(60));
    desktop.frame();
    assert_eq!(*calls.borrow(), 5);
    assert_eq!(
        desktop.update(|shell, _, _| shell.cloud.notifications.unread()),
        2
    );
    assert!(notifies.get() > 0);
}
