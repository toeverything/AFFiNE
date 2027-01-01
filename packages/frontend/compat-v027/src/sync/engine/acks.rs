use std::collections::BTreeMap;

use affine_client::remote::RemoteResult;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::Value;

use super::{
    DeferredAfterJoin, DeleteProtocol, DocLifecycleAction, DocLifecycleResponse, InFlightRequest,
    JoinSpaceBatchResponse, LoadDocResponse, PushDocUpdateResponse, SPACE_DOC_LIFECYCLE,
    SPACE_JOIN_BATCH, SPACE_LOAD_DOC, SPACE_LOAD_DOC_TIMESTAMPS, SPACE_PUSH_DOC_UPDATE,
    SpaceSyncEngine, SpaceSyncEvent, SpaceSyncState, WebsocketErrorBody, WebsocketResponse,
    handlers::deferred_doc_id,
};
use crate::{
    http::protocol,
    json_decode::{
        as_object, default_bool, opt_bool, opt_string, opt_string_vec, opt_u16, opt_value,
        req_bool, req_i64, req_string, req_u8,
    },
};

struct DeleteDocAck {
    success: Option<bool>,
}

fn decode_ws_error(value: &Value) -> RemoteResult<WebsocketErrorBody> {
    let obj = as_object(value)?;
    Ok(WebsocketErrorBody {
        status: opt_u16(obj, "status")?,
        code: opt_string(obj, "code")?,
        error_type: opt_string(obj, "type")?,
        name: req_string(obj, "name")?,
        message: req_string(obj, "message")?,
        data: opt_value(obj, "data"),
    })
}

fn decode_ws_response<T>(
    payload: &Value,
    decode_data: fn(&Value) -> RemoteResult<T>,
) -> RemoteResult<WebsocketResponse<T>> {
    let obj = as_object(payload)?;
    if let Some(raw_error) = obj.get("error").filter(|v| !v.is_null()) {
        return Ok(WebsocketResponse::Err {
            error: decode_ws_error(raw_error)?,
        });
    }
    if let Some(raw_data) = obj.get("data")
        && let Ok(data) = decode_data(raw_data)
    {
        return Ok(WebsocketResponse::Ok { data });
    }
    Err(protocol("Invalid websocket response"))
}

fn decode_join_response(value: &Value) -> RemoteResult<JoinSpaceBatchResponse> {
    let obj = as_object(value)?;
    Ok(JoinSpaceBatchResponse {
        client_id: req_string(obj, "clientId")?,
        success: req_bool(obj, "success")?,
        protocol_version: req_u8(obj, "protocolVersion")?,
        client_version: opt_string(obj, "clientVersion")?,
    })
}

fn decode_load_doc_response(value: &Value) -> RemoteResult<LoadDocResponse> {
    let obj = as_object(value)?;
    Ok(LoadDocResponse {
        missing: req_string(obj, "missing")?,
        state: req_string(obj, "state")?,
        timestamp: req_i64(obj, "timestamp")?,
    })
}

fn decode_push_response(value: &Value) -> RemoteResult<PushDocUpdateResponse> {
    let obj = as_object(value)?;
    Ok(PushDocUpdateResponse {
        accepted: req_bool(obj, "accepted")?,
        timestamp: req_i64(obj, "timestamp")?,
        created: default_bool(obj, "created")?,
    })
}

fn decode_timestamps_response(value: &Value) -> RemoteResult<BTreeMap<String, i64>> {
    let obj = as_object(value)?;
    let mut map = BTreeMap::new();
    for (k, v) in obj {
        let ts = v
            .as_i64()
            .ok_or_else(|| protocol("Expected JSON integer timestamp"))?;
        map.insert(k.clone(), ts);
    }
    Ok(map)
}

fn decode_delete_ack(value: &Value) -> RemoteResult<DeleteDocAck> {
    let obj = as_object(value)?;
    Ok(DeleteDocAck {
        success: opt_bool(obj, "success")?,
    })
}

fn decode_lifecycle_response(value: &Value) -> RemoteResult<DocLifecycleResponse> {
    let obj = as_object(value)?;
    Ok(DocLifecycleResponse {
        timestamp: req_i64(obj, "timestamp")?,
        deleted_doc_ids: opt_string_vec(obj, "deletedDocIds")?,
    })
}

impl SpaceSyncEngine {
    pub(super) fn handle_ack(&mut self, ack_id: u64, payload: Value, now_ms: i64) {
        let request = self
            .in_flight
            .remove(&ack_id)
            .map(|pending| pending.request)
            .or_else(|| self.pending_delete_ack(ack_id));
        let Some(request) = request else {
            self.events
                .push(SpaceSyncEvent::OpaqueAck { ack_id, payload });
            return;
        };

        match request {
            InFlightRequest::InitialJoin { root_wire_id } => {
                match decode_ws_response(&payload, decode_join_response) {
                    Ok(WebsocketResponse::Ok { data })
                        if data.success
                            && data.protocol_version == self.config.protocol_version =>
                    {
                        if let Some(id) = root_wire_id {
                            if self.left_doc_ids.contains(&id) {
                                let _ = self.leave_wire_docs(&[id], now_ms);
                            } else {
                                self.joined_doc_ids.insert(id);
                            }
                        }
                        self.state = SpaceSyncState::Ready;
                        self.reconnect_attempts = 0;
                        self.offline_retry_attempts = 0;
                        self.subscription_retries.clear();
                        self.waiting_for_id_converter = self.config.defer_offline_replay_on_join;
                        self.events.push(SpaceSyncEvent::Joined {
                            client_id: data.client_id,
                            protocol_version: data.protocol_version,
                            client_version: data.client_version,
                        });
                        let _ = self.join_desired_docs(now_ms);
                        if !self.waiting_for_id_converter {
                            self.replay_pending_writes(now_ms);
                        }
                    }
                    Ok(WebsocketResponse::Err { error }) if error.is_permission_revoked() => {
                        let code = error.auth_or_permission_code().to_owned();
                        self.handle_auth_or_permission_pause(
                            None,
                            &code,
                            error.message,
                            None,
                            now_ms,
                        );
                    }
                    _ => {
                        self.handle_disconnect("space:join-batch rejected", now_ms);
                    }
                }
            }
            InFlightRequest::JoinDocs {
                wire_doc_ids,
                deferred,
            } => match decode_ws_response(&payload, decode_join_response) {
                Ok(WebsocketResponse::Ok { data })
                    if data.success && data.protocol_version == self.config.protocol_version =>
                {
                    let mut local_ids = Vec::with_capacity(wire_doc_ids.len());
                    let mut left = Vec::new();
                    for wire_id in wire_doc_ids {
                        self.subscription_retries.remove(&wire_id);
                        if self.left_doc_ids.contains(&wire_id) {
                            self.joined_doc_ids.insert(wire_id.clone());
                            left.push(wire_id);
                        } else if let Some(delete) = self.active_delete_for_wire_mut(&wire_id) {
                            delete.joined = true;
                        } else {
                            local_ids.push(self.id_converter.local_storage_key(&wire_id));
                            self.joined_doc_ids.insert(wire_id);
                        }
                    }
                    if !local_ids.is_empty() {
                        self.events
                            .push(SpaceSyncEvent::DocsJoined { doc_ids: local_ids });
                    }
                    if let Some(next_op) = deferred {
                        self.run_deferred_after_join(next_op, now_ms);
                    }
                    for id in &left {
                        self.joined_doc_ids.remove(id);
                    }
                    let _ = self.leave_wire_docs(&left, now_ms);
                    if self.state == SpaceSyncState::Ready
                        && !self.waiting_for_id_converter
                        && self.next_offline_retry_at_ms.is_none()
                    {
                        self.replay_offline_queue(now_ms);
                    }
                }
                Ok(WebsocketResponse::Err { error }) if error.is_permission_revoked() => {
                    self.handle_join_permission_error(
                        ack_id,
                        &wire_doc_ids,
                        deferred,
                        error,
                        now_ms,
                    );
                }
                Ok(WebsocketResponse::Err { error }) => {
                    let delay = error.rate_limit_delay_ms();
                    self.schedule_subscription_retry(&wire_doc_ids, now_ms, delay);
                    let doc_id = deferred_doc_id(deferred.as_ref());
                    if let Some(DeferredAfterJoin::PushDocUpdate { entry, .. }) = deferred {
                        self.shelve_push_for_retry(entry, delay, now_ms);
                    }
                    self.emit_server_request_failed(SPACE_JOIN_BATCH, doc_id, error);
                }
                _ => {
                    self.schedule_subscription_retry(&wire_doc_ids, now_ms, None);
                    let doc_id = deferred_doc_id(deferred.as_ref());
                    if let Some(DeferredAfterJoin::PushDocUpdate { entry, .. }) = deferred {
                        self.shelve_push_for_retry(entry, None, now_ms);
                    }
                    self.emit_request_failed(
                        SPACE_JOIN_BATCH,
                        doc_id,
                        "INVALID_RESPONSE".into(),
                        "space:join-batch rejected".into(),
                    );
                }
            },
            InFlightRequest::LoadDoc {
                doc_id,
                wire_doc_id,
                state_vector,
                retried_not_in_space,
            } => match decode_ws_response(&payload, decode_load_doc_response) {
                Ok(WebsocketResponse::Ok { data }) => {
                    match (BASE64.decode(&data.missing), BASE64.decode(&data.state)) {
                        (Ok(missing), Ok(state)) => {
                            self.events.push(SpaceSyncEvent::DocLoaded {
                                doc_id,
                                missing,
                                state,
                                timestamp: data.timestamp,
                            });
                        }
                        _ => self.emit_request_failed(
                            SPACE_LOAD_DOC,
                            Some(doc_id),
                            "INVALID_BASE64".into(),
                            "invalid base64 in space:load-doc response".into(),
                        ),
                    }
                }
                Ok(WebsocketResponse::Err { error }) if error.is_doc_not_found() => {
                    self.events.push(SpaceSyncEvent::DocNotFound { doc_id });
                }
                Ok(WebsocketResponse::Err { error })
                    if error.is_not_in_space() && !retried_not_in_space =>
                {
                    self.joined_doc_ids.remove(&wire_doc_id);
                    let _ = self.dispatch_load_doc(doc_id, state_vector, true, now_ms);
                }
                Ok(WebsocketResponse::Err { error }) if error.is_permission_revoked() => {
                    let code = error.auth_or_permission_code().to_owned();
                    self.handle_auth_or_permission_pause(
                        Some(doc_id.clone()),
                        &code,
                        error.message.clone(),
                        None,
                        now_ms,
                    );
                    if self.state == SpaceSyncState::Ready {
                        let _ = self.leave_docs(std::slice::from_ref(&doc_id), now_ms);
                        self.emit_server_request_failed(SPACE_LOAD_DOC, Some(doc_id), error);
                    }
                }
                Ok(WebsocketResponse::Err { error }) => {
                    self.emit_server_request_failed(SPACE_LOAD_DOC, Some(doc_id), error)
                }
                Err(err) => self.emit_request_failed(
                    SPACE_LOAD_DOC,
                    Some(doc_id),
                    "INVALID_RESPONSE".into(),
                    err.to_string(),
                ),
            },
            InFlightRequest::PushDocUpdate {
                entry,
                wire_doc_id,
                retried_not_in_space,
            } => {
                match decode_ws_response(&payload, decode_push_response) {
                    Ok(WebsocketResponse::Ok { data }) if data.accepted => {
                        self.offline_retry_attempts = 0;
                        self.events.push(SpaceSyncEvent::DocUpdatePushed {
                            doc_id: entry.doc_id,
                            local_seq: entry.local_seq,
                            timestamp: data.timestamp,
                            created: data.created,
                        });
                    }
                    Ok(WebsocketResponse::Ok { .. }) => {
                        let doc_id = entry.doc_id.clone();
                        self.shelve_push_for_retry(entry, None, now_ms);
                        self.emit_request_failed(
                            SPACE_PUSH_DOC_UPDATE,
                            Some(doc_id),
                            "PUSH_REJECTED".into(),
                            "the server did not accept the update".into(),
                        );
                    }
                    Ok(WebsocketResponse::Err { error })
                        if (error.is_not_in_space()
                            || error.is_permission_generation_changed())
                            && !retried_not_in_space =>
                    {
                        self.joined_doc_ids.remove(&wire_doc_id);
                        if self.in_flight.values().any(|pending| {
                            matches!(&pending.request, InFlightRequest::JoinDocs { wire_doc_ids, .. }
                                if wire_doc_ids.contains(&wire_doc_id))
                        }) {
                            self.offline_queue.push_back(entry);
                        } else if self.dispatch_push_doc_update(entry.clone(), true, now_ms).is_err() {
                            self.shelve_push_for_retry(entry, None, now_ms);
                        }
                    }
                    Ok(WebsocketResponse::Err { error }) if error.is_permission_revoked() => {
                        let code = error.auth_or_permission_code().to_owned();
                        let doc_id = entry.doc_id.clone();
                        self.handle_auth_or_permission_pause(
                            Some(doc_id),
                            &code,
                            error.message,
                            Some((ack_id, entry)),
                            now_ms,
                        );
                    }
                    Ok(WebsocketResponse::Err { error }) => {
                        if error.is_permission_generation_changed() {
                            self.joined_doc_ids.remove(&wire_doc_id);
                        }
                        let doc_id = entry.doc_id.clone();
                        self.shelve_push_for_retry(entry, error.rate_limit_delay_ms(), now_ms);
                        self.emit_server_request_failed(SPACE_PUSH_DOC_UPDATE, Some(doc_id), error);
                    }
                    Err(err) => {
                        let doc_id = entry.doc_id.clone();
                        self.shelve_push_for_retry(entry, None, now_ms);
                        self.emit_request_failed(
                            SPACE_PUSH_DOC_UPDATE,
                            Some(doc_id),
                            "INVALID_RESPONSE".into(),
                            err.to_string(),
                        );
                    }
                }
            }
            InFlightRequest::LoadDocTimestamps => {
                match decode_ws_response(&payload, decode_timestamps_response) {
                    Ok(WebsocketResponse::Ok { data }) => {
                        let mut normalized = BTreeMap::new();
                        for (wire_id, ts) in data {
                            let local_id = self.id_converter.local_storage_key(&wire_id);
                            if self.id_converter.legacy_storage_key(&local_id) == wire_id {
                                normalized.insert(local_id, ts);
                            }
                        }
                        self.events.push(SpaceSyncEvent::DocTimestampsLoaded {
                            timestamps: normalized,
                        });
                    }
                    Ok(WebsocketResponse::Err { error }) if error.is_permission_revoked() => {
                        let code = error.auth_or_permission_code().to_owned();
                        self.handle_auth_or_permission_pause(
                            None,
                            &code,
                            error.message,
                            None,
                            now_ms,
                        );
                    }
                    Ok(WebsocketResponse::Err { error }) => {
                        self.emit_server_request_failed(SPACE_LOAD_DOC_TIMESTAMPS, None, error)
                    }
                    Err(err) => self.emit_request_failed(
                        SPACE_LOAD_DOC_TIMESTAMPS,
                        None,
                        "INVALID_RESPONSE".into(),
                        err.to_string(),
                    ),
                }
            }
            InFlightRequest::DeleteDoc { doc_id, protocol } => {
                self.note_delete_ack(&doc_id, ack_id);
                self.handle_delete_ack(doc_id, protocol, payload, now_ms);
            }
            InFlightRequest::DocLifecycle { doc_id, lifecycle } => {
                self.handle_doc_lifecycle_ack(doc_id, lifecycle, payload, now_ms);
            }
        }
    }

    fn handle_delete_ack(
        &mut self,
        doc_id: String,
        protocol: DeleteProtocol,
        payload: Value,
        now_ms: i64,
    ) {
        let op = protocol.op();
        match protocol {
            DeleteProtocol::V1 => match decode_ws_response(&payload, decode_delete_ack) {
                Ok(WebsocketResponse::Ok { data }) => match data.success {
                    Some(true) => self.acknowledge_deleted_doc(doc_id, now_ms),
                    Some(false) => {
                        self.emit_request_failed(
                            op,
                            Some(doc_id.clone()),
                            "DELETE_REJECTED".into(),
                            "The server rejected deletion".into(),
                        );
                        self.restore_failed_delete(&doc_id, now_ms);
                    }
                    None => {
                        self.reject_invalid_delete_ack(op, doc_id, "Missing deletion result".into())
                    }
                },
                Ok(WebsocketResponse::Err { error }) => {
                    self.handle_delete_error(op, doc_id, error, now_ms);
                }
                Err(err) => self.reject_invalid_delete_ack(op, doc_id, err.to_string()),
            },
            DeleteProtocol::V2 => {
                self.handle_doc_lifecycle_ack(doc_id, DocLifecycleAction::Delete, payload, now_ms);
            }
        }
    }

    fn handle_doc_lifecycle_ack(
        &mut self,
        doc_id: String,
        lifecycle: DocLifecycleAction,
        payload: Value,
        now_ms: i64,
    ) {
        match decode_ws_response(&payload, decode_lifecycle_response) {
            Ok(WebsocketResponse::Ok { data }) => {
                if lifecycle == DocLifecycleAction::Delete {
                    let deleted_docs: Vec<_> = std::iter::once(doc_id.clone())
                        .chain(
                            data.deleted_doc_ids
                                .iter()
                                .flatten()
                                .map(|id| self.id_converter.local_storage_key(id)),
                        )
                        .collect();
                    self.finish_deleted_docs(&deleted_docs, now_ms);
                }
                self.events.push(SpaceSyncEvent::DocLifecycleApplied {
                    doc_id,
                    lifecycle,
                    timestamp: data.timestamp,
                    deleted_doc_ids: data.deleted_doc_ids,
                });
            }
            Ok(WebsocketResponse::Err { error }) if lifecycle == DocLifecycleAction::Delete => {
                self.handle_delete_error(SPACE_DOC_LIFECYCLE, doc_id, error, now_ms);
            }
            Ok(WebsocketResponse::Err { error }) if error.is_permission_revoked() => {
                let code = error.auth_or_permission_code().to_owned();
                self.handle_auth_or_permission_pause(
                    Some(doc_id),
                    &code,
                    error.message,
                    None,
                    now_ms,
                );
            }
            Ok(WebsocketResponse::Err { error }) => {
                self.emit_server_request_failed(SPACE_DOC_LIFECYCLE, Some(doc_id), error);
            }
            Err(err) if lifecycle == DocLifecycleAction::Delete => {
                self.reject_invalid_delete_ack(SPACE_DOC_LIFECYCLE, doc_id, err.to_string());
            }
            Err(err) => self.emit_request_failed(
                SPACE_DOC_LIFECYCLE,
                Some(doc_id),
                "INVALID_RESPONSE".into(),
                err.to_string(),
            ),
        }
    }

    fn handle_delete_error(
        &mut self,
        op: &'static str,
        doc_id: String,
        error: super::WebsocketErrorBody,
        now_ms: i64,
    ) {
        if error.is_doc_not_found() {
            self.acknowledge_deleted_doc(doc_id, now_ms);
        } else {
            self.fail_delete_ack(op, doc_id, error, now_ms);
        }
    }

    fn acknowledge_deleted_doc(&mut self, doc_id: String, now_ms: i64) {
        self.finish_deleted_docs(std::slice::from_ref(&doc_id), now_ms);
        self.events.push(SpaceSyncEvent::DocDeleted { doc_id });
    }

    fn reject_invalid_delete_ack(&mut self, op: &'static str, doc_id: String, message: String) {
        self.emit_request_failed(op, Some(doc_id), "INVALID_RESPONSE".into(), message);
    }
}
