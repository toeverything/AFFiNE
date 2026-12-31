//! Sampling of the local workspace that a move to the cloud copies: the shell cache, the media
//! that the shell imported, and the SQLite store of a store-backed workspace.

use crate::{
    MobileShellView,
    state::{LocalWorkspaceCopySource, StoredWorkspace},
};

/// What reads the SQLite store of a workspace: its bridge and its store host.
#[cfg(not(target_family = "wasm"))]
pub(crate) type CopyStore = (
    std::sync::Arc<std::sync::Mutex<crate::MobileWorkspaceBridge>>,
    affine_client::SqliteSyncHost,
);
#[cfg(target_family = "wasm")]
pub(crate) type CopyStore = ();

impl MobileShellView {
    /// The store of `ws_id` while the shell is connected to it. A move holds it from its start,
    /// so a switch to another workspace, which detaches this one, keeps the store readable.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn copy_store(&self, ws_id: &str) -> Option<CopyStore> {
        let connection = self.connection.as_ref()?;
        let bridge = self.workspace_bridge.as_ref()?;
        (connection.workspace_id == ws_id).then(|| (bridge.clone(), connection.host.clone()))
    }

    #[cfg(target_family = "wasm")]
    pub(crate) fn copy_store(&self, _: &str) -> Option<CopyStore> {
        None
    }

    /// Merge the shell edits of `ws_id` into the bridge of `store`, and return the store to read.
    /// A store-backed workspace without a readable store fails: its cache lacks the pages that no
    /// view opened.
    fn prepare_copy_store(
        &self,
        ws_id: &str,
        held: Option<&CopyStore>,
        now_ms: i64,
    ) -> Result<Option<CopyStore>, String> {
        let ws = self
            .state
            .workspace_store
            .iter()
            .find(|w| w.summary.id == ws_id)
            .ok_or_else(|| format!("The local workspace `{ws_id}` is not open."))?;
        let Some(store) = self.copy_store(ws_id).or_else(|| held.cloned()) else {
            if ws.store_backed {
                return Err(format!(
                    "Cannot read the storage of the workspace `{ws_id}`. The workspace stays local."
                ));
            }
            return Ok(None);
        };
        #[cfg(not(target_family = "wasm"))]
        store
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sync_from_workspace(ws, now_ms)
            .map_err(|e| e.to_string())?;
        #[cfg(target_family = "wasm")]
        let _ = now_ms;
        Ok(Some(store))
    }

    /// Sample `source` from the workspace `ws_id` and the store that `stored` read. Fails while
    /// a copied page refers to a file that neither the shell, the store, nor the session of
    /// `ws_id` can read.
    fn refresh_copy_source(
        &self,
        source: &mut LocalWorkspaceCopySource,
        ws_id: &str,
        held: Option<&CopyStore>,
        stored: Option<&StoredWorkspace>,
    ) -> Result<(), String> {
        let ws = self
            .state
            .workspace_store
            .iter()
            .find(|w| w.summary.id == ws_id)
            .ok_or_else(|| format!("The local workspace `{ws_id}` is not open."))?;
        source.refresh_from_workspace(ws, stored);
        let mut missing = source.missing_blob_refs();
        // Only the session of `ws_id` holds its imported media: the bridge of the shell when it
        // still shows that workspace, else the one that the move holds.
        #[cfg(not(target_family = "wasm"))]
        let held_bridge = held.map(|store| &store.0);
        #[cfg(target_family = "wasm")]
        let held_bridge = held.and(None);
        let bridge = self
            .workspace_bridge
            .as_ref()
            .filter(|bridge| {
                let bridge = bridge.lock().unwrap_or_else(|e| e.into_inner());
                bridge.session().space_id() == ws_id
            })
            .or(held_bridge);
        if let Some(bridge) = bridge {
            let bridge = bridge.lock().unwrap_or_else(|e| e.into_inner());
            let session = bridge.session();
            missing.retain(|key| {
                let (Some(record), Some(bytes)) =
                    (session.blob_record(key), session.blob_bytes(key))
                else {
                    return true;
                };
                let blob = affine_client::enable_cloud::SourceBlob {
                    mime: record.mime_type.clone(),
                    bytes: bytes.to_vec(),
                };
                source.blobs.insert(key.clone(), blob);
                false
            });
        }
        if missing.is_empty() {
            Ok(())
        } else {
            let keys: Vec<String> = missing.into_iter().collect();
            Err(format!(
                "Cannot read the local files {}. The workspace stays local.",
                keys.join(", ")
            ))
        }
    }
}

/// Sample every document and blob of the local workspace `ws_id` into `source`. A store-backed
/// workspace first commits its shell edits and imported media to SQLite, and then the store
/// gives the pages that no view opened. `held` is the store that the move took at its start.
/// Any read failure stops the move before it switches.
pub(crate) async fn sample_copy_source(
    view: &ui::WeakEntity<MobileShellView>,
    cx: &mut ui::AsyncApp,
    source: &mut LocalWorkspaceCopySource,
    ws_id: &str,
    held: Option<&CopyStore>,
    now_ms: i64,
) -> Result<(), String> {
    let (locale, store) = view
        .update(cx, |shell, _| {
            (
                shell.state.locale(),
                shell.prepare_copy_store(ws_id, held, now_ms),
            )
        })
        .map_err(|e| e.to_string())?;
    let store = store?;
    let stored = match store {
        Some(store) => Some(read_store(store, now_ms, locale).await?),
        None => None,
    };
    view.update(cx, |shell, _| {
        shell.refresh_copy_source(source, ws_id, held, stored.as_ref())
    })
    .map_err(|e| e.to_string())?
}

#[cfg(not(target_family = "wasm"))]
async fn read_store(
    (bridge, host): CopyStore,
    now_ms: i64,
    locale: ui_i18n::Locale,
) -> Result<StoredWorkspace, String> {
    use std::sync::{Arc, Mutex};
    let out: Arc<Mutex<Option<Result<StoredWorkspace, String>>>> = Arc::new(Mutex::new(None));
    let slot = out.clone();
    host.run_tick(bridge, move |bridge, runtime, store, _, _| {
        let read = runtime.block_on(async {
            bridge
                .commit_to_store(store, now_ms)
                .await
                .map_err(|e| e.to_string())?;
            read_stored_workspace(store.storage())
                .await
                .map_err(|e| e.to_string())
        });
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(read);
        Ok(Vec::new())
    })
    .await
    .map_err(|e| e.to_string())?;
    let read = out.lock().unwrap_or_else(|e| e.into_inner()).take();
    read.unwrap_or_else(|| {
        Err(affine_i18n::Key::CloudEnableCloudFailed
            .t(locale)
            .to_owned())
    })
}

#[cfg(target_family = "wasm")]
async fn read_store(_: CopyStore, _: i64, _: ui_i18n::Locale) -> Result<StoredWorkspace, String> {
    Ok(StoredWorkspace::default())
}

/// Every live document and every blob of a SQLite store, with their bytes.
#[cfg(not(target_family = "wasm"))]
async fn read_stored_workspace(
    storage: &affine_store::sqlite::SqliteDocStorage,
) -> affine_store::StoreResult<StoredWorkspace> {
    let deleted: std::collections::BTreeSet<String> = storage
        .list_permanently_deleted_doc_ids()
        .await?
        .into_iter()
        .collect();
    let mut stored = StoredWorkspace::default();
    for doc_id in storage.list_doc_ids().await? {
        if deleted.contains(&doc_id) {
            continue;
        }
        if let Some(doc) = storage.get_doc(&doc_id).await?
            && !doc.bin.is_empty()
            && doc.bin != [0, 0]
        {
            stored.docs.insert(doc_id, doc.bin);
        }
    }
    for listed in storage.list_blobs().await? {
        // A blob that the store lists but cannot read stays out, so a page that refers to it
        // stops the move.
        if let Some(blob) = storage.get_blob(&listed.key).await? {
            let bytes = affine_client::enable_cloud::SourceBlob {
                mime: blob.mime,
                bytes: blob.data,
            };
            stored.blobs.insert(listed.key, bytes);
        }
    }
    Ok(stored)
}
