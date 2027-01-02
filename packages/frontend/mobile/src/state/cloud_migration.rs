//! Cloud migration source adapter, two-phase `EnableCloud` helpers, and two-phase sign-out coordination.

use std::collections::{BTreeMap, BTreeSet};

use affine_client::{
    AuthCoordinator, AuthEffect, ClientError, EnableCloud, EnableCloudPhase, SignOutChoice,
    SwitchCommit,
    auth::SignOutProgress,
    enable_cloud::{
        CloudCopySource, Confirmation, NoReferences, RootCheck, SourceBlob, SourceDoc,
        SourceFuture, TargetView,
    },
    remote::{CatalogPort, RemoteError},
};
use affine_store::AccountScope;
use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode},
    session::PageDocSession,
};

use super::{
    MobileAppState, MobileCloudHost, MobileSheet, WorkspaceData,
    cloud::{format_auth_error, format_client_error},
};
use ui_i18n::Locale;

/// In-memory [`CloudCopySource`] built from a mobile [`WorkspaceData`] snapshot.
#[derive(Clone, Debug, Default)]
pub struct LocalWorkspaceCopySource {
    pub local_workspace_id: String,
    pub root_update_v1: Vec<u8>,
    pub docs: BTreeMap<String, SourceDoc>,
    pub blobs: BTreeMap<String, SourceBlob>,
    pub write_fenced: bool,
}

impl LocalWorkspaceCopySource {
    pub fn new(local_workspace_id: impl Into<String>, root_update_v1: Vec<u8>) -> Self {
        let local_workspace_id = local_workspace_id.into();
        let mut docs = BTreeMap::new();
        if !root_update_v1.is_empty() {
            docs.insert(
                local_workspace_id.clone(),
                SourceDoc {
                    update_v1: root_update_v1.clone(),
                    version: 1,
                },
            );
        }
        Self {
            local_workspace_id,
            root_update_v1,
            docs,
            blobs: BTreeMap::new(),
            write_fenced: false,
        }
    }

    pub fn from_workspace(ws: &WorkspaceData) -> Self {
        let mut src = Self::new(ws.summary.id.clone(), Vec::new());
        src.refresh_from_workspace(ws, None);
        src
    }

    /// Sample every document and blob of the workspace again. The SQLite store of a connected
    /// workspace holds documents that no page opened since the start, and after a flush it
    /// holds the shell edits too, so its bytes win over the shell cache. A document version
    /// goes up when its bytes change.
    pub fn refresh_from_workspace(&mut self, ws: &WorkspaceData, stored: Option<&StoredWorkspace>) {
        let mut latest: BTreeMap<&str, (&[u8], u64)> = ws
            .doc_crdt_updates
            .iter()
            .map(|(id, bytes)| {
                let rev = ws.doc_crdt_revision(id).unwrap_or(1);
                (id.as_str(), (bytes.as_slice(), rev))
            })
            .collect();
        for (id, bytes) in stored.map(|s| &s.docs).into_iter().flatten() {
            let rev = latest.get(id.as_str()).map_or(1, |(_, rev)| *rev);
            latest.insert(id.as_str(), (bytes.as_slice(), rev));
        }
        self.root_update_v1 = latest
            .get(ws.summary.id.as_str())
            .map(|(bytes, _)| bytes.to_vec())
            .unwrap_or_default();
        let mut next_docs = BTreeMap::new();
        for (doc_id, (bytes, crdt_rev)) in latest {
            let next_version = match self.docs.get(doc_id) {
                Some(prev) if prev.update_v1 == bytes => prev.version,
                Some(prev) => prev.version.saturating_add(1).max(crdt_rev),
                None => crdt_rev.max(1),
            };
            next_docs.insert(
                doc_id.to_string(),
                SourceDoc {
                    update_v1: bytes.to_vec(),
                    version: next_version,
                },
            );
        }
        if !self.root_update_v1.is_empty() && !next_docs.contains_key(&self.local_workspace_id) {
            next_docs.insert(
                self.local_workspace_id.clone(),
                SourceDoc {
                    update_v1: self.root_update_v1.clone(),
                    version: 1,
                },
            );
        }
        self.docs = next_docs;
        let stored_blobs = stored.map(|snapshot| &snapshot.blobs);
        for (key, blob) in &ws.local_blobs {
            if stored_blobs.is_none_or(|blobs| !blobs.contains_key(key)) {
                self.blobs.insert(
                    key.clone(),
                    SourceBlob {
                        mime: blob.mime.clone(),
                        bytes: blob.bytes.as_ref().clone(),
                    },
                );
            }
        }
        self.blobs.extend(
            stored_blobs
                .into_iter()
                .flatten()
                .map(|(key, blob)| (key.clone(), blob.clone())),
        );
    }

    /// Blob keys that an image or attachment of a copied page refers to but that the source
    /// cannot read. The move must not switch while one is missing, or the cloud page would
    /// show a broken file.
    pub fn missing_blob_refs(&self) -> BTreeSet<String> {
        let mut missing = BTreeSet::new();
        for (doc_id, doc) in &self.docs {
            // The root and the `db$` and `userdata$` tables hold no blocks. A page ID can hold `$`.
            if *doc_id == self.local_workspace_id
                || doc_id.starts_with("db$")
                || doc_id.starts_with("userdata$")
            {
                continue;
            }
            let Ok(mut page) = PageDocSession::new(doc_id.as_str(), 1) else {
                continue;
            };
            if page.apply_remote_update_v1(&doc.update_v1).is_err() {
                continue;
            }
            let Ok(snapshot) = page.read_page_snapshot() else {
                continue;
            };
            let blocks = snapshot.root.iter().chain(&snapshot.detached);
            for block in blocks.flat_map(BlockNode::walk) {
                let key = match &block.content {
                    BlockContent::Image { source_id, .. }
                    | BlockContent::Attachment { source_id, .. } => source_id,
                    _ => continue,
                };
                if !key.is_empty() && !self.blobs.contains_key(key) {
                    missing.insert(key.clone());
                }
            }
        }
        missing
    }
}

/// The documents and blobs that the SQLite store of a workspace holds.
#[derive(Clone, Debug, Default)]
pub struct StoredWorkspace {
    pub docs: BTreeMap<String, Vec<u8>>,
    pub blobs: BTreeMap<String, SourceBlob>,
}

impl CloudCopySource for LocalWorkspaceCopySource {
    fn local_workspace_id(&self) -> &str {
        &self.local_workspace_id
    }

    fn doc_versions<'a>(&'a mut self) -> SourceFuture<'a, Vec<(String, u64)>> {
        let out = self
            .docs
            .iter()
            .map(|(k, v)| (k.clone(), v.version))
            .collect();
        Box::pin(async move { Ok(out) })
    }

    fn read_doc<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceDoc>> {
        let doc = self.docs.get(key).cloned().or_else(|| {
            if key == self.local_workspace_id && !self.root_update_v1.is_empty() {
                Some(SourceDoc {
                    update_v1: self.root_update_v1.clone(),
                    version: 1,
                })
            } else {
                None
            }
        });
        Box::pin(async move { Ok(doc) })
    }

    fn blob_keys<'a>(&'a mut self) -> SourceFuture<'a, Vec<String>> {
        let keys = self.blobs.keys().cloned().collect();
        Box::pin(async move { Ok(keys) })
    }

    fn read_blob<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceBlob>> {
        let blob = self.blobs.get(key).cloned();
        Box::pin(async move { Ok(blob) })
    }

    fn set_write_fence<'a>(&'a mut self, fenced: bool) -> SourceFuture<'a, ()> {
        self.write_fenced = fenced;
        Box::pin(async move { Ok(()) })
    }
}

pub(crate) fn build_copy_source(
    state: &MobileAppState,
    local_workspace_id: &str,
) -> LocalWorkspaceCopySource {
    state
        .workspace_store
        .iter()
        .find(|w| w.summary.id == local_workspace_id)
        .map(LocalWorkspaceCopySource::from_workspace)
        .unwrap_or_else(|| LocalWorkspaceCopySource::new(local_workspace_id, Vec::new()))
}

pub(crate) async fn fetch_candidate_labels(
    catalog: &mut dyn CatalogPort,
    active_scope: Option<&AccountScope>,
) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::new();
    if let Some(scope) = active_scope
        && let Ok(remote_list) = catalog.list_workspaces(scope).await
    {
        for rw in remote_list {
            labels.insert(rw.id, rw.name);
        }
    }
    labels
}

pub(crate) async fn confirm_pending_enable_cloud(
    ec: &mut EnableCloud,
    catalog: &mut dyn CatalogPort,
    active_scope: Option<&AccountScope>,
) -> Result<Option<(Vec<String>, BTreeMap<String, String>)>, ClientError> {
    match ec.confirm_pending(catalog).await? {
        Confirmation::UnverifiedCandidates(ids) => {
            let labels = fetch_candidate_labels(catalog, active_scope).await;
            Ok(Some((ids, labels)))
        }
        Confirmation::NotCreated => Ok(None),
    }
}

pub(crate) fn apply_enable_cloud_prepare_outcome(
    state: &mut MobileAppState,
    res: Result<Option<(Vec<String>, BTreeMap<String, String>)>, String>,
) -> Result<(), String> {
    match res {
        Ok(Some((ids, labels))) => {
            state.cloud.enable_cloud_candidate_labels = labels;
            state.cloud.enable_cloud_candidates = ids;
            state.cloud.enable_cloud_error = None;
            Ok(())
        }
        Ok(None) => {
            state.cloud.enable_cloud_candidates.clear();
            state.cloud.enable_cloud_error = None;
            Ok(())
        }
        Err(msg) => {
            state.cloud.enable_cloud_error = Some(msg.clone());
            Err(msg)
        }
    }
}

pub(crate) async fn prepare_and_create_on_host(
    ec: &mut EnableCloud,
    host: &mut dyn MobileCloudHost,
    source: &mut dyn CloudCopySource,
    active_scope: Option<&AccountScope>,
    locale: Locale,
) -> Result<Option<(Vec<String>, BTreeMap<String, String>)>, String> {
    let was_unconfirmed = matches!(ec.phase(), EnableCloudPhase::PendingConfirmation);
    if !was_unconfirmed {
        if matches!(
            ec.phase(),
            EnableCloudPhase::Local | EnableCloudPhase::Preparing
        ) {
            let Some(catalog) = host.catalog_port() else {
                return Err(affine_i18n::Key::CloudEnableCloudFailed
                    .t(locale)
                    .to_owned());
            };
            let snapshot = ec
                .prepare_create(catalog, source)
                .await
                .map_err(|e| format_client_error(&e, locale))?;
            host.persist_enable_cloud_snapshot(&snapshot).await?;
        }
        let Some(catalog) = host.catalog_port() else {
            return Err(affine_i18n::Key::CloudEnableCloudFailed
                .t(locale)
                .to_owned());
        };
        match ec.create_remote(catalog, source).await {
            Ok(()) => Ok(None),
            Err(err) => {
                if matches!(ec.phase(), EnableCloudPhase::PendingConfirmation) {
                    match confirm_pending_enable_cloud(ec, catalog, active_scope).await {
                        Ok(Some(cands)) => Ok(Some(cands)),
                        Ok(None) => Err(format_client_error(&err, locale)),
                        Err(e) => Err(format_client_error(&e, locale)),
                    }
                } else {
                    Err(format_client_error(&err, locale))
                }
            }
        }
    } else {
        let Some(catalog) = host.catalog_port() else {
            return Err(affine_i18n::Key::CloudEnableCloudFailed
                .t(locale)
                .to_owned());
        };
        match confirm_pending_enable_cloud(ec, catalog, active_scope)
            .await
            .map_err(|e| format_client_error(&e, locale))?
        {
            Some(cands) => Ok(Some(cands)),
            None => Err(affine_i18n::Key::CloudEnableCloudFailed
                .t(locale)
                .to_owned()),
        }
    }
}

pub(crate) async fn drive_enable_cloud_initial_copy(
    ec: &mut EnableCloud,
    host: &mut dyn MobileCloudHost,
    source: &mut dyn CloudCopySource,
    locale: Locale,
    now_ms: i64,
) -> Result<(), String> {
    if matches!(ec.phase(), EnableCloudPhase::Copying) {
        let Some((peer, _blobs)) = host.migration_ports() else {
            return Err(affine_i18n::Key::CloudEnableCloudFailed
                .t(locale)
                .to_owned());
        };
        ec.copy(source, peer, &mut NoReferences, now_ms)
            .await
            .map(|_| ())
            .map_err(|e| format_client_error(&e, locale))?;
        host.persist_enable_cloud_snapshot(&ec.snapshot()).await?;
    }
    Ok(())
}

/// Push incremental edits caught under the live write fence, settle peer receipts, and transition
/// `CatchingUp -> Switching` via `EnableCloud::begin_switch`.
pub(crate) async fn drive_enable_cloud_fenced_switch(
    ec: &mut EnableCloud,
    host: &mut dyn MobileCloudHost,
    source: &mut dyn CloudCopySource,
    locale: Locale,
    now_ms: i64,
) -> Result<(), String> {
    if matches!(ec.phase(), EnableCloudPhase::CatchingUp) {
        let Some((peer, blobs)) = host.migration_ports() else {
            return Err(affine_i18n::Key::CloudEnableCloudFailed
                .t(locale)
                .to_owned());
        };
        ec.copy(source, peer, &mut NoReferences, now_ms)
            .await
            .map(|_| ())
            .map_err(|e| format_client_error(&e, locale))?;
        ec.upload_blobs(source, blobs)
            .await
            .map_err(|e| format_client_error(&e, locale))?;
        let events = peer.drain_events();
        ec.on_peer_events(&events);
        if ec.failure().is_some() {
            return Err(affine_i18n::Key::CloudEnableCloudFailed
                .t(locale)
                .to_owned());
        }
        host.persist_enable_cloud_snapshot(&ec.snapshot()).await?;
        let Some((peer, blobs)) = host.migration_ports() else {
            return Err(affine_i18n::Key::CloudEnableCloudFailed
                .t(locale)
                .to_owned());
        };
        ec.begin_switch(source, peer, blobs, &mut NoReferences, now_ms)
            .await
            .map_err(|e| format_client_error(&e, locale))?;
        if let Some((peer, _)) = host.migration_ports() {
            let post_events = peer.drain_events();
            ec.on_peer_events(&post_events);
        }
        host.persist_enable_cloud_snapshot(&ec.snapshot()).await?;
    }
    Ok(())
}

pub(crate) async fn poll_enable_cloud_switch_step(
    ec: &mut EnableCloud,
    host: &mut dyn MobileCloudHost,
    source: &mut dyn CloudCopySource,
    scope: &AccountScope,
    locale: Locale,
) -> Result<Option<SwitchCommit>, String> {
    let Some(remote_id) = ec.remote_workspace_id().map(str::to_string) else {
        return Err(affine_i18n::Key::CloudEnableCloudFailed
            .t(locale)
            .to_owned());
    };
    let target_view = host.drive_migration_target(scope, &remote_id).await?;
    if let Some((peer, _)) = host.migration_ports() {
        let events = peer.drain_events();
        ec.on_peer_events(&events);
    }
    if ec.failure().is_some() {
        let _ = ec.release_switch(source).await;
        return Err(affine_i18n::Key::CloudEnableCloudFailed
            .t(locale)
            .to_owned());
    }
    ec.try_commit(source, &target_view)
        .await
        .map_err(|e| format_client_error(&e, locale))
}

pub async fn advance_enable_cloud_prepare(
    state: &mut MobileAppState,
    catalog: &mut dyn CatalogPort,
) -> Result<(), String> {
    let locale = state.locale();
    let active_scope = state.cloud.active_account.clone();
    let mut source = {
        let Some(ec) = state.cloud.enable_cloud.as_ref() else {
            return Err(affine_i18n::Key::CloudEnableCloudFailed
                .t(locale)
                .to_owned());
        };
        build_copy_source(state, &ec.snapshot().local_workspace_id)
    };
    let Some(mut ec) = state.cloud.enable_cloud.take() else {
        return Err(affine_i18n::Key::CloudEnableCloudFailed
            .t(locale)
            .to_owned());
    };
    let was_unconfirmed = matches!(ec.phase(), EnableCloudPhase::PendingConfirmation);
    let outcome = if !was_unconfirmed {
        if matches!(
            ec.phase(),
            EnableCloudPhase::Local | EnableCloudPhase::Preparing
        ) {
            match ec.prepare_create(catalog, &mut source).await {
                Ok(snapshot) => {
                    state.cloud.enable_cloud_snapshot = Some(snapshot);
                }
                Err(err) => {
                    let msg = format_client_error(&err, locale);
                    state.cloud.enable_cloud_error = Some(msg.clone());
                    state.cloud.enable_cloud = Some(ec);
                    return Err(msg);
                }
            }
        }
        // `prepare_create` transitions `Local | Preparing -> PendingConfirmation` (`create_armed = true`),
        // so invoke `create_remote` in the same step whenever not resuming an unconfirmed create.
        match ec.create_remote(catalog, &mut source).await {
            Ok(()) => Ok(None),
            Err(err) => {
                if matches!(ec.phase(), EnableCloudPhase::PendingConfirmation) {
                    match confirm_pending_enable_cloud(&mut ec, catalog, active_scope.as_ref())
                        .await
                    {
                        Ok(Some(cands)) => Ok(Some(cands)),
                        Ok(None) => Err(format_client_error(&err, locale)),
                        Err(e) => Err(format_client_error(&e, locale)),
                    }
                } else {
                    Err(format_client_error(&err, locale))
                }
            }
        }
    } else {
        confirm_pending_enable_cloud(&mut ec, catalog, active_scope.as_ref())
            .await
            .map_err(|e| format_client_error(&e, locale))
    };
    state.cloud.enable_cloud = Some(ec);
    apply_enable_cloud_prepare_outcome(state, outcome)
}

/// Encode an initial workspace root Yjs V1 update carrying `meta.name` and an empty `meta.pages`.
pub fn encode_named_root_init_v1(name: &str) -> Result<Vec<u8>, String> {
    let client_id = blocksuite_playground_doc::try_random_client_id().map_err(|e| e.to_string())?;
    let mut root = affine_store::workspace_db::WorkspaceRootDoc::new("new-workspace", client_id);
    root.initialize_named_meta(name)
        .map_err(|e| e.to_string())?;
    root.encode_update_v1().map_err(|e| e.to_string())
}

pub async fn create_remote_workspace_with_port(
    catalog: &mut dyn CatalogPort,
    scope: &AccountScope,
    name: &str,
) -> Result<(String, Vec<u8>), String> {
    let root_init_v1 = encode_named_root_init_v1(name)?;
    let ws = catalog
        .create_workspace(scope, name, Some(root_init_v1.clone()))
        .await
        .map_err(|e| e.to_string())?;
    Ok((ws.id, root_init_v1))
}

/// Fail-closed persistence contract shared by state and view sign-out flows:
/// `AuthCoordinator::complete_local_copy_sign_out` runs only after `host.persist_local_copy` succeeds.
pub(crate) async fn complete_saving_local_copy_sign_out_on_host(
    auth: &mut AuthCoordinator,
    host: &mut dyn MobileCloudHost,
    scope: &AccountScope,
    effects: &[AuthEffect],
    copies: Vec<WorkspaceData>,
    now_ms: i64,
    locale: Locale,
) -> Result<(Vec<WorkspaceData>, SignOutProgress), (String, Option<RemoteError>)> {
    let should_save = effects
        .iter()
        .any(|e| matches!(e, AuthEffect::SaveLocalCopy { scope: s } if *s == *scope));
    if should_save && let Err(msg) = host.persist_local_copy(scope, &copies).await {
        return Err((msg, None));
    }
    let Some((port, vault)) = host.session_and_vault() else {
        return Err((
            affine_i18n::Key::CloudSignInServerError
                .t(locale)
                .to_owned(),
            None,
        ));
    };
    let final_progress = auth
        .complete_local_copy_sign_out(vault, port, scope)
        .await
        .map_err(|e| {
            let remote = match &e {
                affine_client::AuthError::Remote(r) => Some(r.clone()),
                _ => None,
            };
            (format_auth_error(&e, now_ms, locale), remote)
        })?;
    Ok((copies, final_progress))
}

impl MobileAppState {
    pub fn verify_enable_cloud_candidate(
        &mut self,
        workspace_id: &str,
        root_update_v1: &[u8],
    ) -> Result<RootCheck, String> {
        let locale = self.locale();
        let Some(ec) = self.cloud.enable_cloud.as_mut() else {
            return Err(affine_i18n::Key::CloudEnableCloudFailed
                .t(locale)
                .to_owned());
        };
        let check = ec
            .verify_candidate_root(workspace_id, root_update_v1)
            .map_err(|e| format_client_error(&e, locale))?;
        match check {
            RootCheck::Foreign => {
                self.cloud
                    .enable_cloud_candidates
                    .retain(|id| id != workspace_id);
                if self.cloud.enable_cloud_selected_candidate.as_deref() == Some(workspace_id) {
                    self.cloud.enable_cloud_selected_candidate = None;
                }
            }
            RootCheck::Matched => {
                self.cloud.enable_cloud_selected_candidate = Some(workspace_id.to_string());
                self.cloud.enable_cloud_candidates.clear();
                self.cloud.enable_cloud_error = None;
            }
            RootCheck::PendingRoot => {}
        }
        Ok(check)
    }

    pub fn apply_enable_cloud_outcome_candidates(
        &mut self,
        res: Result<Option<(Vec<String>, BTreeMap<String, String>)>, String>,
    ) -> Result<(), String> {
        apply_enable_cloud_prepare_outcome(self, res)
    }

    pub async fn finish_enable_cloud_with_target(
        &mut self,
        source: &mut dyn CloudCopySource,
        target: &TargetView,
    ) -> Result<Option<SwitchCommit>, String> {
        let locale = self.locale();
        let commit = {
            let Some(ec) = self.cloud.enable_cloud.as_mut() else {
                return Err(affine_i18n::Key::CloudEnableCloudFailed
                    .t(locale)
                    .to_owned());
            };
            let commit = ec
                .try_commit(source, target)
                .await
                .map_err(|e| format_client_error(&e, locale))?;
            if commit.is_some() {
                let _ = ec.release_after_commit(source).await;
            }
            commit
        };
        if let Some(ref c) = commit {
            self.apply_enable_cloud_commit(c.clone());
        }
        Ok(commit)
    }

    /// Two-phase `AuthCoordinator::sign_out` adapter requiring fail-closed host persistence before completing `SavingLocalCopy`.
    pub async fn sign_out_with_coordinator(
        &mut self,
        host: &mut dyn MobileCloudHost,
        scope: &AccountScope,
        pending_count: usize,
        choice: Option<SignOutChoice>,
        now_ms: f64,
    ) -> Result<SignOutProgress, String> {
        let locale = self.locale();
        let progress = {
            let Some((port, vault)) = host.session_and_vault() else {
                return Err(affine_i18n::Key::CloudSignInServerError
                    .t(locale)
                    .to_owned());
            };
            self.cloud
                .auth
                .sign_out(vault, port, scope, pending_count, choice)
                .await
                .map_err(|e| format_auth_error(&e, now_ms as i64, locale))?
        };
        self.apply_sign_out_progress(host, scope, progress, now_ms)
            .await
    }

    pub async fn apply_sign_out_progress(
        &mut self,
        host: &mut dyn MobileCloudHost,
        scope: &AccountScope,
        progress: SignOutProgress,
        now_ms: f64,
    ) -> Result<SignOutProgress, String> {
        let locale = self.locale();
        match progress {
            SignOutProgress::Blocked(guard) => {
                self.cloud.pending_sign_out_scope = Some(scope.clone());
                self.cloud.pending_sign_out_guard = Some(guard.clone());
                self.open_sheet_from(
                    MobileSheet::ConfirmSignOut,
                    Some("mobile.sheet.account.sign_out_btn"),
                    now_ms,
                );
                Ok(SignOutProgress::Blocked(guard))
            }
            SignOutProgress::WaitingForSync { pending_count } => {
                self.close_sheet(now_ms);
                Ok(SignOutProgress::WaitingForSync { pending_count })
            }
            SignOutProgress::SavingLocalCopy { effects } => {
                let copies = self.build_local_copies_for_scope(scope);
                let (saved_copies, final_progress) = complete_saving_local_copy_sign_out_on_host(
                    &mut self.cloud.auth,
                    host,
                    scope,
                    &effects,
                    copies,
                    now_ms as i64,
                    locale,
                )
                .await
                .map_err(|(err, _)| {
                    self.cloud.sign_out_error = Some(err.clone());
                    err
                })?;
                self.insert_local_copies(saved_copies);
                self.remove_account_and_cloud_workspaces(scope, false, now_ms);
                self.close_sheet(now_ms);
                Ok(final_progress)
            }
            SignOutProgress::SignedOut { effects } => {
                let save_local = effects
                    .iter()
                    .any(|e| matches!(e, AuthEffect::SaveLocalCopy { scope: s } if *s == *scope));
                self.remove_account_and_cloud_workspaces(scope, save_local, now_ms);
                self.close_sheet(now_ms);
                Ok(SignOutProgress::SignedOut { effects })
            }
        }
    }
}

pub(crate) const fn enable_cloud_phase_step(phase: &EnableCloudPhase) -> usize {
    match phase {
        EnableCloudPhase::Local => 0,
        EnableCloudPhase::Preparing | EnableCloudPhase::PendingConfirmation => 1,
        EnableCloudPhase::Copying => 2,
        EnableCloudPhase::CatchingUp => 3,
        EnableCloudPhase::Switching => 4,
        EnableCloudPhase::Cloud => 5,
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{
        enable_cloud::EnableCloudSnapshot,
        remote::{
            AuthorizedBlobSource, BlobPort, BlobReceipt, DocumentPeer, PeerInput,
            PeerTransportAction, PushUpdate, RemoteError, RemoteFuture, RemoteResult,
        },
    };
    use affine_store::{
        CanonicalOrigin, DocAddress, PeerSyncEvent, PeerSyncState, workspace_db::WorkspaceRootDoc,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::seed_showcase_state;

    struct ReadyNoopPeer;

    impl DocumentPeer for ReadyNoopPeer {
        fn state(&self) -> PeerSyncState {
            PeerSyncState::Ready
        }
        fn pending_pushes(&self) -> usize {
            0
        }
        fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn push(&mut self, _: PushUpdate, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn discard(&mut self, _: &DocAddress) {}
        fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            Vec::new()
        }
        fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            None
        }
    }

    struct ReadyNoopBlobPort;

    impl BlobPort for ReadyNoopBlobPort {
        fn upload<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: Vec<u8>,
        ) -> RemoteFuture<'a, BlobReceipt> {
            Box::pin(async { Err(RemoteError::TransientNetwork) })
        }
        fn download<'a>(
            &'a mut self,
            _: &'a AuthorizedBlobSource,
            _: &'a str,
        ) -> RemoteFuture<'a, Vec<u8>> {
            Box::pin(async { Err(RemoteError::TransientNetwork) })
        }
        fn delete<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
        ) -> RemoteFuture<'a, BlobReceipt> {
            Box::pin(async { Err(RemoteError::TransientNetwork) })
        }
    }

    struct FailingReleaseSource {
        inner: LocalWorkspaceCopySource,
    }

    impl CloudCopySource for FailingReleaseSource {
        fn local_workspace_id(&self) -> &str {
            self.inner.local_workspace_id()
        }

        fn doc_versions<'a>(&'a mut self) -> SourceFuture<'a, Vec<(String, u64)>> {
            self.inner.doc_versions()
        }

        fn read_doc<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceDoc>> {
            self.inner.read_doc(key)
        }

        fn blob_keys<'a>(&'a mut self) -> SourceFuture<'a, Vec<String>> {
            self.inner.blob_keys()
        }

        fn read_blob<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceBlob>> {
            self.inner.read_blob(key)
        }

        fn set_write_fence<'a>(&'a mut self, fenced: bool) -> SourceFuture<'a, ()> {
            self.inner.write_fenced = fenced;
            Box::pin(async move {
                if !fenced {
                    return Err(ClientError::Store("release fence failed".into()));
                }
                Ok(())
            })
        }
    }

    #[test]
    fn finish_enable_cloud_commits_even_when_release_after_commit_fails() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
        let source_id = state.active_workspace_id().to_owned();
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
            user_id: "alice".into(),
        };
        state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);

        let mut root = WorkspaceRootDoc::new(&source_id, 99);
        root.initialize_meta().expect("init root");
        let root_v1 = root.encode_update_v1().expect("encode root");

        let mut source = FailingReleaseSource {
            inner: LocalWorkspaceCopySource::new(&source_id, root_v1.clone()),
        };
        let snap = EnableCloudSnapshot {
            phase: EnableCloudPhase::CatchingUp,
            origin: scope.origin.as_str().to_owned(),
            user_id: scope.user_id.clone(),
            local_workspace_id: source_id.clone(),
            name: "Cloud 1793".into(),
            seed_root_v1: Some(root_v1.clone()),
            known_workspaces: BTreeSet::new(),
            candidates: BTreeSet::new(),
            remote_workspace_id: Some("ws-cloud-1793".into()),
            last_seq: BTreeMap::new(),
            copied: BTreeMap::from([(source_id.clone(), Some(1))]),
            unconfirmed: BTreeSet::new(),
            pending_deletes: BTreeSet::new(),
            pending_delete_bounds: BTreeMap::new(),
            uploaded_blobs: BTreeSet::new(),
            skipped_keys: BTreeSet::new(),
            failure: None,
        };
        let mut ec = EnableCloud::resume(snap, &source).expect("resume enable cloud");
        let mut peer = ReadyNoopPeer;
        let mut blobs = ReadyNoopBlobPort;
        let root_addr = affine_client::enable_cloud::target_address(
            &source_id,
            &source_id,
            &scope,
            "ws-cloud-1793",
        )
        .expect("root target address");
        let target = TargetView {
            docs: BTreeSet::from([root_addr]),
            root_update_v1: root_v1,
            doc_updates_v1: BTreeMap::new(),
        };
        let commit = ui::block_on(async {
            ec.begin_switch(&mut source, &mut peer, &mut blobs, &mut NoReferences, 1_000)
                .await
                .expect("begin switch");
            state.cloud.enable_cloud = Some(ec);
            state
                .finish_enable_cloud_with_target(&mut source, &target)
                .await
        })
        .expect("release_after_commit error must not fail already-committed switch");
        let commit = commit.expect("switch must commit");
        assert_eq!(commit.remote_workspace_id, "ws-cloud-1793");
        assert!(
            state
                .workspace_store
                .iter()
                .any(|w| w.summary.id == "ws-cloud-1793" && w.summary.is_cloud)
        );
    }
}
