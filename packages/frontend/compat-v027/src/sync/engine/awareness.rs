use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{SpaceSyncEngine, SpaceSyncEvent, SpaceType, StoreError, StoreResult};

pub(super) const COLLECT_AWARENESS: &str = "space:collect-awareness";
pub(super) const BROADCAST_AWARENESS: &str = "space:broadcast-awareness-update";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AwarenessMessage {
    space_type: SpaceType,
    space_id: String,
    doc_id: String,
    awareness_update: Option<String>,
}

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
        let Ok(msg) = serde_json::from_value::<AwarenessMessage>(payload) else {
            return;
        };
        if msg.space_id != self.config.space_id
            || msg.space_type != self.config.space_type
            || self.ensure_ready().is_err()
            || !self.joined_doc_ids.contains(&msg.doc_id)
        {
            return;
        }
        let doc_id = self.id_converter.local_storage_key(&msg.doc_id);
        if self.id_converter.legacy_storage_key(&doc_id) != msg.doc_id {
            return;
        }
        if event == COLLECT_AWARENESS {
            self.events
                .push(SpaceSyncEvent::AwarenessRequested { doc_id });
        } else if let Some(bin) = msg
            .awareness_update
            .and_then(|encoded| BASE64.decode(encoded).ok())
        {
            self.events.push(SpaceSyncEvent::Awareness {
                doc_id,
                update_v1: bin,
            });
        }
    }
}
