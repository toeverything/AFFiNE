//! End-to-end regression tests for desktop collaboration UI:
//! - Settings -> Workspace -> Members & Invite Accept modal
//! - Page Share Publish to web & physically isolated anonymous PublicDocReader
//! - Page History timeline, detached preview/diff, and forward-compensating restore

use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    future::poll_fn,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
};

use affine_client::{
    WorkspaceSession,
    auth::{
        AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError, VaultFuture,
    },
    enable_cloud::SourceFuture,
    host::PlatformKind,
    remote::{
        AcceptInviteOutcome, AccountProfile, CaptchaProof, CatalogPort, DocHistoryEntry,
        DocHistoryPage, DocHistoryPort, DocHistorySnapshot, DocPublicationPort, DocShareState,
        InviteConfirmationReason, InviteEntryStatus, InviteLinkInfo, InviteLinkTtl, InviteOutcome,
        InvitePreview, InviteToken, LoginExchange, LoginMethod, LoginPreflight, MemberInviteStatus,
        MemberPage, MemberQuery, MemberUserId, OAuthStart, PublicDocAddress, PublicDocBlob,
        PublicDocBundle, PublicDocHead, PublicDocReader, PublicDocSummary, PublicDocViewMode,
        Quota, RefreshAttempt, RemoteError, RemoteFuture, RemoteWorkspace, ServerProbe,
        ServerProbePort, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
        WorkspaceCapabilities, WorkspaceMember, WorkspaceMembersPort, WorkspaceRole,
    },
};
use affine_desktop::{
    DesktopAppState, DesktopShellView, DocViewMode, WorkspaceKind,
    cloud::{
        DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopCollabPorts,
        DesktopLocalCopyHost, DesktopMigration, DesktopSignInAction, InviteOutcomeKind,
        LeaveWorkspaceChoice, PUBLIC_SECTION_PAGE_SIZE, PublicReaderView,
    },
    doc_store::WorkspaceBucket,
    register_desktop_fonts,
};
use affine_store::{AccountScope, CanonicalOrigin, workspace_db::WorkspaceDb};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use playground::editor_session::{DocPoint, DocumentSelection};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform, HeadlessWindow,
    Keystroke, PlatformWindow, Window, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

fn origin() -> CanonicalOrigin {
    CanonicalOrigin::parse("https://app.affine.pro").unwrap()
}

fn scope(user_id: &str) -> AccountScope {
    AccountScope {
        origin: origin(),
        user_id: user_id.to_owned(),
    }
}

fn make_doc_snapshot(doc_id: &str, title: &str, paragraphs: &[&str]) -> Vec<u8> {
    let mut page = PageDocSession::new(doc_id, 1).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: title.to_owned(),
        },
        None,
        None,
        10,
    )
    .unwrap();
    page.add_block(
        "note-1",
        BlockSpec::Note {
            xywh: Some("[60,80,500,260]".into()),
        },
        Some("root"),
        None,
        11,
    )
    .unwrap();
    for (idx, text) in paragraphs.iter().enumerate() {
        page.add_block(
            &format!("p-{idx}"),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: (*text).to_owned(),
            },
            Some("note-1"),
            None,
            12 + idx as u64,
        )
        .unwrap();
    }
    page.encode_update_v1().unwrap()
}

fn make_root_update(ws_id: &str, doc_id: &str, title: &str) -> Vec<u8> {
    let mut db = WorkspaceDb::new(ws_id, affine_store::LOCAL_USER_ID, 1);
    db.initialize_meta().unwrap();
    db.create_page(
        affine_store::workspace_db::PageIdSource::Explicit(doc_id),
        title,
        100,
    )
    .unwrap();
    db.root().encode_update_v1().unwrap()
}

struct TestShell {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl TestShell {
    fn new() -> Self {
        Self::with_theme(ThemeMode::Light)
    }

    fn with_theme(theme: ThemeMode) -> Self {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let state = DesktopAppState::seed_showcase(theme, "2026-12-06");
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("window")
        });
        let window = platform.windows().into_iter().next().expect("window");
        window.request_frame();
        Self {
            platform,
            app,
            handle,
            window,
        }
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> R,
    ) -> R {
        let out = self
            .app
            .update(|cx| self.handle.update(cx, f).expect("update"));
        self.platform.run_until_parked();
        self.window.request_frame();
        out
    }

    fn run_parked(&self) {
        self.platform.run_until_parked();
        self.window.request_frame();
    }
}

#[derive(Clone, Default)]
struct MockCloud {
    inner: Rc<RefCell<MockCloudInner>>,
}

#[derive(Default)]
struct MockCloudInner {
    vault: BTreeMap<AccountScope, AccountCredentials>,
    sign_in_user: String,
    workspace_sessions: BTreeMap<(AccountScope, String), Arc<Mutex<WorkspaceSession>>>,
    workspace_queues: BTreeMap<(AccountScope, String), affine_desktop::doc_store::PendingUpdates>,
    workspace_docs: BTreeMap<(AccountScope, String), Vec<(String, String, Vec<u8>)>>,
    persisted_local_copies: Vec<(AccountScope, String, String, String, usize)>,
    sqlite_copy_path: Option<std::path::PathBuf>,
    persist_copy_gate: Option<Gate>,
    fail_copy: bool,
    workspace_open_gate: Option<Gate>,
}

impl MockCloud {
    fn new(sign_in_user: &str) -> Self {
        let this = Self::default();
        this.inner.borrow_mut().sign_in_user = sign_in_user.to_owned();
        this
    }

    fn add_signed_in_account(&self, user_id: &str) {
        let s = scope(user_id);
        self.inner.borrow_mut().vault.insert(
            s.clone(),
            AccountCredentials {
                scope: s,
                generation: 1,
                session_epoch: 1,
                session: SessionInfo {
                    id: format!("sess-{user_id}"),
                    device_name: None,
                    expires_at_ms: None,
                    ..Default::default()
                },
                credential: StoredCredential::Tokens {
                    access_token: format!("access-{user_id}"),
                    refresh_token: format!("refresh-{user_id}"),
                    access_expires_at_ms: None,
                },
                session_expired: false,
                pending_refresh: None,
            },
        );
    }

    fn controller(&self) -> DesktopCloud {
        DesktopCloud::new(
            PlatformKind::Desktop,
            origin(),
            Box::new(self.clone()),
            Box::new(self.clone()),
            Box::new(self.clone()),
        )
    }
}

impl SessionPort for MockCloud {
    fn preflight<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(async {
            Ok(LoginPreflight {
                attempt_id: "att-1".into(),
                methods: vec![LoginMethod::Password],
            })
        })
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async { Ok("chal".into()) })
    }

    fn send_magic_link<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<&'a str>,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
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
        let user = self.inner.borrow().sign_in_user.clone();
        Box::pin(async move {
            Ok(SessionGrant {
                scope: scope(&user),
                session: SessionInfo {
                    id: format!("sess-{user}"),
                    device_name: None,
                    expires_at_ms: None,
                    ..Default::default()
                },
                credentials: SessionCredentials::Tokens {
                    access_token: "tok".into(),
                    refresh_token: "ref".into(),
                    access_expires_at_ms: None,
                },
            })
        })
    }

    fn refresh<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }

    fn sign_out<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

impl CatalogPort for MockCloud {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        Box::pin(async {
            Ok(vec![RemoteWorkspace {
                id: "ws-team".into(),
                name: "Team Space".into(),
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

    fn account_profile<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        let id = scope.user_id.clone();
        Box::pin(async move {
            Ok(AccountProfile {
                id: id.clone(),
                email: Some(format!("{id}@example.com")),
                name: Some(id),
                avatar_url: None,
            })
        })
    }

    fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
}

unsupported_settings_ports!(MockCloud);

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
        Box::pin(async { Ok(self.inner.borrow().vault.keys().cloned().collect()) })
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        Box::pin(async move {
            self.inner
                .borrow()
                .vault
                .get(scope)
                .cloned()
                .ok_or(VaultError::NotFound)
        })
    }

    fn compare_and_swap(
        &mut self,
        expected: Option<u64>,
        next: AccountCredentials,
    ) -> VaultFuture<'_, ()> {
        Box::pin(async move {
            let mut inner = self.inner.borrow_mut();
            let current = inner.vault.get(&next.scope).map(|r| r.generation);
            if current != expected {
                return Err(VaultError::GenerationConflict { current });
            }
            inner.vault.insert(next.scope.clone(), next);
            Ok(())
        })
    }

    fn remove<'a>(&'a mut self, scope: &'a AccountScope, _: u64) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            self.inner.borrow_mut().vault.remove(scope);
            Ok(())
        })
    }
}

impl DesktopCloudHost for MockCloud {
    fn apply_account_effect<'a>(&'a mut self, _: AuthEffect, _: i64) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async { Ok(0) })
    }

    fn open_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        let key = (scope.clone(), workspace_id.to_owned());
        let session = self
            .inner
            .borrow_mut()
            .workspace_sessions
            .entry(key.clone())
            .or_insert_with(|| {
                Arc::new(Mutex::new(
                    WorkspaceSession::new(
                        workspace_id,
                        &scope.user_id,
                        1,
                        affine_client::HostKind::Native,
                        "srv",
                        scope.origin.as_str(),
                        100,
                    )
                    .unwrap(),
                ))
            })
            .clone();
        let queue = self
            .inner
            .borrow_mut()
            .workspace_queues
            .entry(key.clone())
            .or_default()
            .clone();
        let mut bucket = WorkspaceBucket::empty_for_workspace(workspace_id).unwrap();
        let seeded = self
            .inner
            .borrow()
            .workspace_docs
            .get(&key)
            .cloned()
            .unwrap_or_default();
        for (doc_id, title, bytes) in seeded {
            let mut page = PageDocSession::new(&doc_id, 1).unwrap();
            page.apply_remote_update_v1(&bytes).unwrap();
            let _ = bucket.directory.db_mut().create_page(
                affine_store::workspace_db::PageIdSource::Explicit(&doc_id),
                &title,
                100,
            );
            let snapshot = page.read_page_snapshot_arc().unwrap();
            let revision = page.revision();
            let mut entry = affine_desktop::doc_store::LiveDocEntry::loaded(
                affine_desktop::DesktopDocMeta {
                    id: doc_id.clone(),
                    title,
                    summary: String::new(),
                    default_mode: affine_store::directory::DocMode::Page,
                    page_width: None,
                    is_favorite: false,
                    trashed: false,
                    tags: Vec::new(),
                    journal_date: None,
                    updated_date_ms: None,
                    updated_at_ms: 100,
                    outgoing_refs: Vec::new(),
                },
                page,
                snapshot,
                affine_desktop::doc_store::DocHydrationState::Hydrated,
            );
            entry.revision = revision;
            bucket.docs.insert(doc_id, entry);
        }
        let _ = bucket.directory.db_mut().drain_pending_updates();
        let gate = self.inner.borrow().workspace_open_gate.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            Ok(DesktopCloudWorkspace {
                session,
                editor_updates: queue,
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
        Box::pin(async { Err(affine_client::ClientError::Store("unused".into())) })
    }

    fn oauth_redirect_uri<'a>(&'a mut self) -> SourceFuture<'a, String> {
        Box::pin(async { Ok("http://127.0.0.1/cb".into()) })
    }

    fn open_authorization_url<'a>(&'a mut self, _: &'a str, _: &'a str) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl DesktopLocalCopyHost for MockCloud {
    fn persist_local_copy<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        remote_workspace_id: &'a str,
        local_copy_id: &'a str,
        local_name: &'a str,
        docs: &'a [(String, Vec<u8>)],
        blobs: &'a [(String, String, Vec<u8>)],
    ) -> SourceFuture<'a, ()> {
        let mut inner = self.inner.borrow_mut();
        inner.persisted_local_copies.push((
            scope.clone(),
            remote_workspace_id.to_owned(),
            local_copy_id.to_owned(),
            local_name.to_owned(),
            docs.len(),
        ));
        let path = inner.sqlite_copy_path.clone();
        let gate = inner.persist_copy_gate.clone();
        let fail = inner.fail_copy;
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            if fail {
                return Err(affine_client::ClientError::Store(
                    "Cannot store the copy".into(),
                ));
            }
            if let Some(path) = path {
                write_workspace_sqlite(&path, local_copy_id, docs, &[], blobs)
                    .map_err(|error| affine_client::ClientError::Store(error.to_string()))?;
            }
            Ok(())
        })
    }
}

#[derive(Clone, Default)]
struct Gate(Rc<RefCell<(bool, Option<Waker>)>>);

impl Gate {
    async fn wait(&self) {
        poll_fn(|cx| {
            let mut state = self.0.borrow_mut();
            if state.0 {
                Poll::Ready(())
            } else {
                state.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }

    fn open(&self) {
        let waker = {
            let mut state = self.0.borrow_mut();
            state.0 = true;
            state.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

#[derive(Clone, Default)]
struct MockMembersPort {
    inner: Rc<RefCell<MockMembersInner>>,
}

struct MockMembersInner {
    caps: WorkspaceCapabilities,
    members: Vec<WorkspaceMember>,
    invite_link: Option<InviteLinkInfo>,
    preview_calls: usize,
    accept_result: Result<MemberInviteStatus, RemoteError>,
    preview_workspace_name: Option<String>,
    left_calls: Vec<(AccountScope, String)>,
    member_writes: Vec<String>,
    accept_calls: Vec<(AccountScope, String)>,
    confirm_calls: Vec<(AccountScope, String)>,
    pending_reason: Option<InviteConfirmationReason>,
    confirmation_results: VecDeque<Result<AcceptInviteOutcome, RemoteError>>,
    accept_gate: Option<Gate>,
    leave_gate: Option<Gate>,
    leave_result: Result<(), RemoteError>,
}

impl Default for MockMembersInner {
    fn default() -> Self {
        Self {
            caps: WorkspaceCapabilities {
                users_read: true,
                users_manage: true,
                administrators_manage: true,
                transfer_owner: false,
                is_owner: false,
                is_admin: true,
                seat_limit: None,
                member_count: 25,
                is_team: false,
                is_selfhosted: true,
            },
            members: (0..25)
                .map(|i| WorkspaceMember {
                    user_id: Some(format!("u-{i}")),
                    email: Some(format!("member{i}@example.com")),
                    name: Some(format!("Member {i}")),
                    avatar_url: None,
                    role: if i == 0 {
                        WorkspaceRole::Owner
                    } else {
                        WorkspaceRole::Collaborator
                    },
                    status: MemberInviteStatus::Accepted,
                    created_at_ms: Some(1_700_000_000_000 + i as i64),
                    has_password: Some(true),
                })
                .collect(),
            invite_link: None,
            preview_calls: 0,
            accept_result: Ok(MemberInviteStatus::Accepted),
            preview_workspace_name: Some("Design Team".into()),
            left_calls: Vec::new(),
            member_writes: Vec::new(),
            accept_calls: Vec::new(),
            confirm_calls: Vec::new(),
            pending_reason: None,
            confirmation_results: VecDeque::new(),
            accept_gate: None,
            leave_gate: None,
            leave_result: Ok(()),
        }
    }
}

impl WorkspaceMembersPort for MockMembersPort {
    fn workspace_capabilities<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        let caps = self.inner.borrow().caps.clone();
        Box::pin(async move { Ok(caps) })
    }

    fn list_members<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        query: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        let all = self.inner.borrow().members.clone();
        Box::pin(async move {
            let start = (query.skip as usize).min(all.len());
            let end = start.saturating_add(query.take as usize).min(all.len());
            Ok(MemberPage {
                members: all[start..end].to_vec(),
                total_count: all.len() as u32,
                has_more: end < all.len(),
            })
        })
    }

    fn invite_by_emails<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        emails: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        let out = emails
            .iter()
            .map(|e| InviteOutcome {
                email: e.clone(),
                status: InviteEntryStatus::Invited,
            })
            .collect();
        Box::pin(async move { Ok(out) })
    }

    fn get_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        let link = self.inner.borrow().invite_link.clone();
        Box::pin(async move { Ok(link) })
    }

    fn create_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        ws: &'a str,
        ttl: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        let info = InviteLinkInfo {
            link: format!("https://app.affine.pro/invite/{ws}/{ttl:?}"),
            expire_at_ms: 1_800_000_000_000,
        };
        self.inner.borrow_mut().invite_link = Some(info.clone());
        Box::pin(async move { Ok(info) })
    }

    fn revoke_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, ()> {
        self.inner.borrow_mut().invite_link = None;
        Box::pin(async { Ok(()) })
    }

    fn preview_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        self.inner.borrow_mut().preview_calls += 1;
        let ws_name = self.inner.borrow().preview_workspace_name.clone();
        Box::pin(async move {
            Ok(InvitePreview {
                workspace_id: "ws-invited".into(),
                workspace_name: ws_name,
                inviter_name: Some("Lin".into()),
                email: Some("alice@example.com".into()),
                status: None,
            })
        })
    }

    fn accept_invite<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        let mut inner = self.inner.borrow_mut();
        inner
            .accept_calls
            .push((scope.clone(), token.as_str().into()));
        let res = inner.accept_result.clone();
        let gate = inner.accept_gate.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            res
        })
    }

    fn accept_invite_outcome<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
        workspace_id: Option<&'a str>,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        let pending = self.inner.borrow_mut().pending_reason.take();
        Box::pin(async move {
            assert_eq!(workspace_id, Some("ws-invited"));
            let status = self.accept_invite(scope, token).await?;
            Ok(pending.map_or_else(
                || AcceptInviteOutcome::from_status("ws-invited", status),
                |reason| {
                    AcceptInviteOutcome::pending_confirmation(
                        scope.clone(),
                        "ws-invited",
                        reason,
                        None,
                    )
                },
            ))
        })
    }

    fn confirm_invite_acceptance<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        _: &'a InviteToken,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        let mut inner = self.inner.borrow_mut();
        inner
            .confirm_calls
            .push((scope.clone(), workspace_id.into()));
        let result = inner.confirmation_results.pop_front().unwrap();
        Box::pin(async move { result })
    }

    fn approve_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        user: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.inner
            .borrow_mut()
            .member_writes
            .push(format!("approve {}", user.0));
        Box::pin(async { Ok(()) })
    }

    fn update_member_role<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        user: &'a MemberUserId,
        role: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        self.inner
            .borrow_mut()
            .member_writes
            .push(format!("role {} {role:?}", user.0));
        Box::pin(async { Ok(()) })
    }

    fn transfer_ownership<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        user: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.inner
            .borrow_mut()
            .member_writes
            .push(format!("transfer {}", user.0));
        Box::pin(async { Ok(()) })
    }

    fn revoke_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        user: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.inner
            .borrow_mut()
            .member_writes
            .push(format!("remove {}", user.0));
        Box::pin(async { Ok(()) })
    }

    fn leave_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        ws: &'a str,
    ) -> RemoteFuture<'a, ()> {
        let mut inner = self.inner.borrow_mut();
        inner.left_calls.push((scope.clone(), ws.to_owned()));
        let gate = inner.leave_gate.clone();
        let result = inner.leave_result.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            result
        })
    }
}

#[derive(Clone)]
struct MockPublicationPort {
    inner: Rc<RefCell<MockPublicationInner>>,
}

struct MockPublicationInner {
    state: DocShareState,
    fail_doc_id: Option<String>,
    publish_calls: usize,
    revoke_calls: usize,
}

impl MockPublicationPort {
    fn new(state: DocShareState) -> Self {
        Self {
            inner: Rc::new(RefCell::new(MockPublicationInner {
                state,
                fail_doc_id: None,
                publish_calls: 0,
                revoke_calls: 0,
            })),
        }
    }
}

impl DocPublicationPort for MockPublicationPort {
    fn get_doc_share_state<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        let inner = self.inner.borrow();
        if inner.fail_doc_id.as_deref() == Some(doc_id) {
            return Box::pin(async { Err(RemoteError::TransientNetwork) });
        }
        let state = inner.state.clone();
        Box::pin(async move { Ok(state) })
    }

    fn publish_doc<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        mode: PublicDocViewMode,
    ) -> RemoteFuture<'a, DocShareState> {
        let mut inner = self.inner.borrow_mut();
        inner.publish_calls += 1;
        inner.state.public = true;
        inner.state.mode = mode;
        let state = inner.state.clone();
        Box::pin(async move { Ok(state) })
    }

    fn revoke_public_doc<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        let mut inner = self.inner.borrow_mut();
        inner.revoke_calls += 1;
        inner.state.public = false;
        let state = inner.state.clone();
        Box::pin(async move { Ok(state) })
    }

    fn list_public_docs<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[derive(Clone, Default)]
struct MockPublicReader {
    inner: Rc<RefCell<MockPublicReaderInner>>,
}

#[derive(Default)]
struct MockPublicReaderInner {
    bundles: BTreeMap<String, Result<PublicDocBundle, RemoteError>>,
    blobs: BTreeMap<String, PublicDocBlob>,
    yield_once_for: Option<String>,
    fetched_docs: Vec<String>,
    fetched_blobs: Vec<String>,
}

impl PublicDocReader for MockPublicReader {
    fn head_public_doc<'a>(
        &'a mut self,
        _: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocHead> {
        Box::pin(async {
            Ok(PublicDocHead {
                mode: PublicDocViewMode::Page,
                etag: None,
            })
        })
    }

    fn fetch_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocBundle> {
        let doc_id = address.doc_id.clone();
        let should_yield = self.inner.borrow().yield_once_for.as_deref() == Some(doc_id.as_str());
        let inner = self.inner.clone();
        Box::pin(async move {
            if should_yield {
                let mut first = true;
                poll_fn(|cx| {
                    if std::mem::take(&mut first) {
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    } else {
                        Poll::Ready(())
                    }
                })
                .await;
            }
            let mut guard = inner.borrow_mut();
            guard.fetched_docs.push(doc_id.clone());
            guard
                .bundles
                .get(&doc_id)
                .cloned()
                .unwrap_or(Err(RemoteError::PermissionRevoked))
        })
    }

    fn fetch_public_blob<'a>(
        &'a mut self,
        _: &'a PublicDocAddress,
        key: &'a str,
    ) -> RemoteFuture<'a, PublicDocBlob> {
        let mut guard = self.inner.borrow_mut();
        guard.fetched_blobs.push(key.to_owned());
        let blob = guard
            .blobs
            .get(key)
            .cloned()
            .ok_or(RemoteError::PermissionRevoked);
        Box::pin(async move { blob })
    }
}

#[derive(Clone, Default)]
struct MockHistoryPort {
    inner: Rc<RefCell<MockHistoryInner>>,
}

#[derive(Default)]
struct MockHistoryInner {
    pages: Vec<DocHistoryPage>,
    cursors_seen: Vec<Option<String>>,
    snapshots: BTreeMap<String, DocHistorySnapshot>,
    yield_once_token: Option<String>,
    yield_list_for_doc: Option<String>,
    tag_editor_with_doc_id: bool,
    archive_calls: usize,
    fail_archive: bool,
}

impl DocHistoryPort for MockHistoryPort {
    fn list_doc_histories<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        doc_id: &'a str,
        before: Option<&'a str>,
        _: u32,
    ) -> RemoteFuture<'a, DocHistoryPage> {
        let mut inner = self.inner.borrow_mut();
        inner.cursors_seen.push(before.map(ToOwned::to_owned));
        let idx = if before.is_none() { 0 } else { 1 };
        let mut page = inner.pages.get(idx).cloned().unwrap_or(DocHistoryPage {
            entries: Vec::new(),
            has_more: false,
        });
        if inner.tag_editor_with_doc_id {
            for entry in &mut page.entries {
                entry.editor_name = Some(doc_id.to_owned());
            }
        }
        let should_yield = inner.yield_list_for_doc.as_deref() == Some(doc_id);
        Box::pin(async move {
            if should_yield {
                let mut first = true;
                poll_fn(|cx| {
                    if std::mem::take(&mut first) {
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    } else {
                        Poll::Ready(())
                    }
                })
                .await;
            }
            Ok(page)
        })
    }

    fn fetch_history_snapshot<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, DocHistorySnapshot> {
        let token = entry.opaque_version_token.clone();
        let should_yield = self.inner.borrow().yield_once_token.as_deref() == Some(token.as_str());
        let snapshot = self
            .inner
            .borrow()
            .snapshots
            .get(&token)
            .cloned()
            .ok_or(RemoteError::Protocol("missing snapshot".into()));
        Box::pin(async move {
            if should_yield {
                let mut first = true;
                poll_fn(|cx| {
                    if std::mem::take(&mut first) {
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    } else {
                        Poll::Ready(())
                    }
                })
                .await;
            }
            snapshot
        })
    }

    fn archive_before_recover<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, ()> {
        let mut inner = self.inner.borrow_mut();
        inner.archive_calls += 1;
        let result = if inner.fail_archive {
            Err(RemoteError::Protocol("Archive unavailable".into()))
        } else {
            Ok(())
        };
        Box::pin(async move { result })
    }
}

#[test]
fn members_pagination_invite_links_and_multi_account_unique_local_copy_leave() {
    let shell = TestShell::new();
    let cloud = MockCloud::new("alice");
    cloud.add_signed_in_account("alice");
    cloud.add_signed_in_account("bob");
    let members_port = MockMembersPort::default();

    let alice_scope = scope("alice");
    let bob_scope = scope("bob");
    let alice_doc = make_doc_snapshot("doc-alice", "Alice Draft", &["Alice unsynced note"]);
    let bob_doc = make_doc_snapshot("doc-bob", "Bob Draft", &["Bob unsynced note"]);
    {
        let mut inner = cloud.inner.borrow_mut();
        inner.workspace_docs.insert(
            (alice_scope.clone(), "ws-team".into()),
            vec![("doc-alice".into(), "Alice Draft".into(), alice_doc.clone())],
        );
        inner.workspace_docs.insert(
            (bob_scope.clone(), "ws-team".into()),
            vec![("doc-bob".into(), "Bob Draft".into(), bob_doc.clone())],
        );
        inner
            .workspace_queues
            .entry((alice_scope.clone(), "ws-team".into()))
            .or_default()
            .lock()
            .unwrap()
            .push_back(("doc-alice".into(), alice_doc));
        inner
            .workspace_queues
            .entry((bob_scope.clone(), "ws-team".into()))
            .or_default()
            .lock()
            .unwrap()
            .push_back(("doc-bob".into(), bob_doc));
    }

    shell.update(|view, _, cx| {
        view.attach_cloud(cloud.controller(), cx);
        view.attach_collab_ports(
            DesktopCollabPorts {
                members: Some(Box::new(members_port.clone())),
                local_copy_host: Some(Box::new(cloud.clone())),
                ..Default::default()
            },
            cx,
        );
    });

    // Mount Bob's ws-team first, then Alice's ws-team (same remote workspace_id!).
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(bob_scope.clone(), "ws-team".into(), "Team Space".into(), cx);
    });
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(
            alice_scope.clone(),
            "ws-team".into(),
            "Team Space".into(),
            cx,
        );
    });

    // 1. Pagination, email invite, invite link TTL/create/revoke, zero paywall.
    shell.update(|view, _, cx| {
        view.load_workspace_members(true, cx);
    });
    shell.update(|view, _, cx| {
        let m = &view.collab_state().members;
        assert_eq!(m.members().len(), 20);
        assert!(m.capabilities().unwrap().seat_limit.is_none());
        view.load_workspace_members(false, cx);
    });
    shell.update(|view, _, cx| {
        assert_eq!(view.collab_state().members.members().len(), 25);
        view.invite_members_by_emails("new@example.com".into(), cx);
    });
    shell.update(|view, _, cx| {
        assert!(
            view.collab_state()
                .members
                .notice()
                .is_some_and(|n| n.contains("Sent 1 invitation")),
            "same-workspace reload after invite must preserve notice"
        );
        assert_eq!(view.collab_state().members.invite_outcomes().len(), 1);
        view.set_invite_link_ttl(InviteLinkTtl::OneMonth, cx);
        view.create_workspace_invite_link(cx);
    });
    shell.update(|view, _, cx| {
        assert!(
            view.collab_state()
                .members
                .invite_link()
                .unwrap()
                .link
                .contains("OneMonth")
        );
        view.revoke_workspace_invite_link(cx);
    });
    shell.update(|view, _, _| {
        assert!(view.collab_state().members.invite_link().is_none());
    });

    // 2. Pitfall #1: Alice leaves ws-team with unsynced edits -> SaveLocalCopyThenLeave.
    shell.update(|view, _, cx| {
        view.request_leave_workspace(cx);
    });
    shell.update(|view, _, cx| {
        view.resolve_leave_workspace(LeaveWorkspaceChoice::SaveLocalCopyThenLeave, cx);
    });
    shell.update(|view, _, cx| {
        let copies = &cloud.inner.borrow().persisted_local_copies;
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].0, alice_scope);
        assert_eq!(copies[0].2, "ws-team-local");
        assert!(
            view.state()
                .store
                .workspaces
                .iter()
                .any(|w| w.id == "ws-team-local" && w.kind == WorkspaceKind::Local)
        );
        assert_eq!(
            members_port.inner.borrow().left_calls,
            vec![(alice_scope.clone(), "ws-team".into())]
        );
        // Bob's ws-team must still be intact! Switch to Bob's ws-team and leave with local copy too.
        view.select_cloud_workspace(bob_scope.clone(), "ws-team".into(), "Team Space".into(), cx);
    });
    shell.update(|view, _, cx| {
        view.load_workspace_members(true, cx);
    });
    shell.update(|view, _, cx| {
        view.request_leave_workspace(cx);
    });
    shell.update(|view, _, cx| {
        view.resolve_leave_workspace(LeaveWorkspaceChoice::SaveLocalCopyThenLeave, cx);
    });
    shell.update(|view, _, _| {
        let copies = &cloud.inner.borrow().persisted_local_copies;
        assert_eq!(copies.len(), 2);
        assert_eq!(copies[1].0, bob_scope);
        assert_eq!(copies[1].2, "ws-team-local-2");
        let ids: Vec<&str> = view
            .state()
            .store
            .workspaces
            .iter()
            .map(|w| w.id.as_str())
            .collect();
        assert!(ids.contains(&"ws-team-local"));
        assert!(ids.contains(&"ws-team-local-2"));
        // Verify both drafts are openable with distinct content.
        let alice_idx = view
            .state()
            .store
            .workspaces
            .iter()
            .position(|w| w.id == "ws-team-local")
            .unwrap();
        let bob_idx = view
            .state()
            .store
            .workspaces
            .iter()
            .position(|w| w.id == "ws-team-local-2")
            .unwrap();
        view.state_mut().switch_workspace(alice_idx);
        assert!(view.state().store.get_doc("doc-alice").is_some());
        view.state_mut().switch_workspace(bob_idx);
        assert!(view.state().store.get_doc("doc-bob").is_some());
    });

    // 3. Pitfall #2: Signed-out invite -> sign-in return -> auto preview -> accept flow.
    let fresh = TestShell::new();
    let fresh_cloud = MockCloud::new("alice");
    let fresh_members = MockMembersPort::default();
    fresh_members.inner.borrow_mut().preview_workspace_name = Some(String::new());
    fresh.update(|view, _, cx| {
        view.attach_cloud(fresh_cloud.controller(), cx);
        view.attach_collab_ports(
            DesktopCollabPorts {
                members: Some(Box::new(fresh_members.clone())),
                ..Default::default()
            },
            cx,
        );
        view.open_invite(origin(), InviteToken::new("tok-123"), cx);
    });
    fresh.update(|view, _, _| {
        let invite = view.collab_state().invite.as_ref().unwrap();
        assert!(!invite.loading, "signed-out invite must never show Loading");
        assert!(!invite.show_loading());
        assert_eq!(fresh_members.inner.borrow().preview_calls, 0);
    });

    fresh.update(|view, _, cx| {
        view.start_sign_in_for_invite(cx);
        view.submit_cloud_sign_in(DesktopSignInAction::Email("alice@example.com".into()), cx);
    });
    fresh.update(|view, _, cx| {
        view.submit_cloud_sign_in(DesktopSignInAction::Password("secret".into()), cx);
    });
    fresh.run_parked();
    fresh.update(|view, _, cx| {
        let invite = view
            .collab_state()
            .invite
            .as_ref()
            .expect("invite reopened");
        assert_eq!(fresh_members.inner.borrow().preview_calls, 1);
        assert_eq!(invite.preview.as_ref().unwrap().status, None);
        view.accept_current_invite(cx);
    });
    fresh.update(|view, _, _| {
        let invite = view.collab_state().invite.as_ref().unwrap();
        assert_eq!(
            invite.outcome,
            Some(InviteOutcomeKind::Accepted(Some(String::new())))
        );
    });
}

#[test]
fn share_access_menu_publishes_and_revokes_with_one_copy_control() -> anyhow::Result<()> {
    use anyhow::Context as _;

    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        const DOC: &str = "doc-share";
        let shell = TestShell::with_theme(theme);
        let cloud = MockCloud::new("lin");
        cloud.add_signed_in_account("lin");
        cloud.inner.borrow_mut().workspace_docs.insert(
            (scope("lin"), "ws-team".into()),
            vec![(
                DOC.into(),
                "Team handbook".into(),
                make_doc_snapshot(DOC, "Team handbook", &["Share this guide with the team."]),
            )],
        );
        let publication = MockPublicationPort::new(DocShareState {
            doc_id: DOC.into(),
            public: false,
            mode: PublicDocViewMode::Page,
            can_publish: true,
            can_unpublish: true,
        });
        shell.update(|view, _, cx| {
            view.attach_cloud(cloud.controller(), cx);
            view.attach_collab_ports(
                DesktopCollabPorts {
                    publication: Some(Box::new(publication.clone())),
                    ..Default::default()
                },
                cx,
            );
        });
        shell.update(|view, _, cx| {
            view.select_cloud_workspace(scope("lin"), "ws-team".into(), "Team Space".into(), cx);
        });
        shell.update(|view, _, cx| {
            view.state_mut().open_doc_in_active_pane(DOC);
            cx.notify();
        });
        let click = |id: &str| -> anyhow::Result<()> {
            let b = shell
                .update(|_, window, _| window.frame_snapshot().elements.get(id).map(|el| el.bounds))
                .with_context(|| format!("Find {id}"))?;
            shell
                .window
                .simulate_click(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
            shell.run_parked();
            Ok(())
        };
        click("desktop.topbar.share")?;
        click("desktop.header.share.publish_toggle")?;
        if let Some(dir) = std::env::var_os("AFFINE_SHELL_EVIDENCE") {
            shell
                .update(|_, window, _| window.render_to_image())?
                .save(std::path::Path::new(&dir).join(format!("share-{name}.png")))?;
        }
        click("desktop.header.share.access.true")?;
        assert_eq!(publication.inner.borrow().publish_calls, 1);
        assert_eq!(
            publication.inner.borrow().state.mode,
            PublicDocViewMode::Page
        );
        shell.update(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.header.share.copy"));
            assert!(!elements.contains_key("desktop.header.share.copy_public"));
        });
        click("desktop.header.share.copy")?;
        let clipboard = || {
            shell
                .app
                .update(|app| app.read_from_clipboard().and_then(|item| item.text()))
        };
        assert_eq!(
            clipboard().as_deref(),
            Some("https://app.affine.pro/workspace/ws-team/doc-share")
        );
        assert_eq!(publication.inner.borrow().publish_calls, 1);
        assert_eq!(publication.inner.borrow().revoke_calls, 0);
        click("desktop.header.share.publish_toggle")?;
        click("desktop.header.share.access.false")?;
        assert_eq!(publication.inner.borrow().revoke_calls, 1);

        let escape = Keystroke::parse("escape").expect("Escape key");
        shell.app.update(|cx| {
            ui::AnyWindowHandle::from(shell.handle).update(cx, |_, window, cx| {
                window.dispatch_keystroke(escape, cx);
            })
        })?;
        shell.update(|view, _, cx| {
            view.state_mut()
                .open_doc_in_active_pane_with_mode(DOC, Some(DocViewMode::Edgeless));
            cx.notify();
        });
        click("desktop.topbar.share")?;
        click("desktop.header.share.publish_toggle")?;
        click("desktop.header.share.access.true")?;
        assert_eq!(
            publication.inner.borrow().state.mode,
            PublicDocViewMode::Edgeless
        );
        click("desktop.header.share.copy")?;
        assert_eq!(
            clipboard().as_deref(),
            Some("https://app.affine.pro/workspace/ws-team/doc-share?mode=edgeless")
        );
        assert_eq!(publication.inner.borrow().publish_calls, 2);
        assert_eq!(publication.inner.borrow().revoke_calls, 1);
    }
    Ok(())
}

#[test]
fn share_publish_three_layer_permission_gate_and_anonymous_public_reader() {
    let shell = TestShell::new();
    let cloud = MockCloud::new("alice");
    cloud.add_signed_in_account("alice");
    // Published doc where user has can_unpublish = true, can_publish = false!
    let pub_port = MockPublicationPort::new(DocShareState {
        doc_id: "doc-arch".into(),
        public: true,
        mode: PublicDocViewMode::Page,
        can_publish: false,
        can_unpublish: true,
    });
    let reader_port = MockPublicReader::default();

    // Seed bundles: valid 405-paragraph doc, corrupt doc, root-title fallback doc, and B doc.
    let long_paras: Vec<String> = (1..=405)
        .map(|i| format!("Section paragraph #{i}"))
        .collect();
    let long_refs: Vec<&str> = long_paras.iter().map(String::as_str).collect();
    let long_bytes = make_doc_snapshot("doc-long", "Long Public Guide", &long_refs);
    let fallback_bytes = make_doc_snapshot("doc-fallback", "", &["Fallback body"]);
    let fallback_root = make_root_update("ws-pub", "doc-fallback", "Root Fallback Title");
    let doc_b_bytes = make_doc_snapshot("doc-b", "Document B", &["Latest destination"]);

    {
        let mut inner = reader_port.inner.borrow_mut();
        inner.yield_once_for = Some("doc-long".into());
        inner.bundles.insert(
            "doc-long".into(),
            Ok(PublicDocBundle {
                address: PublicDocAddress {
                    origin: origin(),
                    workspace_id: "ws-pub".into(),
                    doc_id: "doc-long".into(),
                },
                mode: PublicDocViewMode::Page,
                doc_update_v1: long_bytes,
                public_root_update_v1: None,
            }),
        );
        inner.bundles.insert(
            "doc-b".into(),
            Ok(PublicDocBundle {
                address: PublicDocAddress {
                    origin: origin(),
                    workspace_id: "ws-pub".into(),
                    doc_id: "doc-b".into(),
                },
                mode: PublicDocViewMode::Edgeless,
                doc_update_v1: doc_b_bytes,
                public_root_update_v1: None,
            }),
        );
        inner.bundles.insert(
            "doc-corrupt".into(),
            Ok(PublicDocBundle {
                address: PublicDocAddress {
                    origin: origin(),
                    workspace_id: "ws-pub".into(),
                    doc_id: "doc-corrupt".into(),
                },
                mode: PublicDocViewMode::Page,
                doc_update_v1: vec![0xFF, 0x00, 0x13, 0x37],
                public_root_update_v1: None,
            }),
        );
        inner.bundles.insert(
            "doc-fallback".into(),
            Ok(PublicDocBundle {
                address: PublicDocAddress {
                    origin: origin(),
                    workspace_id: "ws-pub".into(),
                    doc_id: "doc-fallback".into(),
                },
                mode: PublicDocViewMode::Page,
                doc_update_v1: fallback_bytes,
                public_root_update_v1: Some(fallback_root),
            }),
        );
        inner.blobs.insert(
            "blob-1".into(),
            PublicDocBlob {
                bytes: vec![1, 2, 3, 4],
                content_type: Some("image/png".into()),
            },
        );
    }

    shell.update(|view, _, cx| {
        view.attach_cloud(cloud.controller(), cx);
        view.attach_collab_ports(
            DesktopCollabPorts {
                publication: Some(Box::new(pub_port.clone())),
                public_reader: Some(Box::new(reader_port.clone())),
                ..Default::default()
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(scope("alice"), "ws-team".into(), "Team Space".into(), cx);
    });

    // 0. Pitfall #3: can_publish=false, can_unpublish=true blocks mode switch (0 RPC), allows unpublish.
    shell.update(|view, _, cx| {
        view.load_doc_share_state("doc-arch", cx);
    });
    shell.update(|view, _, cx| {
        assert!(!view.collab_state().share.can_change_mode());
        assert!(view.collab_state().share.can_toggle());
        assert!(!view.set_doc_publication_mode(PublicDocViewMode::Edgeless, cx));
        assert_eq!(pub_port.inner.borrow().publish_calls, 0);
        assert!(view.toggle_doc_publication(cx));
    });
    shell.update(|view, _, cx| {
        assert_eq!(pub_port.inner.borrow().revoke_calls, 1);
        assert!(!view.collab_state().share.doc_share_state().unwrap().public);
        // Now unpublished with can_publish = false -> toggle must be blocked with 0 RPC!
        assert!(!view.collab_state().share.can_toggle());
        assert!(!view.toggle_doc_publication(cx));
        assert_eq!(pub_port.inner.borrow().publish_calls, 0);
    });

    // 1. Rapid A -> B switch while A yields: B must win cleanly, never Unavailable!
    let addr_a = PublicDocAddress {
        origin: origin(),
        workspace_id: "ws-pub".into(),
        doc_id: "doc-long".into(),
    };
    let addr_b = PublicDocAddress {
        origin: origin(),
        workspace_id: "ws-pub".into(),
        doc_id: "doc-b".into(),
    };
    shell.update(|view, _, cx| {
        view.open_public_doc(addr_a.clone(), cx);
        view.open_public_doc(addr_b.clone(), cx);
    });
    shell.run_parked();
    shell.update(|view, _, _| match &view.public_reader_state().view {
        PublicReaderView::Ready(doc) => {
            assert_eq!(doc.title, "Document B");
            assert!(
                doc.read_only
                    && doc.page_readonly
                    && doc.edgeless_readonly
                    && doc.database_readonly
            );
        }
        other => panic!("expected Ready(Document B), got {other:?}"),
    });

    // 2. 405-paragraph document paginates O(200) -> 200 -> 200 -> 5 reaching #405!
    reader_port.inner.borrow_mut().yield_once_for = None;
    shell.update(|view, _, cx| {
        view.open_public_doc(addr_a.clone(), cx);
    });
    shell.update(|view, _, cx| {
        assert_eq!(
            view.public_reader_state().visible_paragraphs().len(),
            PUBLIC_SECTION_PAGE_SIZE
        );
        assert_eq!(view.public_reader_state().total_section_pages(), 3);
        view.public_reader_next_section(cx);
        assert_eq!(
            view.public_reader_state().visible_paragraphs().len(),
            PUBLIC_SECTION_PAGE_SIZE
        );
        view.public_reader_next_section(cx);
        let tail = view.public_reader_state().visible_paragraphs();
        assert_eq!(tail.len(), 5);
        assert_eq!(tail.last().unwrap().text, "Section paragraph #405");
        view.fetch_public_doc_blob("blob-1".into(), cx);
    });
    shell.update(|view, _, cx| {
        let PublicReaderView::Ready(doc) = &view.public_reader_state().view else {
            panic!("expected Ready");
        };
        assert_eq!(doc.blobs.get("blob-1").unwrap().bytes, vec![1, 2, 3, 4]);
        view.close_public_doc(cx);
        assert_eq!(view.public_reader_state().view, PublicReaderView::Closed);
    });

    // 3. Corrupt snapshot fails closed (Unavailable { not_public: false }), never empty Ready!
    shell.update(|view, _, cx| {
        view.open_public_doc(
            PublicDocAddress {
                origin: origin(),
                workspace_id: "ws-pub".into(),
                doc_id: "doc-corrupt".into(),
            },
            cx,
        );
    });
    shell.update(|view, _, _| {
        assert!(matches!(
            view.public_reader_state().view,
            PublicReaderView::Unavailable {
                not_public: false,
                ..
            }
        ));
    });

    // 4. 403/404 fails closed with not_public: true!
    shell.update(|view, _, cx| {
        view.open_public_doc(
            PublicDocAddress {
                origin: origin(),
                workspace_id: "ws-pub".into(),
                doc_id: "doc-missing".into(),
            },
            cx,
        );
    });
    shell.update(|view, _, _| {
        assert!(matches!(
            view.public_reader_state().view,
            PublicReaderView::Unavailable {
                not_public: true,
                ..
            }
        ));
    });

    // 5. public_root_update_v1 title fallback!
    shell.update(|view, _, cx| {
        view.open_public_doc(
            PublicDocAddress {
                origin: origin(),
                workspace_id: "ws-pub".into(),
                doc_id: "doc-fallback".into(),
            },
            cx,
        );
    });
    shell.update(|view, _, _| match &view.public_reader_state().view {
        PublicReaderView::Ready(doc) => assert_eq!(doc.title, "Root Fallback Title"),
        other => panic!("expected Ready with fallback title, got {other:?}"),
    });
}

#[test]
fn history_preview_paginates_and_restores_with_confirmation_and_retry() {
    let shell = TestShell::new();
    let cloud = MockCloud::new("alice");
    cloud.add_signed_in_account("alice");
    let history_port = MockHistoryPort::default();

    let alice_scope = scope("alice");
    let v1_bytes = make_doc_snapshot("doc-h", "Title V1", &["First version body"]);
    let v2_bytes = {
        let mut page = PageDocSession::new("doc-h", 2).unwrap();
        page.apply_remote_update_v1(&v1_bytes).unwrap();
        page.set_block_title_text("root", "Title V2", 50).unwrap();
        page.add_block(
            "p-extra",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Second version body".into(),
            },
            Some("note-1"),
            None,
            51,
        )
        .unwrap();
        page.encode_update_v1().unwrap()
    };
    let make_signed_in_session = || {
        let mut s = WorkspaceSession::new(
            "ws-team",
            "alice",
            1,
            affine_client::HostKind::Native,
            "srv",
            "https://app.affine.pro",
            100,
        )
        .unwrap();
        let mut host =
            affine_client::host::MemoryHostBridge::new(affine_client::HostKind::Native, "inst-1");
        s.refresh_sync_credentials(&mut host, "https://app.affine.pro", Some("tok".into()), 100)
            .unwrap();
        let mut live = PageDocSession::new("doc-h", 3).unwrap();
        live.apply_remote_update_v1(&v2_bytes).unwrap();
        s.directory()
            .lock_directory()
            .db_mut()
            .create_page(
                affine_store::workspace_db::PageIdSource::Explicit("doc-h"),
                "Title V2",
                1,
            )
            .unwrap();
        s.register_loaded_doc("doc-h", live);
        s
    };
    {
        let session = make_signed_in_session();
        let mut cloud_inner = cloud.inner.borrow_mut();
        cloud_inner.workspace_sessions.insert(
            (alice_scope.clone(), "ws-team".into()),
            Arc::new(Mutex::new(session)),
        );
        cloud_inner.workspace_docs.insert(
            (alice_scope.clone(), "ws-team".into()),
            vec![("doc-h".into(), "Title V2".into(), v2_bytes.clone())],
        );
    }
    {
        let mut inner = history_port.inner.borrow_mut();
        inner.pages = vec![
            DocHistoryPage {
                entries: vec![
                    DocHistoryEntry {
                        timestamp_ms: 1_700_000_200_000,
                        opaque_version_token: "tok-v2".into(),
                        editor_name: Some("Alice".into()),
                        editor_avatar_url: None,
                    },
                    DocHistoryEntry {
                        timestamp_ms: 1_700_000_100_000,
                        opaque_version_token: "tok-v1".into(),
                        editor_name: Some("Bob".into()),
                        editor_avatar_url: None,
                    },
                ],
                has_more: true,
            },
            DocHistoryPage {
                entries: vec![DocHistoryEntry {
                    timestamp_ms: 1_700_000_000_000,
                    opaque_version_token: "tok-v0".into(),
                    editor_name: Some("Lin".into()),
                    editor_avatar_url: None,
                }],
                has_more: false,
            },
        ];
        inner.snapshots.insert(
            "tok-v2".into(),
            DocHistorySnapshot {
                timestamp_ms: 1_700_000_200_000,
                update_v1: v2_bytes.clone(),
            },
        );
        inner.snapshots.insert(
            "tok-v1".into(),
            DocHistorySnapshot {
                timestamp_ms: 1_700_000_100_000,
                update_v1: v1_bytes,
            },
        );
        inner.yield_once_token = Some("tok-v2".into());
    }

    shell.update(|view, _, cx| {
        view.attach_cloud(cloud.controller(), cx);
        view.attach_collab_ports(
            DesktopCollabPorts {
                history: Some(Box::new(history_port.clone())),
                ..Default::default()
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(
            alice_scope.clone(),
            "ws-team".into(),
            "Team Space".into(),
            cx,
        );
    });

    // 1. Open history (loads list), then rapidly select entry 0 (yields once) -> immediately select entry 1!
    shell.update(|view, _, cx| {
        view.open_doc_history("doc-h", cx);
    });
    shell.update(|view, _, cx| {
        view.select_history_entry(0, cx);
        view.select_history_entry(1, cx);
    });
    shell.run_parked();
    shell.update(|view, _, cx| {
        let history = view.collab_state().history.as_ref().unwrap();
        assert_eq!(history.selected_idx, Some(1));
        assert_eq!(
            history.preview_session.current().unwrap().title(),
            "Title V1"
        );
        // Load more must pass opaque_version_token ("tok-v1") as before cursor!
        view.load_more_doc_history(cx);
    });
    shell.update(|view, _, _| {
        assert_eq!(
            history_port.inner.borrow().cursors_seen,
            vec![None, Some("tok-v1".to_owned())]
        );
        assert_eq!(
            view.collab_state().history.as_ref().unwrap().entries.len(),
            3
        );
    });

    // 2. Pitfall #5: has_pending_push == true blocks restore with 0 archive_before_recover RPC!
    {
        let sess = cloud
            .inner
            .borrow()
            .workspace_sessions
            .get(&(alice_scope.clone(), "ws-team".into()))
            .unwrap()
            .clone();
        let local_edit = make_doc_snapshot(
            "doc-h",
            "Title V2",
            &["Second version body", "Unsynced edit"],
        );
        let mut guard = sess.lock().unwrap();
        guard
            .merge_local_doc_update("doc-h", &local_edit, 200)
            .unwrap();
        assert!(guard.has_pending_push("doc-h"));
    }
    shell.update(|view, _, cx| {
        view.request_restore_history(cx);
        assert!(!view.confirm_restore_history(cx));
        assert_eq!(history_port.inner.borrow().archive_calls, 0);
        assert_eq!(
            view.collab_state()
                .history
                .as_ref()
                .unwrap()
                .error
                .as_deref(),
            Some(affine_i18n::Key::MobileCollabHistoryUnsynced.t(affine_desktop::Locale::En))
        );
    });

    // 3. Clean session completes full forward-compensating restore!
    let clean_session = Arc::new(Mutex::new(make_signed_in_session()));
    cloud
        .inner
        .borrow_mut()
        .workspace_sessions
        .insert((alice_scope.clone(), "ws-team".into()), clean_session);
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(
            alice_scope.clone(),
            "ws-team".into(),
            "Team Space".into(),
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.state_mut().open_doc_in_active_pane("doc-h");
        cx.notify();
    });
    shell.update(|view, _, cx| view.open_doc_history("doc-h", cx));
    shell.update(|view, _, cx| {
        view.request_restore_history(cx);
        assert!(!view.confirm_restore_history(cx));
        assert_eq!(history_port.inner.borrow().archive_calls, 0);
        assert!(view.collab_state().history.is_none());
    });

    let click = |id: &str| {
        let bounds = shell.update(|_, window, _| window.frame_snapshot().elements[id].bounds);
        shell.window.simulate_click(point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        ));
        shell.run_parked();
    };
    click("desktop.topbar.more");
    click("desktop.header.menu.history");
    click("desktop.history.entry.1");
    let before_revision = shell.update(|view, window, _| {
        let live = view.state().store.get_doc("doc-h").unwrap();
        assert_eq!(live.snapshot().title(), "Title V2");
        let frame = window.frame_snapshot();
        let preview = frame.elements["desktop.history.preview_body"].bounds;
        for (id, text) in [
            ("page.title_block", "Title V1"),
            ("page.block.p-0", "First version body"),
        ] {
            let block = &frame.elements[&format!("overlay.history/{id}")];
            assert_eq!(block.text.as_deref(), Some(text));
            assert_eq!(block.content_mask, preview);
        }
        live.revision
    });

    click("desktop.history.mode.edgeless");
    shell.update(|_, window, _| {
        let frame = window.frame_snapshot();
        assert_eq!(
            frame.elements["edgeless.viewport"].bounds,
            frame.elements["desktop.history.preview_body"].bounds,
        );
    });
    click("desktop.history.restore");
    shell.update(|_, window, _| {
        let frame = window.frame_snapshot();
        let modal = frame.elements["desktop.history.modal"].bounds;
        let confirm = frame.elements["desktop.history.confirm_bar"].bounds;
        assert_eq!(confirm.x + confirm.width / 2.0, modal.x + modal.width / 2.0);
        assert_eq!(
            confirm.y + confirm.height / 2.0,
            modal.y + modal.height / 2.0
        );
    });
    shell.app.update(|cx| {
        ui::AnyWindowHandle::from(shell.handle)
            .update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx);
            })
            .unwrap();
    });
    shell.run_parked();
    shell.update(|view, window, _| {
        let frame = window.frame_snapshot();
        assert!(frame.elements.contains_key("desktop.history.modal"));
        assert!(!frame.elements.contains_key("desktop.history.confirm_bar"));
        assert_eq!(history_port.inner.borrow().archive_calls, 0);
        assert_eq!(
            view.state().store.get_doc("doc-h").unwrap().revision,
            before_revision
        );
    });

    history_port.inner.borrow_mut().fail_archive = true;
    click("desktop.history.restore");
    click("desktop.history.confirm_restore");
    shell.update(|view, window, _| {
        let frame = window.frame_snapshot();
        assert!(frame.elements.contains_key("desktop.history.modal"));
        assert!(!frame.elements.contains_key("desktop.history.confirm_bar"));
        let error = frame.elements["desktop.history.error"]
            .text
            .as_deref()
            .unwrap();
        assert!(error.contains("Archive unavailable"));
        assert_eq!(history_port.inner.borrow().archive_calls, 1);
        assert_eq!(
            view.state().store.get_doc("doc-h").unwrap().revision,
            before_revision
        );
    });

    history_port.inner.borrow_mut().fail_archive = false;
    click("desktop.history.restore");
    click("desktop.history.confirm_restore");
    shell.update(|view, window, _| {
        assert_eq!(history_port.inner.borrow().archive_calls, 2);
        assert!(view.collab_state().history.is_none());
        let frame = window.frame_snapshot();
        assert!(!frame.elements.contains_key("desktop.history.modal"));
        assert_eq!(
            frame.elements["page.title_block"].text.as_deref(),
            Some("Title V1")
        );
        assert!(!frame.elements.contains_key("page.block.p-extra"));
        let entry = view.state().store.get_doc("doc-h").unwrap();
        assert_eq!(entry.meta.title, "Title V1");
        assert_eq!(entry.snapshot().title(), "Title V1");
        assert!(
            entry.revision > before_revision,
            "restored doc revision must advance so mounted editors refresh"
        );
        // Subsequent local edit after restore must succeed (no ClientRequired).
        assert!(
            view.state_mut()
                .store
                .rename_doc("doc-h", "Edited After Restore", 500)
        );
        assert_eq!(
            view.state().store.get_doc("doc-h").unwrap().meta.title,
            "Edited After Restore"
        );
    });
}

#[test]
fn history_restore_blocks_trashed_doc_at_entry_and_before_async_writeback() {
    let shell = TestShell::new();
    let cloud = MockCloud::new("alice");
    cloud.add_signed_in_account("alice");
    let alice_scope = scope("alice");
    let history_port = MockHistoryPort::default();
    let v1_bytes = make_doc_snapshot("doc-h", "Title V1", &["First version body"]);
    let v2_bytes = make_doc_snapshot(
        "doc-h",
        "Title V2",
        &["Second version body", "Extra paragraph"],
    );
    let make_signed_in_session = || {
        let mut s = WorkspaceSession::new(
            "ws-team",
            "alice",
            1,
            affine_client::HostKind::Native,
            "srv",
            "https://app.affine.pro",
            100,
        )
        .unwrap();
        let mut host =
            affine_client::host::MemoryHostBridge::new(affine_client::HostKind::Native, "inst-1");
        s.refresh_sync_credentials(&mut host, "https://app.affine.pro", Some("tok".into()), 100)
            .unwrap();
        let mut live = PageDocSession::new("doc-h", 3).unwrap();
        live.apply_remote_update_v1(&v2_bytes).unwrap();
        s.directory()
            .lock_directory()
            .db_mut()
            .create_page(
                affine_store::workspace_db::PageIdSource::Explicit("doc-h"),
                "Title V2",
                1,
            )
            .unwrap();
        s.register_loaded_doc("doc-h", live);
        s
    };
    {
        let mut cloud_inner = cloud.inner.borrow_mut();
        cloud_inner.workspace_sessions.insert(
            (alice_scope.clone(), "ws-team".into()),
            Arc::new(Mutex::new(make_signed_in_session())),
        );
        cloud_inner.workspace_docs.insert(
            (alice_scope.clone(), "ws-team".into()),
            vec![("doc-h".into(), "Title V2".into(), v2_bytes.clone())],
        );
    }
    {
        let mut inner = history_port.inner.borrow_mut();
        inner.pages = vec![DocHistoryPage {
            entries: vec![
                DocHistoryEntry {
                    timestamp_ms: 1_700_000_200_000,
                    opaque_version_token: "tok-v2".into(),
                    editor_name: Some("Alice".into()),
                    editor_avatar_url: None,
                },
                DocHistoryEntry {
                    timestamp_ms: 1_700_000_100_000,
                    opaque_version_token: "tok-v1".into(),
                    editor_name: Some("Bob".into()),
                    editor_avatar_url: None,
                },
            ],
            has_more: false,
        }];
        inner.snapshots.insert(
            "tok-v2".into(),
            DocHistorySnapshot {
                timestamp_ms: 1_700_000_200_000,
                update_v1: v2_bytes.clone(),
            },
        );
        inner.snapshots.insert(
            "tok-v1".into(),
            DocHistorySnapshot {
                timestamp_ms: 1_700_000_100_000,
                update_v1: v1_bytes,
            },
        );
    }

    shell.update(|view, _, cx| {
        view.attach_cloud(cloud.controller(), cx);
        view.attach_collab_ports(
            DesktopCollabPorts {
                history: Some(Box::new(history_port.clone())),
                ..Default::default()
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(
            alice_scope.clone(),
            "ws-team".into(),
            "Team Space".into(),
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.state_mut().open_doc_in_active_pane("doc-h");
        view.open_doc_history("doc-h", cx);
    });
    shell.run_parked();
    shell.update(|view, _, cx| {
        view.select_history_entry(1, cx);
    });
    shell.run_parked();

    // 1. Entry guard blocks restore when the target document is trashed.
    shell.update(|view, _, cx| {
        assert!(view.state_mut().store.trash_doc("doc-h", 300));
        view.request_restore_history(cx);
        assert!(!view.confirm_restore_history(cx));
        assert_eq!(history_port.inner.borrow().archive_calls, 0);
        assert!(
            view.collab_state()
                .history
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("read-only and cannot be restored")
        );
        assert_eq!(
            view.state()
                .store
                .get_doc("doc-h")
                .unwrap()
                .snapshot()
                .title(),
            "Title V2"
        );
    });

    // 2. Async writeback guard blocks apply_and_commit when the doc is trashed while archiving.
    shell.update(|view, _, cx| {
        assert!(view.state_mut().store.restore_doc("doc-h", 301));
        view.request_restore_history(cx);
        assert!(view.confirm_restore_history(cx));
        assert!(view.state_mut().store.trash_doc("doc-h", 302));
    });
    shell.run_parked();
    shell.update(|view, _, _| {
        assert_eq!(history_port.inner.borrow().archive_calls, 1);
        let history = view.collab_state().history.as_ref().unwrap();
        assert!(!history.restoring);
        assert!(
            history
                .error
                .as_deref()
                .unwrap()
                .contains("read-only and cannot be restored")
        );
        assert_eq!(
            view.state()
                .store
                .get_doc("doc-h")
                .unwrap()
                .snapshot()
                .title(),
            "Title V2"
        );
    });
}

#[test]
fn leave_workspace_guards_pending_favorite_and_missing_local_copy_host() {
    let shell = TestShell::new();
    let cloud = MockCloud::new("alice");
    cloud.add_signed_in_account("alice");
    let alice_scope = scope("alice");
    let doc_bytes = make_doc_snapshot("doc-fav", "Favorite Doc", &["Body"]);
    {
        let mut s = WorkspaceSession::new(
            "ws-team",
            "alice",
            1,
            affine_client::HostKind::Native,
            "srv",
            "https://app.affine.pro",
            100,
        )
        .unwrap();
        let mut live = PageDocSession::new("doc-fav", 3).unwrap();
        live.apply_remote_update_v1(&doc_bytes).unwrap();
        s.register_loaded_doc("doc-fav", live);
        let mut inner = cloud.inner.borrow_mut();
        inner.workspace_sessions.insert(
            (alice_scope.clone(), "ws-team".into()),
            Arc::new(Mutex::new(s)),
        );
        inner.workspace_docs.insert(
            (alice_scope.clone(), "ws-team".into()),
            vec![("doc-fav".into(), "Favorite Doc".into(), doc_bytes)],
        );
    }
    let members_port = MockMembersPort::default();
    shell.update(|view, _, cx| {
        view.attach_cloud(cloud.controller(), cx);
        view.attach_collab_ports(
            DesktopCollabPorts {
                members: Some(Box::new(members_port.clone())),
                ..Default::default()
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(
            alice_scope.clone(),
            "ws-team".into(),
            "Team Space".into(),
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.load_workspace_members(true, cx);
    });
    // Pending favorite (`userdata$alice$favorite`) must trigger LeaveGuard with 0 leave RPC.
    shell.update(|view, _, cx| {
        assert!(view.state_mut().store.toggle_favorite("doc-fav"));
        view.request_leave_workspace(cx);
    });
    assert_eq!(members_port.inner.borrow().left_calls.len(), 0);
    // Choosing SaveLocalCopyThenLeave without a durable local_copy_host must fail closed (0 leave RPC).
    shell.update(|view, _, cx| {
        view.resolve_leave_workspace(LeaveWorkspaceChoice::SaveLocalCopyThenLeave, cx);
    });
    shell.update(|view, _, _| {
        assert_eq!(members_port.inner.borrow().left_calls.len(), 0);
        assert!(view.collab_state().members.error().is_some());
    });
}

#[test]
fn history_reopen_overlap_and_share_target_switch_fail_closed() {
    let shell = TestShell::new();
    let cloud = MockCloud::new("alice");
    cloud.add_signed_in_account("alice");
    let alice_scope = scope("alice");
    let doc_bytes = make_doc_snapshot("doc-arch", "Arch Doc", &["Body"]);
    {
        let mut inner = cloud.inner.borrow_mut();
        inner.workspace_docs.insert(
            (alice_scope.clone(), "ws-team".into()),
            vec![("doc-arch".into(), "Arch Doc".into(), doc_bytes)],
        );
    }
    let history_port = MockHistoryPort::default();
    {
        let mut inner = history_port.inner.borrow_mut();
        inner.tag_editor_with_doc_id = true;
        inner.yield_list_for_doc = Some("first-doc".into());
        inner.pages = vec![DocHistoryPage {
            entries: vec![DocHistoryEntry {
                timestamp_ms: 1_700_000_100_000,
                opaque_version_token: "tok-1".into(),
                editor_name: None,
                editor_avatar_url: None,
            }],
            has_more: false,
        }];
    }
    let pub_port = MockPublicationPort::new(DocShareState {
        doc_id: "doc-arch".into(),
        public: true,
        mode: PublicDocViewMode::Page,
        can_publish: true,
        can_unpublish: true,
    });
    pub_port.inner.borrow_mut().fail_doc_id = Some("doc-B".into());

    shell.update(|view, _, cx| {
        view.attach_cloud(cloud.controller(), cx);
        view.attach_collab_ports(
            DesktopCollabPorts {
                history: Some(Box::new(history_port.clone())),
                publication: Some(Box::new(pub_port.clone())),
                ..Default::default()
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(
            alice_scope.clone(),
            "ws-team".into(),
            "Team Space".into(),
            cx,
        );
    });

    // Close first-doc while its list request is still in flight and immediately open second-doc.
    shell.update(|view, _, cx| {
        view.open_doc_history("first-doc", cx);
        view.close_doc_history(cx);
        view.open_doc_history("second-doc", cx);
    });
    shell.run_parked();
    shell.update(|view, _, _| {
        let hist = view.collab_state().history.as_ref().unwrap();
        assert_eq!(hist.doc_id, "second-doc");
        assert_eq!(
            hist.entries.first().and_then(|e| e.editor_name.as_deref()),
            Some("second-doc")
        );
    });

    // Share switch doc-arch -> doc-B (fails): stale public link & toggle must be cleared.
    shell.update(|view, _, cx| view.load_doc_share_state("doc-arch", cx));
    shell.update(|view, _, cx| {
        assert_eq!(
            view.current_public_doc_address().unwrap().doc_id,
            "doc-arch"
        );
        view.load_doc_share_state("doc-B", cx);
    });
    shell.update(|view, _, _| {
        assert!(view.current_public_doc_address().is_none());
        assert!(!view.collab_state().share.can_toggle());
        assert!(!view.collab_state().share.can_change_mode());
        assert_eq!(pub_port.inner.borrow().publish_calls, 0);
    });
}

#[test]
fn public_reader_renders_captionless_image_only_edgeless_doc() {
    let shell = TestShell::new();
    let page_bytes = make_doc_snapshot("doc-img", "Image Board", &[]);
    let mut page = PageDocSession::new("doc-img", 17).unwrap();
    page.apply_remote_update_v1(&page_bytes).unwrap();
    page.add_block(
        "pic-1",
        BlockSpec::Image {
            source_id: "blob-1".into(),
            caption: String::new(),
            width: 64.0,
            height: 64.0,
            xywh: None,
        },
        Some("note-1"),
        None,
        55,
    )
    .unwrap();
    let doc_bytes = page.encode_update_v1().unwrap();

    let reader = MockPublicReader::default();
    {
        let mut inner = reader.inner.borrow_mut();
        inner.bundles.insert(
            "doc-img".into(),
            Ok(PublicDocBundle {
                address: PublicDocAddress {
                    origin: origin(),
                    workspace_id: "ws-pub".into(),
                    doc_id: "doc-img".into(),
                },
                mode: PublicDocViewMode::Edgeless,
                doc_update_v1: doc_bytes,
                public_root_update_v1: None,
            }),
        );
        inner.blobs.insert(
            "blob-1".into(),
            PublicDocBlob {
                bytes: vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
                content_type: Some("image/png".into()),
            },
        );
    }

    shell.update(|view, _, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                public_reader: Some(Box::new(reader.clone())),
                ..Default::default()
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.open_public_doc(
            PublicDocAddress {
                origin: origin(),
                workspace_id: "ws-pub".into(),
                doc_id: "doc-img".into(),
            },
            cx,
        );
    });
    shell.update(|view, _, _| {
        let state = view.public_reader_state();
        let PublicReaderView::Ready(doc) = &state.view else {
            panic!("expected image-only public doc to load");
        };
        assert_eq!(doc.mode, PublicDocViewMode::Edgeless);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(doc.paragraphs[0].image_source_id.as_deref(), Some("blob-1"));
        assert!(doc.blobs.contains_key("blob-1"));
        assert_eq!(state.visible_paragraphs().len(), 1);
    });
}

#[test]
fn leave_workspace_local_copy_preserves_folder_and_folder_favorite() {
    let shell = TestShell::new();
    let cloud = MockCloud::new("alice");
    cloud.add_signed_in_account("alice");
    let alice_scope = scope("alice");
    let doc_bytes = make_doc_snapshot("doc-clean", "Clean Page", &["Synced body"]);
    {
        let mut s = WorkspaceSession::new(
            "ws-team",
            "alice",
            1,
            affine_client::HostKind::Native,
            "srv",
            "https://app.affine.pro",
            100,
        )
        .unwrap();
        let mut live = PageDocSession::new("doc-clean", 3).unwrap();
        live.apply_remote_update_v1(&doc_bytes).unwrap();
        s.register_loaded_doc("doc-clean", live);
        let mut inner = cloud.inner.borrow_mut();
        inner.workspace_sessions.insert(
            (alice_scope.clone(), "ws-team".into()),
            Arc::new(Mutex::new(s)),
        );
        inner.workspace_docs.insert(
            (alice_scope.clone(), "ws-team".into()),
            vec![("doc-clean".into(), "Clean Page".into(), doc_bytes)],
        );
    }
    let members_port = MockMembersPort::default();
    shell.update(|view, _, cx| {
        view.attach_cloud(cloud.controller(), cx);
        view.attach_collab_ports(
            DesktopCollabPorts {
                members: Some(Box::new(members_port.clone())),
                local_copy_host: Some(Box::new(cloud.clone())),
                ..Default::default()
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(
            alice_scope.clone(),
            "ws-team".into(),
            "Team Space".into(),
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.load_workspace_members(true, cx);
    });

    // Create a folder and favorite it (`userdata$alice$favorite` pending push).
    let folder_ref = shell.update(|view, _, cx| {
        let folder_id = view.state_mut().store.create_folder("Design", None);
        let target = affine_store::workspace_db::FavoriteRef {
            kind: affine_store::workspace_db::FavoriteKind::Folder,
            id: folder_id,
        };
        assert!(view.state_mut().store.toggle_favorite_target(&target));
        assert!(view.state().store.is_favorite(&target));
        view.request_leave_workspace(cx);
        target
    });
    assert_eq!(members_port.inner.borrow().left_calls.len(), 0);

    shell.update(|view, _, cx| {
        view.resolve_leave_workspace(LeaveWorkspaceChoice::SaveLocalCopyThenLeave, cx);
    });
    shell.run_parked();

    shell.update(|view, _, _| {
        assert_eq!(members_port.inner.borrow().left_calls.len(), 1);
        let persisted = &cloud.inner.borrow().persisted_local_copies;
        assert_eq!(persisted.len(), 1);
        let (_, _, copy_id, _, docs_count) = &persisted[0];
        assert_eq!(copy_id, "ws-team-local");
        // Must include page doc + workspace root + db$folders + userdata$__local__$favorite.
        assert!(
            *docs_count >= 4,
            "expected workspace root + system tables + page docs, got {docs_count}"
        );
        assert_eq!(view.state().store.active_workspace().id, "ws-team-local");
        assert!(
            view.state()
                .store
                .folder_rows
                .iter()
                .any(|f| f.id == folder_ref.id),
            "local copy must preserve folder rows"
        );
        assert!(
            view.state().store.is_favorite(&folder_ref),
            "local copy must preserve folder favorite"
        );
    });
}

#[test]
fn public_reader_fetches_page_two_images_on_section_paging() {
    let shell = TestShell::new();
    let page_bytes = make_doc_snapshot("doc-gallery", "Image Gallery", &[]);
    let mut page = PageDocSession::new("doc-gallery", 19).unwrap();
    page.apply_remote_update_v1(&page_bytes).unwrap();
    // Place 32 images + 168 paragraphs on section 1 (rows 1..=200), then image #33 at row 201 (section 2).
    for i in 1..=32 {
        page.add_block(
            &format!("img-block-{i}"),
            BlockSpec::Image {
                source_id: format!("img-{i}"),
                caption: String::new(),
                width: 64.0,
                height: 64.0,
                xywh: None,
            },
            Some("note-1"),
            None,
            10 + i,
        )
        .unwrap();
    }
    for i in 1..=168 {
        page.add_block(
            &format!("p-fill-{i}"),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: format!("Filler paragraph {i}"),
            },
            Some("note-1"),
            None,
            100 + i,
        )
        .unwrap();
    }
    page.add_block(
        "img-block-33",
        BlockSpec::Image {
            source_id: "img-33".into(),
            caption: String::new(),
            width: 64.0,
            height: 64.0,
            xywh: None,
        },
        Some("note-1"),
        None,
        500,
    )
    .unwrap();
    let doc_bytes = page.encode_update_v1().unwrap();

    let reader = MockPublicReader::default();
    {
        let mut inner = reader.inner.borrow_mut();
        inner.bundles.insert(
            "doc-gallery".into(),
            Ok(PublicDocBundle {
                address: PublicDocAddress {
                    origin: origin(),
                    workspace_id: "ws-pub".into(),
                    doc_id: "doc-gallery".into(),
                },
                mode: PublicDocViewMode::Page,
                doc_update_v1: doc_bytes,
                public_root_update_v1: None,
            }),
        );
        for i in 1..=33u8 {
            inner.blobs.insert(
                format!("img-{i}"),
                PublicDocBlob {
                    bytes: vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, i],
                    content_type: Some("image/png".into()),
                },
            );
        }
    }

    shell.update(|view, _, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                public_reader: Some(Box::new(reader.clone())),
                ..Default::default()
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.open_public_doc(
            PublicDocAddress {
                origin: origin(),
                workspace_id: "ws-pub".into(),
                doc_id: "doc-gallery".into(),
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        let state = view.public_reader_state();
        let PublicReaderView::Ready(doc) = &state.view else {
            panic!("expected gallery doc to load");
        };
        assert_eq!(doc.blobs.len(), 32);
        assert!(!doc.blobs.contains_key("img-33"));
        view.public_reader_next_section(cx);
    });
    shell.run_parked();
    shell.update(|view, _, _| {
        let state = view.public_reader_state();
        let PublicReaderView::Ready(doc) = &state.view else {
            panic!("expected gallery doc on section 2");
        };
        let visible = state.visible_paragraphs();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].image_source_id.as_deref(), Some("img-33"));
        assert_eq!(
            doc.blobs.get("img-33").map(|b| b.bytes.as_slice()),
            Some([0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 33].as_slice())
        );
    });
}

#[test]
fn public_reader_loads_over_batch_images_in_single_and_second_sections() {
    let shell = TestShell::new();

    // 1) Single-section gallery with 33 valid PNGs + 1 missing blob (34 rows total, <= 200).
    let single_seed = make_doc_snapshot("doc-single-33", "Single section 33", &[]);
    let mut single_page = PageDocSession::new("doc-single-33", 21).unwrap();
    single_page.apply_remote_update_v1(&single_seed).unwrap();
    for i in 1..=34u64 {
        single_page
            .add_block(
                &format!("s-img-{i}"),
                BlockSpec::Image {
                    source_id: format!("single-{i}"),
                    caption: String::new(),
                    width: 64.0,
                    height: 64.0,
                    xywh: None,
                },
                Some("note-1"),
                None,
                10 + i,
            )
            .unwrap();
    }
    let single_bytes = single_page.encode_update_v1().unwrap();

    // 2) Two-section gallery: 32 images + 168 text rows in section 1, 33 new images in section 2 (65 total).
    let multi_seed = make_doc_snapshot("doc-multi-65", "Two section 65", &[]);
    let mut multi_page = PageDocSession::new("doc-multi-65", 22).unwrap();
    multi_page.apply_remote_update_v1(&multi_seed).unwrap();
    for i in 1..=32u64 {
        multi_page
            .add_block(
                &format!("m-img-{i}"),
                BlockSpec::Image {
                    source_id: format!("multi-{i}"),
                    caption: String::new(),
                    width: 64.0,
                    height: 64.0,
                    xywh: None,
                },
                Some("note-1"),
                None,
                10 + i,
            )
            .unwrap();
    }
    for i in 1..=168u64 {
        multi_page
            .add_block(
                &format!("m-para-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Filler {i}"),
                },
                Some("note-1"),
                None,
                100 + i,
            )
            .unwrap();
    }
    for i in 33..=65u64 {
        multi_page
            .add_block(
                &format!("m-img-{i}"),
                BlockSpec::Image {
                    source_id: format!("multi-{i}"),
                    caption: String::new(),
                    width: 64.0,
                    height: 64.0,
                    xywh: None,
                },
                Some("note-1"),
                None,
                400 + i,
            )
            .unwrap();
    }
    let multi_bytes = multi_page.encode_update_v1().unwrap();

    let reader = MockPublicReader::default();
    {
        let mut inner = reader.inner.borrow_mut();
        inner.bundles.insert(
            "doc-single-33".into(),
            Ok(PublicDocBundle {
                address: PublicDocAddress {
                    origin: origin(),
                    workspace_id: "ws-pub".into(),
                    doc_id: "doc-single-33".into(),
                },
                mode: PublicDocViewMode::Page,
                doc_update_v1: single_bytes,
                public_root_update_v1: None,
            }),
        );
        inner.bundles.insert(
            "doc-multi-65".into(),
            Ok(PublicDocBundle {
                address: PublicDocAddress {
                    origin: origin(),
                    workspace_id: "ws-pub".into(),
                    doc_id: "doc-multi-65".into(),
                },
                mode: PublicDocViewMode::Page,
                doc_update_v1: multi_bytes,
                public_root_update_v1: None,
            }),
        );
        for i in 1..=33u8 {
            inner.blobs.insert(
                format!("single-{i}"),
                PublicDocBlob {
                    bytes: vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, i],
                    content_type: Some("image/png".into()),
                },
            );
        }
        // Intentionally omit `single-34` to verify failed blobs are attempted once and do not loop.
        for i in 1..=65u8 {
            inner.blobs.insert(
                format!("multi-{i}"),
                PublicDocBlob {
                    bytes: vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, i],
                    content_type: Some("image/png".into()),
                },
            );
        }
    }

    shell.update(|view, _, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                public_reader: Some(Box::new(reader.clone())),
                ..Default::default()
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.open_public_doc(
            PublicDocAddress {
                origin: origin(),
                workspace_id: "ws-pub".into(),
                doc_id: "doc-single-33".into(),
            },
            cx,
        );
    });
    shell.run_parked();
    shell.update(|view, _, _| {
        let state = view.public_reader_state();
        let PublicReaderView::Ready(doc) = &state.view else {
            panic!("expected single-section gallery doc");
        };
        assert_eq!(state.total_section_pages(), 1);
        assert_eq!(doc.blobs.len(), 33);
        assert_eq!(
            doc.blobs.get("single-33").map(|b| b.bytes.as_slice()),
            Some([0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 33].as_slice())
        );
        assert!(!doc.blobs.contains_key("single-34"));
    });
    let failed_attempts = reader
        .inner
        .borrow()
        .fetched_blobs
        .iter()
        .filter(|k| k.as_str() == "single-34")
        .count();
    assert_eq!(
        failed_attempts, 1,
        "failed public image blob must be attempted once without retrying in a loop"
    );

    // Switch to two-section 65-image doc and navigate once to section 2.
    shell.update(|view, _, cx| {
        view.open_public_doc(
            PublicDocAddress {
                origin: origin(),
                workspace_id: "ws-pub".into(),
                doc_id: "doc-multi-65".into(),
            },
            cx,
        );
    });
    shell.run_parked();
    shell.update(|view, _, cx| {
        let state = view.public_reader_state();
        let PublicReaderView::Ready(doc) = &state.view else {
            panic!("expected two-section gallery doc");
        };
        assert_eq!(state.total_section_pages(), 2);
        assert_eq!(doc.blobs.len(), 32);
        view.public_reader_next_section(cx);
    });
    shell.run_parked();
    shell.update(|view, _, _| {
        let state = view.public_reader_state();
        let PublicReaderView::Ready(doc) = &state.view else {
            panic!("expected two-section gallery doc on section 2");
        };
        assert_eq!(doc.blobs.len(), 65);
        assert_eq!(
            doc.blobs.get("multi-65").map(|b| b.bytes.as_slice()),
            Some([0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 65].as_slice())
        );
    });
}

fn write_workspace_sqlite(
    path: &std::path::Path,
    workspace_id: &str,
    docs: &[(String, Vec<u8>)],
    deltas: &[(String, Vec<u8>)],
    blobs: &[(String, String, Vec<u8>)],
) -> anyhow::Result<()> {
    use affine_store::sqlite::{DocRecord, SetBlob, SqliteDocStorage, millis_to_naive_utc};

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let storage = SqliteDocStorage::new(path.to_string_lossy().into_owned());
        storage.connect().await?;
        storage.set_space_id(workspace_id).await?;
        for (id, bytes) in docs {
            storage
                .set_doc_snapshot(&DocRecord {
                    doc_id: id.clone(),
                    bin: bytes.clone(),
                    timestamp: millis_to_naive_utc(1_000),
                })
                .await?;
        }
        for (id, update) in deltas {
            storage.push_update(id, update, 2_000).await?;
        }
        for (key, mime, bytes) in blobs {
            storage
                .set_blob(SetBlob {
                    key: key.clone(),
                    mime: mime.clone(),
                    data: bytes.clone(),
                })
                .await?;
        }
        storage.checkpoint().await?;
        storage.close().await;
        Ok(())
    })
}

fn open_collab(shell: &TestShell, cloud: &MockCloud, members: &MockMembersPort) {
    shell.update(|view, _, cx| {
        view.attach_cloud(cloud.controller(), cx);
        view.attach_collab_ports(
            DesktopCollabPorts {
                members: Some(Box::new(members.clone())),
                local_copy_host: Some(Box::new(cloud.clone())),
                ..Default::default()
            },
            cx,
        );
    });
}

#[test]
fn leave_local_copy_preserves_hot_cold_and_sqlite_only_documents_and_files() {
    for fault in [
        None,
        Some("decode"),
        Some("read"),
        Some("missing blob"),
        Some("write"),
    ] {
        let shell = TestShell::new();
        let cloud = MockCloud::new("alice");
        cloud.add_signed_in_account("alice");
        let members = MockMembersPort::default();
        let alice = scope("alice");
        let hot = make_doc_snapshot("doc-hot", "Hot", &["Hot body"]);
        let cold = make_doc_snapshot("doc-cold", "Cold", &["Cold body"]);
        let sqlite_only = make_doc_snapshot("doc-file", "File", &["SQLite only"]);
        let mut cold_page = PageDocSession::new("doc-cold", 8).unwrap();
        cold_page.apply_remote_update_v1(&cold).unwrap();
        let cold_state_vector = cold_page.encode_state_vector_v1().unwrap();
        cold_page
            .add_block(
                "image",
                BlockSpec::Image {
                    source_id: "image-key".into(),
                    caption: String::new(),
                    width: 64.0,
                    height: 64.0,
                    xywh: None,
                },
                Some("note-1"),
                None,
                50,
            )
            .unwrap();
        let cold_with_image = cold_page.encode_update_v1().unwrap();
        let image_update = cold_page.encode_diff_v1(&cold_state_vector).unwrap();

        cloud.inner.borrow_mut().workspace_docs.insert(
            (alice.clone(), "ws-team".into()),
            vec![
                ("doc-hot".into(), "Hot".into(), hot.clone()),
                ("doc-cold".into(), "Cold".into(), cold.clone()),
            ],
        );
        open_collab(&shell, &cloud, &members);
        shell.update(|view, _, cx| {
            view.select_cloud_workspace(alice.clone(), "ws-team".into(), "Team".into(), cx);
        });
        let shell_id = shell.update(|view, _, _| view.state().store.active_workspace().id.clone());
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let dir = std::env::temp_dir().join(format!("affine-leave-copy-{nonce:x}"));
        std::fs::create_dir(&dir).unwrap();
        let input = dir.join("source.affine");
        let output = dir.join("copy.affine");
        let mut blobs = vec![
            (
                "image-key".to_owned(),
                "image/png".to_owned(),
                vec![1, 2, 3],
            ),
            (
                "other-key".to_owned(),
                "application/pdf".to_owned(),
                vec![4, 5, 6],
            ),
        ];
        if fault == Some("missing blob") {
            blobs.remove(0);
        }
        if fault != Some("read") {
            write_workspace_sqlite(
                &input,
                &shell_id,
                &[
                    ("doc-cold".into(), cold.clone()),
                    (
                        "doc-file".into(),
                        if fault == Some("decode") {
                            vec![255]
                        } else {
                            sqlite_only.clone()
                        },
                    ),
                ],
                &[("doc-cold".into(), image_update)],
                &blobs,
            )
            .unwrap();
        }
        cloud.inner.borrow_mut().sqlite_copy_path = Some(if fault == Some("write") {
            dir.clone()
        } else {
            output.clone()
        });
        shell.update(|view, _, cx| {
            view.load_workspace_members(true, cx);
        });
        shell.update(|view, _, cx| {
            let store = &mut view.state_mut().store;
            assert!(store.toggle_favorite("doc-hot"));
            let entry = store.docs.get_mut("doc-cold").unwrap();
            entry.replace_session(PageDocSession::new("doc-cold", 19).unwrap());
            entry.hydration = affine_desktop::doc_store::DocHydrationState::Unchecked;
            store.sqlite_backing = Some(affine_desktop::sqlite_loader::SqliteLazyBacking::new(
                input,
                shell_id.clone(),
                blobs.len(),
            ));
            view.request_leave_workspace(cx);
            view.resolve_leave_workspace(LeaveWorkspaceChoice::SaveLocalCopyThenLeave, cx);
        });

        if fault.is_some() {
            assert!(members.inner.borrow().left_calls.is_empty(), "{fault:?}");
            shell.update(|view, _, _| {
                assert_eq!(view.state().store.active_workspace().id, shell_id);
                assert!(view.collab_state().members.error().is_some(), "{fault:?}");
            });
        } else {
            assert_eq!(
                members.inner.borrow().left_calls.as_slice(),
                [(alice, "ws-team".into())]
            );
            let (mut reopened, _) =
                affine_desktop::DesktopDocStore::open_sqlite_file(&output).unwrap();
            assert_eq!(reopened.active_workspace().id, "ws-team-local");
            let backing = reopened.sqlite_backing.clone().unwrap();
            for (id, expected) in [
                ("doc-hot", hot),
                ("doc-cold", cold_with_image),
                ("doc-file", sqlite_only),
            ] {
                let stored = backing.load_doc_update(id).unwrap().unwrap();
                let decode = blocksuite_playground_doc::crdt_v1::read_validated_snapshot_v1;
                let actual = decode(id, &stored).unwrap();
                let expected = decode(id, &expected).unwrap();
                assert_eq!(actual.root, expected.root, "{id}");
                assert_eq!(actual.detached, expected.detached, "{id}");
            }
            assert!(reopened.ensure_doc_hydrated("doc-cold").unwrap());
            let mut copied_blobs = backing.load_all_blobs().unwrap();
            copied_blobs.sort_by(|a, b| a.0.cmp(&b.0));
            assert_eq!(copied_blobs, blobs);
        }
        drop(shell);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_leave_with_a_local_copy_waits_for_a_busy_session_without_a_blocked_shell() {
    let shell = TestShell::new();
    let cloud = MockCloud::new("alice");
    cloud.add_signed_in_account("alice");
    let members = MockMembersPort::default();
    let key = (scope("alice"), "ws-team".to_owned());
    let page = make_doc_snapshot("doc-a", "A", &["Body"]);
    (cloud.inner.borrow_mut().workspace_docs)
        .insert(key.clone(), vec![("doc-a".into(), "A".into(), page)]);
    open_collab(&shell, &cloud, &members);
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(key.0.clone(), key.1.clone(), "Team".into(), cx);
    });
    shell.update(|view, _, cx| {
        assert!(view.state_mut().store.toggle_favorite("doc-a"));
        view.load_workspace_members(true, cx);
    });
    shell.update(|view, _, cx| view.request_leave_workspace(cx));
    let session = cloud.inner.borrow().workspace_sessions[&key].clone();
    // The leave starts while a sync tick holds the session.
    let held = session.lock().unwrap();
    shell.update(|view, _, cx| {
        view.resolve_leave_workspace(LeaveWorkspaceChoice::SaveLocalCopyThenLeave, cx);
    });
    for _ in 0..3 {
        shell
            .platform
            .advance_clock(std::time::Duration::from_millis(16));
        shell.run_parked();
        assert!(cloud.inner.borrow().persisted_local_copies.is_empty());
        assert!(members.inner.borrow().left_calls.is_empty());
    }
    drop(held);
    shell
        .platform
        .advance_clock(std::time::Duration::from_millis(16));
    shell.run_parked();
    assert_eq!(cloud.inner.borrow().persisted_local_copies.len(), 1);
    assert_eq!(members.inner.borrow().left_calls.as_slice(), [key]);
}

#[test]
fn committed_leave_updates_only_the_departed_account_after_settings_close() {
    for switch in [false, true] {
        let shell = TestShell::new();
        let cloud = MockCloud::new("alice");
        cloud.add_signed_in_account("alice");
        cloud.add_signed_in_account("bob");
        let gate = Gate::default();
        let members = MockMembersPort::default();
        members.inner.borrow_mut().leave_gate = Some(gate.clone());
        open_collab(&shell, &cloud, &members);
        let mut ids = Vec::new();
        for user in ["bob", "alice"] {
            shell.update(|view, _, cx| {
                view.select_cloud_workspace(scope(user), "ws-team".into(), "Team".into(), cx);
            });
            ids.push(shell.update(|view, _, _| view.state().store.active_workspace().id.clone()));
        }
        shell.update(|view, _, cx| {
            view.state_mut().open_settings();
            view.load_workspace_members(true, cx);
        });
        shell.update(|view, _, cx| view.request_leave_workspace(cx));
        assert_eq!(
            members.inner.borrow().left_calls.as_slice(),
            [(scope("alice"), "ws-team".into())]
        );
        shell.update(|view, _, cx| {
            view.state_mut().close_modal();
            if switch {
                view.select_cloud_workspace(scope("bob"), "ws-team".into(), "Team".into(), cx);
            }
        });
        gate.open();
        shell.run_parked();
        shell.update(|view, _, _| {
            assert!(view.state().modal.is_none());
            let store = &view.state().store;
            assert!(!store.workspaces.iter().any(|ws| ws.id == ids[1]));
            assert!(store.workspaces.iter().any(|ws| ws.id == ids[0]));
            if switch {
                assert_eq!(store.active_workspace().id, ids[0]);
            }
        });
    }
}

fn desktop_has_joined_workspace(shell: &TestShell, user: &str) -> bool {
    let id = format!(
        "desktop.sidebar.cloud_workspace.{}",
        ui::hash(&(&scope(user), &"ws-invited".to_owned()))
    );
    shell.update(|view, _, cx| {
        view.close_invite_modal(cx);
        let sidebar = &mut view.state_mut().sidebar;
        sidebar.open = true;
        sidebar.workspace_menu_open = true;
        cx.notify();
    });
    shell.run_parked();
    shell.update(|_, window, _| {
        let frame = window.frame_snapshot();
        assert!(
            frame
                .elements
                .contains_key("desktop.sidebar.workspace_menu")
        );
        frame.elements.contains_key(&id)
    })
}

#[test]
fn committed_invite_updates_its_account_after_close_or_account_change() {
    for change in ["close", "switch", "revoke"] {
        let shell = TestShell::new();
        let cloud = MockCloud::new("alice");
        cloud.add_signed_in_account("alice");
        cloud.add_signed_in_account("bob");
        let gate = Gate::default();
        let members = MockMembersPort::default();
        members.inner.borrow_mut().accept_gate = Some(gate.clone());
        open_collab(&shell, &cloud, &members);
        shell.update(|view, _, cx| {
            view.select_cloud_workspace(scope("alice"), "ws-team".into(), "Team".into(), cx);
        });
        shell.update(|view, _, cx| view.open_invite(origin(), InviteToken::new("invite"), cx));
        shell.update(|view, _, cx| view.accept_current_invite(cx));
        assert_eq!(
            members.inner.borrow().accept_calls.as_slice(),
            [(scope("alice"), "invite".into())]
        );
        let opening_workspace = Gate::default();
        if change == "switch" {
            cloud.inner.borrow_mut().workspace_open_gate = Some(opening_workspace.clone());
        }
        shell.update(|view, _, cx| {
            view.close_invite_modal(cx);
            if change == "revoke" {
                view.cloud_remote_error(scope("alice"), None, RemoteError::AccountDeleted, cx);
            }
            if change != "close" {
                view.select_cloud_workspace(scope("bob"), "ws-team".into(), "Team".into(), cx);
            }
        });
        gate.open();
        shell.run_parked();
        opening_workspace.open();
        shell.run_parked();
        shell.update(|view, _, _| assert!(view.collab_state().invite.is_none()));
        assert_eq!(
            desktop_has_joined_workspace(&shell, "alice"),
            change != "revoke"
        );
        assert!(!desktop_has_joined_workspace(&shell, "bob"));
    }
}

#[test]
fn invite_confirmation_reads_again_without_accepting_again_after_reopen() {
    for reason in [
        InviteConfirmationReason::RateLimited,
        InviteConfirmationReason::TransientNetwork,
    ] {
        let shell = TestShell::new();
        let cloud = MockCloud::new("alice");
        cloud.add_signed_in_account("alice");
        let members = MockMembersPort::default();
        {
            let mut inner = members.inner.borrow_mut();
            inner.pending_reason = Some(reason);
            inner
                .confirmation_results
                .push_back(Err(RemoteError::TransientNetwork));
            inner
                .confirmation_results
                .push_back(Ok(AcceptInviteOutcome::Accepted {
                    workspace_id: "ws-invited".into(),
                }));
        }
        open_collab(&shell, &cloud, &members);
        shell.update(|view, _, cx| view.open_invite(origin(), InviteToken::new("invite"), cx));
        shell.update(|view, _, cx| view.accept_current_invite(cx));
        shell.update(|view, _, cx| {
            assert!(
                view.collab_state()
                    .invite
                    .as_ref()
                    .unwrap()
                    .is_pending_confirmation()
            );
            view.close_invite_modal(cx);
            view.open_invite(origin(), InviteToken::new("invite"), cx);
        });
        shell.update(|view, _, cx| view.accept_current_invite(cx));
        shell.update(|view, _, cx| {
            assert!(
                view.collab_state()
                    .invite
                    .as_ref()
                    .unwrap()
                    .is_pending_confirmation()
            );
            view.accept_current_invite(cx);
        });
        let inner = members.inner.borrow();
        assert_eq!(
            inner.accept_calls.as_slice(),
            [(scope("alice"), "invite".into())]
        );
        assert_eq!(
            inner.confirm_calls,
            vec![(scope("alice"), "ws-invited".into()); 2]
        );
        assert!(desktop_has_joined_workspace(&shell, "alice"));
    }
}

#[test]
fn member_mutations_apply_the_signed_in_users_permissions() {
    let shell = TestShell::new();
    let cloud = MockCloud::new("alice");
    cloud.add_signed_in_account("alice");
    let members = MockMembersPort::default();
    {
        let mut inner = members.inner.borrow_mut();
        inner.caps.administrators_manage = false;
        inner.members[1].user_id = Some("alice".into());
        inner.members[1].role = WorkspaceRole::Admin;
        inner.members[2].role = WorkspaceRole::Admin;
        inner.members[3].status = MemberInviteStatus::Pending;
    }
    open_collab(&shell, &cloud, &members);
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(scope("alice"), "ws-team".into(), "Team".into(), cx);
    });
    shell.update(|view, _, cx| view.load_workspace_members(true, cx));
    for id in ["alice", "u-0", "u-2", "u-3"] {
        shell.update(|view, _, cx| {
            view.approve_workspace_member(id.into(), cx);
            view.update_workspace_member_role(id.into(), WorkspaceRole::Admin, cx);
            view.update_workspace_member_role(id.into(), WorkspaceRole::Collaborator, cx);
            view.request_transfer_ownership(id.into(), id.into(), cx);
            view.confirm_member_action(cx);
            if id != "u-3" {
                view.request_revoke_member(id.into(), id.into(), cx);
                view.confirm_member_action(cx);
            }
        });
    }
    assert!(members.inner.borrow().member_writes.is_empty());
    shell.update(|view, _, cx| {
        view.request_revoke_member("u-3".into(), "Pending".into(), cx);
        view.confirm_member_action(cx);
    });
    assert_eq!(members.inner.borrow().member_writes, ["remove u-3"]);
}

fn enter_workbench_title(shell: &mut TestShell, text: &str) -> bool {
    let bounds = shell.update(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .get("desktop.topbar.title")
            .map(|item| item.bounds)
    });
    let Some(bounds) = bounds else {
        return false;
    };
    shell.window.simulate_click(point(
        px(bounds.x + bounds.width / 2.0),
        px(bounds.y + bounds.height / 2.0),
    ));
    shell.run_parked();
    shell.update(|_, window, _| {
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.topbar.title_input")
        );
    });
    let mut input = shell.window.take_input_handler().expect("title input");
    input.replace_text_in_range(None, text);
    shell.window.set_input_handler(input);
    shell.app.update(|cx| {
        ui::AnyWindowHandle::from(shell.handle)
            .update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
            })
            .expect("desktop window");
    });
    shell.run_parked();
    true
}

#[test]
fn leave_freezes_title_and_page_input_until_the_copy_and_leave_finish() {
    for (pause_in_copy, fail) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut shell = TestShell::new();
        let cloud = MockCloud::new("alice");
        cloud.add_signed_in_account("alice");
        let members = MockMembersPort::default();
        let gate = Gate::default();
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let dir = std::env::temp_dir().join(format!("affine-leave-freeze-{nonce:x}"));
        std::fs::create_dir(&dir).unwrap();
        let output = dir.join("copy.affine");
        let original = make_doc_snapshot("doc-draft", "Draft", &["Draft body"]);
        let root = make_root_update("ws-team", "doc-draft", "Draft");
        let db = WorkspaceDb::from_root_update_v1("ws-team", "alice", 8, &root, &[]).unwrap();
        let mut session = WorkspaceSession::from_workspace_db(
            db,
            8,
            affine_client::HostKind::Native,
            "srv",
            origin().as_str(),
            100,
        )
        .unwrap();
        let mut page = PageDocSession::new("doc-draft", 9).unwrap();
        page.apply_remote_update_v1(&original).unwrap();
        session.register_loaded_doc("doc-draft", page);
        {
            let mut inner = cloud.inner.borrow_mut();
            inner.workspace_sessions.insert(
                (scope("alice"), "ws-team".into()),
                Arc::new(Mutex::new(session)),
            );
            inner.workspace_docs.insert(
                (scope("alice"), "ws-team".into()),
                vec![("doc-draft".into(), "Draft".into(), original.clone())],
            );
            inner.sqlite_copy_path = Some(output.clone());
            if pause_in_copy {
                inner.persist_copy_gate = Some(gate.clone());
                inner.fail_copy = fail;
            }
        }
        if !pause_in_copy {
            let mut inner = members.inner.borrow_mut();
            inner.leave_gate = Some(gate.clone());
            if fail {
                inner.leave_result = Err(RemoteError::TransientNetwork);
            }
        }
        open_collab(&shell, &cloud, &members);
        shell.update(|view, _, cx| {
            view.select_cloud_workspace(scope("alice"), "ws-team".into(), "Team".into(), cx);
        });
        shell.update(|view, _, cx| {
            view.state_mut().open_doc_in_active_pane("doc-draft");
            assert!(view.state_mut().store.toggle_favorite("doc-draft"));
            view.state_mut().open_settings();
            view.load_workspace_members(true, cx);
        });
        shell.update(|view, _, cx| {
            view.request_leave_workspace(cx);
            view.resolve_leave_workspace(LeaveWorkspaceChoice::SaveLocalCopyThenLeave, cx);
            view.state_mut().close_modal();
            cx.notify();
        });
        shell.run_parked();
        assert_eq!(cloud.inner.borrow().persisted_local_copies.len(), 1);
        assert_eq!(
            members.inner.borrow().left_calls.len(),
            usize::from(!pause_in_copy)
        );

        assert!(!enter_workbench_title(&mut shell, "New draft title"));
        shell.update(|view, window, cx| {
            let editor = view
                .editor_host()
                .pane_entity(view.state().split.active().id)
                .expect("page editor");
            editor.update(cx, |page, cx| {
                assert!(page.page_readonly());
                let cursor = DocPoint::new("p-0", 1);
                page.select_document_range(
                    DocumentSelection {
                        anchor: cursor.clone(),
                        focus: cursor,
                    },
                    window,
                    cx,
                );
            });
        });
        if let Some(mut input) = shell.window.take_input_handler() {
            input.replace_text_in_range(None, "New draft body");
            shell.window.set_input_handler(input);
        }
        shell.update(|view, _, cx| {
            view.sync_editors(cx);
            let draft = view.state().store.get_doc("doc-draft").unwrap();
            assert!(view.state().store.is_readonly_sqlite());
            assert_eq!(draft.meta.title, "Draft");
            let original = blocksuite_playground_doc::crdt_v1::read_validated_snapshot_v1(
                "doc-draft",
                &original,
            )
            .unwrap();
            assert_eq!(draft.snapshot().root, original.root);
        });

        gate.open();
        shell.run_parked();
        if fail {
            shell.update(|view, _, cx| {
                assert!(!view.state().store.is_readonly_sqlite());
                let editor = view
                    .editor_host()
                    .pane_entity(view.state().split.active().id)
                    .expect("page editor");
                assert!(!editor.read(cx).page_readonly());
                assert!(view.collab_state().members.error().is_some());
            });
            assert!(enter_workbench_title(&mut shell, "New draft title"));
            shell.update(|view, _, _| {
                assert_eq!(
                    view.state().store.get_doc("doc-draft").unwrap().meta.title,
                    "New draft title"
                );
            });
        } else {
            shell.update(|view, _, _| {
                assert!(!view.state().store.is_readonly_sqlite());
                assert_eq!(view.state().store.active_workspace().id, "ws-team-local");
                assert_eq!(
                    view.state().store.get_doc("doc-draft").unwrap().meta.title,
                    "Draft"
                );
            });
            let (mut copy, _) = affine_desktop::DesktopDocStore::open_sqlite_file(&output).unwrap();
            assert!(copy.ensure_doc_hydrated("doc-draft").unwrap());
            let expected = blocksuite_playground_doc::crdt_v1::read_validated_snapshot_v1(
                "doc-draft",
                &original,
            )
            .unwrap();
            assert_eq!(
                copy.get_doc("doc-draft").unwrap().snapshot().root,
                expected.root
            );
        }
        drop(shell);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn terminal_invite_confirmation_errors_close_the_retry_and_clear_its_receipt() {
    for (error, outcome) in [
        (
            RemoteError::InvalidOrExpiredInvite,
            InviteOutcomeKind::ExpiredOrRevoked,
        ),
        (
            RemoteError::InviteAccountMismatch,
            InviteOutcomeKind::OtherAccount,
        ),
        (RemoteError::AlreadyMember, InviteOutcomeKind::AlreadyMember),
        (
            RemoteError::SeatLimitExceeded,
            InviteOutcomeKind::SeatLimitReached,
        ),
    ] {
        let shell = TestShell::new();
        let cloud = MockCloud::new("alice");
        cloud.add_signed_in_account("alice");
        let members = MockMembersPort::default();
        {
            let mut inner = members.inner.borrow_mut();
            inner.pending_reason = Some(InviteConfirmationReason::TransientNetwork);
            inner.confirmation_results.push_back(Err(error));
        }
        open_collab(&shell, &cloud, &members);
        shell.update(|view, _, cx| view.open_invite(origin(), InviteToken::new("invite"), cx));
        shell.update(|view, _, cx| view.accept_current_invite(cx));
        shell.update(|view, _, cx| view.accept_current_invite(cx));
        shell.update(|view, _, cx| {
            let invite = view.collab_state().invite.as_ref().unwrap();
            assert_eq!(invite.outcome.as_ref(), Some(&outcome));
            assert!(!invite.is_pending_confirmation());
            view.accept_current_invite(cx);
        });
        assert_eq!(members.inner.borrow().accept_calls.len(), 1);
        assert_eq!(members.inner.borrow().confirm_calls.len(), 1);
        shell.update(|view, _, cx| {
            view.close_invite_modal(cx);
            view.open_invite(origin(), InviteToken::new("invite"), cx);
        });
        shell.update(|view, _, cx| view.accept_current_invite(cx));
        assert_eq!(members.inner.borrow().accept_calls.len(), 2);
        assert_eq!(members.inner.borrow().confirm_calls.len(), 1);
    }
}
