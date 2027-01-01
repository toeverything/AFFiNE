use std::{cell::RefCell, rc::Rc};

use affine_client::remote::{
    Comment, CommentChangePage, CommentDocMode, CommentDraftTarget, CommentEntry, CommentTarget,
    CommentsPort, CreateCommentInput, CreateReplyInput, DocCommentPermissions, Page, PageQuery,
    RemoteError, RemoteFuture, Reply,
};
use affine_store::AccountScope;
use playground::overlays::{ActiveSelection, OverlayEvent};
use serde_json::Value;
use ui_tokens::ThemeMode;

use super::comments_tests::{DOC, Desktop, DiscussionPorts, QUOTE, THREAD, comment_entry};
use crate::{
    DocInspectorTab,
    cloud::comments::{CommentAction, Composer},
};

struct PermissionsPorts {
    inner: DiscussionPorts,
    permissions: Rc<RefCell<Result<Option<DocCommentPermissions>, RemoteError>>>,
    perm_calls: Rc<RefCell<usize>>,
    list_calls: Rc<RefCell<usize>>,
    sync_err: Rc<RefCell<Option<RemoteError>>>,
    create_err: Rc<RefCell<Option<RemoteError>>>,
    deleted: Rc<RefCell<Vec<(String, Option<String>)>>>,
    created: Rc<RefCell<Vec<String>>>,
}

impl PermissionsPorts {
    fn new(
        inner: DiscussionPorts,
        permissions: Rc<RefCell<Result<Option<DocCommentPermissions>, RemoteError>>>,
    ) -> Self {
        Self {
            inner,
            permissions,
            perm_calls: Rc::new(RefCell::new(0)),
            list_calls: Rc::new(RefCell::new(0)),
            sync_err: Rc::new(RefCell::new(None)),
            create_err: Rc::new(RefCell::new(None)),
            deleted: Rc::new(RefCell::new(Vec::new())),
            created: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

impl CommentsPort for PermissionsPorts {
    fn comment_permissions<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
    ) -> RemoteFuture<'a, Option<DocCommentPermissions>> {
        *self.perm_calls.borrow_mut() += 1;
        let result = self.permissions.borrow().clone();
        Box::pin(async move { result })
    }

    fn list_comments<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
        page: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Comment>> {
        *self.list_calls.borrow_mut() += 1;
        self.inner.list_comments(scope, target, page)
    }

    fn list_comment_changes<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
        page: &'a PageQuery,
    ) -> RemoteFuture<'a, CommentChangePage> {
        if let Some(err) = self.sync_err.borrow_mut().take() {
            return Box::pin(async move { Err(err) });
        }
        self.inner.list_comment_changes(scope, target, page)
    }

    fn create_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a CreateCommentInput,
    ) -> RemoteFuture<'a, Comment> {
        self.created.borrow_mut().push(input.doc_id.clone());
        if let Some(err) = self.create_err.borrow_mut().take() {
            return Box::pin(async move { Err(err) });
        }
        self.inner.create_comment(scope, input)
    }

    fn update_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        self.inner.update_comment(scope, id, content)
    }

    fn delete_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        self.deleted.borrow_mut().push((id.into(), None));
        Box::pin(async { Ok(true) })
    }

    fn resolve_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        resolved: bool,
    ) -> RemoteFuture<'a, bool> {
        self.inner.resolve_comment(scope, id, resolved)
    }

    fn create_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a CreateReplyInput,
    ) -> RemoteFuture<'a, Reply> {
        self.inner.create_reply(scope, input)
    }

    fn update_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        self.inner.update_reply(scope, id, content)
    }

    fn delete_reply<'a>(&'a mut self, _: &'a AccountScope, id: &'a str) -> RemoteFuture<'a, bool> {
        self.deleted
            .borrow_mut()
            .push((id.into(), Some("reply".into())));
        Box::pin(async { Ok(true) })
    }
}

#[test]
fn desktop_comment_permissions_matrix_gates_moderator_commenter_viewer_and_trashed_guards() {
    let make_entry = |id: &str, user: &str, author: &str, text: &str| CommentEntry {
        content: affine_client::remote::comment_body(text, None, CommentDocMode::Page),
        ..comment_entry(id, user, author, text, None)
    };
    let make_threads = || {
        vec![
            Comment {
                entry: make_entry("own-root", "lin", "Lin Zhao", "Own note"),
                resolved: false,
                replies: vec![Reply {
                    entry: make_entry("other-reply", "sam", "Sam Chen", "Sam reply"),
                    comment_id: "own-root".into(),
                }],
            },
            Comment {
                entry: make_entry("other-root", "sam", "Sam Chen", "Other note"),
                resolved: false,
                replies: Vec::new(),
            },
        ]
    };

    let cases = [
        (
            "moderator",
            DocCommentPermissions::ALL,
            false,
            true,  // can_create (composer + reply)
            true,  // resolve
            true,  // edit own
            false, // edit other
            true,  // delete own
            true,  // delete other root & reply
        ),
        (
            "commenter-only",
            DocCommentPermissions {
                can_read: true,
                can_create: true,
                can_moderate: false,
                can_update_doc: false,
            },
            false,
            true,
            false,
            true,
            false,
            true,
            false,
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
        ),
    ];

    for (
        label,
        perms,
        trashed,
        expect_create,
        expect_resolve,
        expect_edit_own,
        expect_edit_other,
        expect_delete_own,
        expect_delete_other,
    ) in cases
    {
        let deleted = Rc::new(RefCell::new(Vec::new()));
        let desktop = Desktop::open_with(
            ThemeMode::Light,
            PermissionsPorts {
                deleted: deleted.clone(),
                ..PermissionsPorts::new(
                    DiscussionPorts {
                        threads: Some(make_threads()),
                        ..Default::default()
                    },
                    Rc::new(RefCell::new(Ok(Some(perms)))),
                )
            },
            Box::new(DiscussionPorts::default()),
        );
        if trashed {
            desktop.update(|shell, _, cx| {
                shell
                    .state
                    .store
                    .docs
                    .get_mut(DOC)
                    .expect("doc")
                    .meta
                    .trashed = true;
                cx.notify();
            });
            desktop.frame();
        }
        assert_eq!(
            desktop.update(|shell, _, _| shell.comments_writable(DOC)),
            expect_create,
            "{label}: comments_writable"
        );
        desktop.hover("desktop.comments.entry.other-root");
        assert_eq!(
            desktop.has("desktop.comments.resolve.other-root"),
            expect_resolve,
            "{label}: resolve button"
        );

        // Own root menu.
        desktop.open_actions("own-root");
        assert_eq!(
            desktop.has("desktop.comments.reply.own-root"),
            expect_create,
            "{label}: reply own"
        );
        assert_eq!(
            desktop.has("desktop.comments.edit.own-root"),
            expect_edit_own,
            "{label}: edit own"
        );
        assert_eq!(
            desktop.has("desktop.comments.delete.own-root"),
            expect_delete_own,
            "{label}: delete own"
        );
        desktop.press_key("escape");

        // Other root menu.
        desktop.open_actions("other-root");
        assert_eq!(
            desktop.has("desktop.comments.edit.other-root"),
            expect_edit_other,
            "{label}: edit other"
        );
        assert_eq!(
            desktop.has("desktop.comments.delete.other-root"),
            expect_delete_other,
            "{label}: delete other root"
        );
        if expect_delete_other {
            desktop.click("desktop.comments.delete.other-root");
            desktop.click("desktop.comments.delete.confirm.other-root");
            assert_eq!(
                deleted.borrow().as_slice(),
                &[("other-root".into(), None)],
                "{label}: moderator deletes other root"
            );
            // Moderator can also delete other user's reply.
            desktop.open_actions("other-reply");
            assert!(
                desktop.has("desktop.comments.delete.other-reply"),
                "{label}: delete other reply"
            );
            desktop.click("desktop.comments.delete.other-reply");
            desktop.click("desktop.comments.delete.confirm.other-reply");
            assert_eq!(
                deleted.borrow().as_slice(),
                &[
                    ("other-root".into(), None),
                    ("other-reply".into(), Some("reply".into())),
                ],
                "{label}: moderator deletes other reply"
            );
        } else {
            desktop.press_key("escape");
        }
    }
}

#[test]
fn desktop_comment_permissions_fail_closed_on_error_and_reopen_revocation() {
    for (label, err) in [
        ("protocol error", RemoteError::Protocol("bad".into())),
        ("transport error", RemoteError::TransientNetwork),
    ] {
        let perm_calls = Rc::new(RefCell::new(0));
        let desktop = Desktop::open_with(
            ThemeMode::Light,
            PermissionsPorts {
                perm_calls: perm_calls.clone(),
                ..PermissionsPorts::new(DiscussionPorts::default(), Rc::new(RefCell::new(Err(err))))
            },
            Box::new(DiscussionPorts::default()),
        );
        assert!(
            !desktop.update(|shell, _, _| shell.comments_writable(DOC)),
            "{label}: must fail closed even on locally editable doc"
        );
        assert_eq!(
            desktop.update(|shell, _, _| shell.comment_permissions(DOC)),
            DocCommentPermissions::NONE,
            "{label}: permissions must be NONE"
        );
        // Steady frames after a permission fetch failure must not spin-retry during render.
        let calls_after_fail = *perm_calls.borrow();
        for _ in 0..4 {
            desktop.frame();
        }
        assert_eq!(
            *perm_calls.borrow(),
            calls_after_fail,
            "{label}: Failed state must not retry comment_permissions during render"
        );
    }

    // Reopen on the same document refreshes permissions and clears rows/composer/pending_delete
    // while keeping isolated drafts when the server denies read access, and later recovery reloads.
    let perms = Rc::new(RefCell::new(Ok(Some(DocCommentPermissions::ALL))));
    let perm_calls = Rc::new(RefCell::new(0));
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        PermissionsPorts {
            perm_calls: perm_calls.clone(),
            ..PermissionsPorts::new(DiscussionPorts::default(), perms.clone())
        },
        Box::new(DiscussionPorts::default()),
    );
    desktop.update(|shell, _, cx| {
        assert!(!shell.cloud.comments.rows.threads.is_empty());
        let (req, _) = shell.cloud.comments.session.request().expect("session");
        shell.set_comment_draft(&req, CommentDraftTarget::Root, "Keep isolated draft");
        shell.open_comment_composer(Composer::New(CommentDraftTarget::Root), cx);
        shell.cloud.comments.pending_delete = Some((THREAD.into(), None));
        // Close the comments panel so reopening forces a permission refresh.
        shell.state.inspector_tab = None;
        shell.sync_comments_context(cx);
    });
    let calls_at_close = *perm_calls.borrow();
    for _ in 0..4 {
        desktop.frame();
    }
    assert_eq!(
        *perm_calls.borrow(),
        calls_at_close,
        "closing comments panel must not trigger steady-frame comment_permissions loops"
    );

    // Server revokes comment read/write permissions before reopen.
    *perms.borrow_mut() = Ok(Some(DocCommentPermissions::NONE));
    desktop.update(|shell, _, cx| {
        shell.state.inspector_tab = Some(DocInspectorTab::Comments);
        shell.sync_comments_context(cx);
    });
    desktop.frame();
    assert_eq!(
        *perm_calls.borrow(),
        calls_at_close + 1,
        "reopening comments panel must refresh permissions exactly once"
    );

    desktop.update(|shell, _, _| {
        let comments = &shell.cloud.comments;
        assert!(
            comments.rows.threads.is_empty(),
            "revoked read must clear displayed rows"
        );
        assert!(
            comments.composer.is_none(),
            "revoked read must clear active root composer"
        );
        assert!(
            comments.pending_delete.is_none(),
            "revoked read must clear pending delete"
        );
        assert_eq!(
            comments
                .session
                .draft(&CommentDraftTarget::Root)
                .and_then(|v| v.as_str()),
            Some("Keep isolated draft"),
            "isolated draft must survive read denial"
        );
    });

    // Server restores comment permissions; closing and reopening reloads all threads via List.
    desktop.update(|shell, _, cx| {
        shell.state.inspector_tab = None;
        shell.sync_comments_context(cx);
    });
    desktop.frame();
    *perms.borrow_mut() = Ok(Some(DocCommentPermissions::ALL));
    desktop.update(|shell, _, cx| {
        shell.state.inspector_tab = Some(DocInspectorTab::Comments);
        shell.sync_comments_context(cx);
    });
    desktop.frame();
    desktop.update(|shell, _, _| {
        assert!(
            !shell.cloud.comments.rows.threads.is_empty(),
            "restored read permissions must reload threads on reopen"
        );
    });
}

#[test]
fn desktop_split_view_comment_permissions_cache_avoids_ping_pong() {
    let perm_calls = Rc::new(RefCell::new(0));
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        PermissionsPorts {
            perm_calls: perm_calls.clone(),
            ..PermissionsPorts::new(
                DiscussionPorts::default(),
                Rc::new(RefCell::new(Ok(Some(DocCommentPermissions::ALL)))),
            )
        },
        Box::new(DiscussionPorts::default()),
    );
    desktop.update(|shell, _, cx| {
        shell.state.inspector_tab = None;
        let other = shell
            .state
            .store
            .docs
            .iter()
            .find(|(id, entry)| id.as_str() != DOC && !entry.meta.trashed)
            .map(|(id, _)| id.clone())
            .expect("second document");
        let ws_scope = shell.state.current_scope();
        assert!(shell.state.split.split_active_doc_opposite_mode(ws_scope));
        shell.state.open_doc_in_active_pane(&other);
        shell.sync_comments_context(cx);
        cx.notify();
    });
    desktop.frame();
    let calls_settled = *perm_calls.borrow();
    assert_eq!(
        calls_settled, 2,
        "each split-view document should fetch comment_permissions once"
    );
    for _ in 0..5 {
        desktop.frame();
    }
    assert_eq!(
        *perm_calls.borrow(),
        calls_settled,
        "steady split-view frames must not ping-pong comment_permissions"
    );
}

#[test]
fn desktop_readonly_commenter_can_start_selection_comment_without_writing_doc_marks() {
    let created = Rc::new(RefCell::new(Vec::new()));
    let commenter = DocCommentPermissions {
        can_read: true,
        can_create: true,
        can_moderate: false,
        can_update_doc: false,
    };
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        PermissionsPorts {
            created: created.clone(),
            ..PermissionsPorts::new(
                DiscussionPorts::default(),
                Rc::new(RefCell::new(Ok(Some(commenter)))),
            )
        },
        Box::new(DiscussionPorts::default()),
    );
    // Close the panel and make the document read-only (page_readonly + Doc_Update = false).
    desktop.update(|shell, _, cx| {
        shell.state.inspector_tab = None;
        let pane = shell.state.split.active();
        let (pane_id, tab_id) = (pane.id, pane.active_tab().id);
        assert!(shell.toggle_pane_lock(pane_id, tab_id, DOC));
        shell.sync_comments_context(cx);
        shell.sync_editors(cx);
        cx.notify();
    });
    desktop.frame();
    let marks_before = super::comments_regressions::comment_marks(&desktop, DOC);

    // Trigger comment creation from an editor text selection on the read-only page.
    let editor = desktop.update(|shell, window, cx| {
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .expect("editor");
        editor.update(cx, |view, cx| {
            assert!(view.page_readonly(), "page must be readonly");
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
        editor
    });
    let any_window: ui::AnyWindowHandle = desktop.handle.into();
    desktop.app.update(|cx| {
        any_window
            .update(cx, |_, window, cx| {
                editor.update(cx, |view, cx| {
                    view.dispatch_overlay(OverlayEvent::CreateComment, window, cx);
                });
            })
            .expect("dispatch CreateComment");
    });
    desktop.frame();

    desktop.update(|shell, _, cx| {
        assert_eq!(shell.state.inspector_tab, Some(DocInspectorTab::Comments));
        assert_eq!(shell.cloud.comments.quote(), Some(QUOTE));
        let (req, _) = shell.cloud.comments.session.request().expect("session");
        shell.set_comment_draft(&req, CommentDraftTarget::Root, "Readonly commenter note");
        shell.run_comment_action(CommentAction::Submit, None, cx);
    });
    desktop.frame();

    assert_eq!(created.borrow().as_slice(), &[DOC.to_owned()]);
    let marks_after = super::comments_regressions::comment_marks(&desktop, DOC);
    assert_eq!(
        marks_after, marks_before,
        "commenter-only must not write inline CRDT comment marks into a read-only doc"
    );
}

#[test]
fn desktop_read_denied_with_focused_comment_stops_list_loop_and_hides_has_more() {
    let perms = Rc::new(RefCell::new(Ok(Some(DocCommentPermissions::NONE))));
    let list_calls = Rc::new(RefCell::new(0));
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        PermissionsPorts {
            list_calls: list_calls.clone(),
            ..PermissionsPorts::new(DiscussionPorts::default(), perms)
        },
        Box::new(DiscussionPorts::default()),
    );
    desktop.update(|shell, _, cx| {
        shell.focus_comment(DOC, "missing-thread".into(), cx);
    });
    desktop.frame();
    let lists_after_denial = *list_calls.borrow();
    for _ in 0..4 {
        desktop.frame();
    }
    assert_eq!(
        *list_calls.borrow(),
        lists_after_denial,
        "focused comment under ReadDenied must not loop List on every frame"
    );
    desktop.update(|shell, _, _| {
        assert!(!shell.cloud.comments.has_more());
        assert!(shell.cloud.comments.focused.is_none());
    });
}

#[test]
fn desktop_permission_revoked_recovers_on_reopen_and_retry_without_replaying_writes() {
    let perms = Rc::new(RefCell::new(Ok(Some(DocCommentPermissions::ALL))));
    let perm_calls = Rc::new(RefCell::new(0));
    let sync_err = Rc::new(RefCell::new(None));
    let create_err = Rc::new(RefCell::new(None));
    let created = Rc::new(RefCell::new(Vec::new()));
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        PermissionsPorts {
            perm_calls: perm_calls.clone(),
            sync_err: sync_err.clone(),
            create_err: create_err.clone(),
            created: created.clone(),
            ..PermissionsPorts::new(DiscussionPorts::default(), perms.clone())
        },
        Box::new(DiscussionPorts::default()),
    );
    *sync_err.borrow_mut() = Some(RemoteError::PermissionRevoked);
    desktop.update(|shell, _, cx| {
        shell.run_comment_action(CommentAction::Sync, None, cx);
    });
    desktop.frame();
    desktop.update(|shell, _, _| {
        assert!(shell.cloud.comments.rows.threads.is_empty());
        assert!(!shell.cloud.comments.has_more());
    });

    // Direct Retry refreshes permissions once and reloads threads via List.
    let calls_before_retry = *perm_calls.borrow();
    desktop.update(|shell, _, cx| {
        shell.retry_comment_action(cx);
    });
    desktop.frame();
    assert_eq!(*perm_calls.borrow(), calls_before_retry + 1);
    desktop.update(|shell, _, _| {
        assert!(!shell.cloud.comments.rows.threads.is_empty());
    });

    // Write (Submit) returns PermissionRevoked: Retry refreshes permissions without replaying
    // the failed write, and close/reopen clears error and recovers.
    *create_err.borrow_mut() = Some(RemoteError::PermissionRevoked);
    desktop.update(|shell, _, cx| {
        let (req, _) = shell.cloud.comments.session.request().expect("session");
        shell.set_comment_draft(&req, CommentDraftTarget::Root, "Denied write");
        shell.open_comment_composer(Composer::New(CommentDraftTarget::Root), cx);
        shell.run_comment_action(CommentAction::Submit, None, cx);
    });
    desktop.frame();
    let creates_after_403 = created.borrow().len();
    let calls_before_write_retry = *perm_calls.borrow();
    desktop.update(|shell, _, cx| {
        shell.retry_comment_action(cx);
    });
    desktop.frame();
    assert_eq!(*perm_calls.borrow(), calls_before_write_retry + 1);
    assert_eq!(
        created.borrow().len(),
        creates_after_403,
        "retrying after write PermissionRevoked must never replay the write"
    );

    // Trigger another 403 on write, then close & reopen panel to verify recovery.
    *create_err.borrow_mut() = Some(RemoteError::PermissionRevoked);
    desktop.update(|shell, _, cx| {
        let (req, _) = shell.cloud.comments.session.request().expect("session");
        shell.set_comment_draft(&req, CommentDraftTarget::Root, "Denied write 2");
        shell.open_comment_composer(Composer::New(CommentDraftTarget::Root), cx);
        shell.run_comment_action(CommentAction::Submit, None, cx);
    });
    desktop.frame();
    let calls_before_reopen = *perm_calls.borrow();
    desktop.update(|shell, _, cx| {
        shell.state.inspector_tab = None;
        shell.sync_comments_context(cx);
    });
    desktop.frame();
    desktop.update(|shell, _, cx| {
        shell.state.inspector_tab = Some(DocInspectorTab::Comments);
        shell.sync_comments_context(cx);
    });
    desktop.frame();
    assert_eq!(*perm_calls.borrow(), calls_before_reopen + 1);
    desktop.update(|shell, _, _| {
        assert!(!shell.cloud.comments.rows.threads.is_empty());
    });
}

#[test]
fn desktop_commits_downgraded_permissions_even_when_sync_fails() {
    let perms = Rc::new(RefCell::new(Ok(Some(DocCommentPermissions::ALL))));
    let sync_err = Rc::new(RefCell::new(None));
    let desktop = Desktop::open_with(
        ThemeMode::Light,
        PermissionsPorts {
            sync_err: sync_err.clone(),
            ..PermissionsPorts::new(DiscussionPorts::default(), perms.clone())
        },
        Box::new(DiscussionPorts::default()),
    );
    desktop.update(|shell, _, cx| {
        assert!(shell.comments_writable(DOC));
        shell.open_comment_composer(Composer::New(CommentDraftTarget::Root), cx);
        shell.state.inspector_tab = None;
        shell.sync_comments_context(cx);
    });
    desktop.frame();

    // Server downgrades to read-only AND the subsequent Sync fails with a network error.
    *perms.borrow_mut() = Ok(Some(DocCommentPermissions {
        can_read: true,
        can_create: false,
        can_moderate: false,
        can_update_doc: false,
    }));
    *sync_err.borrow_mut() = Some(RemoteError::TransientNetwork);
    desktop.update(|shell, _, cx| {
        shell.state.inspector_tab = Some(DocInspectorTab::Comments);
        shell.sync_comments_context(cx);
    });
    desktop.frame();

    desktop.update(|shell, _, _| {
        assert!(
            !shell.comments_writable(DOC),
            "downgraded read-only permissions must commit even when Sync fails"
        );
        assert!(shell.cloud.comments.composer.is_none());
    });
}
