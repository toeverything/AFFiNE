use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::Arc,
};

use affine_store::AccountScope;
use serde_json::Value;

use super::{
    Page, PageProgress, PageQuery, RemoteError, RemoteFuture, RemoteResult, ScopedRequest,
};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CommentTarget {
    pub workspace_id: String,
    pub doc_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommentDocMode {
    Page,
    Edgeless,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommentAuthor {
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommentEntry {
    pub id: String,
    pub author: Option<CommentAuthor>,
    pub content: Value,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Comment {
    pub entry: CommentEntry,
    pub resolved: bool,
    pub replies: Vec<Reply>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reply {
    pub entry: CommentEntry,
    pub comment_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommentChange {
    UpdateComment { entry: CommentEntry, resolved: bool },
    UpdateReply(Reply),
    DeleteComment { id: String },
    DeleteReply { id: String, comment_id: String },
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum CommentDraftTarget {
    Root,
    Reply(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommentChangePage {
    Changes(Page<CommentChange>),
    SnapshotRequired { resume_after: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommentSync {
    Changes(Page<CommentChange>),
    /// Replace the visible threads with this snapshot. Then fetch changes again.
    Snapshot(Vec<Comment>),
}

pub struct CommentSyncReceipt {
    request: ScopedRequest,
    after: Option<String>,
    end: Option<String>,
    result: CommentSync,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreateCommentInput {
    pub workspace_id: String,
    pub doc_id: String,
    pub doc_title: String,
    pub doc_mode: CommentDocMode,
    pub content: Value,
    pub mentions: Option<Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreateReplyInput {
    pub comment_id: String,
    pub doc_title: String,
    pub doc_mode: CommentDocMode,
    pub content: Value,
    pub mentions: Option<Vec<String>>,
}

pub trait CommentsPort {
    fn list_comments<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Comment>>;

    fn list_comment_changes<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, CommentChangePage>;

    fn create_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a CreateCommentInput,
    ) -> RemoteFuture<'a, Comment>;

    fn update_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool>;

    fn delete_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool>;

    fn resolve_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        resolved: bool,
    ) -> RemoteFuture<'a, bool>;

    fn create_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a CreateReplyInput,
    ) -> RemoteFuture<'a, Reply>;

    fn update_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool>;

    fn delete_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool>;
}

/// Holds the active cursors and the local comment drafts.
/// Retain this session to keep drafts after the panel closes.
#[derive(Default)]
pub struct CommentPanelSession {
    active: Option<ActivePanel>,
    drafts: HashMap<(AccountScope, CommentTarget, CommentDraftTarget), Value>,
}

struct ActivePanel {
    scope: AccountScope,
    target: CommentTarget,
    generation: Arc<()>,
    comments: PageProgress,
    changes_after: Option<String>,
}

impl CommentPanelSession {
    pub fn open(&mut self, scope: AccountScope, target: CommentTarget) {
        self.active = Some(ActivePanel {
            scope,
            target,
            generation: Arc::new(()),
            comments: PageProgress::First,
            changes_after: None,
        });
    }

    pub fn close(&mut self) {
        self.active = None;
    }

    /// Use this request and target for all work that the panel starts.
    pub fn request(&self) -> Option<(ScopedRequest, CommentTarget)> {
        let active = self.active.as_ref()?;
        Some((
            ScopedRequest::new(&active.scope, &active.generation),
            active.target.clone(),
        ))
    }

    pub fn accepts(&self, request: &ScopedRequest) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| request.belongs_to(&active.generation))
    }

    pub fn list_query(&self, size: u32) -> Option<PageQuery> {
        self.active.as_ref()?.comments.query(size)
    }

    pub fn accept_list_page(
        &mut self,
        request: &ScopedRequest,
        query: &PageQuery,
        page: &Page<Comment>,
    ) -> bool {
        let Some(active) = &mut self.active else {
            return false;
        };
        if !request.belongs_to(&active.generation) || !active.comments.advance(query, page) {
            return false;
        }
        if query.after().is_none() {
            active.changes_after = page.start_cursor.clone();
        }
        true
    }

    pub fn changes_query(&self, size: u32) -> Option<PageQuery> {
        let active = self.active.as_ref()?;
        if matches!(active.comments, PageProgress::First) {
            return None;
        }
        Some(PageQuery::new(active.changes_after.clone(), size))
    }

    /// Fetch an incremental page. Read a fresh snapshot if the server cannot give all changes.
    pub fn sync_changes<'a>(
        &self,
        port: &'a mut dyn CommentsPort,
        size: u32,
    ) -> impl Future<Output = Option<RemoteResult<CommentSyncReceipt>>> + use<'a> {
        let request = self.request();
        let query = self.changes_query(size);
        async move {
            let (request, target) = request?;
            let query = query?;
            let changes = match request
                .run(|| port.list_comment_changes(request.scope(), &target, &query))
                .await?
            {
                Ok(changes) => changes,
                Err(error) => return Some(Err(error)),
            };
            let (end, result) = match changes {
                CommentChangePage::Changes(page) => {
                    (page.end_cursor.clone(), CommentSync::Changes(page))
                }
                CommentChangePage::SnapshotRequired { resume_after } => {
                    let snapshot =
                        match read_snapshot(port, &request, &target, query.size()).await? {
                            Ok(snapshot) => snapshot,
                            Err(error) => return Some(Err(error)),
                        };
                    (Some(resume_after), CommentSync::Snapshot(snapshot))
                }
            };
            Some(Ok(CommentSyncReceipt {
                request,
                after: query.after().map(str::to_owned),
                end,
                result,
            }))
        }
    }

    /// Advance the cursor only when the panel accepts the complete result.
    pub fn accept_change_sync(&mut self, receipt: CommentSyncReceipt) -> Option<CommentSync> {
        let active = self.active.as_mut()?;
        if !receipt.request.belongs_to(&active.generation) || receipt.after != active.changes_after
        {
            return None;
        }
        if let Some(cursor) = receipt.end {
            active.changes_after = Some(cursor);
        }
        if matches!(receipt.result, CommentSync::Snapshot(_)) {
            active.comments = PageProgress::End;
        }
        Some(receipt.result)
    }

    pub fn draft(&self, target: &CommentDraftTarget) -> Option<&Value> {
        let active = self.active.as_ref()?;
        self.drafts
            .get(&(active.scope.clone(), active.target.clone(), target.clone()))
    }

    pub fn set_draft(
        &mut self,
        request: &ScopedRequest,
        target: CommentDraftTarget,
        draft: Option<Value>,
    ) {
        let Some(active) = &self.active else {
            return;
        };
        if !request.belongs_to(&active.generation) {
            return;
        }
        let key = (active.scope.clone(), active.target.clone(), target);
        if let Some(draft) = draft {
            self.drafts.insert(key, draft);
        } else {
            self.drafts.remove(&key);
        }
    }

    /// Remove the draft that a request sent after its panel closed, unless it changed since.
    pub fn discard_submitted_draft(
        &mut self,
        scope: &AccountScope,
        target: &CommentTarget,
        draft: &CommentDraftTarget,
        submitted: &Value,
    ) {
        let key = (scope.clone(), target.clone(), draft.clone());
        if self.drafts.get(&key) == Some(submitted) {
            self.drafts.remove(&key);
        }
    }
}

async fn read_snapshot(
    port: &mut dyn CommentsPort,
    request: &ScopedRequest,
    target: &CommentTarget,
    size: u32,
) -> Option<RemoteResult<Vec<Comment>>> {
    let mut query = PageQuery::new(None, size);
    let mut seen_cursors = HashSet::new();
    let mut comments = Vec::new();
    loop {
        let page = match request
            .run(|| port.list_comments(request.scope(), target, &query))
            .await?
        {
            Ok(page) => page,
            Err(error) => return Some(Err(error)),
        };
        comments.extend(page.items);
        if !page.has_next_page {
            return Some(Ok(comments));
        }
        let next = page
            .end_cursor
            .filter(|cursor| seen_cursors.insert(cursor.clone()));
        let Some(cursor) = next else {
            return Some(Err(RemoteError::Protocol(
                "Missing snapshot continuation".into(),
            )));
        };
        query = PageQuery::new(Some(cursor), size);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        future::poll_fn,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    use serde_json::json;

    use super::*;

    struct SnapshotPort {
        pages: VecDeque<(Option<&'static str>, Page<Comment>)>,
        pause_at: Option<&'static str>,
    }

    impl CommentsPort for SnapshotPort {
        fn list_comments<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CommentTarget,
            query: &'a PageQuery,
        ) -> RemoteFuture<'a, Page<Comment>> {
            let (after, page) = self.pages.pop_front().expect("Unexpected snapshot request");
            assert_eq!(query.after(), after);
            let mut pause = self.pause_at.is_some() && after == self.pause_at;
            let mut page = Some(page);
            Box::pin(poll_fn(move |_| {
                if std::mem::take(&mut pause) {
                    Poll::Pending
                } else {
                    Poll::Ready(Ok(page.take().expect("Page already read")))
                }
            }))
        }

        fn list_comment_changes<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CommentTarget,
            query: &'a PageQuery,
        ) -> RemoteFuture<'a, CommentChangePage> {
            assert_eq!(query.after(), Some("committed-changes"));
            Box::pin(async {
                Ok(CommentChangePage::SnapshotRequired {
                    resume_after: "new-changes".into(),
                })
            })
        }

        fn create_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CreateCommentInput,
        ) -> RemoteFuture<'a, Comment> {
            unreachable!()
        }

        fn update_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a Value,
        ) -> RemoteFuture<'a, bool> {
            unreachable!()
        }

        fn delete_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, bool> {
            unreachable!()
        }

        fn resolve_comment<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: bool,
        ) -> RemoteFuture<'a, bool> {
            unreachable!()
        }

        fn create_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a CreateReplyInput,
        ) -> RemoteFuture<'a, Reply> {
            unreachable!()
        }

        fn update_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a Value,
        ) -> RemoteFuture<'a, bool> {
            unreachable!()
        }

        fn delete_reply<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, bool> {
            unreachable!()
        }
    }

    fn snapshot_page(id: &str, end: Option<&str>, has_next_page: bool) -> Page<Comment> {
        Page {
            items: vec![Comment {
                entry: CommentEntry {
                    id: id.into(),
                    author: None,
                    content: Value::Null,
                    created_at_ms: 0,
                    updated_at_ms: 0,
                },
                resolved: false,
                replies: vec![],
            }],
            start_cursor: None,
            end_cursor: end.map(str::to_owned),
            has_next_page,
            total_count: 4,
        }
    }

    fn open_committed_panel(
        panel: &mut CommentPanelSession,
        doc_id: &str,
        changes_cursor: &str,
        list_cursor: &str,
    ) {
        panel.open(
            AccountScope {
                origin: "https://example.com".parse().unwrap(),
                user_id: "alice".into(),
            },
            CommentTarget {
                workspace_id: "ws".into(),
                doc_id: doc_id.into(),
            },
        );
        let (request, _) = panel.request().unwrap();
        let query = panel.list_query(10).unwrap();
        let mut page = snapshot_page("current-thread", Some(list_cursor), true);
        page.start_cursor = Some(changes_cursor.into());
        assert!(panel.accept_list_page(&request, &query, &page));
    }

    #[test]
    fn snapshot_recovery_requires_a_new_cursor_and_commits_only_the_complete_snapshot() {
        for continuations in [
            &[Some("A"), Some("B"), Some("A")][..],
            &[Some("A"), Some("A")],
            &[Some("A"), None],
            &[Some("A"), Some("B"), Some("C"), None],
        ] {
            let complete = continuations.len() == 4;
            let mut after = None;
            let pages = continuations
                .iter()
                .enumerate()
                .map(|(index, &end)| {
                    let has_next_page = !complete || index + 1 < continuations.len();
                    let page = snapshot_page(&index.to_string(), end, has_next_page);
                    (std::mem::replace(&mut after, end), page)
                })
                .collect();
            let mut port = SnapshotPort {
                pages,
                pause_at: None,
            };
            let mut panel = CommentPanelSession::default();
            open_committed_panel(&mut panel, "doc", "committed-changes", "committed-list");

            let Poll::Ready(Some(result)) = pin!(panel.sync_changes(&mut port, 10))
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
            else {
                panic!("Expected a snapshot result");
            };
            assert!(port.pages.is_empty());
            assert_eq!(
                panel.changes_query(10).unwrap().after(),
                Some("committed-changes")
            );
            assert_eq!(
                panel.list_query(10).unwrap().after(),
                Some("committed-list")
            );

            if complete {
                let Some(CommentSync::Snapshot(threads)) =
                    panel.accept_change_sync(result.ok().unwrap())
                else {
                    panic!("Expected a complete snapshot");
                };
                let ids: Vec<_> = threads
                    .iter()
                    .map(|thread| thread.entry.id.as_str())
                    .collect();
                assert_eq!(ids, ["0", "1", "2", "3"]);
                assert_eq!(
                    panel.changes_query(10).unwrap().after(),
                    Some("new-changes")
                );
                assert!(panel.list_query(10).is_none());
            } else {
                assert!(matches!(result, Err(RemoteError::Protocol(message))
                    if message == "Missing snapshot continuation"));
            }
        }
    }

    #[test]
    fn switching_documents_during_snapshot_recovery_keeps_the_new_panel_cursors() {
        let mut port = SnapshotPort {
            pages: [
                (None, snapshot_page("first", Some("A"), true)),
                (Some("A"), snapshot_page("second", Some("B"), true)),
            ]
            .into(),
            pause_at: Some("A"),
        };
        let mut panel = CommentPanelSession::default();
        open_committed_panel(&mut panel, "first", "committed-changes", "committed-list");
        {
            let mut context = Context::from_waker(Waker::noop());
            let mut recovery = pin!(panel.sync_changes(&mut port, 10));
            assert!(recovery.as_mut().poll(&mut context).is_pending());
            assert_eq!(
                panel.changes_query(10).unwrap().after(),
                Some("committed-changes")
            );
            assert_eq!(
                panel.list_query(10).unwrap().after(),
                Some("committed-list")
            );

            open_committed_panel(&mut panel, "second", "second-changes", "second-list");
            assert!(matches!(
                recovery.as_mut().poll(&mut context),
                Poll::Ready(None)
            ));
            assert_eq!(
                panel.changes_query(10).unwrap().after(),
                Some("second-changes")
            );
            assert_eq!(panel.list_query(10).unwrap().after(), Some("second-list"));
        }
        assert!(port.pages.is_empty());
    }

    #[test]
    fn drafts_follow_the_account_document_and_reply_target_across_reopens() {
        let alice = AccountScope {
            origin: "https://example.com".parse().unwrap(),
            user_id: "alice".into(),
        };
        let bob = AccountScope {
            user_id: "bob".into(),
            ..alice.clone()
        };
        let doc = CommentTarget {
            workspace_id: "ws".into(),
            doc_id: "doc".into(),
        };
        let root = CommentDraftTarget::Root;
        let a = CommentDraftTarget::Reply("a".into());
        let b = CommentDraftTarget::Reply("b".into());
        let mut panel = CommentPanelSession::default();

        panel.open(alice.clone(), doc.clone());
        let (alice_request, _) = panel.request().unwrap();
        panel.set_draft(&alice_request, root.clone(), Some(json!("root")));
        panel.set_draft(&alice_request, a.clone(), Some(json!("alice a")));
        assert!(panel.draft(&b).is_none());
        panel.set_draft(&alice_request, b.clone(), Some(json!("alice b")));
        assert_eq!(panel.draft(&a), Some(&json!("alice a")));

        panel.close();
        assert!(panel.draft(&a).is_none());
        panel.open(bob.clone(), doc.clone());
        assert!(panel.draft(&a).is_none());
        let (bob_request, _) = panel.request().unwrap();
        panel.set_draft(&bob_request, a.clone(), Some(json!("bob a")));
        panel.set_draft(&alice_request, a.clone(), Some(json!("stale")));
        assert_eq!(panel.draft(&a), Some(&json!("bob a")));

        panel.open(
            alice.clone(),
            CommentTarget {
                doc_id: "another".into(),
                ..doc.clone()
            },
        );
        assert!(panel.draft(&a).is_none());
        panel.open(alice, doc.clone());
        panel.set_draft(&alice_request, a.clone(), None);
        assert_eq!(panel.draft(&root), Some(&json!("root")));
        assert_eq!(panel.draft(&a), Some(&json!("alice a")));
        assert_eq!(panel.draft(&b), Some(&json!("alice b")));
        panel.open(bob, doc);
        assert_eq!(panel.draft(&a), Some(&json!("bob a")));
    }

    #[test]
    fn a_submitted_draft_is_discarded_after_the_panel_closed_only_while_unchanged() {
        let scope = AccountScope {
            origin: "https://example.com".parse().unwrap(),
            user_id: "alice".into(),
        };
        let doc = CommentTarget {
            workspace_id: "ws".into(),
            doc_id: "doc".into(),
        };
        let root = CommentDraftTarget::Root;
        for (current, kept) in [("sent", None), ("typed later", Some(json!("typed later")))] {
            let mut panel = CommentPanelSession::default();
            panel.open(scope.clone(), doc.clone());
            let (request, _) = panel.request().unwrap();
            panel.set_draft(&request, root.clone(), Some(json!(current)));
            panel.close();
            panel.discard_submitted_draft(&scope, &doc, &root, &json!("sent"));
            panel.open(scope.clone(), doc.clone());
            assert_eq!(panel.draft(&root).cloned(), kept, "{current}");
        }
    }
}
