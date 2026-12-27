use std::collections::VecDeque;

use affine_client::{
    admin::{
        AccessPasswordConfig, AccessPasswordPatch, AdminError, AdminField, AdminPort,
        AdminSettings, AdminSetupPort, AdminUser, AdminViewer, AppleOAuthKey, ConfigOutcome,
        ConfigSource, ImportOutcome, InfraSummary, InitialAdmin, InitialAdminCreated, IssueReason,
        MailDeliverySummary, MailerConfig, MailerPatch, MailerSettings, NewUser,
        OAuthProviderChange, OAuthProviderConfig, OAuthProviderSummary, ObjectStorageConfig,
        ObjectStorageSummary, OidcSettings, PasswordLimits, R2Jurisdiction, ServerAbout,
        ServerBasicsConfig, ServerBasicsPatch, ServerRelease, ServerSetupStatus, SettingsChange,
        SigningKey, SigningKeySource, SigningKeyStatus, SigningKeysSummary, UserPage, UserPatch,
        UserQuery, ValidationIssue,
    },
    remote::{OAuthProvider, RemoteFuture, ServerDeployment},
};
use affine_compat_v027::{
    CompatV027Adapter,
    api_client::ApiHttpMethod,
    http::{CredentialsMode, HttpClient, RawHttpRequest, RawHttpResponse, RawHttpTransport},
};
use affine_store::{AccountScope, CanonicalOrigin};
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

fn reply(status: u16, body: Value) -> RawHttpResponse {
    RawHttpResponse {
        status,
        headers: vec![],
        body: body.to_string().into_bytes(),
    }
}

fn data(value: Value) -> RawHttpResponse {
    reply(200, json!({ "data": value }))
}

/// A GraphQL failure as `0.27.5` servers send it: HTTP 200 with the error in `extensions`.
fn failure(status: u16, name: &str, kind: &str) -> RawHttpResponse {
    let extensions = json!({ "status": status, "name": name, "type": kind });
    reply(
        200,
        json!({ "data": null, "errors": [{ "message": name, "extensions": extensions }] }),
    )
}

fn origin() -> CanonicalOrigin {
    ORIGIN.parse().unwrap()
}

fn scope() -> AccountScope {
    AccountScope {
        origin: origin(),
        user_id: "admin".into(),
    }
}

fn web(replies: impl IntoIterator<Item = RawHttpResponse>) -> CompatV027Adapter<Tape> {
    let mut adapter = CompatV027Adapter::new(
        Tape {
            replies: replies.into_iter().collect(),
            ..Tape::default()
        },
        HttpClient::Web { origin: origin() },
        0,
    );
    adapter.bind_cookie(Some(scope()));
    adapter
}

/// The operation name and the variables of each request, after the common checks.
fn operations(adapter: CompatV027Adapter<Tape>) -> Vec<(String, Value)> {
    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty(), "unused replies");
    tape.requests
        .iter()
        .map(|request| {
            assert_eq!(request.method, ApiHttpMethod::Post);
            let body: Value = serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
            if request.url != format!("{ORIGIN}/graphql") {
                // The setup route sends no credentials, so its session cookie signs nobody in.
                assert_eq!(request.credentials_mode, CredentialsMode::Omit);
                return (request.url.clone(), body);
            }
            assert_eq!(request.credentials_mode, CredentialsMode::SameOrigin);
            let name = body["operationName"].as_str().unwrap().to_owned();
            let query = body["query"].as_str().unwrap();
            assert!(query.contains(&format!(" {name}")), "{query}");
            (name, body["variables"].clone())
        })
        .collect()
}

fn names(operations: &[(String, Value)]) -> Vec<&str> {
    operations.iter().map(|(name, _)| name.as_str()).collect()
}

fn wire_user(id: &str, features: &[&str], disabled: bool) -> Value {
    json!({
        "id": id,
        "name": id.to_uppercase(),
        "email": format!("{id}@example.com"),
        "disabled": disabled,
        "features": features,
        "hasPassword": true,
        "emailVerified": false,
        "avatarUrl": null,
        "private": "dropped",
    })
}

fn user(id: &str, is_admin: bool, disabled: bool) -> AdminUser {
    AdminUser {
        id: id.into(),
        name: id.to_uppercase(),
        email: format!("{id}@example.com"),
        email_verified: false,
        has_password: Some(true),
        avatar_url: None,
        disabled,
        is_admin,
    }
}

#[tokio::test]
async fn setup_reads_server_status_and_creates_the_first_admin_once() {
    let config = |version: &str, kind: &str, initialized: bool| {
        data(
            json!({ "serverConfig": { "version": version, "type": kind, "initialized": initialized } }),
        )
    };
    let mut adapter = web([
        config("0.27.5", "Selfhosted", false),
        config("0.27.6", "Affine", true),
        config("0.27.5", "Unheard", true),
        config("0.27.4", "Selfhosted", false),
        reply(
            400,
            json!({ "errors": [{ "message": "Cannot query field \"version\" on type \"ServerConfigType\"." }] }),
        ),
        reply(503, json!({ "status": 503 })),
        reply(
            200,
            json!({ "id": "first", "email": "lin@example.com", "name": "Lin" }),
        ),
        reply(
            403,
            json!({ "status": 403, "name": "ACTION_FORBIDDEN", "type": "ACTION_FORBIDDEN" }),
        ),
        reply(
            400,
            json!({ "status": 400, "name": "INVALID_PASSWORD_LENGTH", "type": "INVALID_INPUT" }),
        ),
        reply(404, json!({ "statusCode": 404, "message": "Cannot POST" })),
    ]);
    let origin = origin();
    for (initialized, deployment) in [
        (false, Some(ServerDeployment::Selfhosted)),
        (true, Some(ServerDeployment::Cloud)),
        (true, None),
    ] {
        let status = adapter.server_status(&origin).await.unwrap();
        assert_eq!(
            (status.initialized, status.deployment),
            (initialized, deployment)
        );
    }
    for error in [
        AdminError::UnsupportedServerVersion,
        AdminError::UnsupportedServerVersion,
        AdminError::TransientNetwork,
    ] {
        assert_eq!(adapter.server_status(&origin).await, Err(error));
    }
    let admin = InitialAdmin {
        email: "lin@example.com".into(),
        password: "correct-horse".into(),
        name: Some("Lin".into()),
    };
    assert_eq!(
        adapter.create_initial_admin(&origin, &admin).await,
        Ok(InitialAdminCreated {
            user_id: "first".into(),
            email: "lin@example.com".into(),
        })
    );
    assert_eq!(
        adapter.create_initial_admin(&origin, &admin).await,
        Err(AdminError::AlreadyInitialized)
    );
    assert_eq!(
        adapter.create_initial_admin(&origin, &admin).await,
        Err(AdminError::InvalidPassword)
    );
    assert_eq!(
        adapter.create_initial_admin(&origin, &admin).await,
        Err(AdminError::Unsupported)
    );
    assert!(!format!("{admin:?}").contains("correct-horse"));
    let operations = operations(adapter);
    assert_eq!(
        names(&operations),
        [
            "serverConfig",
            "serverConfig",
            "serverConfig",
            "serverConfig",
            "serverConfig",
            "serverConfig",
            "https://example.com/api/setup/create-admin-user",
            "https://example.com/api/setup/create-admin-user",
            "https://example.com/api/setup/create-admin-user",
            "https://example.com/api/setup/create-admin-user",
        ]
    );
    assert_eq!(
        operations[6].1,
        json!({ "email": "lin@example.com", "password": "correct-horse", "name": "Lin" })
    );
    let status = ServerSetupStatus {
        version: "0.27.5".into(),
        initialized: false,
        deployment: Some(ServerDeployment::Selfhosted),
    };
    assert!(status.needs_setup());
}

#[tokio::test]
async fn viewer_is_admin_only_with_the_admin_feature_of_its_own_account() {
    let viewer = |id: &str, features: &[&str]| {
        data(json!({ "currentUser": { "id": id, "features": features } }))
    };
    let mut adapter = web([
        viewer("admin", &["Admin"]),
        viewer("admin", &[]),
        viewer("other", &["Admin"]),
        data(json!({ "currentUser": null })),
    ]);
    let scope = scope();
    for is_admin in [true, false] {
        assert_eq!(
            adapter.viewer(&scope).await,
            Ok(AdminViewer {
                user_id: "admin".into(),
                is_admin,
            })
        );
    }
    for _ in 0..2 {
        assert_eq!(
            adapter.viewer(&scope).await,
            Err(AdminError::SessionExpired)
        );
    }
    assert_eq!(names(&operations(adapter)), ["getCurrentUserFeatures"; 4]);
}

#[tokio::test]
async fn accounts_page_search_create_update_and_import() {
    let scope = scope();
    let mut adapter = web([
        data(json!({
            "users": [wire_user("lin", &["Admin"], false), wire_user("ada", &[], true)],
            "usersCount": 42,
        })),
        data(json!({ "users": [], "usersCount": 0 })),
        data(json!({ "users": [], "usersCount": 0 })),
        data(json!({ "userByEmail": wire_user("lin", &[], false) })),
        data(json!({ "userByEmail": null })),
        data(json!({ "createUser": { "id": "new" } })),
        data(json!({ "updateUser": { "id": "lin" } })),
        data(json!({ "importUsers": [
            { "__typename": "UserType", "id": "u1", "email": "a@example.com" },
            { "__typename": "UserImportFailedType", "email": "b@example.com", "error": "Email already used" },
        ] })),
        data(
            json!({ "createChangePasswordUrl": "https://example.com/auth/changePassword?token=t" }),
        ),
    ]);
    assert_eq!(
        adapter
            .list_users(&scope, &UserQuery::new(Some(" lin "), false, 20, 20))
            .await,
        Ok(UserPage {
            users: vec![user("lin", true, false), user("ada", false, true)],
            total_count: 42,
            seat_limit: None,
        })
    );
    adapter
        .list_users(&scope, &UserQuery::new(None, true, 0, 500))
        .await
        .unwrap();
    adapter
        .list_users(&scope, &UserQuery::default())
        .await
        .unwrap();
    assert_eq!(
        adapter.user_by_email(&scope, "lin@example.com").await,
        Ok(Some(user("lin", false, false)))
    );
    assert_eq!(
        adapter.user_by_email(&scope, "x@example.com").await,
        Ok(None)
    );
    let new_user = NewUser {
        email: "new@example.com".into(),
        name: Some(" ".into()),
        password: Some(String::new()),
    };
    assert_eq!(
        adapter.create_user(&scope, &new_user).await,
        Ok("new".into())
    );
    let patch = UserPatch {
        name: Some("Lin".into()),
        email: None,
    };
    adapter.update_user(&scope, "lin", &patch).await.unwrap();
    adapter
        .update_user(&scope, "lin", &UserPatch::default())
        .await
        .unwrap();
    let rows = [
        NewUser {
            email: "a@example.com".into(),
            name: Some("A".into()),
            password: Some("password1".into()),
        },
        NewUser {
            email: "b@example.com".into(),
            name: None,
            password: None,
        },
    ];
    assert_eq!(
        adapter.import_users(&scope, &rows).await,
        Ok(vec![
            ImportOutcome::Created {
                email: "a@example.com".into(),
                user_id: "u1".into(),
            },
            ImportOutcome::Failed {
                email: "b@example.com".into(),
                reason: "Email already used".into(),
            },
        ])
    );
    assert_eq!(adapter.import_users(&scope, &[]).await, Ok(vec![]));
    assert_eq!(
        adapter.password_reset_link(&scope, "lin").await,
        Ok("https://example.com/auth/changePassword?token=t".into())
    );

    let operations = operations(adapter);
    assert_eq!(
        names(&operations),
        [
            "listUsers",
            "listUsers",
            "listUsers",
            "getUserByEmail",
            "getUserByEmail",
            "createUser",
            "updateAccount",
            "ImportUsers",
            "createChangePasswordUrl",
        ]
    );
    let variables: Vec<&Value> = operations.iter().map(|(_, variables)| variables).collect();
    assert_eq!(
        variables[0],
        &json!({ "filter": { "first": 20, "skip": 20, "keyword": "lin" } })
    );
    assert_eq!(
        variables[1],
        &json!({ "filter": { "first": 100, "skip": 0, "features": ["Admin"] } })
    );
    assert_eq!(
        variables[2],
        &json!({ "filter": { "first": 20, "skip": 0 } }),
        "the default query asks for a valid page"
    );
    assert_eq!(
        variables[5],
        &json!({ "input": { "email": "new@example.com" } })
    );
    assert_eq!(
        variables[6],
        &json!({ "id": "lin", "input": { "name": "Lin" } })
    );
    assert_eq!(
        variables[7],
        &json!({ "input": { "users": [
            { "email": "a@example.com", "name": "A", "password": "password1" },
            { "email": "b@example.com" },
        ] } })
    );
    assert_eq!(
        variables[8],
        &json!({ "callbackUrl": "/auth/changePassword", "userId": "lin" })
    );
}

#[tokio::test]
async fn account_state_changes_keep_suspend_restore_ban_and_delete_apart() {
    let scope = scope();
    let mut adapter = web([
        data(json!({ "enableUser": { "id": "lin", "disabled": false } })),
        data(json!({ "banUser": { "id": "lin", "disabled": true } })),
        data(json!({ "deleteUser": { "success": true } })),
        data(json!({ "updateUserFeatures": ["Admin"] })),
        data(json!({ "updateUserFeatures": [] })),
        data(json!({ "updateUserFeatures": ["Admin"] })),
    ]);
    assert_eq!(
        adapter.suspend_user(&scope, "lin").await,
        Err(AdminError::Unsupported)
    );
    adapter.restore_user(&scope, "lin").await.unwrap();
    adapter.ban_user(&scope, "lin").await.unwrap();
    adapter.delete_user(&scope, "lin").await.unwrap();
    adapter.set_admin(&scope, "lin", true).await.unwrap();
    adapter.set_admin(&scope, "lin", false).await.unwrap();
    assert!(matches!(
        adapter.set_admin(&scope, "lin", false).await,
        Err(AdminError::Protocol(_))
    ));
    // The own account of the caller never reaches the server.
    for result in [
        adapter.suspend_user(&scope, "admin").await,
        adapter.ban_user(&scope, "admin").await,
        adapter.delete_user(&scope, "admin").await,
        adapter.set_admin(&scope, "admin", false).await,
    ] {
        assert_eq!(result, Err(AdminError::SelfDemotionForbidden));
    }
    let operations = operations(adapter);
    assert_eq!(
        names(&operations),
        [
            "enableUser",
            "disableUser",
            "deleteUser",
            "updateAccountFeatures",
            "updateAccountFeatures",
            "updateAccountFeatures",
        ]
    );
    assert_eq!(
        operations[3].1,
        json!({ "userId": "lin", "features": ["Admin"] })
    );
    assert_eq!(operations[4].1, json!({ "userId": "lin", "features": [] }));
}

#[tokio::test]
async fn admin_failures_never_end_the_session_of_the_caller() {
    let rest_failure = |status: u16| reply(status, json!({ "status": status, "message": "x" }));
    let cases = [
        (rest_failure(401), AdminError::SessionExpired),
        (rest_failure(403), AdminError::Forbidden),
        (
            failure(403, "ACTION_FORBIDDEN", "ACTION_FORBIDDEN"),
            AdminError::Forbidden,
        ),
        (
            failure(403, "FORBIDDEN", "NO_PERMISSION"),
            AdminError::Forbidden,
        ),
        (
            failure(404, "USER_NOT_FOUND", "RESOURCE_NOT_FOUND"),
            AdminError::UserNotFound,
        ),
        (
            failure(400, "EMAIL_ALREADY_USED", "RESOURCE_ALREADY_EXISTS"),
            AdminError::EmailAlreadyUsed,
        ),
        (
            failure(400, "INVALID_EMAIL", "INVALID_INPUT"),
            AdminError::InvalidEmail,
        ),
        (
            failure(403, "CANNOT_DELETE_ALL_ADMIN_ACCOUNT", "ACTION_FORBIDDEN"),
            AdminError::LastAdminProtected,
        ),
        (
            failure(403, "CANNOT_DELETE_OWN_ACCOUNT", "ACTION_FORBIDDEN"),
            AdminError::SelfDemotionForbidden,
        ),
        (
            failure(403, "NO_MORE_SEAT", "BAD_REQUEST"),
            AdminError::SeatLimitReached,
        ),
        (
            failure(401, "AUTHENTICATION_REQUIRED", "AUTHENTICATION_REQUIRED"),
            AdminError::SessionExpired,
        ),
        (
            failure(
                403,
                "CANNOT_DELETE_ACCOUNT_WITH_OWNED_TEAM_WORKSPACE",
                "ACTION_FORBIDDEN",
            ),
            AdminError::OwnsTeamWorkspace,
        ),
        (
            failure(403, "STORAGE_QUOTA_EXCEEDED", "QUOTA_EXCEEDED"),
            AdminError::QuotaExceeded,
        ),
        (rest_failure(503), AdminError::TransientNetwork),
        // A gateway failure wins over an administration name in its body.
        (
            reply(502, json!({ "name": "USER_NOT_FOUND", "status": 404 })),
            AdminError::TransientNetwork,
        ),
        (
            rest_failure(429),
            AdminError::RateLimited {
                retry_after_ms: None,
            },
        ),
    ];
    let expected: Vec<AdminError> = cases.iter().map(|(_, error)| error.clone()).collect();
    let mut adapter = web(cases.into_iter().map(|(response, _)| response));
    let scope = scope();
    let mut found = Vec::new();
    for _ in 0..expected.len() {
        found.push(adapter.delete_user(&scope, "lin").await.unwrap_err());
    }
    assert_eq!(found, expected);
    assert_eq!(
        names(&operations(adapter)),
        vec!["deleteUser"; expected.len()]
    );
}

fn app_config() -> Value {
    json!({
        "server": {
            "name": "Lin's notes",
            "externalUrl": "https://notes.example.com",
            "hosts": ["notes.example.org"],
            "listenAddr": "0.0.0.0",
            "port": 3010,
            "https": true,
        },
        "auth": {
            "allowSignup": true,
            "allowSignupForOauth": false,
            "requireEmailDomainVerification": true,
            "passwordRequirements": { "min": 8, "max": 32 },
            "trustedCloudflareHeaders": true,
            "newAccountActionDelay": 600,
        },
        "mailer": {
            "SMTP": {
                "name": "mail.example.com",
                "host": "smtp.example.com",
                "port": 465,
                "username": "mailer",
                "sender": "Notes <noreply@example.com>",
                "ignoreTLS": false,
            },
            "fallbackSMTP": { "host": "fallback.example.com" },
        },
        "redis": { "host": "redis", "port": 6379, "db": 0, "username": "" },
        "indexer": { "enabled": true, "provider": {
            "type": "manticoresearch", "endpoint": "http://search-user:search-pass@search:9308",
        } },
        "payment": { "enabled": true, "stripe": { "apiKey": "sk_live_private" } },
        "telemetry": { "ga4": { "measurementId": "G-PRIVATE" } },
        "captcha": { "enabled": true },
        "metrics": { "enabled": true },
        "websocket": { "transports": ["websocket"] },
        "flags": { "allowGuestDemoWorkspace": true },
    })
}

fn app_config_metadata() -> Value {
    let meta = |source: &str, configured: bool| json!({ "source": source, "settable": true, "configured": configured });
    json!({
        "mailer": { "SMTP": { "password": meta("database", true) } },
        "storages": { "blob": { "storage": meta("file", true) } },
        "oauth": { "providers": {
            "google": meta("environment", true),
            "github": meta("default", false),
            "apple": meta("default", false),
            "oidc": meta("database", true),
        } },
        "db": { "datasourceUrl": meta("environment", true) },
        "crypto": { "privateKey": meta("environment", true) },
    })
}

#[tokio::test]
async fn settings_read_keeps_only_the_allowlisted_keys() {
    let mut adapter = web([data(json!({
        "appConfig": app_config(),
        "appConfigMetadata": app_config_metadata(),
    }))]);
    let settings = adapter.settings(&scope()).await.unwrap();
    let summary = |provider, configured, source| OAuthProviderSummary {
        provider,
        configured,
        source,
    };
    assert_eq!(
        settings,
        AdminSettings {
            basics: ServerBasicsConfig {
                name: Some("Lin's notes".into()),
                external_url: "https://notes.example.com".into(),
                hosts: vec!["notes.example.org".into()],
            },
            access: AccessPasswordConfig {
                allow_signup: true,
                allow_signup_for_oauth: false,
                require_email_domain_verification: true,
                password_requirements: PasswordLimits {
                    min_length: 8,
                    max_length: 32,
                },
            },
            mailer: MailerSettings {
                config: MailerConfig {
                    name: "mail.example.com".into(),
                    host: "smtp.example.com".into(),
                    port: 465,
                    username: "mailer".into(),
                    password: None,
                    sender: "Notes <noreply@example.com>".into(),
                    ignore_tls: false,
                },
                password_configured: true,
            },
            storage: ObjectStorageSummary {
                configured: true,
                source: ConfigSource::File,
            },
            oauth: vec![
                summary(OAuthProvider::Google, true, ConfigSource::Environment),
                summary(OAuthProvider::GitHub, false, ConfigSource::Default),
                summary(OAuthProvider::Apple, false, ConfigSource::Default),
                summary(OAuthProvider::Oidc, true, ConfigSource::Database),
            ],
            infra: InfraSummary {
                database_configured: true,
                redis_host: Some("redis".into()),
                redis_port: Some(6379),
                redis_db: Some(0),
                indexer_provider: Some("manticoresearch".into()),
                indexer_endpoint: Some("http://search:9308".into()),
                listen_addr: Some("0.0.0.0".into()),
                port: Some(3010),
                trusted_cloudflare_headers: true,
            },
        }
    );
    let shown = format!("{settings:?}");
    for private in [
        "sk_live_private",
        "G-PRIVATE",
        "fallback.example.com",
        "websocket",
        "search-pass",
    ] {
        assert!(!shown.contains(private), "{private} reached the client");
    }
    assert_eq!(names(&operations(adapter)), ["appConfig"]);
}

fn valid(updates: &[(&str, &str)]) -> RawHttpResponse {
    let rows: Vec<Value> = updates
        .iter()
        .map(|(module, key)| json!({ "module": module, "key": key, "valid": true, "error": null }))
        .collect();
    data(json!({ "validateAppConfig": rows }))
}

fn server_issue(field: AdminField, text: &str) -> ValidationIssue {
    ValidationIssue {
        field,
        reason: IssueReason::Server(text.into()),
    }
}

fn written(operation: &(String, Value)) -> Vec<String> {
    operation.1["updates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|update| {
            format!(
                "{}.{}",
                update["module"].as_str().unwrap(),
                update["key"].as_str().unwrap()
            )
        })
        .collect()
}

#[tokio::test]
async fn a_patch_writes_only_the_settings_that_it_changes() {
    let scope = scope();
    let basics = ServerBasicsConfig {
        name: Some("Notes".into()),
        external_url: "https://notes.example.com".into(),
        hosts: vec![],
    };
    let access = AccessPasswordConfig {
        allow_signup: true,
        allow_signup_for_oauth: true,
        require_email_domain_verification: false,
        password_requirements: PasswordLimits {
            min_length: 8,
            max_length: 32,
        },
    };
    let mailer = MailerConfig {
        host: "smtp.example.com".into(),
        port: 465,
        ..MailerConfig::default()
    };
    let changes = [
        SettingsChange::Basics(ServerBasicsPatch::between(
            &basics,
            &ServerBasicsConfig {
                hosts: vec!["notes.example.org".into()],
                ..basics.clone()
            },
        )),
        SettingsChange::Access(AccessPasswordPatch::between(
            &access,
            &AccessPasswordConfig {
                allow_signup: false,
                ..access
            },
        )),
        SettingsChange::Mailer(MailerPatch::between(
            &mailer,
            &MailerConfig {
                ignore_tls: true,
                ..mailer.clone()
            },
        )),
        SettingsChange::Basics(ServerBasicsPatch::between(
            &basics,
            &ServerBasicsConfig {
                name: None,
                ..basics.clone()
            },
        )),
    ];
    let mut replies = Vec::new();
    for key in [
        ("server", "hosts"),
        ("auth", "allowSignup"),
        ("mailer", "SMTP.ignoreTLS"),
        ("server", "name"),
    ] {
        replies.push(valid(&[key]));
        // The answer repeats every value of its group; the outcome stays `Saved`.
        replies.push(data(json!({ "updateAppConfig": app_config() })));
    }
    let mut adapter = web(replies);
    for change in &changes {
        assert_eq!(
            adapter.apply_settings(&scope, change).await,
            Ok(ConfigOutcome::Saved)
        );
    }
    // An unchanged group sends nothing.
    let unchanged = SettingsChange::Mailer(MailerPatch::between(&mailer, &mailer));
    assert_eq!(
        adapter.validate_settings(&scope, &unchanged).await,
        Ok(vec![])
    );
    assert_eq!(
        adapter.apply_settings(&scope, &unchanged).await,
        Ok(ConfigOutcome::Saved)
    );
    let operations = operations(adapter);
    let writes: Vec<Vec<String>> = operations.iter().map(written).collect();
    assert_eq!(
        writes,
        [
            vec!["server.hosts"; 2],
            vec!["auth.allowSignup"; 2],
            vec!["mailer.SMTP.ignoreTLS"; 2],
            vec!["server.name"; 2],
        ]
        .concat()
        .into_iter()
        .map(|key| vec![key.to_owned()])
        .collect::<Vec<_>>()
    );
    assert_eq!(
        operations[7].1["updates"],
        json!([{ "module": "server", "key": "name", "clear": true }])
    );
}

#[tokio::test]
async fn settings_changes_validate_before_they_save() {
    let scope = scope();
    let storage = ObjectStorageConfig::R2 {
        bucket: "blobs".into(),
        account_id: "account".into(),
        jurisdiction: R2Jurisdiction::Eu,
        access_key_id: "key".into(),
        secret_access_key: "secret".into(),
    };
    let oidc = OAuthProviderConfig {
        provider: OAuthProvider::Oidc,
        client_id: "client".into(),
        client_secret: "secret".into(),
        oidc: Some(OidcSettings {
            issuer: "https://id.example.com".into(),
            allow_private_network: false,
        }),
        apple_key: None,
    };
    let apple = OAuthProviderConfig {
        provider: OAuthProvider::Apple,
        client_id: "com.example.notes".into(),
        client_secret: String::new(),
        oidc: None,
        apple_key: Some(AppleOAuthKey {
            key_id: "KEY123".into(),
            team_id: "TEAM456".into(),
            private_key: "-----BEGIN PRIVATE KEY-----".into(),
        }),
    };
    let mut adapter = web([
        // Storage: valid and saved.
        valid(&[("storages", "blob.storage")]),
        data(json!({ "updateAppConfig": {} })),
        // OIDC: refused by the check.
        data(json!({ "validateAppConfig": [{
            "module": "oauth", "key": "providers.oidc", "valid": false, "error": "invalid OIDC issuer URL",
        }] })),
        // Clear Google: valid, but the save refuses the setting by name.
        valid(&[("oauth", "providers.google")]),
        reply(
            200,
            json!({ "data": null, "errors": [{ "message": "x", "extensions": {
            "status": 400, "name": "INVALID_APP_CONFIG", "type": "INVALID_INPUT",
            "data": { "module": "oauth", "key": "providers.google", "hint": "Invalid value" },
        } }] }),
        ),
        // Apple: valid, but the save refuses the whole input without a setting.
        valid(&[("oauth", "providers.apple")]),
        failure(400, "INVALID_APP_CONFIG_INPUT", "INVALID_INPUT"),
        // Storage again: another administrator saved first.
        valid(&[("storages", "blob.storage")]),
        failure(400, "CONFIG_CONFLICT", "RESOURCE_ALREADY_EXISTS"),
        // A check that names a key outside the allowlist is a protocol failure.
        data(json!({ "validateAppConfig": [{
            "module": "payment", "key": "enabled", "valid": false, "error": "x",
        }] })),
    ]);
    let set = |config: &OAuthProviderConfig| {
        SettingsChange::OAuth(OAuthProviderChange::Set(config.clone()))
    };
    let storage_change = SettingsChange::Storage(storage);
    assert_eq!(
        adapter.apply_settings(&scope, &storage_change).await,
        Ok(ConfigOutcome::Saved)
    );
    let oidc_field = AdminField::OAuthProvider(OAuthProvider::Oidc);
    assert_eq!(
        adapter.apply_settings(&scope, &set(&oidc)).await,
        Ok(ConfigOutcome::Invalid(vec![server_issue(
            oidc_field,
            "invalid OIDC issuer URL"
        )]))
    );
    let clear_google = SettingsChange::OAuth(OAuthProviderChange::Clear(OAuthProvider::Google));
    assert_eq!(
        adapter.apply_settings(&scope, &clear_google).await,
        Ok(ConfigOutcome::Invalid(vec![server_issue(
            AdminField::OAuthProvider(OAuthProvider::Google),
            "Invalid value"
        )]))
    );
    assert_eq!(
        adapter.apply_settings(&scope, &set(&apple)).await,
        Ok(ConfigOutcome::Invalid(vec![server_issue(
            AdminField::OAuthProvider(OAuthProvider::Apple),
            "INVALID_APP_CONFIG_INPUT"
        )]))
    );
    assert!(matches!(
        adapter.apply_settings(&scope, &storage_change).await,
        Err(AdminError::Conflict(_))
    ));
    assert!(matches!(
        adapter.validate_settings(&scope, &storage_change).await,
        Err(AdminError::Protocol(_))
    ));
    // A change that the client refuses sends nothing.
    let zero_port = SettingsChange::Mailer(MailerPatch {
        port: Some(0),
        ..MailerPatch::default()
    });
    assert_eq!(
        adapter.apply_settings(&scope, &zero_port).await,
        Ok(ConfigOutcome::Invalid(vec![ValidationIssue {
            field: AdminField::SmtpPort,
            reason: IssueReason::ZeroPort,
        }]))
    );

    let operations = operations(adapter);
    assert_eq!(
        names(&operations),
        [
            "validateConfig",
            "updateAppConfig",
            "validateConfig",
            "validateConfig",
            "updateAppConfig",
            "validateConfig",
            "updateAppConfig",
            "validateConfig",
            "updateAppConfig",
            "validateConfig",
        ]
    );
    assert_eq!(
        operations[1].1["updates"],
        json!([{ "module": "storages", "key": "blob.storage", "value": {
            "provider": "cloudflare-r2",
            "bucket": "blobs",
            "config": {
                "accountId": "account",
                "jurisdiction": "eu",
                "credentials": { "accessKeyId": "key", "secretAccessKey": "secret" },
            },
        } }])
    );
    assert_eq!(
        operations[2].1["updates"],
        json!([{ "module": "oauth", "key": "providers.oidc", "value": {
            "clientId": "client",
            "clientSecret": "secret",
            "args": {},
            "issuer": "https://id.example.com",
            "allowPrivateNetwork": false,
        } }])
    );
    assert_eq!(
        operations[4].1["updates"],
        json!([{ "module": "oauth", "key": "providers.google", "clear": true }])
    );
    assert_eq!(
        operations[6].1["updates"],
        json!([{ "module": "oauth", "key": "providers.apple", "value": {
            "clientId": "com.example.notes",
            "args": {
                "keyId": "KEY123",
                "teamId": "TEAM456",
                "privateKey": "-----BEGIN PRIVATE KEY-----",
            },
        } }])
    );
}

#[tokio::test]
async fn every_settings_change_writes_only_allowlisted_keys() {
    let changes = [
        SettingsChange::Basics(ServerBasicsPatch {
            name: Some(Some("Notes".into())),
            external_url: Some(String::new()),
            hosts: Some(vec![]),
        }),
        SettingsChange::Access(AccessPasswordPatch {
            allow_signup: Some(false),
            allow_signup_for_oauth: Some(true),
            require_email_domain_verification: Some(false),
            password_requirements: Some(PasswordLimits {
                min_length: 10,
                max_length: 64,
            }),
        }),
        SettingsChange::Mailer(MailerPatch {
            name: Some(String::new()),
            host: Some("smtp.example.com".into()),
            port: Some(25),
            username: Some("mailer".into()),
            password: Some("smtp-secret".into()),
            sender: Some("noreply@example.com".into()),
            ignore_tls: Some(false),
        }),
        SettingsChange::Storage(ObjectStorageConfig::Local {
            bucket: "blobs".into(),
            path: "/data".into(),
        }),
        SettingsChange::Storage(ObjectStorageConfig::S3 {
            bucket: "blobs".into(),
            region: "us-east-1".into(),
            endpoint: None,
            access_key_id: "key".into(),
            secret_access_key: "secret".into(),
            force_path_style: true,
        }),
    ];
    let mut adapter = web(changes
        .iter()
        .map(|_| data(json!({ "validateAppConfig": [] }))));
    for change in &changes {
        assert_eq!(
            adapter.validate_settings(&scope(), change).await,
            Ok(vec![])
        );
    }
    let allowed = ["server", "auth", "mailer", "storages", "oauth"];
    let operations = operations(adapter);
    for (_, variables) in &operations {
        for update in variables["updates"].as_array().unwrap() {
            assert!(
                allowed.contains(&update["module"].as_str().unwrap()),
                "{update}"
            );
        }
    }
    assert_eq!(
        operations[3].1["updates"][0]["value"],
        json!({ "provider": "fs", "bucket": "blobs", "config": { "path": "/data" } })
    );
    assert_eq!(
        operations.iter().flat_map(written).collect::<Vec<_>>(),
        [
            "server.name",
            "server.externalUrl",
            "server.hosts",
            "auth.allowSignup",
            "auth.allowSignupForOauth",
            "auth.requireEmailDomainVerification",
            "auth.passwordRequirements",
            "mailer.SMTP.name",
            "mailer.SMTP.host",
            "mailer.SMTP.port",
            "mailer.SMTP.username",
            "mailer.SMTP.password",
            "mailer.SMTP.sender",
            "mailer.SMTP.ignoreTLS",
            "storages.blob.storage",
            "storages.blob.storage",
        ]
    );
}

#[tokio::test]
async fn test_email_reports_mail_server_refusals_apart_from_access() {
    let scope = scope();
    let mut adapter = web([
        data(json!({ "sendTestEmail": true })),
        data(json!({ "sendTestEmail": false })),
        failure(400, "MAILER_SERVICE_IS_NOT_CONFIGURED", "ACTION_FORBIDDEN"),
        failure(400, "BAD_REQUEST", "BAD_REQUEST"),
        failure(400, "VALIDATION_ERROR", "INVALID_INPUT"),
    ]);
    let mut mailer = MailerConfig {
        name: "mail.example.com".into(),
        host: "smtp.example.com".into(),
        port: 465,
        username: "mailer".into(),
        password: None,
        sender: "noreply@example.com".into(),
        ignore_tls: false,
    };
    adapter.send_test_email(&scope, &mailer).await.unwrap();
    mailer.password = Some("new-secret".into());
    for error in [
        AdminError::MailDeliveryFailed,
        AdminError::MailerNotConfigured,
        AdminError::MailDeliveryFailed,
        AdminError::MailDeliveryFailed,
    ] {
        assert_eq!(adapter.send_test_email(&scope, &mailer).await, Err(error));
    }
    let operations = operations(adapter);
    assert_eq!(
        operations[0].1["config"],
        json!({
            "name": "mail.example.com",
            "host": "smtp.example.com",
            "port": 465,
            "sender": "noreply@example.com",
            "username": "mailer",
            "ignoreTLS": false,
        })
    );
    assert_eq!(operations[1].1["config"]["password"], "new-secret");
}

#[tokio::test]
async fn about_signing_keys_and_mail_summary_read_typed_values() {
    let scope = scope();
    let keys = json!([
        { "id": "k2", "status": "active", "source": "admin", "createdAt": TIME,
          "retiredAt": null, "verifyUntil": null, "canDelete": false },
        { "id": "k1", "status": "retiring", "source": "auto", "createdAt": null,
          "retiredAt": TIME, "verifyUntil": TIME, "canDelete": true },
    ]);
    let mut adapter = web([
        data(
            json!({ "serverConfig": { "version": "0.27.6", "type": "Selfhosted", "availableUpgrade": {
            "version": "0.28.0", "url": "https://example.com/release", "changelog": "Notes",
            "publishedAt": TIME,
        } } }),
        ),
        data(json!({ "instanceLicense": null })),
        data(
            json!({ "serverConfig": { "version": "0.27.6", "type": "Selfhosted", "availableUpgrade": null } }),
        ),
        data(json!({ "instanceLicense": null })),
        data(json!({ "authSigningKeys": keys })),
        data(json!({ "rotateAuthSigningKey": keys })),
        data(json!({ "deleteAuthSigningKey": keys })),
        failure(400, "INVALID_APP_CONFIG_INPUT", "INVALID_INPUT"),
        data(
            json!({ "authSigningKeys": [{ "id": "k", "status": "unknown", "source": "auto",
            "createdAt": null, "retiredAt": null, "verifyUntil": null, "canDelete": false }] }),
        ),
        data(json!({ "adminMailDeliveries": { "summary": {
            "total": 10, "sent": 7, "failed": 1, "skipped": 1, "canceled": 0,
            "queued": 1, "sending": 0, "retryWait": 0, "successRate": 0.7,
        }, "byType": [] } })),
    ]);
    let about = |available_upgrade| ServerAbout {
        server_version: "0.27.6".into(),
        deployment: Some(ServerDeployment::Selfhosted),
        available_upgrade,
        license: None,
    };
    assert_eq!(
        adapter.about(&scope).await,
        Ok(about(Some(ServerRelease {
            version: "0.28.0".into(),
            url: "https://example.com/release".into(),
            changelog: "Notes".into(),
            published_at_ms: Some(TIME_MS),
        })))
    );
    assert_eq!(adapter.about(&scope).await, Ok(about(None)));
    let expected = SigningKeysSummary {
        keys: vec![
            SigningKey {
                id: "k2".into(),
                status: SigningKeyStatus::Active,
                source: SigningKeySource::Admin,
                created_at_ms: Some(TIME_MS),
                retired_at_ms: None,
                verify_until_ms: None,
                can_delete: false,
            },
            SigningKey {
                id: "k1".into(),
                status: SigningKeyStatus::Retiring,
                source: SigningKeySource::Auto,
                created_at_ms: None,
                retired_at_ms: Some(TIME_MS),
                verify_until_ms: Some(TIME_MS),
                can_delete: true,
            },
        ],
    };
    assert_eq!(adapter.signing_keys(&scope).await, Ok(expected.clone()));
    assert_eq!(
        adapter.rotate_signing_key(&scope, "k1").await,
        Ok(expected.clone())
    );
    assert_eq!(adapter.delete_signing_key(&scope, "k1").await, Ok(expected));
    assert!(matches!(
        adapter.rotate_signing_key(&scope, "stale").await,
        Err(AdminError::Conflict(_))
    ));
    assert!(matches!(
        adapter.signing_keys(&scope).await,
        Err(AdminError::Protocol(_))
    ));
    assert_eq!(
        adapter.mail_delivery_summary(&scope).await,
        Ok(MailDeliverySummary {
            window_hours: 24,
            total: 10,
            sent: 7,
            failed: 1,
            skipped: 1,
            canceled: 0,
            queued: 1,
            sending: 0,
            retry_wait: 0,
            success_rate: 0.7,
        })
    );
    let operations = operations(adapter);
    assert_eq!(
        names(&operations),
        [
            "adminServerConfig",
            "getInstanceLicense",
            "adminServerConfig",
            "getInstanceLicense",
            "authSigningKeys",
            "rotateAuthSigningKey",
            "deleteAuthSigningKey",
            "rotateAuthSigningKey",
            "authSigningKeys",
            "adminMailDeliveries",
        ]
    );
    assert_eq!(operations[5].1, json!({ "expectedActiveKeyId": "k1" }));
    assert_eq!(operations[6].1, json!({ "id": "k1" }));
    assert_eq!(operations[9].1, json!({ "input": { "hours": 24 } }));
}

#[tokio::test]
async fn about_gates_instance_license_by_deployment_and_handles_v027_and_auth_errors() {
    use affine_client::{
        admin::ServerLicense,
        remote::{LicenseActivationMode, LicenseScopeKind},
    };

    let scope = scope();

    // 1. Cloud: only 1 request (0 instanceLicense).
    let mut cloud = web([data(json!({
        "serverConfig": {
            "version": "0.28.0",
            "type": "Cloud",
            "features": ["Payment"],
            "availableUpgrade": null
        }
    }))]);
    assert_eq!(
        cloud.about(&scope).await,
        Ok(ServerAbout {
            server_version: "0.28.0".into(),
            deployment: Some(ServerDeployment::Cloud),
            available_upgrade: None,
            license: None,
        })
    );
    assert_eq!(names(&operations(cloud)), ["adminServerConfig"]);

    // 2. Free OSS (SelfhostedOss): only 1 request (0 instanceLicense).
    let mut oss = web([data(json!({
        "serverConfig": {
            "version": "0.28.0",
            "type": "Selfhosted",
            "features": ["SelfhostedOss"],
            "availableUpgrade": null
        }
    }))]);
    assert_eq!(
        oss.about(&scope).await,
        Ok(ServerAbout {
            server_version: "0.28.0".into(),
            deployment: Some(ServerDeployment::Selfhosted),
            available_upgrade: None,
            license: None,
        })
    );
    assert_eq!(names(&operations(oss)), ["adminServerConfig"]);

    // 3. Selfhosted Pro: 2 requests, decodes 0.28 instanceLicense;
    //    0.27.6 async-graphql "Unknown field" degrades safely to None;
    //    mixed missing-field + Forbidden error does NOT degrade.
    let mut pro = web([
        data(json!({
            "serverConfig": {
                "version": "0.28.0",
                "type": "Selfhosted",
                "features": ["SelfhostedTeam"],
                "availableUpgrade": null
            }
        })),
        data(json!({
            "instanceLicense": {
                "quantity": 50,
                "recurring": "Yearly",
                "installedAt": TIME,
                "validatedAt": TIME,
                "expiredAt": TIME,
                "variant": "Onetime",
                "activationMode": "Embedded",
                "scope": "Instance",
                "organization": "Acme Corp",
                "readOnly": true
            }
        })),
        data(json!({
            "serverConfig": {
                "version": "0.27.6",
                "type": "Selfhosted",
                "features": [],
                "availableUpgrade": null
            }
        })),
        reply(
            200,
            json!({
                "data": null,
                "errors": [{
                    "message": "Unknown field \"instanceLicense\" on type \"Query\"."
                }]
            }),
        ),
        data(json!({
            "serverConfig": {
                "version": "0.28.0",
                "type": "Selfhosted",
                "features": [],
                "availableUpgrade": null
            }
        })),
        reply(
            200,
            json!({
                "data": null,
                "errors": [
                    { "message": "Unknown field \"instanceLicense\" on type \"Query\"." },
                    { "message": "Forbidden", "extensions": { "status": 403, "name": "FORBIDDEN", "type": "FORBIDDEN" } }
                ]
            }),
        ),
    ]);

    assert_eq!(
        pro.about(&scope).await,
        Ok(ServerAbout {
            server_version: "0.28.0".into(),
            deployment: Some(ServerDeployment::Selfhosted),
            available_upgrade: None,
            license: Some(ServerLicense {
                seat_limit: Some(50),
                expires_at_ms: Some(TIME_MS),
                activation_mode: Some(LicenseActivationMode::Embedded),
                scope: Some(LicenseScopeKind::Instance),
                organization: Some("Acme Corp".into()),
                read_only: true,
            }),
        })
    );
    assert_eq!(
        pro.about(&scope).await,
        Ok(ServerAbout {
            server_version: "0.27.6".into(),
            deployment: Some(ServerDeployment::Selfhosted),
            available_upgrade: None,
            license: None,
        })
    );
    assert!(
        pro.about(&scope).await.is_err(),
        "mixed missing-field and Forbidden error must not degrade to Ok(None)"
    );
    assert_eq!(
        names(&operations(pro)),
        [
            "adminServerConfig",
            "getInstanceLicense",
            "adminServerConfig",
            "getInstanceLicense",
            "adminServerConfig",
            "getInstanceLicense",
        ]
    );
}
