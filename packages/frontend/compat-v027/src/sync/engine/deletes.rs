use std::collections::BTreeSet;

use super::{
    DeferredAfterJoin, DeleteDocMessage, DeleteProtocol, DocLifecycleAction, DocLifecycleMessage,
    InFlightRequest, OfflinePendingUpdate, PendingAck, SPACE_DELETE_DOC, SPACE_DOC_LIFECYCLE,
    SpaceSyncEngine, SpaceSyncOutbound, SpaceSyncState, StoreResult, WebsocketErrorBody,
    subscriptions::SubscriptionRetry,
};

impl DeleteProtocol {
    pub(super) fn op(self) -> &'static str {
        match self {
            Self::V1 => SPACE_DELETE_DOC,
            Self::V2 => SPACE_DOC_LIFECYCLE,
        }
    }
}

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
        let (wire_id, protocol) = if let Some(delete) = self.shelved_deletes.get(doc_id) {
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
        if let Some(delete) = self.shelved_deletes.get_mut(doc_id) {
            delete.in_flight_ack_id = Some(ack_id);
            delete.ack_ids.insert(ack_id);
        } else {
            self.shelve_delete(doc_id, wire_id, protocol, ack_id);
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
        doc_id: &str,
        wire_id: String,
        protocol: DeleteProtocol,
        ack_id: u64,
    ) {
        let updates = self.take_doc_pushes(doc_id, &wire_id);
        self.shelved_deletes.insert(
            doc_id.to_owned(),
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

    pub(super) fn pending_delete_ack(&self, ack_id: u64) -> Option<InFlightRequest> {
        self.shelved_deletes.iter().find_map(|(doc_id, delete)| {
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
        if let Some(delete) = self.shelved_deletes.get_mut(doc_id) {
            delete.ack_ids.remove(&ack_id);
            if delete.in_flight_ack_id == Some(ack_id) {
                delete.in_flight_ack_id = None;
            }
        }
    }

    pub(super) fn delete_for_wire_mut(&mut self, wire_id: &str) -> Option<&mut ShelvedDelete> {
        let local_id = self.id_converter.local_storage_key(wire_id);
        self.shelved_deletes
            .iter_mut()
            .find(|(doc_id, delete)| **doc_id == local_id || delete.wire_id == wire_id)
            .map(|(_, delete)| delete)
    }

    pub(super) fn finish_deleted_docs(&mut self, doc_ids: &[String], now_ms: i64) {
        let mut leave = Vec::new();
        for doc_id in doc_ids {
            let wire_id = self.id_converter.legacy_storage_key(doc_id);
            self.take_doc_pushes(doc_id, &wire_id);
            if let Some(delete) = self.shelved_deletes.remove(doc_id) {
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

    fn restore_delete(&mut self, mut delete: ShelvedDelete, connected: bool) {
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
        } else if connected && delete.joined {
            self.joined_doc_ids.insert(delete.wire_id);
        }
    }

    pub(super) fn restore_deletes_after_disconnect(&mut self) {
        for (_, delete) in std::mem::take(&mut self.shelved_deletes) {
            self.restore_delete(delete, false);
        }
    }

    // A different request can still confirm deletion after this request fails.
    fn deletion_result_pending(&self, doc_id: &str) -> bool {
        self.shelved_deletes
            .get(doc_id)
            .is_some_and(|delete| !delete.ack_ids.is_empty())
    }

    pub(super) fn restore_failed_delete(&mut self, doc_id: &str, now_ms: i64) {
        if !self.deletion_result_pending(doc_id)
            && let Some(delete) = self.shelved_deletes.remove(doc_id)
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
            self.restore_delete(delete, true);
            let _ = self.join_desired_docs(now_ms);
            if self.state == SpaceSyncState::Ready && !self.waiting_for_id_converter {
                self.replay_offline_queue(now_ms);
            }
        }
    }

    pub(super) fn fail_delete_timeout(&mut self, op: &'static str, doc_id: String) {
        if let Some(delete) = self.shelved_deletes.get_mut(&doc_id) {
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
        if error.is_auth_required() && !self.deletion_result_pending(&doc_id) {
            let code = error.auth_or_permission_code().to_owned();
            self.handle_auth_or_permission_pause(
                Some(doc_id.clone()),
                &code,
                error.message.clone(),
                None,
                now_ms,
            );
        }
        self.emit_server_request_failed(op, Some(doc_id.clone()), error);
        self.restore_failed_delete(&doc_id, now_ms);
    }

    fn take_doc_pushes(&mut self, doc_id: &str, wire_id: &str) -> Vec<OfflinePendingUpdate> {
        let targets_doc = |id: &str| id == doc_id || id == wire_id;
        let mut updates = Vec::new();
        for (ack_id, pending) in self.in_flight.extract_if(.., |_, pending| {
            matches!(&pending.request, InFlightRequest::PushDocUpdate { entry, wire_doc_id, .. }
                if targets_doc(&entry.doc_id) || targets_doc(wire_doc_id))
        }) {
            if let InFlightRequest::PushDocUpdate { entry, .. } = pending.request {
                updates.push((ack_id, entry));
            }
        }
        for (&ack_id, pending) in &mut self.in_flight {
            if let InFlightRequest::JoinDocs { deferred, .. } = &mut pending.request
                && matches!(deferred, Some(DeferredAfterJoin::PushDocUpdate { entry, .. })
                    if targets_doc(&entry.doc_id))
                && let Some(DeferredAfterJoin::PushDocUpdate { entry, .. }) = deferred.take()
            {
                updates.push((ack_id, entry));
            }
        }
        updates.sort_by_key(|(ack_id, _)| *ack_id);
        let (queued, remaining): (Vec<_>, _) = std::mem::take(&mut self.offline_queue)
            .into_iter()
            .partition(|entry| targets_doc(&entry.doc_id));
        self.offline_queue = remaining.into();
        updates
            .into_iter()
            .map(|(_, entry)| entry)
            .chain(queued)
            .collect()
    }
}
