use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use affine_client::{
    HostKind, WorkspaceSession,
    auth::{
        AccountAccess, AccountCredentials, AuthEffect, CredentialVault, StoredCredential,
        VaultError, VaultFuture,
    },
    enable_cloud::SourceFuture,
    host::PlatformKind,
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, DocumentPeer, InviteLinkInfo, InviteLinkTtl,
        InviteOutcome, InvitePreview, InviteToken, LoginExchange, LoginPreflight,
        MemberInviteStatus, MemberPage, MemberQuery, MemberUserId, OAuthStart, PeerInput,
        PeerTransportAction, PushUpdate, Quota, RefreshAttempt, RemoteError, RemoteFuture,
        RemoteResult, RemoteWorkspace, ServerProbe, ServerProbePort, SessionGrant, SessionInfo,
        SessionPort, WorkspaceCapabilities, WorkspaceMember, WorkspaceMembersPort, WorkspaceRole,
    },
};
use affine_store::{
    AccountScope, CanonicalOrigin, DocAddress, PeerSyncEvent, PeerSyncState, directory::DocMode,
};
use blocksuite_editor::block_flow::CODE_GUTTER;
use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
use ui_tokens::ThemeMode;

use super::{Page, tests::Session};
use crate::{
    DesktopAppState, DesktopRoute, WorkspaceKind,
    cloud::{
        CloudDialog, DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopCollabPorts,
        DesktopMigration,
    },
    doc_store::{DocHydrationState, LiveDocEntry, WorkspaceBucket},
    state::NewDocDateTitleFormat,
};

fn test_origin() -> CanonicalOrigin {
    CanonicalOrigin::parse("https://app.affine.pro").expect("origin")
}

pub(super) fn test_scope() -> AccountScope {
    AccountScope {
        origin: test_origin(),
        user_id: "lin".into(),
    }
}

pub(super) struct MockState {
    pub(super) signed_in: bool,
    pub(super) fail_quota: bool,
    pub(super) protocol_error_quota: bool,
    pub(super) fail_sessions: bool,
    pub(super) quota: Option<Quota>,
    /// Holds each quota answer while it is `true`, with the waker of the held answer.
    pub(super) quota_held: Rc<RefCell<(bool, Option<std::task::Waker>)>>,
    /// The changes of the account that no server has yet, which a sign-out asks about.
    pub(super) unsynced: usize,
    pub(super) sessions: Vec<SessionInfo>,
    pub(super) revoked_sessions: Vec<String>,
    pub(super) revoke_all_calls: usize,
    pub(super) fail_revoke_all: bool,
    pub(super) left_workspaces: Vec<String>,
    pub(super) fail_leave: bool,
    pub(super) is_owner: bool,
    pub(super) is_admin: bool,
    pub(super) is_team: bool,
    pub(super) is_selfhosted: bool,
    pub(super) pending_pushes: Arc<AtomicUsize>,
    pub(super) reset_inventory_calls: Arc<AtomicUsize>,
    pub(super) settings: super::settings_cloud_ui_tests::SettingsMock,
}

impl Default for MockState {
    fn default() -> Self {
        Self {
            signed_in: true,
            fail_quota: false,
            protocol_error_quota: false,
            fail_sessions: false,
            quota: Some(Quota {
                storage_used_bytes: 1_556_925_644,
                storage_limit_bytes: Some(10_737_418_240),
            }),
            quota_held: Default::default(),
            unsynced: 0,
            sessions: vec![
                SessionInfo {
                    id: "sess-1".into(),
                    device_name: Some("AFFiNE Desktop · macOS".into()),
                    platform: Some("macos".into()),
                    app_version: Some("0.27.5".into()),
                    last_seen_at_ms: Some(1_796_812_200_000),
                    expires_at_ms: Some(1_798_000_000_000),
                    current: true,
                },
                SessionInfo {
                    id: "sess-2".into(),
                    device_name: Some("Chrome 131 · Web".into()),
                    platform: Some("web".into()),
                    app_version: Some("0.27.5".into()),
                    last_seen_at_ms: Some(1_796_790_000_000),
                    expires_at_ms: Some(1_797_500_000_000),
                    current: false,
                },
            ],
            revoked_sessions: Vec::new(),
            revoke_all_calls: 0,
            fail_revoke_all: false,
            left_workspaces: Vec::new(),
            fail_leave: false,
            is_owner: false,
            is_admin: true,
            is_team: false,
            is_selfhosted: false,
            pending_pushes: Arc::new(AtomicUsize::new(0)),
            reset_inventory_calls: Arc::new(AtomicUsize::new(0)),
            settings: Default::default(),
        }
    }
}

#[derive(Clone)]
pub(super) struct MockCloud(pub(super) Rc<RefCell<MockState>>);

struct TrackingPeer {
    pending_pushes: Arc<AtomicUsize>,
    reset_calls: Arc<AtomicUsize>,
}

impl DocumentPeer for TrackingPeer {
    fn state(&self) -> PeerSyncState {
        PeerSyncState::Ready
    }
    fn pending_pushes(&self) -> usize {
        self.pending_pushes.load(Ordering::Relaxed)
    }
    fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn push(&mut self, _: PushUpdate, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn discard(&mut self, _: &DocAddress) {}
    fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
        self.reset_calls.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        Vec::new()
    }
    fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        None
    }
}

impl SessionPort for MockCloud {
    fn preflight<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn send_verification_code<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn send_magic_link<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<&'a str>,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn start_oauth<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn exchange<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn refresh<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn sign_out<'a>(&'a mut self, _: &'a AccountScope, id: &'a str) -> RemoteFuture<'a, ()> {
        let mut s = self.0.borrow_mut();
        s.revoked_sessions.push(id.to_owned());
        s.sessions.retain(|item| item.id != id);
        Box::pin(async { Ok(()) })
    }
    fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        let mut s = self.0.borrow_mut();
        s.revoke_all_calls += 1;
        if s.fail_revoke_all {
            return Box::pin(async { Err(RemoteError::TransientNetwork) });
        }
        s.sessions.clear();
        Box::pin(async { Ok(()) })
    }
    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        let s = self.0.borrow();
        let res = if s.fail_sessions {
            Err(RemoteError::TransientNetwork)
        } else {
            Ok(s.sessions.clone())
        };
        Box::pin(async move { res })
    }
}

impl CatalogPort for MockCloud {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        Box::pin(async {
            Ok(vec![RemoteWorkspace {
                id: "ws-cloud".into(),
                name: "Cloud Team".into(),
                read_only: false,
            }])
        })
    }
    fn create_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn delete_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn account_profile<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async {
            Ok(AccountProfile {
                id: "lin".into(),
                email: Some("lin@example.com".into()),
                name: Some("Lin Chen".into()),
                avatar_url: None,
            })
        })
    }
    fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        let s = self.0.borrow();
        let res = if s.protocol_error_quota {
            Err(RemoteError::Protocol("raw internal wire details".into()))
        } else if s.fail_quota {
            Err(RemoteError::TransientNetwork)
        } else {
            s.quota.clone().ok_or(RemoteError::ReadOnly)
        };
        let held = s.quota_held.clone();
        Box::pin(async move {
            std::future::poll_fn(|cx| {
                let mut held = held.borrow_mut();
                if held.0 {
                    held.1 = Some(cx.waker().clone());
                    std::task::Poll::Pending
                } else {
                    std::task::Poll::Ready(())
                }
            })
            .await;
            res
        })
    }
}

impl ServerProbePort for MockCloud {
    fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        Box::pin(async {
            Ok(ServerProbe {
                name: "AFFiNE Cloud".into(),
                version: "0.27.5".into(),
                captcha_required: false,
                capabilities: None,
                oauth_providers: None,
                config: None,
            })
        })
    }
}

impl CredentialVault for MockCloud {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        let out = if self.0.borrow().signed_in {
            vec![test_scope()]
        } else {
            Vec::new()
        };
        Box::pin(async move { Ok(out) })
    }
    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        if !self.0.borrow().signed_in {
            return Box::pin(async { Err(VaultError::NotFound) });
        }
        let s = scope.clone();
        Box::pin(async move {
            Ok(AccountCredentials {
                scope: s,
                generation: 1,
                session_epoch: 1,
                session: SessionInfo {
                    id: "sess-1".into(),
                    device_name: Some("AFFiNE Desktop · macOS".into()),
                    platform: Some("macos".into()),
                    app_version: Some("0.27.5".into()),
                    last_seen_at_ms: Some(1_796_812_200_000),
                    expires_at_ms: Some(1_798_000_000_000),
                    current: true,
                },
                credential: StoredCredential::Tokens {
                    access_token: "a".into(),
                    refresh_token: "r".into(),
                    access_expires_at_ms: None,
                },
                session_expired: false,
                pending_refresh: None,
            })
        })
    }
    fn compare_and_swap(&mut self, _: Option<u64>, _: AccountCredentials) -> VaultFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn remove<'a>(&'a mut self, _: &'a AccountScope, _: u64) -> VaultFuture<'a, ()> {
        self.0.borrow_mut().signed_in = false;
        Box::pin(async { Ok(()) })
    }
}

impl DesktopCloudHost for MockCloud {
    fn apply_account_effect<'a>(&'a mut self, _: AuthEffect, _: i64) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
        let unsynced = self.0.borrow().unsynced;
        Box::pin(async move { Ok(unsynced) })
    }
    fn open_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        ws_id: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        let pending_pushes = self.0.borrow().pending_pushes.clone();
        let reset_calls = self.0.borrow().reset_inventory_calls.clone();
        let ws_id = ws_id.to_owned();
        Box::pin(async move {
            let mut session = WorkspaceSession::new(
                &ws_id,
                "lin",
                1,
                HostKind::Native,
                "srv",
                "https://app.affine.pro",
                100,
            )
            .expect("session");
            session
                .bind_document_peer(Box::new(TrackingPeer {
                    pending_pushes: pending_pushes.clone(),
                    reset_calls,
                }))
                .expect("peer");

            let mut page = PageDocSession::new("doc-cloud", 1).expect("page");
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Cloud Doc".into(),
                },
                None,
                None,
                10,
            )
            .expect("root");
            let bytes = page.encode_update_v1().expect("encode");
            let mut doc = PageDocSession::new("doc-cloud", 1).expect("page");
            doc.apply_remote_update_v1(&bytes).expect("apply");
            session.register_loaded_doc("doc-cloud", doc);
            if pending_pushes.load(Ordering::Relaxed) > 0 {
                session
                    .queue_doc_update("doc-cloud", bytes.clone(), 101)
                    .expect("queue update");
            }

            let mut bucket = WorkspaceBucket::empty_for_workspace(&ws_id).expect("bucket");
            let mut bucket_doc = PageDocSession::new("doc-cloud", 1).expect("page");
            bucket_doc.apply_remote_update_v1(&bytes).expect("apply");
            let _ = bucket.directory.db_mut().create_page(
                affine_store::workspace_db::PageIdSource::Explicit("doc-cloud"),
                "Cloud Doc",
                100,
            );
            let snapshot = bucket_doc.read_page_snapshot_arc().expect("snapshot");
            let revision = bucket_doc.revision();
            let mut entry = LiveDocEntry::loaded(
                crate::DesktopDocMeta {
                    id: "doc-cloud".into(),
                    title: "Cloud Doc".into(),
                    summary: String::new(),
                    default_mode: DocMode::Page,
                    page_width: None,
                    is_favorite: false,
                    trashed: false,
                    tags: Vec::new(),
                    journal_date: None,
                    updated_date_ms: None,
                    updated_at_ms: 1_765_000_000_000,
                    outgoing_refs: Vec::new(),
                },
                bucket_doc,
                snapshot,
                DocHydrationState::Hydrated,
            );
            entry.revision = revision;
            bucket.docs.insert("doc-cloud".into(), entry);
            let _ = bucket.directory.db_mut().drain_pending_updates();
            Ok(DesktopCloudWorkspace {
                session: Arc::new(Mutex::new(session)),
                editor_updates: Default::default(),
                bucket,
            })
        })
    }
    fn prepare_migration<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        Box::pin(async { Err(affine_client::ClientError::Host("unsupported".into())) })
    }
    fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
        Box::pin(async { Ok("http://127.0.0.1/oauth".into()) })
    }
    fn open_authorization_url<'a>(&'a mut self, _: &'a str, _: &'a str) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

struct MockMembers(Rc<RefCell<MockState>>);

impl WorkspaceMembersPort for MockMembers {
    fn workspace_capabilities<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        let (is_owner, is_admin, is_team, is_selfhosted, fail) = {
            let state = self.0.borrow();
            (
                state.is_owner,
                state.is_admin,
                state.is_team,
                state.is_selfhosted,
                state.settings.fail_capabilities,
            )
        };
        Box::pin(async move {
            if fail {
                return Err(RemoteError::TransientNetwork);
            }
            Ok(WorkspaceCapabilities {
                users_read: true,
                users_manage: true,
                administrators_manage: true,
                transfer_owner: is_owner,
                is_owner,
                is_admin,
                seat_limit: Some(10),
                member_count: 2,
                is_team,
                is_selfhosted,
            })
        })
    }
    fn list_members<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        Box::pin(async {
            Ok(MemberPage {
                members: vec![WorkspaceMember {
                    user_id: Some("lin".into()),
                    email: Some("lin@example.com".into()),
                    name: Some("Lin Chen".into()),
                    avatar_url: None,
                    role: WorkspaceRole::Admin,
                    status: MemberInviteStatus::Accepted,
                    created_at_ms: Some(1_760_000_000_000),
                    has_password: Some(true),
                }],
                total_count: 1,
                has_more: false,
            })
        })
    }
    fn invite_by_emails<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn get_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        Box::pin(async { Ok(None) })
    }
    fn create_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn revoke_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn preview_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn accept_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn approve_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn update_member_role<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
        _: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn transfer_ownership<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn revoke_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn leave_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        ws_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        if self.0.borrow().fail_leave {
            return Box::pin(async { Err(RemoteError::OwnerCannotLeave) });
        }
        self.0.borrow_mut().left_workspaces.push(ws_id.to_owned());
        Box::pin(async { Ok(()) })
    }
}

pub(super) fn attach_mock_cloud(session: &Session, shared: &Rc<RefCell<MockState>>) {
    let mock = MockCloud(shared.clone());
    let members = MockMembers(shared.clone());
    session.shell(|view, _, cx| {
        view.attach_cloud(
            DesktopCloud::new(
                PlatformKind::Desktop,
                test_origin(),
                Box::new(mock.clone()),
                Box::new(mock.clone()),
                Box::new(mock),
            ),
            cx,
        );
        view.attach_collab_ports(
            DesktopCollabPorts {
                members: Some(Box::new(members)),
                ..Default::default()
            },
            cx,
        );
    });
    session.run_until_parked();
}

#[cfg(test)]
mod cases {
    use super::*;

    fn scroll_settings_down(session: &Session) {
        let bounds = session.bounds("desktop.settings.scroll");
        let position = bounds.center();
        session
            .window
            .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: ui::Modifiers::default(),
            }));
        session
            .window
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position,
                delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(-400.0))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        session.window.request_frame();
    }

    #[test]
    fn account_profile_precedes_sign_out_and_delete() {
        for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let session = Session::new(1280, 800, theme);
            attach_mock_cloud(&session, &Rc::new(RefCell::new(MockState::default())));
            session.click(Page::Account.id());
            session.run_until_parked();
            if let Some(dir) = std::env::var_os("AFFINE_SHELL_EVIDENCE") {
                session.capture(&std::path::Path::new(&dir).join(format!("account-{name}.png")));
            }
            session.shell(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let row = &elements["desktop.settings.account.action"];
                assert_eq!(row.text.as_deref(), Some("Sign out"));
                assert!(row.interactive);
            });
        }
    }

    #[test]
    fn account_quota_and_devices_load_retry_revoke_and_sign_out_cleanup() {
        let shared = Rc::new(RefCell::new(MockState {
            fail_quota: true,
            fail_sessions: true,
            ..Default::default()
        }));
        let session = Session::new(1280, 800, ThemeMode::Light);
        attach_mock_cloud(&session, &shared);

        session.click(Page::Account.id());
        session.run_until_parked();

        // Transient failures show actionable error & Retry buttons.
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.account.quota.error"));
            assert!(elements.contains_key("desktop.settings.account.devices.error"));
        });

        shared.borrow_mut().fail_quota = false;
        shared.borrow_mut().fail_sessions = false;
        scroll_settings_down(&session);
        session.click("desktop.settings.account.quota.retry");
        session.run_until_parked();
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let quota = elements
                .get("desktop.settings.account.quota")
                .expect("quota bar");
            assert_eq!(quota.text.as_deref(), Some("1.45 GB / 10.00 GB"));
        });
        scroll_settings_down(&session);
        session.click("desktop.settings.account.devices.retry");
        session.run_until_parked();
        scroll_settings_down(&session);

        session.shell(|view, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.account.device.0"));
            assert!(elements.contains_key("desktop.settings.account.device.1"));
            assert_eq!(view.cloud.current_session_id(&test_scope()), Some("sess-1"));
        });

        // Single-device sign out opens confirmation dialog before revoking.
        session.click("desktop.settings.account.device_sign_out.1");
        session.shell(|_, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.account.revoke_confirm")
            );
        });
        session.click("desktop.settings.account.revoke_confirm.confirm");
        session.run_until_parked();

        assert_eq!(shared.borrow().revoked_sessions, vec!["sess-2"]);
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.account.device.0"));
            assert!(!elements.contains_key("desktop.settings.account.device.1"));
        });

        // Signing out clears cached account quota/sessions immediately and closes Account view.
        session.shell(|view, _, cx| {
            view.sign_out_cloud(test_scope(), None, cx);
        });
        session.run_until_parked();

        session.shell(|view, window, _| {
            assert!(!view.cloud.account_security.contains_key(&test_scope()));
            assert_eq!(view.cloud.current_session_id(&test_scope()), None);
            assert_eq!(view.cloud.access(&test_scope()), AccountAccess::SignedOut);
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.account.quota")
            );
        });
    }

    #[test]
    fn workspace_preference_shows_enable_cloud_reset_sync_and_non_owner_leave() {
        let shared = Rc::new(RefCell::new(MockState::default()));
        let session = Session::new(1280, 800, ThemeMode::Light);
        attach_mock_cloud(&session, &shared);

        // 1. Local workspace shows Enable AFFiNE Cloud and hides Reset sync status.
        session.click(Page::Preference.id());
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.preference.enable_cloud"));
            assert!(!elements.contains_key("desktop.settings.preference.reset_sync"));
            assert!(elements.contains_key("desktop.settings.preference.delete_workspace"));
        });
        session.click("desktop.settings.preference.enable_cloud");
        session.shell(|view, _, _| {
            assert!(matches!(view.cloud.dialog, Some(CloudDialog::EnableCloud)));
            view.cloud.dialog = None;
        });

        // 2. Cloud non-owner workspace switches Delete -> Leave and shows Reset sync status.
        session.shell(|view, _, cx| {
            view.select_cloud_workspace(test_scope(), "ws-cloud".into(), "Cloud Team".into(), cx);
        });
        session.run_until_parked();
        session.shell(|view, _, cx| {
            view.load_workspace_members(true, cx);
            cx.notify();
        });
        session.run_until_parked();

        session.click(Page::Preference.id());
        session.shell(|view, window, _| {
            assert_eq!(
                view.state.store.active_workspace().kind,
                WorkspaceKind::Cloud
            );
            assert!(view.can_reset_active_workspace_sync());
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.preference.reset_sync"));
            assert!(elements.contains_key("desktop.settings.preference.leave_workspace"));
            assert!(!elements.contains_key("desktop.settings.preference.delete_workspace"));
        });

        // Triggering Reset sync status invokes WorkspaceSession::reset_sync and closes settings.
        session.click("desktop.settings.preference.reset_sync");
        session.run_until_parked();
        assert!(
            shared
                .borrow()
                .reset_inventory_calls
                .load(Ordering::Relaxed)
                >= 1
        );
        session.shell(|view, _, _| {
            assert_eq!(view.state.modal, None);
        });

        // Re-open Settings -> Preference -> non-owner Leave workspace confirmation works.
        session.shell(|view, window, cx| view.open_settings(window, cx));
        session.window.request_frame();
        session.click(Page::Preference.id());
        session.click("desktop.settings.preference.leave_workspace");
        session.shell(|_, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.delete_workspace_confirm")
            );
        });
        session.click("desktop.settings.delete_workspace_confirm.confirm");
        session.run_until_parked();
        assert_eq!(shared.borrow().left_workspaces, vec!["ws-cloud"]);
        session.shell(|view, _, _| {
            assert_eq!(
                view.state.store.active_workspace().kind,
                WorkspaceKind::Local
            );
        });
    }

    #[test]
    fn editor_settings_persist_and_drive_auto_title_keyboard_date_format_code_line_numbers_doc_info_and_backlinks()
     {
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let prefs_path =
            std::env::temp_dir().join(format!("affine-settings-editor-prefs-{nonce:x}.json"));
        let _ = std::fs::remove_file(&prefs_path);

        let session = Session::new(1280, 800, ThemeMode::Light);
        session.shell(|view, _, cx| {
            view.state.bind_prefs_path(prefs_path.clone());
            view.state.today_date = "2026-12-08".into();

            // Open `doc-sync` (has `code-sync` block without explicit prop:lineNumber) and link `doc-arch`.
            view.state
                .navigate_active_pane(DesktopRoute::Doc("doc-sync".into()));
            let _ = view.state.store.link_child_doc("doc-sync", "doc-arch", 101);
            view.state.close_modal();
            cx.notify();
        });
        session.run_until_parked();

        let code_block_x = |s: &Session| {
            s.shell(|view, _, cx| {
                let pane = view.state.split.active().id;
                let editor = view.editor_host().pane_entity(pane).expect("editor");
                let ed = editor.read(cx);
                assert_eq!(
                    ed.default_code_line_numbers(),
                    view.state.editor_settings.code_block_line_numbers
                );
                ed.flow_layout()
                    .expect("layout")
                    .block("code-sync")
                    .and_then(|b| b.body.text.as_ref().map(|t| t.x))
                    .expect("code text x")
            })
        };

        // Baseline: doc info + bi-directional links footer + code line numbers are all visible.
        let initial_code_x = code_block_x(&session);
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.page_header.properties_toggle"));
            assert!(elements.contains_key("desktop.page_footer"));
        });

        // Expanding page_footer shows Outgoing links.
        session.click("desktop.page_footer.toggle");
        session.shell(|view, _, _| {
            assert!(!view.page_footer_expanded.is_empty());
        });

        // Open Settings -> Editor and toggle every new control.
        session.shell(|view, window, cx| view.open_settings(window, cx));
        session.window.request_frame();
        session.click(Page::Editor.id());

        session.click("desktop.settings.editor.auto_title_new_doc");
        // The date format menu takes the keyboard: End marks the last item, Up the one before
        // it, and Enter selects it and closes the menu.
        session.click("desktop.settings.editor.date_format");
        press_key(&session, "end");
        press_key(&session, "up");
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements["desktop.settings.editor.date_format.YYYY-MM-DD"].focused);
        });
        press_key(&session, "enter");
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(!elements.contains_key("desktop.settings.editor.date_format.menu"));
        });
        session.click("desktop.settings.editor.code_line_numbers");
        scroll_settings_down(&session);
        session.click("desktop.settings.editor.display_doc_info");
        session.click("desktop.settings.editor.display_bi_directional_link");

        session.shell(|view, _, cx| {
            let s = &view.state.editor_settings;
            assert!(s.auto_title_new_doc);
            assert_eq!(
                s.new_doc_date_title_format,
                NewDocDateTitleFormat::YearMonthDay
            );
            assert!(!s.code_block_line_numbers);
            assert!(!s.display_doc_info);
            assert!(!s.display_bi_directional_link);

            // Auto-titled new doc uses selected format and deduplicates `(2)`.
            let d1 = view.state.create_new_doc(DocMode::Page);
            let d2 = view.state.create_new_doc(DocMode::Page);
            assert_eq!(
                view.state.store.get_doc(&d1).unwrap().meta.title,
                "2026-12-08"
            );
            assert_eq!(
                view.state.store.get_doc(&d2).unwrap().meta.title,
                "2026-12-08(2)"
            );
            cx.notify();
        });

        // Close settings and verify live editor updated immediately.
        session.click("desktop.settings.close");
        session.shell(|view, _, cx| {
            view.state
                .navigate_active_pane(DesktopRoute::Doc("doc-sync".into()));
            cx.notify();
        });
        session.run_until_parked();

        let updated_code_x = code_block_x(&session);
        assert!(
            (initial_code_x - updated_code_x - CODE_GUTTER).abs() < 0.5,
            "toggling line numbers off must shift code content_x left by CODE_GUTTER ({initial_code_x} -> {updated_code_x})"
        );
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(!elements.contains_key("desktop.page_header.properties_toggle"));
            assert!(!elements.contains_key("desktop.page_footer"));
        });

        // Preferences survive reload into a fresh DesktopAppState.
        let mut reloaded = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        reloaded.bind_prefs_path(prefs_path.clone());
        assert!(reloaded.editor_settings.auto_title_new_doc);
        assert_eq!(
            reloaded.editor_settings.new_doc_date_title_format,
            NewDocDateTitleFormat::YearMonthDay
        );
        assert!(!reloaded.editor_settings.code_block_line_numbers);
        assert!(!reloaded.editor_settings.display_doc_info);
        assert!(!reloaded.editor_settings.display_bi_directional_link);

        let _ = std::fs::remove_file(&prefs_path);
    }

    fn press_key(session: &Session, spec: &'static str) {
        let keystroke = ui::Keystroke::parse(spec).expect(spec);
        session.app.update(move |cx| {
            ui::AnyWindowHandle::from(session.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(keystroke, cx);
                })
                .expect("dispatch keystroke");
        });
        session.window.request_frame();
    }

    fn tab_to_snapshot(session: &Session, id: &str) {
        for _ in 0..64 {
            let focused = session.shell(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .is_some_and(|el| el.focused)
            });
            if focused {
                return;
            }
            press_key(session, "tab");
        }
        panic!("could not focus {id} with Tab");
    }

    #[test]
    fn sign_out_during_the_account_facts_read_asks_about_unsynced_changes_after_the_read() {
        let shared = Rc::new(RefCell::new(MockState {
            unsynced: 2,
            ..Default::default()
        }));
        shared.borrow().quota_held.borrow_mut().0 = true;
        let session = Session::new(1280, 800, ThemeMode::Light);
        attach_mock_cloud(&session, &shared);
        session.click(Page::Account.id());
        session.run_until_parked();
        session.shell(|view, _, _| {
            assert!(view.cloud.busy && view.cloud.background_read);
            assert!(!view.cloud_action_busy());
        });

        // The read holds the runtime, so the sign-out waits for it and the button shows busy.
        scroll_settings_down(&session);
        session.click("desktop.settings.account.action");
        session.run_until_parked();
        session.shell(|view, _, _| {
            let deferred = view.cloud.deferred_sign_out.as_ref();
            assert_eq!(deferred.map(|(scope, _)| scope), Some(&test_scope()));
            assert!(view.cloud_action_busy());
            assert!(view.cloud.dialog.is_none());
        });
        let waker = {
            let held = shared.borrow().quota_held.clone();
            let mut held = held.borrow_mut();
            held.0 = false;
            held.1.take()
        };
        waker.expect("held quota answer").wake();
        session.run_until_parked();
        session.shell(|view, _, _| {
            assert_eq!(view.cloud.deferred_sign_out, None);
            assert!(matches!(
                view.cloud.dialog,
                Some(crate::cloud::CloudDialog::SignOut {
                    pending_count: 2,
                    ..
                })
            ));
        });
    }

    #[test]
    fn an_expired_session_during_a_waiting_sign_out_leaves_sign_in_usable() {
        let shared = Rc::new(RefCell::new(MockState {
            unsynced: 2,
            ..Default::default()
        }));
        shared.borrow().quota_held.borrow_mut().0 = true;
        let session = Session::new(1280, 800, ThemeMode::Light);
        attach_mock_cloud(&session, &shared);
        session.click(Page::Account.id());
        session.run_until_parked();
        scroll_settings_down(&session);
        session.click("desktop.settings.account.action");
        session.run_until_parked();
        session.shell(|view, _, cx| {
            assert!(view.cloud_action_busy());
            // The session expires while the read still holds the runtime.
            view.cloud_remote_error(test_scope(), None, RemoteError::SessionExpired, cx);
            assert_eq!(
                view.cloud.access(&test_scope()),
                AccountAccess::ReauthRequired
            );
            assert!(view.cloud.background_read);
            assert!(!view.cloud_action_busy(), "the Sign in button stays usable");
        });
        let waker = {
            let held = shared.borrow().quota_held.clone();
            let mut held = held.borrow_mut();
            held.0 = false;
            held.1.take()
        };
        waker.expect("held quota answer").wake();
        session.run_until_parked();
        session.shell(|view, _, _| {
            assert_eq!(view.cloud.deferred_sign_out, None);
            assert!(!view.cloud.background_read);
            assert!(!view.cloud_action_busy());
        });
    }

    #[test]
    fn account_security_handles_busy_runtime_sign_out_race_protocol_error_and_keys() {
        let shared = Rc::new(RefCell::new(MockState {
            protocol_error_quota: true,
            ..Default::default()
        }));
        let session = Session::new(1280, 800, ThemeMode::Light);
        attach_mock_cloud(&session, &shared);

        // 1. Protocol error is sanitized to user-friendly message without raw internal prefix.
        session.click(Page::Account.id());
        session.run_until_parked();
        session.shell(|view, _, _| {
            let sec = view
                .cloud
                .account_security
                .get(&test_scope())
                .expect("security state");
            let err = sec.quota_error.as_deref().expect("quota error");
            assert!(
                !err.contains("invalid remote protocol response"),
                "protocol error must be sanitized, got: {err}"
            );
            assert_eq!(
                err,
                "The server returned an unexpected response. Please try again."
            );
        });

        // 2. Late completion after sign-out or auth_generation change never resurrects cache.
        session.shell(|view, _, cx| {
            let scope = test_scope();
            let old_gen = view.cloud.auth_generation(&scope);
            let stale_gen = Some(old_gen.unwrap_or(0).wrapping_add(1));
            view.apply_account_security_result(
                scope.clone(),
                stale_gen,
                Some(Ok(Quota {
                    storage_used_bytes: 42,
                    storage_limit_bytes: Some(100),
                })),
                Some(Ok(shared.borrow().sessions.clone())),
                None,
                cx,
            );
            assert!(
                !view.cloud.account_security.contains_key(&scope),
                "stale auth_generation completion must remove cache instead of writing"
            );

            view.cloud
                .access
                .insert(scope.clone(), AccountAccess::SignedOut);
            view.apply_account_security_result(
                scope.clone(),
                old_gen,
                None,
                Some(Ok(shared.borrow().sessions.clone())),
                None,
                cx,
            );
            view.apply_revoke_session_result(scope.clone(), "sess-2", old_gen, Ok(()), cx);
            assert!(
                !view.cloud.account_security.contains_key(&scope),
                "in-flight fetch/revoke completing after sign-out must not resurrect account_security"
            );

            view.cloud.access.insert(scope.clone(), AccountAccess::Active);
            view.fetch_account_security(scope, true, true, false, cx);
        });
        session.run_until_parked();

        // 3. Keyboard Tab + Enter triggers quota Retry cleanly.
        shared.borrow_mut().protocol_error_quota = false;
        tab_to_snapshot(&session, "desktop.settings.account.quota.retry");
        press_key(&session, "enter");
        // The frame after the first wait loads what the busy runtime deferred.
        session.run_until_parked();
        session.run_until_parked();
        session.shell(|_, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.account.quota")
            );
        });

        // 4. Busy cloud_runtime during revoke must NOT lock revoking_session_id permanently.
        session.shell(|view, _, cx| {
            let parked = view.cloud_runtime.take();
            view.cloud.busy = true;
            view.revoke_account_session(test_scope(), "sess-2".into(), cx);
            let sec = view
                .cloud
                .account_security
                .get(&test_scope())
                .expect("security state");
            assert_eq!(sec.revoking_session_id, None);
            assert!(sec.sessions_error.is_some());
            view.cloud_runtime = parked;
            view.cloud.busy = false;
            cx.notify();
        });
        session.run_until_parked();

        // 5. Keyboard Enter on focused device Sign out button opens RevokeSessionPrompt.
        scroll_settings_down(&session);
        tab_to_snapshot(&session, "desktop.settings.account.device_sign_out.1");
        press_key(&session, "enter");
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.account.revoke_confirm"));
            assert!(
                elements["desktop.settings.account.revoke_confirm.confirm"].focused,
                "RevokeSessionPrompt must focus confirm button on open"
            );
        });
        session.click("desktop.settings.account.revoke_confirm.confirm");
        session.run_until_parked();
        assert_eq!(shared.borrow().revoked_sessions, vec!["sess-2"]);
    }

    #[test]
    fn non_owner_leave_with_pending_pushes_keeps_settings_open_on_leave_guard() {
        let shared = Rc::new(RefCell::new(MockState::default()));
        shared.borrow().pending_pushes.store(2, Ordering::Relaxed);
        let session = Session::new(1280, 800, ThemeMode::Light);
        attach_mock_cloud(&session, &shared);

        session.shell(|view, _, cx| {
            view.select_cloud_workspace(test_scope(), "ws-cloud".into(), "Cloud Team".into(), cx);
        });
        session.run_until_parked();

        // While workspace role is still loading (`workspace_owner == None`), Preference renders
        // a muted loading row instead of flashing red Delete workspace.
        session.click(Page::Preference.id());
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.preference.workspace_access_loading"));
            assert!(!elements.contains_key("desktop.settings.preference.delete_workspace"));
        });

        session.shell(|view, _, cx| {
            view.load_workspace_members(true, cx);
            cx.notify();
        });
        session.run_until_parked();

        session.click("desktop.settings.preference.leave_workspace");
        session.click("desktop.settings.delete_workspace_confirm.confirm");
        session.run_until_parked();

        session.shell(|view, window, _| {
            assert_eq!(view.state.modal, Some(crate::DesktopModal::Settings));
            assert!(matches!(
                view.collab.members.confirm,
                Some(crate::cloud::collab::MemberConfirm::LeaveGuard {
                    pending_count: 1,
                    ..
                })
            ));
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.members.confirm"));
            assert!(elements.contains_key("desktop.settings.members.leave_wait"));
            assert!(elements.contains_key("desktop.settings.members.leave_copy"));
            assert!(elements.contains_key("desktop.settings.members.leave_discard"));
        });

        // Keyboard confirm from Preference Leave workspace also keeps modal open on LeaveGuard.
        session.shell(|view, _, cx| {
            view.cancel_member_confirm(cx);
            cx.notify();
        });
        session.click(Page::Preference.id());
        session.click("desktop.settings.preference.leave_workspace");
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements["desktop.settings.delete_workspace_confirm.confirm"].focused);
        });
        tab_to_snapshot(&session, "desktop.settings.delete_workspace_confirm.cancel");
        tab_to_snapshot(
            &session,
            "desktop.settings.delete_workspace_confirm.confirm",
        );
        press_key(&session, "enter");
        session.run_until_parked();
        session.shell(|view, window, _| {
            assert_eq!(view.state.modal, Some(crate::DesktopModal::Settings));
            assert!(matches!(
                view.collab.members.confirm,
                Some(crate::cloud::collab::MemberConfirm::LeaveGuard { .. })
            ));
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.members.confirm")
            );
        });
        assert!(shared.borrow().left_workspaces.is_empty());
    }

    #[test]
    fn non_owner_leave_error_stays_open_on_members_and_shows_error() {
        let shared = Rc::new(RefCell::new(MockState {
            fail_leave: true,
            ..Default::default()
        }));
        let session = Session::new(1280, 800, ThemeMode::Light);
        attach_mock_cloud(&session, &shared);

        session.shell(|view, _, cx| {
            view.select_cloud_workspace(test_scope(), "ws-cloud".into(), "Cloud Team".into(), cx);
        });
        session.run_until_parked();
        session.shell(|view, _, cx| {
            view.load_workspace_members(true, cx);
            cx.notify();
        });
        session.run_until_parked();

        session.click(Page::Preference.id());
        session.click("desktop.settings.preference.leave_workspace");
        session.click("desktop.settings.delete_workspace_confirm.confirm");
        session.run_until_parked();

        session.shell(|view, window, _| {
            assert_eq!(view.state.modal, Some(crate::DesktopModal::Settings));
            assert!(
                view.collab.members.error.is_some(),
                "leave failure must surface an error on Members"
            );
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.members.error"));
        });
        assert!(shared.borrow().left_workspaces.is_empty());
    }

    #[test]
    fn page_footer_cache_reuses_rows_across_steady_frames_without_rebuilding() {
        let session = Session::new(1280, 800, ThemeMode::Light);
        session.shell(|view, _, cx| {
            view.state
                .navigate_active_pane(DesktopRoute::Doc("doc-sync".into()));
            let _ = view.state.store.link_child_doc("doc-arch", "doc-sync", 101);
            view.state.close_modal();
            cx.notify();
        });
        session.run_until_parked();

        // Collapsed footer must not scan links or build database backlink rows yet.
        session.shell(|view, _, _| {
            let ws_id = view.state.store.active_workspace().id.clone();
            assert_eq!(
                view.page_footer_cache
                    .borrow()
                    .builds_for(&ws_id, "doc-sync"),
                0
            );
        });

        session.click("desktop.page_footer.toggle");
        session.window.request_frame();

        let (ws_id, initial_db_work, initial_footer_builds) = session.shell(|view, _, _| {
            let ws_id = view.state.store.active_workspace().id.clone();
            let builds = view
                .page_footer_cache
                .borrow()
                .builds_for(&ws_id, "doc-sync");
            assert!(builds >= 1);
            (
                ws_id,
                crate::doc_store::DesktopDocStore::database_backlink_work().row_builds,
                builds,
            )
        });

        for _ in 0..4 {
            session.window.request_frame();
        }
        session.click("desktop.page_footer.toggle");
        session.window.request_frame();
        session.click("desktop.page_footer.toggle");
        session.window.request_frame();

        session.shell(|view, _, _| {
            assert_eq!(
                crate::doc_store::DesktopDocStore::database_backlink_work().row_builds,
                initial_db_work,
                "steady-state frames and footer toggle must not rebuild database_backlink_rows"
            );
            assert_eq!(
                view.page_footer_cache
                    .borrow()
                    .builds_for(&ws_id, "doc-sync"),
                initial_footer_builds,
                "steady-state frames must reuse cached footer links without rescanning"
            );
        });

        // Mutating link metadata invalidates and rebuilds once on the next frame.
        session.shell(|view, _, cx| {
            let linked = view.state.create_new_doc(DocMode::Page);
            view.state
                .navigate_active_pane(DesktopRoute::Doc("doc-sync".into()));
            assert!(view.state.store.link_child_doc("doc-sync", &linked, 102));
            cx.notify();
        });
        session.window.request_frame();
        assert_eq!(
            session.shell(|view, _, _| view
                .page_footer_cache
                .borrow()
                .builds_for(&ws_id, "doc-sync")),
            initial_footer_builds + 1
        );
    }

    #[test]
    fn desktop_devices_sign_out_all_guards_unsynced_changes_and_hides_on_single_session() {
        let shared = Rc::new(RefCell::new(MockState {
            unsynced: 2,
            ..Default::default()
        }));
        let session = Session::new(1280, 860, ThemeMode::Light);
        attach_mock_cloud(&session, &shared);

        session.click(Page::Account.id());
        session.run_until_parked();
        scroll_settings_down(&session);

        // Multiple sessions show "Sign out all devices"; clicking opens shared RevokeSessionPrompt.
        session.shell(|_, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.account.devices.sign_out_all")
            );
        });
        session.click("desktop.settings.account.devices.sign_out_all");
        session.shell(|_, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.account.revoke_confirm")
            );
        });
        session.click("desktop.settings.account.revoke_confirm.confirm");
        session.run_until_parked();

        // Unsynced changes block before any remote revoke-all RPC.
        assert_eq!(shared.borrow().revoke_all_calls, 0);
        session.shell(|view, _, _| {
            assert!(matches!(
                view.cloud.dialog,
                Some(crate::cloud::CloudDialog::SignOut {
                    pending_count: 2,
                    mode: crate::cloud::DesktopSignOutMode::RevokeAllDevices,
                    ..
                })
            ));
        });

        // Choosing Discard with remote TransientNetwork keeps account signed in and shows error.
        shared.borrow_mut().fail_revoke_all = true;
        session.click("desktop.shell.cloud_discard");
        session.run_until_parked();
        assert_eq!(shared.borrow().revoke_all_calls, 1);
        session.shell(|view, _, _| {
            assert_eq!(view.cloud.access(&test_scope()), AccountAccess::Active);
            assert!(view.cloud.error.is_some());
        });

        // Retrying once server succeeds signs out all devices cleanly.
        shared.borrow_mut().fail_revoke_all = false;
        session.click("desktop.shell.cloud_discard");
        session.run_until_parked();
        assert_eq!(shared.borrow().revoke_all_calls, 2);
        session.shell(|view, _, _| {
            assert_eq!(view.cloud.access(&test_scope()), AccountAccess::SignedOut);
        });

        // Single-session list hides the "Sign out all devices" button.
        let single_shared = Rc::new(RefCell::new(MockState::default()));
        single_shared.borrow_mut().sessions.truncate(1);
        let single_session = Session::new(1280, 860, ThemeMode::Light);
        attach_mock_cloud(&single_session, &single_shared);
        single_session.click(Page::Account.id());
        single_session.run_until_parked();
        scroll_settings_down(&single_session);
        single_session.shell(|_, window, _| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.account.devices.sign_out_all")
            );
        });
    }

    #[test]
    fn enable_cloud_panel_matches_across_members_preference_and_storage() {
        let to_rgb = |color: ui::Hsla| -> [u8; 3] {
            let rgba = ui::Rgba::from(color);
            [
                (rgba.r * 255.0).round() as u8,
                (rgba.g * 255.0).round() as u8,
                (rgba.b * 255.0).round() as u8,
            ]
        };
        let assert_close = |actual: [u8; 3], expected: [u8; 3], label: &str| {
            for c in 0..3 {
                assert!(
                    actual[c].abs_diff(expected[c]) <= 2,
                    "{label}: actual={actual:?}, expected={expected:?}"
                );
            }
        };
        let pages = [
            (
                "members",
                Page::Members,
                "desktop.settings.members.local_notice",
                "desktop.settings.members.enable_cloud",
            ),
            (
                "preference",
                Page::Preference,
                "desktop.settings.preference.enable_cloud_panel",
                "desktop.settings.preference.enable_cloud",
            ),
            (
                "storage",
                Page::Storage,
                "desktop.settings.storage.sync_cloud",
                "desktop.settings.storage.enable_cloud",
            ),
        ];

        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = crate::palette_for(theme);
            let expected_card = to_rgb(palette.bg_surface);
            let expected_button = to_rgb(palette.accent);
            let expected_focus_ring = to_rgb(palette.text_primary);
            let shared = Rc::new(RefCell::new(MockState::default()));
            let session = Session::new(1280, 800, theme);
            attach_mock_cloud(&session, &shared);

            let ws_name = session.shell(|view, _, _| {
                assert_eq!(
                    crate::settings_modal::WorkspaceStorage::of(view),
                    crate::settings_modal::WorkspaceStorage::Memory
                );
                view.state().store.active_workspace().name.clone()
            });
            let expected_hint =
                affine_i18n::Key::SettingsCloudEnableCloudHint.t(ui_i18n::Locale::En);
            let expected_memory_title =
                affine_i18n::settings_storage_memory_title(ui_i18n::Locale::En, &ws_name);
            let expected_storage_memory_title =
                affine_i18n::Key::CollabLocalShareSyncAffineCloud.t(ui_i18n::Locale::En);
            let expected_device_title =
                affine_i18n::desktop_menu_local_workspace_title(ui_i18n::Locale::En, &ws_name);
            assert_ne!(expected_memory_title, expected_device_title);

            let mut card_colors = Vec::new();
            let mut button_colors = Vec::new();
            for (name, page, panel_id, button_id) in pages {
                session.click(page.id());
                session.run_until_parked();
                let mut sampled = None;
                let expected_title = if page == Page::Storage {
                    expected_storage_memory_title
                } else {
                    expected_memory_title.as_str()
                };
                session.shell(|_, window, _| {
                    let frame = window.frame_snapshot();
                    let panel_el = frame
                        .elements
                        .get(panel_id)
                        .unwrap_or_else(|| panic!("{name} missing panel {panel_id}"));
                    assert_eq!(
                        panel_el.text.as_deref(),
                        Some(format!("{expected_title}\n{expected_hint}").as_str()),
                        "{theme:?}/{name} Memory workspace must use expected title + Enable cloud hint"
                    );
                    let panel = panel_el.bounds;
                    let button = frame
                        .elements
                        .get(button_id)
                        .unwrap_or_else(|| panic!("{name} missing button {button_id}"))
                        .bounds;
                    let img = window.render_to_image().expect("offscreen render");
                    let scale = window.scale_factor();
                    let sample = |x: f32, y: f32| -> [u8; 3] {
                        let px = img
                            .get_pixel((x * scale).round() as u32, (y * scale).round() as u32)
                            .0;
                        [px[0], px[1], px[2]]
                    };
                    let card_rgb = sample(panel.x + panel.width - 14.0, panel.y + 10.0);
                    let btn_rgb = sample(button.x + 5.0, button.y + button.height / 2.0);
                    sampled = Some((card_rgb, btn_rgb));
                });
                let (card_rgb, btn_rgb) = sampled.expect("sampled pixels");
                assert_close(card_rgb, expected_card, &format!("{theme:?}/{name} card"));
                assert_close(
                    btn_rgb,
                    expected_button,
                    &format!("{theme:?}/{name} button"),
                );
                card_colors.push(card_rgb);
                button_colors.push(btn_rgb);

                session.click(button_id);
                session.shell(|view, _, cx| {
                    assert!(
                        matches!(view.cloud.dialog, Some(CloudDialog::EnableCloud)),
                        "{theme:?}/{name} click should open EnableCloud dialog"
                    );
                    view.cloud.dialog = None;
                    cx.notify();
                });
                session.run_until_parked();
            }
            assert_eq!(
                card_colors[0], card_colors[1],
                "{theme:?} members vs preference card"
            );
            assert_eq!(
                card_colors[0], card_colors[2],
                "{theme:?} members vs storage card"
            );
            assert_eq!(
                button_colors[0], button_colors[1],
                "{theme:?} members vs preference button"
            );
            assert_eq!(
                button_colors[0], button_colors[2],
                "{theme:?} members vs storage button"
            );

            // Keyboard focus shows a visible `text_primary` border ring in Light & Dark,
            // and Enter/Space trigger EnableCloud.
            for (page, button_id, key) in [
                (
                    Page::Members,
                    "desktop.settings.members.enable_cloud",
                    "enter",
                ),
                (
                    Page::Preference,
                    "desktop.settings.preference.enable_cloud",
                    "space",
                ),
            ] {
                session.click(page.id());
                session.run_until_parked();
                let mut focused = false;
                for _ in 0..40 {
                    assert!(session.press_key("tab"));
                    if session.shell(|_, window, _| {
                        window
                            .frame_snapshot()
                            .elements
                            .get(button_id)
                            .is_some_and(|el| el.focused)
                    }) {
                        focused = true;
                        break;
                    }
                }
                assert!(focused, "{theme:?} failed to Tab-focus {button_id}");
                let border_rgb = session.shell(|_, window, _| {
                    let button = window
                        .frame_snapshot()
                        .elements
                        .get(button_id)
                        .expect("focused button")
                        .bounds;
                    let img = window.render_to_image().expect("offscreen render");
                    let scale = window.scale_factor();
                    let px = img
                        .get_pixel(
                            ((button.x + button.width / 2.0) * scale).round() as u32,
                            (button.y * scale).round() as u32,
                        )
                        .0;
                    [px[0], px[1], px[2]]
                });
                assert_close(
                    border_rgb,
                    expected_focus_ring,
                    &format!("{theme:?}/{button_id} focus_visible border"),
                );
                assert!(session.press_key(key));
                session.shell(|view, _, cx| {
                    assert!(
                        matches!(view.cloud.dialog, Some(CloudDialog::EnableCloud)),
                        "{theme:?}/{button_id} {key} should open EnableCloud dialog"
                    );
                    view.cloud.dialog = None;
                    cx.notify();
                });
                session.run_until_parked();
            }

            // Binding a local writer switches WorkspaceStorage::of to Device and updates the
            // heading to `desktop_menu_local_workspace_title` across all three pages.
            session.shell(|view, _, cx| {
                let ws_id = view.state().store.active_workspace().id.clone();
                let local_session = std::sync::Arc::new(std::sync::Mutex::new(
                    affine_client::WorkspaceSession::new(
                        &ws_id,
                        "lin",
                        1,
                        affine_client::HostKind::Native,
                        "",
                        "",
                        1,
                    )
                    .expect("local workspace session"),
                ));
                view.state
                    .store
                    .bind_writer(crate::doc_store::SessionWriter::new(
                        ws_id,
                        local_session,
                        Default::default(),
                        1_000,
                    ));
                assert_eq!(
                    crate::settings_modal::WorkspaceStorage::of(view),
                    crate::settings_modal::WorkspaceStorage::Device
                );
                cx.notify();
            });
            session.run_until_parked();
            for (name, page, panel_id, _) in pages {
                session.click(page.id());
                session.run_until_parked();
                session.shell(|_, window, _| {
                    let text = window
                        .frame_snapshot()
                        .elements
                        .get(panel_id)
                        .unwrap_or_else(|| panic!("device/{name} missing panel {panel_id}"))
                        .text
                        .as_deref();
                    assert_eq!(
                        text,
                        Some(format!("{expected_device_title}\n{expected_hint}").as_str()),
                        "{theme:?}/{name} Device workspace must use local_workspace_title + Enable cloud hint"
                    );
                });
            }

            // Non-English locale (`fr`) renders the same localized CTA and Enable cloud hint on all three pages.
            if theme == ThemeMode::Light {
                let expected_fr =
                    affine_i18n::Key::ShellWorkbenchEnableCloud.t(ui_i18n::Locale::Fr);
                let expected_en =
                    affine_i18n::Key::ShellWorkbenchEnableCloud.t(ui_i18n::Locale::En);
                let expected_fr_hint =
                    affine_i18n::Key::SettingsCloudEnableCloudHint.t(ui_i18n::Locale::Fr);
                assert_ne!(expected_fr, expected_en);
                assert_ne!(expected_fr_hint, expected_hint);
                session.shell(|view, _, cx| {
                    view.set_display_language("fr", cx);
                });
                session.run_until_parked();
                for (name, page, panel_id, button_id) in pages {
                    session.click(page.id());
                    session.run_until_parked();
                    session.shell(|_, window, _| {
                        let elements = &window.frame_snapshot().elements;
                        let text = elements
                            .get(button_id)
                            .unwrap_or_else(|| panic!("fr/{name} missing button {button_id}"))
                            .text
                            .as_deref();
                        assert_eq!(
                            text,
                            Some(expected_fr),
                            "fr/{name} button must use localized ShellWorkbenchEnableCloud"
                        );
                        let panel_text = elements
                            .get(panel_id)
                            .unwrap_or_else(|| panic!("fr/{name} missing panel {panel_id}"))
                            .text
                            .as_deref()
                            .unwrap_or_default();
                        assert!(
                            panel_text.contains(expected_fr_hint),
                            "fr/{name} panel must use localized SettingsCloudEnableCloudHint: {panel_text:?}"
                        );
                    });
                }
                session.shell(|view, _, cx| {
                    view.set_display_language("en", cx);
                });
                session.run_until_parked();
            }

            // Read-only SQLite Backup workspace hides the local Enable Cloud panel on all three pages.
            #[cfg(not(target_family = "wasm"))]
            {
                session.shell(|view, _, cx| {
                    let ws_id = view.state().store.active_workspace().id.clone();
                    view.state.store.unbind_writer();
                    view.state.store.sqlite_backing =
                        Some(crate::sqlite_loader::SqliteLazyBacking::new(
                            std::path::PathBuf::from("readonly-backup.affine"),
                            ws_id,
                            0,
                        ));
                    assert_eq!(
                        crate::settings_modal::WorkspaceStorage::of(view),
                        crate::settings_modal::WorkspaceStorage::Backup
                    );
                    cx.notify();
                });
                session.run_until_parked();
                for (name, page, panel_id, button_id) in pages {
                    session.click(page.id());
                    session.run_until_parked();
                    session.shell(|_, window, _| {
                        let elements = &window.frame_snapshot().elements;
                        assert!(
                            !elements.contains_key(panel_id),
                            "{theme:?}/{name} Backup workspace must hide {panel_id}"
                        );
                        assert!(
                            !elements.contains_key(button_id),
                            "{theme:?}/{name} Backup workspace must hide {button_id}"
                        );
                    });
                }
                session.shell(|view, _, cx| {
                    view.state.store.sqlite_backing = None;
                    cx.notify();
                });
                session.run_until_parked();
            }

            // Cloud workspace hides the local Enable Cloud panel on all three pages.
            session.shell(|view, _, cx| {
                view.select_cloud_workspace(
                    test_scope(),
                    "ws-cloud".into(),
                    "Cloud Team".into(),
                    cx,
                );
            });
            session.run_until_parked();
            for (name, page, panel_id, button_id) in pages {
                session.click(page.id());
                session.run_until_parked();
                session.shell(|_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    assert!(
                        !elements.contains_key(panel_id),
                        "{theme:?}/{name} cloud workspace must hide {panel_id}"
                    );
                    assert!(
                        !elements.contains_key(button_id),
                        "{theme:?}/{name} cloud workspace must hide {button_id}"
                    );
                });
            }
        }
    }
}
