use std::collections::VecDeque;

use affine_client::remote::{
    AcceptInviteOutcome, DocHistoryEntry, DocHistoryPort, DocPublicationPort, DocShareState,
    InviteConfirmationReason, InviteEntryStatus, InviteLinkTtl, InviteToken, MemberInviteStatus,
    MemberQuery, MemberUserId, PublicDocAddress, PublicDocReader, PublicDocViewMode, RemoteError,
    RemoteFuture, RemoteResult, WorkspaceMembersPort, WorkspaceRole,
};
use affine_compat_v027::{
    CompatV027Adapter, CompatV027PublicReader,
    api_client::{ApiClientKind, ApiHttpMethod},
    http::{
        CredentialsMode, HttpClient, NativeClient, NativePlatform, RawHttpRequest, RawHttpResponse,
        RawHttpTransport,
    },
};
use affine_store::{AccountScope, blob::compute_blob_key};
use serde_json::{Value, json};

const ORIGIN: &str = "https://team.example.com";
const NOW: i64 = 1_700_000_000_000;
const NOW_TS: &str = "2023-11-14T22:13:20.000Z";
const NOW_RIIR: &str = "2023-11-14T22:13:20+00:00";

#[derive(Default)]
struct Tape {
    requests: Vec<RawHttpRequest>,
    replies: VecDeque<RemoteResult<RawHttpResponse>>,
    before_accept: Option<RemoteResult<RawHttpResponse>>,
}

impl RawHttpTransport for Tape {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        let before_accept = self.requests.is_empty()
            && self.before_accept.is_some()
            && graphql_body(&request)["operationName"] == "getInviteInfo";
        self.requests.push(request);
        Box::pin(async move {
            if before_accept {
                return self.before_accept.take().expect("preview fixture");
            }
            self.replies.pop_front().expect("unexpected HTTP request")
        })
    }
}

fn response(status: u16, headers: &[(&str, &str)], body: Vec<u8>) -> RemoteResult<RawHttpResponse> {
    Ok(RawHttpResponse {
        status,
        headers: headers
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect(),
        body,
    })
}

fn data(value: Value) -> RemoteResult<RawHttpResponse> {
    response(200, &[], json!({ "data": value }).to_string().into_bytes())
}

/// A GraphQL error as the TypeScript and Rust servers send it.
fn graphql_error(name: &str, kind: &str, status: u16) -> RemoteResult<RawHttpResponse> {
    let body = json!({
        "data": null,
        "errors": [{
            "message": "failed",
            "extensions": { "status": status, "code": "Error", "type": kind, "name": name }
        }]
    });
    response(200, &[], body.to_string().into_bytes())
}

fn scope() -> AccountScope {
    AccountScope {
        origin: ORIGIN.parse().unwrap(),
        user_id: "alice".into(),
    }
}

fn adapter(
    replies: impl IntoIterator<Item = RemoteResult<RawHttpResponse>>,
) -> CompatV027Adapter<Tape> {
    bound_adapter(Tape {
        replies: replies.into_iter().collect(),
        ..Tape::default()
    })
}

fn bound_adapter(tape: Tape) -> CompatV027Adapter<Tape> {
    let mut adapter = CompatV027Adapter::new(
        tape,
        HttpClient::Native(NativeClient {
            installation_id: "installation".into(),
            platform: NativePlatform::Android,
            device_name: None,
        }),
        NOW,
    );
    adapter.bind_bearer(Some((scope(), "access-fixture".into())));
    adapter
}

fn graphql_body(request: &RawHttpRequest) -> Value {
    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap()
}

fn operations(tape: &Tape) -> Vec<String> {
    tape.requests
        .iter()
        .map(|request| {
            graphql_body(request)["operationName"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn header<'a>(request: &'a RawHttpRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn doc(public: bool, mode: &str) -> Value {
    json!({
        "id": "doc-1",
        "mode": mode,
        "public": public,
        "permissions": { "Doc_Publish": true, "Doc_Unpublish": public }
    })
}

fn share(public: bool, mode: PublicDocViewMode) -> DocShareState {
    DocShareState {
        doc_id: "doc-1".into(),
        public,
        mode,
        can_publish: true,
        can_unpublish: public,
    }
}

#[tokio::test]
async fn workspace_capabilities_read_team_for_collaborator() {
    let mut adapter = adapter([data(json!({
        "serverConfig": { "type": "Affine" },
        "workspace": {
            "role": "Collaborator", "team": true, "memberCount": 3,
            "permissions": {
                "Workspace_Users_Read": true,
                "Workspace_Users_Manage": false,
                "Workspace_Administrators_Manage": false,
                "Workspace_TransferOwner": false
            },
            "quota": { "memberLimit": 10 }
        }
    }))]);
    let capabilities = adapter
        .workspace_capabilities(&scope(), "ws")
        .await
        .unwrap();
    assert!(capabilities.is_team);
    assert!(!capabilities.is_owner && !capabilities.is_admin);
    let tape = adapter.into_transport();
    let request = graphql_body(&tape.requests[0]);
    let query = request["query"].as_str().unwrap();
    assert!(query.split_whitespace().any(|field| field == "team"));
}

#[tokio::test]
async fn capabilities_and_member_pages_read_both_server_dialects() {
    let scope = scope();
    let permissions = json!({
        "Workspace_Users_Read": true,
        "Workspace_Users_Manage": true,
        "Workspace_Administrators_Manage": false,
        "Workspace_TransferOwner": false
    });
    // The TypeScript server sends `createdAt` and `hasPassword`. The Rust server sends null.
    // A third member in the reply tells that another page exists.
    let members = |created: Value, password: Value, more: bool| {
        let mut list = vec![
            json!({ "id": "bob", "name": "Bob", "email": "bob@example.com", "avatarUrl": null,
              "role": "Admin", "status": "Accepted", "createdAt": created, "hasPassword": password }),
            json!({ "id": "lin", "name": null, "email": "lin@example.com", "avatarUrl": null,
              "role": "Collaborator", "status": "UnderReview", "createdAt": null, "hasPassword": null }),
        ];
        if more {
            list.push(
                json!({ "id": "kai", "name": null, "email": null, "avatarUrl": null,
              "role": "External", "status": "Pending", "createdAt": null, "hasPassword": null }),
            );
        }
        json!({ "workspace": { "memberCount": 3, "members": list } })
    };
    let member = |index: usize| {
        json!({ "id": format!("user-{index}"), "name": null, "email": null, "avatarUrl": null,
          "role": "Collaborator", "status": "Accepted", "createdAt": null, "hasPassword": null })
    };
    // The Rust server returns at most 500 members for any requested page size.
    let full_page: Vec<_> = (0..500).map(member).collect();
    let mut adapter = adapter([
        data(json!({
            "serverConfig": { "type": "Selfhosted" },
            "workspace": { "role": "Admin", "memberCount": 3, "permissions": permissions,
                           "quota": { "memberLimit": 10 } }
        })),
        data(json!({
            "serverConfig": { "type": "Affine" },
            "workspace": { "role": "Owner", "memberCount": 3, "permissions": permissions,
                           "quota": { "memberLimit": 3 } }
        })),
        data(members(json!(NOW_TS), json!(true), true)),
        data(members(Value::Null, Value::Null, false)),
        data(members(Value::Null, Value::Null, true)),
        data(json!({ "workspace": { "memberCount": 501, "members": full_page } })),
    ]);

    let selfhosted = adapter.workspace_capabilities(&scope, "ws").await.unwrap();
    assert!(selfhosted.is_selfhosted && selfhosted.is_admin && !selfhosted.is_owner);
    assert!(!selfhosted.is_team);
    assert!(selfhosted.users_read && selfhosted.users_manage);
    assert!(!selfhosted.administrators_manage && !selfhosted.transfer_owner);
    assert_eq!(
        (selfhosted.seat_limit, selfhosted.member_count),
        (Some(10), 3)
    );
    let cloud = adapter.workspace_capabilities(&scope, "ws").await.unwrap();
    assert!(!cloud.is_selfhosted && cloud.is_owner);
    assert_eq!(cloud.seat_limit, Some(3));

    for (skip, search, created_at, has_password, has_more) in [
        (0, None, Some(NOW), Some(true), true),
        (1, None, None, None, false),
        (0, Some("li"), None, None, true),
    ] {
        let page = adapter
            .list_members(
                &scope,
                "ws",
                MemberQuery {
                    skip,
                    take: 2,
                    query: search.map(str::to_owned),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            (page.total_count, page.has_more),
            (3, has_more),
            "{skip} {search:?}"
        );
        let bob = &page.members[0];
        assert_eq!(bob.user_id.as_deref(), Some("bob"));
        assert_eq!(
            (bob.role, bob.status),
            (WorkspaceRole::Admin, MemberInviteStatus::Accepted)
        );
        assert_eq!(
            (bob.created_at_ms, bob.has_password),
            (created_at, has_password)
        );
        let lin = &page.members[1];
        assert_eq!(
            (lin.role, lin.status),
            (WorkspaceRole::Collaborator, MemberInviteStatus::UnderReview)
        );
        assert_eq!(page.members.len(), 2, "{skip} {search:?}");
    }

    let large = MemberQuery {
        skip: 0,
        take: 501,
        query: None,
    };
    let page = adapter.list_members(&scope, "ws", large).await.unwrap();
    assert!(page.has_more);
    assert_eq!(page.members.len(), 499);
    assert_eq!(page.members[498].user_id.as_deref(), Some("user-498"));

    let tape = adapter.into_transport();
    let listed = graphql_body(&tape.requests[4])["variables"].clone();
    assert_eq!(
        listed,
        json!({ "id": "ws", "skip": 0, "take": 3, "query": "li" })
    );
    assert_eq!(graphql_body(&tape.requests[5])["variables"]["take"], 500);
    assert!(
        tape.requests
            .iter()
            .all(|request| header(request, "authorization") == Some("Bearer access-fixture"))
    );
}

#[tokio::test]
async fn invites_links_and_member_changes_send_the_frozen_operations() {
    let scope = scope();
    let link = json!({ "link": "https://team.example.com/invite/abc", "expireTime": NOW_TS });
    let mut adapter = adapter([
        data(json!({ "inviteMembers": [
            { "email": "a@example.com", "inviteId": "i-1", "error": null },
            { "email": "b@example.com", "inviteId": null,
              "error": { "name": "ALREADY_IN_SPACE", "type": "ACTION_FORBIDDEN", "status": 403 } },
            { "email": "c@example.com", "inviteId": null, "error": null }
        ]})),
        data(json!({ "workspace": { "inviteLink": null } })),
        data(json!({ "createInviteLink": link })),
        data(json!({ "workspace": { "inviteLink":
            { "link": "https://team.example.com/invite/abc", "expireTime": NOW_RIIR } } })),
        data(json!({ "revokeInviteLink": false })),
        data(json!({ "approveMember": true })),
        data(json!({ "grantMember": true })),
        data(json!({ "grantMember": true })),
        data(json!({ "grantMember": true })),
        data(json!({ "revokeMember": true })),
        data(json!({ "leaveWorkspace": true })),
    ]);
    let emails = ["a@example.com", "b@example.com", "c@example.com"].map(String::from);
    let outcomes = adapter
        .invite_by_emails(&scope, "ws", &emails)
        .await
        .unwrap();
    let statuses: Vec<_> = outcomes.into_iter().map(|outcome| outcome.status).collect();
    assert_eq!(statuses[0], InviteEntryStatus::Invited);
    assert_eq!(
        statuses[1],
        InviteEntryStatus::Failed(RemoteError::AlreadyMember)
    );
    assert!(matches!(
        statuses[2],
        InviteEntryStatus::Failed(RemoteError::Protocol(_))
    ));

    assert!(
        adapter
            .get_invite_link(&scope, "ws")
            .await
            .unwrap()
            .is_none()
    );
    let created = adapter
        .create_invite_link(&scope, "ws", InviteLinkTtl::ThreeDays)
        .await
        .unwrap();
    assert_eq!(created.expire_at_ms, NOW);
    let read = adapter
        .get_invite_link(&scope, "ws")
        .await
        .unwrap()
        .unwrap();
    assert!(read.link == created.link && read.expire_at_ms == NOW);
    adapter.revoke_invite_link(&scope, "ws").await.unwrap();

    let bob = MemberUserId("bob".into());
    adapter.approve_member(&scope, "ws", &bob).await.unwrap();
    for role in [WorkspaceRole::Admin, WorkspaceRole::Collaborator] {
        adapter
            .update_member_role(&scope, "ws", &bob, role)
            .await
            .unwrap();
    }
    adapter
        .transfer_ownership(&scope, "ws", &bob)
        .await
        .unwrap();
    adapter.revoke_member(&scope, "ws", &bob).await.unwrap();
    adapter.leave_workspace(&scope, "ws").await.unwrap();

    let tape = adapter.into_transport();
    assert_eq!(
        operations(&tape),
        [
            "inviteByEmails",
            "getInviteLink",
            "createInviteLink",
            "getInviteLink",
            "revokeInviteLink",
            "approveWorkspaceTeamMember",
            "grantWorkspaceTeamMember",
            "grantWorkspaceTeamMember",
            "grantWorkspaceTeamMember",
            "revokeMemberPermission",
            "leaveWorkspace",
        ]
    );
    let variables = |index: usize| graphql_body(&tape.requests[index])["variables"].clone();
    assert_eq!(variables(2)["expireTime"], "ThreeDays");
    for (index, permission) in [(6, "Admin"), (7, "Collaborator"), (8, "Owner")] {
        assert_eq!(
            variables(index),
            json!({ "workspaceId": "ws", "userId": "bob", "permission": permission })
        );
    }
}

#[tokio::test]
async fn member_role_update_rejects_owner_and_external_before_any_request() {
    let mut adapter = adapter([]);
    let bob = MemberUserId("bob".into());
    for role in [WorkspaceRole::Owner, WorkspaceRole::External] {
        let error = adapter
            .update_member_role(&scope(), "ws", &bob, role)
            .await
            .unwrap_err();
        assert!(matches!(error, RemoteError::Protocol(_)), "{role:?}");
    }
    assert!(adapter.into_transport().requests.is_empty());
}

fn invite_info(status: Value) -> RemoteResult<RawHttpResponse> {
    data(json!({ "getInviteInfo": {
        "workspace": { "id": "ws", "name": "Notes" },
        "user": { "name": "Lin" },
        "invitee": { "email": "alice@example.com" },
        "status": status
    }}))
}

#[tokio::test]
async fn invite_preview_keeps_a_missing_status() {
    let scope = scope();
    let token = InviteToken::new("invite-1");
    for (wire, status) in [
        (Value::Null, None),
        (json!("Pending"), Some(MemberInviteStatus::Pending)),
        (json!("UnderReview"), Some(MemberInviteStatus::UnderReview)),
        (json!("Accepted"), Some(MemberInviteStatus::Accepted)),
    ] {
        let mut adapter = adapter([invite_info(wire)]);
        let preview = adapter.preview_invite(&scope, &token).await.unwrap();
        assert_eq!(preview.status, status);
        assert_eq!(preview.workspace_id, "ws");
        assert_eq!(preview.workspace_name.as_deref(), Some("Notes"));
        assert_eq!(preview.inviter_name.as_deref(), Some("Lin"));
        assert_eq!(preview.email.as_deref(), Some("alice@example.com"));
    }
}

#[tokio::test]
async fn acceptance_preserves_explicit_review_and_seat_status() {
    let scope = scope();
    let token = InviteToken::new("invite-1");
    for (wire, expected) in [
        ("UnderReview", MemberInviteStatus::UnderReview),
        ("NeedMoreSeat", MemberInviteStatus::NeedMoreSeat),
        ("Accepted", MemberInviteStatus::Accepted),
    ] {
        let mut adapter = adapter([
            invite_info(Value::Null),
            data(json!({ "acceptInviteById": true })),
            invite_info(json!(wire)),
        ]);
        assert_eq!(adapter.accept_invite(&scope, &token).await, Ok(expected));
        let tape = adapter.into_transport();
        assert_eq!(
            operations(&tape),
            ["getInviteInfo", "acceptInviteByInviteId", "getInviteInfo"]
        );
        for request in &tape.requests {
            assert_eq!(
                graphql_body(request)["variables"],
                json!({ "inviteId": "invite-1" })
            );
        }
    }
}

#[tokio::test]
async fn acceptance_checks_membership_for_missing_invitation_or_status() {
    let scope = scope();
    let token = InviteToken::new("invite-1");
    for after_accept in [
        || graphql_error("INVALID_INVITATION", "INVALID_INPUT", 400),
        || response(404, &[], Vec::new()),
        || invite_info(Value::Null),
    ] {
        for (id, expected) in [
            (
                "unrelated-workspace",
                Err(RemoteError::InvalidOrExpiredInvite),
            ),
            ("ws", Ok(MemberInviteStatus::Accepted)),
        ] {
            let mut adapter = bound_adapter(Tape {
                before_accept: Some(invite_info(json!("Pending"))),
                replies: VecDeque::from([
                    data(json!({ "acceptInviteById": true })),
                    after_accept(),
                    data(json!({ "workspaces": [{
                    "id": id, "role": "Collaborator",
                    "permissions": { "Workspace_CreateDoc": true }
                }] })),
                ]),
                ..Tape::default()
            });
            assert_eq!(adapter.accept_invite(&scope, &token).await, expected);
            let tape = adapter.into_transport();
            assert_eq!(
                operations(&tape),
                [
                    "getInviteInfo",
                    "acceptInviteByInviteId",
                    "getInviteInfo",
                    "listWorkspaces"
                ]
            );
            for request in &tape.requests {
                assert_eq!(
                    header(request, "authorization"),
                    Some("Bearer access-fixture")
                );
            }
        }
    }
}

#[tokio::test]
async fn acceptance_propagates_confirmation_and_membership_lookup_errors() {
    let scope = scope();
    let token = InviteToken::new("invite-1");
    for (reply, expected) in [
        (
            (|| response(429, &[("Retry-After", "7")], Vec::new())) as fn() -> _,
            RemoteError::RateLimited {
                retry_after_ms: Some(7_000),
            },
        ),
        (
            || response(503, &[], Vec::new()),
            RemoteError::TransientNetwork,
        ),
        (
            || Err(RemoteError::TransientNetwork),
            RemoteError::TransientNetwork,
        ),
    ] {
        for verify_membership in [false, true] {
            let mut replies = vec![
                invite_info(Value::Null),
                data(json!({ "acceptInviteById": true })),
            ];
            if verify_membership {
                replies.push(graphql_error("NOT_FOUND", "RESOURCE_NOT_FOUND", 404));
            }
            replies.push(reply());
            let count = replies.len();
            let mut adapter = adapter(replies);
            assert_eq!(
                adapter.accept_invite(&scope, &token).await,
                Err(expected.clone())
            );
            assert_eq!(adapter.into_transport().requests.len(), count);
        }
    }
}

#[tokio::test]
async fn acceptance_outcome_enters_readonly_pending_confirmation_on_429_503_and_disconnect_without_mutation_resend()
 {
    let scope = scope();
    let token = InviteToken::new("invite-1");
    for (reply, reason, retry_after_secs, retry_after_ms) in [
        (
            (|| response(429, &[("Retry-After", "7")], Vec::new())) as fn() -> _,
            InviteConfirmationReason::RateLimited,
            Some(7),
            Some(7_000),
        ),
        (
            || response(503, &[], Vec::new()),
            InviteConfirmationReason::TransientNetwork,
            None,
            None,
        ),
        (
            || Err(RemoteError::TransientNetwork),
            InviteConfirmationReason::TransientNetwork,
            None,
            None,
        ),
    ] {
        for verify_membership in [false, true] {
            for known_ws in [Some("ws"), None] {
                let mut replies = Vec::new();
                if known_ws.is_none() {
                    replies.push(invite_info(Value::Null));
                }
                replies.push(data(json!({ "acceptInviteById": true })));
                if verify_membership {
                    replies.push(graphql_error("NOT_FOUND", "RESOURCE_NOT_FOUND", 404));
                }
                replies.push(reply());
                // Follow-up read-only confirmation succeeds without re-sending the mutation.
                if verify_membership {
                    replies.push(graphql_error("NOT_FOUND", "RESOURCE_NOT_FOUND", 404));
                    replies.push(data(json!({ "workspaces": [{
                        "id": "ws",
                        "role": "Collaborator",
                        "permissions": { "Workspace_CreateDoc": true }
                    }] })));
                } else {
                    replies.push(invite_info(json!("UnderReview")));
                }

                let mut adapter = adapter(replies);
                let outcome = adapter
                    .accept_invite_outcome(&scope, &token, known_ws)
                    .await
                    .unwrap();
                assert_eq!(
                    outcome,
                    AcceptInviteOutcome::PendingConfirmation {
                        scope: scope.clone(),
                        workspace_id: "ws".into(),
                        reason,
                        retry_after_secs,
                        retry_after_ms,
                    }
                );
                assert_eq!(outcome.retry_after_secs(), retry_after_secs);

                let confirmed = adapter
                    .confirm_invite_acceptance(&scope, &token, outcome.workspace_id())
                    .await
                    .unwrap();
                let expected_confirmed = if verify_membership {
                    AcceptInviteOutcome::Accepted {
                        workspace_id: "ws".into(),
                    }
                } else {
                    AcceptInviteOutcome::PendingReview {
                        workspace_id: "ws".into(),
                        status: MemberInviteStatus::UnderReview,
                    }
                };
                assert_eq!(confirmed, expected_confirmed);

                let tape = adapter.into_transport();
                let ops = operations(&tape);
                let accept_count = ops
                    .iter()
                    .filter(|op| op.as_str() == "acceptInviteByInviteId")
                    .count();
                assert_eq!(accept_count, 1, "mutation must run at most once: {ops:?}");
                if known_ws.is_some() {
                    assert_eq!(ops[0], "acceptInviteByInviteId");
                } else {
                    assert_eq!(ops[0], "getInviteInfo");
                    assert_eq!(ops[1], "acceptInviteByInviteId");
                }
            }
        }
    }

    // Without a write receipt, 429 or 503 on the mutation itself stays an error.
    for reply in [
        response(429, &[("Retry-After", "5")], Vec::new()),
        response(503, &[], Vec::new()),
    ] {
        let mut adapter = adapter([reply]);
        assert!(
            adapter
                .accept_invite_outcome(&scope, &token, Some("ws"))
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn acceptance_outcome_distinguishes_review_seat_accepted_and_account_mismatch() {
    let scope = scope();
    let token = InviteToken::new("invite-1");

    // 1. Under review statuses (`UnderReview`, `Pending`, `NeedMoreSeatAndReview`, `AllocatingSeat`).
    for status in [
        ("UnderReview", MemberInviteStatus::UnderReview),
        ("Pending", MemberInviteStatus::Pending),
        (
            "NeedMoreSeatAndReview",
            MemberInviteStatus::NeedMoreSeatAndReview,
        ),
        ("AllocatingSeat", MemberInviteStatus::AllocatingSeat),
    ] {
        let mut adapter = adapter([
            data(json!({ "acceptInviteById": true })),
            invite_info(json!(status.0)),
        ]);
        let outcome = adapter
            .accept_invite_outcome(&scope, &token, Some("ws"))
            .await
            .unwrap();
        assert_eq!(
            outcome,
            AcceptInviteOutcome::PendingReview {
                workspace_id: "ws".into(),
                status: status.1,
            }
        );
        let tape = adapter.into_transport();
        assert_eq!(
            operations(&tape),
            ["acceptInviteByInviteId", "getInviteInfo"]
        );
    }

    // 2. Seat limit reached (`NeedMoreSeat`).
    let mut seat_adapter = adapter([
        data(json!({ "acceptInviteById": true })),
        invite_info(json!("NeedMoreSeat")),
    ]);
    assert_eq!(
        seat_adapter
            .accept_invite_outcome(&scope, &token, Some("ws"))
            .await
            .unwrap(),
        AcceptInviteOutcome::NeedMoreSeat {
            workspace_id: "ws".into(),
        }
    );

    // 3. Accepted (both explicit `Accepted` status and consumed invite via `listWorkspaces`).
    let mut explicit_accepted = adapter([
        data(json!({ "acceptInviteById": true })),
        invite_info(json!("Accepted")),
    ]);
    assert_eq!(
        explicit_accepted
            .accept_invite_outcome(&scope, &token, Some("ws"))
            .await
            .unwrap(),
        AcceptInviteOutcome::Accepted {
            workspace_id: "ws".into(),
        }
    );

    let mut consumed_accepted = adapter([
        data(json!({ "acceptInviteById": true })),
        graphql_error("INVALID_INVITATION", "INVALID_INPUT", 400),
        data(json!({ "workspaces": [{
            "id": "ws",
            "role": "Collaborator",
            "permissions": { "Workspace_CreateDoc": true }
        }] })),
    ]);
    assert_eq!(
        consumed_accepted
            .accept_invite_outcome(&scope, &token, Some("ws"))
            .await
            .unwrap(),
        AcceptInviteOutcome::Accepted {
            workspace_id: "ws".into(),
        }
    );

    // 4. Account mismatch on acceptance mutation.
    let mut mismatch = adapter([graphql_error(
        "INVITATION_ACCOUNT_MISMATCH",
        "ACTION_FORBIDDEN",
        403,
    )]);
    assert_eq!(
        mismatch
            .accept_invite_outcome(&scope, &token, Some("ws"))
            .await,
        Err(RemoteError::InviteAccountMismatch)
    );
    assert_eq!(
        operations(&mismatch.into_transport()),
        ["acceptInviteByInviteId"]
    );
}

#[tokio::test]
async fn acceptance_outcome_rejects_empty_workspace_id_without_mutation() {
    let scope = scope();
    let token = InviteToken::new("invite-1");
    for (known, preview_ws) in [(None, ""), (Some(""), "   ")] {
        let mut adapter = adapter([data(json!({ "getInviteInfo": {
            "workspace": { "id": preview_ws, "name": "Notes" },
            "user": { "name": "Lin" },
            "invitee": { "email": "alice@example.com" },
            "status": null
        }}))]);
        let err = adapter
            .accept_invite_outcome(&scope, &token, known)
            .await
            .unwrap_err();
        assert!(matches!(err, RemoteError::Protocol(_)));
        let tape = adapter.into_transport();
        assert_eq!(operations(&tape), ["getInviteInfo"]);
    }
}

#[tokio::test]
async fn collaboration_errors_map_to_remote_errors() {
    let scope = scope();
    let token = InviteToken::new("invite-1");
    let rest_error = |name: &str, kind: &str, status: u16, headers: &[(&str, &str)]| {
        let body = json!({ "status": status, "code": "Error", "type": kind, "name": name });
        response(status, headers, body.to_string().into_bytes())
    };
    let cases = [
        (
            graphql_error("MEMBER_QUOTA_EXCEEDED", "QUOTA_EXCEEDED", 402),
            RemoteError::SeatLimitExceeded,
        ),
        (
            graphql_error("NO_MORE_SEAT", "BAD_REQUEST", 400),
            RemoteError::SeatLimitExceeded,
        ),
        (
            graphql_error("OWNER_CAN_NOT_LEAVE_WORKSPACE", "ACTION_FORBIDDEN", 403),
            RemoteError::OwnerCannotLeave,
        ),
        (
            graphql_error("INVALID_INVITATION", "INVALID_INPUT", 400),
            RemoteError::InvalidOrExpiredInvite,
        ),
        (
            graphql_error("NOT_FOUND", "RESOURCE_NOT_FOUND", 404),
            RemoteError::InvalidOrExpiredInvite,
        ),
        (
            graphql_error("LINK_EXPIRED", "BAD_REQUEST", 400),
            RemoteError::InvalidOrExpiredInvite,
        ),
        (
            graphql_error("INVITATION_ACCOUNT_MISMATCH", "ACTION_FORBIDDEN", 403),
            RemoteError::InviteAccountMismatch,
        ),
        (
            graphql_error("ALREADY_IN_SPACE", "ACTION_FORBIDDEN", 403),
            RemoteError::AlreadyMember,
        ),
        (
            graphql_error("SPACE_ACCESS_DENIED", "NO_PERMISSION", 403),
            RemoteError::PermissionRevoked,
        ),
        (
            rest_error("ACCESS_TOKEN_EXPIRED", "AUTHENTICATION_REQUIRED", 401, &[]),
            RemoteError::SessionExpired,
        ),
        (
            rest_error(
                "TOO_MANY_REQUEST",
                "TOO_MANY_REQUESTS",
                429,
                &[("Retry-After", "7")],
            ),
            RemoteError::RateLimited {
                retry_after_ms: Some(7_000),
            },
        ),
    ];
    for (reply, expected) in cases {
        let label = format!("{expected:?}");
        let mut adapter = adapter([invite_info(Value::Null), reply]);
        let error = adapter.accept_invite(&scope, &token).await.unwrap_err();
        assert_eq!(error, expected, "{label}");
    }

    for (name, expected) in [
        ("USER_NOT_FOUND", RemoteError::AccountDeleted),
        (
            "WORKSPACE_PERMISSION_NOT_FOUND",
            RemoteError::PermissionRevoked,
        ),
    ] {
        let mut adapter = adapter([
            invite_info(Value::Null),
            data(json!({"acceptInviteById": true})),
            rest_error(name, "RESOURCE_NOT_FOUND", 404, &[]),
        ]);
        assert_eq!(adapter.accept_invite(&scope, &token).await, Err(expected));
        assert_eq!(adapter.into_transport().requests.len(), 3);
    }

    // Outside an invitation, `NOT_FOUND` is not an invitation error.
    let mut adapter = adapter([graphql_error("NOT_FOUND", "RESOURCE_NOT_FOUND", 404)]);
    let error = adapter.leave_workspace(&scope, "ws").await.unwrap_err();
    assert!(matches!(error, RemoteError::Protocol(_)));
}

#[tokio::test]
async fn publication_returns_the_server_confirmed_share_state() {
    let scope = scope();
    let mut adapter = adapter([
        data(json!({ "workspace": { "doc": doc(false, "Page") } })),
        data(json!({ "publishDoc": doc(true, "Edgeless") })),
        data(json!({ "revokePublicDoc": doc(false, "Edgeless") })),
        graphql_error("DOC_IS_NOT_PUBLIC", "BAD_REQUEST", 400),
        data(json!({ "workspace": { "doc": doc(false, "Page") } })),
        data(json!({ "workspace": { "publicDocs": [
            { "id": "doc-1", "mode": "Edgeless", "updatedAt": NOW_TS },
            { "id": "doc-2", "mode": "Page", "updatedAt": null }
        ]}})),
    ]);
    let state = adapter
        .get_doc_share_state(&scope, "ws", "doc-1")
        .await
        .unwrap();
    assert_eq!(state, share(false, PublicDocViewMode::Page));
    let state = adapter
        .publish_doc(&scope, "ws", "doc-1", PublicDocViewMode::Edgeless)
        .await
        .unwrap();
    assert_eq!(state, share(true, PublicDocViewMode::Edgeless));
    let state = adapter
        .revoke_public_doc(&scope, "ws", "doc-1")
        .await
        .unwrap();
    assert_eq!(state, share(false, PublicDocViewMode::Edgeless));
    let state = adapter
        .revoke_public_doc(&scope, "ws", "doc-1")
        .await
        .unwrap();
    assert_eq!(state, share(false, PublicDocViewMode::Page));
    let listed = adapter.list_public_docs(&scope, "ws").await.unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(
        (
            listed[0].doc_id.as_str(),
            listed[0].mode,
            listed[0].updated_at_ms
        ),
        ("doc-1", PublicDocViewMode::Edgeless, Some(NOW))
    );
    assert_eq!(
        (listed[1].mode, listed[1].updated_at_ms),
        (PublicDocViewMode::Page, None)
    );

    let tape = adapter.into_transport();
    assert_eq!(
        operations(&tape),
        [
            "getDocShareState",
            "publishPage",
            "revokePublicPage",
            "revokePublicPage",
            "getDocShareState",
            "getWorkspacePublicPages",
        ]
    );
    assert_eq!(
        graphql_body(&tape.requests[1])["variables"],
        json!({ "workspaceId": "ws", "pageId": "doc-1", "mode": "Edgeless" })
    );
}

fn public_address() -> PublicDocAddress {
    PublicDocAddress {
        origin: ORIGIN.parse().unwrap(),
        workspace_id: "ws".into(),
        doc_id: "doc 1".into(),
    }
}

#[tokio::test]
async fn public_reader_sends_no_credentials_and_reads_docs_and_blobs() {
    let address = public_address();
    let blob = b"image bytes".to_vec();
    let key = compute_blob_key(&blob);
    for kind in [ApiClientKind::Web, ApiClientKind::Native] {
        let tape = Tape {
            replies: VecDeque::from([
                response(
                    200,
                    &[("Publish-Mode", "edgeless"), ("ETag", "W/\"3-a\"")],
                    vec![1, 2, 3],
                ),
                response(200, &[("publish-mode", "page")], vec![1, 2, 3]),
                response(
                    200,
                    &[("content-type", "application/octet-stream")],
                    vec![4],
                ),
                response(200, &[("content-type", "image/png")], blob.clone()),
                response(200, &[("content-type", "image/png")], b"other".to_vec()),
            ]),
            ..Tape::default()
        };
        let mut reader = CompatV027PublicReader::new(tape, kind, NOW);
        let head = reader.head_public_doc(&address).await.unwrap();
        assert_eq!(head.mode, PublicDocViewMode::Edgeless);
        assert_eq!(head.etag.as_deref(), Some("W/\"3-a\""));
        let bundle = reader.fetch_public_doc(&address).await.unwrap();
        assert_eq!(bundle.mode, PublicDocViewMode::Page);
        assert_eq!(bundle.doc_update_v1, [1, 2, 3]);
        assert_eq!(bundle.public_root_update_v1, Some(vec![4]));
        let fetched = reader.fetch_public_blob(&address, &key).await.unwrap();
        assert_eq!(fetched.bytes, blob);
        assert_eq!(fetched.content_type.as_deref(), Some("image/png"));
        let mismatch = reader.fetch_public_blob(&address, &key).await.unwrap_err();
        assert!(matches!(mismatch, RemoteError::Protocol(_)));

        let tape = reader.into_transport();
        let urls: Vec<_> = tape
            .requests
            .iter()
            .map(|request| request.url.as_str())
            .collect();
        let digest = key.strip_suffix('=').unwrap();
        let blob_url = format!(
            "{ORIGIN}/api/workspaces/ws/blobs/v1/{digest}%3D?sourceType=currentDoc&docId=doc%201"
        );
        assert_eq!(
            urls,
            [
                format!("{ORIGIN}/api/workspaces/ws/public-docs/doc%201"),
                format!("{ORIGIN}/api/workspaces/ws/public-docs/doc%201"),
                format!("{ORIGIN}/api/workspaces/ws/public-docs/doc%201/root-doc"),
                blob_url.clone(),
                blob_url,
            ]
        );
        let methods: Vec<_> = tape.requests.iter().map(|request| request.method).collect();
        assert_eq!(methods[0], ApiHttpMethod::Head);
        assert!(
            methods[1..]
                .iter()
                .all(|method| *method == ApiHttpMethod::Get)
        );
        for request in &tape.requests {
            assert_eq!(request.credentials_mode, CredentialsMode::Omit);
            assert_eq!(header(request, "authorization"), None);
            assert_eq!(header(request, "cookie"), None);
        }
    }
}

#[tokio::test]
async fn public_reader_maps_revoked_docs_without_a_retry_and_allows_a_missing_root_doc() {
    let address = public_address();
    for status in [403, 404] {
        let body = json!({ "status": status, "type": "NO_PERMISSION", "name": "ACCESS_DENIED" });
        let tape = Tape {
            replies: VecDeque::from([response(status, &[], body.to_string().into_bytes())]),
            ..Tape::default()
        };
        let mut reader = CompatV027PublicReader::new(tape, ApiClientKind::Native, NOW);
        let error = reader.fetch_public_doc(&address).await.unwrap_err();
        assert_eq!(error, RemoteError::PermissionRevoked, "{status}");
        assert_eq!(reader.into_transport().requests.len(), 1, "{status}");
    }

    // Only a missing root document leaves the bundle without one.
    let rest = |status: u16, kind: &str, name: &str| {
        let body = json!({ "status": status, "type": kind, "name": name });
        response(status, &[], body.to_string().into_bytes())
    };
    for (root, expected) in [
        (rest(404, "RESOURCE_NOT_FOUND", "DOC_NOT_FOUND"), Ok(None)),
        (
            rest(403, "NO_PERMISSION", "ACCESS_DENIED"),
            Err(RemoteError::PermissionRevoked),
        ),
        (
            rest(404, "RESOURCE_NOT_FOUND", "NOT_FOUND"),
            Err(RemoteError::PermissionRevoked),
        ),
    ] {
        let tape = Tape {
            replies: VecDeque::from([
                response(200, &[("publish-mode", "page")], vec![1, 2, 3]),
                root,
            ]),
            ..Tape::default()
        };
        let mut reader = CompatV027PublicReader::new(tape, ApiClientKind::Native, NOW);
        let result = reader.fetch_public_doc(&address).await.map(|bundle| {
            assert_eq!(bundle.doc_update_v1, [1, 2, 3]);
            bundle.public_root_update_v1
        });
        assert_eq!(result, expected);
    }
}

#[tokio::test]
async fn history_pages_snapshots_and_recovery_use_server_timestamps() {
    let scope = scope();
    let history =
        |timestamp: &str| json!({ "id": "doc-1", "timestamp": timestamp, "editor": null });
    let later = "2023-11-14T22:13:21.500Z";
    let mut adapter = adapter([
        data(json!({ "workspace": { "histories": [
            { "id": "doc-1", "timestamp": later, "editor": { "name": "Lin", "avatarUrl": null } },
            history(NOW_RIIR),
            history("2023-11-14T22:13:19.000Z")
        ]}})),
        data(json!({ "workspace": { "histories": [history(NOW_TS)] } })),
        response(
            200,
            &[("content-type", "application/octet-stream")],
            vec![9, 9],
        ),
        data(json!({ "recoverDoc": NOW_TS })),
        data(json!({ "recoverDoc": later })),
    ]);
    let page = adapter
        .list_doc_histories(&scope, "ws", "doc-1", Some("2023-11-14T22:13:22.000Z"), 2)
        .await
        .unwrap();
    assert!(page.has_more);
    assert_eq!(page.entries.len(), 2);
    assert_eq!(page.entries[0].timestamp_ms, NOW + 1_500);
    assert_eq!(page.entries[0].editor_name.as_deref(), Some("Lin"));
    let entry = page.entries[1].clone();
    assert_eq!(
        (entry.timestamp_ms, entry.opaque_version_token.as_str()),
        (NOW, NOW_RIIR)
    );

    let last = adapter
        .list_doc_histories(&scope, "ws", "doc-1", None, 1)
        .await
        .unwrap();
    assert!(!last.has_more);
    assert_eq!(last.entries[0].opaque_version_token, NOW_TS);

    let snapshot = adapter
        .fetch_history_snapshot(&scope, "ws", "doc-1", &entry)
        .await
        .unwrap();
    assert_eq!(
        (snapshot.timestamp_ms, snapshot.update_v1),
        (NOW, vec![9, 9])
    );
    adapter
        .archive_before_recover(&scope, "ws", "doc-1", &entry)
        .await
        .unwrap();
    let error = adapter
        .archive_before_recover(&scope, "ws", "doc-1", &entry)
        .await
        .unwrap_err();
    assert!(matches!(error, RemoteError::Protocol(_)));
    let forged = DocHistoryEntry {
        timestamp_ms: NOW + 1,
        ..entry.clone()
    };
    let error = adapter
        .fetch_history_snapshot(&scope, "ws", "doc-1", &forged)
        .await
        .unwrap_err();
    assert!(matches!(error, RemoteError::Protocol(_)));

    let tape = adapter.into_transport();
    let variables = |index: usize| graphql_body(&tape.requests[index])["variables"].clone();
    assert_eq!(
        variables(0),
        json!({ "workspaceId": "ws", "pageDocId": "doc-1", "take": 3,
                "before": "2023-11-14T22:13:22.000Z" })
    );
    assert!(variables(1).get("before").is_none());
    assert_eq!(variables(1)["take"], 2);
    assert_eq!(
        tape.requests[2].url,
        format!(
            "{ORIGIN}/api/workspaces/ws/docs/doc-1/histories/2023-11-14T22%3A13%3A20%2B00%3A00"
        )
    );
    assert_eq!(tape.requests[2].method, ApiHttpMethod::Get);
    assert_eq!(
        header(&tape.requests[2], "authorization"),
        Some("Bearer access-fixture")
    );
    assert_eq!(
        variables(3),
        json!({ "workspaceId": "ws", "docId": "doc-1", "timestamp": NOW_RIIR })
    );
    assert_eq!(tape.requests.len(), 5);
}

#[tokio::test]
async fn member_query_skip_validates_graphql_32_bit_int_bounds() {
    let scope = scope();
    let empty_members = || data(json!({ "workspace": { "memberCount": 0, "members": [] } }));

    for (skip, should_succeed) in [
        (0_u32, true),
        (i32::MAX as u32, true),
        (i32::MAX as u32 + 1, false),
        (u32::MAX, false),
    ] {
        let replies = if should_succeed {
            vec![empty_members()]
        } else {
            Vec::new()
        };
        let mut adapter = adapter(replies);
        let result = adapter
            .list_members(
                &scope,
                "ws",
                MemberQuery {
                    skip,
                    take: 10,
                    query: None,
                },
            )
            .await;
        let tape = adapter.into_transport();
        if should_succeed {
            assert!(result.is_ok(), "skip={skip} should succeed");
            assert_eq!(tape.requests.len(), 1, "skip={skip}");
            assert_eq!(
                graphql_body(&tape.requests[0])["variables"]["skip"],
                skip,
                "skip={skip}"
            );
        } else {
            assert!(
                matches!(result, Err(RemoteError::Protocol(_))),
                "skip={skip} must be rejected locally"
            );
            assert_eq!(tape.requests.len(), 0, "skip={skip} sent an HTTP request");
        }
    }
}

#[tokio::test]
async fn history_cursors_preserve_millisecond_and_microsecond_precision_across_pages_and_recovery()
{
    let scope = scope();
    let ms_ts = "2023-11-14T22:13:21.123Z";
    let us_ts = "2023-11-14T22:13:20.123456Z";
    let older_us_ts = "2023-11-14T22:13:20.000001Z";
    let history =
        |timestamp: &str| json!({ "id": "doc-1", "timestamp": timestamp, "editor": null });

    let mut adapter = adapter([
        data(json!({ "workspace": { "histories": [
            history(ms_ts),
            history(us_ts),
            history(older_us_ts)
        ]}})),
        data(json!({ "workspace": { "histories": [history(older_us_ts)] } })),
        data(json!({ "workspace": { "histories": [history(us_ts), history(older_us_ts)] } })),
        response(
            200,
            &[("content-type", "application/octet-stream")],
            vec![7, 8],
        ),
        data(json!({ "recoverDoc": us_ts })),
    ]);

    let page1 = adapter
        .list_doc_histories(&scope, "ws", "doc-1", None, 2)
        .await
        .unwrap();
    assert!(page1.has_more);
    let tokens1: Vec<&str> = page1
        .entries
        .iter()
        .map(|entry| entry.opaque_version_token.as_str())
        .collect();
    assert_eq!(tokens1, [ms_ts, us_ts]);

    let target = page1.entries[1].clone();
    let page2 = adapter
        .list_doc_histories(&scope, "ws", "doc-1", Some(&target.opaque_version_token), 2)
        .await
        .unwrap();
    assert!(!page2.has_more);
    assert_eq!(page2.entries.len(), 1);
    assert_eq!(page2.entries[0].opaque_version_token, older_us_ts);
    assert!(
        !page2
            .entries
            .iter()
            .any(|entry| entry.opaque_version_token == target.opaque_version_token)
    );

    let ms_page = adapter
        .list_doc_histories(&scope, "ws", "doc-1", Some(ms_ts), 2)
        .await
        .unwrap();
    assert_eq!(ms_page.entries[0].opaque_version_token, us_ts);

    let snapshot = adapter
        .fetch_history_snapshot(&scope, "ws", "doc-1", &target)
        .await
        .unwrap();
    assert_eq!(
        (snapshot.timestamp_ms, snapshot.update_v1),
        (target.timestamp_ms, vec![7, 8])
    );
    adapter
        .archive_before_recover(&scope, "ws", "doc-1", &target)
        .await
        .unwrap();

    for blank in ["", "   ", "\t\n"] {
        let err = adapter
            .list_doc_histories(&scope, "ws", "doc-1", Some(blank), 2)
            .await
            .unwrap_err();
        assert!(matches!(err, RemoteError::Protocol(_)), "blank={blank:?}");
    }

    let tape = adapter.into_transport();
    assert_eq!(tape.requests.len(), 5);
    assert!(
        graphql_body(&tape.requests[0])["variables"]
            .get("before")
            .is_none()
    );
    assert_eq!(
        graphql_body(&tape.requests[1])["variables"]["before"],
        us_ts
    );
    assert_eq!(
        graphql_body(&tape.requests[2])["variables"]["before"],
        ms_ts
    );
    assert_eq!(
        tape.requests[3].url,
        format!("{ORIGIN}/api/workspaces/ws/docs/doc-1/histories/2023-11-14T22%3A13%3A20.123456Z")
    );
    assert_eq!(
        graphql_body(&tape.requests[4])["variables"],
        json!({ "workspaceId": "ws", "docId": "doc-1", "timestamp": us_ts })
    );
}

#[tokio::test]
async fn path_segment_validation_rejects_empty_and_dot_segments() {
    let scope = scope();
    let entry = DocHistoryEntry {
        timestamp_ms: NOW,
        opaque_version_token: NOW_TS.into(),
        editor_name: None,
        editor_avatar_url: None,
    };

    for invalid in ["", ".", ".."] {
        let mut hist_adapter = adapter([]);
        for (ws, doc) in [(invalid, "doc-1"), ("ws", invalid)] {
            let err = hist_adapter
                .fetch_history_snapshot(&scope, ws, doc, &entry)
                .await
                .unwrap_err();
            assert!(matches!(err, RemoteError::Protocol(_)), "{ws}/{doc}");
        }
        assert_eq!(hist_adapter.into_transport().requests.len(), 0);

        let mut reader = CompatV027PublicReader::new(Tape::default(), ApiClientKind::Native, NOW);
        for address in [
            PublicDocAddress {
                origin: ORIGIN.parse().unwrap(),
                workspace_id: invalid.into(),
                doc_id: "doc-1".into(),
            },
            PublicDocAddress {
                origin: ORIGIN.parse().unwrap(),
                workspace_id: "ws".into(),
                doc_id: invalid.into(),
            },
        ] {
            assert!(matches!(
                reader.head_public_doc(&address).await,
                Err(RemoteError::Protocol(_))
            ));
            assert!(matches!(
                reader.fetch_public_doc(&address).await,
                Err(RemoteError::Protocol(_))
            ));
        }
        assert!(matches!(
            reader.fetch_public_blob(&public_address(), invalid).await,
            Err(RemoteError::Protocol(_))
        ));
        assert_eq!(reader.into_transport().requests.len(), 0);
    }
}

#[tokio::test]
async fn revoked_member_cannot_use_any_collaboration_port() {
    let scope = scope();
    let denied = || graphql_error("SPACE_ACCESS_DENIED", "NO_PERMISSION", 403);
    let mut adapter = adapter([
        data(json!({ "leaveWorkspace": true })),
        denied(),
        denied(),
        denied(),
        denied(),
    ]);
    adapter.leave_workspace(&scope, "ws").await.unwrap();
    assert_eq!(
        adapter
            .list_members(
                &scope,
                "ws",
                MemberQuery {
                    skip: 0,
                    take: 1,
                    query: None
                }
            )
            .await
            .unwrap_err(),
        RemoteError::PermissionRevoked,
    );
    assert_eq!(
        adapter
            .publish_doc(&scope, "ws", "doc", PublicDocViewMode::Page)
            .await
            .unwrap_err(),
        RemoteError::PermissionRevoked,
    );
    assert_eq!(
        adapter
            .list_doc_histories(&scope, "ws", "doc", None, 1)
            .await
            .unwrap_err(),
        RemoteError::PermissionRevoked,
    );
    let entry = DocHistoryEntry {
        timestamp_ms: NOW,
        opaque_version_token: NOW_RIIR.into(),
        editor_name: None,
        editor_avatar_url: None,
    };
    assert_eq!(
        adapter
            .archive_before_recover(&scope, "ws", "doc", &entry)
            .await,
        Err(RemoteError::PermissionRevoked),
    );
}

#[path = "../../../client/tests/support/document_peer.rs"]
mod document_peer;

#[tokio::test]
async fn history_preview_and_forward_recovery_preserve_remote_edits() {
    use affine_client::{
        HostKind, MemoryHostBridge, SqliteWorkspaceStore,
        history::{
            HistoryPreviewSession, HistoryRevertError, HistoryRevertSession, prepare_revert,
        },
    };
    use affine_store::{
        PeerSyncEvent,
        workspace_db::{PageIdSource, WorkspaceRootDoc},
    };
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
    use document_peer::MemoryDocumentPeer;

    let scope = scope();
    let entry = DocHistoryEntry {
        timestamp_ms: NOW,
        opaque_version_token: NOW_RIIR.into(),
        editor_name: None,
        editor_avatar_url: None,
    };
    for change in ["none", "rename", "edit", "delete"] {
        let path = std::env::temp_dir().join(format!(
            "affine-history-contract-{}-{change}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        let store = SqliteWorkspaceStore::open(&path, "native", "collaboration", "ws")
            .await
            .unwrap();
        let mut session = store
            .load_workspace_session(
                &scope.user_id,
                17,
                HostKind::Native,
                "collaboration",
                ORIGIN,
                NOW,
            )
            .await
            .unwrap();
        let peer = MemoryDocumentPeer::default();
        session.bind_document_peer(Box::new(peer.clone())).unwrap();

        let mut page = PageDocSession::new("doc", 2).unwrap();
        let target_title = if change == "none" {
            "Old title"
        } else {
            "Page title"
        };
        page.add_block(
            "root",
            BlockSpec::Page {
                title: target_title.into(),
            },
            None,
            None,
            NOW as u64,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            NOW as u64,
        )
        .unwrap();
        let target = page.encode_update_v1().unwrap();
        if change == "none" {
            page.remove_text("root", "prop:title", 0, 9, NOW as u64)
                .unwrap();
            page.insert_text("root", "prop:title", 0, "Current title", NOW as u64)
                .unwrap();
        }
        page.add_block("live", BlockSpec::Divider, Some("note"), None, NOW as u64)
            .unwrap();
        store
            .persist_doc_update("doc", &page.encode_update_v1().unwrap(), NOW)
            .await
            .unwrap();
        session.register_loaded_doc("doc", page);
        let title = if change == "none" {
            "Current title"
        } else {
            "Page title"
        };
        session
            .directory()
            .lock_directory()
            .db_mut()
            .create_page(PageIdSource::Explicit("doc"), title, NOW)
            .unwrap();
        store
            .flush_session_mutations(&mut session, None, NOW)
            .await
            .unwrap();

        let mut adapter = adapter([
            response(200, &[], target),
            data(json!({ "recoverDoc": NOW_RIIR })),
        ]);
        let snapshot = adapter
            .fetch_history_snapshot(&scope, "ws", "doc", &entry)
            .await
            .unwrap();
        let before = store
            .storage()
            .get_doc_readonly("doc")
            .await
            .unwrap()
            .unwrap()
            .bin;
        let mut preview = HistoryPreviewSession::default();
        let old = preview.open("doc", &snapshot).unwrap();
        assert_eq!(old.title(), target_title);
        assert!(old.block("live").is_none());
        assert_eq!(
            store
                .storage()
                .get_doc_readonly("doc")
                .await
                .unwrap()
                .unwrap()
                .bin,
            before
        );
        assert_eq!(session.pending_persist_count(), 0);

        let archived = prepare_revert(
            &HistoryRevertSession::default(),
            session.open_document("doc").unwrap(),
            &scope,
            0,
            "ws",
            &entry,
            snapshot,
        )
        .unwrap()
        .unwrap()
        .archive_before_recover(&mut adapter)
        .await
        .unwrap();
        match change {
            "none" => {}
            "rename" => {
                session
                    .directory()
                    .lock_directory()
                    .db_mut()
                    .rename_page("doc", "Peer title")
                    .unwrap();
                store
                    .flush_session_mutations(&mut session, None, NOW + 1)
                    .await
                    .unwrap();
            }
            "edit" | "delete" => {
                let address = session.doc_address("doc").unwrap();
                if change == "edit" {
                    let mut remote = PageDocSession::new("doc", 29).unwrap();
                    remote.apply_remote_update_v1(&before).unwrap();
                    let vector = remote.encode_state_vector_v1().unwrap();
                    remote
                        .add_block("peer", BlockSpec::Divider, Some("note"), None, NOW as u64)
                        .unwrap();
                    peer.set_event(PeerSyncEvent::Updated {
                        address,
                        updates_v1: vec![remote.encode_diff_v1(&vector).unwrap()],
                        timestamp_ms: NOW + 1,
                    });
                } else {
                    let root = session
                        .directory()
                        .lock_directory()
                        .db()
                        .root()
                        .encode_update_v1()
                        .unwrap();
                    let mut remote = WorkspaceRootDoc::from_update_v1("ws", 31, &root).unwrap();
                    peer.set_event(PeerSyncEvent::Updated {
                        address: session.doc_address("ws").unwrap(),
                        updates_v1: vec![remote.delete_page("doc").unwrap().unwrap()],
                        timestamp_ms: NOW + 1,
                    });
                }
                session
                    .on_ws_binary(
                        &mut MemoryHostBridge::new(HostKind::Native, "fixture"),
                        "wss://team.example.com",
                        &[],
                        NOW + 1,
                    )
                    .unwrap();
                store
                    .flush_session_mutations(&mut session, None, NOW + 1)
                    .await
                    .unwrap();
            }
            _ => unreachable!(),
        }

        let before_apply = session.doc_update_v1("doc");
        let _ = peer.take_pushes();
        let result = archived.apply_and_commit(&mut session, &scope, 0, NOW + 2);
        if matches!(change, "edit" | "delete") {
            assert!(
                matches!(result, Err(HistoryRevertError::ConcurrentModification)),
                "{change}: {result:?}"
            );
            assert_eq!(session.doc_update_v1("doc"), before_apply);
            assert_eq!(session.pending_persist_count(), 0);
            assert!(peer.take_pushes().is_empty());
        } else {
            assert!(result.unwrap());
            assert!(session.doc_snapshot("doc").unwrap().block("live").is_none());
            assert_eq!(
                peer.take_pushes().len(),
                if change == "none" { 2 } else { 1 }
            );
            store
                .flush_session_mutations(&mut session, None, NOW + 2)
                .await
                .unwrap();
            drop(session);
            store.close().await;
            let reopened = SqliteWorkspaceStore::open(&path, "native", "collaboration", "ws")
                .await
                .unwrap();
            let page = reopened
                .load_doc_session("doc", 33)
                .await
                .unwrap()
                .unwrap()
                .read_page_snapshot()
                .unwrap();
            assert_eq!(page.title(), target_title);
            assert!(page.block("live").is_none());
            let directory = reopened
                .load_workspace_session(
                    &scope.user_id,
                    34,
                    HostKind::Native,
                    "collaboration",
                    ORIGIN,
                    NOW + 3,
                )
                .await
                .unwrap();
            let listed = directory
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page("doc")
                .unwrap()
                .unwrap();
            assert_eq!(
                listed.title,
                if change == "rename" {
                    "Peer title"
                } else {
                    target_title
                }
            );
            reopened.close().await;
        }
        store.close().await;
        let _ = std::fs::remove_dir_all(&path);
    }
}

#[tokio::test]
async fn the_last_invited_member_accepts_and_the_next_invitation_exceeds_quota() {
    let scope = scope();
    let email = "seat-10@example.com";
    let mut adapter = adapter([
        data(json!({ "inviteMembers": [{ "email": email, "inviteId": "last-seat" }] })),
        invite_info(json!("Pending")),
        data(json!({ "acceptInviteById": true })),
        graphql_error("INVALID_INVITATION", "INVALID_INPUT", 400),
        data(json!({ "workspaces": [{
            "id": "ws", "role": "Collaborator",
            "permissions": { "Workspace_CreateDoc": true }
        }] })),
        graphql_error("NO_MORE_SEAT", "BAD_REQUEST", 400),
    ]);
    let invite = adapter
        .invite_by_emails(&scope, "ws", &[email.into()])
        .await
        .unwrap();
    assert_eq!(invite[0].status, InviteEntryStatus::Invited);
    let last = InviteToken::new("last-seat");
    assert_eq!(
        adapter.accept_invite(&scope, &last).await,
        Ok(MemberInviteStatus::Accepted)
    );
    assert_eq!(
        adapter
            .invite_by_emails(&scope, "ws", &["seat-11@example.com".into()])
            .await
            .unwrap_err(),
        RemoteError::SeatLimitExceeded,
    );
}

#[tokio::test]
async fn frozen_history_blob_fallback_needs_two_scoped_reads_and_the_original_hash() {
    use affine_client::remote::{AuthorizedBlobSource, BlobPort};
    use affine_store::{DocAddress, DocRoute, WorkspaceResource};
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

    let scope = scope();
    let bytes = b"fixture image".to_vec();
    let key = compute_blob_key(&bytes);
    let mut page = PageDocSession::new("doc", 17).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Picture".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    let unrelated = page.encode_update_v1().unwrap();
    page.add_block(
        "image",
        BlockSpec::Image {
            source_id: key.clone(),
            caption: String::new(),
            width: 1.,
            height: 1.,
            xywh: None,
        },
        Some("root"),
        None,
        1,
    )
    .unwrap();
    let history = page.encode_update_v1().unwrap();
    let source = AuthorizedBlobSource::History {
        address: DocAddress {
            scope: scope.clone(),
            route: DocRoute::Workspace {
                id: "ws".into(),
                resource: WorkspaceResource::Page("doc".into()),
            },
        },
        timestamp_ms: NOW,
    };
    let failure = response(500, &[], br#"{"name":"INTERNAL_SERVER_ERROR"}"#.to_vec());
    let info = |version: &str| {
        response(
            200,
            &[],
            json!({"compatibility": version}).to_string().into_bytes(),
        )
    };
    let mut other_version = adapter([failure, info("0.27.5")]);
    assert_eq!(
        other_version.download(&source, &key).await,
        Err(RemoteError::TransientNetwork)
    );
    assert_eq!(other_version.into_transport().requests.len(), 2);

    for (snapshot, current, expected) in [
        (
            response(403, &[], vec![]),
            None,
            Err(RemoteError::PermissionRevoked),
        ),
        (
            response(200, &[], unrelated),
            None,
            Err(RemoteError::PermissionRevoked),
        ),
        (
            response(200, &[], history.clone()),
            Some(response(404, &[], vec![])),
            Err(RemoteError::TransientNetwork),
        ),
        (
            response(200, &[], history.clone()),
            Some(response(200, &[], bytes.clone())),
            Ok(bytes.clone()),
        ),
        (
            response(200, &[], history),
            Some(response(200, &[], b"wrong".to_vec())),
            Err(RemoteError::Protocol(
                "Downloaded blob hash does not match".into(),
            )),
        ),
    ] {
        let requests = if current.is_some() { 4 } else { 3 };
        let mut adapter = adapter(
            [
                response(500, &[], br#"{"name":"INTERNAL_SERVER_ERROR"}"#.to_vec()),
                info("0.27.5-beta.5"),
                snapshot,
            ]
            .into_iter()
            .chain(current),
        );
        assert_eq!(adapter.download(&source, &key).await, expected);
        let tape = adapter.into_transport();
        assert_eq!(tape.requests.len(), requests);
        assert!(
            tape.requests[0]
                .url
                .ends_with("sourceType=history&docId=doc&timestampMs=1700000000000")
        );
        assert!(
            tape.requests[2]
                .url
                .contains("/api/workspaces/ws/docs/doc/histories/")
        );
        if requests == 4 {
            assert!(
                tape.requests[3]
                    .url
                    .ends_with("sourceType=currentDoc&docId=doc")
            );
        }
        assert!(
            tape.requests.iter().all(|request| {
                header(request, "authorization") == Some("Bearer access-fixture")
            })
        );
    }
}
