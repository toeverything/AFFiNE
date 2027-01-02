//! Cloud auth, multi-server F3 enforcement, EnableCloud migration, Account lifecycle
//! (`ReauthRequired`, `VaultLocked`, 3-choice `SignOutGuard`, `Sealed`), and `AwarenessBridge` tests.

use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    future::{Future, ready},
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
    time::Duration,
};

use affine_client::{
    AccountAccess, AuthError, CredentialVault, DEFAULT_CLOUD_SERVER_ID, EnableCloudPhase, HostKind,
    PlatformKind, Scope, SignInStep, SignOutChoice, SignOutGuard, SwitchCommit, VaultError,
    WorkspaceSyncStatus,
    auth::{AccountCredentials, SignOutProgress, VaultFuture},
    enable_cloud::{EnableCloudSnapshot, RootCheck, TargetView, seed_root_update},
    remote::{
        AccountProfile, AuthorizedBlobSource, BlobPort, BlobReceipt, BlobReceiptKind, CaptchaProof,
        CatalogPort, DocumentPeer, LoginExchange, LoginMethod, LoginPreflight, OAuthStart,
        PeerInput, PeerTransportAction, PushUpdate, Quota, RefreshAttempt, RemoteError,
        RemoteFuture, RemoteResult, RemoteWorkspace, ServerCapabilities, ServerDeployment,
        ServerProbe, ServerProbePort, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
    },
};
use affine_mobile::{
    Locale, MobileA11yAction, MobileRoute, MobileSheet, MobileShellView, SettingsGroupId,
    WorkspaceData, WorkspaceSummary,
    a11y::perform_a11y_action,
    build_accessibility_tree, register_mobile_fonts, seed_showcase_state,
    state::{
        LocalWorkspaceCopySource, MobileCloudHost, MobileReleaseChannel,
        advance_enable_cloud_prepare, is_supported_server_version, official_cloud_url,
    },
    validate_accessibility_tree,
};
use affine_store::{
    AccountScope, CanonicalOrigin, CommitReceipt, DocAddress, DocRoute, LOCAL_USER_ID, LocalSeq,
    PeerSyncEvent, WorkspaceResource,
};
use blocksuite_playground_doc::awareness::{AwarenessPayload, RoomAwareness};
use ui::{
    Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
    prelude::*, px, size,
};
use ui_tokens::ThemeMode;

#[derive(Default)]
pub(super) struct MemoryVault {
    records: BTreeMap<AccountScope, AccountCredentials>,
}

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio test runtime")
        .block_on(fut)
}

impl CredentialVault for MemoryVault {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        let keys = self.records.keys().cloned().collect();
        Box::pin(ready(Ok(keys)))
    }

    fn load(&mut self, scope: &AccountScope) -> VaultFuture<'_, AccountCredentials> {
        let res = self.records.get(scope).cloned().ok_or(VaultError::NotFound);
        Box::pin(ready(res))
    }

    fn compare_and_swap(
        &mut self,
        expected_generation: Option<u64>,
        next: AccountCredentials,
    ) -> VaultFuture<'_, ()> {
        let current = self.records.get(&next.scope).map(|r| r.generation);
        if current != expected_generation {
            return Box::pin(ready(Err(VaultError::GenerationConflict { current })));
        }
        self.records.insert(next.scope.clone(), next);
        Box::pin(ready(Ok(())))
    }

    fn remove<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        expected_generation: u64,
    ) -> VaultFuture<'a, ()> {
        let current = self.records.get(scope).map(|r| r.generation);
        if current != Some(expected_generation) {
            return Box::pin(ready(Err(VaultError::GenerationConflict { current })));
        }
        self.records.remove(scope);
        Box::pin(ready(Ok(())))
    }
}

#[derive(Default)]
struct MockSessionPort {
    methods: Vec<LoginMethod>,
    resend_count: usize,
    sign_out_calls: usize,
}

impl SessionPort for MockSessionPort {
    fn preflight<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(ready(Ok(LoginPreflight {
            attempt_id: "preflight-1".to_string(),
            methods: self.methods.clone(),
        })))
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        self.resend_count += 1;
        Box::pin(ready(Ok(format!("attempt-{}", self.resend_count))))
    }

    fn send_magic_link<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _client_nonce: Option<&'a str>,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn start_oauth<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        provider: &'a str,
        _redirect_uri: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        Box::pin(ready(Ok(OAuthStart {
            authorization_url: format!("{}/oauth/{provider}", origin.as_str()),
            state: "st-1".to_string(),
        })))
    }

    fn exchange<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        _exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(ready(Ok(SessionGrant {
            scope: AccountScope {
                origin: origin.clone(),
                user_id: "alice".to_string(),
            },
            session: SessionInfo {
                id: "sess-1".to_string(),
                device_name: Some("iPhone".to_string()),
                ..Default::default()
            },
            credentials: SessionCredentials::Tokens {
                access_token: "acc-1".to_string(),
                refresh_token: "ref-1".to_string(),
                access_expires_at_ms: Some(1_900_000_000_000),
            },
        })))
    }

    fn refresh<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _attempt: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(ready(Err(RemoteError::SessionExpired)))
    }

    fn sign_out<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _session_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        self.sign_out_calls += 1;
        Box::pin(ready(Ok(())))
    }

    fn revoke_all_sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(ready(Ok(Vec::new())))
    }
}

struct MockProbePort;

impl ServerProbePort for MockProbePort {
    fn probe<'a>(&'a mut self, _origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        Box::pin(ready(Ok(ServerProbe {
            name: "Self-Hosted".to_string(),
            version: "0.27.5".to_string(),
            captcha_required: false,
            capabilities: None,
            oauth_providers: None,
            config: Some(serde_json::json!({ "serverName": "Self-Hosted" })),
        })))
    }
}

struct AmbiguousCatalog {
    list_calls: usize,
    last_seed: Option<Vec<u8>>,
}

impl CatalogPort for AmbiguousCatalog {
    fn list_workspaces<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        self.list_calls += 1;
        let list = if self.list_calls == 1 {
            Vec::new()
        } else {
            vec![
                RemoteWorkspace {
                    id: "ws-remote-1".to_string(),
                    name: "AFFiNE Core".to_string(),
                    read_only: false,
                },
                RemoteWorkspace {
                    id: "ws-remote-2".to_string(),
                    name: "AFFiNE Core".to_string(),
                    read_only: false,
                },
            ]
        };
        Box::pin(ready(Ok(list)))
    }

    fn create_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _name: &'a str,
        init_update_v1: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        self.last_seed = init_update_v1;
        Box::pin(ready(Err(RemoteError::TransientNetwork)))
    }

    fn delete_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn account_profile<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(ready(Ok(AccountProfile {
            id: "alice".to_string(),
            email: Some("alice@example.com".to_string()),
            name: Some("Alice".to_string()),
            avatar_url: None,
        })))
    }

    fn quota<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        Box::pin(ready(Ok(Quota {
            storage_used_bytes: 0,
            storage_limit_bytes: None,
        })))
    }
}

#[test]
fn cold_start_is_pure_local_first_without_login_wall_or_fake_sync() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    assert_eq!(state.active_workspace().scope.account_id, LOCAL_USER_ID);
    assert!(!state.active_workspace().summary.is_cloud);
    assert_eq!(
        state.active_workspace().sync_status,
        WorkspaceSyncStatus::Offline
    );
    assert!(state.settings.account_email.is_empty());
    assert!(state.cloud.active_account_info().is_none());
    assert_eq!(state.active_sheet, MobileSheet::None);

    let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(validate_accessibility_tree(&tree).is_empty());
    assert!(!tree.nodes.contains_key("mobile.banner.reauth_btn"));
}

#[test]
fn server_registry_enforces_f3_on_web_and_android_https_rules() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    // Web forbids adding self-hosted endpoints and hides the add button in UI/a11y tree.
    state.cloud.set_platform(PlatformKind::Web);
    assert!(!state.open_add_server_sheet(None, 10.0));
    state.cloud.server_url_field.set("https://sync.example.com");
    assert!(state.submit_add_server_local(10.0).is_err());
    state.open_sign_in_sheet(None, None, None, 20.0);
    let web_tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(
        !web_tree
            .nodes
            .contains_key("mobile.sheet.sign_in.add_server_btn")
    );

    // Android rejects cleartext public http:// while permitting RFC 1918 LAN http:// and https://.
    state.cloud.set_platform(PlatformKind::Android);
    state.cloud.server_url_field.set("http://sync.example.com");
    let android_err = state.cloud.validate_server_url_error(Locale::En);
    assert!(android_err.as_deref().is_some_and(|e| e.contains("HTTPS")));
    assert!(state.submit_add_server_local(30.0).is_err());

    state.cloud.server_url_field.set("http://192.168.1.20:3010");
    assert!(state.cloud.validate_server_url_error(Locale::En).is_none());
    let mut probe = MockProbePort;
    let added_id = block_on(state.probe_and_add_server_with_port(&mut probe, 40.0)).unwrap();
    assert_eq!(state.cloud.selected_server_id, added_id);
    let added_entry = state
        .cloud
        .registry
        .get(&added_id)
        .expect("added server entry");
    assert!(!added_entry.captcha_required());
    assert_eq!(added_entry.captcha_required, Some(false));
}

#[test]
fn set_platform_and_channel_and_ensure_sign_in_flow_preserve_typed_probe_fields() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
    state
        .cloud
        .set_platform_and_channel(PlatformKind::Desktop, MobileReleaseChannel::Stable);
    let official_caps = ServerCapabilities {
        deployment: ServerDeployment::Cloud,
        has_payment: true,
        has_selfhosted_oss: false,
        has_selfhosted_pro: false,
    };
    assert!(state.cloud.registry.record_probe(
        DEFAULT_CLOUD_SERVER_ID,
        &ServerProbe {
            name: "AFFiNE Cloud".into(),
            version: "0.28.0".into(),
            captcha_required: true,
            capabilities: Some(official_caps),
            oauth_providers: None,
            config: Some(serde_json::json!({ "name": "AFFiNE Cloud" })),
        },
    ));
    let self_caps = ServerCapabilities {
        deployment: ServerDeployment::Selfhosted,
        has_payment: false,
        has_selfhosted_oss: false,
        has_selfhosted_pro: false,
    };
    state
        .cloud
        .registry
        .add_probed_self_hosted_server(
            "team",
            "https://team.example.com",
            &ServerProbe {
                name: "Team".into(),
                version: "0.28.0".into(),
                captcha_required: true,
                capabilities: Some(self_caps),
                oauth_providers: None,
                config: Some(serde_json::json!({ "name": "Team" })),
            },
        )
        .unwrap();

    // Same official URL across Desktop -> Android retains cached fields on both official and
    // self-hosted entries.
    state
        .cloud
        .set_platform_and_channel(PlatformKind::Android, MobileReleaseChannel::Stable);
    let official = state.cloud.registry.get(DEFAULT_CLOUD_SERVER_ID).unwrap();
    assert_eq!(official.cached_capabilities(), Some(&official_caps));
    assert!(official.captcha_required());
    let team = state.cloud.registry.get("team").unwrap();
    assert_eq!(team.cached_capabilities(), Some(&self_caps));
    assert!(team.captcha_required());

    // ensure_sign_in_flow uses entry.captcha_required() rather than config["turnstile"].
    state.cloud.select_server("team");
    state.cloud.sign_in_flow = None;
    state.cloud.email_field.set("lin@example.com");
    let mut code_port = MockSessionPort {
        methods: vec![LoginMethod::VerificationCode],
        ..Default::default()
    };
    block_on(state.submit_sign_in_email_with_port(&mut code_port, 1_000)).unwrap();
    assert!(matches!(
        state.cloud.sign_in_step(),
        Some(SignInStep::SolvingCaptcha { .. })
    ));

    state
        .cloud
        .registry
        .add_self_hosted_server(
            "legacy-turnstile",
            "https://legacy-turnstile.example.com",
            Some(serde_json::json!({ "version": "0.28.0", "turnstile": true })),
        )
        .unwrap();
    state.cloud.select_server("legacy-turnstile");
    state.cloud.sign_in_flow = None;
    block_on(state.submit_sign_in_email_with_port(&mut code_port, 2_000)).unwrap();
    assert!(matches!(
        state.cloud.sign_in_step(),
        Some(SignInStep::EnteringCode { .. })
    ));

    // Switching channel changes official base URL (resetting official probe cache) while keeping
    // self-hosted probe fields; switching to Web drops self-hosted entries per F3.
    state
        .cloud
        .set_platform_and_channel(PlatformKind::Android, MobileReleaseChannel::Canary);
    let canary_official = state.cloud.registry.get(DEFAULT_CLOUD_SERVER_ID).unwrap();
    assert_eq!(canary_official.cached_capabilities(), None);
    assert!(!canary_official.captcha_required());
    assert!(state.cloud.registry.get("team").unwrap().captcha_required());

    state
        .cloud
        .set_platform_and_channel(PlatformKind::Web, MobileReleaseChannel::Canary);
    assert!(state.cloud.registry.get("team").is_none());
}

#[test]
fn oauth_providers_and_post_probe_sign_in_flow_refresh_follow_typed_entry_state() {
    use affine_client::OAuthProvider;
    use affine_mobile::state::{CloudShellState, MobileOAuthProvider};

    let entry = |oauth_providers: Option<Vec<OAuthProvider>>| affine_client::ServerEntry {
        id: "team".into(),
        base_url: "https://team.example.com".into(),
        is_self_hosted: true,
        built_in: false,
        capabilities: None,
        captcha_required: None,
        oauth_providers,
        config: None,
    };
    assert_eq!(
        CloudShellState::oauth_providers_for_entry(Some(&entry(Some(vec![
            OAuthProvider::GitHub,
            OAuthProvider::Oidc,
        ])))),
        vec![MobileOAuthProvider::GitHub, MobileOAuthProvider::Oidc]
    );
    assert!(CloudShellState::oauth_providers_for_entry(Some(&entry(Some(Vec::new())))).is_empty());
    assert_eq!(
        CloudShellState::oauth_providers_for_entry(Some(&entry(None))),
        MobileOAuthProvider::ALL.to_vec()
    );
    assert_eq!(
        CloudShellState::oauth_providers_for_entry(None),
        MobileOAuthProvider::ALL.to_vec()
    );

    // Legacy cached ServerEntry JSON without `oauthProviders` deserializes to `None` and falls
    // back to all providers until the next probe populates typed `oauth_providers`.
    let legacy_json = serde_json::json!({
        "id": "legacy",
        "baseUrl": "https://legacy.example.com",
        "isSelfHosted": true,
        "builtIn": false,
        "config": { "version": "0.27.5" }
    })
    .to_string();
    let legacy: affine_client::ServerEntry = serde_json::from_str(&legacy_json).unwrap();
    assert_eq!(legacy.oauth_providers(), None);
    assert_eq!(
        CloudShellState::oauth_providers_for_entry(Some(&legacy)),
        MobileOAuthProvider::ALL.to_vec()
    );

    // Pre-probe idle SignInFlow with captcha=false refreshes after record_probe sets captcha=true.
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
    state.open_sign_in_sheet(None, None, None, 0.0);
    assert!(state.cloud.sign_in_flow.is_some());
    assert!(state.cloud.registry.record_probe(
        DEFAULT_CLOUD_SERVER_ID,
        &ServerProbe {
            name: "AFFiNE Cloud".into(),
            version: "0.28.0".into(),
            captcha_required: true,
            capabilities: Some(ServerCapabilities {
                deployment: ServerDeployment::Cloud,
                has_payment: true,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            }),
            oauth_providers: Some(vec![OAuthProvider::Google]),
            config: Some(serde_json::json!({ "name": "AFFiNE Cloud" })),
        },
    ));
    assert_eq!(
        state.cloud.resolve_oauth_providers(),
        vec![MobileOAuthProvider::Google]
    );
    state.cloud.email_field.set("lin@example.com");
    let mut code_port = MockSessionPort {
        methods: vec![LoginMethod::VerificationCode],
        ..Default::default()
    };
    block_on(state.submit_sign_in_email_with_port(&mut code_port, 1_000)).unwrap();
    assert!(matches!(
        state.cloud.sign_in_step(),
        Some(SignInStep::SolvingCaptcha { .. })
    ));
}

#[test]
fn all_four_sign_in_entries_and_verification_code_cooldown_work() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let mut port = MockSessionPort {
        methods: vec![LoginMethod::VerificationCode],
        ..Default::default()
    };
    let mut vault = MemoryVault::default();

    // Entry 1. Sign in from the workspace selector.
    state.open_sheet_from(
        MobileSheet::WorkspaceSelector,
        Some("mobile.home.workspace_btn"),
        10.0,
    );
    assert!(perform_a11y_action(
        &mut state,
        "mobile.sheet.ws.sign_in_btn",
        MobileA11yAction::Activate,
        20.0
    ));
    assert_eq!(state.active_sheet, MobileSheet::SignIn);
    state.close_sheet(30.0);

    // Entry 2: Settings -> Account row
    state.open_settings();
    assert!(state.activate_setting(SettingsGroupId::Account, 40.0));
    assert_eq!(state.active_sheet, MobileSheet::SignIn);
    state.close_sheet(50.0);

    // Entry 3: Local workspace Enable Cloud prompts sign-in, then automatically transitions to EnableCloud
    state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 60.0);
    assert_eq!(state.active_sheet, MobileSheet::SignIn);
    assert_eq!(
        state.cloud.pending_enable_cloud_ws_id.as_deref(),
        Some("ws-mobile-rust")
    );
    state.cloud.email_field.set("alice@example.com");
    block_on(state.submit_sign_in_email_with_port(&mut port, 1_000)).unwrap();
    assert!(matches!(
        state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
        Some(SignInStep::EnteringCode { .. })
    ));
    // 60s cooldown blocks immediate resend, succeeds after 61s
    assert!(state.cloud.resend_cooldown_secs(10_000).is_some());
    assert!(block_on(state.resend_code_with_port(&mut port, 10_000)).is_err());
    assert!(state.cloud.resend_cooldown_secs(62_000).is_none());
    block_on(state.resend_code_with_port(&mut port, 62_000)).unwrap();

    // Verify 6-digit code -> auto-resumes pending EnableCloud sheet!
    state.cloud.code_field.set("123456");
    block_on(state.submit_sign_in_secret_with_port(&mut port, &mut vault, 63_000.0)).unwrap();
    assert_eq!(state.active_sheet, MobileSheet::EnableCloud);
    assert!(state.cloud.enable_cloud.is_some());
    assert_eq!(
        state.setting_value(SettingsGroupId::Account),
        "alice@example.com"
    );
}

#[test]
fn vault_locked_reauth_banner_sign_out_three_choices_and_sealed_evacuation() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let scope = AccountScope {
        origin: origin.clone(),
        user_id: "alice".to_string(),
    };
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
    let mut cloud_ws = WorkspaceData::empty(
        Scope::new("alice", "https://app.affine.pro", "ws-cloud-1"),
        WorkspaceSummary {
            id: "ws-cloud-1".into(),
            name: "Cloud Alpha".into(),
            doc_count: 1,
            is_cloud: true,
        },
        Locale::En,
    );
    cloud_ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 2 };
    state.workspace_store.push(cloud_ws);
    let cloud_idx = state.workspace_store.len() - 1;
    state.select_workspace(cloud_idx, 10.0);

    // VaultLocked never misreports signed out
    state.mark_vault_locked(&scope);
    assert!(state.cloud.active_account_info().is_some());
    assert!(
        state
            .setting_value(SettingsGroupId::Account)
            .contains("Locked")
    );

    // ReauthRequired renders top banner + keeps page editable; Entry 4 opens SignIn prefilled
    state.mark_account_reauth_required(&scope);
    state.open_doc(
        "doc-missing-ok",
        affine_client::Origin::Direct(affine_client::DirectKind::Home),
    );
    assert!(state.cloud.first_reauth_account().is_some());
    let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(tree.nodes.contains_key("mobile.banner.reauth_btn"));
    assert!(perform_a11y_action(
        &mut state,
        "mobile.banner.reauth_btn",
        MobileA11yAction::Activate,
        20.0
    ));
    assert_eq!(state.active_sheet, MobileSheet::SignIn);
    assert_eq!(state.cloud.email_field.text, "alice@example.com");
    state.close_sheet(25.0);

    // Revocation immediately seals active cloud view & evacuates to local workspace
    state.revoke_access(&scope, Some("ws-cloud-1"), 30.0);
    assert!(!state.active_workspace().summary.is_cloud);
    assert!(!matches!(state.route, MobileRoute::Page(_)));
    assert!(
        !state
            .workspace_store
            .iter()
            .any(|w| w.summary.id == "ws-cloud-1")
    );

    // SignOutGuard with unsynced changes: SaveLocalCopyThenSignOut preserves data locally
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 35.0);
    state.workspace_store.push(WorkspaceData::empty(
        Scope::new("alice", "https://app.affine.pro", "ws-cloud-2"),
        WorkspaceSummary {
            id: "ws-cloud-2".into(),
            name: "Cloud Beta".into(),
            doc_count: 0,
            is_cloud: true,
        },
        Locale::En,
    ));
    state.request_sign_out(&scope, 4, 40.0);
    assert_eq!(state.active_sheet, MobileSheet::ConfirmSignOut);
    state.resolve_sign_out_choice(SignOutChoice::WaitUntilSynced, 50.0);
    assert!(state.cloud.active_account_info().is_some());

    state.request_sign_out(&scope, 4, 60.0);
    state.resolve_sign_out_choice(SignOutChoice::SaveLocalCopyThenSignOut, 70.0);
    assert!(state.cloud.active_account_info().is_none());
    assert!(
        state
            .workspace_store
            .iter()
            .any(|w| w.summary.id == "ws-cloud-2-local" && !w.summary.is_cloud)
    );
}

#[test]
fn access_queries_keep_account_and_workspace_seals_separate() {
    use AccountAccess::{Active, ReauthRequired, Sealed, SignedOut};

    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let account = AccountScope {
        origin: "https://app.affine.pro".parse().unwrap(),
        user_id: "alice".into(),
    };
    let other_origin = AccountScope {
        origin: "https://other.example.com".parse().unwrap(),
        user_id: account.user_id.clone(),
    };
    let check = |state: &affine_mobile::MobileAppState, scope, access, workspaces| {
        assert_eq!(state.cloud.effective_access(scope), access);
        let sealed = ["ws-1", "ws-2"].map(|id| state.cloud.is_workspace_sealed(scope, id));
        assert_eq!(sealed, workspaces);
    };

    check(&state, &account, SignedOut, [false, false]);
    state.register_signed_in_account(account.clone(), "alice@example.com", "Cloud", 0.0);
    state.register_signed_in_account(other_origin.clone(), "alice@example.com", "Cloud", 0.0);
    state.mark_account_reauth_required(&account);
    assert_eq!(state.cloud.auth.access(&account), SignedOut);
    check(&state, &account, ReauthRequired, [false, false]);

    block_on(state.cloud.auth.complete_sign_in(
        &mut MemoryVault::default(),
        SessionGrant {
            scope: other_origin.clone(),
            session: SessionInfo {
                id: "session-other".into(),
                ..Default::default()
            },
            credentials: SessionCredentials::Tokens {
                access_token: "access".into(),
                refresh_token: "refresh".into(),
                access_expires_at_ms: None,
            },
        },
    ))
    .unwrap();
    state.cloud.accounts.get_mut(&other_origin).unwrap().access = Sealed;
    check(&state, &other_origin, Active, [false, false]);
    state.cloud.accounts.get_mut(&other_origin).unwrap().access = Active;

    let _ = state
        .cloud
        .auth
        .on_permission_revoked(&account, Some("ws-1"));
    check(&state, &account, ReauthRequired, [true, false]);
    check(&state, &other_origin, Active, [false, false]);
    state.cloud.auth_in_flight = true;
    check(&state, &account, ReauthRequired, [false, false]);
    state.revoke_access(&account, Some("ws-2"), 0.0);
    check(&state, &account, ReauthRequired, [false, true]);
    state.revoke_access(&account, None, 0.0);
    check(&state, &account, Sealed, [true, true]);
    check(&state, &other_origin, Active, [false, false]);
    assert!(state.cloud.first_reauth_account().is_none());
}

#[test]
fn enable_cloud_pending_confirmation_and_awareness_pill_mount_in_shell() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let scope = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".to_string(),
    };
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
    state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);
    let mut catalog = AmbiguousCatalog {
        list_calls: 0,
        last_seed: None,
    };
    block_on(advance_enable_cloud_prepare(&mut state, &mut catalog)).unwrap();
    assert!(state.cloud.enable_cloud_snapshot.is_some());
    {
        let ec = state.cloud.enable_cloud.as_mut().unwrap();
        assert_eq!(*ec.phase(), EnableCloudPhase::PendingConfirmation);
        assert_eq!(
            ec.verify_candidate_root("ws-remote-1", &[]).unwrap(),
            RootCheck::PendingRoot
        );
        let foreign_root = seed_root_update("ws-other", &[]).unwrap();
        assert_eq!(
            ec.verify_candidate_root("ws-remote-2", &foreign_root)
                .unwrap(),
            RootCheck::Foreign
        );
        let seed_root = catalog.last_seed.as_ref().expect("seed update");
        assert_eq!(
            ec.verify_candidate_root("ws-remote-1", seed_root).unwrap(),
            RootCheck::Matched
        );
        assert_eq!(*ec.phase(), EnableCloudPhase::Copying);
        assert_eq!(ec.remote_workspace_id(), Some("ws-remote-1"));
    }
    state.apply_enable_cloud_commit(SwitchCommit {
        scope: scope.clone(),
        local_workspace_id: "ws-mobile-rust".to_string(),
        remote_workspace_id: "ws-remote-1".to_string(),
    });
    assert!(state.active_workspace().summary.is_cloud);
    assert_eq!(state.active_workspace_id(), "ws-remote-1");

    // Transient AwarenessBridge peer badge mounts in Page topbar and clears cleanly on workspace switch
    struct NoopPeer;
    impl DocumentPeer for NoopPeer {
        fn state(&self) -> affine_store::PeerSyncState {
            affine_store::PeerSyncState::Ready
        }
        fn pending_pushes(&self) -> usize {
            0
        }
        fn load(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn diff(
            &mut self,
            _address: DocAddress,
            _state_vector_v1: Vec<u8>,
            _now_ms: i64,
        ) -> RemoteResult<()> {
            Ok(())
        }
        fn push(
            &mut self,
            _update: affine_client::remote::PushUpdate,
            _now_ms: i64,
        ) -> RemoteResult<()> {
            Ok(())
        }
        fn subscribe(&mut self, _addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn unsubscribe(&mut self, _addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn delete(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn discard(&mut self, _address: &DocAddress) {}
        fn request_inventory(&mut self, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn request_awareness(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn publish_awareness(
            &mut self,
            _address: DocAddress,
            _update_v1: Vec<u8>,
            _now_ms: i64,
        ) -> RemoteResult<()> {
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            Vec::new()
        }
        fn on_input(
            &mut self,
            _input: affine_client::remote::PeerInput<'_>,
            _now_ms: i64,
        ) -> RemoteResult<()> {
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<affine_client::remote::PeerTransportAction> {
            None
        }
    }
    let mut peer = NoopPeer;
    let addr = DocAddress {
        scope: scope.clone(),
        route: DocRoute::Workspace {
            id: "ws-remote-1".to_string(),
            resource: WorkspaceResource::Page("doc-arch".to_string()),
        },
    };
    state
        .cloud
        .awareness
        .open(&mut peer, addr.clone(), 10)
        .unwrap();
    state
        .cloud
        .awareness
        .on_event(
            &mut peer,
            &PeerSyncEvent::Subscribed {
                addresses: vec![addr.clone()],
            },
            10,
        )
        .unwrap();
    let mut remote_room = RoomAwareness::new(99).unwrap();
    let update_v1 = remote_room
        .set_local_payload(&AwarenessPayload::new("Bob Example", "#1E96EB"), 15)
        .unwrap();
    assert!(
        state
            .cloud
            .apply_awareness_event(
                &mut peer,
                &PeerSyncEvent::Awareness {
                    address: addr,
                    update_v1,
                },
                20,
            )
            .unwrap()
    );
    assert_eq!(state.cloud.page_collaborators.len(), 1);
    assert_eq!(state.cloud.page_collaborators[0].initials, "BE");
    state.select_workspace(1, 20.0);
    assert!(state.cloud.page_collaborators.is_empty());

    // Render one full GPU frame with MobileShellView to verify no runtime panic on new views.
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let _app = Application::with_platform(platform).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("fonts");
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(390.0), px(844.0)),
                ))),
                ..WindowOptions::default()
            },
            move |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
        );
    });
    let _: Result<(), AuthError> = Ok(());
    let _: RemoteResult<()> = Ok(());
    let _: SignOutGuard = SignOutGuard::Clear;
    let _: HostKind = HostKind::Native;
    let _: AccountAccess = AccountAccess::Active;
    let _ = Arc::new(());
}

struct StateSignOutHost {
    vault: MemoryVault,
    port: MockSessionPort,
    persist_error: Option<String>,
    persisted: Vec<WorkspaceData>,
}

impl MobileCloudHost for StateSignOutHost {
    fn session_and_vault(&mut self) -> Option<(&mut dyn SessionPort, &mut dyn CredentialVault)> {
        Some((&mut self.port, &mut self.vault))
    }

    fn persist_local_copy<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        copies: &'a [WorkspaceData],
    ) -> affine_mobile::state::HostFuture<'a, Result<(), String>> {
        if let Some(err) = self.persist_error.clone() {
            return Box::pin(ready(Err(err)));
        }
        self.persisted.extend(copies.iter().cloned());
        Box::pin(ready(Ok(())))
    }
}

#[test]
fn two_phase_sign_out_saving_local_copy_keeps_session_until_copy_stored() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let scope = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".to_string(),
    };
    let mut host = StateSignOutHost {
        vault: MemoryVault::default(),
        port: MockSessionPort::default(),
        persist_error: Some("disk persistence offline".to_string()),
        persisted: Vec::new(),
    };
    let grant = SessionGrant {
        scope: scope.clone(),
        session: SessionInfo {
            id: "sess-1".into(),
            device_name: Some("iPhone".into()),
            ..Default::default()
        },
        credentials: SessionCredentials::Tokens {
            access_token: "tok-1".into(),
            refresh_token: "ref-1".into(),
            access_expires_at_ms: Some(1_900_000_000_000),
        },
    };
    block_on(state.complete_sign_in_grant(&mut host.vault, grant, 0.0)).expect("complete sign in");
    let mut cloud_ws = WorkspaceData::empty(
        Scope::new("alice", scope.origin.as_str(), "ws-cloud-keep"),
        WorkspaceSummary {
            id: "ws-cloud-keep".into(),
            name: "Design Ops".into(),
            doc_count: 1,
            is_cloud: true,
        },
        Locale::En,
    );
    cloud_ws.sync_status = WorkspaceSyncStatus::Synced;
    state.workspace_store.push(cloud_ws);

    let blocked =
        block_on(state.sign_out_with_coordinator(&mut host, &scope, 2, None, 10.0)).unwrap();
    assert!(matches!(blocked, SignOutProgress::Blocked(_)));
    assert_eq!(state.active_sheet, MobileSheet::ConfirmSignOut);
    assert_eq!(state.cloud.auth.access(&scope), AccountAccess::Active);

    // Step 1: fail-closed persistence failure through state entrypoint preserves vault credential and zero remote revokes.
    let progress = block_on(state.cloud.auth.sign_out(
        &mut host.vault,
        &mut host.port,
        &scope,
        2,
        Some(SignOutChoice::SaveLocalCopyThenSignOut),
    ))
    .unwrap();
    assert!(matches!(progress, SignOutProgress::SavingLocalCopy { .. }));
    assert_eq!(state.cloud.auth.access(&scope), AccountAccess::Active);

    let failed = block_on(state.apply_sign_out_progress(&mut host, &scope, progress.clone(), 15.0));
    assert_eq!(failed.unwrap_err(), "disk persistence offline");
    assert!(host.vault.records.contains_key(&scope));
    assert_eq!(host.port.sign_out_calls, 0);
    assert_eq!(state.cloud.auth.access(&scope), AccountAccess::Active);
    assert_eq!(
        state.cloud.sign_out_error.as_deref(),
        Some("disk persistence offline")
    );

    // Step 2: once host persistence succeeds, complete_local_copy_sign_out proceeds and stores local copy.
    host.persist_error = None;
    let final_progress =
        block_on(state.apply_sign_out_progress(&mut host, &scope, progress, 20.0)).unwrap();
    assert!(matches!(final_progress, SignOutProgress::SignedOut { .. }));
    assert!(!host.vault.records.contains_key(&scope));
    assert_eq!(host.port.sign_out_calls, 1);
    assert_eq!(host.persisted.len(), 1);
    assert_eq!(state.cloud.auth.access(&scope), AccountAccess::SignedOut);
    assert!(
        state
            .workspace_store
            .iter()
            .any(|w| w.summary.id == "ws-cloud-keep-local" && !w.summary.is_cloud)
    );
    assert!(
        !state
            .workspace_store
            .iter()
            .any(|w| w.summary.id == "ws-cloud-keep")
    );
    let _ = LocalWorkspaceCopySource::new("ws-unused", Vec::new());
}

#[test]
fn advance_enable_cloud_prepare_runs_prepare_and_create_in_one_step() {
    struct CreatingCatalog {
        list_calls: usize,
        create_calls: usize,
    }
    impl CatalogPort for CreatingCatalog {
        fn list_workspaces<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
        ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
            self.list_calls += 1;
            Box::pin(ready(Ok(Vec::new())))
        }
        fn create_workspace<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
            name: &'a str,
            _init_update_v1: Option<Vec<u8>>,
        ) -> RemoteFuture<'a, RemoteWorkspace> {
            self.create_calls += 1;
            Box::pin(ready(Ok(RemoteWorkspace {
                id: "ws-remote-created".to_string(),
                name: name.to_string(),
                read_only: false,
            })))
        }
        fn delete_workspace<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
            _workspace_id: &'a str,
        ) -> RemoteFuture<'a, ()> {
            Box::pin(ready(Ok(())))
        }
        fn account_profile<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
        ) -> RemoteFuture<'a, AccountProfile> {
            Box::pin(ready(Err(RemoteError::Protocol("unused".into()))))
        }
        fn quota<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
            Box::pin(ready(Ok(Quota {
                storage_used_bytes: 0,
                storage_limit_bytes: None,
            })))
        }
    }

    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let scope = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".to_string(),
    };
    state.register_signed_in_account(scope, "alice@example.com", "Cloud", 0.0);
    state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);

    let mut catalog = CreatingCatalog {
        list_calls: 0,
        create_calls: 0,
    };
    block_on(advance_enable_cloud_prepare(&mut state, &mut catalog)).unwrap();
    assert_eq!(catalog.create_calls, 1);
    assert!(state.cloud.enable_cloud_snapshot.is_some());
    let ec = state.cloud.enable_cloud.as_ref().unwrap();
    assert_eq!(*ec.phase(), EnableCloudPhase::Copying);
    assert_eq!(ec.remote_workspace_id(), Some("ws-remote-created"));
}

struct GateInner<T> {
    value: Option<T>,
    waker: Option<Waker>,
}

struct AsyncGate<T> {
    inner: Arc<Mutex<GateInner<T>>>,
}

impl<T> Clone for AsyncGate<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: 'static> AsyncGate<T> {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(GateInner {
                value: None,
                waker: None,
            })),
        }
    }

    fn resolve(&self, val: T) {
        let mut g = self.inner.lock().unwrap();
        g.value = Some(val);
        if let Some(w) = g.waker.take() {
            w.wake();
        }
    }

    fn into_future(self) -> Pin<Box<dyn Future<Output = T>>> {
        let inner = self.inner;
        Box::pin(std::future::poll_fn(move |cx| {
            let mut g = inner.lock().unwrap();
            if let Some(val) = g.value.take() {
                Poll::Ready(val)
            } else {
                g.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }))
    }
}

#[derive(Default)]
struct PendingController {
    preflight_calls: usize,
    create_calls: usize,
    probe_calls: usize,
    sign_out_calls: usize,
    saved_snapshots: Vec<EnableCloudSnapshot>,
    persisted_local_copies: Vec<WorkspaceData>,
    pushed_updates: Vec<(DocAddress, LocalSeq, Vec<u8>)>,
    pending_peer_events: Vec<PeerSyncEvent>,
    target_view_docs: Vec<DocAddress>,
    populate_target_doc_updates: bool,
    drive_target_queue: VecDeque<(AsyncGate<Result<(), String>>, Vec<String>)>,
    last_create_seed: Option<Vec<u8>>,
    override_target_root: Option<Vec<u8>>,
    ambiguous_candidates: Vec<RemoteWorkspace>,
    enable_probe_port: bool,
    probe_response: Option<RemoteResult<ServerProbe>>,
    sign_out_error: Option<RemoteError>,
    create_error: Option<RemoteError>,
    preflight_gate: Option<AsyncGate<RemoteResult<LoginPreflight>>>,
    exchange_gate: Option<AsyncGate<RemoteResult<SessionGrant>>>,
    probe_gate: Option<AsyncGate<RemoteResult<ServerProbe>>>,
    vault_load_gate: Option<AsyncGate<Result<AccountCredentials, VaultError>>>,
    vault_cas_gate: Option<AsyncGate<Result<(), VaultError>>>,
    vault_remove_gate: Option<AsyncGate<Result<(), VaultError>>>,
    list_ws_gate: Option<AsyncGate<RemoteResult<Vec<RemoteWorkspace>>>>,
    create_ws_gate: Option<AsyncGate<RemoteResult<RemoteWorkspace>>>,
    snapshot_persist_gate: Option<AsyncGate<Result<(), String>>>,
    local_copy_persist_gate: Option<AsyncGate<Result<(), String>>>,
    drive_target_gate: Option<AsyncGate<Result<(), String>>>,
    blob_uploads: BTreeMap<String, Vec<u8>>,
    blob_upload_error: Option<RemoteError>,
    sign_out_gate: Option<AsyncGate<RemoteResult<()>>>,
    vault: BTreeMap<AccountScope, AccountCredentials>,
}

fn next_gate<T: Send + 'static>(
    slot: &mut Option<AsyncGate<T>>,
    fallback: T,
) -> Pin<Box<dyn Future<Output = T>>> {
    if let Some(gate) = slot.take() {
        let inner = gate.inner;
        Box::pin(std::future::poll_fn(move |cx| {
            let mut g = inner.lock().unwrap();
            if let Some(val) = g.value.take() {
                Poll::Ready(val)
            } else {
                g.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }))
    } else {
        Box::pin(ready(fallback))
    }
}

struct PendingSessionProxy {
    ctrl: Arc<Mutex<PendingController>>,
}

struct PendingProbeProxy {
    ctrl: Arc<Mutex<PendingController>>,
}

struct PendingVaultProxy {
    ctrl: Arc<Mutex<PendingController>>,
}

struct PendingCatalogProxy {
    ctrl: Arc<Mutex<PendingController>>,
}

struct PendingPeerProxy {
    ctrl: Arc<Mutex<PendingController>>,
}

struct PendingBlobProxy {
    ctrl: Arc<Mutex<PendingController>>,
}

struct PendingCloudHost {
    ctrl: Arc<Mutex<PendingController>>,
    session: PendingSessionProxy,
    probe: PendingProbeProxy,
    vault: PendingVaultProxy,
    catalog: PendingCatalogProxy,
    peer: PendingPeerProxy,
    blobs: PendingBlobProxy,
}

impl PendingCloudHost {
    fn new(ctrl: Arc<Mutex<PendingController>>) -> Self {
        Self {
            session: PendingSessionProxy { ctrl: ctrl.clone() },
            probe: PendingProbeProxy { ctrl: ctrl.clone() },
            vault: PendingVaultProxy { ctrl: ctrl.clone() },
            catalog: PendingCatalogProxy { ctrl: ctrl.clone() },
            peer: PendingPeerProxy { ctrl: ctrl.clone() },
            blobs: PendingBlobProxy { ctrl: ctrl.clone() },
            ctrl,
        }
    }
}

impl ServerProbePort for PendingProbeProxy {
    fn probe<'a>(&'a mut self, _origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        let mut c = self.ctrl.lock().unwrap();
        c.probe_calls += 1;
        let fallback = c.probe_response.clone().unwrap_or_else(|| {
            Ok(ServerProbe {
                name: "Self-Hosted".into(),
                version: "0.27.5".into(),
                captcha_required: false,
                capabilities: None,
                oauth_providers: None,
                config: Some(serde_json::json!({ "version": "0.27.5" })),
            })
        });
        let fut = next_gate(&mut c.probe_gate, fallback);
        Box::pin(fut)
    }
}

impl SessionPort for PendingSessionProxy {
    fn preflight<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        let mut c = self.ctrl.lock().unwrap();
        c.preflight_calls += 1;
        let fut = next_gate(
            &mut c.preflight_gate,
            Ok(LoginPreflight {
                attempt_id: "att-pending".into(),
                methods: vec![LoginMethod::VerificationCode],
            }),
        );
        Box::pin(fut)
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        Box::pin(ready(Ok("att-1".into())))
    }

    fn send_magic_link<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _client_nonce: Option<&'a str>,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn start_oauth<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        provider: &'a str,
        _redirect_uri: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        Box::pin(ready(Ok(OAuthStart {
            authorization_url: format!("{}/oauth/{provider}", origin.as_str()),
            state: "oauth-st".into(),
        })))
    }

    fn exchange<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        _exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        let mut c = self.ctrl.lock().unwrap();
        let fut = next_gate(
            &mut c.exchange_gate,
            Ok(SessionGrant {
                scope: AccountScope {
                    origin: origin.clone(),
                    user_id: "alice".into(),
                },
                session: SessionInfo {
                    id: "sess-async".into(),
                    device_name: Some("iOS".into()),
                    ..Default::default()
                },
                credentials: SessionCredentials::Tokens {
                    access_token: "acc-async".into(),
                    refresh_token: "ref-async".into(),
                    access_expires_at_ms: Some(2_000_000_000_000),
                },
            }),
        );
        Box::pin(fut)
    }

    fn refresh<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _attempt: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(ready(Err(RemoteError::SessionExpired)))
    }

    fn sign_out<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _session_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        let mut c = self.ctrl.lock().unwrap();
        c.sign_out_calls += 1;
        let fallback = match c.sign_out_error.clone() {
            Some(err) => Err(err),
            None => Ok(()),
        };
        let fut = next_gate(&mut c.sign_out_gate, fallback);
        Box::pin(fut)
    }

    fn revoke_all_sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(ready(Ok(Vec::new())))
    }
}

impl CredentialVault for PendingVaultProxy {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        let keys = self.ctrl.lock().unwrap().vault.keys().cloned().collect();
        Box::pin(ready(Ok(keys)))
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        let mut c = self.ctrl.lock().unwrap();
        if let Some(gate) = c.vault_load_gate.take() {
            let fut = gate.into_future();
            return Box::pin(fut);
        }
        let res = c.vault.get(scope).cloned().ok_or(VaultError::NotFound);
        Box::pin(ready(res))
    }

    fn compare_and_swap<'a>(
        &'a mut self,
        expected: Option<u64>,
        next: AccountCredentials,
    ) -> VaultFuture<'a, ()> {
        let mut c = self.ctrl.lock().unwrap();
        let current = c.vault.get(&next.scope).map(|r| r.generation);
        let cas_res = if current == expected {
            c.vault.insert(next.scope.clone(), next);
            Ok(())
        } else {
            Err(VaultError::GenerationConflict { current })
        };
        if let Some(gate) = c.vault_cas_gate.take() {
            let fut = gate.into_future();
            return Box::pin(async move {
                fut.await?;
                cas_res
            });
        }
        Box::pin(ready(cas_res))
    }

    fn remove<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        _expected_generation: u64,
    ) -> VaultFuture<'a, ()> {
        let mut c = self.ctrl.lock().unwrap();
        if let Some(gate) = c.vault_remove_gate.take() {
            let ctrl = self.ctrl.clone();
            let scope = scope.clone();
            let fut = gate.into_future();
            return Box::pin(async move {
                fut.await?;
                ctrl.lock().unwrap().vault.remove(&scope);
                Ok(())
            });
        }
        c.vault.remove(scope);
        Box::pin(ready(Ok(())))
    }
}

impl CatalogPort for PendingCatalogProxy {
    fn list_workspaces<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        let mut c = self.ctrl.lock().unwrap();
        let list = if c.create_calls > 0 && !c.ambiguous_candidates.is_empty() {
            c.ambiguous_candidates.clone()
        } else {
            Vec::new()
        };
        let fut = next_gate(&mut c.list_ws_gate, Ok(list));
        Box::pin(fut)
    }

    fn create_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        name: &'a str,
        init_update_v1: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        let mut c = self.ctrl.lock().unwrap();
        c.create_calls += 1;
        c.last_create_seed = init_update_v1;
        let fallback = match c.create_error.clone() {
            Some(err) => Err(err),
            None => Ok(RemoteWorkspace {
                id: "ws-async-cloud".into(),
                name: name.to_string(),
                read_only: false,
            }),
        };
        let fut = next_gate(&mut c.create_ws_gate, fallback);
        Box::pin(fut)
    }

    fn delete_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn account_profile<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(ready(Err(RemoteError::Protocol("unused".into()))))
    }

    fn quota<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        Box::pin(ready(Ok(Quota {
            storage_used_bytes: 0,
            storage_limit_bytes: None,
        })))
    }
}

impl DocumentPeer for PendingPeerProxy {
    fn state(&self) -> affine_store::PeerSyncState {
        affine_store::PeerSyncState::Ready
    }
    fn pending_pushes(&self) -> usize {
        0
    }
    fn load(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn diff(
        &mut self,
        _address: DocAddress,
        _state_vector_v1: Vec<u8>,
        _now_ms: i64,
    ) -> RemoteResult<()> {
        Ok(())
    }
    fn push(&mut self, update: PushUpdate, now_ms: i64) -> RemoteResult<()> {
        let mut c = self.ctrl.lock().unwrap();
        let addr = update.address.clone();
        let seq = update.seq;
        c.pushed_updates.push((addr.clone(), seq, update.update_v1));
        if !c.target_view_docs.contains(&addr) {
            c.target_view_docs.push(addr.clone());
        }
        c.pending_peer_events.push(PeerSyncEvent::Committed {
            receipt: CommitReceipt { address: addr, seq },
            timestamp_ms: now_ms,
        });
        Ok(())
    }
    fn subscribe(&mut self, _addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn unsubscribe(&mut self, _addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn delete(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn discard(&mut self, _address: &DocAddress) {}
    fn request_inventory(&mut self, _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn request_awareness(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn publish_awareness(
        &mut self,
        _address: DocAddress,
        _update_v1: Vec<u8>,
        _now_ms: i64,
    ) -> RemoteResult<()> {
        Ok(())
    }
    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        std::mem::take(&mut self.ctrl.lock().unwrap().pending_peer_events)
    }
    fn on_input(&mut self, _input: PeerInput<'_>, _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        None
    }
}

impl BlobPort for PendingBlobProxy {
    fn upload<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
        _mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, BlobReceipt> {
        let mut c = self.ctrl.lock().unwrap();
        if let Some(err) = c.blob_upload_error.clone() {
            return Box::pin(ready(Err(err)));
        }
        c.blob_uploads.insert(key.to_string(), bytes);
        Box::pin(ready(Ok(BlobReceipt {
            scope: scope.clone(),
            workspace_id: workspace_id.to_string(),
            key: key.to_string(),
            kind: BlobReceiptKind::Uploaded,
        })))
    }
    fn download<'a>(
        &'a mut self,
        _source: &'a AuthorizedBlobSource,
        key: &'a str,
    ) -> RemoteFuture<'a, Vec<u8>> {
        let c = self.ctrl.lock().unwrap();
        let stored = c.blob_uploads.get(key).cloned().unwrap_or_default();
        Box::pin(ready(Ok(stored)))
    }
    fn delete<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        Box::pin(ready(Ok(BlobReceipt {
            scope: scope.clone(),
            workspace_id: workspace_id.to_string(),
            key: key.to_string(),
            kind: BlobReceiptKind::Deleted,
        })))
    }
}

impl MobileCloudHost for PendingCloudHost {
    fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
        Some(&mut self.session)
    }
    fn probe_port(&mut self) -> Option<&mut dyn ServerProbePort> {
        self.ctrl
            .lock()
            .unwrap()
            .enable_probe_port
            .then_some(&mut self.probe as &mut dyn ServerProbePort)
    }
    fn catalog_port(&mut self) -> Option<&mut dyn CatalogPort> {
        Some(&mut self.catalog)
    }
    fn session_and_vault(&mut self) -> Option<(&mut dyn SessionPort, &mut dyn CredentialVault)> {
        Some((&mut self.session, &mut self.vault))
    }
    fn migration_ports(&mut self) -> Option<(&mut dyn DocumentPeer, &mut dyn BlobPort)> {
        Some((&mut self.peer, &mut self.blobs))
    }
    fn drive_migration_target<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        remote_workspace_id: &'a str,
    ) -> affine_mobile::state::HostFuture<'a, Result<TargetView, String>> {
        let mut c = self.ctrl.lock().unwrap();
        let (fut, omitted) = if let Some((gate, omit_ids)) = c.drive_target_queue.pop_front() {
            (next_gate(&mut Some(gate), Ok(())), omit_ids)
        } else {
            (next_gate(&mut c.drive_target_gate, Ok(())), Vec::new())
        };
        let ctrl = self.ctrl.clone();
        let remote_id = remote_workspace_id.to_string();
        Box::pin(async move {
            fut.await?;
            let c = ctrl.lock().unwrap();
            let root_update_v1 = c.override_target_root.clone().unwrap_or_else(|| {
                let mut found = c.last_create_seed.clone().unwrap_or_default();
                for (addr, _seq, bytes) in &c.pushed_updates {
                    if let DocRoute::Workspace {
                        id,
                        resource: WorkspaceResource::Root,
                    } = &addr.route
                        && id == &remote_id
                    {
                        found = bytes.clone();
                    }
                }
                found
            });
            let is_omitted = |addr: &DocAddress| {
                matches!(
                    &addr.route,
                    DocRoute::Workspace {
                        resource: WorkspaceResource::Page(doc_id),
                        ..
                    } if omitted.iter().any(|o| o == doc_id)
                )
            };
            let docs = c
                .target_view_docs
                .iter()
                .filter(|addr| !is_omitted(addr))
                .cloned()
                .collect();
            let mut doc_updates_v1 = BTreeMap::new();
            if c.populate_target_doc_updates {
                for (addr, _seq, bytes) in &c.pushed_updates {
                    if matches!(
                        &addr.route,
                        DocRoute::Workspace {
                            resource: WorkspaceResource::Page(_),
                            ..
                        }
                    ) && !is_omitted(addr)
                    {
                        doc_updates_v1.insert(addr.clone(), bytes.clone());
                    }
                }
            }
            Ok(TargetView {
                docs,
                doc_updates_v1,
                root_update_v1,
            })
        })
    }
    fn persist_enable_cloud_snapshot<'a>(
        &'a mut self,
        snapshot: &'a EnableCloudSnapshot,
    ) -> affine_mobile::state::HostFuture<'a, Result<(), String>> {
        let mut c = self.ctrl.lock().unwrap();
        let snap = snapshot.clone();
        let gate = c.snapshot_persist_gate.take();
        let ctrl = self.ctrl.clone();
        Box::pin(async move {
            if let Some(g) = gate {
                g.into_future().await?;
            }
            ctrl.lock().unwrap().saved_snapshots.push(snap);
            Ok(())
        })
    }
    fn persist_local_copy<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        copies: &'a [WorkspaceData],
    ) -> affine_mobile::state::HostFuture<'a, Result<(), String>> {
        let mut c = self.ctrl.lock().unwrap();
        let cloned = copies.to_vec();
        let gate = c.local_copy_persist_gate.take();
        let ctrl = self.ctrl.clone();
        Box::pin(async move {
            if let Some(g) = gate {
                g.into_future().await?;
            }
            ctrl.lock().unwrap().persisted_local_copies.extend(cloned);
            Ok(())
        })
    }
}

fn spawn_test_shell(
    initial_state: affine_mobile::MobileAppState,
    ctrl: Option<Arc<Mutex<PendingController>>>,
) -> (
    Rc<HeadlessPlatform>,
    Rc<ui::ApplicationHandle>,
    WindowHandle<MobileShellView>,
    Box<dyn Fn(&str)>,
) {
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: Rc<RefCell<Option<ui::WindowHandle<MobileShellView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let p_clone = platform.clone();
    let app = Rc::new(
        Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("fonts");
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(390.0), px(844.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    move |_, cx| {
                        cx.new(|cx| {
                            let mut view = MobileShellView::new(initial_state, cx);
                            if let Some(ctrl_host) = ctrl {
                                view.set_cloud_host(Box::new(PendingCloudHost::new(ctrl_host)));
                            }
                            view
                        })
                    },
                )
                .expect("open window");
            *handle_out.borrow_mut() = Some(win);
        }),
    );
    let view = handle_cell.borrow_mut().take().unwrap();
    let win = platform.windows().into_iter().next().unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();

    let app_click = Rc::clone(&app);
    let view_click = view;
    let click_el = Box::new(move |id: &str| {
        win.request_frame();
        let pt = app_click
            .update(|cx| {
                view_click.update(cx, |_, window, _| {
                    let el = window.frame_snapshot().elements.get(id).cloned().unwrap();
                    point(
                        px(el.bounds.x + el.bounds.width * 0.5),
                        px(el.bounds.y + el.bounds.height * 0.5),
                    )
                })
            })
            .unwrap();
        win.simulate_click(pt);
        p_clone.run_until_parked();
    });
    (platform, app, view, click_el)
}

#[test]
fn mobile_shell_view_async_cloud_flow_survives_poll_pending_across_sign_in_enable_cloud_and_sign_out()
 {
    let preflight_gate = AsyncGate::new();
    let exchange_gate = AsyncGate::new();
    let vault_cas_gate = AsyncGate::new();
    let list_ws_gate = AsyncGate::new();
    let persist_snap_gate = AsyncGate::new();
    let create_ws_gate = AsyncGate::new();
    let drive_target_gate = AsyncGate::new();
    let persist_copy_gate = AsyncGate::new();
    let sign_out_gate = AsyncGate::new();
    let vault_remove_gate = AsyncGate::new();

    let ctrl = Arc::new(Mutex::new(PendingController {
        preflight_gate: Some(preflight_gate.clone()),
        exchange_gate: Some(exchange_gate.clone()),
        vault_cas_gate: Some(vault_cas_gate.clone()),
        list_ws_gate: Some(list_ws_gate.clone()),
        snapshot_persist_gate: Some(persist_snap_gate.clone()),
        create_ws_gate: Some(create_ws_gate.clone()),
        drive_target_gate: Some(drive_target_gate.clone()),
        local_copy_persist_gate: Some(persist_copy_gate.clone()),
        sign_out_gate: Some(sign_out_gate.clone()),
        vault_remove_gate: Some(vault_remove_gate.clone()),
        ..Default::default()
    }));

    let mut initial_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let official_url = initial_state.cloud.official_cloud_url();
    initial_state.cloud.email_field.set("alice@example.com");
    initial_state.open_sign_in_sheet(None, None, None, 0.0);

    let (platform, app, view, click_el) = spawn_test_shell(initial_state, Some(ctrl.clone()));

    // 1. Click continue -> suspends in Poll::Pending; double click is ignored while in-flight.
    click_el("mobile.sheet.sign_in.continue_btn");
    click_el("mobile.sheet.sign_in.continue_btn");
    assert_eq!(ctrl.lock().unwrap().preflight_calls, 1);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.cloud_request_in_flight);
        })
    })
    .unwrap();

    preflight_gate.resolve(Ok(LoginPreflight {
        attempt_id: "att-pending".into(),
        methods: vec![LoginMethod::VerificationCode],
    }));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert!(matches!(
                v.state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
                Some(SignInStep::EnteringCode { .. })
            ));
            v.state.cloud.code_field.set("482910");
        })
    })
    .unwrap();

    // 2. Submit verification code -> suspends across exchange + vault CAS Poll::Pending!
    click_el("mobile.sheet.sign_in.submit_btn");
    let scope = AccountScope {
        origin: CanonicalOrigin::parse(official_url).unwrap(),
        user_id: "alice".into(),
    };
    exchange_gate.resolve(Ok(SessionGrant {
        scope: scope.clone(),
        session: SessionInfo {
            id: "sess-async".into(),
            device_name: Some("iOS".into()),
            ..Default::default()
        },
        credentials: SessionCredentials::Tokens {
            access_token: "acc-async".into(),
            refresh_token: "ref-async".into(),
            access_expires_at_ms: Some(2_000_000_000_000),
        },
    }));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.cloud_request_in_flight);
        })
    })
    .unwrap();

    vault_cas_gate.resolve(Ok(()));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert_eq!(v.state.cloud.auth.access(&scope), AccountAccess::Active);
            assert_eq!(v.state.active_sheet, MobileSheet::None);
            let now = v.clock_ms(cx);
            v.state
                .start_enable_cloud_for_workspace("ws-mobile-rust", None, now);
            assert_eq!(
                *v.state.cloud.enable_cloud.as_ref().unwrap().phase(),
                EnableCloudPhase::Local
            );
        })
    })
    .unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();

    // 3. Full EnableCloud chain: Local -> Preparing -> PendingConfirmation -> snapshot persist ->
    //    create_remote -> Copying -> Switching -> Cloud (Done), switching active workspace & closing sheet!
    click_el("mobile.sheet.enable_cloud.start_btn");
    list_ws_gate.resolve(Ok(Vec::new()));
    platform.run_until_parked();
    // Blocked on snapshot persistence: create_workspace has NOT been called yet!
    assert_eq!(ctrl.lock().unwrap().saved_snapshots.len(), 0);
    assert_eq!(ctrl.lock().unwrap().create_calls, 0);

    persist_snap_gate.resolve(Ok(()));
    platform.run_until_parked();
    assert_eq!(ctrl.lock().unwrap().saved_snapshots.len(), 1);
    assert_eq!(
        ctrl.lock().unwrap().saved_snapshots[0].phase,
        EnableCloudPhase::PendingConfirmation
    );
    assert_eq!(ctrl.lock().unwrap().create_calls, 1);

    create_ws_gate.resolve(Ok(RemoteWorkspace {
        id: "ws-async-cloud".into(),
        name: "AFFiNE Core".into(),
        read_only: false,
    }));
    platform.run_until_parked();
    // Pushed docs, persisted Copying & Switching snapshots, now suspended in Switching on drive_target_gate!
    assert!(
        ctrl.lock()
            .unwrap()
            .saved_snapshots
            .iter()
            .any(|s| s.phase == EnableCloudPhase::Switching)
    );
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.cloud_request_in_flight);
            assert_eq!(
                v.state
                    .cloud
                    .enable_cloud_snapshot
                    .as_ref()
                    .map(|s| s.phase.clone()),
                Some(EnableCloudPhase::Switching)
            );
            assert_eq!(
                v.state.cloud.local_write_fenced_ws_id.as_deref(),
                Some("ws-mobile-rust")
            );
        })
    })
    .unwrap();

    drive_target_gate.resolve(Ok(()));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert!(v.state.cloud.enable_cloud.is_none());
            assert!(v.state.cloud.local_write_fenced_ws_id.is_none());
            assert_eq!(v.state.active_workspace_id(), "ws-async-cloud");
            assert!(v.state.active_workspace().summary.is_cloud);
            assert_eq!(v.state.active_sheet, MobileSheet::None);

            let mut cloud_ws = WorkspaceData::empty(
                Scope::new("alice", official_url, "ws-cloud-pending"),
                WorkspaceSummary {
                    id: "ws-cloud-pending".into(),
                    name: "Pending Ops".into(),
                    doc_count: 1,
                    is_cloud: true,
                },
                Locale::En,
            );
            cloud_ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 2 };
            v.state.workspace_store.push(cloud_ws);
            let now = v.clock_ms(cx);
            v.state.request_sign_out(&scope, 2, now);
        })
    })
    .unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();

    // 4. Two-phase SavingLocalCopy sign-out waits on persist_local_copy BEFORE calling complete_local_copy_sign_out!
    click_el("mobile.sheet.sign_out.save_local_btn");
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            // Until persist_local_copy resolves, session remains Active and cloud workspace stays!
            assert_eq!(
                v.state.cloud.effective_access(&scope),
                AccountAccess::Active
            );
            assert!(
                v.state
                    .workspace_store
                    .iter()
                    .any(|w| w.summary.id == "ws-cloud-pending" && w.summary.is_cloud)
            );
        })
    })
    .unwrap();

    persist_copy_gate.resolve(Ok(()));
    platform.run_until_parked();
    assert_eq!(ctrl.lock().unwrap().persisted_local_copies.len(), 2);

    sign_out_gate.resolve(Ok(()));
    platform.run_until_parked();
    vault_remove_gate.resolve(Ok(()));
    platform.run_until_parked();

    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert_eq!(v.state.cloud.auth.access(&scope), AccountAccess::SignedOut);
            assert!(
                v.state
                    .workspace_store
                    .iter()
                    .any(|w| w.summary.id == "ws-cloud-pending-local" && !w.summary.is_cloud)
            );
            assert!(
                !v.state
                    .workspace_store
                    .iter()
                    .any(|w| w.summary.id == "ws-cloud-pending")
            );
            assert_eq!(v.state.active_sheet, MobileSheet::None);
        })
    })
    .unwrap();
}

#[test]
fn enable_cloud_snapshot_persistence_failure_aborts_before_create_workspace() {
    let snap_gate = AsyncGate::new();
    let ctrl = Arc::new(Mutex::new(PendingController {
        snapshot_persist_gate: Some(snap_gate.clone()),
        ..Default::default()
    }));
    let mut initial_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let scope = AccountScope {
        origin: CanonicalOrigin::parse(initial_state.cloud.official_cloud_url()).unwrap(),
        user_id: "alice".into(),
    };
    initial_state.register_signed_in_account(scope, "alice@example.com", "Cloud", 0.0);
    initial_state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);

    let (platform, app, view, click_el) = spawn_test_shell(initial_state, Some(ctrl.clone()));
    click_el("mobile.sheet.enable_cloud.start_btn");

    snap_gate.resolve(Err("disk write failed".to_string()));
    platform.run_until_parked();

    assert_eq!(ctrl.lock().unwrap().create_calls, 0);
    assert_eq!(ctrl.lock().unwrap().saved_snapshots.len(), 0);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert_eq!(
                v.state.cloud.enable_cloud_error.as_deref(),
                Some("disk write failed")
            );
            assert!(v.state.cloud.enable_cloud.is_some());
            assert_eq!(v.state.active_sheet, MobileSheet::EnableCloud);
        })
    })
    .unwrap();
}

#[test]
fn sign_out_local_copy_failure_keeps_session_and_success_reopens_unsynced_content() {
    let copy_gate = AsyncGate::new();
    let ctrl = Arc::new(Mutex::new(PendingController {
        local_copy_persist_gate: Some(copy_gate.clone()),
        ..Default::default()
    }));
    let mut initial_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let official_url = initial_state.cloud.official_cloud_url().to_string();
    let scope = AccountScope {
        origin: CanonicalOrigin::parse(&official_url).unwrap(),
        user_id: "alice".into(),
    };
    let mut vault_map = BTreeMap::new();
    vault_map.insert(
        scope.clone(),
        AccountCredentials {
            scope: scope.clone(),
            generation: 1,
            session_epoch: 1,
            session: SessionInfo {
                id: "sess-1".into(),
                device_name: Some("iOS".into()),
                ..Default::default()
            },
            credential: affine_client::auth::StoredCredential::Tokens {
                access_token: "tok".into(),
                refresh_token: "ref".into(),
                access_expires_at_ms: Some(2_000_000_000_000),
            },
            pending_refresh: None,
            session_expired: false,
        },
    );
    ctrl.lock().unwrap().vault = vault_map;

    let mut cloud_ws = WorkspaceData::empty(
        Scope::new("alice", &official_url, "ws-unsynced"),
        WorkspaceSummary {
            id: "ws-unsynced".into(),
            name: "Field Notes".into(),
            doc_count: 1,
            is_cloud: true,
        },
        Locale::En,
    );
    cloud_ws.docs_mut().push(affine_mobile::MobileDocRecord {
        id: "doc-unsynced-1".into(),
        title: "Offline Field Draft".into(),
        body_preview: "Captured underground before sign-out".into(),
        tags: Vec::new(),
        updated_date_ms: Some(1_764_310_000_000),
        updated_at_ms: 1_764_310_000_000,
        is_favorite: false,
        trashed: false,
        journal_date: None,
        primary_mode: affine_mobile::state::DocMode::Page,
        clock: 7,
        outgoing_edges: Vec::new(),
        blocks: vec![affine_mobile::MobileDocBlock::Paragraph {
            id: "b1".into(),
            text: "Captured underground before sign-out".into(),
        }],
    });
    cloud_ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 3 };
    initial_state.workspace_store.push(cloud_ws);
    let mut vault = MemoryVault {
        records: ctrl.lock().unwrap().vault.clone(),
    };
    block_on(initial_state.cloud.auth.restore(&mut vault)).unwrap();
    initial_state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
    initial_state.request_sign_out(&scope, 3, 10.0);

    let (platform, app, view, click_el) = spawn_test_shell(initial_state, Some(ctrl.clone()));

    // 1. Persisting local copy fails -> session & vault record stay Active, remote revoke count is 0, error surfaced!
    click_el("mobile.sheet.sign_out.save_local_btn");
    copy_gate.resolve(Err("sqlite local copy write error".to_string()));
    platform.run_until_parked();
    assert!(ctrl.lock().unwrap().vault.contains_key(&scope));
    assert_eq!(ctrl.lock().unwrap().sign_out_calls, 0);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(
                v.state.cloud.effective_access(&scope),
                AccountAccess::Active
            );
            assert_eq!(
                v.state.cloud.sign_out_error.as_deref(),
                Some("sqlite local copy write error")
            );
            assert!(
                v.state
                    .workspace_store
                    .iter()
                    .any(|w| w.summary.id == "ws-unsynced" && w.summary.is_cloud)
            );
        })
    })
    .unwrap();

    // 2. Retry succeeds -> SignedOut in Vault & new shell instance reopens preserved unsynced doc!
    click_el("mobile.sheet.sign_out.save_local_btn");
    platform.run_until_parked();
    assert!(!ctrl.lock().unwrap().vault.contains_key(&scope));

    let persisted = ctrl.lock().unwrap().persisted_local_copies.clone();
    let mut reopened = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    reopened.workspace_store = persisted;
    reopened.active_workspace_idx = 0;
    let copy_ws = reopened
        .workspace_store
        .iter()
        .find(|w| w.summary.id == "ws-unsynced-local")
        .expect("reopened local copy workspace");
    assert!(!copy_ws.summary.is_cloud);
    let doc = copy_ws
        .docs()
        .iter()
        .find(|d| d.id == "doc-unsynced-1")
        .expect("preserved unsynced doc");
    assert_eq!(doc.title, "Offline Field Draft");
    assert_eq!(doc.body_preview, "Captured underground before sign-out");
}

#[test]
fn add_server_and_sign_in_enforce_version_0275_and_preserve_registry_and_platform() {
    assert!(is_supported_server_version("0.27.5"));
    assert!(is_supported_server_version("v0.27.6"));
    assert!(is_supported_server_version("0.27.5-0"));
    assert!(is_supported_server_version("0.27.5-rc.1"));
    assert!(is_supported_server_version("0.27.5-beta.5"));
    assert!(is_supported_server_version("2026.11.30-canary.907"));
    assert!(is_supported_server_version("canary"));
    assert!(!is_supported_server_version("0.27.4"));
    assert!(!is_supported_server_version("v0.27.4"));
    assert!(!is_supported_server_version("0.27.4-rc.1"));
    assert!(!is_supported_server_version("0.27.5-"));
    assert!(!is_supported_server_version("0.27.5-rc 1"));
    assert!(!is_supported_server_version("0.28.0-"));
    assert!(!is_supported_server_version("0.28.0-rc 1"));
    assert!(!is_supported_server_version("invalid"));
    assert!(!is_supported_server_version(""));

    let probe_gate = AsyncGate::new();
    let ctrl = Arc::new(Mutex::new(PendingController {
        enable_probe_port: true,
        probe_gate: Some(probe_gate.clone()),
        ..Default::default()
    }));

    let mut initial_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    initial_state.cloud.set_platform(PlatformKind::Android);
    initial_state
        .cloud
        .registry
        .add_self_hosted_server("srv-existing", "https://existing.example.com", None)
        .unwrap();
    initial_state.open_add_server_sheet(None, 0.0);
    initial_state
        .cloud
        .server_url_field
        .set("https://legacy.example.com");

    let (platform, app, view, click_el) = spawn_test_shell(initial_state, Some(ctrl.clone()));
    click_el("mobile.sheet.add_server.connect_btn");

    // While Poll::Pending, existing self-hosted server list never flickers empty!
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.cloud_request_in_flight);
            assert!(v.state.cloud.registry.get("srv-existing").is_some());
            assert_eq!(v.state.cloud.registry.platform(), PlatformKind::Android);
        })
    })
    .unwrap();

    // Reject <= 0.27.4 server cleanly before adding to registry
    probe_gate.resolve(Ok(ServerProbe {
        name: "Legacy".into(),
        version: "0.27.4".into(),
        captcha_required: false,
        capabilities: None,
        oauth_providers: None,
        config: None,
    }));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert_eq!(v.state.cloud.registry.list().len(), 2);
            assert!(
                v.state
                    .cloud
                    .add_server_error
                    .as_deref()
                    .is_some_and(|e| e.contains("0.27.5"))
            );
            // Android cleartext rule still enforced using real PlatformKind::Android
            v.state
                .cloud
                .server_url_field
                .set("http://public.example.com");
        })
    })
    .unwrap();
    click_el("mobile.sheet.add_server.connect_btn");
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(
                v.state
                    .cloud
                    .add_server_error
                    .as_deref()
                    .is_some_and(|e| e.contains("HTTPS"))
            );
            // Pre-login probe version gate blocks SignInSheet when server is 0.27.4
            v.state.open_sign_in_sheet(None, None, None, 100.0);
            v.state.cloud.email_field.set("alice@example.com");
        })
    })
    .unwrap();
    ctrl.lock().unwrap().probe_response = Some(Ok(ServerProbe {
        name: "Old Official".into(),
        version: "0.27.4".into(),
        captcha_required: false,
        capabilities: None,
        oauth_providers: None,
        config: None,
    }));
    click_el("mobile.sheet.sign_in.continue_btn");
    assert_eq!(ctrl.lock().unwrap().preflight_calls, 0);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(
                v.state
                    .cloud
                    .sign_in_error
                    .as_deref()
                    .is_some_and(|e| e.contains("0.27.5"))
            );
        })
    })
    .unwrap();
}

#[test]
fn concurrent_revoke_and_generation_bump_never_hollow_auth_or_split_brain_vault() {
    let vault_cas_gate = AsyncGate::new();
    let ctrl = Arc::new(Mutex::new(PendingController {
        vault_cas_gate: Some(vault_cas_gate.clone()),
        ..Default::default()
    }));
    let mut initial_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let official_url = initial_state.cloud.official_cloud_url().to_string();
    let scope_signed_in = AccountScope {
        origin: CanonicalOrigin::parse(&official_url).unwrap(),
        user_id: "alice".into(),
    };
    let other_scope = AccountScope {
        origin: CanonicalOrigin::parse("https://other.example.com").unwrap(),
        user_id: "bob".into(),
    };
    initial_state.register_signed_in_account(other_scope.clone(), "bob@example.com", "Cloud", 0.0);
    initial_state.open_sign_in_sheet(None, None, None, 0.0);
    initial_state.cloud.email_field.set("alice@example.com");
    initial_state.cloud.ensure_sign_in_flow();
    {
        let mut mock_port = MockSessionPort {
            methods: vec![LoginMethod::VerificationCode],
            ..Default::default()
        };
        block_on(initial_state.submit_sign_in_email_with_port(&mut mock_port, 1_000)).unwrap();
    }
    initial_state.cloud.code_field.set("123456");

    let (platform, app, view, click_el) = spawn_test_shell(initial_state, Some(ctrl.clone()));
    click_el("mobile.sheet.sign_in.submit_btn");

    // While Vault CAS is in Poll::Pending, concurrent revoke_access + bump_cloud_generation occur!
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.cloud_request_in_flight);
            assert_eq!(
                v.state.cloud.effective_access(&other_scope),
                AccountAccess::Active
            );
            v.state.revoke_access(&other_scope, None, 50.0);
            assert_eq!(
                v.state.cloud.effective_access(&other_scope),
                AccountAccess::Sealed
            );
            // Generation bump must NOT clear cloud_request_in_flight while request is active!
            v.state.cloud.bump_cloud_generation();
            assert!(v.state.cloud.cloud_request_in_flight);
            v.state.close_sheet(60.0);
        })
    })
    .unwrap();

    vault_cas_gate.resolve(Ok(()));
    platform.run_until_parked();

    // Concurrent revocation replayed on returned auth AND Vault-committed alice is registered!
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert_eq!(
                v.state.cloud.auth.access(&other_scope),
                AccountAccess::Sealed
            );
            assert_eq!(
                v.state.cloud.auth.access(&scope_signed_in),
                AccountAccess::Active
            );
            assert!(v.state.cloud.accounts.contains_key(&scope_signed_in));
            // Sheet was closed after bump_cloud_generation (!is_current), not hijacked.
            assert_eq!(v.state.active_sheet, MobileSheet::None);
        })
    })
    .unwrap();

    // Error during sign-out is formatted into sign_out_error rather than swallowed
    let sign_out_vault_err = AsyncGate::new();
    ctrl.lock().unwrap().vault_remove_gate = Some(sign_out_vault_err.clone());
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            let mut cloud_ws = WorkspaceData::empty(
                Scope::new("alice", &official_url, "ws-err-so"),
                WorkspaceSummary {
                    id: "ws-err-so".into(),
                    name: "Cloud".into(),
                    doc_count: 0,
                    is_cloud: true,
                },
                Locale::En,
            );
            cloud_ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 1 };
            v.state.workspace_store.push(cloud_ws);
            v.state.request_sign_out(&scope_signed_in, 1, 70.0);
            assert!(v.perform_a11y_action(
                "mobile.sheet.sign_out.discard_btn",
                MobileA11yAction::Activate,
                cx,
            ));
        })
    })
    .unwrap();
    sign_out_vault_err.resolve(Err(VaultError::TemporarilyUnavailable));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(
                v.state.cloud.effective_access(&scope_signed_in),
                AccountAccess::Active
            );
            assert!(v.state.cloud.sign_out_error.is_some());
            assert!(v.state.cloud.pending_sign_out_guard.is_some());
        })
    })
    .unwrap();
}

#[test]
fn enable_cloud_rate_limit_terminal_failure_adopt_and_cancel_release() {
    // 1. 429 RateLimited moves phase to Preparing; retry re-arms prepare_create instead of failing!
    let ctrl = Arc::new(Mutex::new(PendingController {
        create_error: Some(RemoteError::RateLimited {
            retry_after_ms: Some(1_000),
        }),
        ..Default::default()
    }));
    let mut initial_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let official_url = initial_state.cloud.official_cloud_url().to_string();
    let scope = AccountScope {
        origin: CanonicalOrigin::parse(&official_url).unwrap(),
        user_id: "alice".into(),
    };
    initial_state.register_signed_in_account(scope, "alice@example.com", "Cloud", 0.0);
    initial_state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);

    let (platform, app, view, click_el) = spawn_test_shell(initial_state, Some(ctrl.clone()));
    click_el("mobile.sheet.enable_cloud.start_btn");
    platform.run_until_parked();

    app.update(|cx| {
        view.update(cx, |v, _, _| {
            let ec = v.state.cloud.enable_cloud.as_ref().unwrap();
            assert_eq!(*ec.phase(), EnableCloudPhase::Preparing);
            assert!(ec.failure().is_none());
        })
    })
    .unwrap();

    // Retry from Preparing succeeds and drives full Copying -> Switching -> Done!
    ctrl.lock().unwrap().create_error = None;
    click_el("mobile.sheet.enable_cloud.start_btn");
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(v.state.active_workspace_id(), "ws-async-cloud");
            assert!(v.state.active_workspace().summary.is_cloud);
            assert!(v.state.cloud.enable_cloud.is_none());
            assert_eq!(v.state.active_sheet, MobileSheet::None);
        })
    })
    .unwrap();

    // 2. Terminal QuotaExceeded failure hides Resume/start_btn (guides Cancel)
    let ctrl2 = Arc::new(Mutex::new(PendingController {
        create_error: Some(RemoteError::QuotaExceeded),
        ..Default::default()
    }));
    let mut state2 = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let scope2 = AccountScope {
        origin: CanonicalOrigin::parse(state2.cloud.official_cloud_url()).unwrap(),
        user_id: "alice".into(),
    };
    state2.register_signed_in_account(scope2, "alice@example.com", "Cloud", 0.0);
    state2.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);
    let (platform2, app2, view2, click2) = spawn_test_shell(state2, Some(ctrl2));
    click2("mobile.sheet.enable_cloud.start_btn");
    platform2.run_until_parked();
    app2.update(|cx| {
        view2.update(cx, |v, _, _| {
            assert!(
                v.state
                    .cloud
                    .enable_cloud
                    .as_ref()
                    .unwrap()
                    .failure()
                    .is_some()
            );
            let tree = build_accessibility_tree(&mut v.state, 390.0, 844.0);
            assert!(
                !tree
                    .nodes
                    .contains_key("mobile.sheet.enable_cloud.start_btn")
            );
            assert!(
                tree.nodes
                    .contains_key("mobile.sheet.enable_cloud.cancel_btn")
            );
        })
    })
    .unwrap();
    click2("mobile.sheet.enable_cloud.cancel_btn");
    platform2.run_until_parked();
    app2.update(|cx| {
        view2.update(cx, |v, _, _| {
            assert!(v.state.cloud.enable_cloud.is_none());
            assert_eq!(v.state.active_sheet, MobileSheet::None);
        })
    })
    .unwrap();

    // 3. Adopt candidate flow drives Copying -> Switching -> Done, and error on invalid adopt stays intact
    let ctrl3 = Arc::new(Mutex::new(PendingController {
        create_error: Some(RemoteError::TransientNetwork),
        ambiguous_candidates: vec![RemoteWorkspace {
            id: "ws-adopted-1".into(),
            name: "Adopted Cloud".into(),
            read_only: false,
        }],
        ..Default::default()
    }));
    let mut state3 = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let scope3 = AccountScope {
        origin: CanonicalOrigin::parse(state3.cloud.official_cloud_url()).unwrap(),
        user_id: "alice".into(),
    };
    state3.register_signed_in_account(scope3, "alice@example.com", "Cloud", 0.0);
    state3.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);
    let (platform3, app3, view3, click3) = spawn_test_shell(state3, Some(ctrl3.clone()));
    click3("mobile.sheet.enable_cloud.start_btn");
    platform3.run_until_parked();
    app3.update(|cx| {
        view3.update(cx, |v, _, _| {
            assert_eq!(v.state.cloud.enable_cloud_candidates, vec!["ws-adopted-1"]);
            let seed = ctrl3.lock().unwrap().last_create_seed.clone();
            ctrl3.lock().unwrap().override_target_root = seed;
        })
    })
    .unwrap();
    click3("mobile.sheet.enable_cloud.adopt_btn");
    platform3.run_until_parked();
    app3.update(|cx| {
        view3.update(cx, |v, _, _| {
            assert_eq!(v.state.active_workspace_id(), "ws-adopted-1");
            assert!(v.state.active_workspace().summary.is_cloud);
            assert_eq!(v.state.active_sheet, MobileSheet::None);
        })
    })
    .unwrap();
}

#[test]
fn pending_updates_for_scope_index_retention_and_channel_urls() {
    // 1. Official URL channel matrix
    assert_eq!(
        official_cloud_url(PlatformKind::Ios, MobileReleaseChannel::Stable),
        "https://apple.getaffineapp.com"
    );
    assert_eq!(
        official_cloud_url(PlatformKind::Android, MobileReleaseChannel::Stable),
        "https://app.affine.pro"
    );
    assert_eq!(
        official_cloud_url(PlatformKind::Desktop, MobileReleaseChannel::Stable),
        "https://app.affine.pro"
    );
    assert_eq!(
        official_cloud_url(PlatformKind::Web, MobileReleaseChannel::Stable),
        "https://app.affine.pro"
    );
    for platform in [
        PlatformKind::Ios,
        PlatformKind::Android,
        PlatformKind::Desktop,
        PlatformKind::Web,
    ] {
        assert_eq!(
            official_cloud_url(platform, MobileReleaseChannel::Beta),
            "https://insider.affine.pro"
        );
        assert_eq!(
            official_cloud_url(platform, MobileReleaseChannel::Canary),
            "https://affine.fail"
        );
    }

    // 2. [Cloud_A(0), Local_1(1), Cloud_B(2)] stability & scope-wide pending count aggregation
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    state.workspace_store.clear();

    let scope_a = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".into(),
    };
    let scope_b = AccountScope {
        origin: CanonicalOrigin::parse("https://sync.example.com").unwrap(),
        user_id: "bob".into(),
    };
    state.register_signed_in_account(scope_a.clone(), "alice@example.com", "Cloud", 0.0);
    state.register_signed_in_account(scope_b.clone(), "bob@example.com", "Self-Hosted", 0.0);

    let mut cloud_a = WorkspaceData::empty(
        Scope::new("alice", "https://app.affine.pro", "cloud-a"),
        WorkspaceSummary {
            id: "cloud-a".into(),
            name: "Cloud A".into(),
            doc_count: 1,
            is_cloud: true,
        },
        Locale::En,
    );
    cloud_a.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 5 };

    let local_1 = WorkspaceData::empty(
        Scope::new(LOCAL_USER_ID, "", "local-1"),
        WorkspaceSummary {
            id: "local-1".into(),
            name: "Local 1".into(),
            doc_count: 1,
            is_cloud: false,
        },
        Locale::En,
    );

    let mut cloud_b = WorkspaceData::empty(
        Scope::new("bob", "https://sync.example.com", "cloud-b"),
        WorkspaceSummary {
            id: "cloud-b".into(),
            name: "Cloud B".into(),
            doc_count: 1,
            is_cloud: true,
        },
        Locale::En,
    );
    cloud_b.sync_status = WorkspaceSyncStatus::ReconnectScheduled {
        pending_updates: 2,
        next_attempt_at_ms: 9_999,
    };

    state.workspace_store = vec![cloud_a, local_1, cloud_b];
    state.active_workspace_idx = 2; // Active = Cloud_B

    // While viewing Cloud_B, pending_updates_for_scope(&scope_a) still finds Cloud_A's 5 updates!
    assert_eq!(state.pending_updates_for_scope(&scope_a), 5);
    state.cloud.active_account = Some(scope_a.clone());
    state.open_settings();
    state.activate_setting(SettingsGroupId::Account, 10.0);
    assert!(perform_a11y_action(
        &mut state,
        "mobile.sheet.account.sign_out_btn",
        MobileA11yAction::Activate,
        20.0
    ));
    assert_eq!(state.active_sheet, MobileSheet::ConfirmSignOut);
    assert!(matches!(
        state.cloud.pending_sign_out_guard,
        Some(SignOutGuard::UnsyncedChanges {
            pending_count: 5,
            ..
        })
    ));
    state.close_sheet(30.0);

    // Revoking Cloud_A(0) preserves active Cloud_B without index drift!
    state.revoke_access(&scope_a, None, 40.0);
    assert_eq!(state.active_workspace().summary.id, "cloud-b");
    assert_eq!(state.active_workspace_idx, 1);

    // Re-add Cloud_A before Local_1, keep Local_1 active, then remove Cloud_A via sign-out:
    let mut cloud_a2 = WorkspaceData::empty(
        Scope::new("alice", "https://app.affine.pro", "cloud-a2"),
        WorkspaceSummary {
            id: "cloud-a2".into(),
            name: "Cloud A2".into(),
            doc_count: 0,
            is_cloud: true,
        },
        Locale::En,
    );
    cloud_a2.sync_status = WorkspaceSyncStatus::Synced;
    state.workspace_store.insert(0, cloud_a2);
    state.active_workspace_idx = 1; // Active = Local_1
    state.cloud.accounts.insert(
        scope_a.clone(),
        affine_mobile::state::MobileAccountInfo {
            scope: scope_a.clone(),
            display_name: "alice".into(),
            email: "alice@example.com".into(),
            server_id: "affine-cloud".into(),
            plan_label: "Cloud".into(),
            access: AccountAccess::Active,
        },
    );
    state.request_sign_out(&scope_a, 0, 50.0);
    assert_eq!(state.active_workspace().summary.id, "local-1");
    assert_eq!(state.active_workspace_idx, 0);
}

#[test]
fn mobile_shell_view_a11y_activate_drives_async_sign_in_enable_cloud_and_sign_out() {
    let preflight_gate = AsyncGate::new();
    let exchange_gate = AsyncGate::new();
    let vault_cas_gate = AsyncGate::new();
    let list_ws_gate = AsyncGate::new();
    let persist_snap_gate = AsyncGate::new();
    let create_ws_gate = AsyncGate::new();
    let drive_target_gate = AsyncGate::new();
    let fail_copy_gate = AsyncGate::new();
    let ok_copy_gate = AsyncGate::new();

    let ctrl = Arc::new(Mutex::new(PendingController {
        preflight_gate: Some(preflight_gate.clone()),
        exchange_gate: Some(exchange_gate.clone()),
        vault_cas_gate: Some(vault_cas_gate.clone()),
        list_ws_gate: Some(list_ws_gate.clone()),
        snapshot_persist_gate: Some(persist_snap_gate.clone()),
        create_ws_gate: Some(create_ws_gate.clone()),
        drive_target_gate: Some(drive_target_gate.clone()),
        local_copy_persist_gate: Some(fail_copy_gate.clone()),
        ..Default::default()
    }));

    let mut initial_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let official_url = initial_state.cloud.official_cloud_url().to_string();
    initial_state.cloud.email_field.set("alice@example.com");
    initial_state.open_sheet_from(MobileSheet::WorkspaceSelector, None, 0.0);

    let (platform, app, view, _click) = spawn_test_shell(initial_state, Some(ctrl.clone()));
    let a11y_activate = |id: &str| -> bool {
        let handled = app
            .update(|cx| {
                view.update(cx, |v, _, cx| {
                    v.perform_a11y_action(id, MobileA11yAction::Activate, cx)
                })
            })
            .unwrap();
        platform.run_until_parked();
        handled
    };

    // 1. Open SignInSheet and drive email preflight purely via AccessibilityAction::Activate.
    assert!(a11y_activate("mobile.sheet.ws.sign_in_btn"));
    assert_eq!(ctrl.lock().unwrap().preflight_calls, 0);
    assert!(a11y_activate("mobile.sheet.sign_in.continue_btn"));
    assert_eq!(ctrl.lock().unwrap().preflight_calls, 1);

    preflight_gate.resolve(Ok(LoginPreflight {
        attempt_id: "att-a11y".into(),
        methods: vec![LoginMethod::VerificationCode],
    }));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(matches!(
                v.state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
                Some(SignInStep::EnteringCode { .. })
            ));
            v.state.cloud.code_field.set("739201");
        })
    })
    .unwrap();

    // 2. Submit verification code purely via a11y Activate -> Vault CAS -> Active session!
    assert!(a11y_activate("mobile.sheet.sign_in.submit_btn"));
    let scope = AccountScope {
        origin: CanonicalOrigin::parse(&official_url).unwrap(),
        user_id: "alice".into(),
    };
    exchange_gate.resolve(Ok(SessionGrant {
        scope: scope.clone(),
        session: SessionInfo {
            id: "sess-a11y".into(),
            device_name: Some("iPhone A11y".into()),
            ..Default::default()
        },
        credentials: SessionCredentials::Tokens {
            access_token: "tok-a11y".into(),
            refresh_token: "ref-a11y".into(),
            access_expires_at_ms: Some(2_000_000_000_000),
        },
    }));
    platform.run_until_parked();
    vault_cas_gate.resolve(Ok(()));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(v.state.cloud.auth.access(&scope), AccountAccess::Active);
            assert_eq!(v.state.active_sheet, MobileSheet::WorkspaceSelector);
        })
    })
    .unwrap();

    // 3. Start the move from the workspace selector and complete it using accessibility actions.
    assert!(a11y_activate("mobile.sheet.ws.enable_cloud_btn"));
    assert!(a11y_activate("mobile.sheet.enable_cloud.start_btn"));
    list_ws_gate.resolve(Ok(Vec::new()));
    platform.run_until_parked();
    assert_eq!(ctrl.lock().unwrap().create_calls, 0);
    persist_snap_gate.resolve(Ok(()));
    platform.run_until_parked();
    assert_eq!(ctrl.lock().unwrap().create_calls, 1);
    create_ws_gate.resolve(Ok(RemoteWorkspace {
        id: "ws-async-cloud".into(),
        name: "A11y Cloud".into(),
        read_only: false,
    }));
    platform.run_until_parked();
    drive_target_gate.resolve(Ok(()));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(v.state.active_workspace_id(), "ws-async-cloud");
            assert!(v.state.active_workspace().summary.is_cloud);
            assert_eq!(v.state.active_sheet, MobileSheet::None);

            // Seed an unsynced cloud workspace for a11y sign-out tests (failure then reopen).
            let mut cloud_ws = WorkspaceData::empty(
                Scope::new("alice", &official_url, "ws-a11y-unsynced"),
                WorkspaceSummary {
                    id: "ws-a11y-unsynced".into(),
                    name: "A11y Drafts".into(),
                    doc_count: 1,
                    is_cloud: true,
                },
                Locale::En,
            );
            cloud_ws.docs_mut().push(affine_mobile::MobileDocRecord {
                id: "doc-a11y".into(),
                title: "A11y Unsynced Draft".into(),
                body_preview: "Saved by accessibility activation".into(),
                tags: Vec::new(),
                updated_date_ms: Some(1_764_320_000_000),
                updated_at_ms: 1_764_320_000_000,
                is_favorite: false,
                trashed: false,
                journal_date: None,
                primary_mode: affine_mobile::state::DocMode::Page,
                clock: 4,
                outgoing_edges: Vec::new(),
                blocks: vec![affine_mobile::MobileDocBlock::Paragraph {
                    id: "b-a11y".into(),
                    text: "Saved by accessibility activation".into(),
                }],
            });
            cloud_ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 2 };
            v.state.workspace_store.push(cloud_ws);
            v.state.open_settings();
            v.state.activate_setting(SettingsGroupId::Account, 40.0);
        })
    })
    .unwrap();

    // 4. Sign-out via a11y Activate: failure on persist_local_copy keeps session, retry succeeds & persists!
    assert!(a11y_activate("mobile.sheet.account.sign_out_btn"));
    assert_eq!(
        app.update(|cx| view.update(cx, |v, _, _| v.state.active_sheet))
            .unwrap(),
        MobileSheet::ConfirmSignOut
    );
    assert!(a11y_activate("mobile.sheet.sign_out.save_local_btn"));
    fail_copy_gate.resolve(Err("disk full".to_string()));
    platform.run_until_parked();
    assert!(ctrl.lock().unwrap().vault.contains_key(&scope));
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(
                v.state.cloud.effective_access(&scope),
                AccountAccess::Active
            );
            assert_eq!(v.state.cloud.sign_out_error.as_deref(), Some("disk full"));
        })
    })
    .unwrap();

    ctrl.lock().unwrap().local_copy_persist_gate = Some(ok_copy_gate.clone());
    assert!(a11y_activate("mobile.sheet.sign_out.save_local_btn"));
    ok_copy_gate.resolve(Ok(()));
    platform.run_until_parked();

    assert!(!ctrl.lock().unwrap().vault.contains_key(&scope));
    let persisted = ctrl.lock().unwrap().persisted_local_copies.clone();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(v.state.cloud.auth.access(&scope), AccountAccess::SignedOut);
            assert_eq!(v.state.active_sheet, MobileSheet::None);
        })
    })
    .unwrap();
    let mut reopened = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    reopened.workspace_store = persisted;
    let copy_ws = reopened
        .workspace_store
        .iter()
        .find(|w| w.summary.id == "ws-a11y-unsynced-local" && !w.summary.is_cloud)
        .expect("reopened local copy workspace from a11y");
    let doc = copy_ws
        .docs()
        .iter()
        .find(|d| d.id == "doc-a11y")
        .expect("reopened unsynced doc");
    assert_eq!(doc.title, "A11y Unsynced Draft");
}

#[test]
fn enable_cloud_fences_real_workspace_and_requires_midflight_edit_coverage_before_commit() {
    let create_ws_gate = AsyncGate::new();
    let poll_missing_midflight_gate = AsyncGate::new();
    let poll_covered_gate = AsyncGate::new();

    let mut queue = VecDeque::new();
    queue.push_back((
        poll_missing_midflight_gate.clone(),
        vec!["doc-arch".to_string(), "doc-midflight".to_string()],
    ));
    queue.push_back((poll_covered_gate.clone(), Vec::new()));

    let ctrl = Arc::new(Mutex::new(PendingController {
        populate_target_doc_updates: true,
        create_ws_gate: Some(create_ws_gate.clone()),
        drive_target_queue: queue,
        ..Default::default()
    }));

    let mut initial_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let official_url = initial_state.cloud.official_cloud_url().to_string();
    let scope = AccountScope {
        origin: CanonicalOrigin::parse(&official_url).unwrap(),
        user_id: "alice".into(),
    };
    let initial_root = seed_root_update("ws-mobile-rust", &[]).expect("initial root");
    initial_state
        .workspace_store
        .iter_mut()
        .find(|w| w.summary.id == "ws-mobile-rust")
        .expect("source workspace")
        .set_doc_crdt_update("ws-mobile-rust", initial_root.clone());
    let other_ws_idx = initial_state.workspace_store.len();
    initial_state.workspace_store.push(WorkspaceData::empty(
        Scope::new(LOCAL_USER_ID, "", "ws-local-other"),
        WorkspaceSummary {
            id: "ws-local-other".into(),
            name: "Workspace B".into(),
            doc_count: 0,
            is_cloud: false,
        },
        Locale::En,
    ));
    initial_state.open_document("doc-arch", 1.0);
    initial_state.register_signed_in_account(scope, "alice@example.com", "Cloud", 0.0);
    initial_state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);

    let (platform, app, view, click_el) = spawn_test_shell(initial_state, Some(ctrl.clone()));
    click_el("mobile.sheet.enable_cloud.start_btn");
    assert_eq!(ctrl.lock().unwrap().create_calls, 1);

    // Edit REAL source workspace while async create_remote is paused before write-fence starts:
    // 1) Modify an already-existing page (`doc-arch`) through the real PlaygroundView editor save path.
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            let editor = v.page_editor().expect("mounted PlaygroundView").clone();
            editor.update(cx, |pv, cx| {
                pv.edit_document(cx, |ds| {
                    let page = ds.workspace.page_mut("doc-arch").expect("doc-arch page");
                    page.insert_text("page-root", "prop:title", 0, "MIDFLIGHT-", 6_100)
                        .expect("edit doc-arch title in editor");
                });
            });
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();

    // 2) Add a brand-new mid-flight doc (`doc-midflight`), update root, then switch to Workspace B
    // so Switching must later resample the non-active source workspace (`ws-mobile-rust`) by ID.
    let midflight_bytes = seed_root_update("doc-midflight", &[]).expect("midflight doc bytes");
    let updated_root = seed_root_update("ws-mobile-rust", &initial_root).expect("updated root");
    let edited_arch_bytes = app
        .update(|cx| {
            view.update(cx, |v, _, cx| {
                assert!(v.state.cloud.local_write_fenced_ws_id.is_none());
                let ws = v
                    .state
                    .workspace_store
                    .iter_mut()
                    .find(|w| w.summary.id == "ws-mobile-rust")
                    .expect("real source workspace");
                let edited_arch = ws
                    .doc_crdt_updates()
                    .get("doc-arch")
                    .cloned()
                    .expect("real editor save persisted doc-arch CRDT update");
                assert!(!edited_arch.is_empty());
                assert!(
                    ws.doc("doc-arch")
                        .is_some_and(|d| d.title.starts_with("MIDFLIGHT-")),
                    "doc-arch title edit synced into source workspace"
                );
                ws.docs_mut().push(affine_mobile::MobileDocRecord {
                    id: "doc-midflight".into(),
                    title: "Mid-flight Capture".into(),
                    body_preview: "Edited during async copy window".into(),
                    tags: Vec::new(),
                    updated_date_ms: Some(1_764_320_100_000),
                    updated_at_ms: 1_764_320_100_000,
                    is_favorite: false,
                    trashed: false,
                    journal_date: None,
                    primary_mode: affine_mobile::state::DocMode::Page,
                    clock: 3,
                    outgoing_edges: Vec::new(),
                    blocks: vec![affine_mobile::MobileDocBlock::Paragraph {
                        id: "b-midflight".into(),
                        text: "Edited during async copy window".into(),
                    }],
                });
                ws.set_doc_crdt_update("doc-midflight", midflight_bytes.clone());
                ws.set_doc_crdt_update("ws-mobile-rust", updated_root.clone());
                v.state.close_sheet(20.0);
                v.state.select_workspace(other_ws_idx, 30.0);
                assert_eq!(v.state.active_workspace_id(), "ws-local-other");
                cx.notify();
                edited_arch
            })
        })
        .unwrap();

    // Create resolves -> initial copy finishes -> non-active real workspace is fenced & resampled before begin_switch ->
    // delta push carries updated `doc-arch` + `doc-midflight` -> pauses on poll 1 (`poll_missing_midflight_gate`).
    create_ws_gate.resolve(Ok(RemoteWorkspace {
        id: "ws-async-cloud".into(),
        name: "AFFiNE Core".into(),
        read_only: false,
    }));
    platform.run_until_parked();
    {
        let guard = ctrl.lock().unwrap();
        assert!(
            guard.pushed_updates.iter().any(|(addr, _, bytes)| {
                matches!(
                    &addr.route,
                    DocRoute::Workspace {
                        id,
                        resource: WorkspaceResource::Page(doc_id),
                    } if id == "ws-async-cloud" && doc_id == "doc-arch"
                ) && bytes == &edited_arch_bytes
            }),
            "real editor save to existing doc-arch must be pushed after write-fencing real source"
        );
        assert!(
            guard.pushed_updates.iter().any(|(addr, _, bytes)| {
                matches!(
                    &addr.route,
                    DocRoute::Workspace {
                        id,
                        resource: WorkspaceResource::Page(doc_id),
                    } if id == "ws-async-cloud" && doc_id == "doc-midflight"
                ) && bytes == &midflight_bytes
            }),
            "mid-flight edit on real workspace must be pushed after write-fencing real source"
        );
    }

    // Poll 1 omits `doc-arch` and `doc-midflight` from TargetView -> try_commit MUST block commit & keep Switching + fence!
    poll_missing_midflight_gate.resolve(Ok(()));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(
                v.state
                    .cloud
                    .enable_cloud_snapshot
                    .as_ref()
                    .map(|s| s.phase.clone()),
                Some(EnableCloudPhase::Switching)
            );
            assert_eq!(
                v.state.cloud.local_write_fenced_ws_id.as_deref(),
                Some("ws-mobile-rust")
            );
            assert_eq!(v.state.active_workspace_id(), "ws-local-other");
        })
    })
    .unwrap();

    // Poll 2 delivers full TargetView covering `doc-arch` & `doc-midflight` -> commit succeeds, keeps Workspace B active,
    // and migrated cloud workspace retains both updated `doc-arch` and `doc-midflight`!
    poll_covered_gate.resolve(Ok(()));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.enable_cloud.is_none());
            assert!(v.state.cloud.local_write_fenced_ws_id.is_none());
            assert_eq!(v.state.active_workspace_id(), "ws-local-other");
            let migrated = v
                .state
                .workspace_store
                .iter()
                .find(|w| w.summary.id == "ws-async-cloud" && w.summary.is_cloud)
                .expect("migrated cloud workspace");
            assert_eq!(
                migrated.doc_crdt_updates().get("doc-arch"),
                Some(&edited_arch_bytes)
            );
            assert!(
                migrated
                    .doc("doc-arch")
                    .is_some_and(|d| d.title.starts_with("MIDFLIGHT-"))
            );
            assert_eq!(
                migrated.doc_crdt_updates().get("doc-midflight"),
                Some(&midflight_bytes)
            );
            assert!(migrated.doc("doc-midflight").is_some());
        })
    })
    .unwrap();

    // Verify failure during Switching immediately clears real workspace write fence.
    let err_switch_gate = AsyncGate::new();
    let ctrl_err = Arc::new(Mutex::new(PendingController {
        drive_target_gate: Some(err_switch_gate.clone()),
        ..Default::default()
    }));
    let mut err_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let err_scope = AccountScope {
        origin: CanonicalOrigin::parse(err_state.cloud.official_cloud_url()).unwrap(),
        user_id: "alice".into(),
    };
    err_state.register_signed_in_account(err_scope, "alice@example.com", "Cloud", 0.0);
    err_state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);
    let (plat_err, app_err, view_err, click_err) = spawn_test_shell(err_state, Some(ctrl_err));
    click_err("mobile.sheet.enable_cloud.start_btn");
    plat_err.run_until_parked();
    app_err
        .update(|cx| {
            view_err.update(cx, |v, _, _| {
                assert_eq!(
                    v.state.cloud.local_write_fenced_ws_id.as_deref(),
                    Some("ws-mobile-rust")
                );
            })
        })
        .unwrap();
    err_switch_gate.resolve(Err("switch target failed".to_string()));
    plat_err.run_until_parked();
    app_err
        .update(|cx| {
            view_err.update(cx, |v, _, _| {
                assert!(v.state.cloud.local_write_fenced_ws_id.is_none());
                assert_eq!(
                    v.state.cloud.enable_cloud_error.as_deref(),
                    Some("switch target failed")
                );
            })
        })
        .unwrap();
}

/// How a test lifts the write fence of a running cloud switch.
#[derive(Clone, Copy, Debug)]
enum FenceRelease {
    Commit,
    Cancel,
}

/// The title and the `b-arch-1` text of `doc-arch` in the mounted editor.
fn arch_editor_texts(pv: &playground::PlaygroundView) -> (String, String) {
    use blocksuite_playground_doc::read::BlockContent;
    let snap = pv.page_snapshot().expect("doc-arch snapshot");
    let title = snap
        .root
        .as_ref()
        .and_then(|r| match &r.content {
            BlockContent::Page { title } => Some(title.plain.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let body = snap
        .block("b-arch-1")
        .and_then(|b| match &b.content {
            BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
            _ => None,
        })
        .unwrap_or_default();
    (title, body)
}

/// Type `text` at the start of `b-arch-1` through the editor input handler.
fn type_into_arch_body(
    pv: &mut playground::PlaygroundView,
    text: &str,
    window: &mut ui::Window,
    cx: &mut ui::Context<playground::PlaygroundView>,
) {
    use playground::editor_session::{DocPoint, DocumentSelection};
    use ui::EntityInputHandler;
    pv.select_document_range(
        DocumentSelection::caret(DocPoint::new("b-arch-1", 0)),
        window,
        cx,
    );
    pv.replace_text_in_range(None, text, window, cx);
}

/// Everything a write to `ws-mobile-rust` would change.
fn source_fingerprint(
    v: &MobileShellView,
) -> (u64, u64, BTreeMap<String, Vec<u8>>, usize, Vec<String>) {
    let ws = v
        .state
        .workspace_store
        .iter()
        .find(|w| w.summary.id == "ws-mobile-rust")
        .expect("source workspace");
    (
        ws.docs_revision(),
        ws.folder_revision,
        ws.doc_crdt_updates().clone(),
        ws.folder_rows.len(),
        ws.docs()
            .iter()
            .map(|d| format!("{}|{}|{}|{}", d.id, d.title, d.is_favorite, d.trashed))
            .collect(),
    )
}

#[test]
fn enable_cloud_write_fence_blocks_editor_and_workspace_writes_until_switch_ends() {
    for release in [FenceRelease::Commit, FenceRelease::Cancel] {
        // A cancel takes effect at the next poll, so its target view misses `doc-arch`. A
        // commit gets a target view that covers every document.
        let drive_target_gate = AsyncGate::new();
        let omitted = match release {
            FenceRelease::Commit => Vec::new(),
            FenceRelease::Cancel => vec!["doc-arch".to_string()],
        };
        let ctrl = Arc::new(Mutex::new(PendingController {
            populate_target_doc_updates: true,
            drive_target_queue: VecDeque::from([(drive_target_gate.clone(), omitted)]),
            ..Default::default()
        }));
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
            user_id: "alice".into(),
        };
        state.open_document("doc-arch", 1.0);
        state.register_signed_in_account(scope, "alice@example.com", "Cloud", 0.0);
        state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);
        let (platform, app, view, click_el) = spawn_test_shell(state, Some(ctrl.clone()));
        let win = platform.windows().into_iter().next().unwrap();
        let frame = || {
            win.request_frame();
            platform.run_until_parked();
        };

        // Before the fence, an editor edit of `doc-arch` reaches the source workspace.
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                let editor = v.page_editor().expect("mounted doc-arch editor").clone();
                editor.update(cx, |pv, cx| {
                    pv.edit_document(cx, |ds| {
                        let page = ds.workspace.page_mut("doc-arch").expect("doc-arch");
                        page.insert_text("page-root", "prop:title", 0, "PRE-", 6_100)
                            .expect("title edit");
                    });
                });
                assert!(!v.state.is_workspace_write_fenced("ws-mobile-rust"));
            })
        })
        .unwrap();
        platform.run_until_parked();
        let pre_fence_bytes = app
            .update(|cx| {
                view.update(cx, |v, _, _| {
                    let bytes = source_fingerprint(v).2.get("doc-arch").cloned();
                    bytes.expect("editor save before the fence")
                })
            })
            .unwrap();

        // The switch fences the source and waits for the target. Done closes the sheet.
        click_el("mobile.sheet.enable_cloud.start_btn");
        app.update(|cx| {
            view.update(cx, |v, _, _| {
                assert_eq!(
                    v.state
                        .cloud
                        .enable_cloud_snapshot
                        .as_ref()
                        .map(|s| s.phase.clone()),
                    Some(EnableCloudPhase::Switching),
                    "{release:?}"
                );
                assert!(v.state.is_workspace_write_fenced("ws-mobile-rust"));
                assert!(v.state.is_active_workspace_write_fenced());
                v.state.close_sheet(20.0);
            })
        })
        .unwrap();
        platform.advance_clock(Duration::from_millis(400));
        frame();

        // The mounted editor turns read-only, and every write entry leaves the source as it was.
        let fenced = app
            .update(|cx| {
                view.update(cx, |v, window, cx| {
                    let editor = v.page_editor().expect("mounted doc-arch editor").clone();
                    assert!(v.state.page_readonly("doc-arch"));
                    assert!(!v.state.page_toggles_readonly("doc-arch"));
                    assert!(editor.read(cx).page_readonly(), "{release:?}");
                    let before = source_fingerprint(v);
                    editor.update(cx, |pv, cx| type_into_arch_body(pv, "FENCED-", window, cx));
                    editor.update(cx, |pv, cx| {
                        pv.edit_document(cx, |ds| {
                            let page = ds.workspace.page_mut("doc-arch").expect("doc-arch");
                            page.insert_text("page-root", "prop:title", 0, "BYPASS-", 6_200)
                                .expect("bypass edit");
                        });
                    });
                    assert!(v.create_doc_action(None, 30.0).is_empty());
                    assert!(!v.rename_doc_action("doc-arch", "Renamed", 31));
                    assert!(!v.toggle_favorite_action("ws-mobile-rust", "doc-arch", 32.0));
                    assert!(!v.move_doc_to_trash_action("ws-mobile-rust", "doc-arch", 33.0));
                    assert!(v.create_folder_action(None, "Fenced", 34.0).is_empty());
                    assert!(!v.delete_folder_action("f-product", 35.0));
                    assert!(
                        v.open_or_create_journal_action("2026-11-29", 36.0)
                            .is_empty()
                    );
                    assert!(v.state.create_doc(None, 37.0).is_empty());
                    let tags = vec!["fenced".to_string()];
                    assert!(
                        !v.state
                            .set_doc_tags_scoped("ws-mobile-rust", "doc-arch", tags)
                    );
                    cx.notify();
                    before
                })
            })
            .unwrap();
        frame();
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                assert_eq!(source_fingerprint(v), fenced, "{release:?}");
                let (title, body) = arch_editor_texts(v.page_editor().unwrap().read(cx));
                assert!(title.starts_with("PRE-"), "{title:?}");
                assert!(!title.contains("BYPASS-") && !body.contains("FENCED-"));
            })
        })
        .unwrap();

        if let FenceRelease::Cancel = release {
            app.update(|cx| {
                view.update(cx, |v, _, cx| {
                    v.state.open_sheet(MobileSheet::EnableCloud, 40.0);
                    assert!(v.perform_a11y_action(
                        "mobile.sheet.enable_cloud.cancel_btn",
                        MobileA11yAction::Activate,
                        cx,
                    ));
                })
            })
            .unwrap();
            frame();
            app.update(|cx| {
                view.update(cx, |v, _, _| {
                    assert!(
                        v.state.is_workspace_write_fenced("ws-mobile-rust"),
                        "the fence holds until the running switch stops"
                    );
                    assert_eq!(source_fingerprint(v), fenced);
                })
            })
            .unwrap();
        }
        drive_target_gate.resolve(Ok(()));
        platform.advance_clock(Duration::from_millis(400));
        frame();

        // The fence lifts with the switch, and writes go through again.
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                assert!(
                    v.state.cloud.local_write_fenced_ws_id.is_none(),
                    "{release:?}"
                );
                assert!(v.state.cloud.enable_cloud.is_none());
                let expected_ws = match release {
                    FenceRelease::Commit => "ws-async-cloud",
                    FenceRelease::Cancel => "ws-mobile-rust",
                };
                assert_eq!(v.state.active_workspace_id(), expected_ws);
                if let FenceRelease::Commit = release {
                    let migrated = v.state.active_workspace();
                    assert!(migrated.summary.is_cloud);
                    assert_eq!(
                        migrated.doc_crdt_updates().get("doc-arch"),
                        Some(&pre_fence_bytes),
                        "the target holds the source bytes of the fence"
                    );
                    for (doc_id, bytes) in &fenced.2 {
                        if doc_id != "ws-mobile-rust" {
                            assert_eq!(migrated.doc_crdt_updates().get(doc_id), Some(bytes));
                        }
                    }
                    v.state.open_document("doc-arch", 50.0);
                }
                assert!(!v.state.is_active_workspace_write_fenced());
                assert!(!v.state.page_readonly("doc-arch"));
                assert!(!v.create_folder_action(None, "After", 51.0).is_empty());
                cx.notify();
            })
        })
        .unwrap();
        frame();
        let before_typing = app
            .update(|cx| {
                view.update(cx, |v, window, cx| {
                    let editor = v.page_editor().expect("doc-arch editor").clone();
                    assert!(!editor.read(cx).page_readonly(), "{release:?}");
                    let before = v.state.active_workspace().doc_crdt_revision("doc-arch");
                    editor.update(cx, |pv, cx| type_into_arch_body(pv, "RESUMED-", window, cx));
                    let (_, body) = arch_editor_texts(editor.read(cx));
                    assert!(body.starts_with("RESUMED-"), "{release:?}: {body:?}");
                    before
                })
            })
            .unwrap();
        frame();
        app.update(|cx| {
            view.update(cx, |v, _, _| {
                let ws = v.state.active_workspace();
                assert_ne!(
                    ws.doc_crdt_revision("doc-arch"),
                    before_typing,
                    "{release:?}"
                );
                assert!(
                    ws.doc("doc-arch")
                        .is_some_and(|d| d.body_preview.starts_with("RESUMED-")),
                    "{release:?}"
                );
            })
        })
        .unwrap();
    }
}

/// A 1 × 1 PNG of 70 bytes.
const ONE_PIXEL_PNG: [u8; 70] = [
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 16, 49, 10, 248, 15, 0, 2,
    138, 1, 150, 109, 220, 0, 128, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

/// The page `doc_id` of the cloud workspace, read from every update that the move pushed.
fn target_page(
    ctrl: &PendingController,
    doc_id: &str,
) -> blocksuite_playground_doc::read::PageSnapshot {
    let mut page = blocksuite_playground_doc::session::PageDocSession::new(doc_id, 770).unwrap();
    for (address, _, bytes) in &ctrl.pushed_updates {
        if matches!(&address.route, DocRoute::Workspace {
            id,
            resource: WorkspaceResource::Page(page_id),
        } if id == "ws-async-cloud" && page_id == doc_id)
        {
            page.apply_remote_update_v1(bytes).unwrap();
        }
    }
    page.read_page_snapshot().unwrap()
}

/// The blob key of the media block `block_id` of `page`.
fn media_source(
    page: &blocksuite_playground_doc::read::PageSnapshot,
    block_id: &str,
) -> Option<String> {
    use blocksuite_playground_doc::read::BlockContent;
    page.block(block_id).and_then(|b| match &b.content {
        BlockContent::Image { source_id, .. } | BlockContent::Attachment { source_id, .. } => {
            Some(source_id.clone())
        }
        _ => None,
    })
}

#[derive(Clone, Copy, Debug)]
enum MediaCase {
    Uploaded,
    UploadFails,
    BytesMissing,
}

#[test]
fn enable_cloud_uploads_imported_media_and_keeps_the_workspace_local_without_it() {
    use affine_client::{PickedMediaInput, ingest_media_into_doc_session};
    let png = ONE_PIXEL_PNG.to_vec();
    for case in [
        MediaCase::Uploaded,
        MediaCase::UploadFails,
        MediaCase::BytesMissing,
    ] {
        let ctrl = Arc::new(Mutex::new(PendingController {
            populate_target_doc_updates: true,
            blob_upload_error: matches!(case, MediaCase::UploadFails)
                .then_some(RemoteError::QuotaExceeded),
            ..Default::default()
        }));
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
            user_id: "alice".into(),
        };
        state.open_document("doc-arch", 1.0);
        state.register_signed_in_account(scope, "alice@example.com", "Cloud", 0.0);
        state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);
        let (platform, app, view, click_el) = spawn_test_shell(state, Some(ctrl.clone()));

        // Import the PNG into `doc-arch`. Without the shell import, the page refers to bytes
        // that no part of the device keeps.
        let input = PickedMediaInput {
            filename: "one-pixel.png".into(),
            mime_type: "image/png".into(),
            bytes: png.clone(),
            dimensions: Some((1, 1)),
            caption: "single pixel".into(),
        };
        let key = app
            .update(|cx| {
                view.update(cx, |v, _, cx| {
                    let key = match case {
                        MediaCase::BytesMissing => {
                            let editor = v.page_editor().expect("doc-arch editor").clone();
                            editor.update(cx, |pv, cx| {
                                pv.edit_document(cx, |ds| {
                                    let page = ds.workspace.page_mut("doc-arch").unwrap();
                                    let inserted = ingest_media_into_doc_session(
                                        page,
                                        &input,
                                        "note-root",
                                        None,
                                        "img-1",
                                        15,
                                    );
                                    inserted.unwrap().blob.key
                                })
                            })
                        }
                        _ => {
                            let inserted = v.ingest_media_into_active_page(&input, "img-1", 15, cx);
                            let key = inserted.expect("media import").blob.key;
                            let kept = v.state.active_workspace().local_blobs().get(&key);
                            assert_eq!(kept.map(|b| b.bytes.as_slice()), Some(png.as_slice()));
                            key
                        }
                    };
                    let pv = v.page_editor().unwrap().read(cx);
                    assert_eq!(
                        media_source(pv.page_snapshot().unwrap(), "img-1").as_deref(),
                        Some(key.as_str())
                    );
                    cx.notify();
                    key
                })
            })
            .unwrap();
        platform.run_until_parked();

        click_el("mobile.sheet.enable_cloud.start_btn");
        platform.run_until_parked();
        app.update(|cx| {
            view.update(cx, |v, _, _| {
                let c = ctrl.lock().unwrap();
                let ws = v.state.active_workspace();
                assert!(v.state.cloud.local_write_fenced_ws_id.is_none(), "{case:?}");
                match case {
                    MediaCase::Uploaded => {
                        assert_eq!(ws.summary.id, "ws-async-cloud");
                        assert!(ws.summary.is_cloud);
                        assert_eq!(
                            c.blob_uploads.get(&key),
                            Some(&png),
                            "the target reads the PNG"
                        );
                        let page = target_page(&c, "doc-arch");
                        assert_eq!(media_source(&page, "img-1"), Some(key.clone()));
                    }
                    MediaCase::UploadFails | MediaCase::BytesMissing => {
                        assert_eq!(ws.summary.id, "ws-mobile-rust", "{case:?}");
                        assert!(!ws.summary.is_cloud);
                        assert!(c.blob_uploads.is_empty());
                        let error = v.state.cloud.enable_cloud_error.clone().unwrap_or_default();
                        assert!(!error.is_empty(), "{case:?}");
                        if let MediaCase::BytesMissing = case {
                            assert!(error.contains(&key), "{error}");
                        }
                    }
                }
            })
        })
        .unwrap();
    }
}

#[cfg(not(target_family = "wasm"))]
mod memory_peer {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../client/tests/support/document_peer.rs"
    ));
}

/// Run ready UI work at the same scheduler time until `done`.
/// SQLite runs on the Tokio runtime. Its result wakes the UI task that waits for it, and the
/// scheduler unparks this thread for each task that it queues. So the thread parks only while
/// no UI work is ready, and it checks `done` again after each wake. A wake that comes before
/// the park leaves the token set, so the park returns at once.
#[cfg(not(target_family = "wasm"))]
fn pump(platform: &HeadlessPlatform, mut done: impl FnMut() -> bool) {
    loop {
        platform.run_until_parked();
        if done() {
            return;
        }
        std::thread::park();
    }
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enable_cloud_copies_an_unopened_page_and_png_after_busy_detach() {
    use affine_client::{
        HostKind, MemoryHostBridge, PickedMediaInput, SqliteSyncHost, SqliteWorkspaceStore,
    };
    use affine_mobile::MobileWorkspaceBridge;
    const SERVER: &str = "local";
    const WS_URL: &str = "https://app.affine.pro";
    let file = ONE_PIXEL_PNG.to_vec();
    for upload_fails in [true, false] {
        let dir = std::env::temp_dir().join(format!(
            "mobile-enable-cloud-cold-{}-{upload_fails}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let (cold_id, media_id, key) = {
            let store = Arc::new(
                SqliteWorkspaceStore::open(&dir, "workspace", SERVER, "ws-mobile-rust")
                    .await
                    .unwrap(),
            );
            let session = store
                .load_workspace_session("alice", 41, HostKind::Native, SERVER, WS_URL, 1_000)
                .await
                .unwrap();
            let mut bridge = MobileWorkspaceBridge::new(session);
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
            bridge.sync_into_state(&mut state, 1_000);
            let summary = bridge
                .create_and_open_document_in_folder(&mut state, "Cold page", None, None, 1_100)
                .unwrap();
            let id = summary.id.as_str().to_string();
            let host = SqliteSyncHost::new(
                store.clone(),
                Arc::new(Mutex::new(MemoryHostBridge::new(
                    HostKind::Native,
                    "mobile",
                ))),
                WS_URL.into(),
                tokio::runtime::Handle::current(),
            );
            let (platform, app, view, _) = spawn_test_shell(state, None);
            app.update(|cx| {
                view.update(cx, |v, _, cx| {
                    v.connect_workspace(bridge, host, 1_150, |_| {}, cx)
                        .unwrap();
                    v.state.open_document(&id, 2.0);
                    cx.notify();
                })
            })
            .unwrap();
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            let media_id = "close-image";
            let key = app
                .update(|cx| {
                    view.update(cx, |v, _, cx| {
                        let input = PickedMediaInput {
                            filename: "one-pixel.png".into(),
                            mime_type: "image/png".into(),
                            bytes: file.clone(),
                            dimensions: Some((1, 1)),
                            caption: String::new(),
                        };
                        let inserted = v
                            .ingest_media_into_active_page(&input, media_id, 1_200, cx)
                            .expect("import the PNG through the shell");
                        assert_eq!(
                            v.take_workspace_bridge(1_300)
                                .unwrap()
                                .err()
                                .unwrap()
                                .to_string(),
                            "store error: workspace sync is in progress",
                        );
                        assert!(
                            ui::block_on(store.get_blob(&inserted.blob.key))
                                .unwrap()
                                .is_none()
                        );
                        assert!(
                            ui::block_on(store.storage().get_doc_updates(&id))
                                .unwrap()
                                .is_empty()
                        );
                        inserted.blob.key
                    })
                })
                .unwrap();
            pump(&platform, || {
                app.update(|cx| {
                    view.update(cx, |v, _, _| match v.take_workspace_bridge(1_300) {
                        Some(Ok(_)) => true,
                        Some(Err(error)) => {
                            assert_eq!(
                                error.to_string(),
                                "store error: workspace sync is in progress"
                            );
                            false
                        }
                        None => panic!("the bridge must stay mounted when busy"),
                    })
                })
                .unwrap()
            });
            assert_eq!(store.get_blob(&key).await.unwrap().unwrap().data, file);
            store.close().await;
            (id, media_id.to_string(), key)
        };

        // Restart and connect. No page view opens the page.
        let store = Arc::new(
            SqliteWorkspaceStore::open(&dir, "workspace", SERVER, "ws-mobile-rust")
                .await
                .unwrap(),
        );
        assert_eq!(store.get_blob(&key).await.unwrap().unwrap().data, file);
        let session = store
            .load_workspace_session("alice", 42, HostKind::Native, SERVER, WS_URL, 2_000)
            .await
            .unwrap();
        let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
            HostKind::Native,
            "mobile",
        )));
        let host = SqliteSyncHost::new(
            store.clone(),
            transport,
            WS_URL.into(),
            tokio::runtime::Handle::current(),
        );
        let poll_missing = AsyncGate::new();
        let poll_covered = AsyncGate::new();
        let ctrl = Arc::new(Mutex::new(PendingController {
            populate_target_doc_updates: true,
            drive_target_queue: VecDeque::from([
                (poll_missing.clone(), vec![cold_id.clone()]),
                (poll_covered.clone(), Vec::new()),
            ]),
            blob_upload_error: upload_fails.then_some(RemoteError::QuotaExceeded),
            ..Default::default()
        }));
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
            user_id: "alice".into(),
        };
        state.register_signed_in_account(scope, "alice@example.com", "Cloud", 0.0);
        state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);
        let (platform, app, view, click_el) = spawn_test_shell(state, Some(ctrl.clone()));
        let bridge = MobileWorkspaceBridge::new(session);
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                v.connect_workspace(bridge, host, 2_000, |_| {}, cx)
                    .unwrap();
                // The shell lists the page but holds none of its bytes, and the session never
                // loaded it.
                let ws = v.state.active_workspace();
                assert!(!ws.doc_crdt_updates().contains_key(&cold_id));
                let bridge = v.workspace_bridge().unwrap();
                assert!(!bridge.session().is_doc_loaded(&cold_id));
            })
        })
        .unwrap();
        let read = |f: &dyn Fn(&MobileShellView, &PendingController) -> bool| {
            app.update(|cx| view.update(cx, |v, _, _| f(v, &ctrl.lock().unwrap())))
                .unwrap()
        };

        click_el("mobile.sheet.enable_cloud.start_btn");
        if upload_fails {
            pump(&platform, || {
                !read(&|v, _| v.state.cloud.cloud_request_in_flight)
            });
            assert!(read(&|v, c| {
                let ws = v.state.active_workspace();
                v.state.cloud.enable_cloud_error.is_some()
                    && ws.summary.id == "ws-mobile-rust"
                    && !ws.summary.is_cloud
                    && v.state.cloud.local_write_fenced_ws_id.is_none()
                    && c.blob_uploads.is_empty()
            }));
        } else {
            pump(&platform, || {
                read(&|v, c| {
                    c.drive_target_queue.len() == 1 || !v.state.cloud.cloud_request_in_flight
                })
            });
            {
                let c = ctrl.lock().unwrap();
                assert_eq!(
                    c.blob_uploads.get(&key),
                    Some(&file),
                    "the target reads the file"
                );
                let page = target_page(&c, &cold_id);
                let title = page.root.as_ref().and_then(|r| match &r.content {
                    blocksuite_playground_doc::read::BlockContent::Page { title } => {
                        Some(title.plain.clone())
                    }
                    _ => None,
                });
                assert_eq!(title.as_deref(), Some("Cold page"));
                assert_eq!(media_source(&page, &media_id), Some(key.clone()));
            }

            // A target view without the unopened page keeps the workspace local.
            poll_missing.resolve(Ok(()));
            pump(&platform, || {
                read(&|v, c| {
                    c.drive_target_queue.is_empty() || !v.state.cloud.cloud_request_in_flight
                })
            });
            assert!(read(&|v, _| {
                v.state.active_workspace_id() == "ws-mobile-rust"
                    && v.state.is_workspace_write_fenced("ws-mobile-rust")
            }));

            poll_covered.resolve(Ok(()));
            pump(&platform, || {
                !read(&|v, _| v.state.cloud.cloud_request_in_flight)
            });
            assert!(read(&|v, _| {
                let ws = v.state.active_workspace();
                ws.summary.id == "ws-async-cloud"
                    && ws.summary.is_cloud
                    && v.state.cloud.local_write_fenced_ws_id.is_none()
            }));
        }
        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn busy_tick_keeps_the_workspace_mounted_and_switch_retry_saves_it() {
    use affine_client::{MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore};
    use affine_mobile::MobileWorkspaceBridge;

    const WORKSPACE: &str = "ws-mobile-rust";
    const SERVER: &str = "affine-cloud";
    const URL: &str = "https://app.affine.pro";
    const KEY: &str = "tick-detach-png";
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (store, mut session) = runtime.block_on(async {
        let store = Arc::new(
            SqliteWorkspaceStore::open_in_memory(WORKSPACE)
                .await
                .unwrap(),
        );
        let session = store
            .load_workspace_session("alice", 61, HostKind::Native, SERVER, URL, 1_000)
            .await
            .unwrap();
        (store, session)
    });
    session
        .bind_document_peer(Box::new(
            memory_peer::MemoryDocumentPeer::with_empty_server(),
        ))
        .unwrap();

    // Keep the worker queued so the test controls when it can write.
    let (release, wait) = std::sync::mpsc::channel();
    let worker = runtime.spawn_blocking(move || wait.recv().unwrap());
    let host = SqliteSyncHost::new(
        store.clone(),
        Arc::new(Mutex::new(MemoryHostBridge::new(
            HostKind::Native,
            "mobile",
        ))),
        URL.into(),
        runtime.handle().clone(),
    );
    let completed = Rc::new(std::cell::Cell::new(0));
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
    affine_mobile::show_session_workspace(&mut state, &session);
    let (platform, app, view, _) = spawn_test_shell(state, None);
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            let completed = completed.clone();
            v.connect_workspace(
                MobileWorkspaceBridge::new(session),
                host,
                1_100,
                move |result| {
                    result.unwrap();
                    completed.set(completed.get() + 1);
                },
                cx,
            )
            .unwrap();
            v.state
                .active_workspace_mut()
                .put_local_blob(KEY, "image/png", ONE_PIXEL_PNG.to_vec());
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();
    platform.advance_clock(Duration::from_secs(1));
    platform.run_until_parked();

    let select_other = || {
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                v.state.select_workspace(1, 1_300.0);
                cx.notify();
            })
        })
        .unwrap();
        platform.windows()[0].request_frame();
        platform.run_until_parked();
    };
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            let error = v
                .take_workspace_bridge(1_200)
                .unwrap()
                .err()
                .expect("the tick owns the bridge");
            assert_eq!(
                error.to_string(),
                "store error: workspace sync is in progress"
            );
        })
    })
    .unwrap();
    select_other();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(v.state.active_workspace_id(), WORKSPACE);
        })
    })
    .unwrap();
    assert!(runtime.block_on(store.get_blob(KEY)).unwrap().is_none());
    assert_eq!(completed.get(), 0);

    release.send(()).unwrap();
    runtime.block_on(worker).unwrap();
    pump(&platform, || completed.get() == 1);
    platform.advance_clock(Duration::from_secs(1));
    pump(&platform, || completed.get() == 2);
    select_other();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_ne!(v.state.active_workspace_id(), WORKSPACE);
            assert!(v.workspace_bridge().is_none());
        })
    })
    .unwrap();
    assert_eq!(
        runtime.block_on(store.get_blob(KEY)).unwrap().unwrap().data,
        ONE_PIXEL_PNG
    );
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn disconnect_waits_for_peer_update_projection() {
    verify_peer_projection_before_detach(false);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn workspace_switch_waits_for_peer_update_projection() {
    verify_peer_projection_before_detach(true);
}

#[cfg(not(target_family = "wasm"))]
fn verify_peer_projection_before_detach(switch_workspace: bool) {
    use affine_client::{MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore};
    use affine_mobile::{MobileDocBlock, MobileWorkspaceBridge};
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    const WORKSPACE: &str = "ws-mobile-rust";
    const URL: &str = "https://app.affine.pro";
    const BLOCK: &str = "peer-paragraph";
    const TEXT: &str = "Paragraph from the peer";
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (store, mut session) = runtime.block_on(async {
        let store = Arc::new(
            SqliteWorkspaceStore::open_in_memory(WORKSPACE)
                .await
                .unwrap(),
        );
        let session = store
            .load_workspace_session("alice", 61, HostKind::Native, "affine-cloud", URL, 1_000)
            .await
            .unwrap();
        (store, session)
    });
    let peer = memory_peer::MemoryDocumentPeer::default();
    session.bind_document_peer(Box::new(peer.clone())).unwrap();

    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
    let other = state.workspace_store[1].scope.workspace_id.clone();
    let mut bridge = MobileWorkspaceBridge::new(session);
    affine_mobile::show_session_workspace(&mut state, bridge.session());
    bridge.sync_into_state(&mut state, 1_000);
    let (doc, _) = bridge
        .create_and_open_document(&mut state, "Shared", None, 1_010)
        .unwrap();
    let doc_id = doc.id.as_str().to_owned();
    let mut replica = PageDocSession::new(&doc_id, 62).unwrap();
    replica
        .apply_remote_update_v1(&state.active_workspace().doc_crdt_updates()[&doc_id])
        .unwrap();
    let base = replica.encode_state_vector_v1().unwrap();
    let page = replica.read_page_snapshot().unwrap();
    let note = page
        .root
        .as_ref()
        .unwrap()
        .walk()
        .find(|node| node.is_page_visible_note())
        .unwrap();
    replica
        .add_block(
            BLOCK,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: TEXT.into(),
            },
            Some(&note.id),
            None,
            1_020,
        )
        .unwrap();
    let updated = PeerSyncEvent::Updated {
        address: bridge.session().doc_address(&doc_id).unwrap(),
        updates_v1: vec![replica.encode_diff_v1(&base).unwrap()],
        timestamp_ms: 1_020,
    };
    peer.set_event(updated.clone());

    let host = SqliteSyncHost::new(
        store,
        Arc::new(Mutex::new(MemoryHostBridge::new(
            HostKind::Native,
            "mobile",
        ))),
        URL.into(),
        runtime.handle().clone(),
    );
    let (platform, app, view, _) = spawn_test_shell(state, None);
    let completed = Rc::new(RefCell::new(Vec::new()));
    app.update(|cx| {
        view.update(cx, |shell, _, cx| {
            let completed = completed.clone();
            shell
                .connect_workspace(
                    bridge,
                    host,
                    1_100,
                    move |result| {
                        completed.borrow_mut().push(result.unwrap());
                    },
                    cx,
                )
                .unwrap();
        })
    })
    .unwrap();
    platform.run_until_parked();

    // Queue the tick ahead of a barrier on the only blocking worker. Leave the UI
    // scheduler paused while the worker applies the update and reaches the barrier.
    let (release, wait) = std::sync::mpsc::channel();
    let blocker = runtime.spawn_blocking(move || wait.recv());
    platform.advance_clock(Duration::from_secs(1));
    platform.run_until_parked();
    let barrier = runtime.spawn_blocking(|| {});
    release.send(()).unwrap();
    runtime.block_on(blocker).unwrap().unwrap();
    runtime.block_on(barrier).unwrap();

    let projected = |shell: &MobileShellView| {
        shell.state.workspace_store[0].doc(&doc_id).unwrap().blocks.iter().any(|block|
            matches!(block, MobileDocBlock::Paragraph { id, text } if id == BLOCK && text == TEXT)
        )
    };
    let detach = |after_projection: bool| {
        app.update(|cx| {
            view.update(cx, |shell, _, cx| {
                if switch_workspace {
                    shell.state.open_sheet(MobileSheet::WorkspaceSelector, 0.0);
                    let switched = shell.perform_a11y_action(
                        &format!("mobile.sheet.ws.{other}"),
                        MobileA11yAction::Activate,
                        cx,
                    );
                    assert_eq!(
                        switched, after_projection,
                        "workspace switch must wait for projection"
                    );
                } else {
                    let result = shell.disconnect_workspace(2_200);
                    if after_projection {
                        result.unwrap();
                    } else {
                        assert_eq!(
                            result
                                .expect_err("disconnect must wait for projection")
                                .to_string(),
                            "store error: workspace sync is in progress"
                        );
                    }
                }
            })
        })
        .unwrap();
    };

    app.update(|cx| {
        view.update(cx, |shell, _, _| {
            let bridge = shell.workspace_bridge().unwrap();
            assert!(
                bridge
                    .session()
                    .doc_snapshot(&doc_id)
                    .unwrap()
                    .block(BLOCK)
                    .is_some()
            );
            assert!(!projected(shell));
            assert!(completed.borrow().is_empty());
        })
    })
    .unwrap();
    detach(false);
    app.update(|cx| {
        view.update(cx, |shell, _, _| {
            assert_eq!(shell.state.active_workspace_id(), WORKSPACE);
            assert!(shell.workspace_bridge().is_some());
        })
    })
    .unwrap();

    platform.run_until_parked();
    assert_eq!(*completed.borrow(), [vec![updated]]);
    app.update(|cx| view.update(cx, |shell, _, _| assert!(projected(shell))))
        .unwrap();
    detach(true);
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |shell, _, _| {
            assert!(projected(shell));
            assert!(shell.workspace_bridge().is_none());
            if switch_workspace {
                assert_eq!(shell.state.active_workspace_id(), other);
            }
        })
    })
    .unwrap();
    assert_eq!(completed.borrow().len(), 1);
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn take_bridge_writes_while_transport_is_held() {
    use affine_client::{MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore};
    use affine_mobile::MobileWorkspaceBridge;

    const WORKSPACE: &str = "ws-mobile-rust";
    const URL: &str = "https://app.affine.pro";
    const KEY: &str = "detach-png";
    let store = Arc::new(
        SqliteWorkspaceStore::open_in_memory(WORKSPACE)
            .await
            .unwrap(),
    );
    let mut session = store
        .load_workspace_session("alice", 61, HostKind::Native, "affine-cloud", URL, 1_000)
        .await
        .unwrap();
    session
        .bind_document_peer(Box::new(
            memory_peer::MemoryDocumentPeer::with_empty_server(),
        ))
        .unwrap();
    let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
        HostKind::Native,
        "mobile",
    )));
    let host = SqliteSyncHost::new(
        store.clone(),
        transport.clone(),
        URL.into(),
        tokio::runtime::Handle::current(),
    );
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
    affine_mobile::show_session_workspace(&mut state, &session);
    let (_, app, view, _) = spawn_test_shell(state, None);
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            v.connect_workspace(MobileWorkspaceBridge::new(session), host, 1_100, |_| {}, cx)
                .unwrap();
            v.state
                .active_workspace_mut()
                .put_local_blob(KEY, "image/png", ONE_PIXEL_PNG.to_vec());
        })
    })
    .unwrap();

    let (held, ready) = std::sync::mpsc::sync_channel(0);
    let (release, wait) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _guard = transport.lock().unwrap();
        held.send(()).unwrap();
        // Fail the test, rather than hang it, if a change makes the save need this mutex.
        wait.recv_timeout(Duration::from_secs(5))
    });
    ready.recv().unwrap();
    let start = ui::clock_now();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            v.take_workspace_bridge(1_200).unwrap().unwrap();
        })
    })
    .unwrap();
    let elapsed = start.elapsed();
    release
        .send(())
        .expect("the store write must finish before the transport is released");
    worker.join().unwrap().unwrap();
    eprintln!(
        "detached under transport contention in {:.3} ms",
        elapsed.as_secs_f64() * 1_000.0
    );
    assert_eq!(
        store.get_blob(KEY).await.unwrap().unwrap().data,
        ONE_PIXEL_PNG
    );
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_returns_a_blob_write_error_and_keeps_the_blob_for_retry() {
    use affine_client::{MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore};
    use affine_mobile::MobileWorkspaceBridge;

    const SERVER: &str = "affine-cloud";
    const WS_URL: &str = "https://app.affine.pro";
    const WORKSPACE: &str = "ws-mobile-rust";
    let dir = std::env::temp_dir().join(format!(
        "mobile-detach-write-failure-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Arc::new(
        SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WORKSPACE)
            .await
            .unwrap(),
    );
    let mut session = store
        .load_workspace_session("alice", 61, HostKind::Native, SERVER, WS_URL, 1_000)
        .await
        .unwrap();
    session
        .bind_document_peer(Box::new(
            memory_peer::MemoryDocumentPeer::with_empty_server(),
        ))
        .unwrap();
    let host = SqliteSyncHost::new(
        store.clone(),
        Arc::new(Mutex::new(MemoryHostBridge::new(
            HostKind::Native,
            "mobile",
        ))),
        WS_URL.into(),
        tokio::runtime::Handle::current(),
    );
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
    affine_mobile::show_session_workspace(&mut state, &session);
    state.open_document("doc-arch", 1.0);
    let (platform, app, view, _) = spawn_test_shell(state, None);
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            v.connect_workspace(MobileWorkspaceBridge::new(session), host, 1_100, |_| {}, cx)
                .unwrap();
            cx.notify();
        })
    })
    .unwrap();
    platform.windows()[0].request_frame();
    platform.run_until_parked();

    const KEY: &str = "retry-image";
    let write_lock = store
        .storage()
        .acquire_immediate_write_lock()
        .await
        .unwrap();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            v.state
                .active_workspace_mut()
                .put_local_blob(KEY, "image/png", ONE_PIXEL_PNG.to_vec());
        })
    })
    .unwrap();
    // The shown page starts a load and a sync tick, and a detach is refused until both end.
    let error = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            platform.run_until_parked();
            let error = app
                .update(|cx| {
                    view.update(cx, |v, _, _| {
                        let error = v.disconnect_workspace(1_300).unwrap_err().to_string();
                        assert!(v.workspace_bridge().is_some());
                        error
                    })
                })
                .unwrap();
            if !error.contains("workspace sync is in progress") {
                break error;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the page load and its sync tick must end");
    assert!(error.contains("database is locked"), "{error}");
    assert!(store.get_blob(KEY).await.unwrap().is_none());
    write_lock.release().await.unwrap();

    app.update(|cx| {
        view.update(cx, |v, _, _| {
            // The retry must write the bytes still held by the bridge.
            v.state
                .active_workspace_mut()
                .put_local_blob(KEY, "image/png", Vec::new());
            v.disconnect_workspace(1_400).unwrap();
            v.disconnect_workspace(1_500).unwrap();
            assert!(v.take_workspace_bridge(1_600).is_none());
        })
    })
    .unwrap();
    store.close().await;
    let reopened = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WORKSPACE)
        .await
        .unwrap();
    assert_eq!(
        reopened.get_blob(KEY).await.unwrap().unwrap().data,
        ONE_PIXEL_PNG
    );
    reopened.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enable_cloud_keeps_reading_the_store_after_a_switch_and_copies_imported_media() {
    use affine_client::{
        HostKind, MemoryHostBridge, PickedMediaInput, SqliteSyncHost, SqliteWorkspaceStore,
    };
    use affine_mobile::MobileWorkspaceBridge;
    const SERVER: &str = "local";
    const WS_URL: &str = "https://app.affine.pro";
    let png = ONE_PIXEL_PNG.to_vec();
    let dir =
        std::env::temp_dir().join(format!("mobile-enable-cloud-media-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let open_host = |store: &Arc<SqliteWorkspaceStore>| {
        let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
            HostKind::Native,
            "mobile",
        )));
        SqliteSyncHost::new(
            store.clone(),
            transport,
            WS_URL.into(),
            tokio::runtime::Handle::current(),
        )
    };
    let open_session = |store: Arc<SqliteWorkspaceStore>, client: u64| async move {
        let session = store
            .load_workspace_session("alice", client, HostKind::Native, SERVER, WS_URL, 2_000)
            .await
            .unwrap();
        MobileWorkspaceBridge::new(session)
    };

    // Import a PNG into a stored page through the shell and close it.
    let (doc_id, key) = {
        let store = Arc::new(
            SqliteWorkspaceStore::open(&dir, "workspace", SERVER, "ws-mobile-rust")
                .await
                .unwrap(),
        );
        let mut bridge = open_session(store.clone(), 51).await;
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
        bridge.sync_into_state(&mut state, 2_000);
        let doc_id = bridge
            .create_and_open_document_in_folder(&mut state, "Media page", None, None, 2_001)
            .unwrap()
            .id
            .as_str()
            .to_string();
        let (platform, app, view, _) = spawn_test_shell(state, None);
        let host = open_host(&store);
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                v.connect_workspace(bridge, host, 2_010, |_| {}, cx)
                    .unwrap();
                v.state.open_document(&doc_id, 2_020.0);
                cx.notify();
            })
        })
        .unwrap();
        platform.windows()[0].request_frame();
        platform.run_until_parked();
        let key = app
            .update(|cx| {
                view.update(cx, |v, _, cx| {
                    let input = PickedMediaInput {
                        filename: "one-pixel.png".into(),
                        mime_type: "image/png".into(),
                        bytes: png.clone(),
                        dimensions: Some((1, 1)),
                        caption: "single pixel".into(),
                    };
                    let inserted = v.ingest_media_into_active_page(&input, "img-1", 2_100, cx);
                    inserted.expect("media import").blob.key
                })
            })
            .unwrap();
        // The write runs on the Tokio runtime. Its end wakes the UI task, which unparks this
        // thread. See `pump`.
        loop {
            platform.run_until_parked();
            if store.storage().get_blob(&key).await.unwrap().is_some() {
                break;
            }
            std::thread::park();
        }
        pump(&platform, || {
            app.update(|cx| {
                view.update(cx, |v, _, _| match v.disconnect_workspace(2_200) {
                    Ok(()) => true,
                    Err(error) => {
                        assert_eq!(
                            error.to_string(),
                            "store error: workspace sync is in progress"
                        );
                        false
                    }
                })
            })
            .unwrap()
        });
        store.close().await;
        (doc_id, key)
    };

    // Reopen, keep the page closed, and move to the cloud. A switch to another workspace
    // during the create request detaches this one; without a store, the move fails.
    for held in [true, false] {
        let store = Arc::new(
            SqliteWorkspaceStore::open(&dir, "workspace", SERVER, "ws-mobile-rust")
                .await
                .unwrap(),
        );
        let bridge = open_session(store.clone(), 52).await;
        let create_ws_gate = AsyncGate::new();
        let ctrl = Arc::new(Mutex::new(PendingController {
            populate_target_doc_updates: true,
            create_ws_gate: Some(create_ws_gate.clone()),
            ..Default::default()
        }));
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
            user_id: "alice".into(),
        };
        let other_idx = state.workspace_store.len();
        state.workspace_store.push(WorkspaceData::empty(
            Scope::new(LOCAL_USER_ID, "", "ws-local-other"),
            WorkspaceSummary {
                id: "ws-local-other".into(),
                name: "Workspace B".into(),
                doc_count: 0,
                is_cloud: false,
            },
            Locale::En,
        ));
        state.register_signed_in_account(scope, "alice@example.com", "Cloud", 0.0);
        let (platform, app, view, _) = spawn_test_shell(state, Some(ctrl.clone()));
        let host = open_host(&store);
        let win = platform.windows().into_iter().next().unwrap();
        let switch_to_b = || {
            app.update(|cx| {
                view.update(cx, |v, _, cx| {
                    v.state.select_workspace(other_idx, 3_000.0);
                    cx.notify();
                })
            })
            .unwrap();
            win.request_frame();
            platform.run_until_parked();
        };
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                v.connect_workspace(bridge, host, 2_000, |_| {}, cx)
                    .unwrap();
                assert!(
                    !v.state
                        .active_workspace()
                        .doc_crdt_updates()
                        .contains_key(&doc_id)
                );
            })
        })
        .unwrap();
        if !held {
            switch_to_b();
        }
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                v.state
                    .start_enable_cloud_for_workspace("ws-mobile-rust", None, 3_100.0);
                assert!(v.perform_a11y_action(
                    "mobile.sheet.enable_cloud.start_btn",
                    MobileA11yAction::Activate,
                    cx,
                ));
            })
        })
        .unwrap();
        let read = |f: &dyn Fn(&MobileShellView, &PendingController) -> bool| {
            app.update(|cx| view.update(cx, |v, _, _| f(v, &ctrl.lock().unwrap())))
                .unwrap()
        };
        pump(&platform, || {
            read(&|v, c| c.create_calls == 1 || !v.state.cloud.cloud_request_in_flight)
        });
        if held {
            app.update(|cx| {
                view.update(cx, |v, _, _| {
                    let error = v.take_workspace_bridge(2_900).unwrap().err().unwrap();
                    assert_eq!(
                        error.to_string(),
                        "store error: workspace sync is in progress"
                    );
                })
            })
            .unwrap();
            switch_to_b();
            assert!(read(&|v, _| {
                v.state.active_workspace_id() == "ws-local-other" && v.workspace_bridge().is_none()
            }));
        }
        create_ws_gate.resolve(Ok(RemoteWorkspace {
            id: "ws-async-cloud".into(),
            name: "AFFiNE Core".into(),
            read_only: false,
        }));
        pump(&platform, || {
            !read(&|v, _| v.state.cloud.cloud_request_in_flight)
        });
        app.update(|cx| {
            view.update(cx, |v, _, _| {
                let c = ctrl.lock().unwrap();
                assert_eq!(v.state.active_workspace_id(), "ws-local-other");
                let migrated = v
                    .state
                    .workspace_store
                    .iter()
                    .any(|w| w.summary.id == "ws-async-cloud" && w.summary.is_cloud);
                if held {
                    assert!(migrated, "{:?}", v.state.cloud.enable_cloud_error);
                    assert_eq!(
                        c.blob_uploads.get(&key),
                        Some(&png),
                        "the target reads the PNG"
                    );
                    let page = target_page(&c, &doc_id);
                    assert_eq!(media_source(&page, "img-1"), Some(key.clone()));
                } else {
                    assert!(!migrated);
                    assert!(c.blob_uploads.is_empty());
                    let error = v.state.cloud.enable_cloud_error.clone().unwrap_or_default();
                    assert!(error.contains("Cannot read the storage"), "{error}");
                }
            })
        })
        .unwrap();
        store.close().await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn enable_cloud_stops_for_a_missing_file_of_a_page_whatever_its_id() {
    use affine_client::{PickedMediaInput, ingest_media_into_doc_session};
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
    for (doc_id, bytes) in [
        ("price-sheet", b"sheet one".to_vec()),
        ("price$sheet", b"sheet two".to_vec()),
    ] {
        // A page with an attachment whose bytes no part of the device keeps.
        let mut page = PageDocSession::new(doc_id, 880).unwrap();
        page.add_block(
            "page-root",
            BlockSpec::Page {
                title: "Prices".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note-root",
            BlockSpec::Note { xywh: None },
            Some("page-root"),
            None,
            2,
        )
        .unwrap();
        let input = PickedMediaInput {
            filename: "prices.pdf".into(),
            mime_type: "application/pdf".into(),
            bytes,
            dimensions: None,
            caption: String::new(),
        };
        let key = ingest_media_into_doc_session(&mut page, &input, "note-root", None, "file-1", 3)
            .unwrap()
            .blob
            .key;
        let update = page.encode_update_v1().unwrap();

        let ctrl = Arc::new(Mutex::new(PendingController {
            populate_target_doc_updates: true,
            ..Default::default()
        }));
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
            user_id: "alice".into(),
        };
        let ws = state.active_workspace_mut();
        ws.docs_mut().push(affine_mobile::MobileDocRecord {
            id: doc_id.into(),
            title: "Prices".into(),
            body_preview: String::new(),
            tags: Vec::new(),
            updated_date_ms: Some(1_764_320_100_000),
            updated_at_ms: 1_764_320_100_000,
            is_favorite: false,
            trashed: false,
            journal_date: None,
            primary_mode: affine_mobile::state::DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        });
        ws.set_doc_crdt_update(doc_id, update);
        state.register_signed_in_account(scope, "alice@example.com", "Cloud", 0.0);
        state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);
        let (platform, app, view, click_el) = spawn_test_shell(state, Some(ctrl.clone()));
        click_el("mobile.sheet.enable_cloud.start_btn");
        platform.run_until_parked();
        app.update(|cx| {
            view.update(cx, |v, _, _| {
                let ws = v.state.active_workspace();
                assert_eq!(ws.summary.id, "ws-mobile-rust", "{doc_id}");
                assert!(!ws.summary.is_cloud);
                assert!(ctrl.lock().unwrap().blob_uploads.is_empty());
                let error = v.state.cloud.enable_cloud_error.clone().unwrap_or_default();
                assert!(error.contains(&key), "{doc_id}: {error}");
            })
        })
        .unwrap();
    }
}

#[test]
fn oauth_probe_captcha_required_applies_to_subsequent_email_sign_in() {
    for cancel_in_flight in [false, true] {
        let probe_gate = AsyncGate::new();
        let ctrl = Arc::new(Mutex::new(PendingController {
            enable_probe_port: true,
            probe_gate: Some(probe_gate.clone()),
            ..Default::default()
        }));
        let mut initial_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
        initial_state.open_sign_in_sheet(None, None, None, 10.0);

        let (platform, app, view, click_el) = spawn_test_shell(initial_state, Some(ctrl.clone()));
        click_el("mobile.sheet.sign_in.oauth.google");

        if cancel_in_flight {
            // Reopen the sign-in sheet while the OAuth probe is still in flight so `is_current`
            // becomes false, leaving `sign_in_flow` with `captcha_required = false`.
            app.update(|cx| {
                view.update(cx, |v, _, _| {
                    v.state.open_sign_in_sheet(None, None, None, 20.0);
                })
            })
            .unwrap();
        }

        probe_gate.resolve(Ok(ServerProbe {
            name: "AFFiNE Cloud".into(),
            version: "0.28.0".into(),
            captcha_required: true,
            capabilities: None,
            oauth_providers: None,
            config: Some(serde_json::json!({ "version": "0.28.0" })),
        }));
        platform.run_until_parked();

        app.update(|cx| {
            view.update(cx, |v, _, _| {
                assert_eq!(ctrl.lock().unwrap().probe_calls, 1);
                v.state.cloud.email_field.set("alice@example.com");
            })
        })
        .unwrap();

        click_el("mobile.sheet.sign_in.continue_btn");
        platform.run_until_parked();

        app.update(|cx| {
            view.update(cx, |v, _, _| {
                assert!(
                    matches!(
                        v.state.cloud.sign_in_step(),
                        Some(SignInStep::SolvingCaptcha { .. })
                    ),
                    "cancel_in_flight={cancel_in_flight}: expected SolvingCaptcha, got {:?}",
                    v.state.cloud.sign_in_step()
                );
                assert_eq!(
                    v.state.cloud.sign_in_focused_field,
                    affine_mobile::state::SignInField::Captcha
                );
            })
        })
        .unwrap();
    }
}

#[test]
fn set_platform_and_channel_invalidates_server_versions_and_sign_in_session() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
    state
        .cloud
        .set_platform_and_channel(PlatformKind::Android, MobileReleaseChannel::Stable);
    state
        .cloud
        .record_server_version(DEFAULT_CLOUD_SERVER_ID, "0.28.0".to_string());
    state
        .cloud
        .registry
        .add_self_hosted_server(
            "team",
            "https://team.example.com",
            Some(serde_json::json!({ "version": "0.28.0" })),
        )
        .unwrap();
    state
        .cloud
        .record_server_version("team", "0.28.0".to_string());

    state.open_sign_in_sheet(None, None, None, 10.0);
    assert!(state.cloud.sign_in_flow.is_some());
    state.cloud.sign_in_error = Some("stale error".to_string());

    state
        .cloud
        .set_platform_and_channel(PlatformKind::Android, MobileReleaseChannel::Canary);
    assert!(
        !state
            .cloud
            .server_versions
            .contains_key(DEFAULT_CLOUD_SERVER_ID)
    );
    assert_eq!(
        state.cloud.server_versions.get("team").map(String::as_str),
        Some("0.28.0")
    );
    assert!(state.cloud.sign_in_flow.is_none());
    assert!(state.cloud.sign_in_error.is_none());

    state
        .cloud
        .set_platform_and_channel(PlatformKind::Web, MobileReleaseChannel::Canary);
    assert!(!state.cloud.server_versions.contains_key("team"));

    // Verify in-flight sign-in request cannot write back after channel switch bumps session gen.
    let preflight_gate = AsyncGate::new();
    let ctrl = Arc::new(Mutex::new(PendingController {
        preflight_gate: Some(preflight_gate.clone()),
        ..Default::default()
    }));
    let mut in_flight_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
    in_flight_state
        .cloud
        .set_platform_and_channel(PlatformKind::Android, MobileReleaseChannel::Stable);
    in_flight_state
        .cloud
        .record_server_version(DEFAULT_CLOUD_SERVER_ID, "0.28.0".to_string());
    in_flight_state.open_sign_in_sheet(None, None, None, 10.0);
    in_flight_state.cloud.email_field.set("alice@example.com");

    let (platform, app, view, click_el) = spawn_test_shell(in_flight_state, Some(ctrl));
    click_el("mobile.sheet.sign_in.continue_btn");

    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.cloud_request_in_flight);
            v.state
                .cloud
                .set_platform_and_channel(PlatformKind::Android, MobileReleaseChannel::Canary);
            assert!(v.state.cloud.sign_in_flow.is_none());
        })
    })
    .unwrap();

    preflight_gate.resolve(Ok(LoginPreflight {
        attempt_id: "att-stale".into(),
        methods: vec![LoginMethod::VerificationCode],
    }));
    platform.run_until_parked();

    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert!(v.state.cloud.sign_in_flow.is_none());
        })
    })
    .unwrap();
}

#[test]
fn account_devices_current_badge_and_revoke_flows() {
    use affine_mobile::state::{PendingDeviceRevoke, is_current_device_session};

    assert_eq!(
        affine_i18n::Key::MobileShellDeviceCurrentLabel.t(Locale::En),
        "Current"
    );
    assert_eq!(
        affine_i18n::Key::MobileShellDevicesHeading.t(Locale::ZhHans),
        "设备"
    );
    assert_eq!(
        affine_i18n::Key::MobileShellDeviceCurrentLabel.t(Locale::ZhHans),
        "当前"
    );
    assert_eq!(
        affine_i18n::Key::MobileShellDeviceCurrentLabel.t(Locale::Ar),
        "الحالي"
    );

    #[derive(Default)]
    struct SharedDevicePortState {
        sessions: Vec<SessionInfo>,
        revoked: Vec<String>,
        vault: MemoryVault,
        fail_next_sign_out: bool,
    }

    struct LiveDevicePort(Arc<Mutex<SharedDevicePortState>>);

    impl SessionPort for LiveDevicePort {
        fn preflight<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, LoginPreflight> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn send_verification_code<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, String> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn send_magic_link<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<&'a str>,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, ()> {
            Box::pin(ready(Ok(())))
        }
        fn start_oauth<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: &'a str,
        ) -> RemoteFuture<'a, OAuthStart> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn exchange<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: LoginExchange,
        ) -> RemoteFuture<'a, SessionGrant> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn refresh<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: RefreshAttempt,
        ) -> RemoteFuture<'a, SessionGrant> {
            Box::pin(ready(Err(RemoteError::SessionExpired)))
        }
        fn sign_out<'a>(
            &'a mut self,
            _: &'a AccountScope,
            session_id: &'a str,
        ) -> RemoteFuture<'a, ()> {
            let mut st = self.0.lock().unwrap();
            if st.fail_next_sign_out {
                st.fail_next_sign_out = false;
                return Box::pin(ready(Err(RemoteError::TransientNetwork)));
            }
            st.revoked.push(session_id.to_string());
            st.sessions.retain(|s| s.id != session_id);
            Box::pin(ready(Ok(())))
        }
        fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            let mut st = self.0.lock().unwrap();
            st.sessions.clear();
            Box::pin(ready(Ok(())))
        }
        fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
            let list = self.0.lock().unwrap().sessions.clone();
            Box::pin(ready(Ok(list)))
        }
    }

    struct LiveVault(Arc<Mutex<SharedDevicePortState>>);

    impl CredentialVault for LiveVault {
        fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
            let keys = self
                .0
                .lock()
                .unwrap()
                .vault
                .records
                .keys()
                .cloned()
                .collect();
            Box::pin(ready(Ok(keys)))
        }
        fn load(&mut self, scope: &AccountScope) -> VaultFuture<'_, AccountCredentials> {
            let res = self
                .0
                .lock()
                .unwrap()
                .vault
                .records
                .get(scope)
                .cloned()
                .ok_or(VaultError::NotFound);
            Box::pin(ready(res))
        }
        fn compare_and_swap(
            &mut self,
            expected_generation: Option<u64>,
            next: AccountCredentials,
        ) -> VaultFuture<'_, ()> {
            let mut st = self.0.lock().unwrap();
            let current = st.vault.records.get(&next.scope).map(|r| r.generation);
            if current != expected_generation {
                return Box::pin(ready(Err(VaultError::GenerationConflict { current })));
            }
            st.vault.records.insert(next.scope.clone(), next);
            Box::pin(ready(Ok(())))
        }
        fn remove<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            expected_generation: u64,
        ) -> VaultFuture<'a, ()> {
            let mut st = self.0.lock().unwrap();
            let current = st.vault.records.get(scope).map(|r| r.generation);
            if current != Some(expected_generation) {
                return Box::pin(ready(Err(VaultError::GenerationConflict { current })));
            }
            st.vault.records.remove(scope);
            Box::pin(ready(Ok(())))
        }
    }

    struct LiveDeviceHost {
        port: LiveDevicePort,
        vault: LiveVault,
    }

    impl MobileCloudHost for LiveDeviceHost {
        fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
            Some(&mut self.port)
        }
        fn session_and_vault(
            &mut self,
        ) -> Option<(&mut dyn SessionPort, &mut dyn CredentialVault)> {
            Some((&mut self.port, &mut self.vault))
        }
    }

    struct ReadOnlySessionsHost;
    impl MobileCloudHost for ReadOnlySessionsHost {}

    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let scope = AccountScope {
        origin,
        user_id: "alice".to_string(),
    };
    let sessions = vec![
        SessionInfo {
            id: "sess-ios".into(),
            device_name: Some("iPhone 16 Pro".into()),
            expires_at_ms: Some(1_767_200_000_000),
            ..Default::default()
        },
        SessionInfo {
            id: "sess-ipad".into(),
            device_name: Some("iPad Air".into()),
            expires_at_ms: Some(1_767_225_600_000),
            ..Default::default()
        },
        SessionInfo {
            id: "sess-mac".into(),
            device_name: Some("MacBook Pro".into()),
            expires_at_ms: None,
            ..Default::default()
        },
    ];
    // Session ID match overrides `expires_at_ms == None` fallback.
    assert!(is_current_device_session(&sessions[0], Some("sess-ios")));
    assert!(!is_current_device_session(&sessions[2], Some("sess-ios")));
    assert!(!is_current_device_session(&sessions[0], None));
    assert!(is_current_device_session(&sessions[2], None));

    let shared = Arc::new(Mutex::new(SharedDevicePortState {
        sessions: sessions.clone(),
        revoked: Vec::new(),
        vault: MemoryVault::default(),
        fail_next_sign_out: false,
    }));
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    block_on(state.complete_sign_in_grant(
        &mut LiveVault(Arc::clone(&shared)),
        SessionGrant {
            scope: scope.clone(),
            session: sessions[0].clone(),
            credentials: SessionCredentials::Tokens {
                access_token: "tok".into(),
                refresh_token: "ref".into(),
                access_expires_at_ms: Some(1_900_000_000_000),
            },
        },
        0.0,
    ))
    .unwrap();
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Alice", 0.0);
    state.cloud.active_sessions.insert(scope.clone(), sessions);
    state.open_settings();
    state.open_sheet_from(
        MobileSheet::Account,
        Some("mobile.settings.row.account"),
        0.0,
    );
    state.settle_animations(500.0);

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let host_state = Arc::clone(&shared);
    let app = Rc::new(
        Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("fonts");
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(390.0), px(844.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    move |_, cx| {
                        cx.new(|cx| {
                            let mut view = MobileShellView::new(state, cx);
                            view.set_cloud_host(Box::new(LiveDeviceHost {
                                port: LiveDevicePort(Arc::clone(&host_state)),
                                vault: LiveVault(Arc::clone(&host_state)),
                            }));
                            view
                        })
                    },
                )
                .unwrap();
            *handle_out.borrow_mut() = Some(win);
        }),
    );
    let view = handle_cell.borrow_mut().take().unwrap();
    let win = platform.windows().into_iter().next().unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();
    win.request_frame();

    let activate = |node_id: &str| {
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                assert!(
                    v.perform_a11y_action(node_id, MobileA11yAction::Activate, cx),
                    "expected action for {node_id}"
                );
            })
        })
        .unwrap();
        platform.run_until_parked();
        win.request_frame();
    };

    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.device_revoke_supported);
            assert!(
                v.published_a11y_tree()
                    .nodes
                    .contains_key("mobile.sheet.account.devices_sign_out_all")
            );
        })
    })
    .unwrap();

    // Cancel flow keeps session intact.
    activate("mobile.sheet.account.device_sign_out.1");
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            let epoch = v.state.cloud.session_epoch_for(&scope);
            assert_eq!(
                v.state.cloud.pending_device_revoke,
                Some(PendingDeviceRevoke::single(
                    scope.clone(),
                    epoch,
                    "sess-ipad".into(),
                    "iPad Air".into(),
                    false,
                ))
            );
        })
    })
    .unwrap();
    activate("mobile.sheet.account.device_revoke_cancel");
    assert!(shared.lock().unwrap().revoked.is_empty());

    // Failed server revocation keeps the session row intact, surfaces an error, and allows retry.
    shared.lock().unwrap().fail_next_sign_out = true;
    activate("mobile.sheet.account.device_sign_out.1");
    activate("mobile.sheet.account.device_revoke_confirm");
    assert!(shared.lock().unwrap().revoked.is_empty());
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            let ids: Vec<_> = v.state.cloud.active_sessions[&scope]
                .iter()
                .map(|s| s.id.as_str())
                .collect();
            assert_eq!(ids, vec!["sess-ios", "sess-ipad", "sess-mac"]);
            assert!(v.state.cloud.sign_out_error.is_some());
        })
    })
    .unwrap();

    // Confirm revoking a remote device removes it via `SessionPort::sign_out` and clears error.
    activate("mobile.sheet.account.device_sign_out.1");
    activate("mobile.sheet.account.device_revoke_confirm");
    assert_eq!(shared.lock().unwrap().revoked, vec!["sess-ipad"]);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            let ids: Vec<_> = v.state.cloud.active_sessions[&scope]
                .iter()
                .map(|s| s.id.as_str())
                .collect();
            assert_eq!(ids, vec!["sess-ios", "sess-mac"]);
            assert!(v.state.cloud.sign_out_error.is_none());
        })
    })
    .unwrap();

    // Current device row also opens inline confirmation rather than immediately signing out.
    activate("mobile.sheet.account.device_sign_out.0");
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.accounts.contains_key(&scope));
            let epoch = v.state.cloud.session_epoch_for(&scope);
            assert_eq!(
                v.state.cloud.pending_device_revoke,
                Some(PendingDeviceRevoke::single(
                    scope.clone(),
                    epoch,
                    "sess-ios".into(),
                    "iPhone 16 Pro".into(),
                    true,
                ))
            );
        })
    })
    .unwrap();
    activate("mobile.sheet.account.device_revoke_confirm");
    assert_eq!(
        shared.lock().unwrap().revoked,
        vec!["sess-ipad", "sess-ios"]
    );
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.accounts.contains_key(&scope));
            assert_eq!(v.state.active_sheet, MobileSheet::None);
            v.set_cloud_host(Box::new(ReadOnlySessionsHost));
            assert!(!v.state.cloud.device_revoke_supported);
        })
    })
    .unwrap();
}

#[test]
fn device_revoke_pending_state_clears_across_sheet_account_signout_and_scope_mismatch() {
    use affine_mobile::state::PendingDeviceRevoke;

    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let scope_a = AccountScope {
        origin: origin.clone(),
        user_id: "alice".to_string(),
    };
    let scope_b = AccountScope {
        origin,
        user_id: "bob".to_string(),
    };
    let sessions_a = vec![
        SessionInfo {
            id: "sess-a1".into(),
            device_name: Some("iPhone 16".into()),
            expires_at_ms: None,
            ..Default::default()
        },
        SessionInfo {
            id: "sess-a2".into(),
            device_name: Some("iPad Pro".into()),
            expires_at_ms: Some(1_767_225_600_000),
            ..Default::default()
        },
    ];
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.cloud.device_revoke_supported = true;
    state.register_signed_in_account(scope_a.clone(), "alice@example.com", "Alice", 0.0);
    state
        .cloud
        .active_sessions
        .insert(scope_a.clone(), sessions_a.clone());
    state.open_settings();
    state.open_sheet_from(
        MobileSheet::Account,
        Some("mobile.settings.row.account"),
        10.0,
    );

    // Trigger -> close_sheet clears pending confirmation -> confirm is rejected with 0 changes.
    assert!(perform_a11y_action(
        &mut state,
        "mobile.sheet.account.device_sign_out.1",
        MobileA11yAction::Activate,
        20.0,
    ));
    assert!(state.cloud.pending_device_revoke.is_some());
    state.close_sheet(30.0);
    assert!(state.cloud.pending_device_revoke.is_none());
    state.open_sheet_from(
        MobileSheet::Account,
        Some("mobile.settings.row.account"),
        40.0,
    );
    assert!(!perform_a11y_action(
        &mut state,
        "mobile.sheet.account.device_revoke_confirm",
        MobileA11yAction::Activate,
        50.0,
    ));
    assert_eq!(state.cloud.active_sessions[&scope_a].len(), 2);

    // Bottom Sign Out clears pending confirmation through `request_sign_out`.
    assert!(perform_a11y_action(
        &mut state,
        "mobile.sheet.account.device_sign_out.1",
        MobileA11yAction::Activate,
        60.0,
    ));
    assert!(state.cloud.pending_device_revoke.is_some());
    state.request_sign_out(&scope_a, 1, 70.0);
    assert!(state.cloud.pending_device_revoke.is_none());
    state.close_sheet(80.0);
    state.open_sheet_from(
        MobileSheet::Account,
        Some("mobile.settings.row.account"),
        90.0,
    );

    // Cross-account scope mismatch hides confirmation bar and rejects confirm activation.
    let epoch_a = state.cloud.session_epoch_for(&scope_a);
    state.cloud.pending_device_revoke = Some(PendingDeviceRevoke::single(
        scope_b.clone(),
        epoch_a,
        "sess-a2".into(),
        "Bob Tablet".into(),
        false,
    ));
    assert!(state.cloud.pending_device_revoke_for(&scope_a).is_none());
    let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(
        !tree
            .nodes
            .contains_key("mobile.sheet.account.device_revoke_confirm")
    );
    assert!(!perform_a11y_action(
        &mut state,
        "mobile.sheet.account.device_revoke_confirm",
        MobileA11yAction::Activate,
        100.0,
    ));
    assert_eq!(state.cloud.active_sessions[&scope_a].len(), 2);

    // Missing session ID inside same account rejects confirm and hides prompt.
    state.cloud.pending_device_revoke = Some(PendingDeviceRevoke::single(
        scope_a.clone(),
        epoch_a,
        "sess-deleted".into(),
        "Gone".into(),
        false,
    ));
    assert!(state.cloud.pending_device_revoke_for(&scope_a).is_none());
    assert!(!perform_a11y_action(
        &mut state,
        "mobile.sheet.account.device_revoke_confirm",
        MobileA11yAction::Activate,
        110.0,
    ));

    // Switching active account via `complete_sign_in_grant` clears pending confirmation.
    assert!(perform_a11y_action(
        &mut state,
        "mobile.sheet.account.device_sign_out.1",
        MobileA11yAction::Activate,
        120.0,
    ));
    assert!(state.cloud.pending_device_revoke.is_some());
    let mut vault = MemoryVault::default();
    block_on(state.complete_sign_in_grant(
        &mut vault,
        SessionGrant {
            scope: scope_b.clone(),
            session: SessionInfo {
                id: "sess-b1".into(),
                device_name: Some("Pixel 9".into()),
                expires_at_ms: None,
                ..Default::default()
            },
            credentials: SessionCredentials::Tokens {
                access_token: "tok-b".into(),
                refresh_token: "ref-b".into(),
                access_expires_at_ms: Some(1_900_000_000_000),
            },
        },
        130.0,
    ))
    .unwrap();
    assert_eq!(state.cloud.active_account.as_ref(), Some(&scope_b));
    assert!(state.cloud.pending_device_revoke.is_none());

    // Account-level `revoke_access` clears pending confirmation for that scope.
    let epoch_b = state.cloud.session_epoch_for(&scope_b);
    state.cloud.pending_device_revoke = Some(PendingDeviceRevoke::single(
        scope_b.clone(),
        epoch_b,
        "sess-b1".into(),
        "Pixel 9".into(),
        true,
    ));
    state.revoke_access(&scope_b, None, 140.0);
    assert!(state.cloud.pending_device_revoke.is_none());

    // Sign-out cleanup via `request_sign_out(..., 0)` removes account workspaces and clears revoke state.
    state.cloud.pending_device_revoke = Some(PendingDeviceRevoke::single(
        scope_a.clone(),
        epoch_a,
        "sess-a2".into(),
        "iPad Pro".into(),
        false,
    ));
    state.request_sign_out(&scope_a, 0, 150.0);
    assert!(state.cloud.pending_device_revoke.is_none());
}

#[test]
fn stale_logged_out_or_sealed_device_revoke_callback_and_in_flight_a11y_guards() {
    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let scope = AccountScope {
        origin,
        user_id: "alice".to_string(),
    };
    let sessions = vec![
        SessionInfo {
            id: "sess-ios".into(),
            device_name: Some("iPhone 16 Pro".into()),
            expires_at_ms: None,
            ..Default::default()
        },
        SessionInfo {
            id: "sess-ipad".into(),
            device_name: Some("iPad Air".into()),
            expires_at_ms: Some(1_767_225_600_000),
            ..Default::default()
        },
    ];
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.cloud.device_revoke_supported = true;
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Alice", 0.0);
    state
        .cloud
        .active_sessions
        .insert(scope.clone(), sessions.clone());
    state.open_settings();
    state.open_sheet_from(
        MobileSheet::Account,
        Some("mobile.settings.row.account"),
        0.0,
    );

    // Visual top-to-bottom a11y order: device rows appear before bottom actions.
    assert!(perform_a11y_action(
        &mut state,
        "mobile.sheet.account.device_sign_out.1",
        MobileA11yAction::Activate,
        5.0,
    ));
    let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    let children = &tree.nodes["app.sheet.dialog"].children;
    let dev_pos = children
        .iter()
        .position(|id| id == "mobile.sheet.account.device_sign_out.1")
        .unwrap();
    let confirm_pos = children
        .iter()
        .position(|id| id == "mobile.sheet.account.device_revoke_confirm")
        .unwrap();
    let sign_out_pos = children
        .iter()
        .position(|id| id == "mobile.sheet.account.sign_out_btn")
        .unwrap();
    assert!(dev_pos < confirm_pos && confirm_pos < sign_out_pos);

    // In-flight request disables device buttons in a11y tree and rejects actions.
    let req_gen = state.cloud.begin_cloud_request().unwrap();
    let busy_tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(
        busy_tree.nodes["mobile.sheet.account.device_sign_out.0"]
            .state
            .disabled
    );
    assert!(
        busy_tree.nodes["mobile.sheet.account.device_revoke_cancel"]
            .state
            .disabled
    );
    assert!(
        busy_tree.nodes["mobile.sheet.account.device_revoke_confirm"]
            .state
            .disabled
    );
    assert!(!perform_a11y_action(
        &mut state,
        "mobile.sheet.account.device_revoke_confirm",
        MobileA11yAction::Activate,
        10.0,
    ));

    // Stale generation never updates sessions or leaks errors.
    state.cloud.bump_cloud_generation();
    assert!(!state.cloud.finish_device_revoke_result(
        &scope,
        "sess-ipad",
        req_gen,
        true,
        Some(vec![sessions[0].clone()]),
        Some("stale network failure".into()),
    ));
    assert_eq!(state.cloud.active_sessions[&scope].len(), 2);
    assert!(state.cloud.sign_out_error.is_none());

    // Sealed account callback is ignored without updating sessions or error.
    let gen2 = state.cloud.begin_cloud_request().unwrap();
    state.revoke_access(&scope, None, 20.0);
    assert!(!state.cloud.finish_device_revoke_result(
        &scope,
        "sess-ipad",
        gen2,
        false,
        None,
        Some("sealed failure".into()),
    ));
    assert_eq!(state.cloud.active_sessions[&scope].len(), 2);
    assert!(state.cloud.sign_out_error.is_none());

    // Signed-out account callback is also ignored cleanly.
    state.request_sign_out(&scope, 0, 30.0);
    let gen3 = state.cloud.begin_cloud_request().unwrap();
    assert!(!state.cloud.finish_device_revoke_result(
        &scope,
        "sess-ipad",
        gen3,
        true,
        Some(sessions),
        Some("signed out failure".into()),
    ));
    assert!(!state.cloud.active_sessions.contains_key(&scope));
    assert!(state.cloud.sign_out_error.is_none());
}

#[test]
fn device_revoke_failure_keeps_session_for_retry_and_no_host_refuses_remote_revoke() {
    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let scope = AccountScope {
        origin,
        user_id: "alice".to_string(),
    };
    let sessions = vec![
        SessionInfo {
            id: "sess-ios".into(),
            device_name: Some("iPhone 16 Pro".into()),
            expires_at_ms: None,
            ..Default::default()
        },
        SessionInfo {
            id: "sess-ipad".into(),
            device_name: Some("iPad Air".into()),
            expires_at_ms: Some(1_767_225_600_000),
            ..Default::default()
        },
    ];
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Alice", 0.0);
    state.cloud.device_revoke_supported = true;
    state
        .cloud
        .active_sessions
        .insert(scope.clone(), sessions.clone());
    state.open_settings();
    state.open_sheet_from(
        MobileSheet::Account,
        Some("mobile.settings.row.account"),
        0.0,
    );
    state.settle_animations(500.0);

    // Pure state a11y confirm cannot fake remote device revocation without a host port.
    assert!(perform_a11y_action(
        &mut state,
        "mobile.sheet.account.device_sign_out.1",
        MobileA11yAction::Activate,
        10.0,
    ));
    assert!(!perform_a11y_action(
        &mut state,
        "mobile.sheet.account.device_revoke_confirm",
        MobileA11yAction::Activate,
        10.0,
    ));
    assert_eq!(state.cloud.active_sessions[&scope].len(), 2);

    // Server revocation failure retains the target session and sets an error for retry.
    let gen1 = state.cloud.begin_cloud_request().unwrap();
    assert!(state.cloud.finish_device_revoke_result(
        &scope,
        "sess-ipad",
        gen1,
        false,
        None,
        Some("Network timeout".into()),
    ));
    let ids: Vec<_> = state.cloud.active_sessions[&scope]
        .iter()
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(ids, vec!["sess-ios", "sess-ipad"]);
    assert_eq!(
        state.cloud.sign_out_error.as_deref(),
        Some("Network timeout")
    );

    // Retrying and succeeding removes the target session and clears the previous error.
    let gen2 = state.cloud.begin_cloud_request().unwrap();
    assert!(state.cloud.finish_device_revoke_result(
        &scope,
        "sess-ipad",
        gen2,
        true,
        Some(vec![sessions[0].clone()]),
        None,
    ));
    let ids: Vec<_> = state.cloud.active_sessions[&scope]
        .iter()
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(ids, vec!["sess-ios"]);
    assert!(state.cloud.sign_out_error.is_none());
}
#[test]
fn device_revoke_success_with_refresh_failure_removes_session_and_clears_error() {
    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let scope = AccountScope {
        origin,
        user_id: "alice".to_string(),
    };
    let sessions = vec![
        SessionInfo {
            id: "sess-ios".into(),
            device_name: Some("iPhone 16 Pro".into()),
            expires_at_ms: None,
            ..Default::default()
        },
        SessionInfo {
            id: "sess-ipad".into(),
            device_name: Some("iPad Air".into()),
            expires_at_ms: Some(1_767_225_600_000),
            ..Default::default()
        },
    ];
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Alice", 0.0);
    state.cloud.active_sessions.insert(scope.clone(), sessions);
    state.cloud.sign_out_error = Some("Stale prior error".into());

    let req_gen = state.cloud.begin_cloud_request().unwrap();
    assert!(state.cloud.finish_device_revoke_result(
        &scope,
        "sess-ipad",
        req_gen,
        true,
        None,
        None,
    ));
    let ids: Vec<_> = state.cloud.active_sessions[&scope]
        .iter()
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(ids, vec!["sess-ios"]);
    assert!(state.cloud.sign_out_error.is_none());
}

#[test]
fn account_devices_revoke_all_guards_unsynced_changes_and_preserves_login_on_transient_failure() {
    #[derive(Default)]
    struct SharedRevokeAllState {
        sessions: Vec<SessionInfo>,
        revoke_all_calls: usize,
        fail_next_revoke_all: bool,
        fail_next_persist_copy: bool,
        persisted_copies: usize,
        vault: MemoryVault,
    }

    struct RevokeAllPort(Arc<Mutex<SharedRevokeAllState>>);
    impl SessionPort for RevokeAllPort {
        fn preflight<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, LoginPreflight> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn send_verification_code<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, String> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn send_magic_link<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<&'a str>,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, ()> {
            Box::pin(ready(Ok(())))
        }
        fn start_oauth<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: &'a str,
        ) -> RemoteFuture<'a, OAuthStart> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn exchange<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: LoginExchange,
        ) -> RemoteFuture<'a, SessionGrant> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn refresh<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: RefreshAttempt,
        ) -> RemoteFuture<'a, SessionGrant> {
            Box::pin(ready(Err(RemoteError::SessionExpired)))
        }
        fn sign_out<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
            Box::pin(ready(Ok(())))
        }
        fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            let mut st = self.0.lock().unwrap();
            st.revoke_all_calls += 1;
            if st.fail_next_revoke_all {
                st.fail_next_revoke_all = false;
                return Box::pin(ready(Err(RemoteError::TransientNetwork)));
            }
            st.sessions.clear();
            Box::pin(ready(Ok(())))
        }
        fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
            Box::pin(ready(Ok(self.0.lock().unwrap().sessions.clone())))
        }
    }

    struct RevokeAllVault(Arc<Mutex<SharedRevokeAllState>>);
    impl CredentialVault for RevokeAllVault {
        fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
            let keys = self
                .0
                .lock()
                .unwrap()
                .vault
                .records
                .keys()
                .cloned()
                .collect();
            Box::pin(ready(Ok(keys)))
        }
        fn load(&mut self, scope: &AccountScope) -> VaultFuture<'_, AccountCredentials> {
            let res = self
                .0
                .lock()
                .unwrap()
                .vault
                .records
                .get(scope)
                .cloned()
                .ok_or(VaultError::NotFound);
            Box::pin(ready(res))
        }
        fn compare_and_swap(
            &mut self,
            expected_generation: Option<u64>,
            next: AccountCredentials,
        ) -> VaultFuture<'_, ()> {
            let mut st = self.0.lock().unwrap();
            let current = st.vault.records.get(&next.scope).map(|r| r.generation);
            if current != expected_generation {
                return Box::pin(ready(Err(VaultError::GenerationConflict { current })));
            }
            st.vault.records.insert(next.scope.clone(), next);
            Box::pin(ready(Ok(())))
        }
        fn remove<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            expected_generation: u64,
        ) -> VaultFuture<'a, ()> {
            let mut st = self.0.lock().unwrap();
            let current = st.vault.records.get(scope).map(|r| r.generation);
            if current != Some(expected_generation) {
                return Box::pin(ready(Err(VaultError::GenerationConflict { current })));
            }
            st.vault.records.remove(scope);
            Box::pin(ready(Ok(())))
        }
    }

    struct RevokeAllHost {
        port: RevokeAllPort,
        vault: RevokeAllVault,
        shared: Arc<Mutex<SharedRevokeAllState>>,
    }
    impl MobileCloudHost for RevokeAllHost {
        fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
            Some(&mut self.port)
        }
        fn session_and_vault(
            &mut self,
        ) -> Option<(&mut dyn SessionPort, &mut dyn CredentialVault)> {
            Some((&mut self.port, &mut self.vault))
        }
        fn persist_local_copy<'a>(
            &'a mut self,
            _: &'a AccountScope,
            copies: &'a [WorkspaceData],
        ) -> affine_mobile::state::HostFuture<'a, Result<(), String>> {
            let mut st = self.shared.lock().unwrap();
            if st.fail_next_persist_copy {
                st.fail_next_persist_copy = false;
                return Box::pin(ready(Err("disk full".to_string())));
            }
            st.persisted_copies += copies.len();
            Box::pin(ready(Ok(())))
        }
    }

    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let scope = AccountScope {
        origin,
        user_id: "lin".to_string(),
    };
    let sessions = vec![
        SessionInfo {
            id: "sess-cur".into(),
            device_name: Some("iPhone 16 Pro".into()),
            platform: Some("ios".into()),
            app_version: Some("0.27.5".into()),
            last_seen_at_ms: Some(1_764_312_000_000),
            current: true,
            expires_at_ms: None,
        },
        SessionInfo {
            id: "sess-other".into(),
            device_name: None,
            platform: Some("android".into()),
            app_version: Some("0.27.5".into()),
            last_seen_at_ms: None,
            current: false,
            expires_at_ms: None,
        },
    ];
    let shared = Arc::new(Mutex::new(SharedRevokeAllState {
        sessions: sessions.clone(),
        fail_next_persist_copy: true,
        fail_next_revoke_all: true,
        ..Default::default()
    }));
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    block_on(state.complete_sign_in_grant(
        &mut RevokeAllVault(Arc::clone(&shared)),
        SessionGrant {
            scope: scope.clone(),
            session: sessions[0].clone(),
            credentials: SessionCredentials::Tokens {
                access_token: "tok".into(),
                refresh_token: "ref".into(),
                access_expires_at_ms: Some(1_900_000_000_000),
            },
        },
        0.0,
    ))
    .unwrap();
    state.register_signed_in_account(scope.clone(), "lin@example.com", "Cloud", 0.0);
    let mut cloud_ws = WorkspaceData::empty(
        Scope::new("lin", scope.origin.as_str(), "ws-cloud-1"),
        WorkspaceSummary {
            id: "ws-cloud-1".into(),
            name: "Cloud Notes".into(),
            doc_count: 1,
            is_cloud: true,
        },
        Locale::En,
    );
    cloud_ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 2 };
    state.workspace_store.push(cloud_ws);
    // Single session hides Sign out all devices.
    state
        .cloud
        .active_sessions
        .insert(scope.clone(), vec![sessions[0].clone()]);
    state.open_settings();
    state.open_sheet_from(
        MobileSheet::Account,
        Some("mobile.settings.row.account"),
        0.0,
    );
    state.settle_animations(500.0);

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let host_state = Arc::clone(&shared);
    let app = Rc::new(
        Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("fonts");
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(390.0), px(844.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    move |_, cx| {
                        cx.new(|cx| {
                            let mut view = MobileShellView::new(state, cx);
                            view.set_cloud_host(Box::new(RevokeAllHost {
                                port: RevokeAllPort(Arc::clone(&host_state)),
                                vault: RevokeAllVault(Arc::clone(&host_state)),
                                shared: Arc::clone(&host_state),
                            }));
                            view
                        })
                    },
                )
                .unwrap();
            *handle_out.borrow_mut() = Some(win);
        }),
    );
    let view = handle_cell.borrow_mut().take().unwrap();
    let win = platform.windows().into_iter().next().unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();
    win.request_frame();

    let activate = |node_id: &str| {
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                assert!(
                    v.perform_a11y_action(node_id, MobileA11yAction::Activate, cx),
                    "expected action for {node_id}"
                );
            })
        })
        .unwrap();
        platform.run_until_parked();
        win.request_frame();
    };

    // Single session hides Sign out all devices.
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            assert!(
                !v.published_a11y_tree()
                    .nodes
                    .contains_key("mobile.sheet.account.devices_sign_out_all")
            );
            v.state
                .cloud
                .active_sessions
                .insert(scope.clone(), sessions);
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();
    win.request_frame();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(
                v.published_a11y_tree()
                    .nodes
                    .contains_key("mobile.sheet.account.devices_sign_out_all")
            );
        })
    })
    .unwrap();

    // Confirming revoke-all with unsynced changes opens ConfirmSignOut with 0 remote RPCs.
    activate("mobile.sheet.account.devices_sign_out_all");
    activate("mobile.sheet.account.device_revoke_confirm");
    assert_eq!(shared.lock().unwrap().revoke_all_calls, 0);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(v.state.active_sheet, MobileSheet::ConfirmSignOut);
            assert_eq!(
                v.state.cloud.pending_sign_out_kind,
                affine_mobile::state::PendingSignOutKind::RevokeAllDevices
            );
            assert!(v.state.cloud.accounts.contains_key(&scope));
        })
    })
    .unwrap();

    // Local copy persistence failure aborts with 0 remote revoke-all RPCs and keeps account signed in.
    activate("mobile.sheet.sign_out.save_local_btn");
    assert_eq!(shared.lock().unwrap().revoke_all_calls, 0);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.accounts.contains_key(&scope));
            assert_eq!(v.state.cloud.sign_out_error.as_deref(), Some("disk full"));
            assert_eq!(
                v.state.cloud.pending_sign_out_kind,
                affine_mobile::state::PendingSignOutKind::RevokeAllDevices
            );
        })
    })
    .unwrap();

    // Next attempt saves local copy cleanly, then hits transient network failure on revoke-all:
    // keeps local login active and surfaces error.
    activate("mobile.sheet.sign_out.save_local_btn");
    assert_eq!(shared.lock().unwrap().revoke_all_calls, 1);
    assert_eq!(shared.lock().unwrap().persisted_copies, 1);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.accounts.contains_key(&scope));
            assert!(v.state.cloud.sign_out_error.is_some());
            assert_eq!(
                v.state.cloud.pending_sign_out_kind,
                affine_mobile::state::PendingSignOutKind::RevokeAllDevices
            );
        })
    })
    .unwrap();

    // Final retry succeeds: reuses already-persisted local copy (persisted_copies stays 1!),
    // revokes all devices, cleans up account_session_epochs, and signs out locally.
    activate("mobile.sheet.sign_out.save_local_btn");
    assert_eq!(shared.lock().unwrap().revoke_all_calls, 2);
    assert_eq!(shared.lock().unwrap().persisted_copies, 1);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.accounts.contains_key(&scope));
            assert!(!v.state.cloud.account_session_epochs.contains_key(&scope));
            assert_eq!(v.state.active_sheet, MobileSheet::None);
        })
    })
    .unwrap();
}

#[test]
fn mobile_wait_until_synced_session_expired_current_revoke_and_cleanup_retry() {
    use affine_mobile::state::PendingSignOutKind;

    #[derive(Default)]
    struct FailingCleanupState {
        sessions: Vec<SessionInfo>,
        vault: MemoryVault,
        sign_out_calls: usize,
        sign_out_err: Option<RemoteError>,
        revoke_all_calls: usize,
        revoke_all_err: Option<RemoteError>,
        fail_vault_remove: bool,
    }
    struct ScriptedRevokePort(Arc<Mutex<FailingCleanupState>>);
    impl SessionPort for ScriptedRevokePort {
        fn preflight<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, LoginPreflight> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn send_verification_code<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, String> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn send_magic_link<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<&'a str>,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, ()> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn start_oauth<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: &'a str,
        ) -> RemoteFuture<'a, OAuthStart> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn exchange<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: LoginExchange,
        ) -> RemoteFuture<'a, SessionGrant> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn refresh<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: RefreshAttempt,
        ) -> RemoteFuture<'a, SessionGrant> {
            Box::pin(ready(Err(RemoteError::TransientNetwork)))
        }
        fn sign_out<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
            let mut st = self.0.lock().unwrap();
            st.sign_out_calls += 1;
            let res = st.sign_out_err.clone().map_or(Ok(()), Err);
            Box::pin(ready(res))
        }
        fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            let mut st = self.0.lock().unwrap();
            st.revoke_all_calls += 1;
            let res = st.revoke_all_err.clone().map_or(Ok(()), Err);
            Box::pin(ready(res))
        }
        fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
            Box::pin(ready(Ok(self.0.lock().unwrap().sessions.clone())))
        }
    }
    struct FailingCleanupVault(Arc<Mutex<FailingCleanupState>>);
    impl CredentialVault for FailingCleanupVault {
        fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
            Box::pin(ready(Ok(self
                .0
                .lock()
                .unwrap()
                .vault
                .records
                .keys()
                .cloned()
                .collect())))
        }
        fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
            let res = self
                .0
                .lock()
                .unwrap()
                .vault
                .records
                .get(scope)
                .cloned()
                .ok_or(VaultError::NotFound);
            Box::pin(ready(res))
        }
        fn compare_and_swap(
            &mut self,
            expected: Option<u64>,
            next: AccountCredentials,
        ) -> VaultFuture<'_, ()> {
            let mut st = self.0.lock().unwrap();
            let current = st.vault.records.get(&next.scope).map(|r| r.generation);
            if current != expected {
                return Box::pin(ready(Err(VaultError::GenerationConflict { current })));
            }
            st.vault.records.insert(next.scope.clone(), next);
            Box::pin(ready(Ok(())))
        }
        fn remove<'a>(&'a mut self, scope: &'a AccountScope, expected: u64) -> VaultFuture<'a, ()> {
            let mut st = self.0.lock().unwrap();
            if st.fail_vault_remove {
                return Box::pin(ready(Err(VaultError::TemporarilyUnavailable)));
            }
            let current = st.vault.records.get(scope).map(|r| r.generation);
            if current != Some(expected) {
                return Box::pin(ready(Err(VaultError::GenerationConflict { current })));
            }
            st.vault.records.remove(scope);
            Box::pin(ready(Ok(())))
        }
    }
    struct SessionOnlyHost(ScriptedRevokePort);
    impl MobileCloudHost for SessionOnlyHost {
        fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
            Some(&mut self.0)
        }
    }
    struct FullHost {
        port: ScriptedRevokePort,
        vault: FailingCleanupVault,
    }
    impl MobileCloudHost for FullHost {
        fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
            Some(&mut self.port)
        }
        fn session_and_vault(
            &mut self,
        ) -> Option<(&mut dyn SessionPort, &mut dyn CredentialVault)> {
            Some((&mut self.port, &mut self.vault))
        }
    }

    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let scope = AccountScope {
        origin,
        user_id: "lin".into(),
    };
    let sessions = vec![
        SessionInfo {
            id: "sess-cur".into(),
            device_name: Some("iPhone 16 Pro".into()),
            platform: Some("ios".into()),
            app_version: Some("0.27.5".into()),
            current: true,
            ..Default::default()
        },
        SessionInfo {
            id: "sess-other".into(),
            device_name: None,
            platform: Some("android".into()),
            app_version: Some("0.27.5".into()),
            current: false,
            ..Default::default()
        },
    ];
    let shared = Arc::new(Mutex::new(FailingCleanupState {
        sessions: sessions.clone(),
        ..Default::default()
    }));
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    block_on(state.complete_sign_in_grant(
        &mut FailingCleanupVault(Arc::clone(&shared)),
        SessionGrant {
            scope: scope.clone(),
            session: sessions[0].clone(),
            credentials: SessionCredentials::Tokens {
                access_token: "tok".into(),
                refresh_token: "ref".into(),
                access_expires_at_ms: Some(1_900_000_000_000),
            },
        },
        0.0,
    ))
    .unwrap();
    state.register_signed_in_account(scope.clone(), "lin@example.com", "Cloud", 0.0);
    let mut cloud_ws = WorkspaceData::empty(
        Scope::new("lin", scope.origin.as_str(), "ws-cloud-r2"),
        WorkspaceSummary {
            id: "ws-cloud-r2".into(),
            name: "Cloud Notes".into(),
            doc_count: 1,
            is_cloud: true,
        },
        Locale::En,
    );
    cloud_ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 2 };
    state.workspace_store.push(cloud_ws);
    state
        .cloud
        .active_sessions
        .insert(scope.clone(), sessions.clone());
    state.open_settings();
    state.open_sheet_from(
        MobileSheet::Account,
        Some("mobile.settings.row.account"),
        0.0,
    );
    state.settle_animations(500.0);

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let host_state = Arc::clone(&shared);
    let app = Rc::new(
        Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("fonts");
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(390.0), px(844.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    move |_, cx| {
                        cx.new(|cx| {
                            let mut view = MobileShellView::new(state, cx);
                            view.set_cloud_host(Box::new(SessionOnlyHost(ScriptedRevokePort(
                                Arc::clone(&host_state),
                            ))));
                            view
                        })
                    },
                )
                .unwrap();
            *handle_out.borrow_mut() = Some(win);
        }),
    );
    let view = handle_cell.borrow_mut().take().unwrap();
    let win = platform.windows().into_iter().next().unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();
    win.request_frame();

    // 1. Session-only host without vault hides Sign out all devices (capability parity).
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            assert!(v.state.cloud.device_revoke_supported);
            assert!(!v.state.cloud.device_revoke_all_supported);
            assert!(
                !v.published_a11y_tree()
                    .nodes
                    .contains_key("mobile.sheet.account.devices_sign_out_all")
            );
            v.set_cloud_host(Box::new(FullHost {
                port: ScriptedRevokePort(Arc::clone(&shared)),
                vault: FailingCleanupVault(Arc::clone(&shared)),
            }));
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();
    win.request_frame();

    let activate = |node_id: &str| {
        app.update(|cx| {
            view.update(cx, |v, _, cx| {
                assert!(v.perform_a11y_action(node_id, MobileA11yAction::Activate, cx));
            })
        })
        .unwrap();
        platform.run_until_parked();
        win.request_frame();
    };

    // 2. WaitUntilSynced records real waiting state and auto-triggers revoke-all when pending hits 0.
    // Returning SessionExpired on that revoke-all MUST NOT sign out locally; it marks ReauthRequired.
    shared.lock().unwrap().revoke_all_err = Some(RemoteError::SessionExpired);
    activate("mobile.sheet.account.devices_sign_out_all");
    activate("mobile.sheet.account.device_revoke_confirm");
    activate("mobile.sheet.sign_out.wait_btn");
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            assert_eq!(v.state.active_sheet, MobileSheet::None);
            assert!(v.state.cloud.pending_wait_for_sync_sign_out.is_some());
            // Pending drops to 0 -> maybe_resume_waiting_sign_out auto-fires revoke_all_sessions.
            for ws in &mut v.state.workspace_store {
                if ws.summary.is_cloud {
                    ws.sync_status = WorkspaceSyncStatus::Synced;
                }
            }
            assert!(v.maybe_resume_waiting_sign_out(cx));
        })
    })
    .unwrap();
    platform.run_until_parked();
    assert_eq!(shared.lock().unwrap().revoke_all_calls, 1);
    assert!(shared.lock().unwrap().vault.records.contains_key(&scope));
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            assert_eq!(
                v.state.cloud.effective_access(&scope),
                AccountAccess::ReauthRequired
            );
            let msg = v.state.cloud.sign_out_error.as_deref().unwrap_or("");
            assert!(
                msg.contains("Other devices may still be signed in"),
                "{msg}"
            );
            // Re-authenticate to test current-device revoke remote error + vault cleanup retry.
            v.state.cloud.sign_out_error = None;
            block_on(v.state.complete_sign_in_grant(
                &mut FailingCleanupVault(Arc::clone(&shared)),
                SessionGrant {
                    scope: scope.clone(),
                    session: sessions[0].clone(),
                    credentials: SessionCredentials::Tokens {
                        access_token: "tok2".into(),
                        refresh_token: "ref2".into(),
                        access_expires_at_ms: Some(1_900_000_000_000),
                    },
                },
                100.0,
            ))
            .unwrap();
            v.state
                .register_signed_in_account(scope.clone(), "lin@example.com", "Cloud", 100.0);
            v.state
                .cloud
                .active_sessions
                .insert(scope.clone(), sessions.clone());
            v.state.open_sheet_from(
                MobileSheet::Account,
                Some("mobile.settings.row.account"),
                100.0,
            );
            v.state.settle_animations(600.0);
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();
    win.request_frame();

    // 3. Single-row revoke of CURRENT device preserves local login on remote TransientNetwork error.
    shared.lock().unwrap().sign_out_err = Some(RemoteError::TransientNetwork);
    activate("mobile.sheet.account.device_sign_out.0");
    activate("mobile.sheet.account.device_revoke_confirm");
    assert_eq!(shared.lock().unwrap().sign_out_calls, 1);
    assert!(shared.lock().unwrap().vault.records.contains_key(&scope));
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(
                v.state.cloud.effective_access(&scope),
                AccountAccess::Active
            );
            assert!(v.state.cloud.sign_out_error.is_some());
        })
    })
    .unwrap();

    // 4. Revoke-all remote Ok(()) + vault.remove failure -> marks ReauthRequired + keeps ConfirmSignOut
    // retryable, and retrying completes local cleanup with 0 extra remote RPCs.
    shared.lock().unwrap().revoke_all_err = None;
    shared.lock().unwrap().fail_vault_remove = true;
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            for ws in &mut v.state.workspace_store {
                if ws.summary.is_cloud {
                    ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 1 };
                }
            }
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();
    win.request_frame();
    activate("mobile.sheet.account.devices_sign_out_all");
    activate("mobile.sheet.account.device_revoke_confirm");
    activate("mobile.sheet.sign_out.discard_btn");
    assert_eq!(shared.lock().unwrap().revoke_all_calls, 2);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert_eq!(
                v.state.cloud.effective_access(&scope),
                AccountAccess::ReauthRequired
            );
            assert!(
                v.state
                    .cloud
                    .pending_revoke_all_cleanup
                    .contains_key(&scope)
            );
            assert_eq!(
                v.state.cloud.pending_sign_out_kind,
                PendingSignOutKind::RevokeAllDevices
            );
        })
    })
    .unwrap();
    shared.lock().unwrap().fail_vault_remove = false;
    activate("mobile.sheet.sign_out.discard_btn");
    assert_eq!(shared.lock().unwrap().revoke_all_calls, 2);
    assert!(!shared.lock().unwrap().vault.records.contains_key(&scope));
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.accounts.contains_key(&scope));
            assert!(!v.state.cloud.account_session_epochs.contains_key(&scope));
        })
    })
    .unwrap();

    // 5. A confirmed device revoke whose cleanup failed never stands in for a revoke of all
    // devices: that one asks the server, and a refusal never signs the account out. A retry of
    // the device revoke then finishes the cleanup without a request.
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            block_on(v.state.complete_sign_in_grant(
                &mut FailingCleanupVault(Arc::clone(&shared)),
                SessionGrant {
                    scope: scope.clone(),
                    session: sessions[0].clone(),
                    credentials: SessionCredentials::Tokens {
                        access_token: "tok3".into(),
                        refresh_token: "ref3".into(),
                        access_expires_at_ms: Some(1_900_000_000_000),
                    },
                },
                200.0,
            ))
            .unwrap();
            v.state
                .register_signed_in_account(scope.clone(), "lin@example.com", "Cloud", 200.0);
            v.state
                .cloud
                .active_sessions
                .insert(scope.clone(), sessions.clone());
            for ws in &mut v.state.workspace_store {
                if ws.summary.is_cloud {
                    ws.sync_status = WorkspaceSyncStatus::Synced;
                }
            }
            v.state.open_sheet_from(
                MobileSheet::Account,
                Some("mobile.settings.row.account"),
                200.0,
            );
            v.state.settle_animations(700.0);
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();
    win.request_frame();
    let (sign_outs, revoke_alls) = {
        let mut st = shared.lock().unwrap();
        st.sign_out_err = None;
        st.fail_vault_remove = true;
        (st.sign_out_calls, st.revoke_all_calls)
    };
    activate("mobile.sheet.account.device_sign_out.0");
    activate("mobile.sheet.account.device_revoke_confirm");
    assert_eq!(shared.lock().unwrap().sign_out_calls, sign_outs + 1);
    assert!(shared.lock().unwrap().vault.records.contains_key(&scope));
    {
        let mut st = shared.lock().unwrap();
        st.fail_vault_remove = false;
        st.revoke_all_err = Some(RemoteError::SessionExpired);
    }
    activate("mobile.sheet.account.devices_sign_out_all");
    activate("mobile.sheet.account.device_revoke_confirm");
    assert_eq!(shared.lock().unwrap().revoke_all_calls, revoke_alls + 1);
    assert!(shared.lock().unwrap().vault.records.contains_key(&scope));
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.accounts.contains_key(&scope));
            assert_eq!(
                v.state.cloud.effective_access(&scope),
                AccountAccess::ReauthRequired
            );
        })
    })
    .unwrap();
    activate("mobile.sheet.account.device_sign_out.0");
    activate("mobile.sheet.account.device_revoke_confirm");
    assert_eq!(shared.lock().unwrap().sign_out_calls, sign_outs + 1);
    assert!(!shared.lock().unwrap().vault.records.contains_key(&scope));
}

/// A bridge of another workspace, or of the same workspace ID of a cloud account, does not
/// attach, and the attached bridge stays.
#[test]
fn a_bridge_of_another_workspace_or_account_leaves_the_attached_bridge() {
    let session = |id: &str, server: &str| {
        affine_client::WorkspaceSession::new(
            id,
            "alice",
            7,
            HostKind::Native,
            server,
            "https://app.affine.pro",
            1,
        )
        .unwrap()
    };
    let (_platform, app, view, _) = spawn_test_shell(
        seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-12"),
        None,
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let store = Arc::new(runtime.block_on(async {
        affine_client::SqliteWorkspaceStore::open_in_memory("ws-mobile-rust")
            .await
            .unwrap()
    }));
    let host = affine_client::SqliteSyncHost::new(
        store.clone(),
        Arc::new(Mutex::new(affine_client::MemoryHostBridge::new(
            HostKind::Native,
            "mobile",
        ))),
        "https://app.affine.pro".into(),
        runtime.handle().clone(),
    );
    app.update(|cx| {
        view.update(cx, |v, _, cx| {
            v.attach_workspace_bridge(
                affine_mobile::MobileWorkspaceBridge::new(session("ws-mobile-rust", "local")),
                1,
            )
            .unwrap();
            for other in [
                session("ws-other", "local"),
                session("ws-mobile-rust", "affine-cloud"),
            ] {
                assert!(
                    v.attach_workspace_bridge(affine_mobile::MobileWorkspaceBridge::new(other), 2)
                        .is_err()
                );
                let bridge = v.workspace_bridge().unwrap();
                assert_eq!(bridge.session().space_id(), "ws-mobile-rust");
                assert_eq!(bridge.session().account_scope(), None);
            }
            assert!(
                v.connect_workspace(
                    affine_mobile::MobileWorkspaceBridge::new(session(
                        "ws-mobile-rust",
                        "affine-cloud"
                    )),
                    host.clone(),
                    2,
                    |_| {},
                    cx,
                )
                .is_err()
            );
            let bridge = v.workspace_bridge().unwrap();
            assert_eq!(bridge.session().space_id(), "ws-mobile-rust");
            assert_eq!(bridge.session().account_scope(), None);
            drop(bridge);

            let cloud = session("ws-mobile-rust", "affine-cloud");
            affine_mobile::show_session_workspace(&mut v.state, &cloud);
            v.attach_workspace_bridge(affine_mobile::MobileWorkspaceBridge::new(cloud), 3)
                .unwrap();
            for other in [
                session("ws-other", "affine-cloud"),
                session("ws-mobile-rust", "local"),
            ] {
                assert!(
                    v.attach_workspace_bridge(affine_mobile::MobileWorkspaceBridge::new(other), 4)
                        .is_err()
                );
                let bridge = v.workspace_bridge().unwrap();
                assert_eq!(bridge.session().space_id(), "ws-mobile-rust");
                assert!(bridge.session().account_scope().is_some());
            }
        })
    })
    .unwrap();
    drop(host);
    drop(app);
    runtime.block_on(store.close());
}
