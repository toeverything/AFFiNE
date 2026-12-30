use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Value, json};

use super::{SpaceSyncEngine, SpaceSyncEvent, StoreError, StoreResult};
use crate::json_decode::{as_object, opt_string, req_space_type, req_str, req_string};

pub(super) const COLLECT_AWARENESS: &str = "space:collect-awareness";
pub(super) const BROADCAST_AWARENESS: &str = "space:broadcast-awareness-update";

impl SpaceSyncEngine {
    pub(crate) fn is_subscribed(&self, doc_id: &str) -> bool {
        self.ensure_ready().is_ok()
            && self
                .joined_doc_ids
                .contains(&self.id_converter.legacy_storage_key(doc_id))
    }

    /// Ask subscribed peers to report their current presence.
    pub fn request_awareness(&mut self, doc_id: &str, now_ms: i64) -> StoreResult<()> {
        self.send_awareness(doc_id, None, now_ms)
    }

    /// Publish presence to an active room. Presence is never queued for replay.
    pub fn publish_awareness(
        &mut self,
        doc_id: &str,
        update_v1: &[u8],
        now_ms: i64,
    ) -> StoreResult<()> {
        self.send_awareness(doc_id, Some(update_v1), now_ms)
    }

    fn send_awareness(
        &mut self,
        doc_id: &str,
        update: Option<&[u8]>,
        now_ms: i64,
    ) -> StoreResult<()> {
        if !self.is_subscribed(doc_id) {
            return Err(StoreError::InvalidProtocol(
                "presence requires a document subscription".into(),
            ));
        }
        let mut payload = json!({
            "spaceType": self.config.space_type,
            "spaceId": self.config.space_id,
            "docId": self.id_converter.legacy_storage_key(doc_id),
        });
        let event = match update {
            Some(bytes) => {
                payload["awarenessUpdate"] = Value::String(BASE64.encode(bytes));
                "space:update-awareness"
            }
            None => "space:load-awarenesses",
        };
        let packet = self.socket_io.encode_event(event, payload)?;
        self.engine_io.send_message(&packet)?;
        self.flush_engine_io_outputs(now_ms);
        Ok(())
    }

    pub(super) fn receive_awareness(&mut self, event: &str, payload: Value) {
        let Ok(obj) = as_object(&payload) else {
            return;
        };
        let (Ok(space_type), Ok(space_id), Ok(wire_doc_id), Ok(awareness_update)) = (
            req_space_type(obj, "spaceType"),
            req_str(obj, "spaceId"),
            req_string(obj, "docId"),
            opt_string(obj, "awarenessUpdate"),
        ) else {
            return;
        };
        if space_id != self.config.space_id
            || space_type != self.config.space_type
            || self.ensure_ready().is_err()
            || !self.joined_doc_ids.contains(&wire_doc_id)
        {
            return;
        }
        let doc_id = self.id_converter.local_storage_key(&wire_doc_id);
        if self.id_converter.legacy_storage_key(&doc_id) != wire_doc_id {
            return;
        }
        if event == COLLECT_AWARENESS {
            self.events
                .push(SpaceSyncEvent::AwarenessRequested { doc_id });
        } else if let Some(bin) = awareness_update.and_then(|encoded| BASE64.decode(encoded).ok()) {
            self.events.push(SpaceSyncEvent::Awareness {
                doc_id,
                update_v1: bin,
            });
        }
    }
}
