use std::collections::BTreeSet;

use super::{
    DeferredAfterJoin, DeleteDocMessage, DeleteProtocol, DocLifecycleAction, DocLifecycleMessage,
    InFlightRequest, OfflinePendingUpdate, PendingAck, PendingDelete, SPACE_DELETE_DOC,
    SPACE_DOC_LIFECYCLE, SpaceSyncEngine, SpaceSyncOutbound, SpaceSyncState, StoreResult,
    WebsocketErrorBody, subscriptions::SubscriptionRetry,
};

impl DeleteProtocol {
    pub(super) fn op(self) -> &'static str {
        match self {
            Self::V1 => SPACE_DELETE_DOC,
            Self::V2 => SPACE_DOC_LIFECYCLE,
        }
    }
}

/// An unconfirmed deletion is keyed by the account that requested it and by the local document
/// ID. Another account can edit a document with the same ID, and its writes stay separate.
pub(super) type DeleteKey = (Option<String>, String);

pub(super) struct ShelvedDelete {
    protocol: DeleteProtocol,
    in_flight_ack_id: Option<u64>,
    ack_ids: BTreeSet<u64>,
    wire_id: String,
    pub(super) updates: Vec<OfflinePendingUpdate>,
    pub(super) desired: bool,
    pub(super) joined: bool,
    pub(super) subscription_retry: Option<SubscriptionRetry>,
}

impl ShelvedDelete {
    /// Hold a write until the server confirms or rejects the deletion. Each reconnect can send
    /// the same unpushed write again, so an equal write is kept only once.
    pub(super) fn stash(&mut self, entry: OfflinePendingUpdate) {
        let duplicate = self.updates.iter().any(|held| {
            held.account_id == entry.account_id
                && held.local_seq == entry.local_seq
                && held.intent == entry.intent
                && held.update == entry.update
        });
        if !duplicate {
            self.updates.push(entry);
        }
    }

    fn is_unsent(&self) -> bool {
        self.in_flight_ack_id.is_none() && self.ack_ids.is_empty()
    }
}

impl SpaceSyncEngine {
    /// Request document deletion via `space:delete-doc`.
    pub fn delete_doc(&mut self, doc_id: &str, now_ms: i64) -> StoreResult<u64> {
        self.send_delete(doc_id, DeleteProtocol::V1, now_ms)
    }

    /// Apply a document lifecycle transition via `space:doc-lifecycle`.
    pub fn apply_doc_lifecycle(
        &mut self,
        doc_id: &str,
        lifecycle: DocLifecycleAction,
        now_ms: i64,
    ) -> StoreResult<u64> {
        if lifecycle == DocLifecycleAction::Delete {
            return self.send_delete(doc_id, DeleteProtocol::V2, now_ms);
        }
        self.ensure_ready()?;
        let message = DocLifecycleMessage {
            space_type: self.config.space_type,
            space_id: self.config.space_id.clone(),
            doc_id: self.id_converter.legacy_storage_key(doc_id),
            lifecycle,
            physical_doc_id: None,
        };
        let (ack_id, packet) = self
            .socket_io
            .encode_event_with_ack(SPACE_DOC_LIFECYCLE, serde_json::to_value(message)?)?;
        self.engine_io.send_message(&packet)?;
        self.in_flight.insert(
            ack_id,
            PendingAck {
                sent_at_ms: now_ms,
                request: InFlightRequest::DocLifecycle {
                    doc_id: doc_id.to_owned(),
                    lifecycle,
                },
            },
        );
        self.flush_engine_io_outputs(now_ms);
        Ok(ack_id)
    }

    fn send_delete(
        &mut self,
        doc_id: &str,
        protocol: DeleteProtocol,
        now_ms: i64,
    ) -> StoreResult<u64> {
        self.ensure_ready()?;
        let key = self.active_delete_key(doc_id);
        let (wire_id, protocol) = if let Some(delete) = self.shelved_deletes.get(&key) {
            if let Some(ack_id) = delete.in_flight_ack_id {
                return Ok(ack_id);
            }
            (delete.wire_id.clone(), delete.protocol)
        } else {
            (self.id_converter.legacy_storage_key(doc_id), protocol)
        };
        let payload = match protocol {
            DeleteProtocol::V1 => serde_json::to_value(DeleteDocMessage {
                space_type: self.config.space_type,
                space_id: self.config.space_id.clone(),
                doc_id: wire_id.clone(),
            })?,
            DeleteProtocol::V2 => serde_json::to_value(DocLifecycleMessage {
                space_type: self.config.space_type,
                space_id: self.config.space_id.clone(),
                doc_id: doc_id.to_owned(),
                lifecycle: DocLifecycleAction::Delete,
                physical_doc_id: Some(wire_id.clone()),
            })?,
        };
        let (ack_id, packet) = self
            .socket_io
            .encode_event_with_ack(protocol.op(), payload)?;
        self.engine_io.send_message(&packet)?;
        if let Some(delete) = self.shelved_deletes.get_mut(&key) {
            delete.in_flight_ack_id = Some(ack_id);
            delete.ack_ids.insert(ack_id);
        } else {
            self.shelve_delete(key, wire_id, protocol, ack_id);
        }
        self.in_flight.insert(
            ack_id,
            PendingAck {
                sent_at_ms: now_ms,
                request: InFlightRequest::DeleteDoc {
                    doc_id: doc_id.to_owned(),
                    protocol,
                },
            },
        );
        self.flush_engine_io_outputs(now_ms);
        Ok(ack_id)
    }

    fn shelve_delete(
        &mut self,
        key: DeleteKey,
        wire_id: String,
        protocol: DeleteProtocol,
        ack_id: u64,
    ) {
        let updates = self.take_doc_pushes(&key, &wire_id);
        self.shelved_deletes.insert(
            key,
            ShelvedDelete {
                protocol,
                in_flight_ack_id: Some(ack_id),
                ack_ids: BTreeSet::from([ack_id]),
                updates,
                desired: self.desired_doc_ids.remove(&wire_id),
                joined: self.joined_doc_ids.remove(&wire_id),
                subscription_retry: self.subscription_retries.remove(&wire_id),
                wire_id,
            },
        );
    }

    /// A connection serves one account, and a new connection clears the ACK IDs of the previous
    /// one. Thus every deletion reply and timeout belongs to the active account.
    fn active_delete_key(&self, doc_id: &str) -> DeleteKey {
        (self.config.account_id.clone(), doc_id.to_owned())
    }

    pub(super) fn pending_delete_ack(&self, ack_id: u64) -> Option<InFlightRequest> {
        self.shelved_deletes
            .iter()
            .find_map(|((_, doc_id), delete)| {
                delete
                    .ack_ids
                    .contains(&ack_id)
                    .then(|| InFlightRequest::DeleteDoc {
                        doc_id: doc_id.clone(),
                        protocol: delete.protocol,
                    })
            })
    }

    pub(super) fn note_delete_ack(&mut self, doc_id: &str, ack_id: u64) {
        let key = self.active_delete_key(doc_id);
        if let Some(delete) = self.shelved_deletes.get_mut(&key) {
            delete.ack_ids.remove(&ack_id);
            if delete.in_flight_ack_id == Some(ack_id) {
                delete.in_flight_ack_id = None;
            }
        }
    }

    /// Find the unconfirmed deletion of the active account for a document.
    pub(super) fn active_delete_for_wire_mut(
        &mut self,
        wire_id: &str,
    ) -> Option<&mut ShelvedDelete> {
        let account_id = self.config.account_id.clone();
        self.delete_for_wire_mut(&account_id, wire_id)
    }

    /// Find the unconfirmed deletion of `account_id` for a document.
    pub(super) fn delete_for_wire_mut(
        &mut self,
        account_id: &Option<String>,
        wire_id: &str,
    ) -> Option<&mut ShelvedDelete> {
        let local_id = self.id_converter.local_storage_key(wire_id);
        self.shelved_deletes
            .iter_mut()
            .find(|((account, doc_id), delete)| {
                account == account_id && (*doc_id == local_id || delete.wire_id == wire_id)
            })
            .map(|(_, delete)| delete)
    }

    pub(super) fn finish_deleted_docs(&mut self, doc_ids: &[String], now_ms: i64) {
        let mut leave = Vec::new();
        for doc_id in doc_ids {
            let wire_id = self.id_converter.legacy_storage_key(doc_id);
            let key = self.active_delete_key(doc_id);
            self.take_doc_pushes(&key, &wire_id);
            if let Some(delete) = self.shelved_deletes.remove(&key) {
                if let Some(ack_id) = delete.in_flight_ack_id {
                    self.in_flight.remove(&ack_id);
                }
                if delete.joined {
                    leave.push(delete.wire_id.clone());
                }
                self.left_doc_ids.insert(delete.wire_id);
            }
            self.desired_doc_ids.remove(&wire_id);
            self.subscription_retries.remove(&wire_id);
            if self.joined_doc_ids.remove(&wire_id) {
                leave.push(wire_id.clone());
            }
            self.left_doc_ids.insert(wire_id);
        }
        let _ = self.leave_wire_docs(&leave, now_ms);
    }

    fn restore_delete(&mut self, mut delete: ShelvedDelete) {
        delete
            .updates
            .sort_by(|a, b| (&a.account_id, a.local_seq).cmp(&(&b.account_id, b.local_seq)));
        self.offline_queue.extend(delete.updates);
        if delete.desired {
            if let Some(retry) = delete.subscription_retry {
                self.subscription_retries
                    .insert(delete.wire_id.clone(), retry);
            }
            self.desired_doc_ids.insert(delete.wire_id);
        } else if delete.joined {
            self.joined_doc_ids.insert(delete.wire_id);
        }
    }

    /// Keep every unconfirmed deletion across a lost connection. The server can have deleted the
    /// document before the reply was lost, so the held writes must not reach the server before
    /// the deletion is resolved.
    pub(super) fn reset_deletes_after_disconnect(&mut self) {
        for delete in self.shelved_deletes.values_mut() {
            delete.in_flight_ack_id = None;
            delete.ack_ids.clear();
            delete.joined = false;
        }
    }

    /// Send every unconfirmed deletion of the active account again on a ready connection.
    pub(super) fn replay_shelved_deletes(&mut self, now_ms: i64) {
        let doc_ids: Vec<String> = self
            .shelved_deletes
            .iter()
            .filter(|((account, _), delete)| {
                *account == self.config.account_id && delete.in_flight_ack_id.is_none()
            })
            .map(|((_, doc_id), _)| doc_id.clone())
            .collect();
        for doc_id in doc_ids {
            let wire_id = self.id_converter.legacy_storage_key(&doc_id);
            let key = self.active_delete_key(&doc_id);
            let Some(delete) = self.shelved_deletes.get_mut(&key) else {
                continue;
            };
            delete.wire_id = wire_id;
            let protocol = delete.protocol;
            if self.send_delete(&doc_id, protocol, now_ms).is_err() {
                break;
            }
        }
    }

    pub(super) fn pending_deletes(&self) -> Vec<PendingDelete> {
        self.shelved_deletes
            .iter()
            .map(|((account_id, doc_id), delete)| PendingDelete {
                doc_id: doc_id.clone(),
                protocol: delete.protocol,
                account_id: account_id.clone(),
                desired: delete.desired,
                updates: delete.updates.clone(),
            })
            .collect()
    }

    pub(super) fn restore_pending_delete(&mut self, pending: PendingDelete) {
        let wire_id = self.id_converter.legacy_storage_key(&pending.doc_id);
        let key = (pending.account_id, pending.doc_id);
        let mut updates = self.take_doc_pushes(&key, &wire_id);
        updates.extend(pending.updates);
        let mut delete = ShelvedDelete {
            protocol: pending.protocol,
            in_flight_ack_id: None,
            ack_ids: BTreeSet::new(),
            updates: Vec::with_capacity(updates.len()),
            desired: pending.desired,
            joined: false,
            subscription_retry: None,
            wire_id,
        };
        // Only a deletion of the active account takes over the subscription of its document.
        if key.0 == self.config.account_id {
            delete.desired |= self.desired_doc_ids.remove(&delete.wire_id);
            delete.subscription_retry = self.subscription_retries.remove(&delete.wire_id);
        }
        for entry in updates {
            if entry.account_id == key.0 {
                delete.stash(entry);
            } else {
                self.offline_queue.push_back(entry);
            }
        }
        self.shelved_deletes.insert(key, delete);
    }

    /// Drop the unsent deletions that an explicit discard selects. The discard removed their
    /// held writes before. A dropped deletion does not change the subscriptions of the active
    /// connection, because the discarded account can be a different account.
    pub(super) fn drop_unsent_deletes(&mut self, discards: impl Fn(&DeleteKey) -> bool) {
        let dropped = self
            .shelved_deletes
            .extract_if(.., |key, delete| delete.is_unsent() && discards(key));
        let remaining: Vec<_> = dropped.flat_map(|(_, delete)| delete.updates).collect();
        self.offline_queue.extend(remaining);
    }

    // A different request can still confirm deletion after this request fails.
    fn deletion_result_pending(&self, doc_id: &str) -> bool {
        self.shelved_deletes
            .get(&self.active_delete_key(doc_id))
            .is_some_and(|delete| !delete.ack_ids.is_empty())
    }

    pub(super) fn restore_failed_delete(&mut self, doc_id: &str, now_ms: i64) {
        if !self.deletion_result_pending(doc_id)
            && let Some(delete) = self.shelved_deletes.remove(&self.active_delete_key(doc_id))
        {
            if let Some(at) = delete
                .subscription_retry
                .as_ref()
                .and_then(|retry| retry.at_ms)
                && at > now_ms
            {
                self.outbound
                    .push_back(SpaceSyncOutbound::ScheduleTimerAtMs(at));
            }
            self.restore_delete(delete);
            let _ = self.join_desired_docs(now_ms);
            if self.state == SpaceSyncState::Ready && !self.waiting_for_id_converter {
                self.replay_offline_queue(now_ms);
            }
        }
    }

    pub(super) fn fail_delete_timeout(&mut self, op: &'static str, doc_id: String) {
        let key = self.active_delete_key(&doc_id);
        if let Some(delete) = self.shelved_deletes.get_mut(&key) {
            delete.in_flight_ack_id = None;
        }
        self.emit_request_failed(
            op,
            Some(doc_id),
            "ACK_TIMEOUT".into(),
            "Document deletion ACK timed out".into(),
        );
    }

    pub(super) fn fail_delete_ack(
        &mut self,
        op: &'static str,
        doc_id: String,
        error: WebsocketErrorBody,
        now_ms: i64,
    ) {
        if error.is_auth_required()
            || matches!(
                error.canonical_code(),
                "SPACE_ACCESS_DENIED" | "UNSUPPORTED_CLIENT_VERSION"
            )
        {
            let code = error.auth_or_permission_code().to_owned();
            self.handle_auth_or_permission_pause(
                Some(doc_id.clone()),
                &code,
                error.message.clone(),
                None,
                now_ms,
            );
            self.emit_server_request_failed(op, Some(doc_id), error);
            return;
        }
        self.emit_server_request_failed(op, Some(doc_id.clone()), error);
        self.restore_failed_delete(&doc_id, now_ms);
    }

    /// Take the writes of the account in `key` for the document in `key`. Writes of other
    /// accounts stay where they are.
    fn take_doc_pushes(&mut self, key: &DeleteKey, wire_id: &str) -> Vec<OfflinePendingUpdate> {
        let (account_id, doc_id) = key;
        let targets_doc = |id: &str| id == doc_id || id == wire_id;
        let targets = |entry: &OfflinePendingUpdate| {
            entry.account_id == *account_id && targets_doc(&entry.doc_id)
        };
        let mut updates = Vec::new();
        for (ack_id, pending) in self.in_flight.extract_if(.., |_, pending| {
            matches!(&pending.request, InFlightRequest::PushDocUpdate { entry, wire_doc_id, .. }
                if entry.account_id == *account_id
                    && (targets_doc(&entry.doc_id) || targets_doc(wire_doc_id)))
        }) {
            if let InFlightRequest::PushDocUpdate { entry, .. } = pending.request {
                updates.push((ack_id, entry));
            }
        }
        for (&ack_id, pending) in &mut self.in_flight {
            if let InFlightRequest::JoinDocs { deferred, .. } = &mut pending.request
                && matches!(deferred, Some(DeferredAfterJoin::PushDocUpdate { entry, .. })
                    if targets(entry))
                && let Some(DeferredAfterJoin::PushDocUpdate { entry, .. }) = deferred.take()
            {
                updates.push((ack_id, entry));
            }
        }
        updates.sort_by_key(|(ack_id, _)| *ack_id);
        let (queued, remaining): (Vec<_>, _) = std::mem::take(&mut self.offline_queue)
            .into_iter()
            .partition(|entry| targets(entry));
        self.offline_queue = remaining.into();
        updates
            .into_iter()
            .map(|(_, entry)| entry)
            .chain(queued)
            .collect()
    }
}
