use std::collections::BTreeSet;

use super::{
    DeferredAfterJoin, InFlightRequest, LeaveSpaceBatchMessage, OfflinePendingUpdate,
    PushDocIntent, SPACE_JOIN_BATCH_LIMIT, SPACE_LEAVE_BATCH, SpaceSyncEngine, SpaceSyncEvent,
    SpaceSyncState, SpaceType, StoreResult, WebsocketErrorBody, handlers::deferred_doc_id,
};

impl SpaceSyncEngine {
    /// Remember subscriptions across reconnects and join each room at most once per batch.
    pub fn join_docs(&mut self, local_doc_ids: &[&str], now_ms: i64) -> StoreResult<Vec<u64>> {
        for id in local_doc_ids {
            let wire_id = self.id_converter.legacy_storage_key(id);
            self.left_doc_ids.remove(&wire_id);
            self.desired_doc_ids.insert(wire_id);
        }
        self.join_desired_docs(now_ms)
    }

    pub(super) fn join_desired_docs(&mut self, now_ms: i64) -> StoreResult<Vec<u64>> {
        if self.state != SpaceSyncState::Ready {
            return Ok(Vec::new());
        }
        let joining: BTreeSet<_> = self
            .in_flight
            .values()
            .filter_map(|pending| match &pending.request {
                InFlightRequest::JoinDocs { wire_doc_ids, .. } => Some(wire_doc_ids),
                _ => None,
            })
            .flatten()
            .collect();
        let docs: Vec<_> = self
            .desired_doc_ids
            .difference(&self.joined_doc_ids)
            .filter(|id| !joining.contains(id))
            .cloned()
            .collect();
        docs.chunks(SPACE_JOIN_BATCH_LIMIT)
            .map(|ids| self.send_join_docs_batch(ids.to_vec(), None, now_ms))
            .collect()
    }

    pub(super) fn handle_join_permission_error(
        &mut self,
        ack_id: u64,
        wire_doc_ids: &[String],
        deferred: Option<DeferredAfterJoin>,
        error: WebsocketErrorBody,
        now_ms: i64,
    ) {
        let code = error.auth_or_permission_code().to_owned();
        let deferred_doc = deferred_doc_id(deferred.as_ref());
        let denied_wire = error
            .data
            .as_ref()
            .and_then(|data| data.get("docId"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                deferred_doc
                    .as_ref()
                    .map(|id| self.id_converter.legacy_storage_key(id))
            });
        if let Some(wire_id) = denied_wire
            && wire_doc_ids.contains(&wire_id)
            && !matches!(
                code.as_str(),
                "AUTHENTICATION_REQUIRED" | "SPACE_ACCESS_DENIED" | "UNSUPPORTED_CLIENT_VERSION"
            )
            && (self.config.space_type != SpaceType::Workspace
                || wire_id != self.id_converter.legacy_storage_key(&self.config.space_id))
        {
            let doc_id = self.id_converter.local_storage_key(&wire_id);
            let _ = self.leave_docs(std::slice::from_ref(&doc_id), now_ms);
            self.events.push(SpaceSyncEvent::PermissionRevoked {
                doc_id: Some(doc_id.clone()),
                code,
                message: error.message,
            });
            let (rejected, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut self.offline_queue)
                .into_iter()
                .partition(|entry| {
                    entry.doc_id == doc_id && entry.account_id == self.config.account_id
                });
            self.offline_queue = remaining.into();
            self.rejected_updates.extend(rejected);
            match deferred {
                Some(DeferredAfterJoin::PushDocUpdate { entry, .. }) if entry.doc_id == doc_id => {
                    self.rejected_updates.push(entry);
                }
                Some(op) if deferred_doc.as_deref() != Some(&doc_id) => {
                    self.run_deferred_after_join(op, now_ms);
                }
                _ => {}
            }
            let _ = self.join_desired_docs(now_ms);
        } else {
            let failed = match deferred {
                Some(DeferredAfterJoin::PushDocUpdate { entry, .. }) => Some((ack_id, entry)),
                _ => None,
            };
            self.handle_auth_or_permission_pause(
                deferred_doc,
                &code,
                error.message,
                failed,
                now_ms,
            );
        }
    }

    pub fn leave_docs(&mut self, local_ids: &[String], now_ms: i64) -> StoreResult<()> {
        let mut joined = Vec::new();
        for id in local_ids {
            let wire_id = self.id_converter.legacy_storage_key(id);
            self.desired_doc_ids.remove(&wire_id);
            self.left_doc_ids.insert(wire_id.clone());
            if self.joined_doc_ids.remove(&wire_id) {
                joined.push(wire_id);
            }
        }
        self.leave_wire_docs(&joined, now_ms)
    }

    pub(super) fn leave_wire_docs(&mut self, ids: &[String], now_ms: i64) -> StoreResult<()> {
        for chunk in ids.chunks(SPACE_JOIN_BATCH_LIMIT) {
            let message = LeaveSpaceBatchMessage {
                space_type: self.config.space_type,
                space_id: self.config.space_id.clone(),
                doc_ids: chunk.to_vec(),
            };
            let packet = self
                .socket_io
                .encode_event(SPACE_LEAVE_BATCH, serde_json::to_value(message)?)?;
            self.engine_io.send_message(&packet)?;
        }
        self.flush_engine_io_outputs(now_ms);
        Ok(())
    }

    pub fn push_doc_update(
        &mut self,
        doc_id: impl Into<String>,
        update: Vec<u8>,
        intent: PushDocIntent,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.push_doc_update_with_seq(doc_id, update, intent, None, now_ms)
    }

    pub fn push_doc_update_with_seq(
        &mut self,
        doc_id: impl Into<String>,
        update: Vec<u8>,
        intent: PushDocIntent,
        local_seq: Option<u64>,
        now_ms: i64,
    ) -> StoreResult<()> {
        let entry = OfflinePendingUpdate {
            doc_id: doc_id.into(),
            update,
            intent,
            account_id: self.config.account_id.clone(),
            local_seq,
        };
        if self.state == SpaceSyncState::Ready && !self.waiting_for_id_converter {
            self.dispatch_push_doc_update(entry, false, now_ms)
        } else {
            self.offline_queue.push_back(entry);
            Ok(())
        }
    }
}
