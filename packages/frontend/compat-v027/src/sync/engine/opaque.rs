//! Server events that the document protocol does not handle, and the answers to them.

use serde_json::Value;

use super::{SocketIoPacket, SpaceSyncEngine, StoreError, StoreResult};

/// The prefixes of the events that the document protocol owns.
const RESERVED_PREFIXES: [&str; 3] = ["space:", "doc:", "awareness"];
/// The event names that Socket.IO keeps for itself.
const SOCKET_IO_RESERVED: [&str; 6] = [
    "connect",
    "connect_error",
    "disconnect",
    "disconnecting",
    "newListener",
    "removeListener",
];

/// Tells if the document protocol or Socket.IO keeps an event name. Such an event never passes
/// to an opaque event subscriber, and the engine never sends it as an opaque event.
pub fn is_reserved_event(name: &str) -> bool {
    RESERVED_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || SOCKET_IO_RESERVED.contains(&name)
}

impl SpaceSyncEngine {
    /// Send a custom event that waits for an answer. The answer comes as
    /// `SpaceSyncEvent::OpaqueAck` with the returned ACK ID. The caller times it out.
    pub fn emit_opaque(&mut self, event: &str, payload: Value, now_ms: i64) -> StoreResult<u64> {
        if event.is_empty() || is_reserved_event(event) {
            return Err(StoreError::InvalidProtocol(format!(
                "`{event}` is not a custom event"
            )));
        }
        self.ensure_ready()?;
        let (ack_id, packet) = self.socket_io.encode_event_with_ack(event, payload)?;
        self.engine_io.send_message(&packet)?;
        self.flush_engine_io_outputs(now_ms);
        Ok(ack_id)
    }

    /// Answer the server event `ack_id` of the current connection.
    pub fn ack_opaque(&mut self, ack_id: u64, payload: Value, now_ms: i64) -> StoreResult<()> {
        self.ensure_ready()?;
        let packet = SocketIoPacket::Ack { ack_id, payload }.encode()?;
        self.engine_io.send_message(&packet)?;
        self.flush_engine_io_outputs(now_ms);
        Ok(())
    }

    /// How long a request waits for its answer.
    pub fn ack_timeout_ms(&self) -> i64 {
        self.config.reconnect.ack_timeout_ms
    }
}
