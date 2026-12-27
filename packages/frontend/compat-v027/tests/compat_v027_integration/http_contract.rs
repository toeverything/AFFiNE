use std::collections::VecDeque;

use affine_client::remote::{
    AuthorizedBlobSource, BlobPort, CaptchaProof, CatalogPort, LoginExchange, LoginMethod,
    RefreshAttempt, RefreshCredential, RemoteError, RemoteFuture, RemoteResult, SessionCredentials,
    SessionPort,
};
use affine_compat_v027::{
    CompatV027Adapter,
    api_client::ApiHttpMethod,
    blob_api::{WorkerProxy, worker_proxy_preflight},
    http::{
        CredentialsMode, HttpClient, NativeClient, NativePlatform, RawHttpRequest, RawHttpResponse,
        RawHttpTransport,
    },
    migration::{android_session_envelope, migrate_android_session, migrate_ios_session},
};
use affine_store::{
    AccountScope, DocAddress, DocRoute, WorkspaceResource,
    blob::{compute_blob_key, compute_sha256_hex},
};
use serde_json::{Value, json};

const ID: &str = "550e8400-e29b-41d4-a716-446655440000";
const MAIL: &str = "alice@example.com";
const ORIGIN: &str = "https://example.com";
const NOW: i64 = 1_700_000_000_000;

#[derive(Default)]
struct Tape {
    requests: Vec<RawHttpRequest>,
    replies: VecDeque<RemoteResult<RawHttpResponse>>,
}

impl RawHttpTransport for Tape {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        self.requests.push(request);
        Box::pin(async { self.replies.pop_front().expect("unexpected HTTP request") })
    }
}

fn reply(value: Value) -> RemoteResult<RawHttpResponse> {
    Ok(RawHttpResponse {
        status: 200,
        headers: vec![],
        body: value.to_string().into_bytes(),
    })
}

fn token_pair() -> Value {
    json!({
        "tokenType": "Bearer",
        "accessToken": "access-fixture",
        "refreshToken": "refresh-fixture",
        "expiresIn": 300,
        "session": {"id": ID, "absoluteExpiresAt": "2025-01-01T00:00:00Z"}
    })
}

fn is_uuid_v4(value: &str) -> bool {
    value.len() == 36 && value.as_bytes()[14] == b'4' && value == value.to_ascii_lowercase()
}

fn scope() -> AccountScope {
    AccountScope {
        origin: ORIGIN.parse().unwrap(),
        user_id: "alice".into(),
    }
}

fn web(
    replies: impl IntoIterator<Item = RemoteResult<RawHttpResponse>>,
) -> CompatV027Adapter<Tape> {
    let scope = scope();
    let mut adapter = CompatV027Adapter::new(
        Tape {
            replies: replies.into_iter().collect(),
            ..Tape::default()
        },
        HttpClient::Web {
            origin: scope.origin.clone(),
        },
        NOW,
    );
    adapter.bind_cookie(Some(scope));
    adapter
}

fn native(
    replies: impl IntoIterator<Item = RemoteResult<RawHttpResponse>>,
) -> CompatV027Adapter<Tape> {
    native_for_platform(NativePlatform::Android, replies)
}

fn native_for_platform(
    platform: NativePlatform,
    replies: impl IntoIterator<Item = RemoteResult<RawHttpResponse>>,
) -> CompatV027Adapter<Tape> {
    CompatV027Adapter::new(
        Tape {
            replies: replies.into_iter().collect(),
            ..Tape::default()
        },
        HttpClient::Native(NativeClient {
            installation_id: ID.into(),
            platform,
            device_name: Some("Test phone".into()),
        }),
        NOW,
    )
}

fn json_body(request: &RawHttpRequest) -> Value {
    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap()
}

fn header<'a>(request: &'a RawHttpRequest, key: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

#[tokio::test]
async fn cookie_preflight_password_otp_magic_link_oauth_and_sign_out() {
    let scope = scope();
    let profile = json!({"user":{"id":"alice","email":MAIL}});
    let signed_in = json!({"id":"alice"});
    let mut adapter = web([
        reply(json!({"registered":true,"methods":{
            "password":{"available":true}, "magicLink":{"available":true},
            "oauth":{"available":true,"providers":["Google"]},
            "passkey":{"available":false,"discoverable":false}
        }})),
        reply(signed_in.clone()),
        reply(profile.clone()),
        reply(json!({"email":MAIL})),
        reply(signed_in.clone()),
        reply(profile.clone()),
        reply(json!({"email":MAIL})),
        reply(signed_in.clone()),
        reply(profile.clone()),
        reply(json!({"url":"https://accounts.example.com/oauth?state=state-1"})),
        reply(signed_in),
        reply(profile.clone()),
        reply(profile),
        reply(json!([{"id":ID,"deviceName":"Laptop","absoluteExpiresAt":"2025-01-01T00:00:00Z"}])),
        reply(json!({})),
    ]);
    let preflight = adapter
        .preflight(
            &scope.origin,
            MAIL,
            Some(CaptchaProof::Turnstile {
                token: "password-proof".into(),
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        preflight.methods,
        [
            LoginMethod::Password,
            LoginMethod::VerificationCode,
            LoginMethod::MagicLink,
            LoginMethod::OAuth {
                provider: "Google".into()
            }
        ]
    );
    let signed_in = adapter
        .exchange(
            &scope.origin,
            LoginExchange::Password {
                login: MAIL.into(),
                password: "example-password".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(signed_in.scope, scope);
    assert!(matches!(signed_in.credentials, SessionCredentials::Cookie));
    let attempt_id = adapter
        .send_verification_code(
            &scope.origin,
            MAIL,
            Some(CaptchaProof::Hashcash {
                token: "mail-proof".into(),
                challenge: "mail-challenge".into(),
            }),
        )
        .await
        .unwrap();
    adapter
        .exchange(
            &scope.origin,
            LoginExchange::VerificationCode {
                attempt_id,
                code: "123456".into(),
            },
        )
        .await
        .unwrap();
    adapter
        .send_magic_link(&scope.origin, MAIL, Some("mail-nonce"), None)
        .await
        .unwrap();
    adapter
        .exchange(
            &scope.origin,
            LoginExchange::MagicLink {
                login: MAIL.into(),
                code: "mail-link".into(),
                client_nonce: Some("mail-nonce".into()),
            },
        )
        .await
        .unwrap();
    // The Web host supplies no nonce: the adapter makes it.
    let start = adapter
        .start_oauth(&scope.origin, "google", "/")
        .await
        .unwrap();
    assert_eq!(start.state, "state-1");
    assert!(
        start
            .authorization_url
            .starts_with("https://accounts.example.com/")
    );
    adapter
        .exchange(
            &scope.origin,
            LoginExchange::OAuth {
                provider: "Google".into(),
                code: "oauth-code".into(),
                state: start.state,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        adapter
            .refresh(
                &scope,
                RefreshAttempt {
                    refresh_attempt_id: ID.into(),
                    credential: RefreshCredential::Cookie,
                }
            )
            .await
            .unwrap()
            .credentials,
        SessionCredentials::Cookie
    ));
    assert_eq!(adapter.sessions(&scope).await.unwrap()[0].id, ID);
    adapter.sign_out(&scope, "").await.unwrap();

    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty());
    let req = tape.requests;
    for request in &req {
        assert_eq!(request.credentials_mode, CredentialsMode::SameOrigin);
        assert_eq!(header(request, "x-affine-client-kind"), Some("web"));
        assert!(request.url.starts_with(ORIGIN));
    }
    assert_eq!(json_body(&req[0]), json!({"email":MAIL}));
    assert_eq!(header(&req[1], "x-captcha-provider"), Some("turnstile"));
    assert_eq!(header(&req[1], "x-captcha-token"), Some("password-proof"));
    assert_eq!(header(&req[3], "x-captcha-provider"), Some("hashcash"));
    assert_eq!(
        header(&req[3], "x-captcha-challenge"),
        Some("mail-challenge")
    );
    assert_eq!(json_body(&req[4]), json!({"email":MAIL,"token":"123456"}));
    assert_eq!(json_body(&req[6])["client_nonce"], "mail-nonce");
    assert_eq!(json_body(&req[7])["client_nonce"], "mail-nonce");
    let nonce = json_body(&req[9])["client_nonce"].clone();
    assert!(nonce.as_str().is_some_and(is_uuid_v4), "{nonce}");
    assert_eq!(
        json_body(&req[9]),
        json!({"provider":"Google","client":"web","client_nonce":nonce,"redirect_uri":"/"})
    );
    assert_eq!(
        json_body(&req[10]),
        json!({"code":"oauth-code","state":"state-1","client_nonce":nonce})
    );
    assert!(req[12].url.ends_with("/api/auth/session"));
    assert!(req[14].url.ends_with("/api/auth/sign-out?user_id=alice"));
}

#[tokio::test]
async fn native_open_app_and_lost_refresh_response_keep_wire_identity() {
    let scope = scope();
    let mut adapter = native([
        reply(json!({"id":"alice","exchangeCode":"exchange-code"})),
        reply(token_pair()),
        reply(json!({"user":{"id":"alice"}})),
        Err(RemoteError::TransientNetwork),
        reply(token_pair()),
        reply(json!({"user":{"id":"alice"}})),
    ]);
    let grant = adapter
        .exchange(
            &scope.origin,
            LoginExchange::OpenAppCode {
                code: "open-app-code".into(),
                device_name: Some("Named phone".into()),
                installation_id: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(grant.session.device_name.as_deref(), Some("Named phone"));
    let refresh = || RefreshAttempt {
        refresh_attempt_id: ID.into(),
        credential: RefreshCredential::RefreshToken("old-fixture".into()),
    };
    assert!(matches!(
        adapter.refresh(&scope, refresh()).await,
        Err(RemoteError::TransientNetwork)
    ));
    let grant = adapter.refresh(&scope, refresh()).await.unwrap();
    assert_eq!(grant.session.id, ID);
    assert!(matches!(
        grant.credentials,
        SessionCredentials::Tokens {
            access_expires_at_ms: Some(1_700_000_300_000),
            ..
        }
    ));
    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty());
    let req = tape.requests;
    assert_eq!(req[0].credentials_mode, CredentialsMode::Omit);
    assert_eq!(json_body(&req[0]), json!({"code":"open-app-code"}));
    assert_eq!(
        json_body(&req[1]),
        json!({
            "code":"exchange-code","deviceName":"Named phone","installationId":ID,"platform":"android"
        })
    );
    for request in [&req[3], &req[4]] {
        assert_eq!(header(request, "x-affine-client-kind"), Some("native"));
        assert_eq!(header(request, "x-affine-refresh-attempt"), Some(ID));
        assert_eq!(json_body(request), json!({"refreshToken":"old-fixture"}));
        assert!(request.url.ends_with("/api/auth/session/refresh"));
    }
    assert_eq!(
        header(&req[5], "authorization"),
        Some("Bearer access-fixture")
    );
}

#[tokio::test]
async fn catalog_and_source_scoped_blobs_use_frozen_graphql_fields() {
    let scope = scope();
    let blob = b"example blob bytes";
    let key = compute_blob_key(blob);
    let workspace = |role, can_create| json!({"id":"ws","role":role,"permissions":{"Workspace_CreateDoc":can_create}});
    let mut adapter = native([
        reply(
            json!({"data":{"workspaces":[workspace("External",false),workspace("Collaborator",true)]}}),
        ),
        reply(json!({"data":{"createWorkspace":workspace("Owner",true)}})),
        reply(json!({"data":{"createWorkspace":workspace("Owner",true)}})),
        reply(json!({"data":{"currentUser":{"id":"alice","email":MAIL,"avatarUrl":null}}})),
        reply(
            json!({"data":{"currentUser":{"id":"alice","quota":{"usedStorageQuota":"17","storageQuota":99}}}}),
        ),
        reply(json!({"data":{"setBlob":key}})),
        Ok(RawHttpResponse {
            status: 200,
            headers: vec![],
            body: blob.to_vec(),
        }),
        Ok(RawHttpResponse {
            status: 404,
            headers: vec![],
            body: vec![],
        }),
        reply(
            json!({"data":{"workspace":{"blobs":[{"key":key,"size":18,"mime":"text/plain","createdAt":"2025-01-01T00:00:00Z"}]}}}),
        ),
        reply(json!({"data":{"deleteBlob":true}})),
        reply(json!({"data":{"deleteWorkspace":true}})),
    ]);
    adapter.bind_bearer(Some((scope.clone(), "access-fixture".into())));
    let workspaces = adapter.list_workspaces(&scope).await.unwrap();
    assert!(workspaces[0].read_only);
    assert!(!workspaces[1].read_only);
    let init = vec![0, 127, 255];
    let created = adapter
        .create_workspace(&scope, "Example", Some(init.clone()))
        .await
        .unwrap();
    assert_eq!(
        (created.id.as_str(), created.name.as_str()),
        ("ws", "Example")
    );
    adapter
        .create_workspace(&scope, "Empty", None)
        .await
        .unwrap();
    assert_eq!(
        adapter
            .account_profile(&scope)
            .await
            .unwrap()
            .email
            .as_deref(),
        Some(MAIL)
    );
    let quota = adapter.quota(&scope).await.unwrap();
    assert_eq!(
        (quota.storage_used_bytes, quota.storage_limit_bytes),
        (17, Some(99))
    );
    assert!(
        adapter
            .upload(&scope, "ws", "wrong", "text/plain", blob.to_vec())
            .await
            .is_err()
    );
    adapter
        .upload(&scope, "ws", &key, "text/plain", blob.to_vec())
        .await
        .unwrap();
    let address = DocAddress {
        scope: scope.clone(),
        route: DocRoute::Workspace {
            id: "ws".into(),
            resource: WorkspaceResource::Root,
        },
    };
    assert_eq!(
        adapter
            .download(&AuthorizedBlobSource::Current(address.clone()), &key)
            .await
            .unwrap(),
        blob
    );
    assert_eq!(
        adapter
            .get_blob(
                &AuthorizedBlobSource::History {
                    address,
                    timestamp_ms: 42
                },
                &key
            )
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        adapter.list_blobs(&scope, "ws", 12, None).await.unwrap()[0].key,
        key
    );
    adapter.delete(&scope, "ws", &key).await.unwrap();
    adapter.delete_workspace(&scope, "ws").await.unwrap();

    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty());
    for request in &tape.requests {
        assert_eq!(
            header(request, "authorization"),
            Some("Bearer access-fixture")
        );
    }
    for (index, variable, filename, payload) in [
        (1, "init", "workspace.yjs", init.as_slice()),
        (5, "blob", key.as_str(), blob.as_slice()),
    ] {
        let request = &tape.requests[index];
        assert!(
            header(request, "content-type")
                .unwrap()
                .starts_with("multipart/form-data; boundary=")
        );
        let body = request.body.as_deref().unwrap();
        let text = String::from_utf8_lossy(body);
        assert!(text.contains(&format!("{{\"0\":[\"variables.{variable}\"]}}")));
        assert!(text.contains(&format!("filename=\"{filename}\"")));
        assert!(body.windows(payload.len()).any(|window| window == payload));
    }
    assert!(tape.requests[6].url.contains("/blobs/v1/"));
    assert!(
        tape.requests[7]
            .url
            .ends_with("sourceType=history&docId=ws&timestampMs=42")
    );
    assert_eq!(json_body(&tape.requests[8])["variables"]["first"], 12);
}

#[tokio::test]
async fn rest_and_graphql_failures_map_to_the_same_remote_errors() {
    for (name, status, expected) in [
        ("AUTH_SESSION_REVOKED", 401, RemoteError::SessionExpired),
        ("ACCESS_DENIED", 403, RemoteError::PermissionRevoked),
        (
            "",
            429,
            RemoteError::RateLimited {
                retry_after_ms: Some(3_000),
            },
        ),
        ("STORAGE_QUOTA_EXCEEDED", 403, RemoteError::QuotaExceeded),
        ("NETWORK_ERROR", 504, RemoteError::TransientNetwork),
    ] {
        for graphql in [false, true] {
            let envelope = json!({"name":name,"status":status});
            let body = if graphql {
                json!({"errors":[{"message":"fixture","extensions":envelope}]})
            } else {
                envelope
            };
            let response = RawHttpResponse {
                status: if graphql { 200 } else { status },
                headers: vec![("Retry-After".into(), "3".into())],
                body: body.to_string().into_bytes(),
            };
            let mut adapter = web([Ok(response)]);
            let result = if graphql {
                adapter.list_workspaces(&scope()).await.map(|_| ())
            } else {
                adapter.sessions(&scope()).await.map(|_| ())
            };
            assert_eq!(result, Err(expected.clone()), "{name}, graphql={graphql}");
        }
    }
}

#[test]
fn native_migration_consumes_platform_expiration_and_token_bound_attempt() {
    let common = json!({
        "version":1,"tokenType":"Bearer","accessToken":"access-fixture",
        "refreshToken":"refresh-fixture","session":{"id":ID}
    });
    let mut ios = common.clone();
    ios["accessExpiresAt"] = json!(721_692_800.125);
    let mut android = common;
    android["accessExpiresAt"] = json!(1_700_000_000_125_i64);
    let persisted = format!("{}|{ID}", compute_sha256_hex(b"refresh-fixture"));
    let ios = migrate_ios_session(scope(), &ios.to_string()).unwrap();
    let android_json = android.to_string();
    let android = migrate_android_session(scope(), &android_json, Some(&persisted)).unwrap();
    assert_eq!(android.pending_refresh_attempt_id.as_deref(), Some(ID));
    for grant in [ios, android.grant] {
        assert_eq!(grant.scope, scope());
        assert_eq!(grant.session.id, ID);
        assert!(matches!(
            grant.credentials,
            SessionCredentials::Tokens {
                access_expires_at_ms: Some(1_700_000_000_125),
                ..
            }
        ));
    }
    assert!(
        migrate_android_session(scope(), &android_json, Some("other-token|old-attempt"))
            .unwrap()
            .pending_refresh_attempt_id
            .is_none()
    );
    let (iv, ciphertext) =
        android_session_envelope("v1:AAAAAAAAAAAAAAAA:AAAAAAAAAAAAAAAAAAAAAAA=").unwrap();
    assert_eq!(iv.len(), 12);
    assert_eq!(ciphertext.len(), 17);
    assert!(android_session_envelope("v1:AAA=:AAA=").is_err());
}

#[test]
fn mobile_worker_preflight_preserves_custom_origin_and_requested_headers() {
    for scheme in ["capacitor", "ionic"] {
        let request = worker_proxy_preflight(
            &scope().origin,
            &format!("{scheme}://reader.example:8443/app"),
            WorkerProxy::LinkPreview,
        )
        .unwrap();
        assert_eq!(request.method, ApiHttpMethod::Options);
        assert_eq!(
            header(&request, "origin"),
            Some(format!("{scheme}://reader.example:8443").as_str())
        );
        assert_eq!(
            header(&request, "access-control-request-method"),
            Some("POST")
        );
        assert_eq!(
            header(&request, "access-control-request-headers"),
            Some("content-type,x-affine-client-kind,x-affine-version")
        );
        assert_eq!(request.credentials_mode, CredentialsMode::Omit);
    }
}

#[tokio::test]
async fn native_apple_exchanges_the_inner_callback_state_for_a_session() {
    let scope = scope();
    let envelope = json!({"state":ID,"client":"affine","provider":"Apple"}).to_string();
    let mut url = url::Url::parse("https://apple.example.com/oauth").unwrap();
    url.query_pairs_mut().append_pair("state", &envelope);
    let authorization_url = url.to_string();
    let mut adapter = native_for_platform(
        NativePlatform::Ios,
        [
            reply(json!({"url":authorization_url})),
            reply(json!({"id":"alice","exchangeCode":"apple-exchange"})),
            reply(token_pair()),
            reply(json!({"user":{"id":"alice","email":MAIL}})),
        ],
    );
    let start = adapter
        .start_oauth(&scope.origin, "Apple", "/")
        .await
        .unwrap();
    assert_eq!(start.state, ID);
    assert_eq!(start.authorization_url, authorization_url);
    let callback = |state: String| LoginExchange::OAuth {
        provider: "Apple".into(),
        code: "apple-code".into(),
        state,
    };
    assert!(matches!(
        adapter.exchange(&scope.origin, callback(envelope)).await,
        Err(RemoteError::Protocol(_))
    ));
    let grant = adapter
        .exchange(&scope.origin, callback(ID.into()))
        .await
        .unwrap();
    assert_eq!(grant.scope, scope);
    assert!(matches!(
        grant.credentials,
        SessionCredentials::Tokens { .. }
    ));
    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty());
    assert!(tape.requests[1].url.ends_with("/api/oauth/callback"));
    let nonce = json_body(&tape.requests[0])["client_nonce"].clone();
    assert!(nonce.as_str().is_some_and(is_uuid_v4), "{nonce}");
    assert_eq!(
        json_body(&tape.requests[1]),
        json!({"code":"apple-code","state":ID,"client_nonce":nonce}),
    );
    assert_eq!(
        json_body(&tape.requests[2]),
        json!({"code":"apple-exchange","installationId":ID,"platform":"ios","deviceName":"Test phone"}),
    );
}

#[tokio::test]
async fn oauth_starts_without_a_host_nonce_and_the_callback_sends_the_same_nonce() {
    let scope = scope();
    let profile = json!({"user":{"id":"alice","email":MAIL}});
    for (is_native, provider) in [
        (false, "Google"),
        (false, "GitHub"),
        (true, "Google"),
        (true, "GitHub"),
    ] {
        let start = |state: &str| {
            reply(json!({"url":format!("https://accounts.example.com/oauth?state={state}")}))
        };
        let grant = if is_native {
            vec![
                reply(json!({"id":"alice","exchangeCode":"exchange"})),
                reply(token_pair()),
            ]
        } else {
            vec![reply(json!({"id":"alice"}))]
        };
        let replies = [start("state-1"), start("state-2")]
            .into_iter()
            .chain(grant)
            .chain([reply(profile.clone())]);
        let mut adapter = if is_native {
            native(replies)
        } else {
            web(replies)
        };
        for state in ["state-1", "state-2"] {
            let started = adapter
                .start_oauth(&scope.origin, provider, "")
                .await
                .unwrap();
            assert_eq!(started.state, state, "{provider} native={is_native}");
        }
        let grant = adapter
            .exchange(
                &scope.origin,
                LoginExchange::OAuth {
                    provider: provider.into(),
                    code: "oauth-code".into(),
                    state: "state-2".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(grant.scope, scope);
        let req = adapter.into_transport().requests;
        let nonces: Vec<_> = req[..3]
            .iter()
            .map(|request| json_body(request)["client_nonce"].clone())
            .collect();
        assert!(
            nonces[0].as_str().is_some_and(is_uuid_v4),
            "{provider} native={is_native}: {nonces:?}"
        );
        // Each start makes a new nonce, and the callback sends the nonce of the last start.
        assert_ne!(nonces[0], nonces[1], "{provider} native={is_native}");
        assert_eq!(nonces[1], nonces[2], "{provider} native={is_native}");
        assert!(req[2].url.ends_with("/api/oauth/callback"));
    }
}

#[tokio::test]
async fn native_code_request_and_exchange_send_the_same_adapter_nonce() {
    let scope = scope();
    let mut adapter = native([
        reply(json!({"email":MAIL})),
        reply(json!({"id":"alice","exchangeCode":"exchange"})),
        reply(token_pair()),
        reply(json!({"user":{"id":"alice","email":MAIL}})),
    ]);
    let attempt_id = adapter
        .send_verification_code(&scope.origin, MAIL, None)
        .await
        .unwrap();
    adapter
        .exchange(
            &scope.origin,
            LoginExchange::VerificationCode {
                attempt_id,
                code: "123456".into(),
            },
        )
        .await
        .unwrap();
    let req = adapter.into_transport().requests;
    let nonce = json_body(&req[0])["client_nonce"].clone();
    assert!(nonce.as_str().is_some_and(is_uuid_v4), "{nonce}");
    assert_eq!(
        json_body(&req[1]),
        json!({"email":MAIL,"token":"123456","client_nonce":nonce})
    );
}

#[tokio::test]
async fn start_oauth_with_empty_redirect_uri_sends_null_or_omits_redirect_uri() {
    let scope = scope();
    for (is_native, redirect_uri, expected_redirect) in
        [(false, "", None), (true, "", None), (false, "/", Some("/"))]
    {
        let replies = [reply(
            json!({"url": "https://accounts.example.com/oauth?state=state-empty"}),
        )];
        let mut adapter = if is_native {
            native(replies)
        } else {
            web(replies)
        };
        adapter
            .start_oauth(&scope.origin, "Google", redirect_uri)
            .await
            .unwrap();
        let req = adapter.into_transport().requests;
        assert_eq!(req.len(), 1);
        assert!(req[0].url.ends_with("/api/oauth/preflight"));
        let body = json_body(&req[0]);
        match expected_redirect {
            None => assert!(
                body.get("redirect_uri")
                    .is_none_or(serde_json::Value::is_null),
                "native={is_native}: {body}"
            ),
            Some(expected) => assert_eq!(
                body.get("redirect_uri").and_then(serde_json::Value::as_str),
                Some(expected),
                "native={is_native}: {body}"
            ),
        }
    }
}

#[tokio::test]
async fn workspace_root_snapshot_uses_rest_doc_endpoint_and_handles_missing_and_auth() {
    let scope = scope();
    let payload = vec![1_u8, 2, 3, 4];
    let mut adapter = web([
        Ok(RawHttpResponse {
            status: 200,
            headers: vec![("content-type".into(), "application/octet-stream".into())],
            body: payload.clone(),
        }),
        Ok(RawHttpResponse {
            status: 200,
            headers: vec![],
            body: vec![],
        }),
        Ok(RawHttpResponse {
            status: 404,
            headers: vec![],
            body: vec![],
        }),
        Ok(RawHttpResponse {
            status: 401,
            headers: vec![],
            body: vec![],
        }),
    ]);
    adapter.bind_cookie(Some(scope.clone()));

    let bytes = adapter
        .workspace_root_snapshot(&scope, "ws/with space")
        .await
        .unwrap();
    assert_eq!(bytes, Some(payload));
    assert_eq!(
        adapter
            .workspace_root_snapshot(&scope, "ws-empty")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        adapter
            .workspace_root_snapshot(&scope, "ws-missing")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        adapter.workspace_root_snapshot(&scope, "ws-auth").await,
        Err(RemoteError::SessionExpired)
    );
    assert!(matches!(
        adapter.workspace_root_snapshot(&scope, "..").await,
        Err(RemoteError::Protocol(_))
    ));
    assert!(matches!(
        adapter.workspace_root_snapshot(&scope, "").await,
        Err(RemoteError::Protocol(_))
    ));

    let requests = adapter.into_transport().requests;
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].method, ApiHttpMethod::Get);
    assert!(
        requests[0]
            .url
            .ends_with("/api/workspaces/ws%2Fwith%20space/docs/ws%2Fwith%20space"),
        "unexpected URL: {}",
        requests[0].url
    );
    assert!(
        requests[0]
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("accept") && v == "application/octet-stream")
    );
    assert!(
        requests[0]
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("cache-control") && v == "no-store")
    );
}

#[tokio::test]
async fn sessions_metadata_and_revoke_all_contract_cover_web_and_native() {
    let scope = scope();
    let payload = json!([
        {
            "id": ID,
            "platform": "ios",
            "deviceName": "iPhone 16 Pro",
            "appVersion": "0.27.5",
            "lastSeenAt": "2026-12-09T10:30:00.000Z",
            "current": true,
            "absoluteExpiresAt": "2027-01-09T10:30:00.000Z"
        },
        {
            "id": "00000000-0000-4000-8000-000000000002",
            "platform": "   ",
            "deviceName": " ",
            "appVersion": "",
            "lastSeenAt": "",
            "current": false
        },
        {
            "id": "00000000-0000-4000-8000-000000000003"
        }
    ]);

    // Native bearer path: Bearer header, Omit credentials, zero forged CSRF header.
    let mut native_adapter = native([reply(payload.clone()), reply(json!({}))]);
    native_adapter.bind_bearer(Some((scope.clone(), "access-token".into())));
    let list = native_adapter.sessions(&scope).await.unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].id, ID);
    assert_eq!(list[0].platform.as_deref(), Some("ios"));
    assert_eq!(list[0].device_name.as_deref(), Some("iPhone 16 Pro"));
    assert_eq!(list[0].app_version.as_deref(), Some("0.27.5"));
    assert_eq!(list[0].last_seen_at_ms, Some(1_796_812_200_000));
    assert!(list[0].current);
    assert_eq!(list[1].platform, None);
    assert_eq!(list[1].device_name, None);
    assert_eq!(list[1].app_version, None);
    assert_eq!(list[1].last_seen_at_ms, None);
    assert!(!list[1].current);
    assert_eq!(list[2].platform, None);
    assert_eq!(list[2].last_seen_at_ms, None);
    assert!(!list[2].current);

    native_adapter.revoke_all_sessions(&scope).await.unwrap();
    let native_reqs = native_adapter.into_transport().requests;
    assert_eq!(native_reqs.len(), 2);
    assert_eq!(native_reqs[1].method, ApiHttpMethod::Post);
    assert!(
        native_reqs[1]
            .url
            .ends_with("/api/auth/sessions/revoke-all")
    );
    assert!(native_reqs[1].body.is_none());
    assert_eq!(native_reqs[1].credentials_mode, CredentialsMode::Omit);
    assert_eq!(
        header(&native_reqs[1], "authorization"),
        Some("Bearer access-token")
    );
    assert_eq!(header(&native_reqs[1], "x-affine-csrf-token"), None);

    // Web cookie path: SameOrigin credentials, no authorization, no forged CSRF header.
    let mut web_adapter = web([reply(json!({}))]);
    web_adapter.bind_cookie(Some(scope.clone()));
    web_adapter.revoke_all_sessions(&scope).await.unwrap();
    let web_reqs = web_adapter.into_transport().requests;
    assert_eq!(web_reqs.len(), 1);
    assert_eq!(web_reqs[0].method, ApiHttpMethod::Post);
    assert!(web_reqs[0].url.ends_with("/api/auth/sessions/revoke-all"));
    assert!(web_reqs[0].body.is_none());
    assert_eq!(web_reqs[0].credentials_mode, CredentialsMode::SameOrigin);
    assert_eq!(header(&web_reqs[0], "authorization"), None);
    assert_eq!(header(&web_reqs[0], "x-affine-csrf-token"), None);
}
