use std::{
    collections::VecDeque,
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use affine_client::remote::{
    CommentChange, CommentChangePage, CommentDocMode, CommentPanelSession, CommentSync,
    CommentTarget, CommentsPort, CreateCommentInput, CreateReplyInput, DocCommentPermissions,
    MAX_PAGE_SIZE, NotificationDocMode, NotificationInboxSession, NotificationKind,
    NotificationLevel, NotificationTarget, NotificationsPort, PageQuery, RemoteError, RemoteFuture,
};
use affine_compat_v027::{
    CompatV027Adapter,
    api_client::ApiHttpMethod,
    http::{CredentialsMode, HttpClient, RawHttpRequest, RawHttpResponse, RawHttpTransport},
};
use affine_store::AccountScope;
use serde_json::{Value, json};
use tokio::sync::oneshot;

const ORIGIN: &str = "https://example.com";
const TIME: &str = "2025-01-02T03:04:05.123Z";
const COMMENT_START: &str = "  first/change+==\t";
const COMMENT_END: &str = "  list/end+==\t";
const CHANGE_END: &str = "  change/end+==\t";
const INBOX_END: &str = "  inbox/end+==\t";

enum Response {
    Data(RawHttpResponse),
    Pending(oneshot::Receiver<RawHttpResponse>),
}

#[derive(Default)]
struct Tape {
    requests: Vec<RawHttpRequest>,
    responses: VecDeque<Response>,
}

impl RawHttpTransport for Tape {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        self.requests.push(request);
        let next = self.responses.pop_front().expect("Unexpected request");
        Box::pin(async {
            Ok(match next {
                Response::Data(reply) => reply,
                Response::Pending(receiver) => receiver.await.expect("Missing response"),
            })
        })
    }
}

fn reply(value: Value) -> RawHttpResponse {
    RawHttpResponse {
        status: 200,
        headers: vec![],
        body: value.to_string().into_bytes(),
    }
}

fn data(value: Value) -> Response {
    Response::Data(reply(json!({ "data": value })))
}

fn scope(user_id: &str) -> AccountScope {
    AccountScope {
        origin: ORIGIN.parse().unwrap(),
        user_id: user_id.into(),
    }
}

fn web(
    scope: &AccountScope,
    responses: impl IntoIterator<Item = Response>,
) -> CompatV027Adapter<Tape> {
    let mut adapter = CompatV027Adapter::new(
        Tape {
            responses: responses.into_iter().collect(),
            ..Tape::default()
        },
        HttpClient::Web {
            origin: scope.origin.clone(),
        },
        0,
    );
    adapter.bind_cookie(Some(scope.clone()));
    adapter
}

fn verify_requests(adapter: CompatV027Adapter<Tape>, expected: &[(&str, &str, Value)]) {
    let tape = adapter.into_transport();
    assert!(tape.responses.is_empty());
    assert_eq!(tape.requests.len(), expected.len());
    for (request, (operation, document, variables)) in tape.requests.iter().zip(expected) {
        assert_eq!(request.url, format!("{ORIGIN}/graphql"));
        assert_eq!(request.method, ApiHttpMethod::Post);
        assert_eq!(request.credentials_mode, CredentialsMode::SameOrigin);
        let payload: Value = serde_json::from_slice(request.body.as_ref().unwrap()).unwrap();
        assert_eq!(payload["operationName"], *operation);
        assert_eq!(payload["query"], *document);
        assert_eq!(payload["variables"], *variables);
    }
}

fn content() -> Value {
    json!({ "delta": [{ "insert": "你好 👋" }, { "embed": [{ "kind": "link" }, null] }], "x": false })
}

fn thread(id: &str, replies: Vec<Value>) -> Value {
    json!({
        "id": id,
        "content": content(),
        "resolved": false,
        "createdAt": TIME,
        "updatedAt": TIME,
        "user": { "id": "alice", "name": "Alice", "avatarUrl": null },
        "replies": replies,
    })
}

fn thread_reply() -> Value {
    json!({
        "id": "r1",
        "commentId": "c1",
        "content": content(),
        "createdAt": TIME,
        "updatedAt": TIME,
        "user": { "id": "alice", "name": "Alice", "avatarUrl": null },
    })
}

fn target() -> CommentTarget {
    CommentTarget {
        workspace_id: "ws".into(),
        doc_id: "doc".into(),
    }
}

fn page(items: Vec<Value>, start: Option<&str>, end: Option<&str>, more: bool) -> Value {
    json!({
        "edges": items.into_iter().map(|item| json!({"node": item, "cursor": ""})).collect::<Vec<_>>(),
        "totalCount": 3,
        "pageInfo": {"startCursor": start, "endCursor": end, "hasNextPage": more, "hasPreviousPage": false},
    })
}

fn notification() -> Value {
    json!({
        "id": "n1",
        "type": "CommentMention",
        "level": "High",
        "read": false,
        "createdAt": TIME,
        "updatedAt": TIME,
        "body": {
            "workspaceId": "ws",
            "doc": {
                "id": "doc",
                "title": "Design Notes",
                "mode": "edgeless",
                "blockId": "b1",
                "elementId": "e1",
            },
            "commentId": "c1",
            "extra": [null, "链接", {"n": 17}],
        },
    })
}

macro_rules! document {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../common/graphql/src/graphql/",
            $name,
            ".gql"
        ))
    };
}

#[tokio::test]
async fn comment_and_reply_mutations_send_exact_variables_and_decode_receipts() {
    let scope = scope("alice");
    let mut adapter = web(
        &scope,
        [
            data(json!({"createComment": thread("c1", vec![])})),
            data(json!({"createReply": thread_reply()})),
            data(json!({"updateComment": true})),
            data(json!({"updateReply": true})),
            data(json!({"resolveComment": false})),
            data(json!({"resolveComment": true})),
            data(json!({"deleteReply": true})),
            data(json!({"deleteComment": true})),
        ],
    );
    let created = adapter
        .create_comment(
            &scope,
            &CreateCommentInput {
                workspace_id: "ws".into(),
                doc_id: "doc".into(),
                doc_title: "标题".into(),
                doc_mode: CommentDocMode::Edgeless,
                content: content(),
                mentions: Some(vec!["bob".into()]),
            },
        )
        .await
        .unwrap();
    assert_eq!(created.entry.id, "c1");
    assert_eq!(created.entry.created_at_ms, 1_735_787_045_123);
    assert_eq!(created.entry.content, content());
    assert_eq!(created.entry.author.unwrap().name, "Alice");
    assert!(!created.resolved);
    assert!(created.replies.is_empty());

    let response = adapter
        .create_reply(
            &scope,
            &CreateReplyInput {
                comment_id: "c1".into(),
                doc_title: "标题".into(),
                doc_mode: CommentDocMode::Page,
                content: content(),
                mentions: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(response.comment_id, "c1");
    assert_eq!(response.entry.id, "r1");
    assert_eq!(response.entry.content, content());

    let edit = json!({"delta": [{"insert": "changed"}]});
    assert!(adapter.update_comment(&scope, "c1", &edit).await.unwrap());
    assert!(adapter.update_reply(&scope, "r1", &edit).await.unwrap());
    assert!(!adapter.resolve_comment(&scope, "c1", true).await.unwrap());
    assert!(adapter.resolve_comment(&scope, "c1", false).await.unwrap());
    assert!(adapter.delete_reply(&scope, "r1").await.unwrap());
    assert!(adapter.delete_comment(&scope, "c1").await.unwrap());

    verify_requests(
        adapter,
        &[
            (
                "createComment",
                document!("comment-create"),
                json!({"input": {
                    "workspaceId": "ws", "docId": "doc", "docTitle": "标题", "docMode": "edgeless",
                    "content": content(), "mentions": ["bob"],
                }}),
            ),
            (
                "createReply",
                document!("comment-reply-create"),
                json!({"input": {
                    "commentId": "c1", "docTitle": "标题", "docMode": "page", "content": content(),
                }}),
            ),
            (
                "updateComment",
                document!("comment-update"),
                json!({"input": {"id": "c1", "content": edit}}),
            ),
            (
                "updateReply",
                document!("comment-reply-update"),
                json!({"input": {"id": "r1", "content": edit}}),
            ),
            (
                "resolveComment",
                document!("comment-resolve"),
                json!({"input": {"id": "c1", "resolved": true}}),
            ),
            (
                "resolveComment",
                document!("comment-resolve"),
                json!({"input": {"id": "c1", "resolved": false}}),
            ),
            (
                "deleteReply",
                document!("comment-reply-delete"),
                json!({"id": "r1"}),
            ),
            (
                "deleteComment",
                document!("comment-delete"),
                json!({"id": "c1"}),
            ),
        ],
    );
}

#[tokio::test]
async fn comment_snapshot_and_change_pages_keep_independent_cursors_and_decode_replies() {
    let scope = scope("alice");
    let mut comment_update = thread("c1", vec![]);
    comment_update.as_object_mut().unwrap().remove("replies");
    comment_update["resolved"] = json!(true);
    let mut reply_update = thread_reply();
    reply_update.as_object_mut().unwrap().remove("user");
    let mut adapter = web(
        &scope,
        [
            data(json!({"workspace": {"comments": page(
                vec![thread("c1", vec![thread_reply()])], Some(COMMENT_START), Some(COMMENT_END), true
            )}})),
            data(json!({"workspace": {"comments": page(
                vec![thread("c2", vec![])], Some("later-start"), None, false
            )}})),
            data(json!({"workspace": {"commentChanges": page(
                vec![
                    json!({"id": "c1", "action": "update", "commentId": null, "item": comment_update}),
                    json!({"id": "r1", "action": "update", "commentId": "c1", "item": reply_update}),
                    json!({"id": "c2", "action": "delete", "item": {"deletedAt": TIME, "updatedAt": TIME}}),
                    json!({"id": "r2", "action": "delete", "commentId": "c1", "item": {"deletedAt": TIME, "updatedAt": TIME}}),
                ], None, Some(CHANGE_END), true
            )}})),
            data(
                json!({"workspace": {"commentChanges": page(vec![], None, Some(CHANGE_END), false)}}),
            ),
        ],
    );
    let mut panel = CommentPanelSession::default();
    panel.open(scope, target());
    let (request, target) = panel.request().unwrap();
    assert!(panel.changes_query(30).is_none());
    for expected_id in ["c1", "c2"] {
        let query = panel.list_query(99).unwrap();
        let page = request
            .run(|| adapter.list_comments(request.scope(), &target, &query))
            .await
            .unwrap()
            .unwrap();
        assert!(panel.accept_list_page(&request, &query, &page));
        assert_eq!(page.items[0].entry.id, expected_id);
        if expected_id == "c1" {
            assert_eq!(page.items[0].replies[0].entry.id, "r1");
            assert_eq!(page.items[0].replies[0].comment_id, "c1");
            assert_eq!(page.items[0].replies[0].entry.content, content());
        }
    }
    assert!(panel.list_query(30).is_none());
    let receipt = panel.sync_changes(&mut adapter, 99).await.unwrap().unwrap();
    let Some(CommentSync::Changes(changes)) = panel.accept_change_sync(receipt) else {
        panic!("Expected a change page");
    };
    assert!(changes.has_next_page);
    let [update, reply, delete, delete_reply] = changes.items.as_slice() else {
        panic!("Expected four changes");
    };
    assert!(
        matches!(update, CommentChange::UpdateComment { entry, resolved: true }
        if entry.id == "c1" && entry.content == content())
    );
    assert!(matches!(reply, CommentChange::UpdateReply(reply)
        if reply.comment_id == "c1" && reply.entry.id == "r1" && reply.entry.author.is_none()));
    assert_eq!(*delete, CommentChange::DeleteComment { id: "c2".into() });
    assert_eq!(
        *delete_reply,
        CommentChange::DeleteReply {
            id: "r2".into(),
            comment_id: "c1".into()
        }
    );

    let receipt = panel.sync_changes(&mut adapter, 99).await.unwrap().unwrap();
    let Some(CommentSync::Changes(empty)) = panel.accept_change_sync(receipt) else {
        panic!("Expected the last change page");
    };
    assert!(!empty.has_next_page);
    assert!(empty.items.is_empty());
    assert_eq!(panel.changes_query(30).unwrap().after(), Some(CHANGE_END));

    verify_requests(
        adapter,
        &[
            (
                "listComments",
                document!("comment-list"),
                json!({
                    "workspaceId": "ws", "docId": "doc", "pagination": {"first": 30}
                }),
            ),
            (
                "listComments",
                document!("comment-list"),
                json!({
                    "workspaceId": "ws", "docId": "doc", "pagination": {"first": 30, "after": COMMENT_END}
                }),
            ),
            (
                "listCommentChanges",
                document!("comment-change-list"),
                json!({
                    "workspaceId": "ws", "docId": "doc", "pagination": {"first": 15, "after": COMMENT_START}
                }),
            ),
            (
                "listCommentChanges",
                document!("comment-change-list"),
                json!({
                    "workspaceId": "ws", "docId": "doc", "pagination": {"first": 15, "after": CHANGE_END}
                }),
            ),
        ],
    );
}

fn comment_updates(count: u32) -> Vec<Value> {
    (1..=count)
        .map(|number| {
            let id = format!("c{number}");
            let item = thread(&id, vec![]);
            json!({ "id": id, "action": "update", "commentId": null, "item": item })
        })
        .collect()
}

#[tokio::test]
async fn oversized_pages_fail_before_wire_decode_and_domain_conversion() {
    let scope = scope("alice");
    let target = target();
    let query = PageQuery::new(None, MAX_PAGE_SIZE);
    let rejected = RemoteError::Protocol("The response exceeds the page size limit".into());
    let count = MAX_PAGE_SIZE as usize + 1;
    let large = "x".repeat(16_384);

    for invalid_time in [json!({ "invalid": large }), json!("invalid timestamp")] {
        let mut notice = notification();
        notice["createdAt"] = invalid_time.clone();
        notice["body"] = json!({ "text": large });
        let mut comment = thread("c1", vec![]);
        comment["updatedAt"] = invalid_time;
        comment["content"] = json!({ "text": large });
        let change = json!({
            "id": "c1", "action": "update", "commentId": null, "item": comment,
        });
        let mut changes = vec![change; count];
        if comment["updatedAt"].is_object() {
            changes[0]["action"] = json!({ "invalid": true });
        }
        let mut adapter = web(
            &scope,
            [
                data(json!({ "currentUser": { "notifications": page(
                    vec![notice; count], None, None, false
                ) } })),
                data(json!({ "workspace": { "comments": page(
                    vec![comment; count], None, None, false
                ) } })),
                data(json!({ "workspace": { "commentChanges": page(
                    changes, None, None, false
                ) } })),
            ],
        );
        assert_eq!(
            adapter
                .list_notifications(&scope, &query)
                .await
                .unwrap_err(),
            rejected
        );
        assert_eq!(
            adapter
                .list_comments(&scope, &target, &query)
                .await
                .unwrap_err(),
            rejected
        );
        assert_eq!(
            adapter
                .list_comment_changes(&scope, &target, &query)
                .await
                .unwrap_err(),
            rejected
        );
        let tape = adapter.into_transport();
        assert!(tape.responses.is_empty());
        assert_eq!(tape.requests.len(), 3);
    }
}

#[tokio::test]
async fn full_comment_change_groups_require_a_new_cursor() {
    let scope = scope("alice");
    let target = target();
    let query = PageQuery::new(Some(COMMENT_START.into()), MAX_PAGE_SIZE);
    for (count, end, more) in [
        (15, Some(CHANGE_END), false),
        (15, Some(CHANGE_END), true),
        (15, None, false),
        (15, Some(COMMENT_START), true),
        (14, Some(CHANGE_END), true),
        (14, None, false),
    ] {
        let mut adapter = web(
            &scope,
            [data(json!({ "workspace": { "commentChanges": page(
                comment_updates(count), None, end, more
            ) } }))],
        );
        let result = adapter.list_comment_changes(&scope, &target, &query).await;
        match (count, end) {
            (15, Some(CHANGE_END)) => assert_eq!(
                result.unwrap(),
                CommentChangePage::SnapshotRequired {
                    resume_after: CHANGE_END.into()
                }
            ),
            (15, _) => assert_eq!(
                result.unwrap_err(),
                RemoteError::Protocol("Missing comment change continuation".into())
            ),
            _ => {
                let CommentChangePage::Changes(page) = result.unwrap() else {
                    panic!("Expected incremental changes");
                };
                assert_eq!(page.items.len(), count as usize);
                assert_eq!(page.has_next_page, more);
                assert_eq!(page.end_cursor.as_deref(), end);
            }
        }
        verify_requests(
            adapter,
            &[(
                "listCommentChanges",
                document!("comment-change-list"),
                json!({ "workspaceId": "ws", "docId": "doc",
                        "pagination": { "first": 15, "after": COMMENT_START } }),
            )],
        );
    }
}

async fn open_comment_snapshot(
    panel: &mut CommentPanelSession,
    adapter: &mut CompatV027Adapter<Tape>,
) {
    let (request, target) = panel.request().unwrap();
    let query = panel.list_query(15).unwrap();
    let page = adapter
        .list_comments(request.scope(), &target, &query)
        .await
        .unwrap();
    assert!(panel.accept_list_page(&request, &query, &page));
}

#[tokio::test]
async fn a_full_change_group_recovers_all_same_millisecond_comments_or_replies_and_deletions() {
    for replies in [false, true] {
        let scope = scope("alice");
        let reply_items: Vec<_> = (1..=16)
            .map(|number| {
                let mut item = thread_reply();
                item["id"] = json!(format!("r{number}"));
                item["commentId"] = json!("c16");
                item
            })
            .collect();
        let changes: Vec<_> = if replies {
            reply_items.iter().take(15).map(|item| {
                json!({ "id": item["id"], "action": "update", "commentId": "c16", "item": item })
            }).collect()
        } else {
            comment_updates(15)
        };
        let top: Vec<_> = (1..=15)
            .map(|number| thread(&format!("c{number}"), vec![]))
            .collect();
        let mut last = thread("c16", if replies { reply_items } else { vec![] });
        last["resolved"] = json!(true);
        let mut adapter = web(
            &scope,
            [
                data(
                    json!({ "workspace": { "comments": page(vec![thread("removed", vec![])], Some(COMMENT_START), Some("old-list-end"), true) } }),
                ),
                data(
                    json!({ "workspace": { "commentChanges": page(changes, None, Some(CHANGE_END), true) } }),
                ),
                data(
                    json!({ "workspace": { "comments": page(top, Some("replacement-start"), Some(COMMENT_END), true) } }),
                ),
                data(
                    json!({ "workspace": { "comments": page(vec![last], None, Some("replacement-tail"), true) } }),
                ),
                data(json!({ "workspace": { "comments": page(vec![], None, None, false) } })),
                data(
                    json!({ "workspace": { "commentChanges": page(vec![], None, Some(CHANGE_END), false) } }),
                ),
            ],
        );
        let mut panel = CommentPanelSession::default();
        panel.open(scope, target());
        open_comment_snapshot(&mut panel, &mut adapter).await;
        let receipt = panel.sync_changes(&mut adapter, 15).await.unwrap().unwrap();
        assert_eq!(
            panel.changes_query(15).unwrap().after(),
            Some(COMMENT_START)
        );
        let Some(CommentSync::Snapshot(snapshot)) = panel.accept_change_sync(receipt) else {
            panic!("Expected a full snapshot");
        };
        let ids: Vec<_> = snapshot
            .iter()
            .map(|comment| comment.entry.id.clone())
            .collect();
        assert_eq!(
            ids,
            (1..=16)
                .map(|number| format!("c{number}"))
                .collect::<Vec<_>>()
        );
        let parent = &snapshot[15];
        assert!(parent.resolved);
        let ids: Vec<_> = parent
            .replies
            .iter()
            .map(|reply| reply.entry.id.clone())
            .collect();
        assert_eq!(
            ids,
            if replies {
                (1..=16).map(|number| format!("r{number}")).collect()
            } else {
                Vec::<String>::new()
            }
        );
        assert!(panel.list_query(15).is_none());
        assert_eq!(panel.changes_query(15).unwrap().after(), Some(CHANGE_END));
        let receipt = panel.sync_changes(&mut adapter, 15).await.unwrap().unwrap();
        assert!(
            matches!(panel.accept_change_sync(receipt), Some(CommentSync::Changes(page)) if page.items.is_empty())
        );
        let doc = |after: Option<&str>| {
            let mut pagination = json!({"first": 15});
            if let Some(after) = after {
                pagination["after"] = json!(after);
            }
            json!({"workspaceId": "ws", "docId": "doc", "pagination": pagination})
        };
        verify_requests(
            adapter,
            &[
                ("listComments", document!("comment-list"), doc(None)),
                (
                    "listCommentChanges",
                    document!("comment-change-list"),
                    doc(Some(COMMENT_START)),
                ),
                ("listComments", document!("comment-list"), doc(None)),
                (
                    "listComments",
                    document!("comment-list"),
                    doc(Some(COMMENT_END)),
                ),
                (
                    "listComments",
                    document!("comment-list"),
                    doc(Some("replacement-tail")),
                ),
                (
                    "listCommentChanges",
                    document!("comment-change-list"),
                    doc(Some(CHANGE_END)),
                ),
            ],
        );
    }
}

#[tokio::test]
async fn closing_during_comment_snapshot_recovery_stops_later_pages() {
    let scope = scope("alice");
    let (send, receive) = oneshot::channel();
    let mut adapter = web(
        &scope,
        [
            data(
                json!({ "workspace": { "comments": page(vec![], Some(COMMENT_START), None, false) } }),
            ),
            data(
                json!({ "workspace": { "commentChanges": page(comment_updates(15), None, Some(CHANGE_END), true) } }),
            ),
            Response::Pending(receive),
        ],
    );
    let mut panel = CommentPanelSession::default();
    panel.open(scope, target());
    open_comment_snapshot(&mut panel, &mut adapter).await;
    {
        let mut recovery = pin!(panel.sync_changes(&mut adapter, 15));
        assert!(
            recovery
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        panel.close();
        assert!(send.send(reply(json!({ "data": {
            "workspace": { "comments": page(vec![thread("c1", vec![])], None, Some(COMMENT_END), true) }
        }}))).is_ok());
        assert!(recovery.await.is_none());
    }
    assert_eq!(adapter.into_transport().requests.len(), 3);
}

#[tokio::test]
async fn notifications_decode_targets_and_support_paging_and_both_read_mutations() {
    let scope = scope("alice");
    let mut adapter = web(
        &scope,
        [
            data(
                json!({"currentUser": {"notifications": page(vec![notification()], None, Some(INBOX_END), true)}}),
            ),
            data(json!({"currentUser": {"notifications": page(vec![], None, None, false)}})),
            data(json!({"readNotification": true})),
            data(json!({"readAllNotifications": true})),
        ],
    );
    let mut inbox = NotificationInboxSession::default();
    inbox.open(scope);
    let request = inbox.request().unwrap();
    let first = inbox.list_query(99).unwrap();
    let page = request
        .run(|| adapter.list_notifications(request.scope(), &first))
        .await
        .unwrap()
        .unwrap();
    assert!(inbox.accept_list_page(&request, &first, &page));
    assert_eq!(page.total_count, 3);
    let first_item = &page.items[0];
    assert_eq!(first_item.id, "n1");
    assert_eq!(first_item.kind, NotificationKind::CommentMention);
    assert_eq!(first_item.level, NotificationLevel::High);
    assert_eq!(
        first_item.target,
        NotificationTarget {
            workspace_id: Some("ws".into()),
            workspace_name: None,
            doc_id: Some("doc".into()),
            doc_title: Some("Design Notes".into()),
            doc_mode: Some(NotificationDocMode::Edgeless),
            block_id: Some("b1".into()),
            element_id: Some("e1".into()),
            comment_id: Some("c1".into()),
            invite_id: None,
        }
    );
    assert!(!first_item.read);

    let next = inbox.list_query(99).unwrap();
    let page = adapter
        .list_notifications(request.scope(), &next)
        .await
        .unwrap();
    assert!(inbox.accept_list_page(&request, &next, &page));
    assert!(inbox.list_query(30).is_none());
    assert!(
        adapter
            .read_notification(request.scope(), "n1")
            .await
            .unwrap()
    );
    assert!(
        adapter
            .read_all_notifications(request.scope())
            .await
            .unwrap()
    );

    verify_requests(
        adapter,
        &[
            (
                "listNotifications",
                document!("list-notifications"),
                json!({"pagination": {"first": 30}}),
            ),
            (
                "listNotifications",
                document!("list-notifications"),
                json!({"pagination": {"first": 30, "after": INBOX_END}}),
            ),
            (
                "readNotification",
                document!("read-notification"),
                json!({"id": "n1"}),
            ),
            (
                "readAllNotifications",
                document!("read-all-notifications"),
                json!({}),
            ),
        ],
    );
}

#[tokio::test]
async fn permission_errors_and_account_binding_block_comment_and_notification_operations() {
    let scope = scope("alice");
    let denied = || {
        Response::Data(reply(json!({
            "data": null, "errors": [{"message": "Forbidden", "extensions": {"name": "FORBIDDEN"}}]
        })))
    };
    let mut adapter = web(&scope, [denied(), denied(), denied()]);
    let first = PageQuery::new(None, 30);
    assert_eq!(
        adapter.list_comments(&scope, &target(), &first).await,
        Err(RemoteError::PermissionRevoked)
    );
    assert_eq!(
        adapter
            .list_comment_changes(&scope, &target(), &first)
            .await,
        Err(RemoteError::PermissionRevoked)
    );
    assert_eq!(
        adapter.read_notification(&scope, "n1").await,
        Err(RemoteError::PermissionRevoked)
    );
    let other = AccountScope {
        user_id: "bob".into(),
        ..scope
    };
    assert_eq!(
        adapter.list_notifications(&other, &first).await,
        Err(RemoteError::SessionExpired)
    );
    assert_eq!(
        adapter.delete_comment(&other, "c1").await,
        Err(RemoteError::SessionExpired)
    );
    assert_eq!(adapter.into_transport().requests.len(), 3);
}

#[tokio::test]
async fn closed_comment_panel_sends_no_follow_up_and_discards_in_flight_reply() {
    let scope = scope("alice");
    let mut panel = CommentPanelSession::default();
    panel.open(scope.clone(), target());
    let (request, target) = panel.request().unwrap();
    let query = panel.list_query(30).unwrap();
    let (sender, receiver) = oneshot::channel();
    let mut adapter = web(&scope, [Response::Pending(receiver)]);
    {
        let in_flight = request.run(|| adapter.list_comments(&scope, &target, &query));
        let mut in_flight = pin!(in_flight);
        assert_eq!(
            in_flight
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        );
        panel.close();
        assert!(panel.request().is_none());
        assert!(panel.list_query(30).is_none());
        assert!(panel.changes_query(30).is_none());
        let response =
            reply(json!({"data":{"workspace":{"comments":page(vec![], None, None, false)}}}));
        assert!(sender.send(response).is_ok());
        assert!(in_flight.await.is_none());
    }
    assert!(
        request
            .run(|| adapter.list_comment_changes(&scope, &target, &query))
            .await
            .is_none()
    );
    panel.open(scope, target);
    assert!(!panel.accepts(&request));
    assert_eq!(adapter.into_transport().requests.len(), 1);
}

#[tokio::test]
async fn switching_inbox_accounts_discards_late_read_receipts() {
    let alice = scope("alice");
    let bob = scope("bob");
    let mut inbox = NotificationInboxSession::default();
    inbox.open(alice.clone());
    let request = inbox.request().unwrap();
    let (sender, receiver) = oneshot::channel();
    let mut adapter = web(&alice, [Response::Pending(receiver)]);
    {
        let in_flight = request.run(|| adapter.read_all_notifications(request.scope()));
        let mut in_flight = pin!(in_flight);
        assert_eq!(
            in_flight
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        );
        inbox.open(bob.clone());
        assert!(!inbox.accepts(&request));
        assert_eq!(inbox.request().unwrap().scope(), &bob);
        assert!(
            sender
                .send(reply(json!({"data":{"readAllNotifications":true}})))
                .is_ok()
        );
        assert!(in_flight.await.is_none());
    }
    inbox.close();
    assert!(inbox.request().is_none());
    assert!(inbox.list_query(30).is_none());
    assert_eq!(adapter.into_transport().requests.len(), 1);
}

#[tokio::test]
async fn notifications_decode_all_variants_and_target_fields() {
    let scope = scope("alice");
    let cases = [
        (
            "Comment",
            "Default",
            json!({
                "workspaceId": "ws-1",
                "doc": {
                    "id": "doc-1",
                    "title": "Spec",
                    "mode": "page",
                    "blockId": "blk-1",
                    "elementId": "el-1",
                },
                "commentId": "cmt-1",
            }),
            NotificationKind::Comment,
            NotificationLevel::Default,
            NotificationTarget {
                workspace_id: Some("ws-1".into()),
                doc_id: Some("doc-1".into()),
                doc_title: Some("Spec".into()),
                doc_mode: Some(NotificationDocMode::Page),
                block_id: Some("blk-1".into()),
                element_id: Some("el-1".into()),
                comment_id: Some("cmt-1".into()),
                ..Default::default()
            },
        ),
        (
            "CommentMention",
            "High",
            json!({
                "workspace": { "id": "ws-2", "name": "Product" },
                "doc": { "id": "doc-2", "title": "Board", "mode": "edgeless" },
                "commentId": "cmt-2",
            }),
            NotificationKind::CommentMention,
            NotificationLevel::High,
            NotificationTarget {
                workspace_id: Some("ws-2".into()),
                workspace_name: Some("Product".into()),
                doc_id: Some("doc-2".into()),
                doc_title: Some("Board".into()),
                doc_mode: Some(NotificationDocMode::Edgeless),
                comment_id: Some("cmt-2".into()),
                ..Default::default()
            },
        ),
        (
            "Mention",
            "Low",
            json!({
                "workspaceId": "ws-3",
                "doc": { "id": "doc-3", "title": "", "mode": "unknown", "blockId": "" },
            }),
            NotificationKind::Mention,
            NotificationLevel::Low,
            NotificationTarget {
                workspace_id: Some("ws-3".into()),
                doc_id: Some("doc-3".into()),
                ..Default::default()
            },
        ),
        (
            "Invitation",
            "Min",
            json!({ "workspaceId": "ws-4", "inviteId": "inv-1" }),
            NotificationKind::Invitation,
            NotificationLevel::Min,
            NotificationTarget {
                workspace_id: Some("ws-4".into()),
                invite_id: Some("inv-1".into()),
                ..Default::default()
            },
        ),
        (
            "InvitationAccepted",
            "None",
            json!({ "workspaceId": "ws-5" }),
            NotificationKind::InvitationAccepted,
            NotificationLevel::None,
            NotificationTarget {
                workspace_id: Some("ws-5".into()),
                ..Default::default()
            },
        ),
        (
            "InvitationBlocked",
            "Default",
            json!({ "workspaceId": "ws-6" }),
            NotificationKind::InvitationBlocked,
            NotificationLevel::Default,
            NotificationTarget {
                workspace_id: Some("ws-6".into()),
                ..Default::default()
            },
        ),
        (
            "InvitationRejected",
            "Default",
            json!({ "workspace": { "id": "ws-7", "name": "Ops" } }),
            NotificationKind::InvitationRejected,
            NotificationLevel::Default,
            NotificationTarget {
                workspace_id: Some("ws-7".into()),
                workspace_name: Some("Ops".into()),
                ..Default::default()
            },
        ),
        (
            "InvitationReviewApproved",
            "Default",
            json!({ "workspace": { "id": "ws-8", "name": "Design" } }),
            NotificationKind::InvitationReviewApproved,
            NotificationLevel::Default,
            NotificationTarget {
                workspace_id: Some("ws-8".into()),
                workspace_name: Some("Design".into()),
                ..Default::default()
            },
        ),
        (
            "InvitationReviewDeclined",
            "Default",
            json!({ "workspaceId": "ws-9" }),
            NotificationKind::InvitationReviewDeclined,
            NotificationLevel::Default,
            NotificationTarget {
                workspace_id: Some("ws-9".into()),
                ..Default::default()
            },
        ),
        (
            "InvitationReviewRequest",
            "Default",
            json!({ "workspace": { "id": "ws-10", "name": "Core" } }),
            NotificationKind::InvitationReviewRequest,
            NotificationLevel::Default,
            NotificationTarget {
                workspace_id: Some("ws-10".into()),
                workspace_name: Some("Core".into()),
                ..Default::default()
            },
        ),
        (
            "CustomNotice",
            "Urgent",
            json!({}),
            NotificationKind::Other("CustomNotice".into()),
            NotificationLevel::Other("Urgent".into()),
            NotificationTarget::default(),
        ),
    ];

    let nodes: Vec<_> = cases
        .iter()
        .enumerate()
        .map(|(idx, (kind, level, body, _, _, _))| {
            json!({
                "id": format!("n-{idx}"),
                "type": kind,
                "level": level,
                "read": idx % 2 == 0,
                "createdAt": TIME,
                "updatedAt": TIME,
                "body": body,
            })
        })
        .collect();
    let mut adapter = web(
        &scope,
        [data(
            json!({ "currentUser": { "notifications": page(nodes, None, None, false) } }),
        )],
    );
    let page = adapter
        .list_notifications(&scope, &PageQuery::new(None, 30))
        .await
        .unwrap();
    assert_eq!(page.items.len(), cases.len());
    for (item, (_, _, _, expected_kind, expected_level, expected_target)) in
        page.items.iter().zip(cases.iter())
    {
        assert_eq!(&item.kind, expected_kind);
        assert_eq!(&item.level, expected_level);
        assert_eq!(&item.target, expected_target);
    }
}

#[tokio::test]
async fn notifications_decode_empty_page_and_missing_body_fields() {
    let scope = scope("alice");
    let mut adapter = web(
        &scope,
        [
            data(json!({
                "currentUser": {
                    "notifications": {
                        "totalCount": 0,
                        "edges": [],
                        "pageInfo": {
                            "startCursor": null,
                            "endCursor": null,
                            "hasNextPage": false,
                            "hasPreviousPage": false
                        }
                    }
                }
            })),
            data(json!({
                "currentUser": {
                    "notifications": {
                        "totalCount": 2,
                        "edges": [
                            {
                                "cursor": "c-1",
                                "node": {
                                    "id": "n-null-body",
                                    "type": "Mention",
                                    "level": "Default",
                                    "read": false,
                                    "createdAt": TIME,
                                    "updatedAt": TIME,
                                    "body": null
                                }
                            },
                            {
                                "cursor": "c-2",
                                "node": {
                                    "id": "n-case-mode",
                                    "type": "Comment",
                                    "level": "High",
                                    "read": true,
                                    "createdAt": TIME,
                                    "updatedAt": TIME,
                                    "body": {
                                        "workspaceId": "ws-1",
                                        "doc": { "id": "d-1", "title": "Spec", "mode": "Page" }
                                    }
                                }
                            }
                        ],
                        "pageInfo": {
                            "startCursor": "c-1",
                            "endCursor": "c-2",
                            "hasNextPage": false,
                            "hasPreviousPage": false
                        }
                    }
                }
            })),
        ],
    );

    let empty = adapter
        .list_notifications(&scope, &PageQuery::new(None, 20))
        .await
        .unwrap();
    assert!(empty.items.is_empty());
    assert_eq!(empty.total_count, 0);
    assert!(!empty.has_next_page);

    let populated = adapter
        .list_notifications(&scope, &PageQuery::new(None, 20))
        .await
        .unwrap();
    assert_eq!(populated.items.len(), 2);
    assert_eq!(populated.items[0].id, "n-null-body");
    assert_eq!(populated.items[0].target, NotificationTarget::default());
    assert_eq!(
        populated.items[1].target.doc_mode,
        Some(NotificationDocMode::Page)
    );
}

#[tokio::test]
async fn doc_comment_permissions_query_decodes_flags_and_handles_missing_or_revoked_fields() {
    let scope = scope("alice");
    let cases = [
        (
            "moderator",
            json!({"workspace": {"doc": {"permissions": {
                "Doc_Update": true,
                "Doc_Comments_Read": true,
                "Doc_Comments_Create": true,
                "Doc_Comments_Moderate": true,
            }}}}),
            Ok(Some(DocCommentPermissions {
                can_update_doc: true,
                ..DocCommentPermissions::ALL
            })),
        ),
        (
            "commenter-only",
            json!({"workspace": {"doc": {"permissions": {
                "Doc_Update": false,
                "Doc_Comments_Read": true,
                "Doc_Comments_Create": true,
                "Doc_Comments_Moderate": false,
            }}}}),
            Ok(Some(DocCommentPermissions {
                can_read: true,
                can_create: true,
                can_moderate: false,
                can_update_doc: false,
            })),
        ),
        (
            "missing optional fields degrade to false",
            json!({"workspace": {"doc": {"permissions": {
                "Doc_Comments_Create": true,
                "Doc_Comments_Moderate": null,
            }}}}),
            Ok(Some(DocCommentPermissions {
                can_read: false,
                can_create: true,
                can_moderate: false,
                can_update_doc: false,
            })),
        ),
        (
            "null doc degrades to none",
            json!({"workspace": {"doc": null}}),
            Ok(Some(DocCommentPermissions::NONE)),
        ),
        (
            "null permissions degrades to none",
            json!({"workspace": {"doc": {"permissions": null}}}),
            Ok(Some(DocCommentPermissions::NONE)),
        ),
        (
            "null workspace revokes permission",
            json!({"workspace": null}),
            Err(RemoteError::PermissionRevoked),
        ),
    ];

    let mut adapter = web(
        &scope,
        cases
            .iter()
            .map(|(_, body, _)| data(body.clone()))
            .chain([data(json!({"workspace": {"doc": {"permissions": {
                "Doc_Comments_Create": "yes",
            }}}}))]),
    );
    let target = target();
    for (label, _, expected) in &cases {
        let actual = adapter.comment_permissions(&scope, &target).await;
        assert_eq!(&actual, expected, "{label}");
    }
    let bad = adapter.comment_permissions(&scope, &target).await;
    assert!(matches!(bad, Err(RemoteError::Protocol(_))));

    let tape = adapter.into_transport();
    assert!(tape.responses.is_empty());
    assert_eq!(tape.requests.len(), cases.len() + 1);
    for request in &tape.requests {
        let payload: Value = serde_json::from_slice(request.body.as_ref().unwrap()).unwrap();
        assert_eq!(payload["operationName"], "getDocRolePermissions");
        assert_eq!(
            payload["variables"],
            json!({"workspaceId": "ws", "docId": "doc"})
        );
        let query = payload["query"].as_str().unwrap();
        assert!(query.contains("Doc_Comments_Read"));
        assert!(query.contains("Doc_Comments_Create"));
        assert!(query.contains("Doc_Comments_Moderate"));
    }
}
