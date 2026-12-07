use std::sync::Arc;

use affine_client::ClientError;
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
        let (first, blobs) = commit_validated_zip_import(store, package, media, now_ms)?;
        let space = &store.active_workspace().id;
        if let Some(local) = local.filter(|_| media == MediaTarget::Local) {
            for (key, bytes) in &blobs {
                local.record_blob(space, key.clone(), bytes.clone());
            }
        }
        self.editor_host.seed_workspace_blobs(space, &blobs);
        Ok(first)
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
                    .is_workspace_write_fenced(&binding.scope, &binding.remote_id),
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

pub(super) fn commit_validated_zip_import(
    store: &mut DesktopDocStore,
    bundle: PortableDocBundle,
    media: MediaTarget,
    now_ms: i64,
) -> Result<(String, StoredBlobs)> {
    ensure!(!store.is_readonly_sqlite(), "This workspace is read-only.");
    ensure!(
        media != MediaTarget::Rejected || bundle.blobs.is_empty(),
        "This workspace cannot store imported attachments. Import this snapshot into a local workspace in Web Desktop."
    );
    // Check every upload before the first write, so that queueing cannot fail after it.
    ensure!(
        media != MediaTarget::Cloud
            || bundle.blobs.iter().all(|(key, blob)| {
                !blob.bytes.is_empty() && affine_store::blob::compute_blob_key(&blob.bytes) == *key
            }),
        "The ZIP contains an empty attachment or one whose key does not match its content."
    );
    let docs = bundle
        .docs
        .into_iter()
        .map(|doc| {
            ensure!(
                store.get_doc(&doc.id).is_none(),
                "The document ID is already in use."
            );
            let mut page =
                blocksuite_playground_doc::session::PageDocSession::new(doc.id, doc.client)?;
            page.apply_remote_update_v1(&doc.update_v1)?;
            let mut prepared = ImportedDoc {
                page,
                mode: doc.mode,
            }
            .prepare(now_ms)?;
            prepared.created_at_ms = doc.create_date_ms;
            prepared.meta.tags = doc.tags;
            Ok(prepared)
        })
        .collect::<Result<Vec<_>>>()?;
    let first = docs
        .first()
        .context("The ZIP contains no document snapshots.")?
        .meta
        .id
        .clone();
    let bound = if let Some(result) = store.with_session(now_ms, |session| {
        for doc in &docs {
            let root = session.directory().lock_directory();
            let existing = root
                .db()
                .root()
                .get_page(&doc.meta.id)
                .map_err(|error| ClientError::Store(error.to_string()))?;
            if existing.is_some() {
                return Err(ClientError::Store(
                    "The document ID is already in use.".into(),
                ));
            }
        }
        super::portable::apply_batch(
            session,
            &docs,
            |session, doc| doc.save(session, now_ms).map_err(Into::into),
            |session, doc| {
                session
                    .delete_document_permanently(&doc.meta.id, now_ms)
                    .map(|_| ())
                    .map_err(Into::into)
            },
        )
        .map_err(|error| ClientError::Store(format!("{error:#}")))?;
        if media == MediaTarget::Cloud {
            for (key, blob) in &bundle.blobs {
                let mime = image_mime::sniff(&blob.bytes).unwrap_or("application/octet-stream");
                session.queue_blob_upload(key, blob.bytes.clone(), mime, now_ms)?;
            }
        }
        Ok(())
    }) {
        result?;
        true
    } else {
        ensure!(
            media != MediaTarget::Cloud || bundle.blobs.is_empty(),
            "Open the connected cloud workspace before importing."
        );
        false
    };
    for doc in docs {
        doc.publish(store, bound)?;
    }
    let blobs = bundle
        .blobs
        .into_iter()
        .map(|(key, blob)| (key, Arc::new(blob.bytes)))
        .collect();
    Ok((first, blobs))
}
