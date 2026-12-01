//! History restore tests with controlled archive and document push results.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    future::poll_fn,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
};

use affine_client::{
    HostKind, SqliteWorkspaceStore, WorkspaceSession,
    auth::{
        AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError, VaultFuture,
    },
    enable_cloud::SourceFuture,
    host::{MemoryHostBridge, PlatformKind},
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, DocHistoryEntry, DocHistoryPage, DocHistoryPort,
        DocHistorySnapshot, DocumentPeer, LoginExchange, LoginPreflight, OAuthStart, PeerInput,
        PeerTransportAction, PushUpdate, Quota, RefreshAttempt, RemoteError, RemoteFuture,
        RemoteResult, RemoteWorkspace, ServerProbe, ServerProbePort, SessionGrant, SessionInfo,
        SessionPort,
    },
};
use affine_desktop::{
    DesktopAppState, DesktopShellView,
    cloud::{
        DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopCollabPorts, DesktopMigration,
    },
    doc_store::{LiveDocEntry, PendingUpdates, WorkspaceBucket},
    register_desktop_fonts,
};
use affine_store::{
    AccountScope, CanonicalOrigin, DocAddress, PeerSyncEvent, PeerSyncState,
    workspace_db::PageIdSource,
};
use blocksuite_playground_doc::{
    read::PageSnapshot,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform, HeadlessWindow,
    Window, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const DOC: &str = "history-doc";
const OTHER: &str = "other-doc";
const SPACE: &str = "history-space";
const ORIGIN: &str = "https://app.affine.pro";
const QUEUED: &str = "Recovery update is queued. Reload the document to see the restored version.";

fn origin() -> CanonicalOrigin {
    CanonicalOrigin::parse(ORIGIN).unwrap()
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

struct TestShell {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl TestShell {
    fn new() -> Self {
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
                        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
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

type WorkspaceKey = (AccountScope, String);

#[derive(Clone, Default)]
struct TestCloud {
    credentials: Rc<BTreeMap<AccountScope, AccountCredentials>>,
    workspaces: Rc<RefCell<BTreeMap<WorkspaceKey, DesktopCloudWorkspace>>>,
}

impl TestCloud {
    fn new() -> Self {
        let credentials = ["lin", "sam"]
            .into_iter()
            .map(|name| {
                let scope = scope(name);
                (
                    scope.clone(),
                    AccountCredentials {
                        scope,
                        generation: 1,
                        session_epoch: 1,
                        session: SessionInfo {
                            id: name.into(),
                            device_name: None,
                            expires_at_ms: None,
                            ..Default::default()
                        },
                        credential: StoredCredential::Tokens {
                            access_token: "test-access".into(),
                            refresh_token: "test-refresh".into(),
                            access_expires_at_ms: None,
                        },
                        session_expired: false,
                        pending_refresh: None,
                    },
                )
            })
            .collect();
        Self {
            credentials: Rc::new(credentials),
            ..Default::default()
        }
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

impl SessionPort for TestCloud {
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
        Box::pin(async { Err(RemoteError::ReadOnly) })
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

impl CatalogPort for TestCloud {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        Box::pin(async { Ok(Vec::new()) })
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

unsupported_settings_ports!(TestCloud);

impl ServerProbePort for TestCloud {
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

impl CredentialVault for TestCloud {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        Box::pin(async { Ok(self.credentials.keys().cloned().collect()) })
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        Box::pin(async move {
            self.credentials
                .get(scope)
                .cloned()
                .ok_or(VaultError::NotFound)
        })
    }

    fn compare_and_swap(&mut self, _: Option<u64>, _: AccountCredentials) -> VaultFuture<'_, ()> {
        Box::pin(async { unreachable!("test does not change credentials") })
    }

    fn remove<'a>(&'a mut self, _: &'a AccountScope, _: u64) -> VaultFuture<'a, ()> {
        Box::pin(async { unreachable!("test does not change credentials") })
    }
}

impl DesktopCloudHost for TestCloud {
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
        let workspace = self
            .workspaces
            .borrow_mut()
            .remove(&(scope.clone(), workspace_id.into()));
        Box::pin(async move {
            workspace
                .ok_or_else(|| affine_client::ClientError::Store("Test workspace is absent".into()))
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

struct RejectPush(DocAddress);

impl DocumentPeer for RejectPush {
    fn state(&self) -> PeerSyncState {
        PeerSyncState::Offline
    }

    fn pending_pushes(&self) -> usize {
        0
    }

    fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }

    fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }

    fn push(&mut self, update: PushUpdate, _: i64) -> RemoteResult<()> {
        if update.address == self.0 {
            return Err(RemoteError::TransientNetwork);
        }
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

fn workspace(
    account: &AccountScope,
    space: &str,
    docs: &[(&str, &[u8])],
    rejected_doc: Option<&str>,
) -> DesktopCloudWorkspace {
    let mut session = WorkspaceSession::new(
        space,
        &account.user_id,
        11,
        HostKind::Native,
        "srv",
        ORIGIN,
        100,
    )
    .unwrap();
    if let Some(id) = rejected_doc {
        let address = session.doc_address(id).unwrap();
        session
            .bind_document_peer(Box::new(RejectPush(address)))
            .unwrap();
    }
    let mut host = MemoryHostBridge::new(HostKind::Native, "test-host");
    session
        .refresh_sync_credentials(&mut host, ORIGIN, Some("test-access".into()), 100)
        .unwrap();
    let mut bucket = WorkspaceBucket::empty_for_workspace(space).unwrap();
    for &(id, bytes) in docs {
        let mut live = PageDocSession::new(id, 12).unwrap();
        live.apply_remote_update_v1(bytes).unwrap();
        let snapshot = live.read_page_snapshot().unwrap();
        let title = snapshot.title().to_owned();
        session
            .directory()
            .lock_directory()
            .db_mut()
            .create_page(PageIdSource::Explicit(id), &title, 100)
            .unwrap();
        session.register_loaded_doc(id, live);

        let mut replica = PageDocSession::new(id, 13).unwrap();
        replica.apply_remote_update_v1(bytes).unwrap();
        let revision = replica.revision();
        bucket
            .directory
            .db_mut()
            .create_page(PageIdSource::Explicit(id), &title, 100)
            .unwrap();
        bucket.docs.insert(
            id.into(),
            LiveDocEntry {
                meta: affine_desktop::DesktopDocMeta {
                    id: id.into(),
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
                session: replica,
                note_id: "note-1".into(),
                surface_id: String::new(),
                snapshot,
                revision,
                hydration: affine_desktop::doc_store::DocHydrationState::Hydrated,
            },
        );
    }
    session.drain_persist_updates();
    bucket.directory.db_mut().drain_pending_updates();
    DesktopCloudWorkspace {
        session: Arc::new(Mutex::new(session)),
        editor_updates: PendingUpdates::default(),
        bucket,
    }
}

#[derive(Default)]
struct ArchiveGate {
    released: Cell<bool>,
    waiter: RefCell<Option<Waker>>,
}

impl ArchiveGate {
    fn release(&self) {
        self.released.set(true);
        self.waiter
            .borrow_mut()
            .take()
            .expect("archive must have started")
            .wake();
    }
}

struct HistoryPort {
    entry: DocHistoryEntry,
    versions: BTreeMap<WorkspaceKey, Vec<u8>>,
    archive: Rc<ArchiveGate>,
}

impl DocHistoryPort for HistoryPort {
    fn list_doc_histories<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace: &'a str,
        _: &'a str,
        _: Option<&'a str>,
        _: u32,
    ) -> RemoteFuture<'a, DocHistoryPage> {
        Box::pin(async move {
            let mut entry = self.entry.clone();
            entry.editor_name = Some(format!("{} {workspace}", scope.user_id));
            Ok(DocHistoryPage {
                entries: vec![entry],
                has_more: false,
            })
        })
    }

    fn fetch_history_snapshot<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace: &'a str,
        _: &'a str,
        _: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, DocHistorySnapshot> {
        Box::pin(async move {
            Ok(DocHistorySnapshot {
                timestamp_ms: self.entry.timestamp_ms,
                update_v1: self
                    .versions
                    .get(&(scope.clone(), workspace.to_owned()))
                    .cloned()
                    .ok_or_else(|| RemoteError::Protocol("Missing test history".into()))?,
            })
        })
    }

    fn archive_before_recover<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(poll_fn(|cx| {
            if self.archive.released.get() {
                Poll::Ready(Ok(()))
            } else {
                self.archive.waiter.replace(Some(cx.waker().clone()));
                Poll::Pending
            }
        }))
    }
}

#[derive(Clone, Copy, Debug)]
enum DuringArchive {
    Nothing,
    Edit,
    OpenOtherDoc,
    Switch { target: SwitchTarget, reopen: bool },
}

#[derive(Clone, Copy, Debug)]
enum SwitchTarget {
    Workspace,
    Account,
}

fn check_page(page: &PageSnapshot, title: &str, has_latest_block: bool) {
    assert_eq!(page.title(), title);
    let body = page.block("p-0").unwrap();
    assert!(matches!(
        &body.content,
        blocksuite_playground_doc::read::BlockContent::Paragraph { text, .. }
            if text.plain == "Original body"
    ));
    assert_eq!(page.block("latest-block").is_some(), has_latest_block);
}

fn check_editor(
    view: &DesktopShellView,
    cx: &Context<DesktopShellView>,
    check: impl FnOnce(&PageSnapshot),
) {
    let pane_id = view.state().split.active().id;
    let editor = view
        .editor_host()
        .pane_entity(pane_id)
        .expect("mounted editor");
    check(editor.read(cx).page_snapshot().expect("editor snapshot"));
}

struct RestoredWorkspace {
    session: Arc<Mutex<WorkspaceSession>>,
    original_bytes: Vec<u8>,
    before_revision: u64,
}

fn restore(rejected_doc: Option<&str>, step: DuringArchive) -> RestoredWorkspace {
    let older = make_doc_snapshot(DOC, "Earlier title", &["Original body"]);
    let mut live = PageDocSession::new(DOC, 2).unwrap();
    live.apply_remote_update_v1(&older).unwrap();
    live.set_block_title_text("root", "Current title", 40)
        .unwrap();
    live.add_block(
        "latest-block",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Added later".into(),
        },
        Some("note-1"),
        None,
        41,
    )
    .unwrap();
    let original_bytes = live.encode_update_v1().unwrap();
    let other = make_doc_snapshot(OTHER, "Another document", &["Other body"]);
    let other_space = make_doc_snapshot(DOC, "Another workspace", &["Other workspace body"]);
    let other_account = make_doc_snapshot(DOC, "Another account", &["Other account body"]);
    let lin = scope("lin");
    let sam = scope("sam");
    let cloud = TestCloud::new();
    let first = workspace(
        &lin,
        SPACE,
        &[(DOC, &original_bytes), (OTHER, &other)],
        rejected_doc,
    );
    let session = first.session.clone();
    let editor_updates = first.editor_updates.clone();
    cloud.workspaces.borrow_mut().extend([
        ((lin.clone(), SPACE.into()), first),
        (
            (lin.clone(), "other-space".into()),
            workspace(&lin, "other-space", &[(DOC, &other_space)], None),
        ),
        (
            (sam.clone(), SPACE.into()),
            workspace(&sam, SPACE, &[(DOC, &other_account)], None),
        ),
    ]);

    let shell = TestShell::new();
    let archive = Rc::new(ArchiveGate::default());
    let entry = DocHistoryEntry {
        timestamp_ms: 1_764_300_700_000,
        opaque_version_token: "earlier".into(),
        editor_name: None,
        editor_avatar_url: None,
    };
    shell.update(|view, _, cx| {
        view.attach_cloud(cloud.controller(), cx);
        view.attach_collab_ports(
            DesktopCollabPorts {
                history: Some(Box::new(HistoryPort {
                    entry,
                    versions: BTreeMap::from([
                        ((lin.clone(), SPACE.into()), older),
                        (
                            (lin.clone(), "other-space".into()),
                            make_doc_snapshot(DOC, "Workspace history", &["Workspace version"]),
                        ),
                        (
                            (sam.clone(), SPACE.into()),
                            make_doc_snapshot(DOC, "Account history", &["Account version"]),
                        ),
                    ]),
                    archive: archive.clone(),
                })),
                ..Default::default()
            },
            cx,
        );
    });
    shell.update(|view, _, cx| {
        view.select_cloud_workspace(lin.clone(), SPACE.into(), "History".into(), cx)
    });
    shell.update(|view, _, cx| {
        view.state_mut().open_doc_in_active_pane(DOC);
        cx.notify();
    });
    shell.update(|view, _, cx| {
        check_editor(view, cx, |page| check_page(page, "Current title", true));
        view.open_doc_history(DOC, cx);
    });
    shell.update(|view, _, cx| view.select_history_entry(0, cx));
    shell.update(|view, _, cx| {
        view.request_restore_history(cx);
        assert!(view.confirm_restore_history(cx));
    });
    assert!(archive.waiter.borrow().is_some());
    let before_revision = session.lock().unwrap().doc_revision(DOC).unwrap();

    let mut switched_session = None;
    match step {
        DuringArchive::Nothing => {}
        DuringArchive::Edit => shell.update(|view, _, cx| {
            let pane = view.state().split.active().id;
            view.editor_host()
                .pane_entity(pane)
                .unwrap()
                .update(cx, |editor, cx| {
                    editor.edit_document(cx, |state| {
                        state
                            .workspace
                            .page_mut(DOC)
                            .unwrap()
                            .set_block_title_text("root", "Edit during archive", 200)
                            .unwrap();
                    });
                });
        }),
        DuringArchive::OpenOtherDoc => shell.update(|view, _, cx| {
            view.state_mut().open_doc_in_active_pane(OTHER);
            cx.notify();
        }),
        DuringArchive::Switch { target, reopen } => {
            let (account, space) = match target {
                SwitchTarget::Workspace => (lin, "other-space"),
                SwitchTarget::Account => (sam, SPACE),
            };
            let target_session = cloud.workspaces.borrow()[&(account.clone(), space.into())]
                .session
                .clone();
            let target_revision = target_session.lock().unwrap().doc_revision(DOC);
            switched_session = Some((target_session, target_revision));
            shell.update(|view, _, cx| {
                let old = view.collab_state().history.as_ref().unwrap();
                assert_eq!(old.doc_title, "Current title");
                assert_eq!(
                    old.preview_session.current().unwrap().title(),
                    "Earlier title"
                );
                view.select_cloud_workspace(account.clone(), space.into(), "Other".into(), cx);
            });
            shell.update(|view, _, cx| {
                assert!(
                    view.collab_state().history.is_none(),
                    "archive still pending"
                );
                view.state_mut().open_doc_in_active_pane(DOC);
                if reopen {
                    view.open_doc_history(DOC, cx);
                    let history = view.collab_state().history.as_ref().unwrap();
                    assert_eq!(history.scope, account);
                    assert_eq!(history.workspace_id, space);
                    assert!(history.loading_list);
                    assert!(history.preview_session.current().is_none());
                }
                cx.notify();
            });
        }
    }
    archive.release();
    shell.run_parked();
    shell.update(|view, _, cx| {
        if let DuringArchive::Switch { target, reopen } = step {
            let (account, workspace, title, historical_title) = match target {
                SwitchTarget::Workspace => (
                    "lin",
                    "other-space",
                    "Another workspace",
                    "Workspace history",
                ),
                SwitchTarget::Account => ("sam", SPACE, "Another account", "Account history"),
            };
            check_editor(view, cx, |page| assert_eq!(page.title(), title));
            assert_eq!(
                view.state().store.get_doc(DOC).unwrap().snapshot.title(),
                title
            );
            if reopen {
                let history = view.collab_state().history.as_ref().unwrap();
                assert_eq!(history.scope, scope(account));
                assert_eq!(history.workspace_id, workspace);
                assert_eq!(history.doc_title, title);
                assert_eq!(
                    history.preview_session.current().unwrap().title(),
                    historical_title
                );
                assert_eq!(
                    history.entries[0].editor_name.as_deref(),
                    Some(format!("{account} {workspace}").as_str())
                );
                assert!(!history.is_busy());
                assert!(history.error.is_none());
            } else {
                assert!(view.collab_state().history.is_none());
            }
            return;
        }
        let history = view.collab_state().history.as_ref().unwrap();
        assert!(!history.restoring, "{step:?}");
        match step {
            DuringArchive::Nothing if rejected_doc == Some(SPACE) => {
                assert_eq!(history.doc_title, "Earlier title");
                check_editor(view, cx, |page| check_page(page, "Earlier title", false));
                check_page(
                    &view.state().store.get_doc(DOC).unwrap().snapshot,
                    "Earlier title",
                    false,
                );
                assert_eq!(history.error.as_deref(), Some(QUEUED));
                assert!(editor_updates.lock().unwrap().is_empty());
            }
            DuringArchive::Nothing => {
                check_editor(view, cx, |page| check_page(page, "Current title", true));
                let error = history.error.as_deref().unwrap();
                assert_eq!(error, "Cannot queue the recovery update");
            }
            DuringArchive::Edit => {
                check_editor(view, cx, |page| {
                    check_page(page, "Edit during archive", true)
                });
                assert!(
                    history
                        .error
                        .as_deref()
                        .unwrap()
                        .contains("Document changed")
                );
                assert!(
                    editor_updates
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|(id, _)| id == DOC)
                );
            }
            DuringArchive::OpenOtherDoc => {
                check_editor(view, cx, |page| {
                    assert_eq!(page.title(), "Another document")
                });
                assert!(
                    history
                        .error
                        .as_deref()
                        .unwrap()
                        .contains("Document changed")
                );
            }
            DuringArchive::Switch { .. } => unreachable!("switch checked above"),
        }
    });
    if let Some((target, before)) = switched_session {
        let target = target.lock().unwrap();
        assert_eq!(target.doc_revision(DOC), before);
        assert!(!target.has_pending_push(DOC));
    }
    RestoredWorkspace {
        session,
        original_bytes,
        before_revision,
    }
}

#[tokio::test]
async fn queued_recovery_updates_the_mounted_editor_and_survives_a_storage_reload() {
    let RestoredWorkspace {
        session,
        original_bytes,
        ..
    } = restore(Some(SPACE), DuringArchive::Nothing);
    let mut session = Arc::into_inner(session).unwrap().into_inner().unwrap();
    assert!(session.has_pending_push(DOC));
    check_page(&session.doc_snapshot(DOC).unwrap(), "Earlier title", false);

    let sqlite = SqliteWorkspaceStore::open_in_memory(SPACE).await.unwrap();
    sqlite
        .persist_doc_update(DOC, &original_bytes, 100)
        .await
        .unwrap();
    assert!(
        sqlite
            .flush_session_mutations(&mut session, None, 300)
            .await
            .unwrap()
            > 0
    );
    let stored = sqlite.load_doc_session(DOC, 30).await.unwrap().unwrap();
    check_page(
        &stored.read_page_snapshot().unwrap(),
        "Earlier title",
        false,
    );
}

#[test]
fn restore_keeps_the_live_page_when_the_document_push_fails_before_apply() {
    let result = restore(Some(DOC), DuringArchive::Nothing);
    let session = result.session.lock().unwrap();
    assert_eq!(session.doc_revision(DOC), Some(result.before_revision));
    check_page(&session.doc_snapshot(DOC).unwrap(), "Current title", true);
    assert_eq!(session.pending_persist_count(), 0);
    assert!(!session.has_pending_push(DOC));
}

#[test]
fn restore_preserves_new_edits_and_does_not_write_after_navigation() {
    for step in [DuringArchive::Edit, DuringArchive::OpenOtherDoc] {
        let result = restore(Some(SPACE), step);
        let session = result.session.lock().unwrap();
        assert_eq!(
            session.doc_revision(DOC),
            Some(result.before_revision),
            "{step:?}"
        );
        check_page(&session.doc_snapshot(DOC).unwrap(), "Current title", true);
        assert!(!session.has_pending_push(DOC), "{step:?}");
    }
}

#[test]
fn switching_account_or_workspace_drops_the_old_history_before_archive_returns() {
    for target in [SwitchTarget::Workspace, SwitchTarget::Account] {
        let result = restore(
            Some(SPACE),
            DuringArchive::Switch {
                target,
                reopen: false,
            },
        );
        let session = result.session.lock().unwrap();
        assert_eq!(session.doc_revision(DOC), Some(result.before_revision));
        assert!(!session.has_pending_push(DOC));
    }
}

#[test]
fn old_archive_completion_leaves_new_account_or_workspace_history_open() {
    for target in [SwitchTarget::Workspace, SwitchTarget::Account] {
        let result = restore(
            Some(SPACE),
            DuringArchive::Switch {
                target,
                reopen: true,
            },
        );
        let session = result.session.lock().unwrap();
        assert_eq!(session.doc_revision(DOC), Some(result.before_revision));
        assert!(!session.has_pending_push(DOC));
    }
}
