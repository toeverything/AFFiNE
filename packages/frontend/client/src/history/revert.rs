use std::sync::{Arc, Mutex, Weak};

use affine_store::{
    AccountScope, PushIntent, blob::compute_sha256_hex, workspace_db::PendingDocUpdate,
};
use blocksuite_playground_doc::{
    DocError,
    crdt_v1::{read_validated_snapshot_v1, revert_crdt_update_v1, validate_crdt_own_diff_v1},
    session::PageDocSession,
};
use thiserror::Error;

use crate::{
    ClientError, EditorDocId, WorkspaceSession,
    remote::{DocHistoryEntry, DocHistoryPort, DocHistorySnapshot, RemoteError, RemoteResult},
    session::rotate_page_client_if_required,
};

#[derive(Debug, Error)]
pub enum HistoryRevertError {
    #[error("Invalid history snapshot")]
    InvalidSnapshot(#[source] DocError),
    #[error("The history snapshot has no page root")]
    MissingPageRoot,
    #[error("A recovery is already in progress")]
    RecoveryInProgress,
    #[error("The snapshot timestamp differs from the archive request")]
    VersionMismatch,
    #[error("The document changed before recovery")]
    ConcurrentModification,
    #[error("The active account or authentication generation changed")]
    AuthChanged,
    #[error("Cannot read the live document")]
    LiveDocument(#[source] DocError),
    #[error("Cannot read the directory title")]
    Directory(#[source] affine_store::StoreError),
    #[error("Cannot generate a recovery update")]
    Compensation(#[source] DocError),
    #[error("Cannot queue the recovery update")]
    LocalCommit(#[source] ClientError),
    #[error("The recovery update is queued. Reload the live document")]
    QueuedRecovery(#[source] ClientError),
}

#[derive(Debug, PartialEq, Eq)]
pub struct HistoryRevertBaseline {
    page: PageState,
    context: Arc<RevertContext>,
}

#[derive(Debug, PartialEq, Eq)]
struct PageState {
    sv_v1: Vec<u8>,
    // At its own clocks, y-octo writes zero new structs and its canonical delete set.
    normalized_delete_set_v1: Vec<u8>,
}

impl PageState {
    fn read(page: &PageDocSession) -> Result<Self, DocError> {
        let sv_v1 = page.encode_state_vector_v1()?;
        let normalized_delete_set_v1 = page.encode_diff_v1(&sv_v1)?;
        Ok(Self {
            sv_v1,
            normalized_delete_set_v1,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RevertContext {
    scope: AccountScope,
    auth_generation: u64,
    workspace_id: String,
    doc_id: String,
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

/// Keep one recovery session per history panel. Clear it when the account, workspace, or document changes.
/// A failed request leaves an active recovery intact, even if the panels share a session.
#[derive(Default)]
pub struct HistoryRevertSession {
    state: Arc<Mutex<RevertState>>,
}

#[derive(Default)]
struct RevertState {
    context: Option<Arc<RevertContext>>,
    in_flight: Weak<()>,
    last_success: Option<CompletedRevert>,
}

struct CompletedRevert {
    target_hash: String,
    page: PageState,
}

pub struct PreparedHistoryRevert {
    baseline: HistoryRevertBaseline,
    archive: HistoryArchiveRequest,
    current_v1: Vec<u8>,
    delta: Vec<u8>,
    target_hash: String,
    session: Arc<Mutex<RevertState>>,
    _flight: Arc<()>,
}

impl HistoryRevertSession {
    pub fn clear(&self) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state.context = None;
        state.last_success = None;
    }
}

/// Check the snapshot and prepare the delta before the archive request.
/// Return `None` when the live page already has the requested version.
pub fn prepare_revert(
    recovery: &HistoryRevertSession,
    live: &PageDocSession,
    scope: &AccountScope,
    auth_generation: u64,
    workspace_id: &str,
    entry: &DocHistoryEntry,
    snapshot: DocHistorySnapshot,
) -> Result<Option<PreparedHistoryRevert>, HistoryRevertError> {
    if snapshot.timestamp_ms != entry.timestamp_ms {
        return Err(HistoryRevertError::VersionMismatch);
    }
    if live.inner().tx_depth() != 0 {
        return Err(HistoryRevertError::ConcurrentModification);
    }
    let page = PageState::read(live).map_err(HistoryRevertError::LiveDocument)?;
    validate_crdt_own_diff_v1(&page.sv_v1, &page.normalized_delete_set_v1)
        .map_err(HistoryRevertError::LiveDocument)?;
    let target_hash = compute_sha256_hex(&snapshot.update_v1);
    let requested = RevertContext {
        scope: scope.clone(),
        auth_generation,
        workspace_id: workspace_id.into(),
        doc_id: live.guid().into(),
    };
    {
        let state = recovery.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.in_flight.upgrade().is_some() {
            return Err(HistoryRevertError::RecoveryInProgress);
        }
        if state.context.as_deref() == Some(&requested)
            && state
                .last_success
                .as_ref()
                .is_some_and(|last| target_hash == last.target_hash && page == last.page)
        {
            return Ok(None);
        }
    }

    let target = read_validated_snapshot_v1(live.guid(), &snapshot.update_v1)
        .map_err(HistoryRevertError::InvalidSnapshot)?;
    if target.root.is_none() {
        return Err(HistoryRevertError::MissingPageRoot);
    }
    drop(target);

    let current_v1 = live
        .encode_update_v1()
        .map_err(HistoryRevertError::LiveDocument)?;
    if current_v1 == snapshot.update_v1 {
        return Ok(None);
    }
    let delta = revert_crdt_update_v1(&current_v1, &snapshot.update_v1)
        .map_err(HistoryRevertError::Compensation)?;
    if delta == [0, 0] {
        return Ok(None);
    }

    let (context, flight) = {
        let mut state = recovery.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.in_flight.upgrade().is_some() {
            return Err(HistoryRevertError::RecoveryInProgress);
        }
        let context = match &state.context {
            Some(context) if **context == requested => Arc::clone(context),
            _ => {
                let context = Arc::new(requested);
                state.context = Some(Arc::clone(&context));
                state.last_success = None;
                context
            }
        };
        let flight = Arc::new(());
        state.in_flight = Arc::downgrade(&flight);
        (context, flight)
    };
    Ok(Some(PreparedHistoryRevert {
        baseline: HistoryRevertBaseline {
            page,
            context: Arc::clone(&context),
        },
        archive: HistoryArchiveRequest {
            workspace_id: context.workspace_id.clone(),
            doc_id: context.doc_id.clone(),
            entry: entry.clone(),
        },
        current_v1,
        delta,
        target_hash,
        session: Arc::clone(&recovery.state),
        _flight: flight,
    }))
}

impl PreparedHistoryRevert {
    pub fn archive_request(&self) -> &HistoryArchiveRequest {
        &self.archive
    }

    pub async fn archive_before_recover(
        self,
        port: &mut impl DocHistoryPort,
    ) -> RemoteResult<ArchivedHistoryRevert> {
        let active = self
            .session
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .context
            .as_ref()
            .is_some_and(|context| Arc::ptr_eq(context, &self.baseline.context));
        if !active {
            return Err(RemoteError::Protocol("The recovery context changed".into()));
        }
        port.archive_before_recover(
            &self.baseline.context.scope,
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
            current_v1,
            delta,
            target_hash,
            session,
            _flight,
        } = self.0;
        let context = baseline.context;
        let mut state = session.lock().unwrap_or_else(|err| err.into_inner());
        if &context.scope != active_scope || context.auth_generation != active_auth_generation {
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
        if !state
            .context
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &context))
            || archive.workspace_id != workspace.space_id()
            || workspace.is_permanently_deleted(&doc_id)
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
        let current = PageState::read(live).map_err(HistoryRevertError::LiveDocument)?;
        if current != baseline.page {
            return Err(HistoryRevertError::ConcurrentModification);
        }
        let before_title = live
            .read_page_snapshot()
            .map_err(HistoryRevertError::LiveDocument)?
            .title()
            .to_owned();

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
            .encode_diff_v1(&current.sv_v1)
            .map_err(HistoryRevertError::Compensation)?;
        let after_title = staged
            .read_page_snapshot()
            .map_err(HistoryRevertError::Compensation)?
            .title()
            .to_owned();
        drop(staged);

        // Keep the directory locked from the title check through a rename.
        let shared_directory = workspace.directory.shared_directory();
        let directory = shared_directory
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let listed = directory
            .db()
            .root()
            .get_page(&doc_id)
            .map_err(HistoryRevertError::Directory)?
            .ok_or(HistoryRevertError::ConcurrentModification)?;
        let directory = if before_title == after_title || listed.title == after_title {
            drop(directory);
            None
        } else if listed.title == before_title {
            Some(directory)
        } else {
            return Err(HistoryRevertError::ConcurrentModification);
        };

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
        let page = PageState::read(live).map_err(|err| {
            HistoryRevertError::QueuedRecovery(ClientError::Store(err.to_string()))
        })?;
        let root_update = match directory {
            Some(mut directory) => directory
                .db_mut()
                .rename_page(&doc_id, &after_title)
                .map_err(|error| HistoryRevertError::QueuedRecovery(error.into()))?,
            _ => None,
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
        state.last_success = Some(CompletedRevert { target_hash, page });
        Ok(true)
    }
}
