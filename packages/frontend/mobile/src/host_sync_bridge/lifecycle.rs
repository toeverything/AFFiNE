//! Workspace mount, restore, open, detach, and drop lifecycle of [`HostSyncBridge`].

use super::*;

/// Page cache of the read-only connection that answers page switches.
const READER_CACHE_KIB: u32 = 1_000;

fn close_store(
    store: &Arc<SqliteWorkspaceStore>,
    sync: &SqliteSyncHost,
    reader: Option<&LiveDocReader>,
    checkpoint: bool,
) {
    // A cloud move can still read the store; it closes when that move drops it.
    let sole_owner = Arc::strong_count(store) <= 2;
    let _ = sync.save_local_with(|runtime, store| {
        if let Some(reader) = reader {
            runtime.block_on(reader.close());
        }
        if checkpoint {
            runtime.block_on(store.checkpoint())?;
        }
        if sole_owner {
            runtime.block_on(store.close());
        }
        Ok(())
    });
}

impl HostSyncBridge {
    /// List the local workspaces `entries` in the shell in place of its showcase workspaces and
    /// mount the one of the last session, else the first. The shell keeps its accounts, its
    /// settings, and an open sheet. A retry adds recovered local stores in allowlist order
    /// without replacing the open workspace or its editor.
    pub fn mount(
        &mut self,
        shell: &mut MobileShellView,
        entries: &[LocalWorkspace],
        now_ms: i64,
        cx: &mut Context<MobileShellView>,
    ) -> ClientResult<()> {
        if entries.is_empty() {
            return Err(ClientError::Store("no local workspace to mount".into()));
        }
        let locale = shell.state.locale();
        let state = shell.state_mut();
        let local = |entry: &LocalWorkspace| {
            WorkspaceData::empty(
                Scope::new(LOCAL_PEER_DIR, "", entry.space_id.as_str()),
                WorkspaceSummary {
                    id: entry.space_id.clone(),
                    name: entry.name.clone(),
                    doc_count: 0,
                    is_cloud: false,
                },
                locale,
            )
        };
        if self.mounted.is_some() && !self.local_catalog_pending {
            let mut added = false;
            for (index, entry) in entries.iter().enumerate() {
                if state
                    .workspace_store
                    .iter()
                    .any(|ws| !ws.summary.is_cloud && ws.scope.workspace_id == entry.space_id)
                {
                    continue;
                }
                let at = index.min(state.workspace_store.len());
                state.workspace_store.insert(at, local(entry));
                if at <= state.active_workspace_idx {
                    state.active_workspace_idx += 1;
                }
                added = true;
            }
            return if added {
                Ok(())
            } else {
                Err(ClientError::Store("no local workspace to mount".into()))
            };
        }
        self.local_catalog_pending = false;
        // A new bootstrap can retry the store that failed on the previous attempt.
        self.unavailable = None;
        // The showcase workspaces leave; the cloud workspaces that the catalog listed stay.
        let cloud: Vec<WorkspaceData> = state
            .workspace_store
            .drain(..)
            .filter(|ws| workspace_account_scope(ws).is_some())
            .collect();
        state.workspace_store = entries.iter().map(local).chain(cloud).collect();
        state.active_workspace_idx = self
            .mounted
            .as_ref()
            .and_then(|shown| {
                state
                    .workspace_store
                    .iter()
                    .position(|workspace| WorkspaceKey::of(workspace) == shown.key)
            })
            .or_else(|| {
                self.restore
                    .as_ref()
                    .filter(|key| key.account.is_none())
                    .and_then(|key| entries.iter().position(|e| e.space_id == key.space_id))
            })
            .unwrap_or(0);
        if self
            .restore
            .as_ref()
            .is_some_and(|key| key.account.is_none())
        {
            self.restore = None;
        }
        let account = state
            .cloud
            .active_account
            .as_ref()
            .and_then(|scope| state.cloud.accounts.get(scope))
            .map(|info| (info.email.clone(), info.plan_label.clone()));
        let (email, plan) = account.unwrap_or_default();
        state.settings.account_email = email;
        state.settings.account_plan = plan;
        state.sync_route_from_history();
        self.reconcile(shell, now_ms, cx);
        if self.mounted.is_some() {
            Ok(())
        } else {
            Err(ClientError::Store("the workspace did not mount".into()))
        }
    }

    pub(super) fn mounted_key(&self) -> ClientResult<WorkspaceKey> {
        self.mounted
            .as_ref()
            .map(|m| m.key.clone())
            .ok_or_else(|| ClientError::Store("no workspace is mounted".into()))
    }

    /// Select the cloud workspace of the last session once the shell lists it.
    pub(super) fn select_restored(&mut self, shell: &mut MobileShellView) {
        let Some(key) = &self.restore else {
            return;
        };
        let Some(idx) = shell
            .state
            .workspace_store
            .iter()
            .position(|ws| &WorkspaceKey::of(ws) == key)
        else {
            return;
        };
        self.restore = None;
        if shell.state.active_workspace_idx != idx {
            shell.state.select_workspace(idx, shell.state.last_now_ms);
        }
    }

    /// Show the page of a link once its workspace is mounted. The page loads from SQLite when
    /// the shell shows it, as a tapped row does.
    pub(super) fn open_pending_doc(&mut self, shell: &mut MobileShellView) {
        let Some((key, doc_id, mode)) = &self.pending_doc else {
            return;
        };
        if self.mounted.as_ref().map(|m| &m.key) != Some(key) {
            return;
        }
        let (doc_id, mode) = (doc_id.clone(), *mode);
        self.pending_doc = None;
        if shell
            .state
            .active_workspace()
            .docs()
            .iter()
            .any(|d| d.id == doc_id)
        {
            shell
                .state
                .open_doc(&doc_id, Origin::Direct(DirectKind::Link));
            if let Some(mode) = mode {
                shell.state.set_page_view_mode(&doc_id, mode, 0.0);
            }
        }
    }

    /// Leave the mounted workspace: commit and disconnect it, checkpoint and close its store,
    /// and, with `evict`, drop its cached pages from the shell. A failed commit keeps it
    /// mounted.
    pub(super) fn detach(
        &mut self,
        shell: &mut MobileShellView,
        now_ms: i64,
        evict: bool,
    ) -> ClientResult<()> {
        let Some(mounted) = &self.mounted else {
            return Ok(());
        };
        // The lease keeps the read connection open past the shell, so its close is awaited.
        let lease = mounted.reader.lease();
        if shell.connection.is_some() || shell.workspace_bridge.is_some() {
            shell.disconnect_workspace(now_ms)?;
        }
        let Some(mounted) = self.mounted.take() else {
            return Ok(());
        };
        #[cfg(feature = "block-search")]
        {
            self.search.release();
            shell.state.block_search.set_source(None);
        }
        close_store(&mounted.store, &mounted.sync, Some(&mounted.reader), true);
        drop(lease);
        if let Some(release) = mounted.release {
            release();
        }
        if evict {
            evict_pages(&mut shell.state, &mounted.key);
        }
        Ok(())
    }

    pub(super) fn open(
        &mut self,
        shell: &mut MobileShellView,
        key: WorkspaceKey,
        now_ms: i64,
        cx: &mut Context<MobileShellView>,
    ) -> ClientResult<()> {
        if key.account.is_none() {
            shell.state.active_workspace_mut().catalog_read_only = true;
        }
        let server_id = key.account.as_ref().map(|scope| {
            shell
                .state
                .cloud
                .accounts
                .get(scope)
                .map(|info| info.server_id.clone())
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| DEFAULT_CLOUD_SERVER_ID.to_owned())
        });
        let wake = SyncWake::default();
        let binding = match (&key.account, &server_id) {
            (Some(scope), Some(server_id)) => Some(
                self.binder
                    .as_mut()
                    .and_then(|bind| {
                        bind(&CloudTarget {
                            scope,
                            space_id: &key.space_id,
                            server_id,
                            wake: &wake,
                        })
                    })
                    .ok_or_else(|| {
                        ClientError::Store("the host has no peer for this account".into())
                    })?,
            ),
            _ => None,
        };
        let (url, transport, peer, blob_ports, release) = match binding {
            Some(b) => (b.url, b.transport, Some(b.peer), b.blob_ports, b.release),
            None => (
                String::new(),
                Arc::new(Mutex::new(NoSocket)) as Arc<Mutex<dyn HostBridge + Send>>,
                None,
                None,
                None,
            ),
        };
        // Until the mount completes, a failure closes what the open opened and releases the
        // peer.
        let mut opening = Opening {
            store: None,
            release,
        };
        let server_id = server_id.unwrap_or_default();
        let peer_dir = if key.account.is_some() {
            server_id.clone()
        } else {
            LOCAL_PEER_DIR.to_owned()
        };
        let (user, base_url) = match &key.account {
            Some(scope) => (scope.user_id.clone(), scope.origin.as_str().to_owned()),
            None => (LOCAL_SESSION_USER.to_owned(), LOCAL_SESSION_URL.to_owned()),
        };
        let pending_root_init = key.account.as_ref().and_then(|scope| {
            shell
                .state
                .cloud
                .pending_onboarding_workspaces
                .get(&(scope.clone(), key.space_id.clone()))
                .cloned()
        });
        let store = Arc::new(
            self.runtime
                .open_store(&self.base_dir, &peer_dir, &key.space_id)?,
        );
        let sync = self.runtime.sync_host(store.clone(), transport, url);
        opening.store = Some((store.clone(), sync.clone()));
        let client_id = blocksuite_playground_doc::try_random_client_id()
            .map_err(|e| ClientError::Store(format!("making a client ID: {e}")))?;
        let (mut session, reader) = sync.save_local_with(move |runtime, store| {
            if let Some(root_init_v1) = pending_root_init {
                runtime.block_on(preseed_pending_cloud_root(
                    store,
                    root_init_v1,
                    &server_id,
                    &base_url,
                    &user,
                    now_ms,
                ))?;
            }
            let mut session = runtime.block_on(store.load_workspace_session(
                &user,
                client_id,
                HostKind::Native,
                &server_id,
                &base_url,
                now_ms,
            ))?;
            let reader =
                LiveDocReader::new(store.storage().path(), READER_CACHE_KIB, runtime.clone());
            session.set_live_doc_reader(reader.clone());
            Ok((session, reader))
        })?;
        if let Some(peer) = peer {
            session.bind_document_peer(peer)?;
        }
        let local_name = key
            .account
            .is_none()
            .then(|| session.directory().lock_directory().db().root().name());
        let ticks = self.ticks.clone();
        if key.account.is_none() {
            shell.state.active_workspace_mut().catalog_read_only = false;
        }
        let connect_result = shell.connect_host_workspace(
            MobileWorkspaceBridge::new(session),
            sync.clone(),
            now_ms,
            (wake, blob_ports),
            move |result| {
                if result.is_ok() {
                    *ticks.lock().unwrap_or_else(|e| e.into_inner()) += 1;
                }
            },
            cx,
        );
        if let Err(err) = connect_result {
            if key.account.is_none() {
                shell.state.active_workspace_mut().catalog_read_only = true;
            }
            return Err(err);
        }
        if let Some(name) = local_name {
            let workspace = shell.state.active_workspace_mut();
            if let Some(name) = name.filter(|name| !name.is_empty()) {
                workspace.summary.name = name;
            }
            workspace.catalog_read_only = false;
        }
        // While the workspace of the last session waits for the catalog, a fallback mount keeps
        // the stored choice.
        if self.restore.is_none() {
            restore::write(&self.base_dir, &key);
        }
        opening.store = None;
        #[cfg(feature = "block-search")]
        if let Ok(runtime) = sync.save_local_with(|runtime, _| Ok(runtime.clone())) {
            let db = PathBuf::from(store.storage().path());
            let source = self.search.attach(db, &key.space_id, runtime);
            shell.state.block_search.set_source(Some(source));
        }
        self.mounted = Some(Mounted {
            key,
            store,
            sync,
            reader,
            release: opening.release.take(),
        });
        Ok(())
    }
}

/// What a failing [`HostSyncBridge::open`] opened. Its drop closes the store and releases the
/// peer.
struct Opening {
    store: Option<(Arc<SqliteWorkspaceStore>, SqliteSyncHost)>,
    release: Option<Box<dyn FnOnce()>>,
}

impl Drop for Opening {
    fn drop(&mut self) {
        if let Some((store, sync)) = self.store.take() {
            close_store(&store, &sync, None, false);
        }
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

impl Drop for HostSyncBridge {
    /// Stop block search workers before checkpointing and closing the mounted workspace store,
    /// then release its peer. The shell committed its edits at its last flush or sync tick.
    fn drop(&mut self) {
        #[cfg(feature = "block-search")]
        self.search.shut_down();
        if let Some(mounted) = self.mounted.take() {
            close_store(&mounted.store, &mounted.sync, Some(&mounted.reader), true);
            if let Some(release) = mounted.release {
                release();
            }
        }
    }
}

/// Write the `root_init_v1` that `create_workspace` already sent to the server into a brand-new
/// local SQLite store before `load_workspace_session` runs, so local and server share the exact
/// same `meta.pages` Yjs container instead of racing on a fresh `initialize_meta()`.
pub(crate) async fn preseed_pending_cloud_root(
    store: &SqliteWorkspaceStore,
    root_init_v1: Vec<u8>,
    server_id: &str,
    base_url: &str,
    user_id: &str,
    now_ms: i64,
) -> ClientResult<()> {
    if store.storage().is_read_only() || store.storage().get_doc(store.space_id()).await?.is_some()
    {
        return Ok(());
    }
    let account_scope = affine_store::sqlite::resolve_account_scope(server_id, base_url, user_id);
    let peer_key = affine_store::sqlite::resolve_peer_key(account_scope.as_ref(), None, server_id);
    let committed = store
        .storage()
        .push_updates_batch(
            &[affine_store::workspace_db::PendingDocUpdate {
                doc_id: store.space_id().to_owned(),
                update: root_init_v1,
            }],
            None,
            now_ms,
        )
        .await?;
    if !peer_key.trim().is_empty()
        && let Some((_, ts)) = committed.iter().find(|(id, _)| id == store.space_id())
    {
        store
            .storage()
            .set_peer_pushed_clock(&peer_key, store.space_id(), *ts)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Locale, MobileShellView, seed_showcase_state};
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    struct LocalTestRuntime(Arc<tokio::runtime::Runtime>);

    impl crate::host_sync_bridge::StoreRuntime for LocalTestRuntime {
        fn open_store(
            &self,
            base_dir: &std::path::Path,
            peer: &str,
            space_id: &str,
        ) -> ClientResult<affine_client::SqliteWorkspaceStore> {
            self.0.block_on(affine_client::SqliteWorkspaceStore::open(
                base_dir,
                "workspace",
                peer,
                space_id,
            ))
        }

        fn sync_host(
            &self,
            store: Arc<affine_client::SqliteWorkspaceStore>,
            transport: Arc<Mutex<dyn affine_client::HostBridge + Send>>,
            url: String,
        ) -> affine_client::SqliteSyncHost {
            affine_client::SqliteSyncHost::new(store, transport, url, self.0.handle().clone())
        }
    }

    #[test]
    fn host_sync_bridge_open_persists_offline_created_local_docs_and_keeps_cloud_readonly_blocked()
    {
        let dir = std::env::temp_dir().join(format!(
            "affine-mobile-lifecycle-offline-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap(),
        );
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let window = app.update(|cx| {
            crate::register_mobile_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    MobileShellView::new(
                        seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15"),
                        cx,
                    )
                })
            })
            .unwrap()
        });

        let mut page = PageDocSession::new("doc-local-content", 9951).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Local Offline Content".into(),
            },
            None,
            None,
            3_050,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            3_050,
        )
        .unwrap();
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Kept across lifecycle open".into(),
            },
            Some("note"),
            None,
            3_050,
        )
        .unwrap();
        let content_update = page.encode_update_v1().unwrap();

        let ws_id = app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    let ws = shell.state.active_workspace_mut();
                    let scope = ws.scope.clone();
                    let ws_id = scope.workspace_id.clone();
                    assert!(crate::state::workspace_account_scope(ws).is_none());
                    ws.docs_mut().insert(
                        0,
                        crate::state::MobileDocRecord {
                            id: "doc-local-journal".into(),
                            title: "Local Offline Journal".into(),
                            body_preview: String::new(),
                            tags: Vec::new(),
                            updated_date_ms: Some(3_040),
                            updated_at_ms: 3_040,
                            is_favorite: false,
                            trashed: false,
                            journal_date: Some("2026-12-15".into()),
                            primary_mode: crate::state::DocMode::Page,
                            clock: 1,
                            outgoing_edges: Vec::new(),
                            blocks: Vec::new(),
                        },
                    );
                    ws.docs_mut().insert(
                        0,
                        crate::state::MobileDocRecord {
                            id: "doc-local-content".into(),
                            title: "Local Offline Content".into(),
                            body_preview: "Kept across lifecycle open".into(),
                            tags: Vec::new(),
                            updated_date_ms: Some(3_050),
                            updated_at_ms: 3_050,
                            is_favorite: false,
                            trashed: false,
                            journal_date: None,
                            primary_mode: crate::state::DocMode::Page,
                            clock: 1,
                            outgoing_edges: Vec::new(),
                            blocks: Vec::new(),
                        },
                    );
                    ws.set_doc_crdt_update("doc-local-content", content_update);
                    shell.record_created_editor_docs(
                        vec![
                            (
                                scope.clone(),
                                ("doc-local-journal".into(), Some("2026-12-15".into())),
                            ),
                            (scope, ("doc-local-content".into(), None)),
                        ],
                        3_050.0,
                    );

                    // Mount through the real HostSyncBridge::open path (which sets
                    // catalog_read_only = true on entry for local workspaces).
                    let mut host_bridge =
                        HostSyncBridge::new(Box::new(LocalTestRuntime(Arc::clone(&rt))), &dir);
                    let key = WorkspaceKey::of(shell.state.active_workspace());
                    host_bridge.open(shell, key.clone(), 3_100, cx).unwrap();
                    assert!(!shell.state.active_workspace().catalog_read_only);
                    assert!(!shell.pending_created_docs.contains_key(&key));
                    assert!(shell.state.doc_by_id("doc-local-journal").is_some());
                    assert!(shell.state.doc_by_id("doc-local-content").is_some());
                    shell.flush_connected_workspace(3_150).unwrap();

                    // Cloud read-only workspace must still refuse registration and return Ok(0).
                    shell.state.active_workspace_mut().catalog_read_only = true;
                    let ro_scope = shell.state.active_workspace().scope.clone();
                    shell.enqueue_scoped_created_docs(vec![(
                        ro_scope,
                        ("doc-ro-blocked".into(), None),
                    )]);
                    let shared = shell.workspace_bridge.clone().unwrap();
                    let mut bridge = shared.lock().unwrap();
                    assert_eq!(
                        shell
                            .sync_connected_workspace_bridge(&mut bridge, 3_200)
                            .unwrap(),
                        0
                    );
                    assert!(shell.pending_created_docs.contains_key(&key));
                    drop(bridge);
                    shell.state.active_workspace_mut().catalog_read_only = false;
                    shell.pending_created_docs.remove(&key);
                    shell.disconnect_workspace(3_250).unwrap();
                    ws_id
                })
                .unwrap()
        });
        drop((window, app));

        // Cold reopen from SQLite must retain both local offline-created docs.
        let (store2, session2) = rt.block_on(async {
            let store = affine_client::SqliteWorkspaceStore::open(
                &dir,
                "workspace",
                LOCAL_PEER_DIR,
                &ws_id,
            )
            .await
            .unwrap();
            let session = store
                .load_workspace_session(
                    LOCAL_SESSION_USER,
                    9952,
                    HostKind::Native,
                    LOCAL_PEER_DIR,
                    LOCAL_SESSION_URL,
                    4_000,
                )
                .await
                .unwrap();
            (Arc::new(store), session)
        });
        let mut bridge2 = MobileWorkspaceBridge::new(session2);
        let mut state2 = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15");
        crate::show_session_workspace(&mut state2, bridge2.session());
        bridge2.sync_into_state(&mut state2, 4_000);
        let journal = state2
            .doc_by_id("doc-local-journal")
            .expect("journal persisted");
        assert_eq!(journal.journal_date.as_deref(), Some("2026-12-15"));
        let content = state2
            .doc_by_id("doc-local-content")
            .expect("content page persisted");
        assert_eq!(content.title, "Local Offline Content");
        rt.block_on(store2.close());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
