use std::collections::HashMap;

use affine_client::remote::{
    Comment, CommentChange, CommentDraftTarget, CommentPanelSession, CommentSync,
    CommentSyncReceipt, CommentTarget, Page, PageQuery, RemoteError, Reply, ScopedRequest,
};
use affine_store::AccountScope;
use playground::CommentSelection;
use serde_json::Value;

use super::{CommentRows, PAGE_SIZE, comment_plain_text};

/// Body of a BlockSuite comment or reply passed through the semantic comment port.
pub type CommentContent = Value;

#[derive(Default)]
pub(crate) struct Comments {
    pub(crate) session: CommentPanelSession,
    pub(crate) rows: CommentRows,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
    pub(crate) focused: Option<String>,
    pub(crate) composer: Option<Composer>,
    pub(crate) composer_revision: u64,
    pub(crate) pending_delete: Option<(String, Option<String>)>,
    pub(super) anchors: HashMap<(AccountScope, CommentTarget), CommentSelection>,
    pub(super) loaded: bool,
    pub(super) account_epoch: Option<u64>,
    pub(super) retry: Option<(CommentAction, Option<String>)>,
    pub(super) tick: Option<ui::Task<()>>,
}

#[derive(Clone, Eq, PartialEq)]
pub(crate) enum Composer {
    New(CommentDraftTarget),
    Edit {
        id: String,
        parent: Option<String>,
        original: Value,
    },
}

#[derive(Clone)]
pub(crate) enum CommentAction {
    List,
    Sync,
    Submit,
    Resolve(String, bool),
    Delete { id: String, parent: Option<String> },
}

pub(super) enum CommentDocUpdate<'a> {
    Attach(&'a CommentSelection, &'a str),
    Mark(&'a str, Option<bool>),
}

pub(super) enum Response {
    List(PageQuery, Page<Comment>),
    Sync(CommentSyncReceipt),
    NewComment(Comment, Option<CommentSelection>),
    NewReply(Reply),
    Edit(String, Option<String>, Value),
    Resolve(String, bool),
    Delete(String, Option<String>),
}

impl Comments {
    pub(crate) fn has_more(&self) -> bool {
        self.loaded && self.session.list_query(PAGE_SIZE).is_some()
    }

    pub(crate) fn waiting_for_first_page(&self) -> bool {
        self.busy && !self.loaded
    }

    pub(crate) fn composer_text(&self) -> String {
        match self.composer.as_ref() {
            Some(Composer::New(target)) => self
                .session
                .draft(target)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            Some(Composer::Edit { original, .. }) => {
                comment_plain_text(original).unwrap_or_default()
            }
            None => String::new(),
        }
    }

    pub(crate) fn quote(&self) -> Option<&str> {
        let (request, target) = self.session.request()?;
        Some(&self.anchors.get(&(request.scope().clone(), target))?.quote)
    }

    pub(super) fn clear_view(&mut self) {
        self.session.close();
        self.rows.clear();
        self.focused = None;
        self.composer = None;
        self.pending_delete = None;
        self.busy = false;
        self.loaded = false;
        self.account_epoch = None;
        self.retry = None;
        self.error = None;
        self.tick = None;
    }

    /// Clear `composer` and `pending_delete` when their target thread or entry was resolved or
    /// removed by a remote sync, list refresh, resolve, or delete response.
    pub(super) fn prune_stale_interactions(&mut self) {
        let composer_stale = match self.composer.as_ref() {
            Some(Composer::New(CommentDraftTarget::Reply(thread_id))) => !self
                .rows
                .threads
                .iter()
                .any(|row| row.entry.id == *thread_id && !row.resolved),
            Some(Composer::Edit { id, parent, .. }) => {
                let thread_id = parent.as_deref().unwrap_or(id.as_str());
                let open_thread = self
                    .rows
                    .threads
                    .iter()
                    .any(|row| row.entry.id == thread_id && !row.resolved);
                !open_thread || self.rows.entry(id, parent.as_deref()).is_none()
            }
            Some(Composer::New(CommentDraftTarget::Root)) | None => false,
        };
        if composer_stale {
            self.composer = None;
            self.composer_revision += 1;
        }
        if let Some((id, parent)) = self.pending_delete.as_ref()
            && self.rows.entry(id, parent.as_deref()).is_none()
        {
            self.pending_delete = None;
        }
    }
}

pub(super) fn rejected() -> RemoteError {
    RemoteError::Protocol("The comment action was not accepted".into())
}

pub(super) fn may_mutate(
    comments: &Comments,
    scope: &AccountScope,
    action: &CommentAction,
    composer: Option<&Composer>,
) -> bool {
    let owns = |id: &str, parent: Option<&str>| {
        comments
            .rows
            .entry(id, parent)
            .and_then(|entry| entry.author.as_ref())
            .is_some_and(|author| author.id == scope.user_id)
    };
    match (action, composer) {
        (CommentAction::Delete { id, parent }, _)
        | (CommentAction::Submit, Some(Composer::Edit { id, parent, .. })) => {
            owns(id, parent.as_deref())
        }
        (CommentAction::Submit, Some(Composer::New(CommentDraftTarget::Reply(id)))) => comments
            .rows
            .threads
            .iter()
            .any(|row| row.entry.id == *id && !row.resolved),
        _ => true,
    }
}

pub(super) fn apply_response(
    state: &mut Comments,
    response: Response,
    request: &ScopedRequest,
    target: &CommentTarget,
    composer: Option<&Composer>,
    revision: u64,
) {
    let submitted = matches!(
        &response,
        Response::NewComment(..) | Response::NewReply(..) | Response::Edit(..)
    );
    match response {
        Response::List(query, page) => {
            if state.session.accept_list_page(request, &query, &page) {
                state.loaded = true;
                state.rows.merge_page(page.items);
                state.prune_stale_interactions();
            }
            return;
        }
        Response::Sync(receipt) => {
            match state.session.accept_change_sync(receipt) {
                Some(CommentSync::Changes(page)) => {
                    for change in page.items {
                        state.rows.project(change);
                    }
                    state.prune_stale_interactions();
                }
                Some(CommentSync::Snapshot(snapshot)) => {
                    state.rows.replace(snapshot);
                    state.prune_stale_interactions();
                }
                None => {}
            }
            return;
        }
        Response::NewComment(row, _) => {
            state.focused = Some(row.entry.id.clone());
            state.rows.threads.insert(0, row);
            state
                .anchors
                .remove(&(request.scope().clone(), target.clone()));
        }
        Response::NewReply(reply) => state.rows.project(CommentChange::UpdateReply(reply)),
        Response::Edit(id, parent, content) => {
            if let Some(entry) = state.rows.entry_mut(&id, parent.as_deref()) {
                entry.content = content;
            }
        }
        Response::Resolve(id, resolved) => {
            if let Some(row) = state.rows.threads.iter_mut().find(|row| row.entry.id == id) {
                row.resolved = resolved;
            }
            state.prune_stale_interactions();
        }
        Response::Delete(id, parent) => {
            state.rows.project(match parent {
                Some(comment_id) => CommentChange::DeleteReply { id, comment_id },
                None => CommentChange::DeleteComment { id },
            });
            state.prune_stale_interactions();
        }
    }
    if submitted && state.composer_revision == revision && state.composer.as_ref() == composer {
        if let Some(Composer::New(draft)) = composer {
            state.session.set_draft(request, draft.clone(), None);
        }
        state.composer = None;
        state.composer_revision += 1;
    }
}

#[cfg(test)]
mod tests {
    use affine_client::remote::{CommentAuthor, CommentEntry};
    use serde_json::json;

    use super::*;

    fn author() -> Option<CommentAuthor> {
        Some(CommentAuthor {
            id: "u1".into(),
            name: "Ada".into(),
            avatar_url: None,
        })
    }

    fn entry(id: &str) -> CommentEntry {
        CommentEntry {
            id: id.into(),
            content: json!({"text": id}),
            created_at_ms: 0,
            updated_at_ms: 0,
            author: author(),
        }
    }

    fn thread(id: &str, resolved: bool, reply_ids: &[&str]) -> Comment {
        Comment {
            entry: entry(id),
            resolved,
            replies: reply_ids
                .iter()
                .map(|rid| Reply {
                    comment_id: id.into(),
                    entry: entry(rid),
                })
                .collect(),
        }
    }

    fn test_context() -> (ScopedRequest, CommentTarget) {
        let scope = AccountScope {
            origin: "https://example.com".parse().expect("origin"),
            user_id: "u1".into(),
        };
        let target = CommentTarget {
            workspace_id: "ws-1".into(),
            doc_id: "doc-1".into(),
        };
        let mut session = CommentPanelSession::default();
        session.open(scope, target.clone());
        let (req, _) = session.request().expect("request");
        (req, target)
    }

    fn poll_ready<F: std::future::Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("sync stub future must resolve immediately"),
        }
    }

    struct SyncTestPort {
        changes: Option<affine_client::remote::CommentChangePage>,
        snapshot: Vec<Comment>,
    }

    impl affine_client::remote::CommentsPort for SyncTestPort {
        fn list_comments<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CommentTarget,
            _: &'a PageQuery,
        ) -> affine_client::remote::RemoteFuture<'a, Page<Comment>> {
            let items = self.snapshot.clone();
            Box::pin(async move {
                Ok(Page {
                    total_count: items.len() as u32,
                    items,
                    start_cursor: Some("cur-1".into()),
                    end_cursor: Some("cur-1".into()),
                    has_next_page: false,
                })
            })
        }

        fn list_comment_changes<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CommentTarget,
            _: &'a PageQuery,
        ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::CommentChangePage>
        {
            let page = self.changes.take().expect("changes page");
            Box::pin(async move { Ok(page) })
        }

        fn create_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a affine_client::remote::CreateCommentInput,
        ) -> affine_client::remote::RemoteFuture<'a, Comment> {
            Box::pin(async { Err(rejected()) })
        }

        fn update_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a Value,
        ) -> affine_client::remote::RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }

        fn delete_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> affine_client::remote::RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }

        fn resolve_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: bool,
        ) -> affine_client::remote::RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }

        fn create_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a affine_client::remote::CreateReplyInput,
        ) -> affine_client::remote::RemoteFuture<'a, Reply> {
            Box::pin(async { Err(rejected()) })
        }

        fn update_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a Value,
        ) -> affine_client::remote::RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }

        fn delete_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> affine_client::remote::RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }
    }

    #[test]
    fn resolve_and_delete_responses_prune_stale_composer_and_pending_delete() {
        let (request, target) = test_context();
        let cases = [
            (
                "resolve clears reply composer on target thread",
                Some(Composer::New(CommentDraftTarget::Reply("c1".into()))),
                Some(("c1".into(), None)),
                Response::Resolve("c1".into(), true),
                true,
                false,
            ),
            (
                "resolve clears edit composer on reply inside target thread",
                Some(Composer::Edit {
                    id: "r1".into(),
                    parent: Some("c1".into()),
                    original: json!({}),
                }),
                None,
                Response::Resolve("c1".into(), true),
                true,
                false,
            ),
            (
                "resolve keeps unrelated thread composer",
                Some(Composer::New(CommentDraftTarget::Reply("c2".into()))),
                None,
                Response::Resolve("c1".into(), true),
                false,
                false,
            ),
            (
                "delete comment clears composer and pending_delete on deleted thread",
                Some(Composer::Edit {
                    id: "r1".into(),
                    parent: Some("c1".into()),
                    original: json!({}),
                }),
                Some(("r1".into(), Some("c1".into()))),
                Response::Delete("c1".into(), None),
                true,
                true,
            ),
            (
                "delete reply clears edit composer and pending_delete on that reply",
                Some(Composer::Edit {
                    id: "r1".into(),
                    parent: Some("c1".into()),
                    original: json!({}),
                }),
                Some(("r1".into(), Some("c1".into()))),
                Response::Delete("r1".into(), Some("c1".into())),
                true,
                true,
            ),
            (
                "delete keeps new top-level comment composer",
                Some(Composer::New(CommentDraftTarget::Root)),
                Some(("c2".into(), None)),
                Response::Delete("c1".into(), None),
                false,
                false,
            ),
        ];

        for (
            label,
            composer,
            pending_delete,
            response,
            expect_composer_cleared,
            expect_pending_cleared,
        ) in cases
        {
            let mut state = Comments::default();
            state.rows.threads = vec![thread("c1", false, &["r1"]), thread("c2", false, &[])];
            state.composer = composer;
            state.pending_delete = pending_delete;
            let rev_before = state.composer_revision;

            apply_response(&mut state, response, &request, &target, None, rev_before);

            assert_eq!(state.composer.is_none(), expect_composer_cleared, "{label}");
            if expect_composer_cleared {
                assert_eq!(state.composer_revision, rev_before + 1, "{label}");
            }
            if expect_pending_cleared {
                assert!(state.pending_delete.is_none(), "{label}");
            }
        }
    }

    #[test]
    fn sync_changes_and_snapshot_prune_stale_composer_and_pending_delete() {
        let mut state = Comments::default();
        let scope = AccountScope {
            origin: "https://example.com".parse().expect("origin"),
            user_id: "u1".into(),
        };
        let target = CommentTarget {
            workspace_id: "ws-1".into(),
            doc_id: "doc-1".into(),
        };
        state.session.open(scope, target.clone());
        let (request, _) = state.session.request().expect("request");
        let list_query = state.session.list_query(20).expect("list query");
        apply_response(
            &mut state,
            Response::List(
                list_query,
                Page {
                    total_count: 2,
                    items: vec![thread("c1", false, &["r1"]), thread("c2", false, &[])],
                    start_cursor: Some("cur-0".into()),
                    end_cursor: Some("cur-0".into()),
                    has_next_page: false,
                },
            ),
            &request,
            &target,
            None,
            0,
        );

        state.composer = Some(Composer::Edit {
            id: "c1".into(),
            parent: None,
            original: json!({}),
        });
        state.pending_delete = Some(("r1".into(), Some("c1".into())));

        // Remote incremental sync marks c1 resolved and deletes r1.
        let mut port = SyncTestPort {
            changes: Some(affine_client::remote::CommentChangePage::Changes(Page {
                total_count: 2,
                items: vec![
                    CommentChange::UpdateComment {
                        entry: entry("c1"),
                        resolved: true,
                    },
                    CommentChange::DeleteReply {
                        id: "r1".into(),
                        comment_id: "c1".into(),
                    },
                ],
                start_cursor: Some("cur-0".into()),
                end_cursor: Some("cur-1".into()),
                has_next_page: false,
            })),
            snapshot: Vec::new(),
        };
        let receipt = poll_ready(state.session.sync_changes(&mut port, 20))
            .expect("some")
            .expect("ok");
        apply_response(
            &mut state,
            Response::Sync(receipt),
            &request,
            &target,
            None,
            0,
        );
        assert!(state.composer.is_none());
        assert_eq!(state.composer_revision, 1);
        assert!(state.pending_delete.is_none());

        // Remote snapshot drops c2 completely.
        state.composer = Some(Composer::New(CommentDraftTarget::Reply("c2".into())));
        state.pending_delete = Some(("c2".into(), None));
        let mut snap_port = SyncTestPort {
            changes: Some(affine_client::remote::CommentChangePage::SnapshotRequired {
                resume_after: "cur-2".into(),
            }),
            snapshot: vec![thread("c1", true, &[])],
        };
        let snap_receipt = poll_ready(state.session.sync_changes(&mut snap_port, 20))
            .expect("some")
            .expect("ok");
        apply_response(
            &mut state,
            Response::Sync(snap_receipt),
            &request,
            &target,
            None,
            1,
        );
        assert!(state.composer.is_none());
        assert_eq!(state.composer_revision, 2);
        assert!(state.pending_delete.is_none());
    }
}
