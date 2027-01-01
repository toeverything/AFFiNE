//! Async cloud workspace creation (`+ New Cloud Workspace`) and idempotent onboarding seeding
//! on first cloud session mount.

use affine_client::Scope;
use affine_i18n::Key;
use affine_store::AccountScope;

use crate::{
    MobileShellView, MobileWorkspaceBridge,
    cloud_actions::HostCheckout,
    state::{
        WorkspaceData, WorkspaceSummary, create_remote_workspace_with_port, workspace_account_scope,
    },
};

impl MobileShellView {
    pub(crate) fn new_cloud_workspace_action(
        &mut self,
        scope: &AccountScope,
        cx: &mut ui::Context<Self>,
    ) {
        let locale = self.state.locale();
        let next_idx = self.state.workspace_store.len() + 1;
        let name = format!("{} {next_idx}", Key::MobileShellStorageCloud.t(locale));
        let scope = scope.clone();
        let start_epoch = self.state.cloud.session_epoch_for(&scope);
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.sign_in_error = Some(
                Key::CloudSignInServerError
                    .t(self.state.locale())
                    .to_owned(),
            );
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };

        cx.spawn(async move |view, cx| {
            let res = match checkout.as_mut().and_then(|h| h.catalog_port()) {
                Some(catalog) => create_remote_workspace_with_port(catalog, &scope, &name)
                    .await
                    .map(Some),
                None => Ok(None),
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                let account_live = shell.state.cloud.accounts.contains_key(&scope)
                    && shell.state.cloud.effective_access(&scope)
                        == affine_client::AccountAccess::Active
                    && shell.state.cloud.session_epoch_for(&scope) == start_epoch;
                if is_current
                    && account_live
                    && let Ok(Some((ws_id, root_init_v1))) = res
                {
                    let idx = if let Some(existing_idx) =
                        shell.state.workspace_store.iter().position(|ws| {
                            ws.summary.id == ws_id
                                && workspace_account_scope(ws).as_ref() == Some(&scope)
                        }) {
                        shell.state.workspace_store[existing_idx].summary.name = name;
                        existing_idx
                    } else {
                        let ws_data = WorkspaceData::empty(
                            Scope::new(&scope.user_id, scope.origin.as_str(), &ws_id),
                            WorkspaceSummary {
                                id: ws_id.clone(),
                                name,
                                doc_count: 0,
                                is_cloud: true,
                            },
                            locale,
                        );
                        shell.state.workspace_store.push(ws_data);
                        shell.state.workspace_store.len() - 1
                    };
                    shell
                        .state
                        .cloud
                        .pending_onboarding_workspaces
                        .insert((scope, ws_id), root_init_v1);
                    let now_ms = shell.now_ms(cx);
                    shell.state.select_workspace(idx, now_ms);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// If the newly mounted cloud workspace was just created via [`Self::new_cloud_workspace_action`],
    /// seed `onboarding.zip` + `'First Folder'` into its session under the empty-workspace
    /// idempotency guard (`meta.pages` empty and `db$folders` empty) and return `default_doc_id`.
    ///
    /// Pure `CatalogPort` test stubs that never attach a session bridge skip this safely without
    /// blocking.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn apply_pending_cloud_onboarding(
        &mut self,
        bridge: &mut MobileWorkspaceBridge,
        now_ms: i64,
    ) -> Option<String> {
        let active = self.state.active_workspace();
        if !bridge.is_for(active) {
            return None;
        }
        let scope = workspace_account_scope(active)?;
        let ws_id = active.scope.workspace_id.clone();
        let root_init_v1 = self
            .state
            .cloud
            .pending_onboarding_workspaces
            .remove(&(scope, ws_id.clone()))?;

        let seed = affine_client::onboarding::decode_onboarding_seed(
            affine_client::onboarding::ONBOARDING_ZIP_BYTES,
            now_ms,
            affine_client::onboarding::OnboardingIdMode::Random,
        )
        .ok()?;

        // A brand-new cloud SQLite store may not have pulled its initial root yet; apply the
        // exact `root_init_v1` sent to `create_workspace` so `meta.name` and `meta.pages = []`
        // are initialized before seeding.
        let needs_meta = !bridge
            .session()
            .directory()
            .lock_directory()
            .db()
            .root()
            .is_meta_initialized();
        if needs_meta {
            if bridge
                .session()
                .directory()
                .lock_directory()
                .db_mut()
                .apply_remote_root_update(&root_init_v1)
                .is_err()
            {
                return None;
            }
            bridge.session_mut().enqueue_pending_persist_updates(vec![
                affine_store::workspace_db::PendingDocUpdate {
                    doc_id: ws_id,
                    update: root_init_v1,
                },
            ]);
        }

        affine_client::onboarding::seed_onboarding_into_session(bridge.session_mut(), &seed, now_ms)
            .ok()
            .flatten()
    }

    #[cfg(target_family = "wasm")]
    pub(crate) fn apply_pending_cloud_onboarding(
        &mut self,
        _bridge: &mut MobileWorkspaceBridge,
        _now_ms: i64,
    ) -> Option<String> {
        None
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::{
        cell::Cell,
        rc::Rc,
        sync::{Arc, Mutex},
    };

    use affine_client::{
        AccountAccess, DEFAULT_CLOUD_SERVER_ID, HostKind, WorkspaceSession,
        onboarding::{
            FIRST_FOLDER_NAME, FOLDER_TUTORIAL_TITLE_PREFIX, GETTING_STARTED_TITLE_PREFIX,
        },
        remote::{AccountProfile, CatalogPort, Quota, RemoteFuture, RemoteWorkspace},
    };
    use affine_store::{
        AccountScope, CanonicalOrigin,
        workspace_db::{
            FolderRow, PageIdSource, WorkspaceDb, WorkspaceDbTableName, WorkspaceRootDoc,
        },
    };
    use ui::{
        AppContext as _, Application, Context, HeadlessPlatform, WindowHandle, WindowOptions,
    };
    use ui_tokens::ThemeMode;

    use crate::{
        Locale, MobileRoute, MobileShellView, MobileWorkspaceBridge, seed_showcase_state,
        state::{MobileAccountInfo, MobileCloudHost},
    };

    #[derive(Default)]
    struct RecordedCreate {
        name: String,
        init_update_v1: Option<Vec<u8>>,
    }

    struct StubCatalogHost {
        next_ws_id: String,
        recorded: Arc<Mutex<Vec<RecordedCreate>>>,
    }

    impl CatalogPort for StubCatalogHost {
        fn list_workspaces<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
        ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn create_workspace<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
            name: &'a str,
            init_update_v1: Option<Vec<u8>>,
        ) -> RemoteFuture<'a, RemoteWorkspace> {
            let ws_id = self.next_ws_id.clone();
            let ws_name = name.to_owned();
            self.recorded.lock().unwrap().push(RecordedCreate {
                name: ws_name.clone(),
                init_update_v1,
            });
            Box::pin(async move {
                Ok(RemoteWorkspace {
                    id: ws_id,
                    name: ws_name,
                    read_only: false,
                })
            })
        }

        fn delete_workspace<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
            _workspace_id: &'a str,
        ) -> RemoteFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }

        fn account_profile<'a>(
            &'a mut self,
            scope: &'a AccountScope,
        ) -> RemoteFuture<'a, AccountProfile> {
            let user_id = scope.user_id.clone();
            Box::pin(async move {
                Ok(AccountProfile {
                    id: user_id,
                    email: Some("lin@example.com".to_owned()),
                    name: Some("Lin".to_owned()),
                    avatar_url: None,
                })
            })
        }

        fn quota<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
            Box::pin(async {
                Ok(Quota {
                    storage_used_bytes: 0,
                    storage_limit_bytes: Some(1_000_000),
                })
            })
        }
    }

    impl MobileCloudHost for StubCatalogHost {
        fn catalog_port(&mut self) -> Option<&mut dyn CatalogPort> {
            Some(self)
        }
    }

    struct TestHarness {
        platform: Rc<HeadlessPlatform>,
        app: ui::ApplicationHandle,
        view: WindowHandle<MobileShellView>,
        recorded: Arc<Mutex<Vec<RecordedCreate>>>,
    }

    impl TestHarness {
        fn new(scope: &AccountScope, ws_id: &str) -> Self {
            let recorded = Arc::new(Mutex::new(Vec::new()));
            let host = StubCatalogHost {
                next_ws_id: ws_id.to_owned(),
                recorded: recorded.clone(),
            };
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
            state.cloud.accounts.insert(
                scope.clone(),
                MobileAccountInfo {
                    scope: scope.clone(),
                    server_id: DEFAULT_CLOUD_SERVER_ID.to_owned(),
                    email: "lin@example.com".to_owned(),
                    display_name: "Lin".to_owned(),
                    plan_label: "Free".to_owned(),
                    access: AccountAccess::Active,
                },
            );
            state.cloud.active_account = Some(scope.clone());

            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let window = Rc::new(Cell::new(None));
            let out = window.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_mobile_fonts(cx).unwrap();
                let handle = cx
                    .open_window(WindowOptions::default(), |_, cx| {
                        cx.new(|cx| {
                            let mut shell = MobileShellView::new(state, cx);
                            shell.set_cloud_host(Box::new(host));
                            shell
                        })
                    })
                    .unwrap();
                out.set(Some(handle));
            });
            let view = window.take().unwrap();
            Self {
                platform,
                app,
                view,
                recorded,
            }
        }

        fn update<R>(
            &self,
            f: impl FnOnce(&mut MobileShellView, &mut Context<MobileShellView>) -> R,
        ) -> R {
            let out = self
                .app
                .update(|cx| self.view.update(cx, |view, _, cx| f(view, cx)))
                .unwrap();
            self.platform.run_until_parked();
            out
        }
    }

    fn test_scope() -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse("https://cloud.example.com").unwrap(),
            user_id: "user-1".to_owned(),
        }
    }

    #[test]
    fn new_cloud_workspace_sends_named_root_init_and_seeds_empty_cloud_session() {
        let scope = test_scope();
        let harness = TestHarness::new(&scope, "ws-cloud-new-1");

        harness.update(|s, cx| {
            s.new_cloud_workspace_action(&scope, cx);
        });

        let calls = harness.recorded.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let init_bytes = calls[0]
            .init_update_v1
            .as_ref()
            .expect("create_workspace must send root_init_v1");
        let decoded_root =
            WorkspaceRootDoc::from_update_v1("ws-cloud-new-1", 1, init_bytes).unwrap();
        assert_eq!(decoded_root.name().as_deref(), Some(calls[0].name.as_str()));
        assert!(decoded_root.list_pages().unwrap().is_empty());
        drop(calls);

        // Attach an empty cloud session (uninitialized root, like a fresh SQLite replica).
        let db = WorkspaceDb::new("ws-cloud-new-1", &scope.user_id, 9);
        let session = WorkspaceSession::from_workspace_db(
            db,
            9,
            HostKind::Native,
            DEFAULT_CLOUD_SERVER_ID,
            scope.origin.as_str(),
            1_765_000_000_000,
        )
        .unwrap();
        let bridge = MobileWorkspaceBridge::new(session);

        harness.update(|s, _cx| {
            s.attach_workspace_bridge(bridge, 1_765_000_000_000)
                .expect("attach cloud bridge");
            let ws = s.state.active_workspace();
            assert_eq!(ws.summary.id, "ws-cloud-new-1");
            assert_eq!(ws.docs().len(), 2);
            let getting_started = ws
                .docs()
                .iter()
                .find(|d| d.title.starts_with(GETTING_STARTED_TITLE_PREFIX))
                .expect("Getting Started doc projected");
            assert!(
                ws.docs()
                    .iter()
                    .any(|d| d.title.starts_with(FOLDER_TUTORIAL_TITLE_PREFIX))
            );
            assert!(
                ws.folder_rows
                    .iter()
                    .any(|f| f.folder_type == "folder" && f.data == FIRST_FOLDER_NAME)
            );
            assert_eq!(s.state.route, MobileRoute::Page(getting_started.id.clone()));
            assert!(
                ws.doc_crdt_updates().contains_key(&getting_started.id),
                "Getting Started CRDT bytes must be cached before first frame"
            );
            assert_eq!(
                ws.local_blobs().len(),
                19,
                "all 19 onboarding blobs must be zero-copy projected into local_blobs"
            );
            let guard = s.workspace_bridge().expect("bridge mounted");
            assert_eq!(guard.session().unpersisted_blob_keys().count(), 19);
            for (key, blob) in ws.local_blobs() {
                let session_blob = guard
                    .session()
                    .displayable_blob(key)
                    .expect("blob present in session");
                assert!(
                    Arc::ptr_eq(&blob.bytes, &session_blob),
                    "local_blobs must share Arc<Vec<u8>> with session without copying"
                );
            }
        });

        // Verify the `needs_meta == true` in-memory path also persists `root_init_v1` to SQLite
        // so cold reopen retains `meta.name`, both docs, `'First Folder'`, and all 19 blobs.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = unique_test_dir("mem-reopen");
        let store = rt
            .block_on(affine_client::SqliteWorkspaceStore::open(
                &dir,
                "workspace",
                DEFAULT_CLOUD_SERVER_ID,
                "ws-cloud-new-1",
            ))
            .unwrap();
        harness.update(|s, _cx| {
            let mut bridge = s.workspace_bridge().expect("bridge mounted");
            rt.block_on(bridge.flush_session_mutations(&s.state, &store, 1_765_000_000_000))
                .expect("flush seeded session to sqlite");
        });
        rt.block_on(store.close());

        let reopened = rt
            .block_on(affine_client::SqliteWorkspaceStore::open(
                &dir,
                "workspace",
                DEFAULT_CLOUD_SERVER_ID,
                "ws-cloud-new-1",
            ))
            .unwrap();
        let reopened_session = rt
            .block_on(reopened.load_workspace_session(
                &scope.user_id,
                42,
                HostKind::Native,
                DEFAULT_CLOUD_SERVER_ID,
                scope.origin.as_str(),
                1_765_000_001_000,
            ))
            .unwrap();
        {
            let dir_guard = reopened_session.directory().lock_directory();
            assert!(dir_guard.db().root().name().is_some());
            assert_eq!(dir_guard.db().root().list_pages().unwrap().len(), 2);
            let folders = dir_guard
                .db()
                .db_table(WorkspaceDbTableName::Folders)
                .expect("db$folders")
                .list_rows::<FolderRow>()
                .expect("list persisted folders");
            assert_eq!(folders.len(), 2);
            assert!(
                folders
                    .iter()
                    .any(|f| f.folder_type == "folder" && f.data == FIRST_FOLDER_NAME)
            );
        }
        assert_eq!(
            rt.block_on(reopened.storage().list_blobs()).unwrap().len(),
            19
        );
        rt.block_on(reopened.close());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn unique_test_dir(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "affine-mobile-cloud-new-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sqlite_preseed_and_load_workspace_session_reopens_and_merges_bidirectionally_without_lww_loss()
     {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let scope = test_scope();

        // Cover both `client_A > client_B` (client_b = 1) and `client_A < client_B`
        // (client_b = u64::MAX - 1) so LWW on `meta.pages` is verified in both directions.
        for (idx, client_b) in [1u64, u64::MAX - 1].into_iter().enumerate() {
            let ws_id = format!("ws-cloud-sqlite-{idx}");
            let harness = TestHarness::new(&scope, &ws_id);
            harness.update(|s, cx| {
                s.new_cloud_workspace_action(&scope, cx);
            });

            let calls = harness.recorded.lock().unwrap();
            assert_eq!(calls.len(), 1);
            let expected_name = calls[0].name.clone();
            let root_init_v1 = calls[0]
                .init_update_v1
                .clone()
                .expect("create_workspace must send root_init_v1");
            drop(calls);

            let dir = unique_test_dir(&format!("sqlite-{idx}"));
            let store = rt
                .block_on(affine_client::SqliteWorkspaceStore::open(
                    &dir,
                    "workspace",
                    DEFAULT_CLOUD_SERVER_ID,
                    &ws_id,
                ))
                .unwrap();

            // Mirror `HostSyncBridge::open`: preseed `root_init_v1` before `load_workspace_session`.
            rt.block_on(crate::host_sync_bridge::preseed_pending_cloud_root(
                &store,
                root_init_v1.clone(),
                DEFAULT_CLOUD_SERVER_ID,
                scope.origin.as_str(),
                &scope.user_id,
                1_765_000_000_000,
            ))
            .unwrap();
            let session = rt
                .block_on(store.load_workspace_session(
                    &scope.user_id,
                    client_b,
                    HostKind::Native,
                    DEFAULT_CLOUD_SERVER_ID,
                    scope.origin.as_str(),
                    1_765_000_000_000,
                ))
                .unwrap();
            let bridge = MobileWorkspaceBridge::new(session);

            harness.update(|s, _cx| {
                s.attach_workspace_bridge(bridge, 1_765_000_000_000)
                    .expect("attach preseeded sqlite cloud bridge");
                let ws = s.state.active_workspace();
                assert_eq!(ws.docs().len(), 2);
                assert_eq!(ws.local_blobs().len(), 19);
                let gs = ws
                    .docs()
                    .iter()
                    .find(|d| d.title.starts_with(GETTING_STARTED_TITLE_PREFIX))
                    .expect("Getting Started projected");
                assert!(ws.doc_crdt_updates().contains_key(&gs.id));
                let mut guard = s.workspace_bridge().expect("bridge mounted");
                rt.block_on(guard.flush_session_mutations(&s.state, &store, 1_765_000_000_100))
                    .expect("commit seeded cloud session");
            });
            rt.block_on(store.close());

            // Cold reopen SQLite and verify persisted state + bidirectional merge with server root.
            let reopened = rt
                .block_on(affine_client::SqliteWorkspaceStore::open(
                    &dir,
                    "workspace",
                    DEFAULT_CLOUD_SERVER_ID,
                    &ws_id,
                ))
                .unwrap();
            let client_root_bin = rt
                .block_on(reopened.storage().get_doc(&ws_id))
                .unwrap()
                .expect("root persisted")
                .bin;
            assert_eq!(
                rt.block_on(reopened.storage().list_blobs()).unwrap().len(),
                19
            );
            let reopened_session = rt
                .block_on(reopened.load_workspace_session(
                    &scope.user_id,
                    client_b,
                    HostKind::Native,
                    DEFAULT_CLOUD_SERVER_ID,
                    scope.origin.as_str(),
                    1_765_000_001_000,
                ))
                .unwrap();
            {
                let mut dir_guard = reopened_session.directory().lock_directory();
                // Client pulls server's `root_init_v1` back: must keep name + 2 pages.
                dir_guard
                    .db_mut()
                    .apply_remote_root_update(&root_init_v1)
                    .unwrap();
                assert_eq!(
                    dir_guard.db().root().name().as_deref(),
                    Some(expected_name.as_str())
                );
                assert_eq!(dir_guard.db().root().list_pages().unwrap().len(), 2);
                let folders = dir_guard
                    .db()
                    .db_table(WorkspaceDbTableName::Folders)
                    .expect("db$folders")
                    .list_rows::<FolderRow>()
                    .unwrap();
                assert_eq!(folders.len(), 2);
            }

            // Server receives client's persisted root update: must converge to name + 2 pages.
            let mut server_root =
                WorkspaceRootDoc::from_update_v1(&ws_id, 777, &root_init_v1).unwrap();
            server_root.apply_remote_update(&client_root_bin).unwrap();
            assert_eq!(server_root.name().as_deref(), Some(expected_name.as_str()));
            assert_eq!(server_root.list_pages().unwrap().len(), 2);

            rt.block_on(reopened.close());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn leave_cloud_workspace_clears_pending_onboarding_entry() {
        let scope = test_scope();
        let harness = TestHarness::new(&scope, "ws-cloud-leave");

        harness.update(|s, cx| {
            s.new_cloud_workspace_action(&scope, cx);
        });
        harness.update(|s, _cx| {
            assert!(
                s.state
                    .cloud
                    .pending_onboarding_workspaces
                    .contains_key(&(scope.clone(), "ws-cloud-leave".to_owned()))
            );
            s.state.leave_cloud_workspace(
                &scope,
                "ws-cloud-leave",
                Vec::new(),
                1_765_000_000_000.0,
            );
            assert!(
                !s.state
                    .cloud
                    .pending_onboarding_workspaces
                    .contains_key(&(scope.clone(), "ws-cloud-leave".to_owned()))
            );
        });
    }

    #[test]
    fn new_cloud_workspace_skips_onboarding_when_cloud_session_is_non_empty() {
        let scope = test_scope();
        let harness = TestHarness::new(&scope, "ws-cloud-nonempty");

        harness.update(|s, cx| {
            s.new_cloud_workspace_action(&scope, cx);
        });

        // Simulate a cloud workspace that already has a page synced from the server.
        let mut db = WorkspaceDb::new("ws-cloud-nonempty", &scope.user_id, 11);
        db.initialize_meta().unwrap();
        db.create_page(
            PageIdSource::Explicit("existing-page"),
            "Existing Doc",
            1_000,
        )
        .unwrap();
        let session = WorkspaceSession::from_workspace_db(
            db,
            11,
            HostKind::Native,
            DEFAULT_CLOUD_SERVER_ID,
            scope.origin.as_str(),
            1_765_000_000_000,
        )
        .unwrap();
        let bridge = MobileWorkspaceBridge::new(session);

        harness.update(|s, _cx| {
            s.attach_workspace_bridge(bridge, 1_765_000_000_000)
                .expect("attach non-empty cloud bridge");
            let ws = s.state.active_workspace();
            assert_eq!(ws.docs().len(), 1);
            assert_eq!(ws.docs()[0].id, "existing-page");
            assert!(ws.folder_rows.is_empty());
            assert_eq!(s.state.route, MobileRoute::Home);
            let guard = s.workspace_bridge().expect("bridge mounted");
            assert_eq!(guard.session().unpersisted_blob_keys().count(), 0);
        });
    }

    #[test]
    fn new_cloud_workspace_pure_catalog_stub_completes_without_session_bridge() {
        let scope = test_scope();
        let harness = TestHarness::new(&scope, "ws-cloud-stub-only");

        harness.update(|s, cx| {
            s.new_cloud_workspace_action(&scope, cx);
        });

        assert_eq!(harness.recorded.lock().unwrap().len(), 1);
        harness.update(|s, _cx| {
            assert!(!s.state.cloud.cloud_request_in_flight);
            assert_eq!(s.state.active_workspace().summary.id, "ws-cloud-stub-only");
            assert!(s.state.active_workspace().docs().is_empty());
            assert_eq!(s.state.route, MobileRoute::Home);
        });
    }
}
