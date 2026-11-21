#![cfg(not(target_family = "wasm"))]

use std::collections::VecDeque;

use affine_client::remote::{
    AccountMail, AccountPort, AccountProfile, AccountSecurity, BlobManagementPort, BlobReceiptKind,
    RemoteError, RemoteFuture, RemoteResult, UserSettings, UserSettingsPatch, UserSettingsPort,
    WorkspaceQuota, WorkspaceSettingsPort, WorkspaceSharing, WorkspaceSharingPatch,
};
use affine_compat_v027::{
    CompatV027Adapter,
    api_client::ApiHttpMethod,
    http::{CredentialsMode, HttpClient, RawHttpRequest, RawHttpResponse, RawHttpTransport},
    workspace_settings::{BLOB_PAGE, MAX_BLOB_PAGES},
};
use affine_store::AccountScope;
use serde_json::{Value, json};

const ORIGIN: &str = "https://example.com";
const TIME: &str = "2025-01-02T03:04:05.123Z";
const TIME_MS: i64 = 1_735_787_045_123;

#[derive(Default)]
struct Tape {
    requests: Vec<RawHttpRequest>,
    replies: VecDeque<RawHttpResponse>,
}

impl RawHttpTransport for Tape {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        self.requests.push(request);
        let reply = self.replies.pop_front().expect("unexpected HTTP request");
        Box::pin(async { Ok(reply) })
    }
}

fn data(value: Value) -> RawHttpResponse {
    RawHttpResponse {
        status: 200,
        headers: vec![],
        body: json!({ "data": value }).to_string().into_bytes(),
    }
}

fn failure(status: u16, name: &str) -> RawHttpResponse {
    let extensions = json!({ "status": status, "name": name, "type": "ACTION_FORBIDDEN" });
    RawHttpResponse {
        status: 200,
        headers: vec![],
        body: json!({ "data": null, "errors": [{ "message": name, "extensions": extensions }] })
            .to_string()
            .into_bytes(),
    }
}

fn scope() -> AccountScope {
    AccountScope {
        origin: ORIGIN.parse().unwrap(),
        user_id: "alice".into(),
    }
}

fn web(replies: impl IntoIterator<Item = RawHttpResponse>) -> CompatV027Adapter<Tape> {
    let scope = scope();
    let mut adapter = CompatV027Adapter::new(
        Tape {
            replies: replies.into_iter().collect(),
            ..Tape::default()
        },
        HttpClient::Web {
            origin: scope.origin.clone(),
        },
        0,
    );
    adapter.bind_cookie(Some(scope));
    adapter
}

/// Return the operation name and variables of each GraphQL request, after the common checks.
fn operations(adapter: CompatV027Adapter<Tape>) -> Vec<(String, Value)> {
    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty(), "unused replies");
    tape.requests
        .iter()
        .map(|request| {
            assert_eq!(request.method, ApiHttpMethod::Post);
            assert_eq!(request.url, format!("{ORIGIN}/graphql"));
            assert_eq!(request.credentials_mode, CredentialsMode::SameOrigin);
            let body: Value = serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
            let name = body["operationName"].as_str().unwrap().to_owned();
            let query = body["query"].as_str().unwrap();
            assert!(query.contains(&format!(" {name}")), "{query}");
            (name, body["variables"].clone())
        })
        .collect()
}

fn profile(name: &str, avatar: Option<&str>) -> Value {
    json!({ "id": "alice", "email": "alice@example.com", "name": name, "avatarUrl": avatar })
}

#[tokio::test]
async fn user_settings_read_and_patch_only_the_given_mails() {
    let scope = scope();
    let settings = json!({
        "receiveCommentEmail": true,
        "receiveInvitationEmail": false,
        "receiveMentionEmail": true,
    });
    let mut adapter = web([
        data(json!({ "currentUser": { "id": "alice", "settings": settings } })),
        data(json!({ "updateSettings": true })),
        data(json!({ "updateSettings": true })),
        data(json!({ "currentUser": { "id": "bob", "settings": settings } })),
        data(json!({ "currentUser": null })),
        data(json!({ "updateSettings": false })),
    ]);

    assert_eq!(
        adapter.user_settings(&scope).await.unwrap(),
        UserSettings {
            receive_comment_email: true,
            receive_invitation_email: false,
            receive_mention_email: true,
        }
    );
    let patch = UserSettingsPatch {
        receive_mention_email: Some(false),
        ..UserSettingsPatch::default()
    };
    adapter.update_user_settings(&scope, patch).await.unwrap();
    let all = UserSettingsPatch {
        receive_comment_email: Some(false),
        receive_invitation_email: Some(true),
        receive_mention_email: Some(true),
    };
    adapter.update_user_settings(&scope, all).await.unwrap();
    for _ in 0..2 {
        assert_eq!(
            adapter.user_settings(&scope).await,
            Err(RemoteError::SessionExpired)
        );
    }
    assert!(matches!(
        adapter.update_user_settings(&scope, patch).await,
        Err(RemoteError::Protocol(_))
    ));

    let sent = operations(adapter);
    let names: Vec<_> = sent.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "getUserSettings",
            "updateUserSettings",
            "updateUserSettings",
            "getUserSettings",
            "getUserSettings",
            "updateUserSettings",
        ]
    );
    assert_eq!(
        sent[1].1,
        json!({ "input": { "receiveMentionEmail": false } })
    );
    assert_eq!(
        sent[2].1,
        json!({ "input": {
            "receiveCommentEmail": false,
            "receiveInvitationEmail": true,
            "receiveMentionEmail": true,
        } })
    );
}

#[tokio::test]
async fn account_profile_and_security_changes_check_the_account() {
    let scope = scope();
    let mut adapter = web([
        data(json!({ "currentUser": {
            "id": "alice", "email": "alice@example.com", "emailVerified": true, "hasPassword": null,
        } })),
        data(json!({ "updateProfile": profile("Alice", None) })),
        data(
            json!({ "updateProfile": { "id": "bob", "email": null, "name": "Bob", "avatarUrl": null } }),
        ),
        data(
            json!({ "uploadAvatar": profile("Alice", Some("https://example.com/api/avatars/a")) }),
        ),
        data(json!({ "removeAvatar": { "success": true } })),
    ]);

    assert_eq!(
        adapter.account_security(&scope).await.unwrap(),
        AccountSecurity {
            email: "alice@example.com".into(),
            email_verified: true,
            has_password: false,
        }
    );
    assert_eq!(
        adapter.rename_account(&scope, "Alice").await.unwrap(),
        AccountProfile {
            id: "alice".into(),
            email: Some("alice@example.com".into()),
            name: Some("Alice".into()),
            avatar_url: None,
        }
    );
    assert!(matches!(
        adapter.rename_account(&scope, " \t").await,
        Err(RemoteError::Protocol(_))
    ));
    assert_eq!(
        adapter.rename_account(&scope, "Bob").await,
        Err(RemoteError::SessionExpired)
    );
    for (mime, bytes) in [("text/plain", b"x".to_vec()), ("image/png", Vec::new())] {
        assert!(matches!(
            adapter.upload_avatar(&scope, mime, bytes).await,
            Err(RemoteError::Protocol(_))
        ));
    }
    let avatar = adapter
        .upload_avatar(&scope, "image/png", b"png bytes".to_vec())
        .await
        .unwrap();
    assert_eq!(
        avatar.avatar_url.as_deref(),
        Some("https://example.com/api/avatars/a")
    );
    adapter.remove_avatar(&scope).await.unwrap();

    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty());
    let upload = &tape.requests[3];
    let body = String::from_utf8_lossy(upload.body.as_deref().unwrap());
    for part in [
        r#""operationName":"uploadAvatar""#,
        r#""variables":{"avatar":null}"#,
        r#"{"0":["variables.avatar"]}"#,
        "filename=\"avatar\"\r\nContent-Type: image/png\r\n\r\npng bytes\r\n",
    ] {
        assert!(body.contains(part), "{part}");
    }
    let names: Vec<_> = tape
        .requests
        .iter()
        .filter(|request| !std::ptr::eq(*request, upload))
        .map(|request| {
            let body: Value = serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
            (body["operationName"].clone(), body["variables"].clone())
        })
        .collect();
    assert_eq!(
        names,
        [
            (json!("getAccountSecurity"), json!({})),
            (
                json!("updateUserProfile"),
                json!({ "input": { "name": "Alice" } })
            ),
            (
                json!("updateUserProfile"),
                json!({ "input": { "name": "Bob" } })
            ),
            (json!("removeAvatar"), json!({})),
        ]
    );
}

#[tokio::test]
async fn account_mails_send_the_callback_page_of_each_action() {
    let scope = scope();
    let cases = [
        (
            AccountMail::ChangePassword,
            "sendChangePasswordEmail",
            "/auth/changePassword",
        ),
        (
            AccountMail::SetPassword,
            "sendSetPasswordEmail",
            "/auth/setPassword",
        ),
        (
            AccountMail::ChangeEmail,
            "sendChangeEmail",
            "/auth/changeEmail",
        ),
        (
            AccountMail::VerifyEmail,
            "sendVerifyEmail",
            "/auth/verify-email",
        ),
    ];
    for (mail, operation, callback) in cases {
        let mut adapter = web([
            data(json!({ operation: true })),
            data(json!({ operation: false })),
        ]);
        adapter.send_account_mail(&scope, mail).await.unwrap();
        assert!(matches!(
            adapter.send_account_mail(&scope, mail).await,
            Err(RemoteError::Protocol(_))
        ));
        for (name, variables) in operations(adapter) {
            assert_eq!(name, operation);
            assert_eq!(variables, json!({ "callbackUrl": callback }));
        }
    }
}

#[tokio::test]
async fn account_deletion_maps_the_team_owner_refusal() {
    let scope = scope();
    let cases = [
        (
            data(json!({ "deleteAccount": { "success": true } })),
            Ok(()),
        ),
        (
            failure(403, "CANNOT_DELETE_ACCOUNT_WITH_OWNED_TEAM_WORKSPACE"),
            Err(RemoteError::OwnsTeamWorkspace),
        ),
        (
            failure(401, "AUTHENTICATION_REQUIRED"),
            Err(RemoteError::SessionExpired),
        ),
        (
            data(json!({ "deleteAccount": { "success": false } })),
            Err(RemoteError::Protocol(
                "Account change has no receipt".into(),
            )),
        ),
    ];
    for (reply, expected) in cases {
        let mut adapter = web([reply]);
        assert_eq!(adapter.delete_account(&scope).await, expected);
        let sent = operations(adapter);
        assert_eq!(sent, [("deleteAccount".to_owned(), json!({}))]);
    }
}

#[tokio::test]
async fn workspace_quota_and_sharing_read_and_patch_the_switches() {
    let scope = scope();
    let quota = json!({
        "name": "Pro",
        "blobLimit": 104_857_600,
        "storageQuota": 107_374_182_400_u64,
        "usedStorageQuota": 5_000,
        "historyPeriod": 2_592_000,
        "memberLimit": 10,
        "memberCount": 3,
        "overcapacityMemberCount": 0,
    });
    let mut adapter = web([
        data(json!({ "workspace": { "quota": quota } })),
        data(json!({ "workspace": { "enableSharing": true, "enableUrlPreview": false } })),
        data(json!({ "updateWorkspace": { "enableSharing": true, "enableUrlPreview": true } })),
        data(json!({ "updateWorkspace": { "enableSharing": false, "enableUrlPreview": true } })),
        data(json!({ "workspace": null })),
        failure(403, "SPACE_ACCESS_DENIED"),
    ]);

    assert_eq!(
        adapter.workspace_quota(&scope, "ws").await.unwrap(),
        WorkspaceQuota {
            plan: "Pro".into(),
            blob_limit_bytes: 104_857_600,
            storage_limit_bytes: 107_374_182_400,
            storage_used_bytes: 5_000,
            history_period_seconds: 2_592_000,
            member_limit: 10,
            member_count: 3,
            overcapacity_member_count: 0,
        }
    );
    assert_eq!(
        adapter.workspace_sharing(&scope, "ws").await.unwrap(),
        WorkspaceSharing {
            sharing_enabled: true,
            url_preview_enabled: false,
        }
    );
    let preview = WorkspaceSharingPatch {
        url_preview_enabled: Some(true),
        ..WorkspaceSharingPatch::default()
    };
    assert!(
        adapter
            .update_workspace_sharing(&scope, "ws", preview)
            .await
            .unwrap()
            .url_preview_enabled
    );
    let sharing = WorkspaceSharingPatch {
        sharing_enabled: Some(false),
        url_preview_enabled: Some(true),
    };
    assert!(
        !adapter
            .update_workspace_sharing(&scope, "ws", sharing)
            .await
            .unwrap()
            .sharing_enabled
    );
    assert_eq!(
        adapter.workspace_sharing(&scope, "ws").await,
        Err(RemoteError::PermissionRevoked)
    );
    assert_eq!(
        adapter.workspace_quota(&scope, "ws").await,
        Err(RemoteError::PermissionRevoked)
    );

    let sent = operations(adapter);
    assert_eq!(
        sent,
        [
            ("getWorkspaceQuota".to_owned(), json!({ "id": "ws" })),
            ("getWorkspaceSharing".to_owned(), json!({ "id": "ws" })),
            (
                "updateWorkspaceSharing".to_owned(),
                json!({ "input": { "id": "ws", "enableUrlPreview": true } })
            ),
            (
                "updateWorkspaceSharing".to_owned(),
                json!({ "input": { "id": "ws", "enableSharing": false, "enableUrlPreview": true } })
            ),
            ("getWorkspaceSharing".to_owned(), json!({ "id": "ws" })),
            ("getWorkspaceQuota".to_owned(), json!({ "id": "ws" })),
        ]
    );
    let queries = sent
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    assert!(!queries.iter().any(|name| name.contains("Embedding")));
}

fn blob_page(keys: impl IntoIterator<Item = String>) -> RawHttpResponse {
    let blobs: Vec<_> = keys
        .into_iter()
        .map(|key| json!({ "key": key, "size": 7, "mime": "image/png", "createdAt": TIME }))
        .collect();
    data(json!({ "workspace": { "blobs": blobs } }))
}

/// A full page of distinct keys that start with `prefix`.
fn full_page(prefix: &str) -> Vec<String> {
    (0..BLOB_PAGE)
        .map(|index| format!("{prefix}{index:04}"))
        .collect()
}

#[tokio::test]
async fn blob_management_lists_every_page_and_purges_for_good() {
    let scope = scope();
    let (a, b) = (full_page("a"), full_page("b"));
    let repeated = || Err(RemoteError::Protocol("The blob list repeats a key".into()));
    let cases: [(Vec<RawHttpResponse>, RemoteResult<usize>, Vec<Value>); 7] = [
        (vec![blob_page([])], Ok(0), vec![Value::Null]),
        (
            vec![blob_page(["a".to_owned(), "b".to_owned()])],
            Ok(2),
            vec![Value::Null],
        ),
        (
            vec![blob_page(a.clone()), blob_page(["z".to_owned()])],
            Ok(1001),
            vec![Value::Null, json!("a0999")],
        ),
        (
            vec![blob_page(a.clone()), blob_page([])],
            Ok(1000),
            vec![Value::Null, json!("a0999")],
        ),
        (
            vec![blob_page(["a".to_owned(), "a".to_owned()])],
            repeated(),
            vec![Value::Null],
        ),
        (
            vec![blob_page(a.clone()), blob_page(a.clone())],
            repeated(),
            vec![Value::Null, json!("a0999")],
        ),
        (
            vec![blob_page(a.clone()), blob_page(b), blob_page(a)],
            repeated(),
            vec![Value::Null, json!("a0999"), json!("b0999")],
        ),
    ];
    for (replies, expected, cursors) in cases {
        let mut adapter = web(replies);
        let listed = adapter.list_workspace_blobs(&scope, "ws").await;
        assert_eq!(
            listed.as_ref().map(Vec::len).map_err(Clone::clone),
            expected
        );
        if let Ok(blobs) = &listed
            && let Some(blob) = blobs.first()
        {
            assert_eq!((blob.size_bytes, blob.created_at_ms), (7, TIME_MS));
            assert_eq!(blob.mime, "image/png");
        }
        let sent = operations(adapter);
        assert_eq!(
            sent.iter()
                .map(|(_, vars)| vars["after"].clone())
                .collect::<Vec<_>>(),
            cursors
        );
        for (name, variables) in sent {
            assert_eq!(name, "listBlobs");
            assert_eq!(
                (&variables["workspaceId"], &variables["first"]),
                (&json!("ws"), &json!(1000))
            );
        }
    }

    let mut adapter = web([
        data(json!({ "workspace": null })),
        data(json!({ "deleteBlob": true })),
        data(json!({ "deleteBlob": false })),
    ]);
    assert_eq!(
        adapter.list_workspace_blobs(&scope, "ws").await,
        Err(RemoteError::PermissionRevoked)
    );
    let receipt = adapter.purge_blob(&scope, "ws", "k1").await.unwrap();
    assert_eq!(
        (
            receipt.scope,
            receipt.workspace_id.as_str(),
            receipt.key.as_str(),
            receipt.kind
        ),
        (scope.clone(), "ws", "k1", BlobReceiptKind::Deleted)
    );
    assert!(matches!(
        adapter.purge_blob(&scope, "ws", "k1").await,
        Err(RemoteError::Protocol(_))
    ));
    let sent = operations(adapter);
    for (_, variables) in &sent[1..] {
        assert_eq!(
            variables,
            &json!({ "workspaceId": "ws", "key": "k1", "permanently": true })
        );
    }
}

#[tokio::test]
async fn settings_ports_refuse_another_account_without_a_request() {
    let other = AccountScope {
        origin: ORIGIN.parse().unwrap(),
        user_id: "bob".into(),
    };
    let mut adapter = web([]);
    assert_eq!(
        adapter.user_settings(&other).await,
        Err(RemoteError::SessionExpired)
    );
    assert_eq!(
        adapter.delete_account(&other).await,
        Err(RemoteError::SessionExpired)
    );
    assert_eq!(
        adapter.workspace_quota(&other, "ws").await,
        Err(RemoteError::SessionExpired)
    );
    assert_eq!(
        adapter.list_workspace_blobs(&other, "ws").await,
        Err(RemoteError::SessionExpired)
    );
    assert!(operations(adapter).is_empty());
}

#[tokio::test]
async fn blob_management_stops_at_the_page_limit() {
    let scope = scope();
    let pages = (0..MAX_BLOB_PAGES).map(|page| blob_page(full_page(&format!("p{page:03}-"))));
    let mut adapter = web(pages);
    assert_eq!(
        adapter.list_workspace_blobs(&scope, "ws").await,
        Err(RemoteError::Protocol(
            "The blob list exceeds the page limit".into()
        ))
    );
    assert_eq!(operations(adapter).len(), MAX_BLOB_PAGES);
}
