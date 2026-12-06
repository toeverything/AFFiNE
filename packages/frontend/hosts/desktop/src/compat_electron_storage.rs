// compat(client-0275): electron-storage-migration
//! Local workspaces of the Electron app, copied once into the native store.
//!
//! The Electron app keeps each local workspace in `<electron>/workspaces/local/<id>/storage.db`.
//! It moves a deleted workspace to `<electron>/deleted-workspaces/<id>`, so its list of local
//! workspaces is the directories under `workspaces/local` without a copy there.
//!
//! The native store takes each listed workspace that it does not allow and that the user did
//! not delete in the native app. `VACUUM INTO` on a read-only connection writes one consistent
//! copy, which includes the WAL frames that the Electron app did not move into its database
//! file. The copy never writes to the Electron files. The copy goes to a temporary file and
//! moves into place complete, and the index registers it after that. A complete copy that a
//! crash or a failed index write left unregistered is registered at the next start. A deleted
//! workspace keeps a tombstone in the index, so the native store never takes it again.

use std::{
    fs,
    path::{Path, PathBuf},
};

use affine_store::sqlite::{SqliteDocStorage, resolve_workspace_db_path};
use anyhow::{Context as _, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use crate::local_host::SqliteLocalStore;

/// The data directory names of the Electron release channels.
const RELEASES: [&str; 3] = ["AFFiNE", "AFFiNE-beta", "AFFiNE-canary"];
/// The registry document of the desktop shell: a JSON list of `{ id, name, cloud }`.
const REGISTRY_DOC: &str = "workspaces";
const IMPORTED_NAME: &str = "Imported workspace";

/// The data directories of the Electron releases: in `~/Library/Application Support` on
/// macOS, else in `$XDG_CONFIG_HOME` or `~/.config`.
pub fn electron_data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let app_data = if cfg!(target_os = "macos") {
        home.map(|home| home.join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".config")))
    };
    app_data.map_or_else(Vec::new, |dir| {
        RELEASES.iter().map(|name| dir.join(name)).collect()
    })
}

/// Copy each local workspace of `electron_dirs` that `store` does not allow and that the user
/// did not delete, then allowlist and register it. Returns the ID of each copied workspace, or why the copy failed.
pub fn adopt(store: &SqliteLocalStore, electron_dirs: &[PathBuf]) -> Vec<Result<String>> {
    electron_dirs
        .iter()
        .flat_map(|dir| listed_workspaces(dir))
        .filter_map(|(id, source)| {
            if store.allows(&id) || store.is_deleted(&id) {
                return None;
            }
            let target =
                match resolve_workspace_db_path(store.data_dir(), "workspace", "local", &id) {
                    Ok(target) => target,
                    Err(error) => return Some(Err(error.into())),
                };
            let copied = match target.exists() {
                true => Ok(()),
                false => copy(store, &source, &target),
            };
            let copied = copied.and_then(|()| register(store, &id));
            Some(
                copied
                    .map(|()| id.clone())
                    .with_context(|| format!("copy the Electron workspace {}", source.display())),
            )
        })
        .collect()
}

/// The local workspaces that the Electron app lists, by ID.
fn listed_workspaces(electron: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(electron.join("workspaces/local")) else {
        return Vec::new();
    };
    let deleted = electron.join("deleted-workspaces");
    let mut listed: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().into_string().ok()?;
            let db = entry.path().join("storage.db");
            (db.is_file() && !deleted.join(&id).exists()).then_some((id, db))
        })
        .collect();
    listed.sort();
    listed
}

fn copy(store: &SqliteLocalStore, source: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = target.with_extension("db.electron");
    match fs::remove_file(&temp) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let source = source.to_string_lossy().into_owned();
    let temp_path = temp.to_string_lossy().into_owned();
    store.block_on(async {
        // The lazy pool needs the runtime of the store.
        let source = SqliteDocStorage::open_read_only(source);
        let copied = source.vacuum_into(&temp_path).await;
        source.close().await;
        copied
    })?;
    fs::rename(&temp, target)?;
    Ok(())
}

/// Allowlist `id` and add it to the workspace registry of the shell.
fn register(store: &SqliteLocalStore, id: &str) -> Result<()> {
    let mut failed = None;
    store.edit_index(|index| {
        if !index.workspaces.iter().any(|known| known == id) {
            index.workspaces.push(id.to_owned());
        }
        let mut entries: Vec<Value> = index
            .registry
            .get(REGISTRY_DOC)
            .and_then(|bytes| STANDARD.decode(bytes).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if !entries.iter().any(|entry| entry["id"] == id) {
            entries.push(json!({ "id": id, "name": IMPORTED_NAME, "cloud": false }));
        }
        match serde_json::to_vec(&entries) {
            Ok(bytes) => {
                index
                    .registry
                    .insert(REGISTRY_DOC.to_owned(), STANDARD.encode(bytes));
            }
            Err(error) => failed = Some(error),
        }
    })?;
    failed.map_or(Ok(()), |error| Err(error.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_host::HostClock;
    use affine_desktop::LOCAL_REGISTRY_WORKSPACE_ID;
    use sqlx::{Connection as _, SqliteConnection};
    use std::rc::Rc;

    const NOW_MS: i64 = 1_764_400_000_000;

    fn clock() -> HostClock {
        Rc::new(|| NOW_MS)
    }

    fn page(id: &str) -> Vec<u8> {
        blocksuite_playground_doc::session::PageDocSession::new(id, 7)
            .and_then(|doc| doc.encode_update_v1())
            .unwrap()
    }

    #[test]
    fn copies_listed_workspaces_with_unmoved_wal_frames_and_never_writes_electron_files() {
        let root = std::env::temp_dir().join(format!("affine-electron-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let electron = root.join("AFFiNE");
        let native = root.join("native");
        let store = SqliteLocalStore::open(&native, clock()).unwrap();
        let db = |id: &str| electron.join(format!("workspaces/local/{id}/storage.db"));
        for id in ["listed", "trashed"] {
            fs::create_dir_all(db(id).parent().unwrap()).unwrap();
        }
        fs::create_dir_all(electron.join("deleted-workspaces/trashed")).unwrap();
        // A reader keeps the WAL frames of the second write out of the database file, as a
        // running Electron app or a crash does.
        let (reader, writer) = store.block_on(async {
            let writer = SqliteDocStorage::new(db("listed").to_string_lossy());
            writer.connect().await.unwrap();
            writer
                .push_update("before", page("before"), NOW_MS)
                .await
                .unwrap();
            writer.checkpoint().await.unwrap();
            let url = format!("sqlite://{}", db("listed").display());
            let mut reader = SqliteConnection::connect(&url).await.unwrap();
            sqlx::query("BEGIN").execute(&mut reader).await.unwrap();
            sqlx::query("SELECT count(*) FROM sqlite_schema")
                .fetch_one(&mut reader)
                .await
                .unwrap();
            writer
                .push_update("after", page("after"), NOW_MS)
                .await
                .unwrap();
            let trashed = SqliteDocStorage::new(db("trashed").to_string_lossy());
            trashed.connect().await.unwrap();
            trashed.close().await;
            (reader, writer)
        });
        let wal = db("listed").with_extension("db-wal");
        assert!(fs::metadata(&wal).unwrap().len() > 0);
        let files = || [fs::read(db("listed")).unwrap(), fs::read(&wal).unwrap()];
        let before = files();

        let adopted: Vec<_> = adopt(&store, &[electron.clone(), root.join("missing")])
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(adopted, ["listed"]);
        assert_eq!(files(), before, "the copy wrote to the Electron database");
        assert!(adopt(&store, std::slice::from_ref(&electron)).is_empty());
        let stored = store.load().unwrap();
        let docs: Vec<_> = stored["listed"].keys().map(String::as_str).collect();
        assert_eq!(docs, ["after", "before"]);
        let registry = &stored[LOCAL_REGISTRY_WORKSPACE_ID][REGISTRY_DOC][0];
        let entries: Vec<Value> = serde_json::from_slice(registry).unwrap();
        assert_eq!(
            entries,
            [json!({ "id": "listed", "name": IMPORTED_NAME, "cloud": false })]
        );
        store.block_on(async {
            reader.close().await.unwrap();
            writer.close().await;
        });
        // A workspace that the user deleted in the native app does not come back at the next
        // start.
        affine_desktop::LocalDocStore::clear_workspace_blobs(&store, "listed");
        store.close().unwrap();
        drop(store);
        let reopened = SqliteLocalStore::open(&native, clock()).unwrap();
        assert!(adopt(&reopened, std::slice::from_ref(&electron)).is_empty());
        assert!(!reopened.load().unwrap().contains_key("listed"));
        reopened.close().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_copy_that_a_failed_index_write_left_unregistered_registers_at_the_next_start() {
        let root =
            std::env::temp_dir().join(format!("affine-electron-retry-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let electron = root.join("AFFiNE");
        let native = root.join("native");
        let source = electron.join("workspaces/local/listed/storage.db");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(&native).unwrap();
        let store = SqliteLocalStore::open(&native, clock()).unwrap();
        store.block_on(async {
            let db = SqliteDocStorage::new(source.to_string_lossy());
            db.connect().await.unwrap();
            db.push_update("my-page", page("my-page"), NOW_MS)
                .await
                .unwrap();
            db.checkpoint().await.unwrap();
            db.close().await;
        });
        let original = fs::read(&source).unwrap();
        // A directory where the index goes fails the index write after the copy.
        let blocked = native.join("local-workspaces.json.tmp");
        fs::create_dir(&blocked).unwrap();
        let electron_dirs = std::slice::from_ref(&electron);
        assert!(adopt(&store, electron_dirs).iter().all(Result::is_err));
        assert!(store.close().is_err());
        drop(store);
        fs::remove_dir(&blocked).unwrap();

        let reopened = SqliteLocalStore::open(&native, clock()).unwrap();
        let retried: Vec<_> = adopt(&reopened, electron_dirs)
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(retried, ["listed"]);
        assert!(reopened.load().unwrap()["listed"].contains_key("my-page"));
        assert_eq!(fs::read(&source).unwrap(), original);
        reopened.close().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
