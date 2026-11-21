//! Creating the cloud workspace exactly once.
//!
//! [`EnableCloud::prepare_create`] records the known workspaces and the seed root before any
//! request goes out, and returns the snapshot to store. Only then does
//! [`EnableCloud::create_remote`] send the request. A process that restarts from that snapshot
//! never sends it again: it confirms first, and a candidate counts as created by this move only
//! when its root holds the seed.

use std::collections::BTreeSet;

use super::{
    CloudCopySource, Confirmation, EnableCloud, EnableCloudPhase, EnableCloudSnapshot,
    MigrationError, RootCheck, check_root, seed_root_update,
};
use crate::{
    ClientError, ClientResult,
    remote::{CatalogPort, RemoteError},
};

impl EnableCloud {
    /// Check a root against the seed of this move.
    pub fn matches_migration_root(&self, root_update_v1: &[u8]) -> ClientResult<RootCheck> {
        match &self.seed_root_v1 {
            Some(seed) => check_root(seed, root_update_v1),
            None => Err(ClientError::Store("the upload has no seed root yet".into())),
        }
    }

    /// Record the known workspaces and the seed root, and arm the create request. Store the
    /// returned snapshot before [`Self::create_remote`] sends the request.
    pub async fn prepare_create(
        &mut self,
        catalog: &mut dyn CatalogPort,
        source: &mut dyn CloudCopySource,
    ) -> ClientResult<EnableCloudSnapshot> {
        self.ensure_not_failed()?;
        self.require(&[EnableCloudPhase::Local, EnableCloudPhase::Preparing])?;
        if self.phase == EnableCloudPhase::Local {
            self.known_workspaces = catalog
                .list_workspaces(&self.scope)
                .await?
                .into_iter()
                .map(|workspace| workspace.id)
                .collect();
        }
        if self.seed_root_v1.is_none() {
            let local = source
                .read_doc(&self.local_workspace_id)
                .await?
                .map(|doc| doc.update_v1)
                .unwrap_or_default();
            self.seed_root_v1 = Some(seed_root_update(&self.local_workspace_id, &local)?);
        }
        self.candidates.clear();
        self.phase = EnableCloudPhase::PendingConfirmation;
        self.create_armed = true;
        Ok(self.snapshot())
    }

    /// Send the request on the instance that prepared it. Store the snapshot from
    /// [`Self::prepare_create`] before this call.
    pub async fn create_remote(
        &mut self,
        catalog: &mut dyn CatalogPort,
        _source: &mut dyn CloudCopySource,
    ) -> ClientResult<()> {
        self.ensure_not_failed()?;
        if matches!(
            self.phase,
            EnableCloudPhase::Local | EnableCloudPhase::Preparing
        ) {
            return Err(ClientError::Store(
                "prepare the create request and store its snapshot first".into(),
            ));
        }
        self.require(&[EnableCloudPhase::PendingConfirmation])?;
        if !self.create_armed {
            return Err(ClientError::Store(
                "confirm the result of the earlier create request".into(),
            ));
        }
        let seed = self
            .seed_root_v1
            .clone()
            .ok_or_else(|| ClientError::Store("the upload has no seed root".into()))?;
        // From here on the result can be unknown, so the request is never sent twice.
        self.create_armed = false;
        match catalog
            .create_workspace(&self.scope, &self.name, Some(seed))
            .await
        {
            Ok(workspace) => {
                self.remote_workspace_id = Some(workspace.id);
                self.phase = EnableCloudPhase::Copying;
                Ok(())
            }
            Err(err @ (RemoteError::TransientNetwork | RemoteError::Protocol(_))) => {
                Err(err.into())
            }
            Err(err @ RemoteError::RateLimited { .. }) => {
                self.phase = EnableCloudPhase::Preparing;
                Err(err.into())
            }
            Err(err) => {
                self.phase = EnableCloudPhase::Preparing;
                self.failure = Some(MigrationError::Account(err.clone()));
                Err(err.into())
            }
        }
    }

    /// Find out what a create request with an unknown result did. The catalog of `0.27.5`
    /// returns no workspace names, so only the root of a new workspace can prove its origin.
    pub async fn confirm_pending(
        &mut self,
        catalog: &mut dyn CatalogPort,
    ) -> ClientResult<Confirmation> {
        self.ensure_not_failed()?;
        self.require(&[EnableCloudPhase::PendingConfirmation])?;
        self.create_armed = false;
        let new_writable: BTreeSet<String> = catalog
            .list_workspaces(&self.scope)
            .await?
            .into_iter()
            .filter(|workspace| {
                !workspace.read_only && !self.known_workspaces.contains(&workspace.id)
            })
            .map(|workspace| workspace.id)
            .collect();
        if new_writable.is_empty() {
            self.candidates.clear();
            return Ok(Confirmation::NotCreated);
        }
        self.candidates = new_writable;
        Ok(Confirmation::UnverifiedCandidates(
            self.candidates.iter().cloned().collect(),
        ))
    }

    /// Check the root of a candidate. A root that holds the seed makes the candidate the
    /// target. A foreign root rules out that candidate only. An empty root keeps the
    /// candidate because the server can still write it.
    pub fn verify_candidate_root(
        &mut self,
        workspace_id: &str,
        root_update_v1: &[u8],
    ) -> ClientResult<RootCheck> {
        self.ensure_not_failed()?;
        self.require(&[EnableCloudPhase::PendingConfirmation])?;
        if !self.candidates.contains(workspace_id) {
            return Err(ClientError::Store(format!(
                "workspace `{workspace_id}` is not a candidate of this upload"
            )));
        }
        let check = self.matches_migration_root(root_update_v1)?;
        match check {
            RootCheck::Matched => {
                self.candidates.clear();
                self.remote_workspace_id = Some(workspace_id.to_string());
                self.phase = EnableCloudPhase::Copying;
            }
            RootCheck::Foreign => {
                self.candidates.remove(workspace_id);
                self.known_workspaces.insert(workspace_id.to_string());
            }
            RootCheck::PendingRoot => {}
        }
        Ok(check)
    }

    /// Continue with a workspace that the person picked, without a root check.
    pub fn adopt(&mut self, remote_workspace_id: &str) -> ClientResult<()> {
        self.ensure_not_failed()?;
        self.require(&[EnableCloudPhase::PendingConfirmation])?;
        if self.known_workspaces.contains(remote_workspace_id) {
            return Err(ClientError::Store(
                "the workspace existed before the upload started".into(),
            ));
        }
        self.candidates.clear();
        self.create_armed = false;
        self.remote_workspace_id = Some(remote_workspace_id.to_string());
        self.phase = EnableCloudPhase::Copying;
        Ok(())
    }
}
