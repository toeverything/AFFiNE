use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};

use super::{
    ImportFormat, ImportedDoc, PortableDocBundle, SnapshotKind, SourceFile, bundle,
    compat_bs_zip_v1, compat_notion_import, image_mime, mini_zip, snapshot_kind,
};
use crate::{
    DesktopDocStore, DesktopShellView, WorkspaceKind,
    workbench::{LocalWorkspaces, StoredBlobs},
};

impl DesktopShellView {
    pub(crate) fn install_import(
        &mut self,
        format: ImportFormat,
        file: SourceFile,
        now_ms: i64,
        local: Option<&LocalWorkspaces>,
    ) -> Result<String> {
        if format == ImportFormat::Snapshot {
            return self.import_document_snapshot(&file.bytes, now_ms, local);
        }
        self.check_import_workspace()?;
        ImportedDoc::read(format, file, now_ms)?.install(&mut self.state.store, now_ms)
    }

    /// Import a ZIP into the active workspace: BlockSuite snapshots, a Notion export, or
    /// Markdown files with the `assets/*` files that they link.
    pub fn import_document_snapshot(
        &mut self,
        bytes: &[u8],
        now_ms: i64,
        local: Option<&LocalWorkspaces>,
    ) -> Result<String> {
        let ids = self.import_document_snapshot_all(bytes, now_ms, local)?;
        ids.into_iter()
            .next()
            .context("The ZIP contains no document snapshots.")
    }

    /// Import a ZIP into the active workspace and return every created document ID in import
    /// order.
    pub(crate) fn import_document_snapshot_all(
        &mut self,
        bytes: &[u8],
        now_ms: i64,
        local: Option<&LocalWorkspaces>,
    ) -> Result<Vec<String>> {
        self.check_import_workspace()?;
        match snapshot_kind(bytes) {
            SnapshotKind::WorkspaceDb => {
                anyhow::bail!("Open this AFFiNE workspace database from the workspace picker.")
            }
            SnapshotKind::Unsupported => anyhow::bail!("Select a BlockSuite ZIP snapshot."),
            SnapshotKind::Zip => {}
        }
        let entries: Vec<_> = mini_zip::read(bytes)?
            .into_iter()
            .map(|(path, bytes)| (path.to_owned(), bytes))
            .collect();
        let package = if entries
            .iter()
            .any(|(path, _)| path.ends_with(".snapshot.json"))
        {
            compat_bs_zip_v1::decode_entries(entries, now_ms)?
        } else if compat_notion_import::detect(&entries) {
            compat_notion_import::decode(entries, now_ms)?
        } else {
            bundle::decode_markdown_zip(entries, now_ms)?
        };
        let store = &mut self.state.store;
        // The local media queue publishes after every document has passed the writer. A cloud
        // workspace queues the uploads in the session write that commits the documents.
        let media = match store.active_workspace().kind {
            WorkspaceKind::Cloud => MediaTarget::Cloud,
            WorkspaceKind::Local if local.is_some() || !store.saves_active_workspace() => {
                MediaTarget::Local
            }
            _ => MediaTarget::Rejected,
        };
        let (ids, blobs) = commit_validated_zip_import_all(store, package, media, now_ms)?;
        let space = &store.active_workspace().id;
        if let Some(local) = local.filter(|_| media == MediaTarget::Local) {
            for (key, bytes) in &blobs {
                local.record_blob(space, key.clone(), bytes.clone());
            }
        }
        self.editor_host.seed_workspace_blobs(space, &blobs);
        Ok(ids)
    }

    pub(crate) fn check_import_workspace(&self) -> Result<()> {
        let store = &self.state.store;
        ensure!(!store.is_readonly_sqlite(), "This workspace is read-only.");
        let workspace = store.active_workspace();
        if workspace.kind == WorkspaceKind::Cloud {
            let binding = self
                .cloud
                .active_cloud_binding(&workspace.id)
                .context("Open the connected cloud workspace before importing.")?;
            ensure!(
                store.saves_active_workspace()
                    && self
                        .cloud
                        .mounted_keys
                        .get(&(binding.scope.clone(), binding.remote_id.clone()))
                        == Some(&workspace.id),
                "Open the connected cloud workspace before importing."
            );
            ensure!(
                !self
                    .cloud
                    .is_workspace_write_fenced(&binding.scope, &binding.remote_id)
                    && !self.is_cloud_workspace_readonly(),
                "This cloud workspace is read-only."
            );
        }
        Ok(())
    }
}

/// Where the blobs of an imported ZIP go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MediaTarget {
    /// The workspace cannot store blobs, so a ZIP with blobs is refused.
    Rejected,
    /// The caller records the returned blobs in its local store.
    Local,
    /// The bound session queues each blob for upload in the same write as the documents.
    Cloud,
}

#[cfg(test)]
pub(super) fn commit_validated_zip_import(
    store: &mut DesktopDocStore,
    bundle: PortableDocBundle,
    media: MediaTarget,
    now_ms: i64,
) -> Result<(String, StoredBlobs)> {
    let (ids, blobs) = commit_validated_zip_import_all(store, bundle, media, now_ms)?;
    let first = ids
        .into_iter()
        .next()
        .context("The ZIP contains no document snapshots.")?;
    Ok((first, blobs))
}

fn commit_validated_zip_import_all(
    store: &mut DesktopDocStore,
    bundle: PortableDocBundle,
    media: MediaTarget,
    now_ms: i64,
) -> Result<(Vec<String>, StoredBlobs)> {
    ensure!(!store.is_readonly_sqlite(), "This workspace is read-only.");
    let PortableDocBundle { docs, blobs } = bundle;
    ensure!(
        media != MediaTarget::Rejected || blobs.is_empty(),
        "This workspace cannot store imported attachments. Import this snapshot into a local workspace in Web Desktop."
    );
    // Check every upload before the first write, so that queueing cannot fail after it.
    ensure!(
        media != MediaTarget::Cloud
            || blobs.iter().all(|(key, blob)| {
                !blob.bytes.is_empty() && affine_store::blob::matches_blob_sha256(key, &blob.bytes)
            }),
        "The ZIP contains an empty attachment or one whose key does not match its content."
    );
    let docs = docs
        .into_iter()
        .map(|mut doc| {
            ensure!(
                store.get_doc(&doc.id).is_none(),
                "The document ID is already in use."
            );
            let create_date_ms = doc.create_date_ms;
            let tags = std::mem::take(&mut doc.tags);
            let mut prepared = ImportedDoc::from_portable(doc).prepare(now_ms)?;
            prepared.created_at_ms = create_date_ms;
            prepared.meta.tags = tags;
            Ok(prepared)
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(!docs.is_empty(), "The ZIP contains no document snapshots.");
    let blobs: StoredBlobs = affine_client::collect_btree_map(
        blobs
            .into_iter()
            .map(|(key, blob)| (key, Arc::new(blob.bytes))),
    );
    let bound = if let Some(result) = store.with_session_mirroring(now_ms, |session| {
        super::PreparedDoc::save_batch(&docs, session, now_ms)?;
        if media == MediaTarget::Cloud {
            for (key, bytes) in &blobs {
                let mime = image_mime::sniff(bytes).unwrap_or("application/octet-stream");
                session.queue_shared_blob_upload(key, Arc::clone(bytes), mime, now_ms)?;
            }
        }
        Ok(())
    }) {
        let (_, mirrors) = result?;
        let ids: Vec<&str> = docs.iter().map(|doc| doc.meta.id.as_str()).collect();
        store.apply_directory_mirrors_for_created_pages(&ids, mirrors, now_ms);
        true
    } else {
        ensure!(
            media != MediaTarget::Cloud || blobs.is_empty(),
            "Open the connected cloud workspace before importing."
        );
        false
    };
    let mut ids = Vec::with_capacity(docs.len());
    for doc in docs {
        ids.push(doc.publish(store, bound)?);
    }
    Ok((ids, blobs))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_store::blob::compute_blob_key;
    use serde_json::json;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, StoredWorkspaces, doc_store::SessionWriter};

    const TODAY: &str = "2026-12-07";
    const TIME: i64 = 1_765_000_000_000;

    fn snapshot_zip_with_asset(asset_id: &str, bytes: &[u8]) -> Result<Vec<u8>> {
        let snapshot = json!({
            "type": "page",
            "meta": {
                "id": "page-src",
                "title": "Attachment",
                "createDate": TIME,
                "tags": []
            },
            "blocks": {
                "type": "block",
                "id": "page-src",
                "flavour": "affine:page",
                "props": {
                    "title": {
                        "$blocksuite:internal:text$": true,
                        "delta": [{"insert": "Attachment"}]
                    }
                },
                "children": [{
                    "type": "block",
                    "id": "note-1",
                    "flavour": "affine:note",
                    "props": {},
                    "children": [{
                        "type": "block",
                        "id": "att-1",
                        "flavour": "affine:attachment",
                        "props": {
                            "name": "payload.bin",
                            "size": bytes.len(),
                            "type": "application/octet-stream",
                            "sourceId": asset_id
                        },
                        "children": []
                    }]
                }]
            }
        });
        mini_zip::write(vec![
            (
                "page-src.snapshot.json".into(),
                serde_json::to_vec(&snapshot)?,
            ),
            (format!("assets/{asset_id}.bin"), bytes.to_vec()),
        ])
    }

    #[test]
    fn cloud_zip_import_shares_arc_with_session_and_deduplicates_duplicate_key_uploads()
    -> Result<()> {
        let (mut state, mut sessions) =
            DesktopAppState::open_local(&StoredWorkspaces::new(), ThemeMode::Light, TODAY, TIME)?;
        let workspace = state.store.active_workspace().id.clone();
        let idx = sessions
            .iter()
            .position(|(id, _)| id == &workspace)
            .context("workspace session")?;
        let (_, mut session) = sessions.swap_remove(idx);
        let _ = session.drain_persist_updates();
        let session = Arc::new(Mutex::new(session));
        state.store.bind_writer(SessionWriter::new(
            &workspace,
            session.clone(),
            Arc::default(),
            TIME,
        ));

        let payload: Vec<u8> = (0..64 * 1024usize)
            .map(|i| (i.wrapping_mul(31) ^ (i >> 7)) as u8)
            .collect();
        let key = compute_blob_key(&payload);
        let zip = snapshot_zip_with_asset("asset-1", &payload)?;
        let entries: Vec<_> = mini_zip::read(&zip)?
            .into_iter()
            .map(|(p, b)| (p.to_owned(), b))
            .collect();
        let bundle = compat_bs_zip_v1::decode_entries(entries, TIME)?;
        let (first_doc, first_blobs) =
            commit_validated_zip_import(&mut state.store, bundle, MediaTarget::Cloud, TIME)?;

        let first_arc = first_blobs.get(&key).context("first blob")?.clone();
        {
            let guard = session.lock().expect("session lock");
            let session_arc = guard.blob_shared_bytes(&key).context("session arc")?;
            assert!(Arc::ptr_eq(&first_arc, &session_arc));
            assert_eq!(
                guard.unpersisted_blob_keys().collect::<Vec<_>>(),
                [key.as_str()]
            );
        }

        // Importing the same attachment key again must keep the original Arc and single upload key.
        let entries_dup: Vec<_> = mini_zip::read(&zip)?
            .into_iter()
            .map(|(p, b)| (p.to_owned(), b))
            .collect();
        let bundle_dup = compat_bs_zip_v1::decode_entries(entries_dup, TIME + 1)?;
        let (second_doc, _) = commit_validated_zip_import(
            &mut state.store,
            bundle_dup,
            MediaTarget::Cloud,
            TIME + 1,
        )?;
        assert_ne!(first_doc, second_doc);

        let guard = session.lock().expect("session lock");
        let session_arc_after = guard
            .blob_shared_bytes(&key)
            .context("session arc after dup")?;
        assert!(Arc::ptr_eq(&first_arc, &session_arc_after));
        assert_eq!(
            guard.unpersisted_blob_keys().collect::<Vec<_>>(),
            [key.as_str()]
        );
        Ok(())
    }

    #[test]
    fn cloud_zip_import_accepts_padded_and_unpadded_blob_keys() -> Result<()> {
        let payload = b"snapshot asset".to_vec();
        let padded = compute_blob_key(&payload);
        assert_eq!(padded.len(), 44);
        let unpadded = padded.trim_end_matches('=').to_owned();
        for (asset_id, bundle_key) in [
            (padded.as_str(), padded.as_str()),
            (unpadded.as_str(), padded.as_str()),
            (padded.as_str(), unpadded.as_str()),
        ] {
            let (mut state, mut sessions) = DesktopAppState::open_local(
                &StoredWorkspaces::new(),
                ThemeMode::Light,
                TODAY,
                TIME,
            )?;
            let workspace = state.store.active_workspace().id.clone();
            let (_, session) = sessions.swap_remove(
                sessions
                    .iter()
                    .position(|(id, _)| id == &workspace)
                    .context("workspace session")?,
            );
            let session = Arc::new(Mutex::new(session));
            state.store.bind_writer(SessionWriter::new(
                &workspace,
                session.clone(),
                Arc::default(),
                TIME,
            ));
            let zip = snapshot_zip_with_asset(asset_id, &payload)?;
            let entries: Vec<_> = mini_zip::read(&zip)?
                .into_iter()
                .map(|(p, b)| (p.to_owned(), b))
                .collect();
            let mut bundle = compat_bs_zip_v1::decode_entries(entries, TIME)?;
            let blob = bundle.blobs.remove(&padded).context("decoded blob")?;
            bundle.blobs.insert(bundle_key.to_owned(), blob);
            commit_validated_zip_import(&mut state.store, bundle, MediaTarget::Cloud, TIME)?;
            let guard = session.lock().expect("session lock");
            assert_eq!(
                guard.unpersisted_blob_keys().collect::<Vec<_>>(),
                [bundle_key],
                "{asset_id}"
            );
        }
        Ok(())
    }
}
