//! Deterministic cloud auth, multi-server, EnableCloud, SignOutGuard, ReauthRequired,
//! and AwarenessBridge fixture setups shared by `shell_gallery` and `audit_matrix`.

use std::{
    future::{Future, ready},
    pin::pin,
    task::{Context, Poll, Waker},
};

use affine_client::{
    DirectKind, Origin, Scope, WorkspaceSyncStatus,
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, LoginExchange, LoginMethod, LoginPreflight,
        OAuthStart, Quota, RefreshAttempt, RemoteError, RemoteFuture, RemoteResult,
        RemoteWorkspace, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
    },
};
use affine_mobile::{
    MobileAppState, MobileDocBlock, MobileDocRecord, MobileSheet, WorkspaceData, WorkspaceSummary,
};
use affine_store::{AccountScope, CanonicalOrigin, directory::DocMode};

struct HarnessSessionPort {
    methods: Vec<LoginMethod>,
}

impl SessionPort for HarnessSessionPort {
    fn preflight<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(ready(Ok(LoginPreflight {
            attempt_id: "att-1".to_string(),
            methods: self.methods.clone(),
        })))
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        Box::pin(ready(Ok("attempt-code-1".to_string())))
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
            state: "oauth-state".to_string(),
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
                device_name: Some("Mobile".to_string()),
                platform: Some("ios".to_string()),
                app_version: Some("0.27.5".to_string()),
                last_seen_at_ms: Some(1_764_310_000_000),
                current: true,
                expires_at_ms: None,
            },
            credentials: SessionCredentials::Tokens {
                access_token: "tok-1".to_string(),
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
        Box::pin(ready(Ok(())))
    }

    fn revoke_all_sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(ready(Ok(Vec::new())))
    }
}

struct AmbiguousCatalogPort {
    list_calls: usize,
}

impl CatalogPort for AmbiguousCatalogPort {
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
                    id: "ws-9a3f8c".to_string(),
                    name: "AFFiNE Core".to_string(),
                    read_only: false,
                },
                RemoteWorkspace {
                    id: "ws-4b7d21".to_string(),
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
        _init_update_v1: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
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

fn poll_ready_fixture<F: Future>(fut: F) -> Option<F::Output> {
    let fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    match fut.poll(&mut cx) {
        Poll::Ready(out) => Some(out),
        Poll::Pending => None,
    }
}

pub(super) fn seed_signed_in_alice(state: &mut MobileAppState) -> AccountScope {
    let official = state.cloud.official_cloud_url();
    let origin = CanonicalOrigin::parse(official).expect("official origin");
    let scope = AccountScope {
        origin,
        user_id: "alice".to_string(),
    };
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
    state.cloud.device_revoke_supported = true;
    state.cloud.device_revoke_all_supported = true;
    state.cloud.active_sessions.insert(
        scope.clone(),
        vec![affine_client::remote::SessionInfo {
            id: "sess-alice-ios".to_string(),
            device_name: Some("iPhone 16 Pro".to_string()),
            platform: Some("ios".to_string()),
            app_version: Some("0.27.5".to_string()),
            last_seen_at_ms: Some(1_764_312_000_000),
            current: true,
            expires_at_ms: Some(1_767_225_600_000),
        }],
    );
    let mut cloud_ws = WorkspaceData::empty(
        Scope::new("alice", official, "ws-cloud-team"),
        WorkspaceSummary {
            id: "ws-cloud-team".into(),
            name: "Product Cloud".into(),
            doc_count: 3,
            is_cloud: true,
        },
        state.locale(),
    );
    let sample_docs = [
        (
            "cloud-doc-roadmap",
            "Product Cloud Q4 Roadmap",
            "Multi-server sync rollout, passkey vault states, and awareness cursors.",
            true,
            1_764_310_000_000_i64,
        ),
        (
            "cloud-doc-design",
            "Mobile Design Review",
            "Sheet spacing, dynamic dark mode contrast, and RTL navigation check.",
            true,
            1_764_300_000_000_i64,
        ),
        (
            "cloud-doc-release",
            "Release 0.27.5 Checklist",
            "Offline cache verification, signed-out local copy export, and smoke tests.",
            false,
            1_764_290_000_000_i64,
        ),
    ];
    for (idx, (id, title, body, fav, ts)) in sample_docs.into_iter().enumerate() {
        cloud_ws.docs_mut().push(MobileDocRecord {
            id: id.to_string(),
            title: title.to_string(),
            body_preview: body.to_string(),
            tags: Vec::new(),
            updated_date_ms: Some(ts),
            updated_at_ms: ts,
            is_favorite: fav,
            trashed: false,
            journal_date: None,
            primary_mode: DocMode::Page,
            clock: (idx + 1) as u64,
            outgoing_edges: Vec::new(),
            blocks: vec![MobileDocBlock::Paragraph {
                id: format!("{id}-b1"),
                text: body.to_string(),
            }],
        });
    }
    cloud_ws.sync_status = WorkspaceSyncStatus::Synced;
    state.workspace_store.push(cloud_ws);
    scope
}

pub(super) fn setup_sign_in_email(state: &mut MobileAppState) {
    state.cloud.email_field.set("alice@example.com");
    state.open_sign_in_sheet(None, None, None, 0.0);
    state.settle_animations(500.0);
}

pub(super) fn setup_sign_in_code(state: &mut MobileAppState) {
    state.cloud.email_field.set("alice@example.com");
    state.open_sign_in_sheet(None, None, None, 0.0);
    let mut port = HarnessSessionPort {
        methods: vec![LoginMethod::VerificationCode],
    };
    let _ = poll_ready_fixture(state.submit_sign_in_email_with_port(&mut port, 1_000));
    state.cloud.code_field.set("482910");
    state.settle_animations(500.0);
}

pub(super) fn setup_multi_server_selector(state: &mut MobileAppState) {
    seed_signed_in_alice(state);
    let _ = state.cloud.registry.add_self_hosted_server(
        "selfhosted-1",
        "https://sync.example.com",
        None,
    );
    let self_origin =
        CanonicalOrigin::parse("https://sync.example.com").expect("selfhosted origin");
    let bob_scope = AccountScope {
        origin: self_origin,
        user_id: "bob".to_string(),
    };
    state.register_signed_in_account(bob_scope, "bob@example.com", "Self-Hosted", 0.0);
    let mut sh_ws = WorkspaceData::empty(
        Scope::new("bob", "https://sync.example.com", "ws-sh-eng"),
        WorkspaceSummary {
            id: "ws-sh-eng".into(),
            name: "Self-Hosted Lab".into(),
            doc_count: 2,
            is_cloud: true,
        },
        state.locale(),
    );
    sh_ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 2 };
    state.workspace_store.push(sh_ws);
    state.open_sheet(MobileSheet::WorkspaceSelector, 0.0);
    state.settle_animations(500.0);
}

pub(super) fn setup_account_sheet(state: &mut MobileAppState) {
    let scope = seed_signed_in_alice(state);
    // Four devices: the sheet lists every session with platform, app version, and last used.
    let devices = [
        (
            "sess-alice-ios",
            Some("iPhone 16 Pro"),
            Some("ios"),
            Some("0.27.5"),
            Some(1_764_312_000_000),
            true,
            None,
        ),
        (
            "sess-alice-ipad",
            Some("iPad Air"),
            Some("ios"),
            Some("0.27.4"),
            Some(1_764_250_000_000),
            false,
            Some(1_767_225_600_000),
        ),
        (
            "sess-alice-mac",
            Some("MacBook Pro"),
            Some("macos"),
            Some("0.27.5"),
            Some(1_764_290_000_000),
            false,
            Some(1_767_312_000_000),
        ),
        (
            "sess-alice-android",
            None,
            Some("android"),
            Some("0.27.5"),
            None,
            false,
            Some(1_767_398_400_000),
        ),
    ];
    state.cloud.device_revoke_supported = true;
    state.cloud.device_revoke_all_supported = true;
    state.cloud.active_sessions.insert(
        scope,
        devices
            .into_iter()
            .map(
                |(id, name, platform, app_version, last_seen_at_ms, current, expires_at_ms)| {
                    affine_client::remote::SessionInfo {
                        id: id.to_string(),
                        device_name: name.map(str::to_string),
                        platform: platform.map(str::to_string),
                        app_version: app_version.map(str::to_string),
                        last_seen_at_ms,
                        current,
                        expires_at_ms,
                    }
                },
            )
            .collect(),
    );
    state.open_settings();
    state.open_sheet_from(
        MobileSheet::Account,
        Some("mobile.settings.row.account"),
        0.0,
    );
    state.settle_animations(500.0);
}

pub(super) fn setup_confirm_sign_out(state: &mut MobileAppState) {
    let scope = seed_signed_in_alice(state);
    if let Some(cloud_idx) = state
        .workspace_store
        .iter()
        .position(|w| w.summary.id == "ws-cloud-team")
    {
        state.select_workspace(cloud_idx, 0.0);
        state.set_sync_status(WorkspaceSyncStatus::Syncing { pending_updates: 3 });
    }
    state.request_sign_out(&scope, 3, 0.0);
    state.settle_animations(500.0);
}

pub(super) fn setup_enable_cloud(state: &mut MobileAppState) {
    let scope = seed_signed_in_alice(state);
    state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 0.0);
    if state.cloud.enable_cloud.is_some() {
        let mut catalog = AmbiguousCatalogPort { list_calls: 0 };
        let _ = poll_ready_fixture(affine_mobile::state::advance_enable_cloud_prepare(
            state,
            &mut catalog,
        ));
        state.cloud.enable_cloud_candidate_labels.clear();
        state
            .cloud
            .enable_cloud_candidate_labels
            .insert("ws-9a3f8c".into(), "AFFiNE Core".into());
        state
            .cloud
            .enable_cloud_candidate_labels
            .insert("ws-4b7d21".into(), "AFFiNE Core".into());
        state.cloud.enable_cloud_candidates = vec!["ws-9a3f8c".into(), "ws-4b7d21".into()];
        state.cloud.enable_cloud_selected_candidate = Some("ws-9a3f8c".into());
    }
    let _ = scope;
    state.settle_animations(500.0);
}

pub(super) fn setup_reauth_collaborators(state: &mut MobileAppState) {
    let scope = seed_signed_in_alice(state);
    state.mark_account_reauth_required(&scope);
    state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    for (client_id, name, color) in [(101_u64, "Alice", "#1E96EB"), (102_u64, "Bob", "#10B981")] {
        state
            .cloud
            .upsert_collaborator_badge(client_id, name, color);
    }
    let _: RemoteResult<()> = Ok(());
}
