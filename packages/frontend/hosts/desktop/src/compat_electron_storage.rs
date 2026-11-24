// compat(client-0275): electron-storage-migration
//! Copy Electron workspaces on the SQLite runtime and publish them on the owner thread.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use affine_desktop::{DesktopAppState, StoredDocs};
use affine_store::{StoreError, sqlite::SqliteDocStorage};
use anyhow::{Context as _, Result, ensure};
use futures::{SinkExt as _, channel::mpsc};
use ui_tokens::ThemeMode;

use crate::local_host::{SqliteLocalStore, read_docs, workspace_path, workspace_registry};

/// The data directory names of the Electron release channels.
const RELEASES: [&str; 3] = ["AFFiNE", "AFFiNE-beta", "AFFiNE-canary"];
pub(crate) const IMPORTED_NAME: &str = "Imported workspace";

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

pub(crate) struct Import {
    pub id: String,
    pub docs: StoredDocs,
    pub blobs: BTreeMap<String, Arc<Vec<u8>>>,
    target: PathBuf,
    snapshot: Option<Snapshot>,
}

pub(crate) async fn prepare_all(
    data_dir: PathBuf,
    electron_dirs: Vec<PathBuf>,
    mut known: BTreeSet<String>,
    now_ms: i64,
    mut output: mpsc::Sender<Result<Import>>,
) {
    let mut pending: Vec<_> = electron_dirs
        .iter()
        .flat_map(|dir| listed_workspaces(dir))
        .collect();
    while !pending.is_empty() && !output.is_closed() {
        let mut busy = Vec::new();
        for (id, source) in pending.drain(..) {
            if known.contains(&id) {
                continue;
            }
            let import = prepare(&data_dir, &id, &source, now_ms).await;
            if import.as_ref().is_err_and(is_busy) {
                busy.push((id, source));
                continue;
            }
            if import.is_ok() {
                known.insert(id.clone());
            }
            if output
                .send(import.with_context(|| format!("import Electron workspace `{id}`")))
                .await
                .is_err()
            {
                return;
            }
        }
        if !busy.is_empty() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        pending = busy;
    }
}

fn is_busy(error: &anyhow::Error) -> bool {
    let Some(StoreError::Sqlx(error)) = error.downcast_ref::<StoreError>() else {
        return false;
    };
    error
        .as_database_error()
        .and_then(|error| error.code())
        .and_then(|code| code.parse::<u32>().ok())
        .is_some_and(|code| matches!(code & 0xff, 5 | 6))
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

async fn prepare(data_dir: &Path, id: &str, source: &Path, now_ms: i64) -> Result<Import> {
    let target = workspace_path(data_dir, id)?;
    let temp = target.with_extension("db.electron");
    remove_snapshot(&temp)?;
    let snapshot = match target.symlink_metadata() {
        Ok(metadata) => {
            ensure!(
                metadata.is_file(),
                "the target is not a file: {}",
                target.display()
            );
            None
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let snapshot = Snapshot(temp);
            let source = SqliteDocStorage::open_read_only(source.to_string_lossy());
            let copied = source.vacuum_into(&snapshot.0.to_string_lossy()).await;
            source.close().await;
            copied?;
            Some(snapshot)
        }
        Err(error) => return Err(error.into()),
    };
    let path = snapshot.as_ref().map_or(&target, |snapshot| &snapshot.0);
    let storage = match &snapshot {
        Some(_) => SqliteDocStorage::open_backup_immutable(path.to_string_lossy())?,
        None => SqliteDocStorage::open_read_only(path.to_string_lossy()),
    };
    let read = async {
        let docs = read_docs(&storage, id).await?;
        let mut blobs = BTreeMap::new();
        for listed in storage.list_blobs().await? {
            if let Some(blob) = storage.get_blob(&listed.key).await? {
                blobs.insert(blob.key, Arc::new(blob.data));
            }
        }
        Ok::<_, anyhow::Error>((docs, blobs))
    }
    .await;
    storage.close().await;
    let (docs, blobs) = read.with_context(|| format!("read {}", path.display()))?;
    let mut stored = workspace_registry(id, IMPORTED_NAME)?;
    stored.insert(id.to_owned(), docs);
    DesktopAppState::open_local(
        &stored,
        ThemeMode::Light,
        &crate::launch::local_date(now_ms),
        now_ms,
    )?;
    let docs = stored.remove(id).context("read the imported documents")?;
    if let Some(snapshot) = &snapshot {
        fs::OpenOptions::new()
            .write(true)
            .open(&snapshot.0)?
            .sync_all()?;
    }
    Ok(Import {
        id: id.to_owned(),
        docs,
        blobs,
        target,
        snapshot,
    })
}

impl Import {
    pub(crate) fn publish(&self, store: &SqliteLocalStore) -> Result<bool> {
        if store.allows(&self.id) || store.is_deleted(&self.id) {
            return Ok(false);
        }
        if let Some(snapshot) = &self.snapshot {
            // Publish the complete file without replacing a workspace created in the meantime.
            fs::hard_link(&snapshot.0, &self.target)?;
        }
        store.register_import(&self.id, IMPORTED_NAME)?;
        Ok(true)
    }
}

struct Snapshot(PathBuf);

impl Drop for Snapshot {
    fn drop(&mut self) {
        if let Err(error) = remove_snapshot(&self.0) {
            eprintln!("AFFiNE could not remove {}: {error}", self.0.display());
        }
    }
}

fn remove_snapshot(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
