use std::sync::Arc;

use affine_store::{AccountScope, PushIntent, StoreError, workspace_db::PendingDocUpdate};
use blocksuite_playground_doc::{
    DocError,
    crdt_v1::{revert_crdt_update_v1, validate_crdt_own_diff_v1, validate_crdt_snapshot_v1},
    session::PageDocSession,
};
use thiserror::Error;

use crate::{
    ClientError, EditorDocId, WorkspaceSession,
    remote::{DocHistoryEntry, DocHistoryPort, DocHistorySnapshot, RemoteResult},
    session::rotate_page_client_if_required,
};

#[derive(Debug, Error)]
pub enum HistoryRevertError {
    #[error("Invalid history snapshot")]
    InvalidSnapshot(#[source] DocError),
    #[error("The snapshot timestamp differs from the archive request")]
    VersionMismatch,
    #[error("The document changed before recovery")]
    ConcurrentModification,
    #[error("The active account or authentication generation changed")]
    AuthChanged,
    #[error("Cannot read the live document")]
    LiveDocument(#[source] DocError),
    #[error("Cannot generate a recovery update")]
    Compensation(#[source] DocError),
    #[error("Cannot queue the recovery update")]
    LocalCommit(#[source] ClientError),
    #[error("The recovery update is queued. Reload the live document")]
    QueuedRecovery(#[source] ClientError),
}

#[derive(Debug, PartialEq, Eq)]
pub struct HistoryRevertBaseline {
    sv_v1: Vec<u8>,
    // At its own clocks, y-octo writes zero new structs and its canonical delete set.
    normalized_delete_set_v1: Vec<u8>,
    scope: AccountScope,
    auth_generation: u64,
}

#[derive(Debug)]
pub struct HistoryArchiveRequest {
    workspace_id: String,
    doc_id: String,
    entry: DocHistoryEntry,
}

impl HistoryArchiveRequest {
    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn doc_id(&self) -> &str {
        &self.doc_id
    }

    pub fn entry(&self) -> &DocHistoryEntry {
        &self.entry
    }
}

pub struct PreparedHistoryRevert {
    baseline: HistoryRevertBaseline,
    archive: HistoryArchiveRequest,
    target_v1: Vec<u8>,
}

/// Check the target snapshot and capture the baseline before the caller archives the live state.
/// Use the history entry and snapshot fetched for this live page and workspace.
pub fn prepare_revert(
    live: &PageDocSession,
    scope: &AccountScope,
    auth_generation: u64,
    workspace_id: &str,
    entry: &DocHistoryEntry,
    snapshot: DocHistorySnapshot,
) -> Result<PreparedHistoryRevert, HistoryRevertError> {
    if snapshot.timestamp_ms != entry.timestamp_ms {
        return Err(HistoryRevertError::VersionMismatch);
    }
    validate_crdt_snapshot_v1(&snapshot.update_v1).map_err(HistoryRevertError::InvalidSnapshot)?;
    let sv_v1 = live
        .encode_state_vector_v1()
        .map_err(HistoryRevertError::LiveDocument)?;
    let normalized_delete_set_v1 = live
        .encode_diff_v1(&sv_v1)
        .map_err(HistoryRevertError::LiveDocument)?;
    validate_crdt_own_diff_v1(&sv_v1, &normalized_delete_set_v1)
        .map_err(HistoryRevertError::LiveDocument)?;
    Ok(PreparedHistoryRevert {
        baseline: HistoryRevertBaseline {
            sv_v1,
            normalized_delete_set_v1,
            scope: scope.clone(),
            auth_generation,
        },
        archive: HistoryArchiveRequest {
            workspace_id: workspace_id.into(),
            doc_id: live.guid().into(),
            entry: entry.clone(),
        },
        target_v1: snapshot.update_v1,
    })
}

impl PreparedHistoryRevert {
    pub fn archive_request(&self) -> &HistoryArchiveRequest {
        &self.archive
    }

    pub async fn archive_before_recover(
        self,
        port: &mut impl DocHistoryPort,
    ) -> RemoteResult<ArchivedHistoryRevert> {
        port.archive_before_recover(
            &self.baseline.scope,
            self.archive.workspace_id(),
            self.archive.doc_id(),
            self.archive.entry(),
        )
        .await?;
        Ok(ArchivedHistoryRevert(self))
    }
}

/// A prepared recovery with a successful remote archive.
pub struct ArchivedHistoryRevert(PreparedHistoryRevert);

impl ArchivedHistoryRevert {
    /// Recheck the baseline, queue the local update, and apply it under one workspace borrow.
    /// Read the active account and generation under the host's write lock. Keep them fixed
    /// until this call returns. The normal workspace flush persists the queued update.
    /// A `QueuedRecovery` error means the queues accepted the update. Reload the live page.
    pub fn apply_and_commit(
        self,
        workspace: &mut WorkspaceSession,
        active_scope: &AccountScope,
        active_auth_generation: u64,
        now_ms: i64,
    ) -> Result<bool, HistoryRevertError> {
        let PreparedHistoryRevert {
            baseline,
            archive,
            target_v1,
        } = self.0;
        if &baseline.scope != active_scope || baseline.auth_generation != active_auth_generation {
            return Err(HistoryRevertError::AuthChanged);
        }
        #[cfg(feature = "cloud-sync")]
        if workspace.sync_scope.as_ref() != Some(active_scope)
            || matches!(
                workspace.auth.connection_auth(),
                crate::auth::ConnectionAuth::SignedOut
            )
        {
            return Err(HistoryRevertError::AuthChanged);
        }
        let doc_id = archive.doc_id;
        if archive.workspace_id != workspace.space_id() || workspace.is_permanently_deleted(&doc_id)
        {
            return Err(HistoryRevertError::ConcurrentModification);
        }
        let live = workspace
            .open_docs
            .get(&doc_id)
            .ok_or(HistoryRevertError::ConcurrentModification)?;
        if live.guid() != doc_id || live.inner().tx_depth() != 0 {
            return Err(HistoryRevertError::ConcurrentModification);
        }
        let sv_v1 = live
            .encode_state_vector_v1()
            .map_err(HistoryRevertError::LiveDocument)?;
        if sv_v1 != baseline.sv_v1
            || live
                .encode_diff_v1(&sv_v1)
                .map_err(HistoryRevertError::LiveDocument)?
                != baseline.normalized_delete_set_v1
        {
            return Err(HistoryRevertError::ConcurrentModification);
        }

        let current_v1 = live
            .encode_update_v1()
            .map_err(HistoryRevertError::LiveDocument)?;
        let delta = revert_crdt_update_v1(&current_v1, &target_v1)
            .map_err(HistoryRevertError::Compensation)?;
        if delta == [0, 0] {
            return Ok(false);
        }

        // Validate the application before either queue or the live page changes.
        let mut staged = PageDocSession::new(&doc_id, live.client_id())
            .map_err(HistoryRevertError::Compensation)?;
        staged
            .apply_remote_update_v1(&current_v1)
            .map_err(HistoryRevertError::Compensation)?;
        // Loading the base into the copy can mark its own client ID as received remotely.
        if staged.inner().client_required() && !live.inner().client_required() {
            staged.inner_mut().set_client(live.client_id());
        }
        staged
            .apply_remote_update_v1(&delta)
            .map_err(HistoryRevertError::Compensation)?;
        let update = staged
            .encode_diff_v1(&sv_v1)
            .map_err(HistoryRevertError::Compensation)?;
        drop(staged);

        let push = workspace
            .push_local_doc_update(&doc_id, update.as_slice(), PushIntent::Update, now_ms)
            .map_err(HistoryRevertError::LocalCommit)?;
        workspace.push_stamped_persist_update(
            PendingDocUpdate {
                doc_id: doc_id.clone(),
                update: update.clone(),
            },
            push.stamp(),
        );

        // Keep the live session and its cursors and undo history. If it cannot apply the
        // validated update, the queued update still commits through the normal flush.
        let live = workspace.open_docs.get_mut(&doc_id).ok_or_else(|| {
            HistoryRevertError::QueuedRecovery(ClientError::DocNotFound(doc_id.clone()))
        })?;
        live.apply_remote_update_v1(&update).map_err(|err| {
            HistoryRevertError::QueuedRecovery(ClientError::Store(err.to_string()))
        })?;
        if live.inner().client_required() {
            rotate_page_client_if_required(live).map_err(HistoryRevertError::QueuedRecovery)?;
        }
        // The live snapshot preserves the current page's registration order.
        let snapshot = live.read_page_snapshot().map_err(|err| {
            HistoryRevertError::QueuedRecovery(ClientError::Store(err.to_string()))
        })?;
        let revision = live.revision();
        let root_update = if snapshot.root.is_some() {
            match workspace
                .directory
                .lock_directory()
                .db_mut()
                .rename_page(&doc_id, snapshot.title())
            {
                Ok(update) => update,
                Err(StoreError::DocNotFound(_)) => None,
                Err(error) => return Err(HistoryRevertError::QueuedRecovery(error.into())),
            }
        } else {
            None
        };
        workspace.directory.upsert_doc_snapshot(
            &EditorDocId::new(doc_id),
            Arc::new(snapshot),
            revision,
        );
        if let Some(update) = root_update {
            let push = workspace
                .push_local_doc_update(
                    workspace.space_id().to_owned(),
                    update,
                    PushIntent::Update,
                    now_ms,
                )
                .map_err(HistoryRevertError::QueuedRecovery)?;
            workspace.drain_directory_updates_stamped(push);
        }
        Ok(true)
    }
}
