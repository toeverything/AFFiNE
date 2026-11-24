use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use affine_desktop::{
    DesktopDocStore, DesktopShellView, register_desktop_fonts,
    sidebar::import_workspace::set_import_workspace_port,
};
use affine_store::sqlite::{DocRecord, millis_to_naive_utc};
use futures::executor::block_on;
use sqlx::{Connection as _, SqliteConnection, sqlite::SqliteConnectOptions};
use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions, point, px};
use ui_tokens::ThemeMode;

use super::disk::TempDirGuard;
use super::*;

const NOW: i64 = 1_764_400_000_000;
const WORKSPACE_NAME: &str = "Imported notes";

struct PickResult(RefCell<Result<Option<ImportedWorkspace>, ImportWorkspaceError>>);

impl ImportWorkspacePort for PickResult {
    fn import_workspace(&self, _: &'static str, _: &App) -> ImportWorkspaceFuture {
        let result = self.0.replace(Ok(None));
        Box::pin(std::future::ready(result))
    }
}

fn test_dir() -> (PathBuf, TempDirGuard) {
    let dir = std::env::temp_dir().join(format!("affine-import-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    (dir.clone(), TempDirGuard(Some(dir)))
}

fn workspace_source() -> DesktopDocStore {
    let mut source = DesktopDocStore::seed_showcase("2025-11-29");
    assert!(source.rename_workspace(WORKSPACE_NAME));
    source
}

fn write_v1_source(pool: &WorkspaceSessionPool, file: &Path) {
    let (root, _, docs) = workspace_source().export_workspace_updates().unwrap();
    let path = file.to_owned();
    pool.store.runtime_handle().block_on(async {
        let mut db = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true),
        )
        .await
        .unwrap();
        let schema_source = include_str!("../../../../../native/schema/src/v1.rs");
        let schema = schema_source
            .split_once("r#\"")
            .unwrap()
            .1
            .split_once("\"#")
            .unwrap()
            .0;
        let schema = schema.replace(" DEFAULT CURRENT_TIMESTAMP NOT NULL", "");
        sqlx::raw_sql(sqlx::AssertSqlSafe(schema))
            .execute(&mut db)
            .await
            .unwrap();
        for (id, bytes) in docs {
            let timestamp = (id != root).then(|| millis_to_naive_utc(NOW));
            sqlx::query("INSERT INTO updates (doc_id, data, timestamp) VALUES (?, ?, ?)")
                .bind((id != root).then_some(id))
                .bind(bytes)
                .bind(timestamp)
                .execute(&mut db)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO blobs (key, data, timestamp) VALUES ('media', ?, NULL)")
            .bind(b"bytes".as_slice())
            .execute(&mut db)
            .await
            .unwrap();
        db.close().await.unwrap();
    });
}

#[test]
fn workspace_import_switches_and_persists_v1_and_v2_and_rolls_back_on_failure() {
    #[derive(Debug)]
    enum Case {
        V2,
        V1,
        Cancel,
        Invalid,
        CorruptSnapshot,
        InsideDataDir,
        UnsupportedSchema(&'static str),
        IndexFailure,
    }
    for case in [
        Case::V2,
        Case::V1,
        Case::Cancel,
        Case::Invalid,
        Case::CorruptSnapshot,
        Case::InsideDataDir,
        Case::UnsupportedSchema("CREATE TABLE unexpected (id TEXT)"),
        Case::UnsupportedSchema("CREATE VIEW unexpected AS SELECT space_id FROM meta"),
        Case::UnsupportedSchema(
            "CREATE TRIGGER unexpected AFTER INSERT ON meta BEGIN SELECT 1; END",
        ),
        Case::IndexFailure,
    ] {
        let (dir, _cleanup) = test_dir();
        let data = dir.join("native");
        let pool = WorkspaceSessionPool::open(&data, &[], Rc::new(|| NOW)).unwrap();
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let boot = pool.boot(None, ThemeMode::Light).unwrap();
        let shell = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| boot.mount(cx).0)
            })
            .unwrap()
        });
        pool.save().unwrap();
        let original = app.update(|cx| {
            shell
                .read(cx)
                .unwrap()
                .state
                .store
                .active_workspace()
                .id
                .clone()
        });
        let known_before = pool.store.known_workspaces();
        let db_dir = workspace_path(&data, &original)
            .unwrap()
            .parent()
            .unwrap()
            .to_owned();
        let file = match case {
            Case::V1 => dir.join("backup.db"),
            Case::InsideDataDir => data.join("backup.affine"),
            _ => dir.join("backup.affine"),
        };
        let index = data.join("local-workspaces.json");
        let mut saved_index = None;
        match case {
            Case::Cancel => {}
            Case::V1 => write_v1_source(&pool, &file),
            Case::Invalid => fs::write(&file, b"not SQLite").unwrap(),
            _ => {
                let blobs = BTreeMap::from([("media".to_owned(), b"bytes".to_vec())]);
                let backup = workspace_source()
                    .export_workspace_backup_with_blobs(&blobs, NOW)
                    .unwrap();
                fs::write(&file, backup.bytes).unwrap();
                if let Case::UnsupportedSchema(sql) = case {
                    pool.store.runtime_handle().block_on(async {
                        let mut db = SqliteConnection::connect_with(
                            &SqliteConnectOptions::new().filename(&file),
                        )
                        .await
                        .unwrap();
                        sqlx::query(sql).execute(&mut db).await.unwrap();
                        db.close().await.unwrap();
                    });
                }
                if matches!(case, Case::CorruptSnapshot) {
                    pool.store.runtime_handle().block_on(async {
                        let db = SqliteDocStorage::open_single_file(&file).await.unwrap();
                        let root = db.get_space_id().await.unwrap().unwrap();
                        db.set_doc_snapshot(&DocRecord {
                            doc_id: root,
                            bin: vec![0xff],
                            timestamp: millis_to_naive_utc(NOW + 1_000),
                        })
                        .await
                        .unwrap();
                        db.close().await;
                    });
                }
                if matches!(case, Case::IndexFailure) {
                    saved_index = Some(fs::read(&index).unwrap());
                    fs::remove_file(&index).unwrap();
                    fs::create_dir(&index).unwrap();
                }
            }
        }
        let existing = files(&db_dir, &data);
        let before = fs::read(&file).ok();
        let outcome = if matches!(case, Case::Cancel) {
            Ok(None)
        } else {
            block_on(import_selected_file(&Rc::downgrade(&pool), file.clone()))
                .map(Some)
                .map_err(|err| {
                    err.downcast_ref::<ImportWorkspaceError>()
                        .copied()
                        .unwrap_or(ImportWorkspaceError::Failed)
                })
        };
        assert_eq!(fs::read(&file).ok(), before);
        if let Some(bytes) = saved_index {
            fs::remove_dir(&index).unwrap();
            fs::write(&index, bytes).unwrap();
        }
        let imported_id = match case {
            Case::V1 | Case::V2 => {
                let imported = outcome.as_ref().unwrap().as_ref().unwrap();
                let id = &imported.workspace.id;
                assert_ne!(id, &original);
                assert_eq!(imported.workspace.name, WORKSPACE_NAME);
                assert!(imported.docs.contains_key(id));
                assert_eq!(imported.blobs["media"].as_slice(), b"bytes");
                assert!(pool.store.known_workspaces().contains(id));
                Some(id.clone())
            }
            _ => {
                let error = match case {
                    Case::Cancel => None,
                    Case::IndexFailure => Some(ImportWorkspaceError::Failed),
                    Case::InsideDataDir => Some(ImportWorkspaceError::InvalidPath),
                    _ => Some(ImportWorkspaceError::InvalidFile),
                };
                assert_eq!(outcome.as_ref().err().copied(), error, "{case:?}");
                assert_eq!(pool.store.known_workspaces(), known_before);
                assert_eq!(files(&db_dir, &data), existing);
                None
            }
        };
        app.update(|cx| set_import_workspace_port(cx, Rc::new(PickResult(RefCell::new(outcome)))));
        let window = platform.windows().remove(0);
        let click = |id: &str| {
            window.request_frame();
            let bounds = app.update(|cx| {
                shell
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements[id].bounds
                    })
                    .unwrap()
            });
            window.simulate_click(point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.center_y()),
            ));
            platform.run_until_parked();
        };
        click("desktop.sidebar.workspace_switcher");
        click("desktop.sidebar.import_workspace");
        window.request_frame();
        let expected = imported_id.as_deref().unwrap_or(&original);
        app.update(|cx| {
            shell
                .update(cx, |view: &mut DesktopShellView, _, _| {
                    assert_eq!(view.state.store.active_workspace().id, expected, "{case:?}");
                    assert!(!view.state.sidebar.workspace_menu_open, "{case:?}");
                })
                .unwrap();
        });
        pool.close().unwrap();
        drop(app);
        drop(pool);
        let reopened = WorkspaceSessionPool::open(&data, &[], Rc::new(|| NOW)).unwrap();
        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|_| {});
        let boot = reopened.boot(None, ThemeMode::Light).unwrap();
        app.update(|cx| {
            let view = cx.new(|cx| boot.mount(cx).0);
            assert_eq!(view.read(cx).state.store.active_workspace().id, expected);
        });
    }
}

#[cfg(unix)]
#[test]
fn workspace_import_reads_a_wal_header_on_read_only_media() {
    use std::os::unix::fs::PermissionsExt as _;

    let (dir, _cleanup) = test_dir();
    let media = dir.join("media");
    fs::create_dir(&media).unwrap();
    let file = media.join("backup.affine");
    let backup = workspace_source().export_workspace_backup(NOW).unwrap();
    assert_eq!(&backup.bytes[18..20], &[2, 2]);
    fs::write(&file, backup.bytes).unwrap();
    let writable = fs::metadata(&media).unwrap().permissions();
    fs::set_permissions(&media, fs::Permissions::from_mode(0o555)).unwrap();

    let pool = WorkspaceSessionPool::open(&dir.join("native"), &[], Rc::new(|| NOW)).unwrap();
    let result = block_on(import_selected_file(&Rc::downgrade(&pool), file.clone()));
    fs::set_permissions(&media, writable).unwrap();
    let imported = result.unwrap();
    assert_eq!(imported.workspace.name, WORKSPACE_NAME);
    assert_eq!(fs::read_dir(&media).unwrap().count(), 1);
    pool.close().unwrap();
}

fn files(db_dir: &Path, data: &Path) -> std::collections::BTreeSet<PathBuf> {
    [db_dir, data]
        .into_iter()
        .flat_map(|dir| fs::read_dir(dir).unwrap())
        .map(|entry| entry.unwrap().path())
        .collect()
}

#[test]
fn import_prompt_options_sets_extension_filter_and_message() {
    let options = import_prompt_options("Load");
    assert!(options.files);
    assert!(!options.directories);
    assert!(!options.multiple);
    assert_eq!(options.prompt.as_deref(), Some("Load"));
    assert_eq!(options.message.as_deref(), Some(".affine, .db"));
    assert_eq!(options.allowed_extensions, &["affine", "db"]);
}
