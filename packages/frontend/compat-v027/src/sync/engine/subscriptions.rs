use std::collections::BTreeSet;

use super::{
    DeferredAfterJoin, InFlightRequest, LeaveSpaceBatchMessage, SPACE_JOIN_BATCH_LIMIT,
    SPACE_LEAVE_BATCH, SPACE_LOAD_DOC, SpaceSyncEngine, SpaceSyncEvent, SpaceSyncOutbound,
    SpaceSyncState, SpaceType, StoreResult, WebsocketErrorBody, handlers::deferred_doc_id,
};

#[derive(Default)]
pub(super) struct SubscriptionRetry {
    attempts: u32,
    pub(super) at_ms: Option<i64>,
}

impl SpaceSyncEngine {
    pub(super) fn schedule_subscription_retry(
        &mut self,
        wire_doc_ids: &[String],
        now_ms: i64,
        retry_after_ms: Option<u64>,
    ) {
        if self.state != SpaceSyncState::Ready {
            return;
        }
        let mut next = None;
        let server_delay = i64::try_from(retry_after_ms.unwrap_or_default()).unwrap_or(i64::MAX);
        let policy = self.config.reconnect;
        for id in wire_doc_ids {
            let retry = if self.desired_doc_ids.contains(id) && !self.joined_doc_ids.contains(id) {
                self.subscription_retries.entry(id.clone()).or_default()
            } else if let Some(delete) = self.active_delete_for_wire_mut(id)
                && delete.desired
            {
                delete
                    .subscription_retry
                    .get_or_insert_with(SubscriptionRetry::default)
            } else {
                continue;
            };
            let delay = policy.backoff_ms(retry.attempts);
            let at = now_ms.saturating_add(delay.max(server_delay));
            retry.attempts = retry.attempts.saturating_add(1);
            retry.at_ms = Some(at);
            next = Some(next.map_or(at, |current: i64| current.min(at)));
        }
        if let Some(at) = next {
            self.outbound
                .push_back(SpaceSyncOutbound::ScheduleTimerAtMs(at));
        }
    }

    pub(super) fn retry_subscriptions(&mut self, now_ms: i64) -> StoreResult<()> {
        if self.state == SpaceSyncState::Ready
            && self
                .subscription_retries
                .values()
                .any(|retry| retry.at_ms.is_some_and(|at| at <= now_ms))
        {
            self.join_desired_docs(now_ms)?;
            if let Some(at) = self
                .subscription_retries
                .values()
                .filter_map(|retry| retry.at_ms)
                .min()
            {
                self.outbound
                    .push_back(SpaceSyncOutbound::ScheduleTimerAtMs(at));
            }
        }
        Ok(())
    }

    /// Remember subscriptions across reconnects and join each room at most once per batch.
    pub fn join_docs(&mut self, local_doc_ids: &[&str], now_ms: i64) -> StoreResult<Vec<u64>> {
        for id in local_doc_ids {
            let wire_id = self.id_converter.legacy_storage_key(id);
            self.left_doc_ids.remove(&wire_id);
            if let Some(delete) = self.active_delete_for_wire_mut(&wire_id) {
                delete.desired = true;
            } else {
                self.desired_doc_ids.insert(wire_id);
            }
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
            .filter(|id| !self.subscription_backoff(id, now_ms))
            .cloned()
            .collect();
        docs.chunks(SPACE_JOIN_BATCH_LIMIT)
            .map(|ids| self.send_join_docs_batch(ids.to_vec(), None, now_ms))
            .collect()
    }

    pub(super) fn subscription_backoff(&self, wire_id: &str, now_ms: i64) -> bool {
        self.subscription_retries
            .get(wire_id)
            .and_then(|retry| retry.at_ms)
            .is_some_and(|at| at > now_ms)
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
                message: error.message.clone(),
            });
            let (rejected, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut self.offline_queue)
                .into_iter()
                .partition(|entry| {
                    entry.doc_id == doc_id && entry.account_id == self.config.account_id
                });
            self.offline_queue = remaining.into();
            self.rejected_updates.extend(rejected);
            match deferred {
                Some(DeferredAfterJoin::LoadDoc {
                    doc_id: requested, ..
                }) if requested == doc_id => {
                    self.emit_server_request_failed(SPACE_LOAD_DOC, Some(requested), error);
                }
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
            self.subscription_retries.remove(&wire_id);
            self.left_doc_ids.insert(wire_id.clone());
            let shelved_joined = if let Some(delete) = self.active_delete_for_wire_mut(&wire_id) {
                delete.desired = false;
                delete.subscription_retry = None;
                std::mem::take(&mut delete.joined)
            } else {
                false
            };
            if self.joined_doc_ids.remove(&wire_id) || shelved_joined {
                joined.push(wire_id);
            }
        }
        if !joined.is_empty() {
            self.events.push(SpaceSyncEvent::DocsLeft {
                doc_ids: joined
                    .iter()
                    .map(|id| self.id_converter.local_storage_key(id))
                    .collect(),
            });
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
}
