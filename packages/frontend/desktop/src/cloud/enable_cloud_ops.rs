//! Move a local workspace into the cloud and mount cloud workspaces in the desktop shell.

use affine_client::{auth::AccountAccess, enable_cloud::EnableCloudPhase, remote::RemoteError};
use affine_store::AccountScope;
use ui::Context;

use super::last_workspace::RestoreMode;
use super::{CloudBinding, CloudDialog, CloudMoveRequest, DesktopCloudWorkspace, RemoteErrorScope};
use crate::{DesktopShellView, doc_store::SessionWriter};

impl DesktopShellView {
    pub(crate) fn open_enable_cloud(&mut self, cx: &mut Context<Self>) {
        self.state.sidebar.dismiss_popups();
        // A move continues only with the account that started it.
        let request_scope = self
            .cloud
            .move_request
            .as_ref()
            .map(|request| request.scope.clone());
        let scope = request_scope.as_ref().or(self.cloud.active_scope.as_ref());
        if scope.is_some_and(|scope| self.cloud.access(scope) == AccountAccess::Active) {
            self.cloud.dialog = Some(CloudDialog::EnableCloud);
            cx.notify();
        } else {
            self.cloud.wake_sign_in_for_cloud = true;
            self.open_cloud_sign_in(None, request_scope, String::new(), cx);
        }
    }
    pub(crate) fn advance_enable_cloud(&mut self, cx: &mut Context<Self>) {
        if self.cloud.move_request.is_none() {
            let Some(scope) = self.cloud.active_scope.clone() else {
                return;
            };
            let local = self.state.store.active_workspace();
            self.cloud.move_request = Some(CloudMoveRequest {
                scope,
                local_id: local.id.clone(),
                name: local.name.clone(),
            });
        }
        let Some(request) = self.cloud.move_request.clone() else {
            return;
        };
        let expected_origin = self.cloud.auth_origin(&request.scope);
        let (task_request, now_ms, revision) = (
            request.clone(),
            self.cloud_now_ms(),
            self.cloud.dialog_revision,
        );
        self.run_cloud(
            async move |cloud| {
                let res = cloud
                    .advance_migration(
                        &task_request.scope,
                        &task_request.local_id,
                        &task_request.name,
                        now_ms,
                    )
                    .await;
                let committed_id = res
                    .is_err()
                    .then(|| cloud.committed_workspace_id())
                    .flatten();
                Ok((res, committed_id))
            },
            move |this, (result, committed_id), cx| match result {
                Ok(Some((id, replica))) => {
                    let activate = this.state.store.active_workspace().id == request.local_id;
                    this.mount_cloud_workspace(
                        request.scope,
                        id,
                        request.name,
                        replica,
                        activate,
                        cx,
                    );
                    this.cloud.move_request = None;
                    this.cloud.enable_cloud_retry_task = None;
                    if matches!(this.cloud.dialog, Some(CloudDialog::EnableCloud)) {
                        this.cloud.dialog = None;
                    }
                }
                Ok(None)
                    if matches!(
                        this.cloud.migration_phase,
                        Some(
                            EnableCloudPhase::Copying
                                | EnableCloudPhase::CatchingUp
                                | EnableCloudPhase::Switching
                                | EnableCloudPhase::Cloud
                        )
                    ) =>
                {
                    // The new timer replaces the old one, so steps never run twice.
                    let retry = this.cloud_retry(cx, |this, cx| {
                        if this.cloud.move_request.is_some() {
                            this.advance_enable_cloud(cx);
                        }
                    });
                    this.cloud.enable_cloud_retry_task = Some(retry);
                }
                Ok(None) => {}
                Err(error) => {
                    this.fail_enable_cloud(&error, revision, cx);
                    let target = committed_id
                        .map(RemoteErrorScope::Workspace)
                        .unwrap_or(RemoteErrorScope::SessionOnly);
                    this.forward_client_error(&request.scope, expected_origin, target, &error, cx);
                }
            },
            cx,
        );
    }
    pub(crate) fn adopt_enable_cloud(&mut self, candidate: String, cx: &mut Context<Self>) {
        let scope = self
            .cloud
            .move_request
            .as_ref()
            .map(|request| request.scope.clone())
            .or_else(|| self.cloud.active_scope.clone());
        let expected_origin = scope.as_ref().map(|scope| self.cloud.auth_origin(scope));
        let candidate_id = candidate.clone();
        let revision = self.cloud.dialog_revision;
        self.run_cloud(
            async move |cloud| Ok(cloud.adopt_migration(&candidate).await),
            move |this, result, cx| match result {
                Ok(()) => this.advance_enable_cloud(cx),
                Err(error) => {
                    this.fail_enable_cloud(&error, revision, cx);
                    if let (Some(scope), Some(origin)) = (scope.as_ref(), expected_origin) {
                        this.forward_client_error(
                            scope,
                            origin,
                            RemoteErrorScope::Workspace(candidate_id),
                            &error,
                            cx,
                        );
                    }
                }
            },
            cx,
        );
    }
    fn fail_enable_cloud(
        &mut self,
        error: impl std::fmt::Display,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        if self.cloud.dialog_revision == revision
            && matches!(self.cloud.dialog, Some(CloudDialog::EnableCloud))
        {
            self.cloud.error = Some(error.to_string());
        }
        self.notify_enable_cloud_failed(cx);
    }
    pub(crate) fn cancel_enable_cloud(&mut self, cx: &mut Context<Self>) {
        self.run_cloud(
            async move |cloud| Ok(cloud.cancel_migration().await?),
            |this, (), _| {
                this.cloud.dialog = None;
                this.cloud.move_request = None;
                this.cloud.enable_cloud_retry_task = None;
            },
            cx,
        );
    }
    /// Stop the workspace move of `scope` after its account access changed. A signed-out or
    /// sealed account drops the move, so a new move must sign in first. An account that must
    /// sign in again keeps the move and continues it after the sign-in.
    pub(super) fn stop_enable_cloud(&mut self, scope: &AccountScope, access: AccountAccess) {
        if self
            .cloud
            .move_request
            .as_ref()
            .is_none_or(|request| &request.scope != scope)
        {
            return;
        }
        self.cloud.enable_cloud_retry_task = None;
        if matches!(access, AccountAccess::SignedOut | AccountAccess::Sealed) {
            self.cloud.move_request = None;
            if matches!(self.cloud.dialog, Some(CloudDialog::EnableCloud)) {
                self.cloud.dialog = None;
            }
        }
    }
    /// Open the cloud workspace that the user chose.
    pub fn select_cloud_workspace(
        &mut self,
        scope: AccountScope,
        id: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if self.choose_opening_workspace(&scope, &id) {
            self.cloud.workspace_error = None;
            cx.notify();
            return;
        }
        self.note_user_navigation();
        self.open_cloud_workspace(scope, id, name, None, cx);
    }
    /// Open a cloud workspace. An open for the start (`restore`, its navigation generation)
    /// mounts only while the user did not navigate, and shows no error.
    pub(super) fn open_cloud_workspace(
        &mut self,
        scope: AccountScope,
        id: String,
        name: String,
        restore: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if restore.is_none() {
            self.cloud.workspace_error = None;
        }
        let expected_origin = self.cloud.auth_origin(&scope);
        let (task_scope, task_id) = (scope.clone(), id.clone());
        self.run_cloud(
            async move |cloud| Ok(cloud.open_workspace(&task_scope, &task_id).await),
            move |this, outcome, cx| {
                if let Err(error) = &outcome {
                    this.forward_client_error(
                        &scope,
                        expected_origin,
                        RemoteErrorScope::Workspace(id.clone()),
                        error,
                        cx,
                    );
                }
                if restore.is_some_and(|nav_gen| !this.finish_workspace_restore(nav_gen, cx)) {
                    return;
                }
                match outcome {
                    Ok(replica) => {
                        this.cloud.workspace_error = None;
                        this.mount_cloud_workspace(
                            scope.clone(),
                            id.clone(),
                            name,
                            replica,
                            true,
                            cx,
                        );
                        let start = restore.and_then(|_| this.cloud.restore.take());
                        let bound = (this.cloud.binding.as_ref()).is_some_and(|binding| {
                            binding.scope == scope && binding.remote_id == id
                        });
                        if let Some(start) = start.filter(|_| bound) {
                            this.open_cloud_link_route(start);
                        }
                    }
                    Err(error) => {
                        let start = restore.and_then(|_| this.cloud.restore.take());
                        if start.is_none_or(|start| start.mode == RestoreMode::Explicit) {
                            this.cloud.workspace_error =
                                Some(format!("Could not open cloud workspace: {error}"));
                        }
                    }
                }
            },
            cx,
        );
    }
    fn mount_cloud_workspace(
        &mut self,
        scope: AccountScope,
        id: String,
        name: String,
        replica: DesktopCloudWorkspace,
        activate: bool,
        cx: &mut Context<Self>,
    ) {
        if self.cloud.pending_errors.iter().any(
            |(pending_scope, pending_origin, pending_id, error)| {
                pending_scope == &scope
                    && pending_origin.is_none_or(|origin| self.cloud.auth_origin(&scope) == origin)
                    && pending_id
                        .as_ref()
                        .is_none_or(|pending_id| pending_id == &id)
                    && matches!(
                        error,
                        RemoteError::PermissionRevoked | RemoteError::AccountDeleted
                    )
            },
        ) {
            return;
        }
        let state = &mut self.state.store;
        let (index, shell_id) = self.cloud.register_workspace(state, &scope, &id, name);
        if !activate {
            self.notify_workspace_move_complete(cx);
            return;
        }
        self.sync_editors(cx);
        self.save_local_workspaces();
        #[cfg(not(target_family = "wasm"))]
        if let Err(error) = self.disconnect_workspace() {
            self.cloud.workspace_error = Some(error.to_string());
            return;
        }
        let binding = self.cloud.binding.take();
        let former = binding.map(|_| self.state.store.active_workspace_idx);
        self.state.bind_cloud_navigation(&shell_id, &scope);
        let store = &mut self.state.store;
        if store.active_workspace_idx != index {
            store.workspace_buckets.insert(index, replica.bucket);
            self.state.switch_workspace(index);
            self.explorer_order_cache.borrow_mut().clear();
        }
        self.state.store.sync_active_workspace_name_from_root();
        if let Some(former) = former.filter(|former| *former != index) {
            self.state.store.workspace_buckets.remove(&former);
        }
        let (now_ms, editor_updates) =
            (self.state.logical_clock_ms, replica.editor_updates.clone());
        let awareness_name = self
            .cloud
            .accounts
            .get(&scope)
            .and_then(|account| account.profile.as_ref())
            .and_then(|profile| profile.name.clone())
            .unwrap_or_default();
        self.state.store.bind_writer(
            SessionWriter::new(
                shell_id.clone(),
                replica.session.clone(),
                replica.editor_updates,
                now_ms,
            )
            .with_awareness_name(awareness_name),
        );
        self.cloud.active_scope = Some(scope.clone());
        self.cloud.binding = Some(CloudBinding {
            scope,
            remote_id: id,
            shell_id,
            session: replica.session,
            editor_updates,
            doc_id: None,
            collaborators: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            web_root_revision: None,
            #[cfg(target_arch = "wasm32")]
            web_doc_revisions: Default::default(),
        });
        self.sync_active_cloud_workspace_name();
        self.cloud.workspace_avatars.release_retired(cx);
        self.state.sidebar.dismiss_popups();
        self.sync_history_recovery_context();
        if let Some(binding) = &self.cloud.binding {
            self.remember_cloud_workspace(&binding.scope, &binding.remote_id);
        }
        self.ensure_workspace_sharing_loaded(false, cx);
    }
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]
    use std::{
        cell::{Cell, RefCell},
        collections::{BTreeMap, BTreeSet},
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    use affine_client::{
        ClientError,
        auth::{
            AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError,
            VaultFuture,
        },
        enable_cloud::{
            CloudCopySource, EnableCloudSnapshot, NoReferences, SourceBlob, SourceDoc,
            SourceFuture, SwitchCommit, TargetView,
        },
        host::PlatformKind,
        remote::{
            AccountMail, AccountPort, AccountProfile, AccountSecurity, AuthorizedBlobSource,
            BlobPort, BlobReceipt, CaptchaProof, CatalogPort, DocumentPeer, LoginExchange,
            LoginMethod, LoginPreflight, OAuthStart, PeerInput, PeerTransportAction, PushUpdate,
            Quota, RefreshAttempt, RemoteFuture, RemoteResult, RemoteWorkspace, ServerProbe,
            ServerProbePort, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
            UserSettings, UserSettingsPatch, UserSettingsPort, WorkspaceQuota,
            WorkspaceSettingsPort, WorkspaceSharing, WorkspaceSharingPatch,
        },
    };
    use affine_store::{CanonicalOrigin, DocAddress, PeerSyncEvent, PeerSyncState};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState,
        cloud::{
            DesktopCloud, DesktopCloudHost, DesktopMigration, DesktopMigrationHost,
            DesktopSignInAction,
        },
        editor_host::tests::open_test_shell,
    };

    const LOCAL_ID: &str = "local-move";
    const REMOTE_ID: &str = "ws-moved";
    const SEARCH_DOC_INTENT: &str = "search-test-doc";

    fn origin() -> CanonicalOrigin {
        CanonicalOrigin::parse("https://app.affine.pro").expect("origin")
    }

    fn scope() -> AccountScope {
        AccountScope {
            origin: origin(),
            user_id: "lin".into(),
        }
    }

    fn search_replica(account: &AccountScope, title: &str) -> DesktopCloudWorkspace {
        let mut db = affine_store::workspace_db::WorkspaceDb::new(REMOTE_ID, &account.user_id, 11);
        db.initialize_meta().expect("workspace metadata");
        let root = db.root().encode_update_v1().expect("workspace root frame");
        let mut replica = crate::cloud::web_replica::web_cloud_workspace(
            account,
            REMOTE_ID,
            crate::StoredDocs::from([(REMOTE_ID.into(), vec![root])]),
            [],
            [],
            10,
        )
        .expect("workspace replica");
        {
            let mut session = replica.session.lock().unwrap();
            let (_, initial) = session
                .create_document(
                    title,
                    affine_client::EditorDocMode::Page,
                    Some(SEARCH_DOC_INTENT),
                    11,
                )
                .expect("shared document ID");
            session.enqueue_pending_persist_updates(initial);
            replica.bucket = crate::cloud::web_replica::web_cloud_bucket(&session).unwrap();
        }
        replica
    }

    #[test]
    fn quick_search_cloud_navigation_uses_registered_account_and_shell_workspace() {
        let doc_id =
            affine_store::workspace_db::derive_page_id_for_op(REMOTE_ID, SEARCH_DOC_INTENT);
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        let (_platform, app, handle, _window) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let local = view.state.current_scope();
                    for (origin, user) in [
                        ("https://first.example.com", "lin"),
                        ("https://second.example.com", "lin"),
                        ("https://second.example.com", "sam"),
                    ] {
                        let account = AccountScope {
                            origin: CanonicalOrigin::parse(origin).unwrap(),
                            user_id: user.into(),
                        };
                        let replica = search_replica(&account, "Cloud architecture");
                        let shell_id = crate::cloud::cloud_shell_workspace_id(&account, REMOTE_ID);
                        view.mount_cloud_workspace(
                            account,
                            REMOTE_ID.into(),
                            "Cloud".into(),
                            replica,
                            true,
                            cx,
                        );
                        let expected = affine_client::Scope::new(user, origin, shell_id);
                        let state = &mut view.state;
                        assert_eq!(
                            state.split.active().history.current().unwrap().scope,
                            expected
                        );
                        state.navigate_active_pane(crate::DesktopRoute::AllDocs);
                        state.navigate_active_pane(crate::DesktopRoute::Doc(doc_id.clone()));
                        assert_eq!(
                            state.split.active().active_route().doc_id(),
                            Some(doc_id.as_str())
                        );
                        assert_eq!(
                            state.split.active().history.current().unwrap().scope,
                            expected
                        );
                    }
                    view.select_local_workspace(0, false, cx);
                    assert_eq!(view.state.current_scope(), local);
                    assert_eq!(
                        view.state.split.active().history.current().unwrap().scope,
                        local
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn quick_search_discards_late_hits_across_server_account_and_local_switches() {
        use crate::quick_search::QuickSearchItem;
        use affine_client::search::BlockSearchHit;
        use tokio::sync::oneshot;

        let doc_id =
            affine_store::workspace_db::derive_page_id_for_op(REMOTE_ID, SEARCH_DOC_INTENT);
        let primary = AccountScope {
            origin: CanonicalOrigin::parse("https://first.example.com").unwrap(),
            user_id: "lin".into(),
        };
        let second_origin = CanonicalOrigin::parse("https://second.example.com").unwrap();
        let second_server = AccountScope {
            origin: second_origin.clone(),
            user_id: primary.user_id.clone(),
        };
        let second_account = AccountScope {
            origin: second_origin,
            user_id: "sam".into(),
        };
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        let (platform, app, handle, _window) = open_test_shell(state, 1280, 800);
        let requests = Rc::new(RefCell::new(Vec::new()));
        let requests_in_search = requests.clone();
        app.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    view.state
                        .quick_search
                        .set_block_search_source(Some(Rc::new(move |workspace, query| {
                            let (send, receive) = oneshot::channel();
                            requests_in_search.borrow_mut().push((
                                workspace.to_owned(),
                                query,
                                send,
                            ));
                            Box::pin(async move { Ok(receive.await.unwrap()) })
                        })));
                    view.open_search(window, cx);
                })
                .unwrap();
        });
        let mount = |account: &AccountScope, title| {
            let replica = search_replica(account, title);
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        view.mount_cloud_workspace(
                            account.clone(),
                            REMOTE_ID.into(),
                            "Cloud".into(),
                            replica,
                            true,
                            cx,
                        );
                    })
                    .unwrap();
            });
        };
        let check_recent = |title| {
            app.update(|cx| {
                handle.update(cx, |view, _, _| {
                    view.state.quick_search.set_query("");
                    let items = view.state.quick_search_items();
                    assert!(matches!(items.first(), Some(QuickSearchItem::Doc { doc_id: id, title: actual, recent: true, .. }) if id == &doc_id && actual == title));
                    assert!(Rc::ptr_eq(&items.into_parts().0, &view.state.quick_search_items().into_parts().0));
                }).unwrap();
            });
        };
        let search = |account| {
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        view.state.quick_search.set_query("needle");
                        view.query_search_blocks(cx);
                    })
                    .unwrap();
            });
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(100));
            platform.run_until_parked();
            let (workspace, query, send) = requests.borrow_mut().pop().expect("block request");
            assert_eq!(
                workspace,
                crate::cloud::cloud_shell_workspace_id(account, REMOTE_ID)
            );
            assert_eq!(query, "needle");
            send
        };
        let finish = |send: oneshot::Sender<Vec<BlockSearchHit>>, block: &str| {
            send.send(vec![BlockSearchHit {
                doc_id: doc_id.clone(),
                block_id: block.into(),
                snippet: Vec::new(),
            }])
            .unwrap();
            platform.run_until_parked();
        };
        let check_hit = |expected: Option<&str>| {
            app.update(|cx| {
                handle
                    .update(cx, |view, _, _| {
                        let items = view.state.quick_search_items();
                        let actual = items.iter().find_map(|item| match item {
                            QuickSearchItem::Block { hit, .. } => Some(hit.block_id.as_str()),
                            _ => None,
                        });
                        assert_eq!(actual, expected);
                    })
                    .unwrap();
            });
        };

        mount(&primary, "Source document");
        check_recent("Source document");
        for (source, target, title) in [
            (&primary, &second_server, "Second server"),
            (&second_server, &second_account, "Second account"),
        ] {
            let stale = search(source);
            mount(target, title);
            finish(stale, "late-block");
            check_hit(None);
            check_recent(title);
            let current = search(target);
            finish(current, "current-block");
            check_hit(Some("current-block"));
        }

        let stale = search(&second_account);
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| view.select_local_workspace(0, false, cx))
                .unwrap()
        });
        check_hit(None);
        mount(&second_account, "Back to cloud");
        finish(stale, "late-after-return");
        check_hit(None);
        check_recent("Back to cloud");
    }

    fn session_info() -> SessionInfo {
        SessionInfo {
            id: "sess-1".into(),
            device_name: None,
            expires_at_ms: None,
            ..Default::default()
        }
    }

    /// The account, the local source, and the target peer of one move.
    #[derive(Default)]
    struct Fake {
        credentials: RefCell<Option<AccountCredentials>>,
        peer_ready: Arc<AtomicBool>,
        write_fence: Cell<bool>,
        peer_drives: Cell<usize>,
        finishes: Cell<usize>,
    }

    #[derive(Clone)]
    struct Ports(Rc<Fake>);

    fn read_only<'a, T: 'a>() -> RemoteFuture<'a, T> {
        Box::pin(async { Err(affine_client::remote::RemoteError::ReadOnly) })
    }

    impl SessionPort for Ports {
        fn preflight<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, LoginPreflight> {
            Box::pin(async {
                Ok(LoginPreflight {
                    attempt_id: "attempt".into(),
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
            read_only()
        }
        fn send_magic_link<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<&'a str>,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, ()> {
            read_only()
        }
        fn start_oauth<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: &'a str,
        ) -> RemoteFuture<'a, OAuthStart> {
            read_only()
        }
        fn exchange<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: LoginExchange,
        ) -> RemoteFuture<'a, SessionGrant> {
            Box::pin(async {
                Ok(SessionGrant {
                    scope: scope(),
                    session: session_info(),
                    credentials: SessionCredentials::Tokens {
                        access_token: "a2".into(),
                        refresh_token: "r2".into(),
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
            read_only()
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

    impl CatalogPort for Ports {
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
            read_only()
        }
        fn delete_workspace<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, ()> {
            read_only()
        }
        fn account_profile<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> RemoteFuture<'a, AccountProfile> {
            Box::pin(async {
                Ok(AccountProfile {
                    id: "lin".into(),
                    email: Some("lin@example.com".into()),
                    name: None,
                    avatar_url: None,
                })
            })
        }
        fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
            read_only()
        }
    }

    impl ServerProbePort for Ports {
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

    impl UserSettingsPort for Ports {
        fn user_settings<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, UserSettings> {
            read_only()
        }
        fn update_user_settings<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: UserSettingsPatch,
        ) -> RemoteFuture<'a, ()> {
            read_only()
        }
    }

    impl AccountPort for Ports {
        fn account_security<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> RemoteFuture<'a, AccountSecurity> {
            read_only()
        }
        fn rename_account<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, AccountProfile> {
            read_only()
        }
        fn upload_avatar<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: Vec<u8>,
        ) -> RemoteFuture<'a, AccountProfile> {
            read_only()
        }
        fn remove_avatar<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            read_only()
        }
        fn send_account_mail<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: AccountMail,
        ) -> RemoteFuture<'a, ()> {
            read_only()
        }
        fn delete_account<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            read_only()
        }
    }

    impl WorkspaceSettingsPort for Ports {
        fn workspace_quota<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, WorkspaceQuota> {
            read_only()
        }
        fn workspace_sharing<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, WorkspaceSharing> {
            read_only()
        }
        fn update_workspace_sharing<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: WorkspaceSharingPatch,
        ) -> RemoteFuture<'a, WorkspaceSharing> {
            read_only()
        }
    }

    impl CredentialVault for Ports {
        fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
            let accounts = self
                .0
                .credentials
                .borrow()
                .iter()
                .map(|c| c.scope.clone())
                .collect();
            Box::pin(async move { Ok(accounts) })
        }
        fn load<'a>(&'a mut self, _: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
            let record = self.0.credentials.borrow().clone();
            Box::pin(async move { record.ok_or(VaultError::NotFound) })
        }
        fn compare_and_swap(
            &mut self,
            _: Option<u64>,
            record: AccountCredentials,
        ) -> VaultFuture<'_, ()> {
            *self.0.credentials.borrow_mut() = Some(record);
            Box::pin(async { Ok(()) })
        }
        fn remove<'a>(&'a mut self, _: &'a AccountScope, _: u64) -> VaultFuture<'a, ()> {
            *self.0.credentials.borrow_mut() = None;
            Box::pin(async { Ok(()) })
        }
    }

    impl DesktopCloudHost for Ports {
        fn apply_account_effect<'a>(&'a mut self, _: AuthEffect, _: i64) -> SourceFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
            Box::pin(async { Ok(0) })
        }
        fn open_workspace<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> SourceFuture<'a, DesktopCloudWorkspace> {
            Box::pin(async { Err(ClientError::Host("no replica".into())) })
        }
        fn prepare_migration<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            _: &'a str,
            name: &'a str,
        ) -> SourceFuture<'a, DesktopMigration> {
            let fake = self.0.clone();
            Box::pin(async move {
                let mut migration = DesktopMigration::new(
                    scope.clone(),
                    name.to_owned(),
                    Box::new(Ports(fake.clone())),
                    Box::new(Peer(fake.peer_ready.clone())),
                    Box::new(Ports(fake.clone())),
                    Box::new(NoReferences),
                    Box::new(Ports(fake)),
                );
                migration.restore(EnableCloudSnapshot {
                    phase: EnableCloudPhase::CatchingUp,
                    origin: scope.origin.to_string(),
                    user_id: scope.user_id.clone(),
                    local_workspace_id: LOCAL_ID.into(),
                    name: name.to_owned(),
                    seed_root_v1: None,
                    known_workspaces: BTreeSet::new(),
                    candidates: BTreeSet::new(),
                    remote_workspace_id: Some(REMOTE_ID.into()),
                    last_seq: BTreeMap::new(),
                    copied: BTreeMap::new(),
                    unconfirmed: BTreeSet::new(),
                    pending_deletes: BTreeSet::new(),
                    pending_delete_bounds: BTreeMap::new(),
                    uploaded_blobs: BTreeSet::new(),
                    skipped_keys: BTreeSet::new(),
                    failure: None,
                })?;
                Ok(migration)
            })
        }
        fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
            Box::pin(async { Ok("http://127.0.0.1/oauth".into()) })
        }
        fn open_authorization_url<'a>(
            &'a mut self,
            _: &'a str,
            _: &'a str,
        ) -> SourceFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    impl CloudCopySource for Ports {
        fn local_workspace_id(&self) -> &str {
            LOCAL_ID
        }
        fn doc_versions<'a>(&'a mut self) -> SourceFuture<'a, Vec<(String, u64)>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn read_doc<'a>(&'a mut self, _: &'a str) -> SourceFuture<'a, Option<SourceDoc>> {
            Box::pin(async { Ok(None) })
        }
        fn blob_keys<'a>(&'a mut self) -> SourceFuture<'a, Vec<String>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn read_blob<'a>(&'a mut self, _: &'a str) -> SourceFuture<'a, Option<SourceBlob>> {
            Box::pin(async { Ok(None) })
        }
        fn set_write_fence<'a>(&'a mut self, fenced: bool) -> SourceFuture<'a, ()> {
            self.0.write_fence.set(fenced);
            Box::pin(async { Ok(()) })
        }
    }

    /// The target peer. A peer must be `Send`, so it shares only its readiness.
    struct Peer(Arc<AtomicBool>);

    impl DocumentPeer for Peer {
        fn state(&self) -> PeerSyncState {
            if self.0.load(Ordering::Relaxed) {
                PeerSyncState::Ready
            } else {
                PeerSyncState::Connecting
            }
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

    impl BlobPort for Ports {
        fn upload<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: Vec<u8>,
        ) -> RemoteFuture<'a, BlobReceipt> {
            read_only()
        }
        fn download<'a>(
            &'a mut self,
            _: &'a AuthorizedBlobSource,
            _: &'a str,
        ) -> RemoteFuture<'a, Vec<u8>> {
            read_only()
        }
        fn delete<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
        ) -> RemoteFuture<'a, BlobReceipt> {
            read_only()
        }
    }

    impl DesktopMigrationHost for Ports {
        fn drive_peer<'a>(
            &'a mut self,
            _: &'a mut dyn DocumentPeer,
            _: &'a str,
            _: i64,
        ) -> SourceFuture<'a, Vec<PeerSyncEvent>> {
            self.0.peer_drives.set(self.0.peer_drives.get() + 1);
            Box::pin(async { Ok(Vec::new()) })
        }
        fn save_snapshot<'a>(&'a mut self, _: EnableCloudSnapshot) -> SourceFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn read_root<'a>(&'a mut self, _: &'a str) -> SourceFuture<'a, Vec<u8>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn target_view<'a>(&'a mut self, _: &'a str) -> SourceFuture<'a, TargetView> {
            Box::pin(async { Err(ClientError::Host("no read-back".into())) })
        }
        fn commit<'a>(&'a mut self, _: &'a SwitchCommit) -> SourceFuture<'a, ()> {
            Box::pin(async { Err(ClientError::Host("no commit".into())) })
        }
        fn finish<'a>(&'a mut self, _: Option<String>) -> SourceFuture<'a, ()> {
            self.0.finishes.set(self.0.finishes.get() + 1);
            Box::pin(async { Ok(()) })
        }
    }

    struct Harness {
        fake: Rc<Fake>,
        platform: Rc<ui::HeadlessPlatform>,
        app: ui::ApplicationHandle,
        handle: ui::WindowHandle<DesktopShellView>,
        _window: ui::HeadlessWindow,
    }

    impl Harness {
        /// A signed-in shell whose move waits in `CatchingUp` for a peer.
        fn new(peer_ready: bool) -> Self {
            let fake = Rc::new(Fake::default());
            fake.peer_ready.store(peer_ready, Ordering::Relaxed);
            *fake.credentials.borrow_mut() = Some(AccountCredentials {
                scope: scope(),
                generation: 1,
                session_epoch: 1,
                session: session_info(),
                credential: StoredCredential::Tokens {
                    access_token: "a".into(),
                    refresh_token: "r".into(),
                    access_expires_at_ms: None,
                },
                session_expired: false,
                pending_refresh: None,
            });
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            let harness = Self {
                fake: fake.clone(),
                platform,
                app,
                handle,
                _window: window,
            };
            harness.shell(|view, cx| {
                let ports = Ports(fake);
                view.attach_cloud(
                    DesktopCloud::new(
                        PlatformKind::Desktop,
                        origin(),
                        Box::new(ports.clone()),
                        Box::new(ports.clone()),
                        Box::new(ports),
                    ),
                    cx,
                );
            });
            harness.settle();
            harness
        }

        fn shell<T>(
            &self,
            f: impl FnOnce(&mut DesktopShellView, &mut Context<DesktopShellView>) -> T,
        ) -> T {
            self.app.update(|cx| {
                self.handle
                    .update(cx, |view, _, cx| f(view, cx))
                    .expect("desktop view")
            })
        }

        fn settle(&self) {
            self.platform.run_until_parked();
        }

        fn tick_retry(&self) {
            self.platform.advance_clock(Duration::from_secs(1));
            self.settle();
        }

        fn advance(&self) {
            self.shell(|view, cx| {
                view.open_enable_cloud(cx);
                view.advance_enable_cloud(cx);
            });
            self.settle();
        }

        fn migration_phase(&self) -> Option<EnableCloudPhase> {
            self.shell(|view, _| view.cloud.migration_phase.clone())
        }

        fn has_migration(&self) -> bool {
            self.shell(|view, _| {
                view.cloud_runtime
                    .as_ref()
                    .expect("cloud runtime")
                    .migration
                    .is_some()
            })
        }
    }

    #[test]
    fn sign_out_and_sealed_account_drop_the_move_and_release_the_write_fence() {
        type End = fn(&mut DesktopShellView, &mut Context<DesktopShellView>);
        let ends: [(&str, End); 3] = [
            ("sign-out", |view, cx| {
                view.sign_out_cloud(scope(), None, cx)
            }),
            ("account deleted", |view, cx| {
                view.cloud_remote_error(scope(), None, RemoteError::AccountDeleted, cx)
            }),
            ("permission revoked", |view, cx| {
                view.cloud_remote_error(scope(), None, RemoteError::PermissionRevoked, cx)
            }),
        ];
        for (case, end) in ends {
            let harness = Harness::new(true);
            harness.advance();
            assert_eq!(
                harness.migration_phase(),
                Some(EnableCloudPhase::Switching),
                "{case}"
            );
            assert!(harness.fake.write_fence.get(), "{case}");
            assert!(harness.shell(|view, _| view.cloud.enable_cloud_retry_task.is_some()));

            harness.shell(end);
            harness.settle();
            assert!(!harness.fake.write_fence.get(), "{case}: the fence stays");
            assert_eq!(harness.fake.finishes.get(), 0, "{case}: no remote cleanup");
            assert!(!harness.has_migration(), "{case}");
            assert_eq!(harness.migration_phase(), None, "{case}");
            harness.shell(|view, _| {
                assert!(view.cloud.move_request.is_none(), "{case}");
                assert!(view.cloud.enable_cloud_retry_task.is_none(), "{case}");
                assert!(
                    !matches!(view.cloud.dialog, Some(CloudDialog::EnableCloud)),
                    "{case}"
                );
            });
            let drives = harness.fake.peer_drives.get();
            harness.tick_retry();
            assert_eq!(
                harness.fake.peer_drives.get(),
                drives,
                "{case}: the timer runs"
            );

            harness.shell(|view, cx| view.open_enable_cloud(cx));
            harness.shell(|view, _| {
                assert!(
                    matches!(view.cloud.dialog, Some(CloudDialog::SignIn { .. })),
                    "{case}: a new move must sign in first"
                );
            });
        }
    }

    #[test]
    fn expired_session_stops_the_timer_and_keeps_the_move_for_the_next_sign_in() {
        let harness = Harness::new(true);
        harness.advance();
        assert_eq!(harness.migration_phase(), Some(EnableCloudPhase::Switching));

        harness.shell(|view, cx| {
            view.cloud_remote_error(scope(), None, RemoteError::SessionExpired, cx)
        });
        harness.settle();
        assert!(!harness.fake.write_fence.get());
        assert_eq!(
            harness.migration_phase(),
            Some(EnableCloudPhase::CatchingUp)
        );
        harness.shell(|view, _| {
            assert!(view.cloud.move_request.is_some());
            assert!(view.cloud.enable_cloud_retry_task.is_none());
        });
        let drives = harness.fake.peer_drives.get();
        harness.tick_retry();
        assert_eq!(harness.fake.peer_drives.get(), drives);

        // The kept move asks the same account to sign in again, then continues.
        harness.shell(|view, cx| view.open_enable_cloud(cx));
        harness.shell(|view, _| {
            assert!(matches!(
                &view.cloud.dialog,
                Some(CloudDialog::SignIn { required_scope: Some(required), .. })
                    if *required == scope()
            ));
        });
        for action in [
            DesktopSignInAction::Email("lin@example.com".into()),
            DesktopSignInAction::Password("secret".into()),
        ] {
            harness.shell(|view, cx| view.submit_cloud_sign_in(action, cx));
            harness.settle();
        }
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
            assert!(matches!(view.cloud.dialog, Some(CloudDialog::EnableCloud)));
        });
        harness.shell(|view, cx| view.advance_enable_cloud(cx));
        harness.settle();
        assert_eq!(harness.fake.peer_drives.get(), drives + 1);
        assert_eq!(harness.migration_phase(), Some(EnableCloudPhase::Switching));
        assert!(harness.fake.write_fence.get());
    }

    #[test]
    fn repeated_steps_keep_one_retry_timer() {
        let harness = Harness::new(false);
        for _ in 0..3 {
            harness.advance();
        }
        assert_eq!(harness.fake.peer_drives.get(), 3);
        assert_eq!(
            harness.migration_phase(),
            Some(EnableCloudPhase::CatchingUp)
        );
        for drives in [4, 5] {
            harness.tick_retry();
            assert_eq!(harness.fake.peer_drives.get(), drives);
        }
    }
}
