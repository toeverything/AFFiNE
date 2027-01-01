mod lazy_load;
mod persistence;
mod preferences;

pub(crate) use lazy_load::read_stored_docs;
pub(crate) use preferences::{WebLastWorkspace, WebWorkspaceNameStore};

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{Arc, Mutex},
    task::Waker,
};

use affine_client::{
    ClientError, ClientResult, WorkspaceSession, WorkspaceSyncProgress, WorkspaceSyncStatus,
    auth::AuthEffect,
    doc_sync::SyncWake,
    enable_cloud::SourceFuture,
    remote::{BlobPort, OpaqueEventHub, OpaqueLinkGuard, RemoteError},
    space_sync::{
        BlobPersistTracker, BlobSyncAccess, BlobSyncQueue, WEB_FETCHED_BLOB_BUDGET_BYTES,
        tick_waker,
    },
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_desktop::{
    StoredDocs,
    cloud::{
        AccountScope, CanonicalOrigin, DesktopCloudHost, DesktopCloudWorkspace,
        DesktopLocalCopyHost, DesktopMigration, IdConverter, SpaceKind, cloud_shell_workspace_id,
        web::{WebSignOutCopy, web_cloud_workspace, web_sign_out_copy_with_cold_docs},
    },
    doc_store::{PendingUpdates, flush_pending_updates, merge_pending_updates},
};
use js_sys::{Array, Uint8Array};
use wasm_bindgen::{JsCast as _, prelude::*};
use wasm_bindgen_futures::JsFuture;

use crate::{
    copy::CopyHost,
    copy_subscriptions::CopySubscriptions,
    open_flight::{FlightEntry, FlightOutcome, OpenFlight},
    peer::{PeerControl, WebPeer},
    ports::SessionNotices,
    socket::{BrowserCloud, Socket, WorkspaceIo, browser_error, into_workspace_io},
};

use self::{lazy_load::LazyDocs, persistence::DocWrites};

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
    lazy: LazyDocs,
    doc_writes: DocWrites,
    pending_ops: Array,
    storage_failed: bool,
    sync_progress: Option<WorkspaceSyncProgress>,
    /// The blob uploads and downloads of the replica.
    blobs: BlobSyncQueue,
    blob_persist: BlobPersistTracker,
    pending_blob_uploads: crate::blobs::PendingUploads,
    prefetch_guards: crate::blobs::WebPrefetchGuards,
}

/// Makes the blob port of a replica pass.
pub(crate) type BlobPorts = Rc<dyn Fn() -> Box<dyn BlobPort>>;

impl Replica {
    fn lock_error<T>(_: T) -> ClientError {
        ClientError::Store("Cannot read the workspace replica".into())
    }

    pub(crate) fn tick(&mut self, docs: &[String], now: i64, waker: &Waker) -> ClientResult<()> {
        self.tick_sending(docs, true, now, waker)
    }

    /// Merge the editor queue, exchange frames when `sends`, and write the result to the store.
    fn tick_sending(
        &mut self,
        docs: &[String],
        sends: bool,
        now: i64,
        waker: &Waker,
    ) -> ClientResult<()> {
        let shared = self.session.clone();
        let mut session = shared.lock().map_err(Self::lock_error)?;
        if let Err(error) = merge_pending_updates(&self.editor, &mut session, now) {
            self.sync_progress = Some(WorkspaceSyncProgress::Failed);
            return Err(error);
        }
        let mut foreground = self.copy_docs.snapshot();
        foreground.extend(docs.iter().cloned());
        let addresses: Vec<_> = foreground
            .iter()
            .filter_map(|id| session.doc_address(id))
            .collect();
        session.set_pinned_open_docs(foreground.iter().cloned());
        for id in &foreground {
            if session.is_doc_loaded(id) {
                session.touch_open_doc(id);
            }
        }
        session.set_catalog_foreground(&addresses);
        let online = self.active && sends;
        let leader = online && self.io.can_write();
        self.doc_writes
            .queue_updates(&mut session, &self.pending_ops);
        if self.active {
            self.doc_writes.confirm(&self.io, &mut session, now);
            for doc in self
                .lazy
                .poll(&self.io, &mut session, &foreground, leader, now, waker)
            {
                self.doc_writes.recover(&mut session, &mut self.lazy, doc);
            }
        } else {
            self.lazy.pause();
        }
        let local_reads = foreground
            .iter()
            .map(String::as_str)
            .chain(self.lazy.pending_ids())
            .filter(|id| {
                self.lazy
                    .waiting_for_doc(&self.io, &session, id, foreground.contains(*id))
            })
            .map(str::to_owned)
            .collect();
        session.set_web_local_read_barrier(local_reads);
        self.control.update(
            addresses.iter().cloned().collect(),
            leader
                && self.lazy.scan_current(&self.io)
                && !self.io.has_pending_storage()
                && self.pending_ops.length() == 0,
        );
        let sync = if online {
            for id in &foreground {
                if !self.lazy.waiting_for_doc(&self.io, &session, id, true)
                    && let Some(address) = session.doc_address(id)
                {
                    session.request_foreground_doc(&address, now);
                }
            }
            if leader && self.lazy.scan_current(&self.io) {
                session.poll_web_reconciliation(self.doc_writes.dirty_ids(), now);
            }
            self.socket.tick(&mut session, now)
        } else {
            Ok(())
        };
        let persisted = self.persist(&mut session, now);
        if !self.io.has_pending_storage() && !self.io.storage_failed() {
            session.release_settled_unopened_docs();
            session.evict_idle_open_docs();
        }
        self.sync_progress = if online {
            let unresolved = self
                .pending_document_count()
                .max(usize::from(!self.lazy.scan_current(&self.io)));
            let progress = session.workspace_sync_progress(docs).map(|progress| {
                if unresolved != 0 && progress == WorkspaceSyncProgress::Synced {
                    WorkspaceSyncProgress::Syncing {
                        settled: 0,
                        total: unresolved,
                    }
                } else {
                    progress
                }
            });
            crate::replica_sync_progress(
                self.sync_progress,
                progress,
                matches!(persisted, Ok(true)),
                sync.is_err()
                    || persisted.is_err()
                    || self.io.storage_failed()
                    || self.lazy.failed(),
            )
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
        self.persist(&mut session, now).map(|_| ())
    }

    /// Queue the replica's writes and report whether the store still has work.
    fn persist(&mut self, session: &mut WorkspaceSession, now: i64) -> ClientResult<bool> {
        let generation = self.blob_persist.generation();
        self.blob_persist.reconcile(
            session,
            generation,
            u64::from(self.io.committed_writes()),
            self.io.has_pending_storage(),
            self.io.storage_failed(),
        );
        self.doc_writes.confirm(&self.io, session, now);
        self.doc_writes.queue_updates(session, &self.pending_ops);
        self.doc_writes
            .queue_catalog(&self.io, session, &self.pending_ops);
        let ops_before = self.pending_ops.length();
        let blob_batch = crate::blobs::take_blob_write_ops(session, &self.pending_ops);
        let (settled, acknowledged, settled_deletes, acknowledged_deletes) =
            self.doc_writes.acknowledgements(session);
        let persist = self
            .io
            .persist(&self.pending_ops, &acknowledged, &acknowledged_deletes);
        self.storage_failed = persist.is_err();
        if persist.is_err() {
            self.pending_ops.set_length(ops_before);
            session.rollback_blob_writes(&blob_batch);
            return Err(ClientError::Store(
                "Cannot save the Web Desktop workspace.".into(),
            ));
        }
        if !blob_batch.is_empty() {
            let target_seq =
                u64::from(self.io.committed_writes()) + u64::from(self.io.pending_writes());
            self.blob_persist
                .record_queued(generation, target_seq, blob_batch);
        }
        let pending = self.io.has_pending_storage();
        self.blob_persist.reconcile(
            session,
            generation,
            u64::from(self.io.committed_writes()),
            pending,
            self.io.storage_failed(),
        );
        if !pending {
            session.confirm_web_deletes_persisted();
        }
        self.pending_ops = Array::new();
        self.doc_writes
            .queued_acknowledgements(&mut self.lazy, settled, settled_deletes);
        Ok(pending)
    }

    /// Read blobs in each active tab. Only the tab with the write lease uploads them.
    fn tick_blobs(
        &mut self,
        docs: &[String],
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
        if let Ok(mut session) = self.session.lock() {
            session.set_pinned_blob_docs(docs.iter().cloned());
        }
        let waker = tick_waker(wake.clone());
        if access == BlobSyncAccess::ReadWrite {
            self.pending_blob_uploads
                .poll(&io, &self.session, &waker, now);
        }
        self.prefetch_guards.poll(&io, &self.session, &waker);
        let foreground = docs.first().map(String::as_str);
        let report = self
            .blobs
            .poll_concurrent(
                &self.session,
                access,
                foreground,
                || (ports(), Box::new(crate::blobs::StoredBlobs(io.clone()))),
                &waker,
                now,
            )
            .ok()??;
        if !report.uploaded.is_empty()
            || !report.fetched.is_empty()
            || !report.prefetched.is_empty()
        {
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
        let queued = session.sync_status().pending_count();
        Ok(queued
            .max(session.pending_push_doc_ids().len())
            .max(self.pending_document_count())
            .max(usize::from(
                self.io.has_pending_storage()
                    || self.pending_ops.length() != 0
                    || !self.lazy.scan_current(&self.io),
            ))
            .saturating_add(editor.len()))
    }

    fn pending_document_count(&self) -> usize {
        self.lazy
            .pending_ids()
            .chain(self.doc_writes.pending_ids())
            .collect::<BTreeSet<_>>()
            .len()
    }

    fn collect_write_snapshot(
        &mut self,
        workspace_id: &str,
        out: &mut affine_desktop::cloud::PendingWriteSnapshot,
    ) -> ClientResult<()> {
        out.pending_count = out.pending_count.saturating_add(self.pending()?);
        let session = self.session.lock().map_err(Self::lock_error)?;
        let editor = self.editor.lock().map_err(Self::lock_error)?;
        for (doc_id, seq) in session.local_write_seqs() {
            out.doc_revisions
                .push((format!("{workspace_id}:{doc_id}"), seq));
        }
        for key in session.unpersisted_blob_keys() {
            out.pending_blobs.push(format!("{workspace_id}:{key}"));
        }
        for id in self.doc_writes.delete_ids() {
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

pub(crate) struct WebHost {
    pub browser: BrowserCloud,
    pub origin: String,
    pub replicas: Replicas,
    pub opening: OpenFlight<Key>,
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
                        let prepared = self.copy.prepare_local_copy_bundle(&scope, &id).await?;
                        let copy = {
                            let session = session.lock().map_err(Replica::lock_error)?;
                            web_sign_out_copy_with_cold_docs(
                                &session,
                                prepared.docs,
                                prepared.blobs,
                            )?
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
            let existing = || -> ClientResult<Option<DesktopCloudWorkspace>> {
                let replicas = self.replicas.borrow();
                let Some(replica) = replicas.get(&key) else {
                    return Ok(None);
                };
                let session = replica.session.lock().map_err(Replica::lock_error)?;
                Ok(Some(DesktopCloudWorkspace {
                    session: replica.session.clone(),
                    editor_updates: replica.editor.clone(),
                    bucket: affine_desktop::cloud::web::web_cloud_bucket(&session)?,
                }))
            };
            let guard = loop {
                if let Some(workspace) = existing()? {
                    return Ok(workspace);
                }
                match self.opening.enter(key.clone()) {
                    FlightEntry::Leader(guard) => break guard,
                    FlightEntry::Wait(waiter) => match waiter.await {
                        FlightOutcome::Ok => {
                            if let Some(workspace) = existing()? {
                                return Ok(workspace);
                            }
                        }
                        FlightOutcome::Err(message) => return Err(ClientError::Host(message)),
                        FlightOutcome::Cancelled => {}
                    },
                }
            };
            let result: ClientResult<DesktopCloudWorkspace> = async {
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
                    let pending = io
                        .unpushed_docs()
                        .iter()
                        .chain(io.pending_deletes().iter())
                        .filter_map(|id| id.as_string())
                        .collect();
                    let replica = web_cloud_workspace(scope, id, decode_frames(&io)?, [], [], now)?;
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
                        session.set_fetched_blob_budget(WEB_FETCHED_BLOB_BUDGET_BYTES);
                        crate::blobs::configure_web_prefetch(&mut session);
                        session.bind_document_peer(Box::new(WebPeer::new(
                            peer,
                            control.clone(),
                            scope,
                            id,
                        )))?;
                        session.enable_durable_doc_eviction(true);
                        session.enable_catalog_sync(io.pulled_clocks().iter().filter_map(|row| {
                            let row = Array::from(&row);
                            Some((row.get(0).as_string()?, row.get(1).as_f64()? as i64))
                        }));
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
                            lazy: LazyDocs::new(pending),
                            doc_writes: Default::default(),
                            pending_ops: Array::new(),
                            storage_failed: false,
                            sync_progress: None,
                            blobs: BlobSyncQueue::new(),
                            blob_persist: BlobPersistTracker::new(1),
                            pending_blob_uploads: Default::default(),
                            prefetch_guards: Default::default(),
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
            }
            .await;
            guard.finish(result.as_ref().map(|_| ()).map_err(ToString::to_string));
            result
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
                replica.tick_sending(docs, sending, now, &self.copy.waker)
            };
            if let Some((ports, wake)) = &self.blob_sync
                && let Some(error) =
                    replica.tick_blobs(docs, sending && sync.is_ok(), ports, wake, now)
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
