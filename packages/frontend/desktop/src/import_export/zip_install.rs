use std::sync::Arc;

use affine_client::ClientError;
use anyhow::{Context as _, Result, ensure};

use super::{
    ImportFormat, ImportedDoc, PortableDocBundle, SnapshotKind, SourceFile, compat_bs_zip_v1,
    snapshot_kind,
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

    /// Import a BlockSuite ZIP snapshot into the active workspace.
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
        let bundle = compat_bs_zip_v1::decode(bytes, now_ms)?;
        let store = &mut self.state.store;
        // The existing local media queue publishes after every document has passed the writer.
        // The durable import port can commit documents and blobs in the same transaction.
        let media_available = store.active_workspace().kind == WorkspaceKind::Local
            && (local.is_some() || !store.saves_active_workspace());
        let (first, blobs) = commit_validated_zip_import(store, bundle, media_available, now_ms)?;
        let space = &store.active_workspace().id;
        if let Some(local) = local {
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

pub(super) fn commit_validated_zip_import(
    store: &mut DesktopDocStore,
    bundle: PortableDocBundle,
    media_available: bool,
    now_ms: i64,
) -> Result<(String, StoredBlobs)> {
    ensure!(!store.is_readonly_sqlite(), "This workspace is read-only.");
    ensure!(
        media_available || bundle.blobs.is_empty(),
        "This workspace cannot store imported attachments. Import this snapshot into a local workspace in Web Desktop."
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
        .map_err(|error| ClientError::Store(format!("{error:#}")))
    }) {
        result?;
        true
    } else {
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
