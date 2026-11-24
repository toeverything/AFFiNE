use std::{
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use affine_desktop::{DesktopRoute, DesktopShellView, LOCAL_REGISTRY_WORKSPACE_ID, LocalDocStore};
use affine_desktop_host::{
    deep_link::{LinkRoute, WorkspaceTarget},
    launch::{Boot, Running, boot, open_target},
    local_host::{HostClock, SqliteLocalStore},
    session_pool::WorkspaceSessionPool,
};
use affine_store::{
    directory::DocMode,
    sqlite::{SqliteDocStorage, resolve_workspace_db_path},
    workspace_db::{LOCAL_USER_ID, PageIdSource, WorkspaceDb},
};
use blocksuite_playground_doc::session::PageDocSession;
use futures::channel::oneshot;
use serde_json::json;
use sqlx::{
    Connection as _, SqliteConnection,
    sqlite::{SqliteConnectOptions, SqliteJournalMode},
};
use ui::{AppContext as _, Application, ApplicationHandle, Entity, HeadlessPlatform};
use ui_tokens::ThemeMode;

const NOW: i64 = 1_764_400_000_000;
const PAGE: &str = "initial-page";

struct Fixture {
    root: PathBuf,
    electron: PathBuf,
    native: PathBuf,
    runtime: tokio::runtime::Runtime,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("affine-import-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        Self {
            electron: root.join("AFFiNE"),
            native: root.join("native"),
            root,
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        }
    }

    fn source(&self, id: &str) -> PathBuf {
        let path = self
            .electron
            .join(format!("workspaces/local/{id}/storage.db"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    fn target(&self, id: &str) -> PathBuf {
        let path = resolve_workspace_db_path(&self.native, "workspace", "local", id).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    fn seed(&self, path: &Path, id: &str) {
        self.runtime.block_on(async {
            let db = SqliteDocStorage::new(path.to_string_lossy());
            db.connect().await.unwrap();
            db.set_space_id(id).await.unwrap();
            write_page(&db, id, PAGE).await;
            db.checkpoint().await.unwrap();
            db.close().await;
        });
    }

    fn pool(&self) -> Rc<WorkspaceSessionPool> {
        WorkspaceSessionPool::open(&self.native, std::slice::from_ref(&self.electron), clock())
            .unwrap()
    }

    fn native_store(&self) -> SqliteLocalStore {
        SqliteLocalStore::open(&self.native, clock()).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn clock() -> HostClock {
    Rc::new(|| NOW)
}

async fn write_page(db: &SqliteDocStorage, id: &str, page: &str) {
    let mut workspace = if let Some(root) = db.get_doc_readonly(id).await.unwrap() {
        WorkspaceDb::from_root_update_v1(id, LOCAL_USER_ID, 17, &root.bin, &[]).unwrap()
    } else {
        WorkspaceDb::new(id, LOCAL_USER_ID, 17)
    };
    workspace.initialize_meta().unwrap();
    workspace
        .create_page(PageIdSource::Explicit(page), page, NOW)
        .unwrap();
    db.push_update(id, workspace.root().encode_update_v1().unwrap(), NOW)
        .await
        .unwrap();
    let content = PageDocSession::new(page, 11)
        .unwrap()
        .encode_update_v1()
        .unwrap();
    db.push_update(page, content, NOW).await.unwrap();
}

fn mount(app: &ApplicationHandle, boot: Boot) -> (Entity<DesktopShellView>, Running) {
    app.update(|cx| {
        let mut running = None;
        let shell = cx.new(|cx| {
            let (shell, booted) = boot.mount(cx);
            running = Some(booted);
            shell
        });
        (shell, running.unwrap())
    })
}

fn workspace_ready(
    app: &ApplicationHandle,
    shell: &Entity<DesktopShellView>,
    id: &'static str,
) -> oneshot::Receiver<()> {
    let (sender, receiver) = oneshot::channel();
    let mut sender = Some(sender);
    app.update(|cx| {
        cx.observe(shell, move |shell, cx| {
            if shell
                .read(cx)
                .state
                .store
                .workspaces
                .iter()
                .any(|ws| ws.id == id)
                && let Some(sender) = sender.take()
            {
                let _ = sender.send(());
            }
        })
        .detach();
    });
    receiver
}

fn setup_native(fixture: &Fixture) -> Vec<u8> {
    let store = fixture.native_store();
    for id in ["native", "native-bad", "native-trashed"] {
        let mut root = WorkspaceDb::new(id, LOCAL_USER_ID, 12);
        root.initialize_meta().unwrap();
        store.push_update(id, id, root.root().encode_update_v1().unwrap());
    }
    store.clear_workspace_blobs("native-trashed");
    store.push_update(
        LOCAL_REGISTRY_WORKSPACE_ID,
        "workspaces",
        serde_json::to_vec(&[
            json!({"id": "native", "name": "Native", "cloud": false}),
            json!({"id": "native-bad", "name": "For repair", "cloud": false}),
        ])
        .unwrap(),
    );
    store.set_route("native-bad", None);
    store.close().unwrap();
    let path = fixture.target("native-bad");
    let original = fs::read(&path).unwrap();
    fs::write(path, b"unreadable native file").unwrap();
    original
}

#[test]
fn an_electron_import_opens_the_cold_link_only_on_its_original_visit() {
    const IMPORTED: &str = "imported";

    let mut actual_visits = Vec::new();
    let mut expected_visits = Vec::new();
    for change in ["unchanged", "newer-link", "navigate-and-back"] {
        let fixture = Fixture::new(change);
        fixture.seed(&fixture.source(IMPORTED), IMPORTED);
        let pool = fixture.pool();
        let platform = HeadlessPlatform::new(900, 600, 1.0);
        platform.scheduler().allow_parking();
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let executor = app.update(|cx| cx.foreground_executor().clone());
        let target = WorkspaceTarget {
            workspace_id: IMPORTED.into(),
            route: LinkRoute::Doc(PAGE.into()),
            ..Default::default()
        };
        let boot = pool.boot(Some(&target), ThemeMode::Light).unwrap();
        let (shell, running) = mount(&app, boot);
        let imported = workspace_ready(&app, &shell, IMPORTED);
        let (original_workspace, original_route) = app.update(|cx| {
            shell.update(cx, |shell, cx| {
                let state = shell.state();
                assert!(state.store.workspaces.iter().all(|ws| ws.id != IMPORTED));
                let workspace = state.store.active_workspace().id.clone();
                let route = state.split.active().active_route().clone();
                if change == "newer-link" {
                    let local = WorkspaceTarget {
                        workspace_id: workspace.clone(),
                        ..Default::default()
                    };
                    assert!(open_target(shell, &local, cx));
                } else if change == "navigate-and-back" {
                    shell.state_mut().navigate_active_pane(DesktopRoute::Trash);
                    assert!(shell.state_mut().go_back());
                }
                assert_eq!(shell.state().split.active().active_route(), &route);
                (workspace, route)
            })
        });
        executor.block_test(imported).unwrap();
        app.update(|cx| {
            let state = shell.read(cx).state();
            assert!(state.store.workspaces.iter().any(|ws| ws.id == IMPORTED));
            let (workspace, route) = if change == "unchanged" {
                (IMPORTED.into(), DesktopRoute::Doc(PAGE.into()))
            } else {
                (original_workspace, original_route)
            };
            expected_visits.push((change, workspace, route));
            actual_visits.push((
                change,
                state.store.active_workspace().id.clone(),
                state.split.active().active_route().clone(),
            ));
        });
        running.close().unwrap();
    }
    assert_eq!(actual_visits, expected_visits);
}

#[test]
fn the_first_window_edits_while_electron_is_locked_and_each_healthy_store_reopens() {
    let fixture = Fixture::new("first-window");
    let recovery_copy = setup_native(&fixture);

    let locked_source = fixture.source("a-locked");
    fixture.seed(&locked_source, "a-locked");
    let lock = fixture.runtime.block_on(async {
        let options = SqliteConnectOptions::new()
            .filename(&locked_source)
            .journal_mode(SqliteJournalMode::Delete);
        let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::query("BEGIN EXCLUSIVE")
            .execute(&mut connection)
            .await
            .unwrap();
        connection
    });
    fs::write(fixture.source("b-corrupt"), b"unreadable Electron file").unwrap();
    fixture.seed(&fixture.source("c-old-target"), "c-old-target");
    let legacy_target = fixture.target("c-old-target");
    fs::create_dir(&legacy_target).unwrap();
    fs::write(legacy_target.join("keep"), b"original").unwrap();

    let wal_source = fixture.source("z-wal");
    fixture.seed(&wal_source, "z-wal");
    let (reader, writer) = fixture.runtime.block_on(async {
        let mut reader =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&wal_source))
                .await
                .unwrap();
        sqlx::query("BEGIN").execute(&mut reader).await.unwrap();
        sqlx::query("SELECT count(*) FROM updates")
            .execute(&mut reader)
            .await
            .unwrap();
        let writer = SqliteDocStorage::new(wal_source.to_string_lossy());
        write_page(&writer, "z-wal", "in-the-wal").await;
        (reader, writer)
    });
    let source_bytes = || {
        [
            fs::read(&wal_source).unwrap(),
            fs::read(wal_source.with_extension("db-wal")).unwrap(),
        ]
    };
    let original = source_bytes();

    let platform = HeadlessPlatform::new(900, 600, 1.0);
    platform.scheduler().allow_parking();
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let executor = app.update(|cx| cx.foreground_executor().clone());
    let start = ui::system_now();
    let pool = fixture.pool();
    let (shell, running) = mount(&app, pool.boot(None, ThemeMode::Light).unwrap());
    let doc = app.update(|cx| {
        shell.update(cx, |shell, _| {
            assert_eq!(shell.state.store.active_workspace().id, "native");
            shell.state_mut().create_new_doc(DocMode::Page)
        })
    });
    eprintln!(
        "Native open and first edit under an exclusive Electron lock took {} ms",
        ui::system_now()
            .duration_since(start)
            .unwrap()
            .as_secs_f64()
            * 1_000.0
    );
    assert!(!doc.is_empty());
    assert!(!fixture.target("a-locked").exists());

    let wal_ready = workspace_ready(&app, &shell, "z-wal");
    let locked_ready = workspace_ready(&app, &shell, "a-locked");
    executor.block_test(wal_ready).unwrap();
    assert!(
        !fixture.target("a-locked").exists(),
        "the writer still holds the lock"
    );
    assert_eq!(source_bytes(), original);
    fixture.runtime.block_on(lock.close()).unwrap();
    executor.block_test(locked_ready).unwrap();

    app.update(|cx| {
        shell.update(cx, |shell, _| {
            assert_eq!(shell.state.store.active_workspace().id, "native");
            assert!(shell.state.store.get_doc(&doc).is_some());
            let ids: Vec<_> = shell
                .state
                .store
                .workspaces
                .iter()
                .map(|ws| ws.id.as_str())
                .collect();
            assert_eq!(ids, ["native", "z-wal", "a-locked"]);
            shell.state_mut().switch_workspace(1);
            assert!(shell.state.store.get_doc("in-the-wal").is_some());
        })
    });
    running.close().unwrap();
    drop((running, pool, shell, app));
    assert_eq!(
        fs::read(fixture.target("native-bad")).unwrap(),
        b"unreadable native file"
    );
    assert_eq!(fs::read(legacy_target.join("keep")).unwrap(), b"original");
    let store = fixture.native_store();
    assert!(store.load().unwrap()["native"].contains_key(&doc));
    assert!(store.quarantined_workspaces().contains_key("native-bad"));
    drop(store);

    let mut reopened = boot(&fixture.native, None, ThemeMode::Light, clock()).unwrap();
    for (id, page) in [
        ("native", doc.as_str()),
        ("z-wal", "in-the-wal"),
        ("a-locked", PAGE),
    ] {
        let index = reopened
            .state
            .store
            .workspaces
            .iter()
            .position(|ws| ws.id == id)
            .unwrap();
        reopened.state.switch_workspace(index);
        assert!(
            reopened.state.store.get_doc(page).is_some(),
            "{page} in {id}"
        );
        assert!(!fixture.target(id).with_extension("db.electron").exists());
    }
    assert!(
        !fixture
            .target("b-corrupt")
            .with_extension("db.electron")
            .exists()
    );
    drop(reopened);
    fs::write(fixture.target("native-bad"), recovery_copy).unwrap();
    let repaired = boot(&fixture.native, None, ThemeMode::Light, clock()).unwrap();
    assert!(
        repaired
            .state
            .store
            .workspaces
            .iter()
            .any(|ws| ws.id == "native-bad" && ws.name == "For repair")
    );
    fixture.runtime.block_on(async {
        reader.close().await.unwrap();
        writer.close().await;
    });
}

#[test]
fn import_recovers_a_complete_copy_checks_schema_and_respects_deletion_markers() {
    let fixture = Fixture::new("recovery");
    fixture.seed(&fixture.target("a-recovered"), "a-recovered");
    fs::write(
        fixture.source("a-recovered"),
        b"the original Electron copy is gone",
    )
    .unwrap();
    fixture.seed(&fixture.source("native-trashed"), "native-trashed");
    fixture.seed(&fixture.source("electron-trashed"), "electron-trashed");
    fs::create_dir_all(fixture.electron.join("deleted-workspaces/electron-trashed")).unwrap();
    let store = fixture.native_store();
    store.clear_workspace_blobs("native-trashed");
    store.close().unwrap();
    let bad_target = fixture.target("b-foreign-schema");
    fixture.seed(&fixture.source("b-foreign-schema"), "b-foreign-schema");
    fixture.runtime.block_on(async {
        let mut db = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&bad_target)
                .create_if_missing(true),
        )
        .await
        .unwrap();
        sqlx::query("CREATE TABLE unrelated (id INTEGER)")
            .execute(&mut db)
            .await
            .unwrap();
        let integrity: String = sqlx::query_scalar("PRAGMA quick_check")
            .fetch_one(&mut db)
            .await
            .unwrap();
        assert_eq!(integrity, "ok");
        db.close().await.unwrap();
    });
    let bad_before = fs::read(&bad_target).unwrap();
    let stale = fixture.target("z-fresh").with_extension("db.electron");
    fs::write(&stale, b"partial file left by a crash").unwrap();
    fixture.seed(&fixture.source("z-fresh"), "z-fresh");

    let platform = HeadlessPlatform::new(900, 600, 1.0);
    platform.scheduler().allow_parking();
    let app = Application::with_platform(platform).run_embedded(|_| {});
    let executor = app.update(|cx| cx.foreground_executor().clone());
    let pool = fixture.pool();
    let (shell, running) = mount(&app, pool.boot(None, ThemeMode::Light).unwrap());
    executor
        .block_test(workspace_ready(&app, &shell, "z-fresh"))
        .unwrap();
    app.update(|cx| {
        let store = &shell.read(cx).state.store;
        for id in ["a-recovered", "z-fresh"] {
            assert_eq!(store.workspaces.iter().filter(|ws| ws.id == id).count(), 1);
        }
        for id in ["b-foreign-schema", "native-trashed", "electron-trashed"] {
            assert!(!store.workspaces.iter().any(|ws| ws.id == id));
        }
    });
    assert!(!fixture.target("electron-trashed").exists());
    assert!(!fixture.target("native-trashed").exists());
    assert!(!stale.exists());
    assert_eq!(fs::read(bad_target).unwrap(), bad_before);
    running.close().unwrap();
    drop((running, pool));
    let reopened = fixture.native_store();
    let stored = reopened.load().unwrap();
    for id in ["a-recovered", "z-fresh"] {
        assert!(stored[id].contains_key(PAGE));
    }
}
