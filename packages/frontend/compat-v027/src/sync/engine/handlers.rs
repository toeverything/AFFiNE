use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::Value;

use super::awareness::{BROADCAST_AWARENESS, COLLECT_AWARENESS};
use super::opaque::is_reserved_event;
use super::{
    DeferredAfterJoin, EngineIoOutput, InFlightRequest, JoinSpaceBatchEntry, JoinSpaceBatchMessage,
    LoadDocMessage, OfflinePendingUpdate, PendingAck, SPACE_BROADCAST_DOC_INVALIDATION,
    SPACE_BROADCAST_DOC_UPDATES, SPACE_DOC_LIFECYCLE, SPACE_JOIN_BATCH, SPACE_LOAD_DOC,
    SPACE_LOAD_DOC_TIMESTAMPS, SocketIoEvent, SpaceSyncEngine, SpaceSyncEvent, SpaceSyncOutbound,
    SpaceSyncState, SpaceType,
};
use crate::{
    error::StoreResult,
    json_decode::{
        as_object, opt_bool, opt_i64, opt_string, req_i64, req_space_type, req_str, req_string,
        req_string_vec,
    },
};

impl SpaceSyncEngine {
    pub(super) fn send_join_docs_batch(
        &mut self,
        wire_doc_ids: Vec<String>,
        deferred: Option<DeferredAfterJoin>,
        now_ms: i64,
    ) -> StoreResult<u64> {
        let spaces = wire_doc_ids
            .iter()
            .map(|wire_id| JoinSpaceBatchEntry {
                space_type: self.config.space_type,
                space_id: self.config.space_id.clone(),
                doc_id: Some(wire_id.clone()),
            })
            .collect();
        let join = JoinSpaceBatchMessage {
            spaces,
            client_version: self.config.client_version.clone(),
            protocol_version: self.config.protocol_version,
        };
        let (ack_id, pkt) = self
            .socket_io
            .encode_event_with_ack(SPACE_JOIN_BATCH, serde_json::to_value(join)?)?;
        self.engine_io.send_message(&pkt)?;
        for id in &wire_doc_ids {
            if let Some(retry) = self.subscription_retries.get_mut(id) {
                retry.at_ms = None;
            }
        }
        self.in_flight.insert(
            ack_id,
            PendingAck {
                sent_at_ms: now_ms,
                request: InFlightRequest::JoinDocs {
                    wire_doc_ids,
                    deferred,
                },
            },
        );
        self.flush_engine_io_outputs(now_ms);
        Ok(ack_id)
    }

    pub(super) fn dispatch_load_doc(
        &mut self,
        doc_id: String,
        state_vector: Option<Vec<u8>>,
        retried_not_in_space: bool,
        now_ms: i64,
    ) -> StoreResult<u64> {
        let wire_doc_id = self.id_converter.legacy_storage_key(&doc_id);
        if self.active_delete_for_wire_mut(&wire_doc_id).is_some() {
            return Err(crate::error::StoreError::InvalidProtocol(
                "Document deletion is pending".into(),
            ));
        }
        if !self.joined_doc_ids.contains(&wire_doc_id) {
            return self.send_join_docs_batch(
                vec![wire_doc_id],
                Some(DeferredAfterJoin::LoadDoc {
                    doc_id,
                    state_vector,
                    retried_not_in_space,
                }),
                now_ms,
            );
        }
        let msg = LoadDocMessage {
            space_type: self.config.space_type,
            space_id: self.config.space_id.clone(),
            doc_id: wire_doc_id.clone(),
            state_vector: state_vector.as_deref().map(|sv| BASE64.encode(sv)),
        };
        let (ack_id, packet) = self
            .socket_io
            .encode_event_with_ack(SPACE_LOAD_DOC, serde_json::to_value(msg)?)?;
        self.in_flight.insert(
            ack_id,
            PendingAck {
                sent_at_ms: now_ms,
                request: InFlightRequest::LoadDoc {
                    doc_id,
                    wire_doc_id,
                    state_vector,
                    retried_not_in_space,
                },
            },
        );
        self.engine_io.send_message(&packet)?;
        self.flush_engine_io_outputs(now_ms);
        Ok(ack_id)
    }

    pub(super) fn flush_engine_io_outputs(&mut self, now_ms: i64) {
        self.engine_io_outputs
            .extend(self.engine_io.drain_outputs());
        if self.flushing_engine_io {
            return;
        }
        self.flushing_engine_io = true;
        while let Some(output) = self.engine_io_outputs.pop_front() {
            match output {
                EngineIoOutput::Connected { sid, upgraded_ws } => {
                    self.outbound.push_back(SpaceSyncOutbound::Transport(
                        EngineIoOutput::Connected { sid, upgraded_ws },
                    ));
                    self.socket_io.clear_pending_binary();
                    let auth_payload = self.config.auth_mode.to_connect_payload();
                    if let Ok(connect_pkt) = self.socket_io.encode_connect(Some(auth_payload)) {
                        let _ = self.engine_io.send_message(&connect_pkt);
                    }
                }
                EngineIoOutput::Message(sio_raw) => {
                    if let Ok(Some(ev)) = self.socket_io.on_text_packet(&sio_raw) {
                        self.handle_socket_io_event(ev, now_ms);
                    }
                }
                EngineIoOutput::BinaryMessage(bytes) => {
                    if let Ok(Some(ev)) = self.socket_io.on_binary_attachment(bytes) {
                        self.handle_socket_io_event(ev, now_ms);
                    }
                }
                EngineIoOutput::Closed { reason } => {
                    self.handle_disconnect(&reason, now_ms);
                }
                EngineIoOutput::HeartbeatTimeout => {
                    self.handle_disconnect("heartbeat timeout", now_ms);
                }
                other => {
                    self.outbound.push_back(SpaceSyncOutbound::Transport(other));
                }
            }
            self.engine_io_outputs
                .extend(self.engine_io.drain_outputs());
        }
        self.flushing_engine_io = false;
    }

    fn handle_socket_io_event(&mut self, event: SocketIoEvent, now_ms: i64) {
        match event {
            SocketIoEvent::Connected { .. } => {
                self.state = SpaceSyncState::Joining;
                let root_wire_id = (self.config.space_type == SpaceType::Workspace)
                    .then(|| self.id_converter.legacy_storage_key(&self.config.space_id));
                let join = JoinSpaceBatchMessage {
                    spaces: vec![JoinSpaceBatchEntry {
                        space_type: self.config.space_type,
                        space_id: self.config.space_id.clone(),
                        doc_id: root_wire_id.clone(),
                    }],
                    client_version: self.config.client_version.clone(),
                    protocol_version: self.config.protocol_version,
                };
                if let Ok(val) = serde_json::to_value(join)
                    && let Ok((ack_id, pkt)) =
                        self.socket_io.encode_event_with_ack(SPACE_JOIN_BATCH, val)
                {
                    self.in_flight.insert(
                        ack_id,
                        PendingAck {
                            sent_at_ms: now_ms,
                            request: InFlightRequest::InitialJoin { root_wire_id },
                        },
                    );
                    if self.engine_io.send_message(&pkt).is_ok() {
                        self.flush_engine_io_outputs(now_ms);
                    }
                }
            }
            SocketIoEvent::ConnectError(err) => {
                let error = super::WebsocketErrorBody::from_connect_error(&err);
                match error.connect_pause_code() {
                    Some(code) => self.handle_auth_or_permission_pause(
                        None,
                        code,
                        error.message,
                        None,
                        now_ms,
                    ),
                    None => self.reconnect_later(
                        &format!("socket.io connect error: {}", error.message),
                        true,
                        now_ms,
                    ),
                }
            }
            SocketIoEvent::Disconnected => {
                self.handle_disconnect("socket.io disconnect", now_ms);
            }
            SocketIoEvent::Event {
                ack_id,
                event: name,
                payload,
            } => {
                self.handle_server_event(&name, payload, ack_id);
            }
            SocketIoEvent::Ack { ack_id, payload } => {
                self.handle_ack(ack_id, payload, now_ms);
            }
        }
    }

    fn handle_server_event(&mut self, name: &str, payload: Value, ack_id: Option<u64>) {
        match name {
            SPACE_BROADCAST_DOC_UPDATES => {
                if let Ok(obj) = as_object(&payload)
                    && let (
                        Ok(space_type),
                        Ok(space_id),
                        Ok(wire_doc_id),
                        Ok(updates),
                        Ok(timestamp),
                        Ok(editor),
                        Ok(_compressed),
                    ) = (
                        req_space_type(obj, "spaceType"),
                        req_str(obj, "spaceId"),
                        req_string(obj, "docId"),
                        req_string_vec(obj, "updates"),
                        req_i64(obj, "timestamp"),
                        opt_string(obj, "editor"),
                        opt_bool(obj, "compressed"),
                    )
                {
                    if space_type != self.config.space_type || space_id != self.config.space_id {
                        return;
                    }
                    let doc_id = self.id_converter.local_storage_key(&wire_doc_id);
                    if self.id_converter.legacy_storage_key(&doc_id) != wire_doc_id {
                        return;
                    }
                    let mut decoded = Vec::with_capacity(updates.len());
                    for encoded in updates {
                        if let Ok(bytes) = BASE64.decode(encoded) {
                            decoded.push(bytes);
                        }
                    }
                    self.events.push(SpaceSyncEvent::RemoteDocUpdates {
                        doc_id,
                        updates: decoded,
                        timestamp,
                        editor,
                    });
                }
            }
            SPACE_BROADCAST_DOC_INVALIDATION => {
                if let Ok(obj) = as_object(&payload)
                    && let (Ok(space_type), Ok(space_id), Ok(timestamp), Ok(inventory_changed)) = (
                        req_space_type(obj, "spaceType"),
                        req_str(obj, "spaceId"),
                        opt_i64(obj, "timestamp"),
                        opt_bool(obj, "inventoryChanged"),
                    )
                {
                    if space_type != self.config.space_type || space_id != self.config.space_id {
                        return;
                    }
                    self.events.push(SpaceSyncEvent::DocInvalidated {
                        timestamp,
                        inventory_changed: inventory_changed.unwrap_or(false),
                    });
                }
            }
            BROADCAST_AWARENESS | COLLECT_AWARENESS => self.receive_awareness(name, payload),
            _ if is_reserved_event(name) => {}
            _ => self.events.push(SpaceSyncEvent::OpaqueEvent {
                ack_id,
                event: name.to_owned(),
                payload,
            }),
        }
    }

    pub(super) fn handle_ack_timeout(
        &mut self,
        request: InFlightRequest,
        now_ms: i64,
    ) -> StoreResult<()> {
        match request {
            InFlightRequest::PushDocUpdate { entry, .. } => {
                if self.state == SpaceSyncState::Ready {
                    self.dispatch_push_doc_update(entry, false, now_ms)?;
                } else {
                    self.offline_queue.push_front(entry);
                }
            }
            InFlightRequest::InitialJoin { .. } => {
                self.handle_disconnect("join ACK timeout", now_ms);
            }
            InFlightRequest::JoinDocs {
                wire_doc_ids,
                deferred,
            } => {
                self.schedule_subscription_retry(&wire_doc_ids, now_ms, None);
                let doc_id = deferred_doc_id(deferred.as_ref());
                if let Some(DeferredAfterJoin::PushDocUpdate { entry, .. }) = deferred {
                    self.shelve_push_for_retry(entry, None, now_ms);
                }
                self.emit_request_failed(
                    SPACE_JOIN_BATCH,
                    doc_id,
                    "ACK_TIMEOUT".into(),
                    "space:join-batch ACK timed out".into(),
                );
            }
            InFlightRequest::LoadDoc { doc_id, .. } => self.emit_request_failed(
                SPACE_LOAD_DOC,
                Some(doc_id),
                "ACK_TIMEOUT".into(),
                "space:load-doc ACK timed out".into(),
            ),
            InFlightRequest::LoadDocTimestamps => self.emit_request_failed(
                SPACE_LOAD_DOC_TIMESTAMPS,
                None,
                "ACK_TIMEOUT".into(),
                "space:load-doc-timestamps ACK timed out".into(),
            ),
            InFlightRequest::DeleteDoc { doc_id, protocol } => {
                self.fail_delete_timeout(protocol.op(), doc_id);
            }
            InFlightRequest::DocLifecycle { doc_id, .. } => self.emit_request_failed(
                SPACE_DOC_LIFECYCLE,
                Some(doc_id),
                "ACK_TIMEOUT".into(),
                "Document lifecycle ACK timed out".into(),
            ),
        }
        Ok(())
    }

    pub(super) fn run_deferred_after_join(&mut self, op: DeferredAfterJoin, now_ms: i64) {
        match op {
            DeferredAfterJoin::LoadDoc {
                doc_id,
                state_vector,
                retried_not_in_space,
            } => {
                let _ = self.dispatch_load_doc(doc_id, state_vector, retried_not_in_space, now_ms);
            }
            DeferredAfterJoin::PushDocUpdate {
                entry,
                retried_not_in_space,
            } => {
                let _ = self.dispatch_push_doc_update(entry, retried_not_in_space, now_ms);
            }
        }
    }

    pub(super) fn emit_request_failed(
        &mut self,
        op: &'static str,
        doc_id: Option<String>,
        code: String,
        message: String,
    ) {
        let reason = match code.as_str() {
            "ACK_TIMEOUT" => affine_store::PeerFailureReason::TransientNetwork,
            _ => affine_store::PeerFailureReason::Protocol,
        };
        self.events.push(SpaceSyncEvent::RequestFailed {
            op,
            doc_id,
            code,
            message,
            reason,
        });
    }

    pub(super) fn emit_server_request_failed(
        &mut self,
        op: &'static str,
        doc_id: Option<String>,
        error: super::WebsocketErrorBody,
    ) {
        let reason = error.failure_reason();
        self.events.push(SpaceSyncEvent::RequestFailed {
            op,
            doc_id,
            code: error.canonical_code().to_owned(),
            message: error.message,
            reason,
        });
    }

    /// Pause syncing on auth/permission error while preserving all unacknowledged and queued writes
    /// in `offline_queue` (isolated by `account_id`) so re-authentication never loses local data.
    pub(super) fn handle_auth_or_permission_pause(
        &mut self,
        doc_id: Option<String>,
        code: &str,
        message: String,
        failed_push: Option<(u64, OfflinePendingUpdate)>,
        now_ms: i64,
    ) {
        let pauses_space = self.state == SpaceSyncState::Joining
            || (doc_id.is_none() && code == "ACCESS_DENIED")
            || matches!(
                code,
                "AUTHENTICATION_REQUIRED"
                    | "FORBIDDEN"
                    | "SPACE_ACCESS_DENIED"
                    | "UNSUPPORTED_CLIENT_VERSION"
            );
        if pauses_space {
            self.clear_stale_ws_outbound();
            self.requeue_in_flight_pushes(failed_push);
            self.joined_doc_ids.clear();
            self.waiting_for_id_converter = false;
            self.state = if code == "AUTHENTICATION_REQUIRED" {
                SpaceSyncState::AuthRequired
            } else {
                SpaceSyncState::PermissionRevoked
            };
            self.engine_io.disconnect();
            self.flush_engine_io_outputs(now_ms);
        } else if let Some((_, entry)) = failed_push {
            // Quarantine doc-level rejected updates instead of re-queueing them into an infinite
            // retry loop on subsequent join_docs ACKs.
            self.rejected_updates.push(entry);
        }

        if code == "AUTHENTICATION_REQUIRED" {
            self.events.push(SpaceSyncEvent::AuthRequired {
                doc_id,
                code: code.to_string(),
                message,
            });
        } else {
            self.events.push(SpaceSyncEvent::PermissionRevoked {
                doc_id,
                code: code.to_string(),
                message,
            });
        }
    }

    pub(super) fn clear_stale_ws_outbound(&mut self) {
        self.outbound.retain(|item| {
            !matches!(
                item,
                SpaceSyncOutbound::Transport(
                    EngineIoOutput::SendWsText(_) | EngineIoOutput::SendWsBinary(_)
                )
            )
        });
        self.engine_io_outputs.retain(|item| {
            !matches!(
                item,
                EngineIoOutput::SendWsText(_) | EngineIoOutput::SendWsBinary(_)
            )
        });
    }

    pub(super) fn handle_disconnect(&mut self, reason: &str, now_ms: i64) {
        self.reconnect_later(reason, false, now_ms);
    }

    fn reconnect_later(&mut self, reason: &str, connect_rejected: bool, now_ms: i64) {
        self.clear_stale_ws_outbound();
        if matches!(
            self.state,
            SpaceSyncState::AuthRequired | SpaceSyncState::PermissionRevoked
        ) {
            return;
        }
        self.joined_doc_ids.clear();
        self.waiting_for_id_converter = false;
        self.requeue_in_flight_pushes(None);
        self.engine_io.disconnect();
        self.flush_engine_io_outputs(now_ms);

        let delay = self.config.reconnect.backoff_ms(self.reconnect_attempts);
        self.reconnect_attempts = self.reconnect_attempts.saturating_add(1);
        let next_at = now_ms.saturating_add(delay);
        self.state = SpaceSyncState::ReconnectScheduled {
            next_attempt_at_ms: next_at,
        };
        self.outbound
            .push_back(SpaceSyncOutbound::ScheduleTimerAtMs(next_at));
        self.events.push(SpaceSyncEvent::Disconnected {
            reason: reason.to_string(),
            next_reconnect_ms: next_at,
            connect_rejected,
        });
    }
}

pub(super) fn deferred_doc_id(deferred: Option<&DeferredAfterJoin>) -> Option<String> {
    match deferred {
        Some(DeferredAfterJoin::LoadDoc { doc_id, .. }) => Some(doc_id.clone()),
        Some(DeferredAfterJoin::PushDocUpdate { entry, .. }) => Some(entry.doc_id.clone()),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id_converter::IdConverter;
    use crate::sync::{PushDocIntent, SPACE_PUSH_DOC_UPDATE, SpaceSyncConfig};

    const OPEN: &str = r#"0{"sid":"e1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#;

    #[derive(Debug, PartialEq)]
    enum Outcome {
        AuthRequired,
        PermissionRevoked(&'static str),
        Reconnect,
    }

    /// Open a WebSocket with one queued update and answer the Socket.IO CONNECT with `payload`.
    fn refuse_connect(payload: &str) -> SpaceSyncEngine {
        let mut engine = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws", false),
            IdConverter::new("ws"),
        );
        engine
            .push_doc_update("doc-1", vec![7, 7], PushDocIntent::Update, 10)
            .unwrap();
        engine.connect(1_000);
        engine.on_ws_open(1_005);
        engine.on_ws_text(OPEN, 1_010).unwrap();
        let _ = engine.drain_outbound();
        let _ = engine.drain_events();
        engine.on_ws_text(&format!("44{payload}"), 1_020).unwrap();
        engine
    }

    fn outcome(engine: &mut SpaceSyncEngine) -> Outcome {
        match (engine.state(), engine.drain_events().as_slice()) {
            (
                SpaceSyncState::AuthRequired,
                [
                    SpaceSyncEvent::AuthRequired {
                        doc_id: None, code, ..
                    },
                ],
            ) if code == "AUTHENTICATION_REQUIRED" => Outcome::AuthRequired,
            (
                SpaceSyncState::PermissionRevoked,
                [
                    SpaceSyncEvent::PermissionRevoked {
                        doc_id: None, code, ..
                    },
                ],
            ) => Outcome::PermissionRevoked(match code.as_str() {
                "SPACE_ACCESS_DENIED" => "SPACE_ACCESS_DENIED",
                "ACCESS_DENIED" => "ACCESS_DENIED",
                "FORBIDDEN" => "FORBIDDEN",
                "UNSUPPORTED_CLIENT_VERSION" => "UNSUPPORTED_CLIENT_VERSION",
                other => panic!("unexpected permission code {other}"),
            }),
            (
                SpaceSyncState::ReconnectScheduled { next_attempt_at_ms },
                [
                    SpaceSyncEvent::Disconnected {
                        next_reconnect_ms,
                        connect_rejected: true,
                        ..
                    },
                ],
            ) if next_attempt_at_ms == *next_reconnect_ms => Outcome::Reconnect,
            (state, events) => panic!("unexpected outcome {state:?} {events:?}"),
        }
    }

    #[test]
    fn connect_error_classifies_by_structured_fields_and_keeps_queued_writes() {
        use Outcome::*;
        let cases: &[(&str, Outcome)] = &[
            // Structured refusals in the Socket.IO `data` object, with `UserFriendlyError` JSON fields.
            (
                r#"{"message":"You must sign in first to access this resource.","data":{"status":401,"code":"Unauthorized","type":"AUTHENTICATION_REQUIRED","name":"AUTHENTICATION_REQUIRED"}}"#,
                AuthRequired,
            ),
            (
                r#"{"message":"expired","data":{"type":"AUTHENTICATION_REQUIRED","name":"ACCESS_TOKEN_EXPIRED"}}"#,
                AuthRequired,
            ),
            (
                r#"{"message":"denied","data":{"status":403,"name":"SPACE_ACCESS_DENIED"}}"#,
                PermissionRevoked("SPACE_ACCESS_DENIED"),
            ),
            (
                r#"{"message":"old","data":{"status":403,"type":"ACTION_FORBIDDEN","name":"UNSUPPORTED_CLIENT_VERSION"}}"#,
                PermissionRevoked("UNSUPPORTED_CLIENT_VERSION"),
            ),
            (
                r#"{"message":"denied","data":{"status":403,"type":"ACTION_FORBIDDEN","name":"ACTION_FORBIDDEN"}}"#,
                PermissionRevoked("FORBIDDEN"),
            ),
            (
                r#"{"message":"busy","data":{"status":429,"name":"TOO_MANY_REQUESTS"}}"#,
                Reconnect,
            ),
            (
                r#"{"message":"down","data":{"status":503,"name":"INTERNAL_SERVER_ERROR"}}"#,
                Reconnect,
            ),
            // Node and Rust `server-sync` handshake refusals today: message text only.
            (
                r#"{"message":"You must sign in first to access this resource."}"#,
                Reconnect,
            ),
            (
                r#"{"message":"authentication required: invalid or expired session"}"#,
                Reconnect,
            ),
            (
                r#"{"message":"internal error: An internal error occurred."}"#,
                Reconnect,
            ),
            (
                r#"{"message":"unsupported client version: 0.20.0 (required >=0.27.0)"}"#,
                Reconnect,
            ),
            // Top-level structured fields.
            (r#"{"status":401,"message":"expired"}"#, AuthRequired),
            (
                r#"{"code":"AUTHENTICATION_REQUIRED","message":"x"}"#,
                AuthRequired,
            ),
            (
                r#"{"status":403,"message":"x"}"#,
                PermissionRevoked("FORBIDDEN"),
            ),
            (
                r#"{"code":"ACCESS_DENIED","message":"x"}"#,
                PermissionRevoked("ACCESS_DENIED"),
            ),
            (r#"{"status":502,"message":"bad gateway"}"#, Reconnect),
            (r#"{"code":"INTERNAL_ERROR","message":"x"}"#, Reconnect),
            // A field missing or `null` at the top level, or a generic `Error` name, comes from
            // `data`. A top-level value wins over `data`.
            (
                r#"{"status":null,"message":"x","data":{"status":401}}"#,
                AuthRequired,
            ),
            (
                r#"{"name":"Error","message":"x","data":{"status":401,"name":"AUTHENTICATION_REQUIRED"}}"#,
                AuthRequired,
            ),
            (
                r#"{"name":"Error","message":"x","data":{"name":"SPACE_ACCESS_DENIED"}}"#,
                PermissionRevoked("SPACE_ACCESS_DENIED"),
            ),
            (
                r#"{"status":403,"message":"x","data":{"status":401}}"#,
                PermissionRevoked("FORBIDDEN"),
            ),
            (
                r#"{"status":503,"message":"x","data":{"status":401}}"#,
                Reconnect,
            ),
            (
                r#"{"name":"ACCESS_DENIED","message":"x","data":{"name":"AUTHENTICATION_REQUIRED"}}"#,
                PermissionRevoked("ACCESS_DENIED"),
            ),
            // Lowercase codes of the server errors, and other account and space codes.
            (
                r#"{"message":"x","data":{"name":"authentication_required"}}"#,
                AuthRequired,
            ),
            (
                r#"{"message":"x","data":{"name":"access_token_expired"}}"#,
                AuthRequired,
            ),
            (
                r#"{"code":"AUTH_SESSION_REVOKED","message":"x"}"#,
                AuthRequired,
            ),
            (r#"{"name":"Unauthenticated","message":"x"}"#, AuthRequired),
            (
                r#"{"message":"x","data":{"type":"action_forbidden"}}"#,
                PermissionRevoked("FORBIDDEN"),
            ),
            (
                r#"{"code":"NO_PERMISSION","message":"x"}"#,
                PermissionRevoked("FORBIDDEN"),
            ),
            // A `5xx` status wins over any code.
            (
                r#"{"status":503,"name":"AUTHENTICATION_REQUIRED","message":"x"}"#,
                Reconnect,
            ),
            (
                r#"{"status":500,"code":"FORBIDDEN","message":"x"}"#,
                Reconnect,
            ),
            // Free-text bait, timeouts, and payloads without structured fields.
            (r#"{"message":"401 Unauthorized"}"#, Reconnect),
            (r#"{"message":"forbidden: auth timeout"}"#, Reconnect),
            (
                r#"{"message":"timeout","data":{"message":"401"}}"#,
                Reconnect,
            ),
            (r#"{}"#, Reconnect),
            (r#""Not authorized""#, Reconnect),
            ("null", Reconnect),
        ];
        for (payload, expected) in cases {
            let mut engine = refuse_connect(payload);
            assert_eq!(&outcome(&mut engine), expected, "{payload}");
            assert_eq!(engine.offline_queue().len(), 1, "{payload}");
            assert!(
                engine
                    .drain_outbound()
                    .contains(&SpaceSyncOutbound::Transport(
                        EngineIoOutput::CloseTransport
                    )),
                "{payload}"
            );
        }
    }

    #[test]
    fn transient_connect_error_reconnects_and_pushes_the_queued_write() {
        let mut engine = refuse_connect(r#"{"message":"401 Unauthorized"}"#);
        let SpaceSyncState::ReconnectScheduled { next_attempt_at_ms } = engine.state() else {
            panic!("expected ReconnectScheduled, got {:?}", engine.state());
        };
        let _ = engine.drain_outbound();
        engine.on_tick(next_attempt_at_ms).unwrap();
        engine.on_ws_open(next_attempt_at_ms + 5);
        engine.on_ws_text(OPEN, next_attempt_at_ms + 10).unwrap();
        engine
            .on_ws_text(r#"40{"sid":"sio-2"}"#, next_attempt_at_ms + 20)
            .unwrap();
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"430[{"data":{"clientId":"c2","success":true,"protocolVersion":1}}]"#,
                next_attempt_at_ms + 30,
            )
            .unwrap();
        assert_eq!(engine.state(), SpaceSyncState::Ready);
        let push = engine
            .drain_outbound()
            .into_iter()
            .find_map(|out| match out {
                SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(text))
                    if text.contains(SPACE_PUSH_DOC_UPDATE) =>
                {
                    Some(text)
                }
                _ => None,
            })
            .expect("the queued update goes out after the reconnect");
        let ack_id: u64 = push
            .strip_prefix("42")
            .and_then(|rest| rest.split('[').next())
            .and_then(|id| id.parse().ok())
            .expect("the push waits for an ACK");
        engine
            .on_ws_text(
                &format!(
                    r#"43{ack_id}[{{"data":{{"accepted":true,"timestamp":5000,"created":false}}}}]"#
                ),
                next_attempt_at_ms + 40,
            )
            .unwrap();
        assert!(engine.offline_queue().is_empty());
        let events = engine.drain_events();
        assert!(
            events.iter().any(|event| matches!(
                event,
                SpaceSyncEvent::DocUpdatePushed { doc_id, timestamp: 5000, .. } if doc_id == "doc-1"
            )),
            "{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, SpaceSyncEvent::AuthRequired { .. })),
            "{events:?}"
        );
    }

    #[test]
    fn only_a_refused_connect_marks_the_disconnect_as_connect_rejected() {
        let mut engine = refuse_connect(r#"{"message":"transient"}"#);
        assert_eq!(outcome(&mut engine), Outcome::Reconnect);

        let mut engine = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws", false),
            IdConverter::new("ws"),
        );
        engine.connect(1_000);
        engine.on_ws_open(1_005);
        engine.on_ws_text(OPEN, 1_010).unwrap();
        let _ = engine.drain_events();
        engine.on_ws_error("broken pipe", 1_020);
        assert!(matches!(
            engine.drain_events().as_slice(),
            [SpaceSyncEvent::Disconnected {
                connect_rejected: false,
                ..
            }]
        ));
    }

    #[test]
    fn broadcast_doc_updates_rejects_non_bool_compressed() {
        let mut engine = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws", false),
            IdConverter::new("ws"),
        );
        engine.connect(1_000);
        engine.on_ws_open(1_005);
        engine.on_ws_text(OPEN, 1_010).unwrap();
        let _ = engine.drain_events();

        // Non-boolean `compressed` values must be silently dropped without emitting RemoteDocUpdates.
        for bad in [
            r#"42["space:broadcast-doc-updates",{"spaceType":"workspace","spaceId":"ws","docId":"doc-1","updates":["AQID"],"timestamp":100,"compressed":"false"}]"#,
            r#"42["space:broadcast-doc-updates",{"spaceType":"workspace","spaceId":"ws","docId":"doc-1","updates":["AQID"],"timestamp":100,"compressed":1}]"#,
            r#"42["space:broadcast-doc-updates",{"spaceType":"workspace","spaceId":"ws","docId":"doc-1","updates":["AQID"],"timestamp":100,"compressed":{}}]"#,
        ] {
            engine.on_ws_text(bad, 1_020).unwrap();
            assert!(
                engine.drain_events().is_empty(),
                "invalid compressed payload must not emit RemoteDocUpdates: {bad}"
            );
        }

        // Valid boolean `compressed: true` (matching parent BroadcastDocUpdatesMessage) still emits.
        let ok_msg = r#"42["space:broadcast-doc-updates",{"spaceType":"workspace","spaceId":"ws","docId":"doc-1","updates":["AQID"],"timestamp":100,"compressed":true}]"#;
        engine.on_ws_text(ok_msg, 1_030).unwrap();
        assert!(matches!(
            engine.drain_events().as_slice(),
            [SpaceSyncEvent::RemoteDocUpdates { doc_id, timestamp: 100, .. }] if doc_id == "doc-1"
        ));
    }
}
