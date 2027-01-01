mod acks;
mod awareness;
mod deletes;
mod handlers;
mod opaque;
mod push;
mod subscriptions;

pub use opaque::is_reserved_event;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    DEFAULT_CLIENT_VERSION, DeleteDocMessage, DocLifecycleAction, DocLifecycleMessage,
    DocLifecycleResponse, EngineIoClient, EngineIoConfig, EngineIoOutput, JoinSpaceBatchEntry,
    JoinSpaceBatchMessage, JoinSpaceBatchResponse, LeaveSpaceBatchMessage, LoadDocMessage,
    LoadDocResponse, LoadDocTimestampsMessage, PushDocIntent, PushDocUpdateMessage,
    PushDocUpdateResponse, SPACE_BROADCAST_DOC_INVALIDATION, SPACE_BROADCAST_DOC_UPDATES,
    SPACE_DELETE_DOC, SPACE_DOC_LIFECYCLE, SPACE_JOIN_BATCH, SPACE_JOIN_BATCH_LIMIT,
    SPACE_LEAVE_BATCH, SPACE_LOAD_DOC, SPACE_LOAD_DOC_TIMESTAMPS, SPACE_PUSH_DOC_UPDATE,
    SocketIoClient, SocketIoEvent, SocketIoPacket, SpaceType, TransportMode, WebsocketErrorBody,
    WebsocketResponse,
};
use crate::{
    error::{StoreError, StoreResult},
    id_converter::IdConverter,
};

/// Socket.IO `40` CONNECT authentication mode.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum SocketAuthMode {
    /// Browser / Web Mobile: send empty `{}` auth object and rely on same-origin cookies.
    #[default]
    WebCookie,
    /// Native iOS / Android: send `{"token": ..., "tokenType": "jwt"}` in Socket.IO `40` CONNECT.
    NativeJwt { token: String },
    /// Native host with no stored session credentials (never falls back to Web cookies).
    Unauthenticated,
}

impl SocketAuthMode {
    pub(super) fn to_connect_payload(&self) -> Value {
        match self {
            Self::WebCookie | Self::Unauthenticated => json!({}),
            Self::NativeJwt { token } => json!({
                "token": token,
                "tokenType": "jwt",
            }),
        }
    }
}

/// Deterministic exponential backoff policy for reconnects and transient push retries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReconnectPolicy {
    pub initial_delay_ms: i64,
    pub max_delay_ms: i64,
    pub ack_timeout_ms: i64,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            initial_delay_ms: 1_000,
            max_delay_ms: 30_000,
            ack_timeout_ms: 15_000,
        }
    }
}

impl ReconnectPolicy {
    pub fn backoff_ms(&self, attempt: u32) -> i64 {
        let shift = attempt.min(20);
        let factor = 1i64.checked_shl(shift).unwrap_or(i64::MAX);
        self.initial_delay_ms
            .saturating_mul(factor)
            .min(self.max_delay_ms)
    }
}

/// Configuration for [`SpaceSyncEngine`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpaceSyncConfig {
    pub space_type: SpaceType,
    pub space_id: String,
    pub account_id: Option<String>,
    pub client_version: String,
    pub protocol_version: u8,
    pub transport_mode: TransportMode,
    pub auth_mode: SocketAuthMode,
    pub defer_offline_replay_on_join: bool,
    pub reconnect: ReconnectPolicy,
}

impl SpaceSyncConfig {
    pub fn workspace(space_id: impl Into<String>, is_self_hosted: bool) -> Self {
        Self {
            space_type: SpaceType::Workspace,
            space_id: space_id.into(),
            account_id: None,
            client_version: DEFAULT_CLIENT_VERSION.to_string(),
            protocol_version: 1,
            transport_mode: if is_self_hosted {
                TransportMode::PollingThenWebsocket
            } else {
                TransportMode::WebsocketOnly
            },
            auth_mode: SocketAuthMode::WebCookie,
            defer_offline_replay_on_join: false,
            reconnect: ReconnectPolicy::default(),
        }
    }
}

/// Persisted offline update queued for ordered replay once connected and joined.
///
/// Tagged with `account_id` so switching accounts never leaks one account's unsynced writes
/// into another account's session.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OfflinePendingUpdate {
    pub doc_id: String,
    pub update: Vec<u8>,
    pub intent: PushDocIntent,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_seq: Option<u64>,
}

/// Serializable snapshot of unsynced state persisted across restarts.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SyncEngineSnapshot {
    pub offline_queue: Vec<OfflinePendingUpdate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_deletes: Vec<PendingDelete>,
}

/// Persisted document deletion that the server has not confirmed yet.
///
/// The engine sends the deletion again on the next join and holds `updates` until the server
/// confirms or rejects the deletion.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PendingDelete {
    pub doc_id: String,
    pub protocol: DeleteProtocol,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub desired: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updates: Vec<OfflinePendingUpdate>,
}

/// Connection and join lifecycle state of [`SpaceSyncEngine`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpaceSyncState {
    Offline,
    Connecting,
    Joining,
    Ready,
    ReconnectScheduled { next_attempt_at_ms: i64 },
    AuthRequired,
    PermissionRevoked,
}

/// Outbound transport commands emitted by [`SpaceSyncEngine`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SpaceSyncOutbound {
    Transport(EngineIoOutput),
    ScheduleTimerAtMs(i64),
}

/// Domain events delivered to the application by [`SpaceSyncEngine`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SpaceSyncEvent {
    Joined {
        client_id: String,
        protocol_version: u8,
        client_version: Option<String>,
    },
    DocsJoined {
        doc_ids: Vec<String>,
    },
    DocsLeft {
        doc_ids: Vec<String>,
    },
    DocLoaded {
        doc_id: String,
        missing: Vec<u8>,
        state: Vec<u8>,
        timestamp: i64,
    },
    DocNotFound {
        doc_id: String,
    },
    DocUpdatePushed {
        doc_id: String,
        local_seq: Option<u64>,
        timestamp: i64,
        created: bool,
    },
    DocTimestampsLoaded {
        timestamps: BTreeMap<String, i64>,
    },
    DocDeleted {
        doc_id: String,
    },
    DocLifecycleApplied {
        doc_id: String,
        lifecycle: DocLifecycleAction,
        timestamp: i64,
        deleted_doc_ids: Option<Vec<String>>,
    },
    RemoteDocUpdates {
        doc_id: String,
        updates: Vec<Vec<u8>>,
        timestamp: i64,
        editor: Option<String>,
    },
    DocInvalidated {
        timestamp: Option<i64>,
        inventory_changed: bool,
    },
    AwarenessRequested {
        doc_id: String,
    },
    Awareness {
        doc_id: String,
        update_v1: Vec<u8>,
    },
    AuthRequired {
        doc_id: Option<String>,
        code: String,
        message: String,
    },
    PermissionRevoked {
        doc_id: Option<String>,
        code: String,
        message: String,
    },
    RequestFailed {
        op: &'static str,
        doc_id: Option<String>,
        code: String,
        message: String,
        reason: affine_store::PeerFailureReason,
    },
    Disconnected {
        reason: String,
        next_reconnect_ms: i64,
        /// The server refused the Socket.IO connection without a known pause code. The
        /// credential can be stale, so a host can check it with the server.
        connect_rejected: bool,
    },
    /// A server event that the document protocol does not handle (see [`is_reserved_event`]).
    OpaqueEvent {
        ack_id: Option<u64>,
        event: String,
        payload: Value,
    },
    /// An answer that no request of the engine waits for, such as the answer to
    /// [`SpaceSyncEngine::emit_opaque`].
    OpaqueAck {
        ack_id: u64,
        payload: Value,
    },
}

pub(super) enum DeferredAfterJoin {
    LoadDoc {
        doc_id: String,
        state_vector: Option<Vec<u8>>,
        retried_not_in_space: bool,
    },
    PushDocUpdate {
        entry: OfflinePendingUpdate,
        retried_not_in_space: bool,
    },
}

/// Socket event that carries a document deletion.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeleteProtocol {
    /// `space:delete-doc`.
    V1,
    /// `space:doc-lifecycle` with the `delete` lifecycle.
    V2,
}

pub(super) enum InFlightRequest {
    InitialJoin {
        root_wire_id: Option<String>,
    },
    JoinDocs {
        wire_doc_ids: Vec<String>,
        deferred: Option<DeferredAfterJoin>,
    },
    LoadDoc {
        doc_id: String,
        wire_doc_id: String,
        state_vector: Option<Vec<u8>>,
        retried_not_in_space: bool,
    },
    PushDocUpdate {
        entry: OfflinePendingUpdate,
        wire_doc_id: String,
        retried_not_in_space: bool,
    },
    LoadDocTimestamps,
    DeleteDoc {
        doc_id: String,
        protocol: DeleteProtocol,
    },
    DocLifecycle {
        doc_id: String,
        lifecycle: DocLifecycleAction,
    },
}

pub(super) struct PendingAck {
    pub(super) sent_at_ms: i64,
    pub(super) request: InFlightRequest,
}

/// Pure deterministic sans-I/O state machine for AFFiNE `SpaceSync` over Engine.IO v4 + Socket.IO v4.
pub struct SpaceSyncEngine {
    pub(super) config: SpaceSyncConfig,
    pub(super) state: SpaceSyncState,
    pub(super) engine_io: EngineIoClient,
    pub(super) socket_io: SocketIoClient,
    pub(super) id_converter: IdConverter,
    pub(super) joined_doc_ids: BTreeSet<String>,
    pub(super) desired_doc_ids: BTreeSet<String>,
    pub(super) left_doc_ids: BTreeSet<String>,
    subscription_retries: BTreeMap<String, subscriptions::SubscriptionRetry>,
    shelved_deletes: BTreeMap<deletes::DeleteKey, deletes::ShelvedDelete>,
    pub(super) offline_queue: VecDeque<OfflinePendingUpdate>,
    pub(super) rejected_updates: Vec<OfflinePendingUpdate>,
    pub(super) in_flight: BTreeMap<u64, PendingAck>,
    pub(super) reconnect_attempts: u32,
    pub(super) offline_retry_attempts: u32,
    pub(super) next_offline_retry_at_ms: Option<i64>,
    pub(super) waiting_for_id_converter: bool,
    pub(super) engine_io_outputs: VecDeque<EngineIoOutput>,
    pub(super) flushing_engine_io: bool,
    pub(super) outbound: VecDeque<SpaceSyncOutbound>,
    pub(super) events: Vec<SpaceSyncEvent>,
}

impl SpaceSyncEngine {
    pub fn new(config: SpaceSyncConfig, id_converter: IdConverter) -> Self {
        let engine_io = EngineIoClient::new(EngineIoConfig {
            transport_mode: config.transport_mode,
        });
        Self {
            config,
            state: SpaceSyncState::Offline,
            engine_io,
            socket_io: SocketIoClient::new(),
            id_converter,
            joined_doc_ids: BTreeSet::new(),
            desired_doc_ids: BTreeSet::new(),
            left_doc_ids: BTreeSet::new(),
            subscription_retries: BTreeMap::new(),
            shelved_deletes: BTreeMap::new(),
            offline_queue: VecDeque::new(),
            rejected_updates: Vec::new(),
            in_flight: BTreeMap::new(),
            reconnect_attempts: 0,
            offline_retry_attempts: 0,
            next_offline_retry_at_ms: None,
            waiting_for_id_converter: false,
            engine_io_outputs: VecDeque::new(),
            flushing_engine_io: false,
            outbound: VecDeque::new(),
            events: Vec::new(),
        }
    }

    pub fn state(&self) -> SpaceSyncState {
        self.state
    }

    pub fn account_id(&self) -> Option<&str> {
        self.config.account_id.as_deref()
    }

    /// Update the Socket.IO `40` CONNECT authentication mode (for JWT refresh or account switch).
    pub fn set_auth_mode(&mut self, auth_mode: SocketAuthMode) {
        self.config.auth_mode = auth_mode;
    }

    pub(crate) fn auth_mode(&self) -> &SocketAuthMode {
        &self.config.auth_mode
    }

    pub fn id_converter(&self) -> &IdConverter {
        &self.id_converter
    }

    pub fn set_id_converter(&mut self, converter: IdConverter) {
        self.id_converter = converter;
    }

    /// Update `IdConverter` after initial `space:join-batch` and drain matching offline writes.
    pub fn notify_id_converter_ready(&mut self, converter: IdConverter, now_ms: i64) {
        self.id_converter = converter;
        self.waiting_for_id_converter = false;
        if self.state == SpaceSyncState::Ready {
            self.replay_pending_writes(now_ms);
        }
    }

    /// Inspect doc-level rejected updates quarantined out of `offline_queue`.
    pub fn rejected_updates(&self) -> &[OfflinePendingUpdate] {
        &self.rejected_updates
    }

    /// Drain doc-level rejected updates for application-layer conflict or permission handling.
    pub fn drain_rejected_updates(&mut self) -> Vec<OfflinePendingUpdate> {
        std::mem::take(&mut self.rejected_updates)
    }

    /// Return the set of wire document IDs currently subscribed on this connection.
    pub fn joined_wire_doc_ids(&self) -> &BTreeSet<String> {
        &self.joined_doc_ids
    }

    /// Resume syncing after `AuthRequired` / `PermissionRevoked` (or `Offline`) under `account_id`
    /// with fresh Socket.IO authentication credentials.
    pub fn resume_with_auth(
        &mut self,
        account_id: Option<String>,
        auth_mode: SocketAuthMode,
        now_ms: i64,
    ) {
        self.config.auth_mode = auth_mode;
        self.resume_with_account(account_id, now_ms);
    }

    /// Resume syncing after `AuthRequired` / `PermissionRevoked` (or `Offline`) under `account_id`.
    ///
    /// Writes queued under the same `account_id` are automatically replayed once joined; writes
    /// belonging to a different `account_id` remain isolated and frozen.
    pub fn resume_with_account(&mut self, account_id: Option<String>, now_ms: i64) {
        if self.config.account_id != account_id {
            self.next_offline_retry_at_ms = None;
        }
        self.config.account_id = account_id;
        self.reconnect_attempts = 0;
        self.offline_retry_attempts = 0;
        self.waiting_for_id_converter = false;
        self.start_connection(now_ms);
    }

    /// Begin connecting to the remote sync server at deterministic timestamp `now_ms`.
    pub fn connect(&mut self, now_ms: i64) {
        if matches!(
            self.state,
            SpaceSyncState::AuthRequired | SpaceSyncState::PermissionRevoked
        ) {
            return;
        }
        self.start_connection(now_ms);
    }

    fn start_connection(&mut self, now_ms: i64) {
        self.clear_stale_ws_outbound();
        self.requeue_in_flight_pushes(None);
        self.joined_doc_ids.clear();
        self.state = SpaceSyncState::Connecting;
        self.engine_io.connect(now_ms);
        self.flush_engine_io_outputs(now_ms);
    }

    /// Gracefully disconnect, drop stale connection frames, requeue in-flight pushes, reset
    /// `EngineIoClient`, and close transport.
    pub fn disconnect(&mut self, now_ms: i64) {
        self.clear_stale_ws_outbound();
        self.requeue_in_flight_pushes(None);
        self.joined_doc_ids.clear();
        self.state = SpaceSyncState::Offline;
        self.engine_io.disconnect();
        self.flush_engine_io_outputs(now_ms);
    }

    /// Emit `space:leave-batch` in batches of `SPACE_JOIN_BATCH_LIMIT` followed by an empty
    /// `docIds: []` leave packet, then reset `EngineIoClient` and close the underlying transport.
    pub fn leave_space(&mut self, now_ms: i64) -> StoreResult<()> {
        for delete in self.shelved_deletes.values_mut() {
            delete.desired = false;
        }
        self.desired_doc_ids.clear();
        self.left_doc_ids.clear();
        self.subscription_retries.clear();
        let doc_ids: Vec<String> = std::mem::take(&mut self.joined_doc_ids)
            .into_iter()
            .collect();
        for chunk in doc_ids.chunks(SPACE_JOIN_BATCH_LIMIT) {
            let msg = LeaveSpaceBatchMessage {
                space_type: self.config.space_type,
                space_id: self.config.space_id.clone(),
                doc_ids: chunk.to_vec(),
            };
            let pkt = self
                .socket_io
                .encode_event(SPACE_LEAVE_BATCH, serde_json::to_value(msg)?)?;
            self.engine_io.send_message(&pkt)?;
        }
        let final_msg = LeaveSpaceBatchMessage {
            space_type: self.config.space_type,
            space_id: self.config.space_id.clone(),
            doc_ids: Vec::new(),
        };
        let pkt = self
            .socket_io
            .encode_event(SPACE_LEAVE_BATCH, serde_json::to_value(final_msg)?)?;
        self.engine_io.send_message(&pkt)?;
        self.flush_engine_io_outputs(now_ms);

        self.requeue_in_flight_pushes(None);
        self.state = SpaceSyncState::Offline;
        self.engine_io.disconnect();
        self.flush_engine_io_outputs(now_ms);
        Ok(())
    }

    /// Request a document snapshot/diff via `space:load-doc`.
    pub fn load_doc(
        &mut self,
        doc_id: &str,
        state_vector: Option<&[u8]>,
        now_ms: i64,
    ) -> StoreResult<u64> {
        self.ensure_ready()?;
        // A new load can take a subscription that an earlier request released.
        self.left_doc_ids
            .remove(&self.id_converter.legacy_storage_key(doc_id));
        self.dispatch_load_doc(
            doc_id.to_string(),
            state_vector.map(|sv| sv.to_vec()),
            false,
            now_ms,
        )
    }

    /// Request document timestamps via `space:load-doc-timestamps`.
    pub fn load_doc_timestamps(&mut self, after_ms: Option<i64>, now_ms: i64) -> StoreResult<u64> {
        self.ensure_ready()?;
        let msg = LoadDocTimestampsMessage {
            space_type: self.config.space_type,
            space_id: self.config.space_id.clone(),
            timestamp: after_ms,
        };
        let (ack_id, packet) = self
            .socket_io
            .encode_event_with_ack(SPACE_LOAD_DOC_TIMESTAMPS, serde_json::to_value(msg)?)?;
        self.in_flight.insert(
            ack_id,
            PendingAck {
                sent_at_ms: now_ms,
                request: InFlightRequest::LoadDocTimestamps,
            },
        );
        self.engine_io.send_message(&packet)?;
        self.flush_engine_io_outputs(now_ms);
        Ok(ack_id)
    }

    /// Feed an HTTP long-polling response body at `now_ms`.
    pub fn on_polling_response(&mut self, body: &str, now_ms: i64) -> StoreResult<()> {
        self.engine_io.on_polling_response(body, now_ms)?;
        self.flush_engine_io_outputs(now_ms);
        Ok(())
    }

    /// Notify that the in-flight HTTP long-polling `POST` completed at `now_ms`.
    pub fn on_polling_post_complete(&mut self, now_ms: i64) -> StoreResult<()> {
        self.engine_io.on_polling_post_complete(now_ms)?;
        self.flush_engine_io_outputs(now_ms);
        Ok(())
    }

    /// Notify that the in-flight HTTP long-polling `POST` failed at `now_ms`.
    pub fn on_polling_post_error(&mut self, reason: &str, now_ms: i64) {
        self.engine_io.on_polling_post_error(reason, now_ms);
        self.flush_engine_io_outputs(now_ms);
    }

    /// Notify that the WebSocket connection opened at `now_ms`.
    pub fn on_ws_open(&mut self, now_ms: i64) {
        self.engine_io.on_ws_open(now_ms);
        self.flush_engine_io_outputs(now_ms);
    }

    /// Notify that the WebSocket transport failed or closed.
    pub fn on_ws_error(&mut self, reason: &str, now_ms: i64) {
        self.engine_io.on_ws_error(reason, now_ms);
        self.flush_engine_io_outputs(now_ms);
    }

    /// Feed an inbound WebSocket text frame at `now_ms`.
    pub fn on_ws_text(&mut self, frame: &str, now_ms: i64) -> StoreResult<()> {
        self.engine_io.on_ws_text(frame, now_ms)?;
        self.flush_engine_io_outputs(now_ms);
        Ok(())
    }

    /// Feed an inbound WebSocket binary frame at `now_ms`.
    pub fn on_ws_binary(&mut self, bytes: Vec<u8>, now_ms: i64) -> StoreResult<()> {
        self.engine_io.on_ws_binary(bytes, now_ms);
        self.flush_engine_io_outputs(now_ms);
        Ok(())
    }

    /// Notify the engine that the underlying transport dropped at `now_ms`.
    pub fn on_transport_error(&mut self, reason: &str, now_ms: i64) {
        self.handle_disconnect(reason, now_ms);
    }

    /// Advance deterministic timers (heartbeat/connect timeout, ACK timeouts, shelved push retries,
    /// and reconnect backoff).
    pub fn on_tick(&mut self, now_ms: i64) -> StoreResult<()> {
        if let SpaceSyncState::ReconnectScheduled { next_attempt_at_ms } = self.state {
            if now_ms >= next_attempt_at_ms {
                self.connect(now_ms);
            }
            return Ok(());
        }

        if self.engine_io.poll_timeout(now_ms) {
            self.flush_engine_io_outputs(now_ms);
            return Ok(());
        }

        if self.state == SpaceSyncState::Ready
            && !self.waiting_for_id_converter
            && self
                .next_offline_retry_at_ms
                .is_some_and(|retry_at| now_ms >= retry_at)
        {
            self.replay_pending_writes(now_ms);
        }

        let timed_out_ids: Vec<u64> = self
            .in_flight
            .iter()
            .filter(|(_, pending)| {
                now_ms.saturating_sub(pending.sent_at_ms) >= self.config.reconnect.ack_timeout_ms
            })
            .map(|(id, _)| *id)
            .collect();

        for ack_id in timed_out_ids {
            if let Some(pending) = self.in_flight.remove(&ack_id) {
                self.handle_ack_timeout(pending.request, now_ms)?;
            }
        }

        self.retry_subscriptions(now_ms)?;
        Ok(())
    }

    pub fn peek_outbound(&self) -> Option<&SpaceSyncOutbound> {
        self.outbound.front()
    }

    pub fn pop_outbound(&mut self) -> Option<SpaceSyncOutbound> {
        self.outbound.pop_front()
    }

    pub fn drain_outbound(&mut self) -> Vec<SpaceSyncOutbound> {
        self.outbound.drain(..).collect()
    }

    pub fn drain_events(&mut self) -> Vec<SpaceSyncEvent> {
        std::mem::take(&mut self.events)
    }

    fn ensure_ready(&self) -> StoreResult<()> {
        if self.state != SpaceSyncState::Ready {
            return Err(StoreError::InvalidProtocol(
                "SpaceSyncEngine is not in Ready state".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

    use super::*;

    fn connect_and_join_ws(engine: &mut SpaceSyncEngine) {
        join_ws_frames(engine);
    }

    /// Join over WebSocket and return the text frames sent after the join reply.
    fn join_ws_frames(engine: &mut SpaceSyncEngine) -> Vec<String> {
        engine.connect(1_000);
        let _ = engine.drain_outbound();
        let open =
            r#"0{"sid":"e1","upgrades":["websocket"],"pingInterval":25000,"pingTimeout":20000}"#;
        engine.on_polling_response(open, 1_050).unwrap();
        engine.on_ws_open(1_100);
        // Drain the in-flight polling GET + POST so the WS upgrade barrier completes cleanly.
        engine.on_polling_response("6", 1_120).unwrap();
        engine.on_polling_post_complete(1_130).unwrap();
        engine.on_ws_text("3probe", 1_150).unwrap();
        engine.on_ws_text(r#"40{"sid":"sio-1"}"#, 1_200).unwrap();
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"430[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#,
                1_300,
            )
            .unwrap();
        let _ = engine.drain_events();
        ws_texts(engine.drain_outbound())
    }

    #[test]
    fn snapshot_restores_unconfirmed_delete_and_sends_it_before_other_writes() {
        let mut config = SpaceSyncConfig::workspace("ws", true);
        config.account_id = Some("acct-A".into());
        let mut engine = SpaceSyncEngine::new(config.clone(), IdConverter::new("ws"));
        connect_and_join_ws(&mut engine);
        for (seq, doc_id) in [(1, "removed"), (2, "kept")] {
            engine
                .push_doc_update_with_seq(
                    doc_id,
                    vec![0, seq as u8],
                    PushDocIntent::Update,
                    Some(seq),
                    1_350,
                )
                .unwrap();
        }
        engine.delete_doc("removed", 1_400).unwrap();
        engine.disconnect(1_500);

        let snapshot = engine.snapshot();
        assert_eq!(snapshot.offline_queue.len(), 1);
        assert_eq!(snapshot.offline_queue[0].doc_id, "kept");
        assert_eq!(snapshot.pending_deletes.len(), 1);
        let pending = &snapshot.pending_deletes[0];
        assert_eq!(pending.doc_id, "removed");
        assert_eq!(pending.protocol, DeleteProtocol::V1);
        assert_eq!(pending.account_id.as_deref(), Some("acct-A"));
        assert_eq!(pending.updates.len(), 1);
        let restored: SyncEngineSnapshot =
            serde_json::from_str(&serde_json::to_string(&snapshot).unwrap()).unwrap();
        assert_eq!(restored, snapshot);
        let previous_format: SyncEngineSnapshot =
            serde_json::from_str(r#"{"offline_queue":[]}"#).unwrap();
        assert!(previous_format.pending_deletes.is_empty());

        let mut recovered = SpaceSyncEngine::new(config, IdConverter::new("ws"));
        recovered.restore_snapshot(restored);
        recovered
            .push_doc_update_with_seq("removed", vec![0, 1], PushDocIntent::Update, Some(1), 1_600)
            .unwrap();
        assert_eq!(recovered.pending_pushes(), 2);
        let sent = join_ws_frames(&mut recovered);
        let delete = sent
            .iter()
            .position(|text| {
                text.contains(SPACE_DELETE_DOC) && text.contains(r#""docId":"removed""#)
            })
            .unwrap();
        let push = sent
            .iter()
            .position(|text| text.contains(SPACE_PUSH_DOC_UPDATE))
            .unwrap();
        assert!(delete < push);
        assert!(sent[push].contains(r#""docId":"kept""#));
        assert_eq!(
            sent.iter()
                .filter(|text| text.contains(SPACE_PUSH_DOC_UPDATE))
                .count(),
            1
        );
    }

    fn ack_id(frame: &str) -> u64 {
        frame[2..].split('[').next().unwrap().parse().unwrap()
    }

    /// Finish the handshake of the WebSocket connection that `connect` or `resume_with_account`
    /// opened, and return the text frames sent after the join reply.
    fn finish_ws_join(engine: &mut SpaceSyncEngine, now_ms: i64) -> Vec<String> {
        let open = r#"0{"sid":"e","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#;
        engine.on_ws_text(open, now_ms).unwrap();
        engine.on_ws_text(r#"40{"sid":"s"}"#, now_ms).unwrap();
        let join = ws_texts(engine.drain_outbound())
            .into_iter()
            .find(|text| text.contains(SPACE_JOIN_BATCH))
            .unwrap();
        let reply = format!(
            r#"43{}[{{"data":{{"clientId":"c","success":true,"protocolVersion":1}}}}]"#,
            ack_id(&join)
        );
        engine.on_ws_text(&reply, now_ms).unwrap();
        let _ = engine.drain_events();
        ws_texts(engine.drain_outbound())
    }

    #[test]
    fn unconfirmed_delete_of_one_account_never_holds_writes_of_another_account() {
        let account = |name: &str| Some(name.to_owned());
        let pushes = |frames: &[String]| {
            frames
                .iter()
                .filter(|text| {
                    text.contains(SPACE_PUSH_DOC_UPDATE) && text.contains(r#""docId":"doc-1""#)
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        let deletes = |frames: &[String]| {
            frames
                .iter()
                .filter(|text| text.contains(SPACE_DELETE_DOC))
                .cloned()
                .collect::<Vec<_>>()
        };
        for (from_snapshot, write_online) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let mut config = SpaceSyncConfig::workspace("ws", false);
            config.account_id = account("acct-A");
            let mut engine = SpaceSyncEngine::new(config.clone(), IdConverter::new("ws"));
            engine.connect(1_000);
            finish_ws_join(&mut engine, 1_100);
            engine.delete_doc("doc-1", 1_200).unwrap();
            engine.disconnect(1_300);
            if from_snapshot {
                let snapshot = engine.snapshot();
                config.account_id = account("acct-B");
                engine = SpaceSyncEngine::new(config.clone(), IdConverter::new("ws"));
                engine.restore_snapshot(snapshot);
            }

            engine.resume_with_account(account("acct-B"), 2_000);
            if write_online {
                assert!(deletes(&finish_ws_join(&mut engine, 2_100)).is_empty());
            }
            engine
                .push_doc_update("doc-1", vec![0, 2], PushDocIntent::Update, 2_200)
                .unwrap();
            let sent = ws_texts(engine.drain_outbound());
            assert_eq!(pushes(&sent).len(), usize::from(write_online));
            assert_eq!(engine.pending_pushes(), 1);

            engine.resume_with_account(account("acct-A"), 3_000);
            let sent = finish_ws_join(&mut engine, 3_100);
            assert!(pushes(&sent).is_empty());
            let resent = deletes(&sent);
            assert_eq!(resent.len(), 1);
            assert!(resent[0].contains(r#""docId":"doc-1""#));
            let reply = format!(r#"43{}[{{"data":{{"success":true}}}}]"#, ack_id(&resent[0]));
            engine.on_ws_text(&reply, 3_200).unwrap();
            assert_eq!(
                engine.drain_events(),
                [SpaceSyncEvent::DocDeleted {
                    doc_id: "doc-1".into()
                }]
            );
            assert_eq!(engine.pending_pushes(), 1);
            assert!(engine.snapshot().pending_deletes.is_empty());

            engine.resume_with_account(account("acct-B"), 4_000);
            let sent = finish_ws_join(&mut engine, 4_100);
            assert!(deletes(&sent).is_empty());
            let pushed = pushes(&sent);
            assert_eq!(pushed.len(), 1, "{sent:?}");
            assert!(pushed[0].contains(r#""update":"AAI=""#));
        }
    }

    #[test]
    fn delete_doc_v1_prefers_error_over_data_and_requires_explicit_success_true() {
        // Explicit `success: true` without error succeeds.
        let mut engine = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws", false),
            IdConverter::new("ws"),
        );
        engine.connect(1_000);
        finish_ws_join(&mut engine, 1_100);
        let ack = engine.delete_doc("doc-del-ok", 1_200).unwrap();
        let _ = engine.drain_outbound();
        let reply = format!(r#"43{ack}[{{"data":{{"success":true}}}}]"#);
        engine.on_ws_text(&reply, 1_300).unwrap();
        assert_eq!(
            engine.drain_events(),
            [SpaceSyncEvent::DocDeleted {
                doc_id: "doc-del-ok".into()
            }]
        );
        assert!(engine.snapshot().pending_deletes.is_empty());

        // Non-null `error` must always take precedence over `data` (even when `data` has
        // `success: true`, `null`, or `{}`).
        for data_json in [r#"{"success":true}"#, "null", "{}", r#"{"success":null}"#] {
            let mut engine = SpaceSyncEngine::new(
                SpaceSyncConfig::workspace("ws", false),
                IdConverter::new("ws"),
            );
            engine.connect(1_000);
            finish_ws_join(&mut engine, 1_100);
            let ack = engine.delete_doc("doc-del-err", 1_200).unwrap();
            let _ = engine.drain_outbound();
            let reply = format!(
                r#"43{ack}[{{"data":{data_json},"error":{{"status":403,"name":"Forbidden","message":"denied"}}}}]"#
            );
            engine.on_ws_text(&reply, 1_300).unwrap();
            let events = engine.drain_events();
            assert!(
                !events
                    .iter()
                    .any(|ev| matches!(ev, SpaceSyncEvent::DocDeleted { .. })),
                "error ack with data={data_json} must not emit DocDeleted: {events:?}"
            );
            assert!(
                events
                    .iter()
                    .any(|ev| matches!(ev, SpaceSyncEvent::RequestFailed { .. })),
                "error ack with data={data_json} must emit RequestFailed: {events:?}"
            );
        }
    }

    #[test]
    fn delete_doc_auth_required_keeps_pending_delete_and_permission_revoked_emits_event() {
        // 1. AUTHENTICATION_REQUIRED must pause and keep the pending delete shelved (never
        // restoring shelved writes into offline_queue to resurrect the deleted doc).
        let mut engine = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws", false),
            IdConverter::new("ws"),
        );
        engine.connect(1_000);
        finish_ws_join(&mut engine, 1_100);
        engine
            .push_doc_update_with_seq(
                "doc-resurrect",
                vec![1, 2, 3],
                PushDocIntent::Update,
                Some(1),
                1_150,
            )
            .unwrap();
        let ack = engine.delete_doc("doc-resurrect", 1_200).unwrap();
        let _ = engine.drain_outbound();
        let reply = format!(
            r#"43{ack}[{{"error":{{"status":401,"code":"AUTHENTICATION_REQUIRED","name":"AUTHENTICATION_REQUIRED","message":"expired"}}}}]"#
        );
        engine.on_ws_text(&reply, 1_300).unwrap();
        assert_eq!(engine.state(), SpaceSyncState::AuthRequired);
        let events = engine.drain_events();
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                SpaceSyncEvent::AuthRequired { code, .. } if code == "AUTHENTICATION_REQUIRED"
            )),
            "expected AuthRequired event: {events:?}"
        );
        let snap = engine.snapshot();
        assert_eq!(
            snap.pending_deletes.len(),
            1,
            "pending delete must stay shelved after AUTHENTICATION_REQUIRED"
        );
        assert_eq!(snap.pending_deletes[0].doc_id, "doc-resurrect");
        assert!(
            snap.offline_queue.is_empty(),
            "shelved writes must not leak back to offline_queue on AUTHENTICATION_REQUIRED"
        );

        // Reconnecting via `resume_with_account` opens a fresh socket and replays the shelved
        // deletion instead of pushing old writes.
        engine.resume_with_account(None, 2_000);
        let opened = engine.drain_outbound();
        assert!(
            opened.iter().any(|item| matches!(
                item,
                SpaceSyncOutbound::Transport(EngineIoOutput::OpenWebsocket { .. })
            )),
            "resume_with_account must emit OpenWebsocket: {opened:?}"
        );
        let sent = finish_ws_join(&mut engine, 2_100);
        assert!(
            sent.iter().any(|text| text.contains(SPACE_DELETE_DOC)),
            "reconnect must replay shelved delete: {sent:?}"
        );
        assert!(
            !sent.iter().any(|text| text.contains(SPACE_PUSH_DOC_UPDATE)),
            "reconnect must not replay shelved writes while delete is pending: {sent:?}"
        );

        // 2. Delete timeout -> retry -> space-level 401 or SPACE_ACCESS_DENIED on either ACK
        // must still pause the space, emit its event, and keep shelved writes out of offline_queue.
        for (status, code, expected_state) in [
            (401, "AUTHENTICATION_REQUIRED", SpaceSyncState::AuthRequired),
            (
                403,
                "SPACE_ACCESS_DENIED",
                SpaceSyncState::PermissionRevoked,
            ),
        ] {
            let mut retry_engine = SpaceSyncEngine::new(
                SpaceSyncConfig::workspace("ws", false),
                IdConverter::new("ws"),
            );
            retry_engine.connect(1_000);
            finish_ws_join(&mut retry_engine, 1_100);
            retry_engine
                .push_doc_update_with_seq(
                    "doc-timeout-retry",
                    vec![7, 8, 9],
                    PushDocIntent::Update,
                    Some(1),
                    1_150,
                )
                .unwrap();
            let first_ack = retry_engine.delete_doc("doc-timeout-retry", 1_200).unwrap();
            // Expire first delete ACK so `in_flight_ack_id` clears while `first_ack` stays in `ack_ids`.
            retry_engine.on_tick(1_200 + 30_000).unwrap();
            let _ = retry_engine.drain_events();
            let second_ack = retry_engine
                .delete_doc("doc-timeout-retry", 32_000)
                .unwrap();
            assert_ne!(first_ack, second_ack);
            let _ = retry_engine.drain_outbound();

            let reply = format!(
                r#"43{second_ack}[{{"error":{{"status":{status},"code":"{code}","name":"{code}","message":"paused"}}}}]"#
            );
            retry_engine.on_ws_text(&reply, 32_100).unwrap();
            assert_eq!(
                retry_engine.state(),
                expected_state,
                "timeout-retried delete with {code} must transition to {expected_state:?}"
            );
            let events = retry_engine.drain_events();
            let saw_pause = match expected_state {
                SpaceSyncState::AuthRequired => events
                    .iter()
                    .any(|ev| matches!(ev, SpaceSyncEvent::AuthRequired { code: c, .. } if c == code)),
                SpaceSyncState::PermissionRevoked => events.iter().any(|ev| {
                    matches!(ev, SpaceSyncEvent::PermissionRevoked { code: c, .. } if c == code)
                }),
                _ => false,
            };
            assert!(
                saw_pause,
                "timeout-retried delete with {code} must emit pause event: {events:?}"
            );
            let snap = retry_engine.snapshot();
            assert_eq!(
                snap.pending_deletes.len(),
                1,
                "timeout-retried delete with {code} must keep pending delete shelved"
            );
            assert!(
                snap.offline_queue.is_empty(),
                "timeout-retried delete with {code} must not restore shelved writes to offline_queue"
            );
        }

        // 3. Single-attempt SPACE_ACCESS_DENIED must pause space and emit PermissionRevoked.
        let mut denied = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws", false),
            IdConverter::new("ws"),
        );
        denied.connect(1_000);
        finish_ws_join(&mut denied, 1_100);
        let ack = denied.delete_doc("doc-denied", 1_200).unwrap();
        let _ = denied.drain_outbound();
        let reply = format!(
            r#"43{ack}[{{"error":{{"status":403,"code":"SPACE_ACCESS_DENIED","name":"SPACE_ACCESS_DENIED","message":"no permission"}}}}]"#
        );
        denied.on_ws_text(&reply, 1_300).unwrap();
        assert_eq!(denied.state(), SpaceSyncState::PermissionRevoked);
        let events = denied.drain_events();
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                SpaceSyncEvent::PermissionRevoked { code, .. } if code == "SPACE_ACCESS_DENIED"
            )),
            "expected PermissionRevoked event: {events:?}"
        );
    }

    #[test]
    fn discarding_a_document_for_one_account_keeps_writes_and_deletes_of_another_account() {
        let account = |name: &str| Some(name.to_owned());
        let naming = |frames: &[String], op: &str| {
            frames
                .iter()
                .filter(|text| text.contains(op) && text.contains(r#""docId":"doc-1""#))
                .cloned()
                .collect::<Vec<_>>()
        };
        for held_by_delete in [false, true] {
            let mut config = SpaceSyncConfig::workspace("ws", false);
            config.account_id = account("acct-B");
            let mut engine = SpaceSyncEngine::new(config, IdConverter::new("ws"));
            engine.connect(1_000);
            finish_ws_join(&mut engine, 1_100);
            if held_by_delete {
                engine
                    .push_doc_update("doc-1", vec![0, 2], PushDocIntent::Update, 1_200)
                    .unwrap();
                engine.delete_doc("doc-1", 1_200).unwrap();
                engine.disconnect(1_300);
            } else {
                engine.disconnect(1_200);
                engine
                    .push_doc_update("doc-1", vec![0, 2], PushDocIntent::Update, 1_300)
                    .unwrap();
            }

            engine.resume_with_account(account("acct-A"), 2_000);
            engine
                .push_doc_update("doc-1", vec![0, 3], PushDocIntent::Update, 2_000)
                .unwrap();
            assert_eq!(engine.discard_offline_writes_for_doc("doc-1"), 1);
            assert_eq!(engine.pending_pushes(), 1);
            let sent = finish_ws_join(&mut engine, 2_100);
            assert!(naming(&sent, SPACE_PUSH_DOC_UPDATE).is_empty());
            assert!(naming(&sent, SPACE_DELETE_DOC).is_empty());

            engine.resume_with_account(account("acct-B"), 3_000);
            let mut sent = finish_ws_join(&mut engine, 3_100);
            if held_by_delete {
                assert!(naming(&sent, SPACE_PUSH_DOC_UPDATE).is_empty());
                let resent = naming(&sent, SPACE_DELETE_DOC);
                assert_eq!(resent.len(), 1);
                let reply = format!(
                    r#"43{}[{{"data":{{"success":false}}}}]"#,
                    ack_id(&resent[0])
                );
                engine.on_ws_text(&reply, 3_200).unwrap();
                sent = ws_texts(engine.drain_outbound());
            }
            let pushed = naming(&sent, SPACE_PUSH_DOC_UPDATE);
            assert_eq!(pushed.len(), 1, "{sent:?}");
            assert!(pushed[0].contains(r#""update":"AAI=""#));
        }
    }

    #[test]
    fn deletes_of_another_account_never_change_active_subscriptions() {
        let account = |name: &str| Some(name.to_owned());
        let mut config = SpaceSyncConfig::workspace("ws", false);
        config.account_id = account("acct-B");
        let mut engine = SpaceSyncEngine::new(config.clone(), IdConverter::new("ws"));
        engine.connect(1_000);
        finish_ws_join(&mut engine, 1_100);
        engine.join_docs(&["doc-1"], 1_200).unwrap();
        engine.delete_doc("doc-1", 1_200).unwrap();
        engine.disconnect(1_300);
        assert!(engine.snapshot().pending_deletes[0].desired);

        engine.resume_with_account(account("acct-A"), 2_000);
        finish_ws_join(&mut engine, 2_100);
        engine.discard_offline_writes_for_account(Some("acct-B"));
        assert!(engine.snapshot().pending_deletes.is_empty());
        assert!(!engine.desired_doc_ids.contains("doc-1"));
        assert!(
            !ws_texts(engine.drain_outbound())
                .iter()
                .any(|text| text.contains(SPACE_JOIN_BATCH))
        );

        let mut engine = SpaceSyncEngine::new(config, IdConverter::new("ws"));
        engine.connect(1_000);
        finish_ws_join(&mut engine, 1_100);
        engine.join_docs(&["doc-1"], 1_200).unwrap();
        engine.restore_snapshot(SyncEngineSnapshot {
            offline_queue: Vec::new(),
            pending_deletes: vec![PendingDelete {
                doc_id: "doc-1".into(),
                protocol: DeleteProtocol::V1,
                account_id: account("acct-A"),
                desired: false,
                updates: Vec::new(),
            }],
        });
        assert!(engine.desired_doc_ids.contains("doc-1"));
        assert!(!engine.snapshot().pending_deletes[0].desired);
    }

    #[test]
    fn deletion_keeps_other_members_of_an_in_flight_join_batch() {
        let mut engine = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws", true),
            IdConverter::new("ws"),
        );
        connect_and_join_ws(&mut engine);
        let update = |doc_id: &str| OfflinePendingUpdate {
            doc_id: doc_id.into(),
            update: vec![0, 0],
            intent: PushDocIntent::Update,
            account_id: None,
            local_seq: None,
        };
        engine.restore_offline_queue(vec![update("a"), update("b")]);
        engine.desired_doc_ids.extend(["a".into(), "b".into()]);
        let join = engine
            .send_join_docs_batch(
                vec!["a".into(), "b".into()],
                Some(DeferredAfterJoin::PushDocUpdate {
                    entry: update("a"),
                    retried_not_in_space: false,
                }),
                1_350,
            )
            .unwrap();
        let delete = engine.delete_doc("a", 1_400).unwrap();
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                &format!(r#"43{delete}[{{"data":{{"success":true}}}}]"#),
                1_410,
            )
            .unwrap();
        engine
            .on_ws_text(
                &format!(
                    r#"43{join}[{{"data":{{"clientId":"c1","success":true,"protocolVersion":1}}}}]"#
                ),
                1_420,
            )
            .unwrap();

        assert_eq!(
            engine.joined_wire_doc_ids(),
            &BTreeSet::from(["b".into(), "ws".into()])
        );
        assert!(engine.drain_events().contains(&SpaceSyncEvent::DocsJoined {
            doc_ids: vec!["b".into()]
        }));
        let outbound = ws_texts(engine.drain_outbound());
        let pushes: Vec<_> = outbound
            .iter()
            .filter(|text| text.contains(SPACE_PUSH_DOC_UPDATE))
            .collect();
        assert_eq!(pushes.len(), 1);
        assert!(pushes[0].contains(r#""docId":"b""#));
        assert!(engine.offline_queue().is_empty());
    }

    #[test]
    fn reports_live_awareness_for_joined_documents_in_the_bound_space() {
        let mut engine = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws-1", true),
            IdConverter::new("ws-1"),
        );
        assert!(engine.publish_awareness("ws-1", &[1, 2, 3], 100).is_err());
        assert!(engine.offline_queue().is_empty());
        connect_and_join_ws(&mut engine);
        assert!(engine.request_awareness("other-doc", 1_400).is_err());
        engine.request_awareness("ws-1", 1_440).unwrap();
        engine.publish_awareness("ws-1", &[1, 2, 3], 1_450).unwrap();
        let out = engine.drain_outbound();
        assert!(out.iter().any(|event| matches!(
            event, SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(frame))
                if frame.contains("space:load-awarenesses") && frame.contains(r#""docId":"ws-1""#)
        )));
        assert!(out.iter().any(|event| matches!(
            event, SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(frame))
                if frame.contains("space:update-awareness") && frame.contains(r#""awarenessUpdate":"AQID""#)
        )));
        for (space_type, space_id, doc_id, data, expected) in [
            ("workspace", "ws-1", "ws-1", "AQID", true),
            ("userspace", "ws-1", "ws-1", "AQID", false),
            ("workspace", "ws-2", "ws-1", "AQID", false),
            ("workspace", "ws-1", "other-doc", "AQID", false),
            ("workspace", "ws-1", "ws-1", "%", false),
        ] {
            let frame = format!(
                r#"42["space:broadcast-awareness-update",{{"spaceType":"{space_type}","spaceId":"{space_id}","docId":"{doc_id}","awarenessUpdate":"{data}"}}]"#
            );
            engine.on_ws_text(&frame, 1_500).unwrap();
            let events = engine.drain_events();
            if expected {
                assert_eq!(
                    events,
                    [SpaceSyncEvent::Awareness {
                        doc_id: "ws-1".into(),
                        update_v1: vec![1, 2, 3]
                    }]
                );
            } else {
                assert!(events.is_empty(), "{frame}");
            }
        }
        engine.on_ws_text(r#"42["space:collect-awareness",{"spaceType":"workspace","spaceId":"ws-1","docId":"ws-1"}]"#, 1_550).unwrap();
        assert_eq!(
            engine.drain_events(),
            [SpaceSyncEvent::AwarenessRequested {
                doc_id: "ws-1".into()
            }]
        );
    }

    #[test]
    fn rejected_push_keeps_the_exact_sequence_pending() {
        let config = SpaceSyncConfig::workspace("ws-1", true);
        let mut engine = SpaceSyncEngine::new(config, IdConverter::new("ws-1"));
        connect_and_join_ws(&mut engine);
        engine
            .push_doc_update_with_seq(
                "ws-1",
                vec![1, 2, 3],
                PushDocIntent::Update,
                Some(42),
                1_500,
            )
            .unwrap();
        engine
            .on_ws_text(
                r#"431[{"data":{"accepted":false,"timestamp":2000}}]"#,
                2_000,
            )
            .unwrap();
        assert!(matches!(
            engine.drain_events().as_slice(),
            [SpaceSyncEvent::RequestFailed {
                op: SPACE_PUSH_DOC_UPDATE,
                ..
            }]
        ));
        assert_eq!(engine.offline_queue()[0].local_seq, Some(42));
    }

    #[test]
    fn offline_queue_replay_ack_timeout_retry_and_permission_revocation() {
        let config = SpaceSyncConfig::workspace("ws-1", true);
        let mut engine = SpaceSyncEngine::new(config, IdConverter::new("ws-1"));

        engine
            .push_doc_update("doc-1", vec![1, 2, 3], PushDocIntent::Update, 100)
            .unwrap();
        assert_eq!(engine.offline_queue().len(), 1);

        engine.connect(1_000);
        let _ = engine.drain_outbound();
        let open =
            r#"0{"sid":"e1","upgrades":["websocket"],"pingInterval":25000,"pingTimeout":20000}"#;
        engine.on_polling_response(open, 1_050).unwrap();
        engine.on_ws_open(1_100);
        engine.on_polling_response("6", 1_120).unwrap();
        engine.on_polling_post_complete(1_130).unwrap();
        engine.on_ws_text("3probe", 1_150).unwrap();
        engine.on_ws_text(r#"40{"sid":"sio-1"}"#, 1_200).unwrap();
        let out = engine.drain_outbound();
        assert!(out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.contains(SPACE_JOIN_BATCH) && t.contains("\"clientVersion\":\"0.27.5\"")
        )));

        engine
            .on_ws_text(
                r#"430[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#,
                1_300,
            )
            .unwrap();
        assert_eq!(engine.state(), SpaceSyncState::Ready);
        assert!(engine.joined_wire_doc_ids().contains("ws-1"));
        assert!(engine.offline_queue().is_empty());

        // ACK timeout retries push_doc_update with new ack_id = 2.
        let _ = engine.drain_outbound();
        engine.on_tick(1_300 + 15_000).unwrap();
        let retry_out = engine.drain_outbound();
        assert!(retry_out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.starts_with("422[\"space:push-doc-update\"")
        )));

        engine
            .on_ws_text(
                r#"432[{"data":{"accepted":true,"timestamp":9999,"created":true}}]"#,
                16_500,
            )
            .unwrap();
        assert!(
            engine
                .drain_events()
                .contains(&SpaceSyncEvent::DocUpdatePushed {
                    doc_id: "doc-1".into(),
                    local_seq: None,
                    timestamp: 9_999,
                    created: true,
                })
        );

        // Inbound broadcast maps oldId -> newId and decodes base64.
        let bcast = format!(
            r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-1","docId":"db$ws-1$folders","updates":["{}"],"timestamp":10001}}]"#,
            BASE64.encode([9, 8, 7])
        );
        engine.on_ws_text(&bcast, 17_000).unwrap();
        assert_eq!(
            engine.drain_events(),
            vec![SpaceSyncEvent::RemoteDocUpdates {
                doc_id: "db$folders".into(),
                updates: vec![vec![9, 8, 7]],
                timestamp: 10_001,
                editor: None,
            }]
        );

        // Load root doc (already joined) -> permission revocation pauses sync.
        let ack_id = engine.load_doc("ws-1", None, 17_500).unwrap();
        let err_ack = format!(
            r#"43{ack_id}[{{"error":{{"status":403,"code":"SPACE_ACCESS_DENIED","name":"SPACE_ACCESS_DENIED","message":"denied"}}}}]"#
        );
        engine.on_ws_text(&err_ack, 17_600).unwrap();
        assert_eq!(engine.state(), SpaceSyncState::PermissionRevoked);
        assert!(matches!(
            engine.drain_events().as_slice(),
            [SpaceSyncEvent::PermissionRevoked { code, .. }] if code == "SPACE_ACCESS_DENIED"
        ));
    }

    #[test]
    fn auth_required_preserves_inflight_and_queued_writes_isolated_per_account() {
        let mut config = SpaceSyncConfig::workspace("ws-auth", false);
        config.account_id = Some("acct-A".into());
        config.auth_mode = SocketAuthMode::NativeJwt {
            token: "jwt-a".into(),
        };
        let mut engine = SpaceSyncEngine::new(config, IdConverter::new("ws-auth"));

        // Direct WebSocket connect verifies JWT auth payload in Socket.IO 40 CONNECT.
        engine.connect(1_000);
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"0{"sid":"e-jwt","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                1_050,
            )
            .unwrap();
        let connect_out = engine.drain_outbound();
        assert!(connect_out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.contains("\"token\":\"jwt-a\"") && t.contains("\"tokenType\":\"jwt\"")
        )));
        engine.on_ws_text(r#"40{"sid":"sio-jwt"}"#, 1_100).unwrap();
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"430[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#,
                1_150,
            )
            .unwrap();
        let _ = engine.drain_events();
        let _ = engine.drain_outbound();

        // Doc 1 is in-flight (ack_id = 1); Doc 2 is also queued (simulate via offline_queue).
        engine
            .push_doc_update("doc-inflight", vec![1, 1], PushDocIntent::Update, 2_000)
            .unwrap();
        engine.offline_queue.push_back(OfflinePendingUpdate {
            local_seq: None,
            doc_id: "doc-queued".into(),
            update: vec![2, 2],
            intent: PushDocIntent::Update,
            account_id: Some("acct-A".into()),
        });
        let _ = engine.drain_outbound();

        // Server rejects doc-inflight with AUTHENTICATION_REQUIRED.
        engine
            .on_ws_text(
                r#"431[{"error":{"status":401,"code":"AUTHENTICATION_REQUIRED","name":"AUTHENTICATION_REQUIRED","message":"expired"}}]"#,
                2_100,
            )
            .unwrap();
        assert_eq!(engine.state(), SpaceSyncState::AuthRequired);
        assert!(matches!(
            engine.drain_events().as_slice(),
            [SpaceSyncEvent::AuthRequired { code, .. }] if code == "AUTHENTICATION_REQUIRED"
        ));

        // Both doc-inflight (first) and doc-queued (second) MUST be preserved in order!
        let snap = engine.snapshot();
        assert_eq!(snap.offline_queue.len(), 2);
        assert_eq!(snap.offline_queue[0].doc_id, "doc-inflight");
        assert_eq!(snap.offline_queue[1].doc_id, "doc-queued");
        assert_eq!(snap.offline_queue[0].account_id.as_deref(), Some("acct-A"));

        // Switching to a different account (acct-B) must NOT send acct-A's writes!
        engine.resume_with_account(Some("acct-B".into()), 3_000);
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"0{"sid":"e-b","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                3_050,
            )
            .unwrap();
        engine.on_ws_text(r#"40{"sid":"sio-b"}"#, 3_100).unwrap();
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"432[{"data":{"clientId":"c-b","success":true,"protocolVersion":1}}]"#,
                3_150,
            )
            .unwrap();
        let acct_b_out = engine.drain_outbound();
        assert!(
            !acct_b_out.iter().any(|o| matches!(
                o,
                SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                    if t.contains(SPACE_PUSH_DOC_UPDATE)
            )),
            "acct-B must never send acct-A's frozen offline writes"
        );
        assert_eq!(engine.offline_queue().len(), 2);

        // Resuming with original account (acct-A) replays BOTH writes in exact original order!
        engine.disconnect(4_000);
        let _ = engine.drain_outbound();
        engine.resume_with_account(Some("acct-A".into()), 4_100);
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"0{"sid":"e-a2","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                4_150,
            )
            .unwrap();
        engine.on_ws_text(r#"40{"sid":"sio-a2"}"#, 4_200).unwrap();
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"433[{"data":{"clientId":"c-a2","success":true,"protocolVersion":1}}]"#,
                4_250,
            )
            .unwrap();
        let acct_a_pushes: Vec<String> = engine
            .drain_outbound()
            .into_iter()
            .filter_map(|o| match o {
                SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                    if t.contains(SPACE_PUSH_DOC_UPDATE) =>
                {
                    Some(t)
                }
                _ => None,
            })
            .collect();
        assert_eq!(acct_a_pushes.len(), 2);
        assert!(acct_a_pushes[0].contains("\"docId\":\"doc-inflight\""));
        assert!(acct_a_pushes[1].contains("\"docId\":\"doc-queued\""));
        assert!(engine.offline_queue().is_empty());
    }

    #[test]
    fn v1_push_doc_update_not_in_space_auto_joins_and_retries() {
        let mut engine = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws-v1", true),
            IdConverter::new("ws-v1"),
        );
        connect_and_join_ws(&mut engine);

        // Under protocol_version == 1, push_doc_update sends directly (ack_id = 1).
        engine
            .push_doc_update("doc-new", vec![7, 8], PushDocIntent::Update, 2_000)
            .unwrap();
        let first_out = engine.drain_outbound();
        assert!(first_out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.starts_with("421[\"space:push-doc-update\"")
        )));

        // Server replies NOT_IN_SPACE -> v1 must send space:join-batch (ack_id = 2) first!
        engine
            .on_ws_text(
                r#"431[{"error":{"status":400,"code":"NOT_IN_SPACE","name":"NOT_IN_SPACE","message":"not in space"}}]"#,
                2_100,
            )
            .unwrap();
        let join_out = engine.drain_outbound();
        assert!(join_out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.starts_with("422[\"space:join-batch\"") && t.contains("\"docId\":\"doc-new\"")
        )));

        // Join ACK succeeds -> replays push-doc-update (ack_id = 3) -> succeeds!
        engine
            .on_ws_text(
                r#"432[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#,
                2_200,
            )
            .unwrap();
        let retry_out = engine.drain_outbound();
        assert!(retry_out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.starts_with("423[\"space:push-doc-update\"")
        )));
        engine
            .on_ws_text(
                r#"433[{"data":{"accepted":true,"timestamp":4444,"created":false}}]"#,
                2_300,
            )
            .unwrap();
        assert!(
            engine
                .drain_events()
                .contains(&SpaceSyncEvent::DocUpdatePushed {
                    doc_id: "doc-new".into(),
                    local_seq: None,
                    timestamp: 4_444,
                    created: false,
                })
        );
    }

    #[test]
    fn a_new_load_rejoins_a_left_document_and_a_later_leave_still_takes_effect() {
        for leave_after_request in [false, true] {
            let mut engine = SpaceSyncEngine::new(
                SpaceSyncConfig::workspace("ws", false),
                IdConverter::new("ws"),
            );
            engine.connect(1_000);
            finish_ws_join(&mut engine, 1_100);
            engine.leave_docs(&["doc-1".to_owned()], 1_200).unwrap();
            let join = engine.load_doc("doc-1", None, 1_300).unwrap();
            if leave_after_request {
                engine.leave_docs(&["doc-1".to_owned()], 1_400).unwrap();
            }
            let _ = engine.drain_outbound();
            engine.on_ws_text(
                &format!(r#"43{join}[{{"data":{{"clientId":"c","success":true,"protocolVersion":1}}}}]"#),
                1_500,
            ).unwrap();

            let frames = ws_texts(engine.drain_outbound());
            assert_eq!(
                frames
                    .iter()
                    .filter(|frame| frame.contains(SPACE_LOAD_DOC))
                    .count(),
                1
            );
            assert_eq!(
                frames.iter().any(|frame| frame.contains(SPACE_LEAVE_BATCH)),
                leave_after_request
            );
            assert_eq!(
                engine.joined_wire_doc_ids().contains("doc-1"),
                !leave_after_request
            );
            assert!(!engine.desired_doc_ids.contains("doc-1"));
        }
    }

    #[test]
    fn load_doc_auto_joins_unjoined_doc_and_retries_once_on_not_in_space() {
        let mut engine = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws-1", true),
            IdConverter::new("ws-1"),
        );
        connect_and_join_ws(&mut engine);

        let join_ack = engine.load_doc("doc-42", None, 2_000).unwrap();
        let out = engine.drain_outbound();
        assert!(out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.contains(SPACE_JOIN_BATCH) && t.contains("\"docId\":\"doc-42\"")
        )));

        engine
            .on_ws_text(
                &format!(
                    r#"43{join_ack}[{{"data":{{"clientId":"c1","success":true,"protocolVersion":1}}}}]"#
                ),
                2_100,
            )
            .unwrap();
        assert!(engine.joined_wire_doc_ids().contains("doc-42"));
        let out = engine.drain_outbound();
        assert!(out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.starts_with("422[\"space:load-doc\"")
        )));

        engine
            .on_ws_text(
                r#"432[{"error":{"status":400,"code":"NOT_IN_SPACE","name":"NOT_IN_SPACE","message":"not in space"}}]"#,
                2_200,
            )
            .unwrap();
        assert!(!engine.joined_wire_doc_ids().contains("doc-42"));
        let retry_join_out = engine.drain_outbound();
        assert!(retry_join_out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.starts_with("423[\"space:join-batch\"")
        )));

        engine
            .on_ws_text(
                r#"433[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#,
                2_300,
            )
            .unwrap();
        let _ = engine.drain_outbound();
        let payload = BASE64.encode([0, 0]);
        engine
            .on_ws_text(
                &format!(
                    r#"434[{{"data":{{"missing":"{payload}","state":"{payload}","timestamp":5000}}}}]"#
                ),
                2_400,
            )
            .unwrap();
        assert!(engine.drain_events().contains(&SpaceSyncEvent::DocLoaded {
            doc_id: "doc-42".into(),
            missing: vec![0, 0],
            state: vec![0, 0],
            timestamp: 5_000,
        }));
    }

    #[test]
    fn leave_space_dedup_join_docs_doc_lifecycle_and_explicit_request_failures() {
        let mut converter = IdConverter::new("ws-1");
        converter.register_page_mapping("logical-1", "physical-guid-1");
        let mut engine = SpaceSyncEngine::new(SpaceSyncConfig::workspace("ws-1", true), converter);
        connect_and_join_ws(&mut engine);

        // join_docs deduplicates duplicate doc IDs.
        let join_acks = engine
            .join_docs(&["doc-a", "doc-a", "doc-b"], 2_500)
            .unwrap();
        assert_eq!(join_acks.len(), 1);
        let join_frames: Vec<String> = engine
            .drain_outbound()
            .into_iter()
            .filter_map(|o| match o {
                SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t)) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(join_frames[0].matches("\"docId\":\"doc-a\"").count(), 1);
        assert_eq!(join_frames[0].matches("\"docId\":\"doc-b\"").count(), 1);

        let ack = engine
            .apply_doc_lifecycle("logical-1", DocLifecycleAction::Delete, 3_000)
            .unwrap();
        let out = engine.drain_outbound();
        assert!(out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.contains(SPACE_DOC_LIFECYCLE)
                    && t.contains("\"physicalDocId\":\"physical-guid-1\"")
        )));
        engine
            .on_ws_text(
                &format!(
                    r#"43{ack}[{{"data":{{"timestamp":7777,"deletedDocIds":["physical-guid-1"]}}}}]"#
                ),
                3_100,
            )
            .unwrap();
        assert_eq!(
            engine.drain_events(),
            vec![SpaceSyncEvent::DocLifecycleApplied {
                doc_id: "logical-1".into(),
                lifecycle: DocLifecycleAction::Delete,
                timestamp: 7_777,
                deleted_doc_ids: Some(vec!["physical-guid-1".into()]),
            }]
        );

        let _ = engine.load_doc_timestamps(None, 4_000).unwrap();
        engine.on_tick(4_000 + 15_000).unwrap();
        assert!(
            engine
                .drain_events()
                .iter()
                .any(|ev| matches!(ev, SpaceSyncEvent::RequestFailed { op: SPACE_LOAD_DOC_TIMESTAMPS, code, .. } if code == "ACK_TIMEOUT"))
        );

        // leave_space emits batched leave + trailing empty docIds: [] and closes transport.
        engine.leave_space(20_000).unwrap();
        let leave_out = engine.drain_outbound();
        let leave_frames: Vec<&str> = leave_out
            .iter()
            .filter_map(|o| match o {
                SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                    if t.contains(SPACE_LEAVE_BATCH) =>
                {
                    Some(t.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(leave_frames.len(), 2);
        assert!(leave_frames[0].contains("\"docIds\":[\"ws-1\"]"));
        assert!(leave_frames[1].contains("\"docIds\":[]"));
        assert!(leave_out.contains(&SpaceSyncOutbound::Transport(
            EngineIoOutput::CloseTransport
        )));
        assert_eq!(engine.state(), SpaceSyncState::Offline);
    }

    #[test]
    fn direct_websocket_connect_and_ws_upgrade_error_keeps_polling_alive() {
        let mut cloud = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws-cloud", false),
            IdConverter::new("ws-cloud"),
        );
        cloud.connect(1_000);
        let _ = cloud.drain_outbound();
        cloud.on_transport_error("network drop 1", 2_000);
        assert_eq!(
            cloud.state(),
            SpaceSyncState::ReconnectScheduled {
                next_attempt_at_ms: 3_000,
            }
        );
        cloud.on_tick(3_000).unwrap();
        assert_eq!(cloud.state(), SpaceSyncState::Connecting);
        cloud.on_transport_error("network drop 2", 3_500);
        assert_eq!(
            cloud.state(),
            SpaceSyncState::ReconnectScheduled {
                next_attempt_at_ms: 5_500,
            }
        );

        let mut selfhost = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws-sh", true),
            IdConverter::new("ws-sh"),
        );
        selfhost.connect(1_000);
        let _ = selfhost.drain_outbound();
        let open =
            r#"0{"sid":"sh1","upgrades":["websocket"],"pingInterval":25000,"pingTimeout":20000}"#;
        selfhost.on_polling_response(open, 1_050).unwrap();
        selfhost.on_ws_error("proxy rejected ws", 1_100);
        assert_eq!(selfhost.state(), SpaceSyncState::Connecting);
        assert!(selfhost.drain_events().is_empty());
    }

    #[test]
    fn ready_state_shelved_updates_replay_on_backoff_tick_and_v2_join_timeout() {
        let mut config = SpaceSyncConfig::workspace("ws-v2", true);
        config.protocol_version = 2;
        let mut engine = SpaceSyncEngine::new(config, IdConverter::new("ws-v2"));
        engine.connect(1_000);
        let _ = engine.drain_outbound();
        let open =
            r#"0{"sid":"e2","upgrades":["websocket"],"pingInterval":25000,"pingTimeout":20000}"#;
        engine.on_polling_response(open, 1_050).unwrap();
        engine.on_ws_open(1_100);
        engine.on_polling_response("6", 1_120).unwrap();
        engine.on_polling_post_complete(1_130).unwrap();
        engine.on_ws_text("3probe", 1_150).unwrap();
        engine.on_ws_text(r#"40{"sid":"sio-2"}"#, 1_200).unwrap();
        engine
            .on_ws_text(
                r#"430[{"data":{"clientId":"c2","success":true,"protocolVersion":2}}]"#,
                1_300,
            )
            .unwrap();
        let _ = engine.drain_events();
        let _ = engine.drain_outbound();

        // Push to unjoined doc triggers JoinDocs with deferred PushDocUpdate; timeout shelves it
        // and schedules a Ready-state backoff retry.
        engine
            .push_doc_update("doc-v2", vec![4, 5, 6], PushDocIntent::Update, 2_000)
            .unwrap();
        assert!(engine.offline_queue().is_empty());
        let _ = engine.drain_outbound();
        engine.on_tick(2_000 + 15_000).unwrap();
        assert_eq!(engine.offline_queue().len(), 1);
        assert_eq!(engine.offline_queue()[0].doc_id, "doc-v2");
        let _ = engine.drain_outbound();

        // Advancing tick to backoff deadline (17_000 + 1_000 = 18_000) automatically replays it!
        engine.on_tick(18_000).unwrap();
        assert!(engine.offline_queue().is_empty());
        let replay_out = engine.drain_outbound();
        assert!(replay_out.iter().any(|o| matches!(
            o,
            SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t))
                if t.contains(SPACE_JOIN_BATCH) && t.contains("\"docId\":\"doc-v2\"")
        )));

        // Disconnect during join also requeues the deferred PushDocUpdate.
        engine.on_transport_error("drop during join", 18_500);
        assert_eq!(engine.offline_queue().len(), 1);
        assert_eq!(engine.offline_queue()[0].doc_id, "doc-v2");
    }

    fn ws_texts(out: Vec<SpaceSyncOutbound>) -> Vec<String> {
        out.into_iter()
            .filter_map(|o| match o {
                SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(t)) => Some(t),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn p1a_upgrade_packet_precedes_offline_replay_when_join_ack_lands_on_draining_get() {
        const OPEN: &str =
            r#"0{"sid":"e1","upgrades":["websocket"],"pingInterval":25000,"pingTimeout":20000}"#;
        const JOIN_OK_0: &str =
            r#"430[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#;

        let mut e = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws", true),
            IdConverter::new("ws"),
        );
        e.push_doc_update("doc-1", vec![1, 2, 3], PushDocIntent::Update, 10)
            .unwrap();
        e.connect(1_000);
        e.on_polling_response(OPEN, 1_010).unwrap();
        e.on_polling_post_complete(1_020).unwrap();
        e.on_polling_response(r#"40{"sid":"sio"}"#, 1_030).unwrap();
        e.on_ws_open(1_040);
        let _ = e.drain_outbound();
        e.on_ws_text("3probe", 1_050).unwrap();
        e.on_polling_post_complete(1_060).unwrap();
        assert!(ws_texts(e.drain_outbound()).is_empty());
        e.on_polling_response(JOIN_OK_0, 1_070).unwrap();
        let frames = ws_texts(e.drain_outbound());
        assert_eq!(
            frames.first().map(String::as_str),
            Some("5"),
            "upgrade packet must precede any other WebSocket frame"
        );
    }

    #[test]
    fn p1b_upgrade_packet_precedes_join_when_sio_connect_lands_on_draining_get() {
        const OPEN: &str =
            r#"0{"sid":"e1","upgrades":["websocket"],"pingInterval":25000,"pingTimeout":20000}"#;

        let mut e = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws", true),
            IdConverter::new("ws"),
        );
        e.connect(1_000);
        e.on_polling_response(OPEN, 1_010).unwrap();
        e.on_ws_open(1_020);
        e.on_ws_text("3probe", 1_030).unwrap();
        e.on_polling_post_complete(1_040).unwrap();
        let _ = e.drain_outbound();
        e.on_polling_response(r#"40{"sid":"sio"}"#, 1_050).unwrap();
        let frames = ws_texts(e.drain_outbound());
        assert_eq!(frames.first().map(String::as_str), Some("5"));
    }

    #[test]
    fn p3_deferred_offline_replay_waits_for_id_converter_after_join_docs_ack() {
        const JOIN_OK_0: &str =
            r#"430[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#;

        let mut config = SpaceSyncConfig::workspace("ws", false);
        config.defer_offline_replay_on_join = true;
        let mut e = SpaceSyncEngine::new(config, IdConverter::new("ws"));
        e.push_doc_update("legacy-page", vec![9], PushDocIntent::Update, 10)
            .unwrap();
        e.connect(1_000);
        e.on_ws_open(1_010);
        e.on_ws_text(
            r#"0{"sid":"e1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
            1_020,
        )
        .unwrap();
        e.on_ws_text(r#"40{"sid":"sio"}"#, 1_030).unwrap();
        e.on_ws_text(JOIN_OK_0, 1_040).unwrap();
        let after_join = ws_texts(e.drain_outbound());
        assert!(!after_join.iter().any(|t| t.contains(SPACE_PUSH_DOC_UPDATE)));
        assert_eq!(e.offline_queue().len(), 1);

        e.join_docs(&["doc-x"], 1_050).unwrap();
        e.on_ws_text(
            r#"431[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#,
            1_060,
        )
        .unwrap();
        let frames = ws_texts(e.drain_outbound());
        assert!(
            !frames.iter().any(|t| t.contains(SPACE_PUSH_DOC_UPDATE)),
            "offline write left before notify_id_converter_ready"
        );

        let mut converter = IdConverter::new("ws");
        converter.register_page_mapping("legacy-page", "legacy-guid");
        e.notify_id_converter_ready(converter, 1_070);
        let replayed = ws_texts(e.drain_outbound());
        assert!(
            replayed
                .iter()
                .any(|t| t.contains(SPACE_PUSH_DOC_UPDATE)
                    && t.contains("\"docId\":\"legacy-guid\""))
        );
    }

    #[test]
    fn initial_join_access_denied_connect_error_jwt_rotation_and_doc_rejection_quarantine() {
        // 1. InitialJoin ACCESS_DENIED pauses space instead of stalling in Joining.
        let mut e1 = SpaceSyncEngine::new(
            SpaceSyncConfig::workspace("ws-deny", false),
            IdConverter::new("ws-deny"),
        );
        e1.connect(1_000);
        e1.on_ws_text(
            r#"0{"sid":"e1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
            1_010,
        )
        .unwrap();
        e1.on_ws_text(r#"40{"sid":"sio"}"#, 1_020).unwrap();
        let _ = e1.drain_outbound();
        assert_eq!(e1.state(), SpaceSyncState::Joining);
        e1.on_ws_text(
            r#"430[{"error":{"status":403,"code":"ACCESS_DENIED","name":"ACCESS_DENIED","message":"denied"}}]"#,
            1_030,
        )
        .unwrap();
        assert_eq!(e1.state(), SpaceSyncState::PermissionRevoked);
        assert!(e1.drain_outbound().contains(&SpaceSyncOutbound::Transport(
            EngineIoOutput::CloseTransport
        )));

        // 2. A structured `401` Socket.IO 44 CONNECT_ERROR pauses in AuthRequired, preserves the
        //    offline queue, and resume_with_auth sends the rotated JWT on reconnect.
        let mut cfg = SpaceSyncConfig::workspace("ws-jwt", false);
        cfg.account_id = Some("acct-1".into());
        cfg.auth_mode = SocketAuthMode::NativeJwt {
            token: "jwt-old".into(),
        };
        let mut e2 = SpaceSyncEngine::new(cfg, IdConverter::new("ws-jwt"));
        e2.push_doc_update("doc-1", vec![1], PushDocIntent::Update, 10)
            .unwrap();
        e2.connect(1_000);
        e2.on_ws_text(
            r#"0{"sid":"e2","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
            1_010,
        )
        .unwrap();
        let _ = e2.drain_outbound();
        e2.on_ws_text(
            r#"44{"message":"jwt expired","data":{"status":401,"name":"AUTHENTICATION_REQUIRED"}}"#,
            1_020,
        )
        .unwrap();
        assert_eq!(e2.state(), SpaceSyncState::AuthRequired);
        assert_eq!(e2.offline_queue().len(), 1);
        assert!(matches!(
            e2.drain_events().as_slice(),
            [SpaceSyncEvent::AuthRequired { code, .. }] if code == "AUTHENTICATION_REQUIRED"
        ));

        e2.resume_with_auth(
            Some("acct-1".into()),
            SocketAuthMode::NativeJwt {
                token: "jwt-new".into(),
            },
            2_000,
        );
        let _ = e2.drain_outbound();
        e2.on_ws_text(
            r#"0{"sid":"e2b","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
            2_010,
        )
        .unwrap();
        let connect_frames = ws_texts(e2.drain_outbound());
        assert!(
            connect_frames
                .iter()
                .any(|t| t.contains("\"token\":\"jwt-new\"") && !t.contains("jwt-old"))
        );

        // 3. Doc-level DOC_ACTION_DENIED quarantines the update in rejected_updates instead of
        //    re-queueing it in offline_queue.
        e2.on_ws_text(r#"40{"sid":"sio2"}"#, 2_020).unwrap();
        let _ = e2.drain_outbound();
        e2.on_ws_text(
            r#"430[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#,
            2_030,
        )
        .unwrap();
        let _ = e2.drain_outbound();
        e2.on_ws_text(
            r#"431[{"error":{"status":403,"code":"DOC_ACTION_DENIED","name":"DOC_ACTION_DENIED","message":"read only"}}]"#,
            2_040,
        )
        .unwrap();
        assert_eq!(e2.state(), SpaceSyncState::Ready);
        assert!(e2.offline_queue().is_empty());
        assert_eq!(e2.rejected_updates().len(), 1);
        assert_eq!(e2.drain_rejected_updates()[0].doc_id, "doc-1");

        // 4. Live local writes made after Joined while waiting_for_id_converter is still true
        //    must stay queued until notify_id_converter_ready refreshes the converter.
        let mut defer_cfg = SpaceSyncConfig::workspace("ws-defer", false);
        defer_cfg.defer_offline_replay_on_join = true;
        let mut e3 = SpaceSyncEngine::new(defer_cfg, IdConverter::new("ws-defer"));
        e3.connect(1_000);
        e3.on_ws_open(1_010);
        e3.on_ws_text(
            r#"0{"sid":"e3","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
            1_020,
        )
        .unwrap();
        e3.on_ws_text(r#"40{"sid":"sio3"}"#, 1_030).unwrap();
        e3.on_ws_text(
            r#"430[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#,
            1_040,
        )
        .unwrap();
        let _ = e3.drain_outbound();
        e3.push_doc_update("legacy-page", vec![9], PushDocIntent::Update, 1_050)
            .unwrap();
        let premature = ws_texts(e3.drain_outbound());
        assert!(
            !premature
                .iter()
                .any(|t| t.contains("space:push-doc-update")),
            "live write must not leave before notify_id_converter_ready"
        );
        let mut refreshed = IdConverter::new("ws-defer");
        refreshed.register_page_mapping("legacy-page", "legacy-guid-77");
        e3.notify_id_converter_ready(refreshed, 1_060);
        let flushed = ws_texts(e3.drain_outbound());
        assert!(flushed.iter().any(
            |t| t.contains(SPACE_PUSH_DOC_UPDATE) && t.contains("\"docId\":\"legacy-guid-77\"")
        ));
    }

    #[test]
    fn snapshot_captures_inflight_and_deferred_join_pushes_with_account_isolation() {
        let mut config = SpaceSyncConfig::workspace("ws-snap", false);
        config.protocol_version = 2;
        config.account_id = Some("acct-A".into());
        let mut engine = SpaceSyncEngine::new(config.clone(), IdConverter::new("ws-snap"));

        engine.connect(1_000);
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"0{"sid":"e-s","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                1_010,
            )
            .unwrap();
        engine.on_ws_text(r#"40{"sid":"sio-s"}"#, 1_020).unwrap();
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"430[{"data":{"clientId":"c1","success":true,"protocolVersion":2}}]"#,
                1_030,
            )
            .unwrap();
        let _ = engine.drain_events();
        let _ = engine.drain_outbound();

        // Path 1: already-joined doc ("ws-snap") enters in_flight PushDocUpdate (ack 1).
        engine
            .push_doc_update("ws-snap", vec![1, 2], PushDocIntent::Update, 2_000)
            .unwrap();
        // Path 2: unjoined doc ("doc-unjoined") enters in_flight JoinDocs deferred push (ack 2).
        engine
            .push_doc_update("doc-unjoined", vec![3, 4], PushDocIntent::Update, 2_010)
            .unwrap();
        assert!(engine.offline_queue().is_empty());

        // Host snapshots directly in Ready state without calling disconnect().
        let snap = engine.snapshot();
        assert_eq!(snap.offline_queue.len(), 2);
        assert_eq!(snap.offline_queue[0].doc_id, "ws-snap");
        assert_eq!(snap.offline_queue[0].account_id.as_deref(), Some("acct-A"));
        assert_eq!(snap.offline_queue[1].doc_id, "doc-unjoined");
        assert_eq!(snap.offline_queue[1].account_id.as_deref(), Some("acct-A"));

        // Different account (acct-B) keeps both writes isolated (zero pushes sent).
        let mut other_cfg = config.clone();
        other_cfg.account_id = Some("acct-B".into());
        let mut other = SpaceSyncEngine::new(other_cfg, IdConverter::new("ws-snap"));
        other.restore_snapshot(snap.clone());
        other.connect(3_000);
        let _ = other.drain_outbound();
        other
            .on_ws_text(
                r#"0{"sid":"e-b","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                3_010,
            )
            .unwrap();
        other.on_ws_text(r#"40{"sid":"sio-b"}"#, 3_020).unwrap();
        let _ = other.drain_outbound();
        other
            .on_ws_text(
                r#"430[{"data":{"clientId":"c2","success":true,"protocolVersion":2}}]"#,
                3_030,
            )
            .unwrap();
        let other_frames = ws_texts(other.drain_outbound());
        assert!(
            !other_frames
                .iter()
                .any(|t| t.contains(SPACE_PUSH_DOC_UPDATE)),
            "different account must not send acct-A's snapshotted in-flight writes"
        );
        assert_eq!(other.offline_queue().len(), 2);

        // Same account (acct-A) replays both writes in exact send order.
        let mut recovered = SpaceSyncEngine::new(config, IdConverter::new("ws-snap"));
        recovered.restore_snapshot(snap);
        recovered.connect(4_000);
        let _ = recovered.drain_outbound();
        recovered
            .on_ws_text(
                r#"0{"sid":"e-a","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                4_010,
            )
            .unwrap();
        recovered.on_ws_text(r#"40{"sid":"sio-a"}"#, 4_020).unwrap();
        let _ = recovered.drain_outbound();
        recovered
            .on_ws_text(
                r#"430[{"data":{"clientId":"c3","success":true,"protocolVersion":2}}]"#,
                4_030,
            )
            .unwrap();
        let replay_frames = ws_texts(recovered.drain_outbound());
        assert!(
            replay_frames
                .iter()
                .any(|t| t.contains(SPACE_PUSH_DOC_UPDATE) && t.contains("\"docId\":\"ws-snap\""))
        );
        assert!(
            replay_frames
                .iter()
                .any(|t| t.contains(SPACE_JOIN_BATCH) && t.contains("\"docId\":\"doc-unjoined\""))
        );
        assert!(recovered.offline_queue().is_empty());
    }

    #[test]
    fn disconnect_and_ws_error_clear_stale_ws_frames_and_prevent_cross_connection_leak() {
        let mut config = SpaceSyncConfig::workspace("ws-clear", false);
        config.protocol_version = 1;
        let mut engine = SpaceSyncEngine::new(config, IdConverter::new("ws-clear"));

        // Connect and join connection #1.
        engine.connect(1_000);
        let _ = engine.drain_outbound();
        engine.on_ws_open(1_010);
        engine
            .on_ws_text(
                r#"0{"sid":"e1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                1_020,
            )
            .unwrap();
        engine.on_ws_text(r#"40{"sid":"sio-1"}"#, 1_030).unwrap();
        let _ = engine.drain_outbound();
        engine
            .on_ws_text(
                r#"430[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#,
                1_040,
            )
            .unwrap();
        let _ = engine.drain_outbound();
        let _ = engine.drain_events();

        // Enqueue multiple outbound frames on connection #1 without draining them.
        engine
            .push_doc_update("ws-clear", vec![1, 2, 3], PushDocIntent::Update, 1_100)
            .unwrap();
        let _ = engine.load_doc("ws-clear", None, 1_101).unwrap();
        assert!(matches!(
            engine.peek_outbound(),
            Some(SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(_)))
        ));

        // WebSocket error triggers handle_disconnect: stale SendWsText frames must be dropped.
        engine.on_ws_error("broken pipe", 1_200);
        let after_err = engine.drain_outbound();
        assert!(
            !after_err.iter().any(|o| matches!(
                o,
                SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(_))
            )),
            "handle_disconnect must purge stale SendWsText frames: {after_err:?}"
        );
        assert!(after_err.contains(&SpaceSyncOutbound::Transport(
            EngineIoOutput::CloseTransport
        )));
        assert_eq!(engine.offline_queue().len(), 1);

        // Reconnect on connection #2: no old connection frames may leak before handshake.
        let SpaceSyncState::ReconnectScheduled { next_attempt_at_ms } = engine.state() else {
            panic!("expected ReconnectScheduled, got {:?}", engine.state());
        };
        engine.on_tick(next_attempt_at_ms).unwrap();
        let reconnect_out = engine.drain_outbound();
        assert!(
            !reconnect_out.iter().any(|o| matches!(
                o,
                SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(_))
            )),
            "reconnect must not emit stale SendWsText before handshake: {reconnect_out:?}"
        );
        engine.on_ws_open(next_attempt_at_ms + 10);
        engine
            .on_ws_text(
                r#"0{"sid":"e2","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                next_attempt_at_ms + 20,
            )
            .unwrap();
        engine
            .on_ws_text(r#"40{"sid":"sio-2"}"#, next_attempt_at_ms + 30)
            .unwrap();
        let join_frames = ws_texts(engine.drain_outbound());
        assert!(
            join_frames.iter().any(|t| t.contains(SPACE_JOIN_BATCH))
                && !join_frames.iter().any(|t| t.contains(SPACE_LOAD_DOC)),
            "new connection must only send fresh handshake/join frames: {join_frames:?}"
        );

        // Extract fresh join ack id and finish join: requeued push replays cleanly.
        let join_frame = join_frames
            .iter()
            .find(|t| t.contains(SPACE_JOIN_BATCH))
            .unwrap();
        let ack_id: u64 = join_frame
            .strip_prefix("42")
            .unwrap()
            .split('[')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        engine
            .on_ws_text(
                &format!(
                    r#"43{ack_id}[{{"data":{{"clientId":"c2","success":true,"protocolVersion":1}}}}]"#
                ),
                next_attempt_at_ms + 40,
            )
            .unwrap();
        let replayed = ws_texts(engine.drain_outbound());
        assert!(
            replayed.iter().any(|t| t.contains(SPACE_PUSH_DOC_UPDATE)),
            "requeued push must replay after reconnect: {replayed:?}"
        );

        // Explicit disconnect() must also drop unsent SendWsText frames.
        engine
            .push_doc_update("ws-clear", vec![4, 5, 6], PushDocIntent::Update, 3_000)
            .unwrap();
        engine.disconnect(3_010);
        let after_disc = engine.drain_outbound();
        assert!(
            !after_disc.iter().any(|o| matches!(
                o,
                SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(_))
            )),
            "disconnect() must purge stale SendWsText frames: {after_disc:?}"
        );
        // Both unacked pushes ([1, 2, 3] replayed on connection #2 + [4, 5, 6]) are requeued.
        assert_eq!(engine.offline_queue().len(), 2);
    }
}
