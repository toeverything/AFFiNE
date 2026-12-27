//! Active pass polling and visible-document local cache reads for [`BlobSyncQueue`].

use std::{
    borrow::BorrowMut,
    collections::BTreeSet,
    sync::Mutex,
    task::{Context, Poll, Waker},
};

use crate::{
    ClientError, ClientResult,
    blob_ingest::BlobUploadState,
    session::WorkspaceSession,
    space_sync::blob_queue_pass::{BlobDocuments, Ports, RunningPass, VisibleCache, set_state},
};

use super::{BlobPassReport, BlobSyncAccess, BlobSyncQueue};

impl BlobSyncQueue {
    pub(super) fn poll_visible_cache(
        &mut self,
        session: &Mutex<impl BorrowMut<WorkspaceSession>>,
        access: BlobSyncAccess,
        visible: Option<&str>,
        ports: &impl Fn() -> Ports,
        waker: &Waker,
    ) -> ClientResult<(bool, Vec<String>)> {
        let Some(doc) = visible.filter(|_| access != BlobSyncAccess::Paused) else {
            self.visible_cache = None;
            return Ok((true, Vec::new()));
        };
        let lock = || {
            session
                .lock()
                .map_err(|_| ClientError::Store("Cannot read the workspace".into()))
        };
        let mut held = lock()?;
        let workspace: &mut WorkspaceSession = (*held).borrow_mut();
        let Some(scope) = &workspace.sync_scope else {
            self.visible_cache = None;
            return Ok((true, Vec::new()));
        };
        if self.visible_cache.as_ref().is_none_or(|cache| {
            &cache.scope != scope || cache.workspace != workspace.space_id || cache.document != doc
        }) {
            self.visible_cache = Some(VisibleCache {
                scope: scope.clone(),
                workspace: workspace.space_id.clone(),
                document: doc.to_owned(),
                checked: BTreeSet::new(),
                read: None,
            });
        }
        let Some(cache) = &mut self.visible_cache else {
            return Ok((true, Vec::new()));
        };
        let mut cached = Vec::new();
        loop {
            if let Some(read) = cache.read.as_mut() {
                drop(held);
                let result = read.as_mut().poll(&mut Context::from_waker(waker));
                let Poll::Ready(bytes) = result else {
                    return Ok((false, cached));
                };
                cache.read = None;
                held = lock()?;
                let workspace: &mut WorkspaceSession = (*held).borrow_mut();
                if workspace.sync_scope.as_ref() != Some(&cache.scope)
                    || workspace.space_id != cache.workspace
                {
                    self.visible_cache = None;
                    return Ok((false, cached));
                }
                for (key, bytes) in bytes {
                    if workspace.store_fetched_blob(&key, bytes, false) {
                        cached.push(key);
                    }
                }
            }
            let workspace: &mut WorkspaceSession = (*held).borrow_mut();
            let missing = workspace.missing_blobs(Some(doc));
            cache.checked.retain(|key| missing.contains_key(key));
            let keys: Vec<_> = missing
                .into_keys()
                .filter(|key| cache.checked.insert(key.clone()))
                .collect();
            if keys.is_empty() {
                return Ok((true, cached));
            }
            let (_, mut store) = ports();
            cache.read = Some(Box::pin(async move {
                let mut found = Vec::new();
                for key in keys {
                    if let Some(bytes) = store.read_blob(&key).await {
                        found.push((key, bytes));
                    }
                }
                found
            }));
        }
    }

    pub(super) fn poll_documents(
        &mut self,
        session: &Mutex<impl BorrowMut<WorkspaceSession>>,
        access: BlobSyncAccess,
        docs: BlobDocuments<'_>,
        ports_factory: &mut dyn FnMut() -> Option<Ports>,
        waker: &Waker,
        now_ms: i64,
    ) -> ClientResult<Option<BlobPassReport>> {
        let lock = || {
            session
                .lock()
                .map_err(|_| ClientError::Store("Cannot read the workspace".into()))
        };
        if let Some(pass) = &mut self.running {
            let mut session = lock()?;
            let session: &mut WorkspaceSession = (*session).borrow_mut();
            if !pass.belongs_to(session) {
                self.stop_network(None);
                return Ok(None);
            }
            if access == BlobSyncAccess::Paused {
                self.stop_network(Some(session));
                return Ok(None);
            }
            if access == BlobSyncAccess::ReadOnly {
                pass.cancel_active_uploads(session);
            }
            let allow_prefetch = session.can_dispatch_prefetch_tier();
            pass.cancel_disallowed_downloads(session, docs, allow_prefetch);
            if pass.active.is_empty() && !pass.has_queued() {
                self.running = None;
            }
        }
        if access == BlobSyncAccess::Paused {
            return Ok(None);
        }

        let mut report = BlobPassReport::default();
        {
            let mut session = lock()?;
            let session: &mut WorkspaceSession = (*session).borrow_mut();
            let Some(scope) = session.sync_scope.clone() else {
                self.stop_network(None);
                return Ok(None);
            };
            let workspace_id = session.space_id.clone();
            let ws_key = (scope.clone(), workspace_id.clone());
            if self.last_workspace.as_ref() != Some(&ws_key) {
                self.retry.clear();
                self.fetch_retry.clear();
                self.last_workspace = Some(ws_key);
            }
            let allow_prefetch = session.can_dispatch_prefetch_tier();
            if self.running.is_none() {
                let (uploads, foreground_downloads, background_downloads, prefetch_downloads) =
                    self.plan(session, access, docs, now_ms, &mut report, None);
                if !uploads.is_empty()
                    || !foreground_downloads.is_empty()
                    || !background_downloads.is_empty()
                    || !prefetch_downloads.is_empty()
                {
                    let mut pass = RunningPass {
                        scope,
                        workspace_id,
                        session_instance_id: session.blob_prefetch.instance_id,
                        uploads,
                        foreground_downloads,
                        background_downloads,
                        prefetch_downloads,
                        active: Vec::new(),
                        in_flight_keys: BTreeSet::new(),
                        in_flight_bytes: 0,
                        idle_ports: Vec::new(),
                    };
                    pass.fill_slots(session, self.limits, allow_prefetch, ports_factory);
                    if !pass.active.is_empty() {
                        self.running = Some(pass);
                    }
                }
            } else if let Some(mut pass) = self.running.take() {
                pass.reclassify_downloads(docs);
                let (uploads, fg, bg, prefetch) =
                    self.plan(session, access, docs, now_ms, &mut report, Some(&mut pass));
                pass.uploads.extend(uploads);
                pass.foreground_downloads.extend(fg);
                pass.background_downloads.extend(bg);
                pass.prefetch_downloads.extend(prefetch);
                pass.fill_slots(session, self.limits, allow_prefetch, ports_factory);
                if !pass.active.is_empty() {
                    self.running = Some(pass);
                }
            }
        }

        let mut completed = false;
        let mut cx = Context::from_waker(waker);
        while let Some(pass) = self.running.as_mut() {
            let mut ready = Vec::new();
            let mut idx = 0;
            while idx < pass.active.len() {
                if let Poll::Ready((ports, result)) =
                    pass.active[idx].request.as_mut().poll(&mut cx)
                {
                    let finished = pass.active.swap_remove(idx);
                    ready.push((finished.meta, ports, result));
                } else {
                    idx += 1;
                }
            }
            if ready.is_empty() {
                break;
            }
            let mut session = lock()?;
            let session: &mut WorkspaceSession = (*session).borrow_mut();
            let Some(mut pass) = self.running.take().filter(|p| p.belongs_to(session)) else {
                // Workspace or account changed while transfers ran: reject late responses.
                break;
            };
            completed = true;
            // Settle every ready transfer in this turn before acting on any pass-stopping error so
            // sibling upload receipts and downloads are never dropped.
            for (meta, ports, result) in ready {
                pass.in_flight_keys.remove(&meta.key);
                pass.in_flight_bytes = pass.in_flight_bytes.saturating_sub(meta.estimated_bytes);
                pass.idle_ports.push(ports);
                self.apply(
                    session,
                    &pass.scope,
                    &pass.workspace_id,
                    &meta.key,
                    meta.document.as_deref(),
                    meta.tier,
                    result,
                    now_ms,
                    &mut report,
                );
            }
            if report.stopped.is_some() {
                for transfer in pass.active {
                    if transfer.meta.document.is_none() {
                        set_state(session, &transfer.meta.key, BlobUploadState::Queued);
                    }
                }
                break;
            }
            let allow_prefetch = session.can_dispatch_prefetch_tier();
            pass.cancel_disallowed_downloads(session, docs, allow_prefetch);
            pass.fill_slots(session, self.limits, allow_prefetch, ports_factory);
            if !pass.active.is_empty() {
                self.running = Some(pass);
            }
        }
        Ok((completed || report != BlobPassReport::default()).then_some(report))
    }
}
