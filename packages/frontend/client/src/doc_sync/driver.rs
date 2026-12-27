//! Bidirectional per-document sync event driver for [`WorkspaceSession`].

#[cfg(feature = "cloud-sync")]
use affine_store::{PeerFailureReason, PeerOperation, PeerSyncEvent, PeerSyncState};

#[cfg(feature = "cloud-sync")]
use crate::{ClientError, ClientResult, session::WorkspaceSession};

pub(crate) fn is_non_empty_update(bin: &[u8]) -> bool {
    !bin.is_empty() && bin != [0, 0]
}

#[cfg(feature = "cloud-sync")]
pub(super) enum ManagedDocKind {
    Root,
    Table(affine_store::workspace_db::TableDocId),
    Page,
}

#[cfg(feature = "cloud-sync")]
impl WorkspaceSession {
    /// Ensure an already-hydrated local document has initiated its incremental document load
    /// handshake when connected (`Ready`). Marks `load_in_flight` only after dispatch succeeds.
    pub(crate) fn ensure_loaded_doc_synced(&mut self, doc_id: &str, now_ms: i64) {
        if !self.is_sync_ready()
            || self.doc_sync.is_permanently_deleted(doc_id)
            || self.doc_sync.is_synced(doc_id)
            || self.doc_sync.is_load_in_flight(doc_id)
            || self.doc_sync.is_load_repair_spent(doc_id)
            || (self.doc_sync.is_missing_on_server(doc_id)
                && !self.doc_sync.has_pending_push(doc_id))
        {
            return;
        }
        self.dispatch_incremental_load(doc_id, now_ms);
    }

    /// Request a remote full-document load for an absent local document, deduplicating in-flight
    /// requests while `LoadingRemote` and returning `DocNotFound` when confirmed absent on server.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn request_remote_doc_load<T>(
        &mut self,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<T> {
        if self.doc_address(doc_id).is_none() {
            return Err(ClientError::DocNotFound(doc_id.to_string()));
        }
        let Ok(can_dispatch) = self.doc_sync.begin_remote_load(doc_id) else {
            return Err(ClientError::DocNotFound(doc_id.to_string()));
        };
        if self.doc_sync.is_load_repair_spent(doc_id) && can_dispatch {
            return Err(ClientError::Store(format!(
                "the server sent no valid content of `{doc_id}`"
            )));
        }
        if can_dispatch {
            self.dispatch_incremental_load(doc_id, now_ms);
        }
        Err(ClientError::DocumentLoading(doc_id.to_string()))
    }

    pub(crate) fn poll_invalidation_repair(&mut self, now_ms: i64) {
        self.catalog_inventory_due(now_ms);
        if let Some(sync) = &mut self.sync
            && sync.state() == PeerSyncState::Ready
            && self.doc_sync.take_due_invalidation_repair(now_ms)
        {
            if sync.request_inventory(now_ms).is_ok() {
                self.doc_sync.on_invalidation_repair_started();
            } else {
                self.doc_sync.on_doc_invalidated(now_ms);
            }
        }
    }

    pub(crate) fn process_sync_events(&mut self, now_ms: i64) -> ClientResult<Vec<PeerSyncEvent>> {
        let Some(sync) = &mut self.sync else {
            return Ok(Vec::new());
        };
        let events = sync.drain_events();
        let mut first_err: Option<ClientError> = None;
        for ev in &events {
            if let Some(peer) = self.sync.as_deref_mut() {
                self.awareness.on_event(peer, ev, now_ms);
            }
            let res: ClientResult<()> = match ev {
                PeerSyncEvent::Ready => {
                    self.catalog_connected(now_ms);
                    self.handle_joined(now_ms);
                    Ok(())
                }
                PeerSyncEvent::Loaded {
                    address,
                    diff,
                    timestamp_ms,
                } => {
                    let Some(id) = self.local_peer_id(address) else {
                        continue;
                    };
                    if self.catalog_terminal(&id, Some((diff, *timestamp_ms)), None, now_ms) {
                        continue;
                    }
                    let applied = self.handle_doc_loaded(
                        &id,
                        &diff.update_v1,
                        &diff.state_vector_v1,
                        *timestamp_ms,
                        now_ms,
                    );
                    if applied.is_ok() {
                        self.catalog_foreground_applied(&id, *timestamp_ms);
                    }
                    applied
                }
                PeerSyncEvent::Missing { address } => {
                    let Some(id) = self.local_peer_id(address) else {
                        continue;
                    };
                    if self.catalog_terminal(&id, None, None, now_ms) {
                        continue;
                    }
                    self.handle_doc_not_found(&id, now_ms)
                }
                PeerSyncEvent::Committed {
                    receipt,
                    timestamp_ms,
                } => {
                    let Some(id) = self.local_peer_id(&receipt.address) else {
                        continue;
                    };
                    let pending = self
                        .doc_sync
                        .entry(&id)
                        .is_some_and(|entry| entry.in_flight_pushes.contains(&receipt.seq.0));
                    self.doc_sync
                        .on_doc_update_pushed(&id, receipt.seq.0, *timestamp_ms);
                    if pending && !self.doc_sync.has_pending_push(&id) {
                        self.catalog_foreground_applied(&id, *timestamp_ms);
                        self.doc_sync.catalog.enqueue(&id, super::catalog::READY_AT);
                    }
                    Ok(())
                }
                PeerSyncEvent::Inventory { timestamps } => {
                    let timestamps = timestamps
                        .iter()
                        .filter_map(|(address, time)| {
                            self.local_peer_id(address).map(|id| (id, *time))
                        })
                        .collect();
                    self.catalog_inventory(&timestamps, now_ms);
                    self.handle_doc_timestamps_loaded(&timestamps, now_ms);
                    Ok(())
                }
                PeerSyncEvent::Deleted { addresses } => {
                    for address in addresses {
                        if let Some(id) = self.local_peer_id(address) {
                            self.doc_sync.mark_delete_acked(&id);
                        }
                    }
                    Ok(())
                }
                PeerSyncEvent::Updated {
                    address,
                    updates_v1,
                    timestamp_ms,
                } => {
                    let Some(id) = self.local_peer_id(address) else {
                        continue;
                    };
                    if self.doc_sync.catalog.web_waiting_for_disk.contains(&id) {
                        self.doc_sync.entry_mut(&id).subscription_gap = true;
                        continue;
                    }
                    if self.catalog_background_update(&id, now_ms) {
                        continue;
                    }
                    let applied =
                        self.handle_remote_doc_updates(&id, updates_v1, *timestamp_ms, now_ms);
                    if applied.is_ok() {
                        self.catalog_foreground_applied(&id, *timestamp_ms);
                    }
                    applied
                }
                PeerSyncEvent::Invalidated { inventory_changed } => {
                    if self.doc_sync.catalog.enabled || !*inventory_changed {
                        self.catalog_doc_invalidated(now_ms);
                    }
                    Ok(())
                }
                PeerSyncEvent::RequestFailed {
                    operation,
                    address,
                    reason,
                } => {
                    let id = address
                        .as_ref()
                        .and_then(|address| self.local_peer_id(address));
                    if matches!(operation, PeerOperation::Load | PeerOperation::Subscribe)
                        && let Some(id) = &id
                    {
                        self.doc_sync.on_load_failed(id, reason, now_ms);
                        if (*operation == PeerOperation::Load
                            || !self.doc_sync.catalog.permission_blocked.contains(id))
                            && self.catalog_terminal(id, None, Some(reason), now_ms)
                        {
                            continue;
                        }
                    }
                    // An adapter reports an answer that it cannot decode as a failed load. Such
                    // an answer to a diff gets the same one full load as other bad answers.
                    let damaged = id.as_deref().filter(|id| {
                        *operation == PeerOperation::Load
                            && *reason == PeerFailureReason::Protocol
                            && self.doc_sync.is_load_in_flight(id)
                    });
                    let repair = damaged.is_some_and(|id| {
                        !self.doc_sync.is_load_repair_spent(id)
                            && self.local_state_vector_for_doc(id).is_some()
                    });
                    self.handle_request_failed(*operation, id.as_deref(), reason, now_ms);
                    if let Some(id) = damaged {
                        self.doc_sync.take_load_repair(id);
                        if repair {
                            self.trigger_reconcile_after_remote_error(id, now_ms);
                        } else {
                            self.doc_sync.spend_due_load_repair(id);
                        }
                    }
                    Ok(())
                }
                PeerSyncEvent::PermissionRevoked { address } => {
                    if address.is_none() || self.catalog_permission_revoked() {
                        self.catalog_end_connection(Some(true));
                    }
                    // The connection can be gone already when the event comes.
                    if let Some(id) = address
                        .as_ref()
                        .and_then(|address| self.local_peer_id(address))
                    {
                        self.catalog_revoke_document(&id);
                        self.unopened_unpushed_docs.remove(&id);
                    }
                    if !self.is_sync_ready() {
                        self.doc_sync.on_disconnected();
                    }
                    Ok(())
                }
                PeerSyncEvent::Disconnected | PeerSyncEvent::AuthRequired { .. } => {
                    self.catalog_end_connection(
                        matches!(ev, PeerSyncEvent::AuthRequired { .. }).then_some(false),
                    );
                    self.doc_sync.on_disconnected();
                    Ok(())
                }
                PeerSyncEvent::Unsubscribed { addresses } => {
                    for address in addresses {
                        if let Some(id) = self.local_peer_id(address) {
                            self.doc_sync.on_unsubscribed(&id);
                        }
                    }
                    Ok(())
                }
                PeerSyncEvent::Subscribed { .. }
                | PeerSyncEvent::AwarenessRequested { .. }
                | PeerSyncEvent::Awareness { .. } => Ok(()),
            };
            if let Err(err) = res
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        if let Some(peer) = self.sync.as_deref_mut() {
            self.awareness.tick(peer, now_ms);
        }
        // A receipt lets the updates that waited for it go out in the same flush.
        self.release_held_pushes(now_ms);
        self.poll_limited_loads(now_ms);
        let catalog = self.poll_catalog(now_ms);
        if let Some(err) = first_err {
            return Err(err);
        }
        catalog?;
        Ok(events)
    }

    pub(super) fn dispatch_pending_deletes(&mut self, now_ms: i64, retry_failed: bool) {
        for doc_id in self.doc_sync.pending_delete_doc_ids_to_dispatch() {
            if (retry_failed || !self.doc_sync.progress_write_failed(&doc_id))
                && let Some(address) = self.doc_address(&doc_id)
                && let Some(peer) = &mut self.sync
                && peer.delete(address, now_ms).is_ok()
            {
                self.doc_sync.mark_delete_in_flight(&doc_id);
            }
        }
    }

    fn handle_joined(&mut self, now_ms: i64) {
        self.dispatch_pending_deletes(now_ms, true);
        let root_id = self.space_id.clone();
        if !self.doc_sync.is_load_in_flight(&root_id) {
            self.dispatch_incremental_load(&root_id, now_ms);
        }
        for table_doc_id in self.managed_workspace_table_ids() {
            if !self.doc_sync.is_load_in_flight(&table_doc_id)
                && !self.doc_sync.is_synced(&table_doc_id)
            {
                self.dispatch_incremental_load(&table_doc_id, now_ms);
            }
        }
        for doc_id in self.doc_sync.loading_doc_ids_to_dispatch() {
            if !self.doc_sync.is_load_in_flight(&doc_id) {
                self.dispatch_incremental_load(&doc_id, now_ms);
            }
        }
        let open_ids: Vec<String> = self.open_docs.keys().cloned().collect();
        for doc_id in open_ids {
            self.ensure_loaded_doc_synced(&doc_id, now_ms);
        }
        // An unopened subdoc reconciles once `SqliteWorkspaceStore::flush_session_mutations`
        // loads it.
        for doc_id in self.doc_sync.pending_push_doc_ids() {
            if self.has_local_state(&doc_id) {
                self.ensure_loaded_doc_synced(&doc_id, now_ms);
            }
        }
    }
}
