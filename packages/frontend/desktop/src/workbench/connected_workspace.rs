//! Connected workspace lifecycle of the desktop workbench.

use super::DesktopShellView;
use crate::{
    doc_store::{PendingUpdates, SessionWriter, merge_pending_updates},
    quick_search::BlockSearch,
};
use affine_client::{
    ClientError, ClientResult, SqliteSyncHost, WorkspaceSession, search::BLOCK_SEARCH_LIMIT,
};
use affine_store::PeerSyncEvent;
use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use ui::Context;

static NEXT_PREFS_BINDING: AtomicUsize = AtomicUsize::new(1);

pub(super) struct ConnectedWorkspace {
    pub(super) workspace_id: String,
    save: Box<dyn Fn() -> ClientResult<()>>,
    explorer_prefs: Option<RefCell<ExplorerPrefsFile>>,
    search: BlockSearch,
    _timer: ui::Task<()>,
}

struct ExplorerPrefsFile {
    path: PathBuf,
    binding: usize,
    saved: Option<String>,
    pending: Option<String>,
}

impl ExplorerPrefsFile {
    fn open(host: &SqliteSyncHost) -> Option<RefCell<Self>> {
        let db_path = host.writable_database_path()?;
        let path = PathBuf::from(format!("{db_path}.explorer-prefs.json"));
        let saved = fs::read_to_string(&path).ok();
        Some(RefCell::new(Self {
            path,
            binding: NEXT_PREFS_BINDING.fetch_add(1, Ordering::Relaxed),
            saved,
            pending: None,
        }))
    }

    fn save(&mut self, prefs: &str) -> io::Result<()> {
        self.pending = (self.saved.as_deref() != Some(prefs)).then(|| prefs.to_owned());
        self.flush()
    }

    fn flush(&mut self) -> io::Result<()> {
        let Some(prefs) = &self.pending else {
            return Ok(());
        };
        let nonce = blocksuite_playground_doc::try_random_client_id().map_err(io::Error::other)?;
        let temp = self.path.with_extension(format!("json.{nonce}.tmp"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let written = file
            .write_all(prefs.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = written.and_then(|()| fs::rename(&temp, &self.path)) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        self.saved = self.pending.take();
        Ok(())
    }
}

impl ConnectedWorkspace {
    pub(super) fn explorer_prefs_binding(&self) -> usize {
        self.explorer_prefs
            .as_ref()
            .map_or(0, |prefs| prefs.borrow().binding)
    }

    pub(super) fn explorer_prefs(&self) -> Option<String> {
        let prefs = self.explorer_prefs.as_ref()?.borrow();
        prefs.pending.as_ref().or(prefs.saved.as_ref()).cloned()
    }

    pub(super) fn save_explorer_prefs(&self, prefs: &str) -> bool {
        self.explorer_prefs
            .as_ref()
            .is_none_or(|file| file.borrow_mut().save(prefs).is_ok())
    }
}

impl DesktopShellView {
    pub fn connect_workspace(
        &mut self,
        session: Arc<Mutex<WorkspaceSession>>,
        host: SqliteSyncHost,
        now_ms: i64,
        mut completed: impl FnMut(ClientResult<Vec<PeerSyncEvent>>) + 'static,
        cx: &mut Context<Self>,
    ) -> ClientResult<()> {
        let workspace_id = self.state.store.active_workspace().id.clone();
        {
            let session = session.lock().unwrap_or_else(|e| e.into_inner());
            if session.space_id() != workspace_id || self.state.store.sqlite_backing.is_some() {
                return Err(ClientError::Store(
                    "select the writable workspace before connecting".into(),
                ));
            }
        }
        self.save_connected_workspace()?;
        let explorer_prefs = ExplorerPrefsFile::open(&host);
        let origin = {
            let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
            host.connect(&mut session, now_ms)?;
            playground::BlockLink::server_origin(session.auth().base_url())
        };
        if let Some(origin) = origin {
            self.editor_host
                .workspace_origins
                .insert(workspace_id.clone(), origin);
        }
        let clock = cx.background_executor().clone();
        let start = clock.now();
        let pending = PendingUpdates::default();
        let save = {
            let pending = pending.clone();
            let host = host.clone();
            let session = session.clone();
            let clock = clock.clone();
            Box::new(move || {
                let time =
                    now_ms.saturating_add(
                        clock.now().saturating_duration_since(start).as_millis() as i64
                    );
                let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
                merge_pending_updates(&pending, &mut session, time)?;
                host.save_local(&mut session, time)
            })
        };
        self.state.store.bind_writer(SessionWriter::new(
            workspace_id.clone(),
            session.clone(),
            pending.clone(),
            now_ms,
        ));
        let search: BlockSearch = {
            let host = host.clone();
            let session = session.clone();
            Rc::new(move |_, query| {
                let host = host.clone();
                let session = session.clone();
                Box::pin(async move {
                    host.run_local(session, move |_, runtime, store| {
                        runtime.block_on(store.search_blocks(&query, BLOCK_SEARCH_LIMIT))
                    })
                    .await
                })
            })
        };
        self.state.quick_search.clear_block_matches();
        self.connection = Some(ConnectedWorkspace {
            workspace_id,
            save,
            explorer_prefs,
            search,
            _timer: cx.spawn(async move |view, _cx| {
                loop {
                    clock.timer(SqliteSyncHost::INTERVAL).await;
                    if view.upgrade().is_none() {
                        break;
                    }
                    let time = now_ms.saturating_add(
                        clock.now().saturating_duration_since(start).as_millis() as i64,
                    );
                    let pending = pending.clone();
                    let result = host
                        .run_tick(
                            session.clone(),
                            move |session, runtime, store, transport, url| {
                                merge_pending_updates(&pending, session, time)?;
                                runtime.block_on(store.on_sync_tick(session, transport, url, time))
                            },
                        )
                        .await;
                    completed(result);
                }
            }),
        });
        self.sync_explorer_prefs(cx);
        cx.notify();
        Ok(())
    }

    pub(crate) fn block_search_source(&self) -> Option<BlockSearch> {
        let connection = self.connection.as_ref()?;
        (connection.workspace_id == self.state.store.active_workspace().id)
            .then(|| connection.search.clone())
    }

    pub(super) fn save_connected_workspace(&self) -> ClientResult<()> {
        if let Some(connection) = &self.connection {
            (connection.save)()?;
            if let Some(prefs) = &connection.explorer_prefs {
                prefs
                    .borrow_mut()
                    .flush()
                    .map_err(|e| ClientError::Store(format!("write explorer preferences: {e}")))?;
            }
        }
        Ok(())
    }

    /// Whether the connected session syncs the active workspace with its server.
    pub(crate) fn syncs_active_workspace(&self) -> bool {
        let active = &self.state.store.active_workspace().id;
        self.connection
            .as_ref()
            .is_some_and(|connection| &connection.workspace_id == active)
    }

    pub fn disconnect_workspace(&mut self) -> ClientResult<()> {
        self.save_connected_workspace()?;
        self.state.store.unbind_writer();
        self.connection = None;
        self.state.quick_search.clear_block_matches();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use affine_client::{HostKind, MemoryHostBridge, SqliteWorkspaceStore};
    use affine_store::{
        directory::DocMode,
        workspace_db::{FolderRow, UserdataTableName, WorkspaceDbTableName},
    };
    use blocksuite_playground_doc::read::BlockContent;
    use ui::{Application, HeadlessPlatform, prelude::*};
    use ui_tokens::ThemeMode;

    struct SavedDoc {
        space: &'static str,
        store: Arc<SqliteWorkspaceStore>,
        id: String,
        title: String,
        body: String,
        folder_id: String,
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shell_commands_persist_through_each_connected_session_and_reopen_isolated() {
        let dir = std::env::temp_dir().join(format!("desktop-shell-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let state = crate::DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let shell = app.update(|cx| cx.new(|cx| DesktopShellView::new(state, cx)));
        let mut saved = Vec::new();
        for (index, space) in ["ws-affine-desktop", "ws-local-scratch"]
            .into_iter()
            .enumerate()
        {
            let store = Arc::new(
                SqliteWorkspaceStore::open(&dir, "workspace", "local", space)
                    .await
                    .unwrap(),
            );
            let session = Arc::new(Mutex::new(
                store
                    .load_workspace_session(
                        "desktop",
                        41,
                        HostKind::Native,
                        "local",
                        "https://app.affine.pro",
                        1_000,
                    )
                    .await
                    .unwrap(),
            ));
            let host = SqliteSyncHost::new(
                store.clone(),
                Arc::new(Mutex::new(MemoryHostBridge::new(
                    HostKind::Native,
                    "desktop",
                ))),
                "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket".into(),
                tokio::runtime::Handle::current(),
            );
            let title = format!("Saved in {space}");
            let body = format!("Body written in {space}");
            let (id, folder_id) = app.update(|cx| {
                shell.update(cx, |view, cx| {
                    view.state.switch_workspace(index);
                    view.connect_workspace(
                        session.clone(),
                        host,
                        1_000,
                        |_| panic!("unexpected tick"),
                        cx,
                    )
                    .unwrap();
                    let state = &mut view.state;
                    let id = state.create_new_doc(DocMode::Page);
                    assert!(!id.is_empty(), "{space}: create_new_doc failed");
                    let now = state.logical_clock_ms;
                    state.store.append_paragraph(&id, &body, now).unwrap();
                    assert!(state.store.rename_doc(&id, &title, now + 1));
                    let folder_id = state.create_folder("Saved Folder", None);
                    state.store.move_doc_to_folder(&id, Some(&folder_id));
                    (id, folder_id)
                })
            });
            saved.push(SavedDoc {
                space,
                store,
                id,
                title,
                body,
                folder_id,
            });
        }
        app.update(|cx| shell.update(cx, |view, _| view.disconnect_workspace().unwrap()));
        for doc in &saved {
            doc.store.close().await;
        }
        for (index, doc) in saved.iter().enumerate() {
            let reopened = SqliteWorkspaceStore::open(&dir, "workspace", "local", doc.space)
                .await
                .unwrap();
            let page = reopened
                .load_doc_session(&doc.id, 42)
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("{}: page `{}` was not saved", doc.space, doc.id))
                .read_page_snapshot()
                .unwrap();
            let root = page.root.as_ref().unwrap();
            assert!(
                matches!(&root.content, BlockContent::Page { title } if title.plain == doc.title),
                "{}: page title",
                doc.space
            );
            assert!(
                root.walk().any(|n| matches!(
                    &n.content,
                    BlockContent::Paragraph { text, .. } if text.plain == doc.body
                )),
                "{}: page body",
                doc.space
            );
            let session = reopened
                .load_workspace_session(
                    "desktop",
                    43,
                    HostKind::Native,
                    "local",
                    "https://app.affine.pro",
                    2_000,
                )
                .await
                .unwrap();
            let other = &saved[1 - index];
            {
                let dir_lock = session.directory().lock_directory();
                let db = dir_lock.db();
                let meta = db.root().get_page(&doc.id).unwrap().unwrap();
                assert_eq!(meta.title, doc.title, "{}: directory title", doc.space);
                let folders: Vec<FolderRow> = db
                    .db_table(WorkspaceDbTableName::Folders)
                    .unwrap()
                    .list_rows()
                    .unwrap();
                assert!(
                    folders
                        .iter()
                        .any(|r| r.id == doc.folder_id && r.folder_type == "folder"),
                    "{}: folder row",
                    doc.space
                );
                assert!(
                    folders.iter().any(|r| r.folder_type == "doc"
                        && r.data == doc.id
                        && r.parent_id.as_deref() == Some(doc.folder_id.as_str())),
                    "{}: placement row",
                    doc.space
                );
                assert!(db.root().get_page(&other.id).unwrap().is_none());
            }
            assert!(
                reopened
                    .load_doc_session(&other.id, 44)
                    .await
                    .unwrap()
                    .is_none(),
                "{}: holds the page of {}",
                doc.space,
                other.space
            );
            reopened.close().await;
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connected_session_reports_server_sync_before_the_first_sync_until_disconnect() {
        use crate::settings_modal::{WorkspaceStorage, WorkspaceSummary};
        let dir =
            std::env::temp_dir().join(format!("desktop-shell-storage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = crate::DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-04");
        let space = state.store.active_workspace().id.clone();
        let store = Arc::new(
            SqliteWorkspaceStore::open(&dir, "workspace", "local", &space)
                .await
                .unwrap(),
        );
        let session = Arc::new(Mutex::new(
            store
                .load_workspace_session(
                    "desktop",
                    41,
                    HostKind::Native,
                    "local",
                    "https://workspace.example.org",
                    1_000,
                )
                .await
                .unwrap(),
        ));
        let host = SqliteSyncHost::new(
            store.clone(),
            Arc::new(Mutex::new(MemoryHostBridge::new(
                HostKind::Native,
                "desktop",
            ))),
            "wss://workspace.example.org/socket.io/?EIO=4&transport=websocket".into(),
            tokio::runtime::Handle::current(),
        );
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            let shell = cx.new(|cx| DesktopShellView::new(state, cx));
            shell.update(cx, |view, cx| {
                assert_eq!(WorkspaceStorage::of(view), WorkspaceStorage::Memory);
                view.connect_workspace(session, host, 1_000, |_| panic!("unexpected tick"), cx)
                    .unwrap();
                // No sync tick ran, so the server has confirmed nothing yet.
                assert_eq!(WorkspaceStorage::of(view), WorkspaceStorage::Server);
                let summary = WorkspaceSummary::of(view);
                assert_eq!(summary.sync, "Server sync configured");
                assert_eq!(
                    summary.storage,
                    (
                        "AFFiNE Engineering is configured for server sync".to_owned(),
                        "Local changes are saved on this device and sync with the configured server when connected.",
                    )
                );
                for text in [summary.sync, &summary.storage.0, summary.storage.1] {
                    assert!(!text.contains("AFFiNE Cloud") && !text.contains("Synced"), "{text}");
                }
                view.disconnect_workspace().unwrap();
                assert_eq!(WorkspaceStorage::of(view), WorkspaceStorage::Memory);
            });
        });
        store.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn first_folder_and_favorite_write_clocks_at_or_after_connect_time() {
        const USER_ID: &str = "desktop";
        const NOW_MS: i64 = 1_764_400_000_000;
        let dir = std::env::temp_dir().join(format!("desktop-shell-clocks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = crate::DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let space = state.store.active_workspace().id.clone();
        let store = Arc::new(
            SqliteWorkspaceStore::open(&dir, "workspace", "local", &space)
                .await
                .unwrap(),
        );
        let session = Arc::new(Mutex::new(
            store
                .load_workspace_session(
                    USER_ID,
                    41,
                    HostKind::Native,
                    "local",
                    "https://app.affine.pro",
                    NOW_MS,
                )
                .await
                .unwrap(),
        ));
        let host = SqliteSyncHost::new(
            store.clone(),
            Arc::new(Mutex::new(MemoryHostBridge::new(
                HostKind::Native,
                "desktop",
            ))),
            "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket".into(),
            tokio::runtime::Handle::current(),
        );
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            let shell = cx.new(|cx| DesktopShellView::new(state, cx));
            shell.update(cx, |view, cx| {
                view.connect_workspace(session, host, NOW_MS, |_| panic!("unexpected tick"), cx)
                    .unwrap();
                assert!(!view.state.create_folder("New Folder", None).is_empty());
                assert!(view.state.store.toggle_favorite("doc-board"));
                view.disconnect_workspace().unwrap();
            });
        });
        store.close().await;

        let reopened = SqliteWorkspaceStore::open(&dir, "workspace", "local", &space)
            .await
            .unwrap();
        for id in [
            WorkspaceDbTableName::Folders.local_doc_id(),
            UserdataTableName::Favorite.local_doc_id(USER_ID),
        ] {
            let clock = reopened
                .storage()
                .get_doc_clock(&id)
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("{id} has no clock"));
            let timestamp = clock.timestamp.and_utc().timestamp_millis();
            assert!(
                timestamp >= NOW_MS,
                "{id} clock {timestamp} precedes {NOW_MS}"
            );
        }
        reopened.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }
}
