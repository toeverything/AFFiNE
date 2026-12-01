//! Run the workspace move one step at a time while the editor keeps its local store.

use affine_client::{
    ClientError, ClientResult,
    enable_cloud::{
        CloudCopySource, Confirmation, EnableCloud, EnableCloudPhase, EnableCloudSnapshot,
        ReferenceRewriter, RootCheck, SourceFuture, SwitchCommit, TargetView,
    },
    remote::{BlobPort, CatalogPort, DocumentPeer},
};
use affine_store::{AccountScope, PeerSyncEvent, PeerSyncState};

use super::DesktopCloud;

/// Host I/O for a move. A commit must apply the switch durably and be safe to retry.
pub trait DesktopMigrationHost {
    /// Send queued operations and collect receipts for this target. Each pass may return
    /// before all operations finish. The next UI tick drives the same peer again.
    fn drive_peer<'a>(
        &'a mut self,
        peer: &'a mut dyn DocumentPeer,
        workspace_id: &'a str,
        now_ms: i64,
    ) -> SourceFuture<'a, Vec<PeerSyncEvent>>;

    fn save_snapshot<'a>(&'a mut self, snapshot: EnableCloudSnapshot) -> SourceFuture<'a, ()>;
    fn read_root<'a>(&'a mut self, workspace_id: &'a str) -> SourceFuture<'a, Vec<u8>>;
    fn target_view<'a>(&'a mut self, workspace_id: &'a str) -> SourceFuture<'a, TargetView>;
    fn commit<'a>(&'a mut self, commit: &'a SwitchCommit) -> SourceFuture<'a, ()>;
    fn finish<'a>(&'a mut self, abandoned_remote: Option<String>) -> SourceFuture<'a, ()>;
}

pub struct DesktopMigration {
    scope: AccountScope,
    state: EnableCloud,
    source: Box<dyn CloudCopySource>,
    peer: Box<dyn DocumentPeer>,
    blobs: Box<dyn BlobPort>,
    rewriter: Box<dyn ReferenceRewriter>,
    host: Box<dyn DesktopMigrationHost>,
    prepared: Option<EnableCloudSnapshot>,
    commit: Option<SwitchCommit>,
    abandoned_remote: Option<String>,
}

impl DesktopMigration {
    pub fn new(
        scope: AccountScope,
        name: String,
        source: Box<dyn CloudCopySource>,
        peer: Box<dyn DocumentPeer>,
        blobs: Box<dyn BlobPort>,
        rewriter: Box<dyn ReferenceRewriter>,
        host: Box<dyn DesktopMigrationHost>,
    ) -> Self {
        let state = EnableCloud::new(scope.clone(), source.local_workspace_id(), name);
        Self {
            scope,
            state,
            source,
            peer,
            blobs,
            rewriter,
            host,
            prepared: None,
            commit: None,
            abandoned_remote: None,
        }
    }

    pub fn restore(&mut self, snapshot: EnableCloudSnapshot) -> ClientResult<()> {
        let active = self.state.snapshot();
        if active.origin != snapshot.origin || active.user_id != snapshot.user_id {
            return Err(ClientError::Store(
                "This move belongs to another account.".into(),
            ));
        }
        // A durable Cloud snapshot means the registry switch reached disk.
        if snapshot.phase == EnableCloudPhase::Cloud {
            return Err(ClientError::Store("This workspace already moved.".into()));
        }
        self.state = EnableCloud::resume(snapshot, self.source.as_ref())?;
        self.prepared = None;
        Ok(())
    }

    pub fn phase(&self) -> &EnableCloudPhase {
        if self.prepared.is_some() {
            &EnableCloudPhase::Preparing
        } else {
            self.state.phase()
        }
    }

    fn scope(&self) -> &AccountScope {
        &self.scope
    }

    pub(crate) fn candidates(&self) -> Vec<String> {
        self.state.snapshot().candidates.into_iter().collect()
    }

    pub(crate) async fn adopt(&mut self, id: &str) -> ClientResult<()> {
        if !self.candidates().iter().any(|candidate| candidate == id) {
            return Err(ClientError::Store(
                "This workspace is no longer a candidate.".into(),
            ));
        }
        let root = self.host.read_root(id).await?;
        let check = self.state.verify_candidate_root(id, &root)?;
        match check {
            RootCheck::Matched => {}
            RootCheck::Foreign => {
                return Err(ClientError::Store(
                    "This workspace belongs to another move.".into(),
                ));
            }
            RootCheck::PendingRoot => self.state.adopt(id)?,
        }
        self.host.save_snapshot(self.state.snapshot()).await
    }

    pub fn requires_cancel(&self) -> bool {
        self.state.failure().is_some()
    }

    /// Return true after the host finishes the registry switch and releases the write fence.
    pub async fn advance(
        &mut self,
        catalog: &mut dyn CatalogPort,
        now_ms: i64,
    ) -> ClientResult<Option<SwitchCommit>> {
        if !self.requires_cancel() {
            if let Some(id) = self.state.remote_workspace_id() {
                let events = self.host.drive_peer(self.peer.as_mut(), id, now_ms).await?;
                self.state.on_peer_events(&events);
            }
            self.state.on_peer_events(&self.peer.drain_events());
        }
        if self.requires_cancel() {
            self.host.save_snapshot(self.state.snapshot()).await?;
            return Err(ClientError::Store(
                "Cancel this move before starting a new one.".into(),
            ));
        }
        if matches!(
            self.state.phase(),
            EnableCloudPhase::Local | EnableCloudPhase::Preparing
        ) {
            self.prepared = Some(
                self.state
                    .prepare_create(catalog, self.source.as_mut())
                    .await?,
            );
        }
        if let Some(snapshot) = self.prepared.clone() {
            self.host.save_snapshot(snapshot).await?;
            self.prepared = None;
            let result = self
                .state
                .create_remote(catalog, self.source.as_mut())
                .await;
            self.host.save_snapshot(self.state.snapshot()).await?;
            result?;
            return Ok(None);
        }
        match self.state.phase() {
            EnableCloudPhase::Local | EnableCloudPhase::Preparing => {}
            EnableCloudPhase::PendingConfirmation => {
                if let Confirmation::UnverifiedCandidates(ids) =
                    self.state.confirm_pending(catalog).await?
                {
                    for id in ids {
                        let root = self.host.read_root(&id).await?;
                        match self.state.verify_candidate_root(&id, &root)? {
                            RootCheck::Matched => break,
                            RootCheck::Foreign | RootCheck::PendingRoot => {}
                        }
                    }
                }
            }
            EnableCloudPhase::Copying | EnableCloudPhase::CatchingUp => {
                if self.peer.state() != PeerSyncState::Ready {
                    return Ok(None);
                }
                self.state
                    .copy(
                        self.source.as_mut(),
                        self.peer.as_mut(),
                        self.rewriter.as_mut(),
                        now_ms,
                    )
                    .await?;
                self.state
                    .upload_blobs(self.source.as_mut(), self.blobs.as_mut())
                    .await?;
                if self.state.unconfirmed_pushes() == 0
                    && self.state.pending_deletes() == 0
                    && self.state.retrying().is_none()
                {
                    self.state
                        .begin_switch(
                            self.source.as_mut(),
                            self.peer.as_mut(),
                            self.blobs.as_mut(),
                            self.rewriter.as_mut(),
                            now_ms,
                        )
                        .await?;
                }
            }
            EnableCloudPhase::Switching => {
                if self.peer.state() != PeerSyncState::Ready || self.state.retrying().is_some() {
                    self.state.release_switch(self.source.as_mut()).await?;
                } else if self.state.unconfirmed_pushes() == 0 && self.state.pending_deletes() == 0
                {
                    let id = self.state.remote_workspace_id().ok_or_else(|| {
                        ClientError::Store("The move is missing its target workspace.".into())
                    })?;
                    let target = self.host.target_view(id).await?;
                    self.commit = self.state.try_commit(self.source.as_mut(), &target).await?;
                }
            }
            EnableCloudPhase::Cloud => {}
        }
        if let Some(commit) = &self.commit {
            self.host.commit(commit).await?;
            self.state
                .release_after_commit(self.source.as_mut())
                .await?;
            self.host.finish(None).await?;
            return Ok(self.commit.take());
        }
        self.host.save_snapshot(self.state.snapshot()).await?;
        Ok(None)
    }

    /// Release the write fence of a switch that did not commit. The move goes back to
    /// `CatchingUp` and sends no request, so it can continue after a new sign-in.
    async fn release_fence(&mut self) -> ClientResult<()> {
        if *self.state.phase() == EnableCloudPhase::Switching {
            self.state.release_switch(self.source.as_mut()).await?;
        }
        Ok(())
    }

    pub async fn cancel(&mut self) -> ClientResult<()> {
        if self.abandoned_remote.is_none() {
            self.abandoned_remote = self.state.cancel(self.source.as_mut()).await?;
        }
        self.prepared = None;
        self.host.finish(self.abandoned_remote.clone()).await?;
        self.abandoned_remote = None;
        Ok(())
    }
}

impl DesktopCloud {
    pub(crate) async fn adopt_migration(&mut self, candidate: &str) -> ClientResult<()> {
        let migration = self
            .migration
            .as_mut()
            .ok_or_else(|| ClientError::Store("There is no workspace move to resume.".into()))?;
        migration.adopt(candidate).await
    }

    pub async fn cancel_migration(&mut self) -> ClientResult<()> {
        if let Some(migration) = self.migration.as_mut() {
            migration.cancel().await?;
        }
        self.migration = None;
        Ok(())
    }

    /// Release the write fence of the move of `scope`. With `drop_move`, also drop the move
    /// without a request, because the credential of the account is no longer valid. Without
    /// it, the move stays for the next sign-in of the account.
    pub(super) async fn stop_migration(&mut self, scope: &AccountScope, drop_move: bool) {
        let Some(migration) = self
            .migration
            .as_mut()
            .filter(|migration| migration.scope() == scope)
        else {
            return;
        };
        if let Err(error) = migration.release_fence().await {
            self.notice.get_or_insert_with(|| error.to_string());
        }
        if drop_move {
            self.migration = None;
            self.committed_workspace = None;
        }
    }
}
