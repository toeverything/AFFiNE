use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    ClientError, ClientResult, WorkspaceSession, WorkspaceSyncProgress, WorkspaceSyncStatus,
    auth::AuthEffect,
    doc_sync::SyncWake,
    enable_cloud::SourceFuture,
    remote::{BlobPort, OpaqueEventHub, OpaqueLinkGuard, RemoteError},
    space_sync::{BlobSyncAccess, BlobSyncQueue, tick_waker},
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_desktop::{
    StoredDocs,
    cloud::{
        AccountScope, CanonicalOrigin, DesktopCloudHost, DesktopCloudWorkspace,
        DesktopLocalCopyHost, DesktopMigration, IdConverter, LastWorkspaceStore, SpaceKind,
        WorkspaceNameStore, cloud_shell_workspace_id,
        web::{
            WebSignOutCopy, web_acknowledged_deletes, web_acknowledged_docs, web_cloud_workspace,
            web_sign_out_copy,
        },
    },
    doc_store::{PendingUpdates, flush_pending_updates, merge_pending_updates},
};
use js_sys::{Array, Object, Reflect, Uint8Array};
use wasm_bindgen::{JsCast as _, prelude::*};
use wasm_bindgen_futures::JsFuture;

use crate::{
    copy::CopyHost,
    copy_subscriptions::CopySubscriptions,
    peer::{PeerControl, WebPeer},
    ports::SessionNotices,
    socket::{BrowserCloud, Socket, WorkspaceIo, browser_error, into_workspace_io},
};

type Key = (AccountScope, String);
pub(crate) type Replicas = Rc<RefCell<BTreeMap<Key, Replica>>>;

pub(crate) struct Replica {
    pub session: Arc<Mutex<WorkspaceSession>>,
    pub io: WorkspaceIo,
    editor: PendingUpdates,
    control: PeerControl,
    socket: Socket,
    pub copy_docs: CopySubscriptions,
    pub active: bool,
    /// The custom event link of the peer: on while the replica syncs, closed with the replica.
    events: OpaqueLinkGuard,
    unpushed: BTreeMap<String, u64>,
    deleted: BTreeSet<String>,
    pending_ops: Array,
    storage_failed: bool,
    sync_progress: Option<WorkspaceSyncProgress>,
    /// The blob uploads and downloads of the replica.
    blobs: BlobSyncQueue,
    pending_blob_uploads: crate::blobs::PendingUploads,
}

/// Makes the blob port of a replica pass.
pub(crate) type BlobPorts = Rc<dyn Fn() -> Box<dyn BlobPort>>;

impl Replica {
    fn lock_error<T>(_: T) -> ClientError {
        ClientError::Store("Cannot read the workspace replica".into())
    }

    pub(crate) fn tick(&mut self, docs: &[String], now: i64) -> ClientResult<()> {
        self.tick_sending(docs, true, now)
    }

    /// Merge the editor queue, exchange frames when `sends`, and write the result to the store.
    fn tick_sending(&mut self, docs: &[String], sends: bool, now: i64) -> ClientResult<()> {
        let shared = self.session.clone();
        let mut session = shared.lock().map_err(Self::lock_error)?;
        if let Err(error) = merge_pending_updates(&self.editor, &mut session, now) {
            self.sync_progress = Some(WorkspaceSyncProgress::Failed);
            return Err(error);
        }
        let copy_docs = self.copy_docs.snapshot();
        self.control.update(
            docs.iter()
                .chain(&copy_docs)
                .filter_map(|doc| session.doc_address(doc))
                .collect(),
            self.io.can_write(),
        );
        let online = self.active && sends;
        let sync = if online {
            session.poll_web_reconciliation(self.unpushed.keys().map(String::as_str), now);
            let result = self.socket.tick(&mut session, now);
            for address in self.control.take_started_loads() {
                session.record_peer_load_started(&address);
            }
            result
        } else {
            Ok(())
        };
        let persisted = self.persist(&mut session);
        self.sync_progress = if online {
            let progress = session.workspace_sync_progress(docs);
            if (sync.is_err() || persisted.is_err() || self.io.storage_failed())
                && matches!(
                    progress,
                    Some(WorkspaceSyncProgress::Synced | WorkspaceSyncProgress::Syncing { .. })
                )
            {
                Some(WorkspaceSyncProgress::Failed)
            } else if progress == Some(WorkspaceSyncProgress::Synced)
                && matches!(persisted, Ok(true))
            {
                Some(WorkspaceSyncProgress::Syncing {
                    settled: 0,
                    total: 0,
                })
            } else {
                progress
            }
        } else {
            Some(WorkspaceSyncProgress::Offline)
        };
        persisted?;
        sync?;
        if !online {
            return Ok(());
        }
        match session.sync_status() {
            WorkspaceSyncStatus::AuthRequired => Err(RemoteError::SessionExpired.into()),
            WorkspaceSyncStatus::PermissionRevoked => Err(RemoteError::PermissionRevoked.into()),
            _ => Ok(()),
        }
    }

    /// Save the final editor state without driving the network.
    pub(crate) fn flush(&mut self, now: i64) -> ClientResult<()> {
        let shared = self.session.clone();
        let mut session = shared.lock().map_err(Self::lock_error)?;
        flush_pending_updates(&self.editor, &mut session, now)?;
        self.persist(&mut session).map(|_| ())
    }

    /// Queue the replica's writes and report whether the store still has work.
    fn persist(&mut self, session: &mut WorkspaceSession) -> ClientResult<bool> {
        for (update, receipt) in session.drain_web_replica_updates() {
            if let Some(seq) = receipt {
                let required = self.unpushed.entry(update.doc_id.clone()).or_default();
                *required = (*required).max(seq);
            }
            self.pending_ops.push(&storage_op(
                &update.doc_id,
                "bin",
                Uint8Array::from(update.update.as_slice()).into(),
                receipt.is_some(),
            ));
        }
        crate::blobs::queue_blob_writes(session, &self.pending_ops);
        for id in session.drain_pending_deleted_docs() {
            self.unpushed.remove(&id);
            self.pending_ops
                .push(&storage_op(&id, "delete", true.into(), false));
            self.deleted.insert(id);
        }
        let settled = web_acknowledged_docs(session, &self.unpushed);
        let acknowledged = settled
            .iter()
            .map(|id| JsValue::from_str(id))
            .collect::<Array>();
        let settled_deletes = web_acknowledged_deletes(session, &self.deleted);
        let acknowledged_deletes = settled_deletes
            .iter()
            .map(|id| JsValue::from_str(id))
            .collect::<Array>();
        let persist = self
            .io
            .persist(&self.pending_ops, &acknowledged, &acknowledged_deletes);
        self.storage_failed = persist.is_err();
        persist.map_err(|_| ClientError::Store("Cannot save the Web Desktop workspace.".into()))?;
        let pending = self.io.has_pending_storage();
        if !pending {
            session.confirm_web_deletes_persisted();
        }
        self.pending_ops = Array::new();
        for id in settled {
            self.unpushed.remove(&id);
        }
        for id in settled_deletes {
            self.deleted.remove(&id);
        }
        Ok(pending)
    }

    /// Read blobs in each active tab. Only the tab with the write lease uploads them.
    fn tick_blobs(
        &mut self,
        sends: bool,
        ports: &BlobPorts,
        wake: &SyncWake,
        now: i64,
    ) -> Option<RemoteError> {
        let io = self.io.clone();
        let access = if !sends || !self.active {
            BlobSyncAccess::Paused
        } else if io.can_write() {
            BlobSyncAccess::ReadWrite
        } else {
            BlobSyncAccess::ReadOnly
        };
        let waker = tick_waker(wake.clone());
        if access == BlobSyncAccess::ReadWrite {
            self.pending_blob_uploads
                .poll(&io, &self.session, &waker, now);
        }
        let report = self
            .blobs
            .poll(
                &self.session,
                access,
                || (ports(), Box::new(crate::blobs::StoredBlobs(io))),
                &waker,
                now,
            )
            .ok()??;
        if !report.uploaded.is_empty() || !report.fetched.is_empty() {
            waker.wake();
        }
        report
            .stopped
            .filter(|error| *error == RemoteError::PermissionRevoked)
    }

    fn pending(&mut self) -> ClientResult<usize> {
        self.flush(js_sys::Date::now() as i64)?;
        let session = self.session.lock().map_err(Self::lock_error)?;
        let editor = self.editor.lock().map_err(Self::lock_error)?;
        let statuses = session.sync_status();
        let queued = if let WorkspaceSyncStatus::Syncing { pending_updates }
        | WorkspaceSyncStatus::ReconnectScheduled {
            pending_updates, ..
        } = statuses
        {
            pending_updates
        } else {
            0
        };
        Ok(queued
            .max(session.pending_push_doc_ids().len())
            .max(self.unpushed.len().saturating_add(self.deleted.len()))
            .max(usize::from(
                self.io.has_pending_storage() || self.pending_ops.length() != 0,
            ))
            .saturating_add(editor.len()))
    }

    fn collect_write_snapshot(
        &mut self,
        workspace_id: &str,
        out: &mut affine_desktop::cloud::PendingWriteSnapshot,
    ) -> ClientResult<()> {
        out.pending_count = out.pending_count.saturating_add(self.pending()?);
        let session = self.session.lock().map_err(Self::lock_error)?;
        let editor = self.editor.lock().map_err(Self::lock_error)?;
        for (doc_id, rev) in session.open_doc_revisions() {
            out.doc_revisions
                .push((format!("{workspace_id}:{doc_id}"), rev));
        }
        for key in session.unpersisted_blob_keys() {
            out.pending_blobs.push(format!("{workspace_id}:{key}"));
        }
        for id in &self.deleted {
            out.pending_blobs.push(format!("{workspace_id}:del:{id}"));
        }
        if !editor.is_empty() {
            let mut h = if out.editor_fingerprint == 0 {
                0xcbf29ce484222325_u64
            } else {
                out.editor_fingerprint
            };
            for (doc_id, update) in editor.iter() {
                for &b in workspace_id
                    .as_bytes()
                    .iter()
                    .chain(doc_id.as_bytes())
                    .chain(update)
                {
                    h ^= u64::from(b);
                    h = h.wrapping_mul(0x100000001b3);
                }
            }
            out.editor_fingerprint = h.max(1);
        }
        Ok(())
    }
}

fn storage_op(id: &str, key: &str, value: JsValue, local: bool) -> JsValue {
    let op = Object::new();
    let _ = Reflect::set(&op, &"docId".into(), &id.into());
    let _ = Reflect::set(&op, &key.into(), &value);
    if local {
        let _ = Reflect::set(&op, &"local".into(), &true.into());
    }
    op.into()
}

fn decode_frames(io: &WorkspaceIo) -> ClientResult<StoredDocs> {
    io.frames()
        .iter()
        .map(|entry| {
            let entry: Array = entry.dyn_into().map_err(browser_error)?;
            let id = entry
                .get(0)
                .as_string()
                .ok_or_else(|| ClientError::Store("Invalid document key".into()))?;
            let frames: Array = entry.get(1).dyn_into().map_err(browser_error)?;
            Ok((
                id,
                frames
                    .iter()
                    .map(|bytes| Uint8Array::new(&bytes).to_vec())
                    .collect(),
            ))
        })
        .collect()
}

pub(crate) struct WebWorkspaceNameStore {
    pub browser: BrowserCloud,
    pub origin: String,
}

impl WorkspaceNameStore for WebWorkspaceNameStore {
    fn load_scope(&self, scope: &AccountScope) -> BTreeMap<String, String> {
        let mut names = BTreeMap::new();
        if scope.origin.as_str() != self.origin {
            return names;
        }
        let Ok(value) = self.browser.load_workspace_names(&scope.user_id) else {
            return names;
        };
        let Ok(entries) = value.dyn_into::<Array>() else {
            return names;
        };
        for entry in entries.iter() {
            let Ok(pair) = entry.dyn_into::<Array>() else {
                continue;
            };
            if pair.length() != 2 {
                continue;
            }
            if let (Some(id), Some(name)) = (pair.get(0).as_string(), pair.get(1).as_string()) {
                let trimmed = name.trim();
                if !id.is_empty() && !trimmed.is_empty() {
                    names.insert(id, trimmed.to_owned());
                }
            }
        }
        names
    }

    fn save_name(&mut self, scope: &AccountScope, workspace_id: &str, name: &str) {
        if scope.origin.as_str() != self.origin {
            return;
        }
        let _ = self
            .browser
            .save_workspace_name(&scope.user_id, workspace_id, name);
    }

    fn remove_name(&mut self, scope: &AccountScope, workspace_id: &str) {
        if scope.origin.as_str() != self.origin {
            return;
        }
        let _ = self
            .browser
            .remove_workspace_name(&scope.user_id, workspace_id);
    }

    fn clear_scope(&mut self, scope: &AccountScope) {
        if scope.origin.as_str() != self.origin {
            return;
        }
        let _ = self.browser.clear_workspace_names(&scope.user_id);
    }
}

/// The record of the last cloud workspace in `localStorage`.
pub(crate) struct WebLastWorkspace(pub BrowserCloud);

impl LastWorkspaceStore for WebLastWorkspace {
    fn load(&self) -> Option<String> {
        self.0.load_last_workspace()
    }

    fn save(&self, value: Option<&str>) {
        self.0.save_last_workspace(value.map(str::to_owned));
    }
}

pub(crate) struct WebHost {
    pub browser: BrowserCloud,
    pub origin: String,
    pub replicas: Replicas,
    pub notices: SessionNotices,
    pub copy: CopyHost,
    pub sign_out_copies: Vec<WebSignOutCopy>,
    /// The custom events of the connections of every replica.
    pub opaque_events: OpaqueEventHub,
    /// The ports and the clock wake of the blob sync. Only the host of the replica clock has
    /// them.
    pub blob_sync: Option<(BlobPorts, SyncWake)>,
}

impl DesktopCloudHost for WebHost {
    fn web_cookie_scope(&self) -> Option<AccountScope> {
        Some(AccountScope {
            origin: CanonicalOrigin::parse(&self.origin).ok()?,
            user_id: crate::cookie_user_id(self.browser.cookie_account())?,
        })
    }

    fn apply_account_effect(&mut self, effect: AuthEffect, now: i64) -> SourceFuture<'_, ()> {
        Box::pin(async move {
            match effect {
                AuthEffect::ResumeSync { scope, .. } => {
                    for ((account, _), replica) in self.replicas.borrow_mut().iter_mut() {
                        if &scope != account {
                            continue;
                        }
                        let mut session = replica.session.lock().map_err(Replica::lock_error)?;
                        if crate::resumes_replica(replica.active, &session.sync_status()) {
                            replica.active = true;
                            replica.events.set_enabled(true);
                            let _ = replica.socket.resume(&mut session, now);
                        }
                    }
                }
                AuthEffect::StopSync {
                    scope,
                    workspace_id,
                }
                | AuthEffect::Seal {
                    scope,
                    workspace_id,
                } => {
                    let mut replicas = self.replicas.borrow_mut();
                    let mut result = Ok(());
                    for ((account, id), replica) in replicas.iter_mut() {
                        if &scope == account
                            && workspace_id.as_ref().is_none_or(|wanted| wanted == id)
                        {
                            replica.active = false;
                            replica.events.set_enabled(false);
                            let saved = replica.flush(js_sys::Date::now() as i64);
                            let mut session =
                                replica.session.lock().unwrap_or_else(|e| e.into_inner());
                            replica.blobs.stop(Some(&mut session));
                            let stopped = replica.socket.stop(&mut session, now);
                            result = result.and(stopped).and(saved);
                        }
                    }
                    result?;
                }
                AuthEffect::DiscardUnsynced { scope } => {
                    let workspaces = self
                        .replicas
                        .borrow()
                        .keys()
                        .filter(|(account, _)| account == &scope)
                        .cloned()
                        .collect::<Vec<_>>();
                    for key in workspaces {
                        let replica = self.replicas.borrow_mut().remove(&key);
                        if let Some(replica) = replica {
                            JsFuture::from(replica.io.discard().map_err(browser_error)?)
                                .await
                                .map_err(browser_error)?;
                        }
                    }
                }
                AuthEffect::SaveLocalCopy { scope } => {
                    let workspaces = {
                        let mut replicas = self.replicas.borrow_mut();
                        let mut workspaces = Vec::new();
                        for ((account, id), replica) in replicas.iter_mut() {
                            if account == &scope && replica.pending()? > 0 {
                                workspaces.push((id.clone(), replica.session.clone()));
                            }
                        }
                        workspaces
                    };
                    for (id, session) in workspaces {
                        let blobs = self.copy.prepare_local_copy(&scope, &id).await?;
                        let copy = {
                            let session = session.lock().map_err(Replica::lock_error)?;
                            web_sign_out_copy(&session, blobs)?
                        };
                        self.copy
                            .persist_local_copy(
                                &scope,
                                &id,
                                &copy.id,
                                &copy.name,
                                &copy.docs,
                                &copy.blobs,
                            )
                            .await?;
                        self.sign_out_copies.push(copy);
                    }
                }
            }
            Ok(())
        })
    }

    fn pending_changes<'a>(&'a mut self, scope: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async move {
            self.replicas
                .borrow_mut()
                .iter_mut()
                .filter(|((account, _), _)| account == scope)
                .try_fold(0usize, |total, (_, replica)| {
                    Ok(total.saturating_add(replica.pending()?))
                })
        })
    }

    fn pending_write_snapshot<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> SourceFuture<'a, affine_desktop::cloud::PendingWriteSnapshot> {
        Box::pin(async move {
            let mut snap = affine_desktop::cloud::PendingWriteSnapshot::default();
            for ((account, ws_id), replica) in self.replicas.borrow_mut().iter_mut() {
                if account == scope {
                    replica.collect_write_snapshot(ws_id, &mut snap)?;
                }
            }
            Ok(snap)
        })
    }

    fn open_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        Box::pin(async move {
            let key = (scope.clone(), id.to_owned());
            if let Some(replica) = self.replicas.borrow().get(&key) {
                let session = replica.session.lock().map_err(Replica::lock_error)?;
                return Ok(DesktopCloudWorkspace {
                    session: replica.session.clone(),
                    editor_updates: replica.editor.clone(),
                    bucket: affine_desktop::cloud::web::web_cloud_bucket(&session)?,
                });
            }
            let io_value = JsFuture::from(
                self.browser
                    .open_workspace(
                        scope.origin.as_str(),
                        &scope.user_id,
                        id,
                        &cloud_shell_workspace_id(scope, id),
                    )
                    .map_err(browser_error)?,
            )
            .await
            .map_err(browser_error)?;
            let io: WorkspaceIo = into_workspace_io(io_value)?;
            let now = js_sys::Date::now() as i64;
            let open = (|| -> ClientResult<DesktopCloudWorkspace> {
                let unpushed: BTreeMap<_, _> = io
                    .unpushed_docs()
                    .iter()
                    .filter_map(|id| id.as_string().map(|id| (id, 1)))
                    .collect();
                let deleted: BTreeSet<_> = io
                    .pending_deletes()
                    .iter()
                    .filter_map(|id| id.as_string())
                    .collect();
                let replica = web_cloud_workspace(
                    scope,
                    id,
                    decode_frames(&io)?,
                    unpushed.keys().cloned(),
                    deleted.iter().cloned(),
                    now,
                )?;
                let control = PeerControl::default();
                let link = self.opaque_events.link(scope, id);
                let events = link.guard();
                let peer = LegacyDocumentPeer::new(
                    scope.clone(),
                    SpaceKind::Workspace(id.into()),
                    IdConverter::new(id),
                )
                .with_opaque_events(link);
                let mut socket = Socket::new(io.clone(), scope.origin.as_str());
                {
                    let mut session = replica.session.lock().map_err(Replica::lock_error)?;
                    session.bind_document_peer(Box::new(WebPeer::new(
                        peer,
                        control.clone(),
                        scope,
                        id,
                    )))?;
                    let _ = socket.connect_session(&mut session, now);
                }
                self.replicas.borrow_mut().insert(
                    key,
                    Replica {
                        session: replica.session.clone(),
                        editor: replica.editor_updates.clone(),
                        io: io.clone(),
                        control,
                        socket,
                        copy_docs: CopySubscriptions::default(),
                        active: true,
                        events,
                        unpushed,
                        deleted,
                        pending_ops: Array::new(),
                        storage_failed: false,
                        sync_progress: None,
                        blobs: BlobSyncQueue::new(),
                        pending_blob_uploads: Default::default(),
                    },
                );
                Ok(replica)
            })();
            if open.is_err() {
                let _ = io.close();
            }
            let replica = open?;
            crate::blobs::restore_pending_uploads(&io, &replica.session, now).await;
            Ok(replica)
        })
    }

    fn prepare_migration<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        Box::pin(async {
            Err(ClientError::Host(
                "Workspace migration is unavailable in Web Desktop.".into(),
            ))
        })
    }

    fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
        // Keep the redirect empty so `/api/oauth/preflight` accepts proxied page origins.
        Box::pin(async { Ok(String::new()) })
    }

    fn open_authorization_url<'a>(
        &'a mut self,
        url: &'a str,
        state: &'a str,
    ) -> SourceFuture<'a, ()> {
        Box::pin(async move {
            JsFuture::from(self.browser.open_oauth(url, state).map_err(browser_error)?)
                .await
                .map_err(browser_error)?;
            Ok(())
        })
    }

    fn tick_web_workspace(
        &mut self,
        visible: Option<(&AccountScope, &str, &[String])>,
        sends: &dyn Fn(&AccountScope, &str) -> bool,
        now: i64,
    ) -> Vec<(AccountScope, Option<String>, RemoteError)> {
        let mut errors = std::mem::take(&mut *self.notices.borrow_mut());
        if self.replicas.borrow().is_empty() {
            return errors;
        }
        let cookie = self.web_cookie_scope();
        let mut replicas = self.replicas.borrow_mut();
        for ((scope, id), replica) in replicas.iter_mut() {
            let expired = replica.active && cookie.as_ref() != Some(scope);
            if expired {
                replica.active = false;
                replica.events.set_enabled(false);
                // The cookie names another account, or none: the session endpoint decides.
                errors.push((scope.clone(), None, RemoteError::SessionExpired));
            }
            let docs = visible
                .filter(|(account, workspace, _)| *account == scope && *workspace == id)
                .map_or(&[][..], |(_, _, docs)| docs);
            let sending = sends(scope, id);
            let sync = if expired {
                replica.flush(now)
            } else {
                replica.tick_sending(docs, sending, now)
            };
            if let Some((ports, wake)) = &self.blob_sync
                && let Some(error) = replica.tick_blobs(sending && sync.is_ok(), ports, wake, now)
            {
                errors.push((scope.clone(), Some(id.clone()), error));
            }
            if let Err(ClientError::Remote(error)) = sync {
                let workspace = (error != RemoteError::SessionExpired).then(|| id.clone());
                errors.push((scope.clone(), workspace, error));
            }
        }
        errors
    }

    fn visit_workspace_sync_progress(
        &self,
        visit: &mut dyn FnMut(&AccountScope, &str, WorkspaceSyncProgress),
    ) {
        let offline = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("navigator"))
            .and_then(|navigator| js_sys::Reflect::get(&navigator, &JsValue::from_str("onLine")))
            .ok()
            .and_then(|online| online.as_bool())
            == Some(false);
        for ((scope, id), replica) in self.replicas.borrow().iter() {
            let progress = if offline || !replica.active {
                Some(WorkspaceSyncProgress::Offline)
            } else {
                replica.sync_progress
            };
            if let Some(progress) = progress {
                visit(scope, id, progress);
            }
        }
    }

    fn web_workspace_storage_failed(&self) -> bool {
        self.replicas
            .borrow()
            .values()
            .any(|replica| replica.storage_failed || replica.io.storage_failed())
    }

    fn take_web_sign_out_copies(&mut self) -> Vec<WebSignOutCopy> {
        std::mem::take(&mut self.sign_out_copies)
    }

    fn close_web_workspace(&mut self, scope: &AccountScope, id: &str) {
        if let Some(mut replica) = self
            .replicas
            .borrow_mut()
            .remove(&(scope.clone(), id.into()))
        {
            let _ = replica.flush(js_sys::Date::now() as i64);
            let _ = replica.io.close();
        }
    }
}
