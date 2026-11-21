use std::collections::VecDeque;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

use super::{
    DeferredAfterJoin, InFlightRequest, OfflinePendingUpdate, PendingAck, PushDocIntent,
    PushDocUpdateMessage, SPACE_PUSH_DOC_UPDATE, SpaceSyncEngine, SpaceSyncOutbound,
    SpaceSyncState, StoreResult, SyncEngineSnapshot,
};

impl SpaceSyncEngine {
    pub(crate) fn pending_pushes(&self) -> usize {
        self.offline_queue.len()
            + self
                .shelved_deletes
                .values()
                .map(|delete| delete.updates.len())
                .sum::<usize>()
            + self
                .in_flight
                .values()
                .filter(|pending| {
                    matches!(
                        pending.request,
                        InFlightRequest::PushDocUpdate { .. }
                            | InFlightRequest::JoinDocs {
                                deferred: Some(DeferredAfterJoin::PushDocUpdate { .. }),
                                ..
                            }
                    )
                })
                .count()
    }

    /// Snapshot the offline queue for persistence across restarts.
    pub fn offline_queue(&self) -> &VecDeque<OfflinePendingUpdate> {
        &self.offline_queue
    }

    /// Build a serializable snapshot of all unsynced writes (unacknowledged in-flight pushes and
    /// waiting-for-join deferred pushes in send order, followed by `offline_queue`), preserving
    /// each write's `account_id`. Unconfirmed deletions go in `pending_deletes` together with the
    /// writes that they hold.
    ///
    /// Document-level `rejected_updates` are intentionally excluded so permission-denied writes
    /// are not replayed across restarts; hosts inspect or drain them via [`Self::rejected_updates`]
    /// and [`Self::drain_rejected_updates`] when handling `PermissionRevoked`.
    pub fn snapshot(&self) -> SyncEngineSnapshot {
        let mut queue = Vec::with_capacity(self.in_flight.len() + self.offline_queue.len());
        for pending in self.in_flight.values() {
            match &pending.request {
                InFlightRequest::PushDocUpdate { entry, .. }
                | InFlightRequest::JoinDocs {
                    deferred: Some(DeferredAfterJoin::PushDocUpdate { entry, .. }),
                    ..
                } => {
                    queue.push(entry.clone());
                }
                _ => {}
            }
        }
        queue.extend(self.offline_queue.iter().cloned());
        SyncEngineSnapshot {
            offline_queue: queue,
            pending_deletes: self.pending_deletes(),
        }
    }

    /// Restore a previously persisted snapshot before connecting.
    pub fn restore_snapshot(&mut self, snapshot: SyncEngineSnapshot) {
        for pending in snapshot.pending_deletes {
            self.restore_pending_delete(pending);
        }
        self.restore_offline_queue(snapshot.offline_queue);
    }

    /// Restore a previously persisted offline queue before connecting.
    pub fn restore_offline_queue(&mut self, pending: Vec<OfflinePendingUpdate>) {
        for entry in pending {
            self.queue_push(entry);
        }
    }

    /// Explicitly discard queued offline writes and unsent deletions belonging to `account_id`.
    pub fn discard_offline_writes_for_account(&mut self, account_id: Option<&str>) -> usize {
        let discarded =
            self.discard_queued_pushes(|entry| entry.account_id.as_deref() == account_id);
        self.drop_unsent_deletes(|(account, _)| account.as_deref() == account_id);
        discarded
    }

    /// Discard the queued writes and the unsent deletion of the active account for a document.
    /// Writes and deletions of other accounts stay.
    pub fn discard_offline_writes_for_doc(&mut self, doc_id: &str) -> usize {
        let wire_id = self.id_converter.legacy_storage_key(doc_id);
        let account_id = self.config.account_id.clone();
        let discarded = self.discard_queued_pushes(|entry| {
            entry.account_id == account_id && (entry.doc_id == doc_id || entry.doc_id == wire_id)
        });
        self.drop_unsent_deletes(|key| key.0 == account_id && key.1 == doc_id);
        discarded
    }

    fn discard_queued_pushes(&mut self, matches: impl Fn(&OfflinePendingUpdate) -> bool) -> usize {
        let before = self.offline_queue.len();
        self.offline_queue.retain(|entry| !matches(entry));
        let mut discarded = before - self.offline_queue.len();
        for delete in self.shelved_deletes.values_mut() {
            let before = delete.updates.len();
            delete.updates.retain(|entry| !matches(entry));
            discarded += before - delete.updates.len();
        }
        discarded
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
            self.queue_push(entry);
            Ok(())
        }
    }

    fn queue_push(&mut self, entry: OfflinePendingUpdate) {
        let wire_id = self.id_converter.legacy_storage_key(&entry.doc_id);
        if let Some(delete) = self.delete_for_wire_mut(&entry.account_id, &wire_id) {
            delete.stash(entry);
        } else {
            self.offline_queue.push_back(entry);
        }
    }

    pub(super) fn dispatch_push_doc_update(
        &mut self,
        entry: OfflinePendingUpdate,
        retried_not_in_space: bool,
        now_ms: i64,
    ) -> StoreResult<()> {
        let wire_doc_id = self.id_converter.legacy_storage_key(&entry.doc_id);
        if let Some(delete) = self.delete_for_wire_mut(&entry.account_id, &wire_doc_id) {
            delete.stash(entry);
            return Ok(());
        }
        if self
            .next_offline_retry_at_ms
            .is_some_and(|retry_at| now_ms < retry_at)
        {
            self.offline_queue.push_back(entry);
            return Ok(());
        }
        let needs_join = (retried_not_in_space
            || (self.config.protocol_version != 1 && entry.intent == PushDocIntent::Update))
            && !self.joined_doc_ids.contains(&wire_doc_id);
        if needs_join {
            self.send_join_docs_batch(
                vec![wire_doc_id],
                Some(DeferredAfterJoin::PushDocUpdate {
                    entry,
                    retried_not_in_space,
                }),
                now_ms,
            )?;
            return Ok(());
        }
        let intent = if self.config.protocol_version == 1 {
            PushDocIntent::Create
        } else {
            entry.intent
        };
        let msg = PushDocUpdateMessage {
            space_type: self.config.space_type,
            space_id: self.config.space_id.clone(),
            doc_id: wire_doc_id.clone(),
            update: BASE64.encode(&entry.update),
            intent,
        };
        let (ack_id, pkt) = self
            .socket_io
            .encode_event_with_ack(SPACE_PUSH_DOC_UPDATE, serde_json::to_value(msg)?)?;
        self.in_flight.insert(
            ack_id,
            PendingAck {
                sent_at_ms: now_ms,
                request: InFlightRequest::PushDocUpdate {
                    entry,
                    wire_doc_id,
                    retried_not_in_space,
                },
            },
        );
        self.engine_io.send_message(&pkt)?;
        self.flush_engine_io_outputs(now_ms);
        Ok(())
    }

    pub(super) fn shelve_push_for_retry(
        &mut self,
        entry: OfflinePendingUpdate,
        retry_after_ms: Option<u64>,
        now_ms: i64,
    ) {
        self.offline_queue.push_front(entry);
        if self.state == SpaceSyncState::Ready {
            let delay = self
                .config
                .reconnect
                .backoff_ms(self.offline_retry_attempts);
            self.offline_retry_attempts = self.offline_retry_attempts.saturating_add(1);
            let server_delay =
                i64::try_from(retry_after_ms.unwrap_or_default()).unwrap_or(i64::MAX);
            let retry_at = now_ms.saturating_add(delay.max(server_delay));
            let retry_at = self
                .next_offline_retry_at_ms
                .map_or(retry_at, |scheduled| scheduled.max(retry_at));
            self.next_offline_retry_at_ms = Some(retry_at);
            self.outbound
                .push_back(SpaceSyncOutbound::ScheduleTimerAtMs(retry_at));
        }
    }

    /// Requeue all unacknowledged `PushDocUpdate` requests (and optional currently-failing entry)
    /// back to the front of `offline_queue` in their original ACK-ID order. A write for a document
    /// with an unconfirmed deletion stays held by that deletion.
    pub(super) fn requeue_in_flight_pushes(
        &mut self,
        extra_failed: Option<(u64, OfflinePendingUpdate)>,
    ) {
        let mut requeue: Vec<(u64, OfflinePendingUpdate)> = Vec::new();
        if let Some(extra) = extra_failed {
            requeue.push(extra);
        }
        for (ack_id, pending) in std::mem::take(&mut self.in_flight) {
            match pending.request {
                InFlightRequest::PushDocUpdate { entry, .. }
                | InFlightRequest::JoinDocs {
                    deferred: Some(DeferredAfterJoin::PushDocUpdate { entry, .. }),
                    ..
                } => {
                    requeue.push((ack_id, entry));
                }
                _ => {}
            }
        }
        self.reset_deletes_after_disconnect();
        requeue.sort_by_key(|(ack_id, _)| *ack_id);
        let mut queue = VecDeque::with_capacity(requeue.len() + self.offline_queue.len());
        for (_, entry) in requeue {
            let wire_id = self.id_converter.legacy_storage_key(&entry.doc_id);
            if let Some(delete) = self.delete_for_wire_mut(&entry.account_id, &wire_id) {
                delete.stash(entry);
            } else {
                queue.push_back(entry);
            }
        }
        queue.append(&mut self.offline_queue);
        self.offline_queue = queue;
    }

    /// Send unconfirmed deletions first, so that no held write of a deleted document reaches the
    /// server before the deletion. Then replay the other queued writes.
    pub(super) fn replay_pending_writes(&mut self, now_ms: i64) {
        self.replay_shelved_deletes(now_ms);
        self.replay_offline_queue(now_ms);
    }

    /// Replay only queued writes belonging to the active `account_id`, keeping other accounts'
    /// writes isolated and frozen in `offline_queue`.
    pub(super) fn replay_offline_queue(&mut self, now_ms: i64) {
        if self
            .next_offline_retry_at_ms
            .is_some_and(|retry_at| now_ms < retry_at)
        {
            return;
        }
        self.next_offline_retry_at_ms = None;
        let active_account = self.config.account_id.clone();
        let existing = std::mem::take(&mut self.offline_queue);
        let mut frozen_or_remaining = VecDeque::new();
        let mut stopped = false;

        for entry in existing {
            if stopped || entry.account_id != active_account {
                frozen_or_remaining.push_back(entry);
                continue;
            }
            if self.config.protocol_version != 1 && entry.intent == PushDocIntent::Update {
                let wire_id = self.id_converter.legacy_storage_key(&entry.doc_id);
                if !self.joined_doc_ids.contains(&wire_id)
                    && (self.subscription_backoff(&wire_id, now_ms)
                        || self.in_flight.values().any(|pending| {
                            matches!(&pending.request, InFlightRequest::JoinDocs { wire_doc_ids, .. }
                                if wire_doc_ids.contains(&wire_id))
                        }))
                {
                    frozen_or_remaining.push_back(entry);
                    continue;
                }
            }
            if self
                .dispatch_push_doc_update(entry.clone(), false, now_ms)
                .is_err()
            {
                frozen_or_remaining.push_back(entry);
                stopped = true;
            }
        }
        self.offline_queue = frozen_or_remaining;
    }
}
