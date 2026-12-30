use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use y_octo::{Awareness, AwarenessEvent, AwarenessState, AwarenessStates};

use crate::{DocError, DocResult, validate_client_id};

/// Local awareness renewal interval matching `y-protocols/awareness.js` (15 seconds).
pub const AWARENESS_RENEW_INTERVAL_MS: u64 = 15_000;

/// Remote awareness expiry timeout matching `y-protocols/awareness.js` (30 seconds).
pub const AWARENESS_EXPIRE_TIMEOUT_MS: u64 = 30_000;

/// User descriptor inside BlockSuite's awareness JSON payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwarenessUser {
    pub name: String,
}

/// Endpoint of a BlockSuite `TextSelection` range (`framework/std/src/selection/text.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextRangePoint {
    pub block_id: String,
    pub index: u64,
    pub length: u64,
}

/// BlockSuite `TextSelection` JSON representation matching `TextSelectionSchema`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextSelectionState {
    #[serde(rename = "type")]
    pub kind: String,
    pub from: TextRangePoint,
    pub to: Option<TextRangePoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverse: Option<bool>,
}

impl TextSelectionState {
    pub fn caret(block_id: impl Into<String>, index: u64) -> Self {
        Self {
            kind: "text".to_string(),
            from: TextRangePoint {
                block_id: block_id.into(),
                index,
                length: 0,
            },
            to: None,
            reverse: None,
        }
    }

    pub fn range(from: TextRangePoint, to: Option<TextRangePoint>, reverse: bool) -> Self {
        Self {
            kind: "text".to_string(),
            from,
            to,
            reverse: Some(reverse),
        }
    }
}

/// BlockSuite awareness payload matching `RawAwarenessState` in `@blocksuite/store`.
///
/// The local client always sends a color. A remote client can send its selection before its
/// identity or color is available.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwarenessPayload {
    #[serde(default, deserialize_with = "deserialize_user")]
    pub user: AwarenessUser,
    #[serde(default, deserialize_with = "deserialize_color")]
    pub color: String,
    #[serde(rename = "selectionV2", default)]
    pub selection_v2: BTreeMap<String, Vec<serde_json::Value>>,
}

fn deserialize_user<'de, D: Deserializer<'de>>(decoder: D) -> Result<AwarenessUser, D::Error> {
    let user = Value::deserialize(decoder)?;
    Ok(AwarenessUser {
        name: user
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into(),
    })
}

fn deserialize_color<'de, D: Deserializer<'de>>(decoder: D) -> Result<String, D::Error> {
    let color = Value::deserialize(decoder)?;
    Ok(color.as_str().unwrap_or_default().into())
}

impl AwarenessPayload {
    pub fn new(name: impl Into<String>, color: impl Into<String>) -> Self {
        Self {
            user: AwarenessUser { name: name.into() },
            color: color.into(),
            selection_v2: BTreeMap::new(),
        }
    }

    pub fn set_selection(
        &mut self,
        store_key: impl Into<String>,
        selections: Vec<serde_json::Value>,
    ) {
        self.selection_v2.insert(store_key.into(), selections);
    }

    pub fn set_text_selection(
        &mut self,
        store_key: impl Into<String>,
        selection: TextSelectionState,
    ) -> DocResult {
        self.selection_v2
            .insert(store_key.into(), vec![serde_json::to_value(selection)?]);
        Ok(())
    }

    pub fn page_selections<'a>(&'a self, page_id: &'a str) -> impl Iterator<Item = &'a Value> {
        self.selection_v2
            .iter()
            .filter(move |(key, _)| {
                key.as_str() == page_id
                    || key
                        .rsplit_once(':')
                        .is_some_and(|(page, suffix)| page == page_id && !suffix.is_empty())
            })
            .flat_map(|(_, selections)| selections)
    }

    pub fn validate(&self) -> DocResult {
        if self.color.trim().is_empty() {
            return Err(DocError::Awareness(
                "top-level awareness color must be non-empty".to_string(),
            ));
        }
        Ok(())
    }
}

/// Output of a deterministic [`RoomAwareness::tick`] call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AwarenessTick {
    /// Binary `y-protocols/awareness` update to broadcast if local state renewed or remotes expired.
    pub outbound_update: Option<Vec<u8>>,
    /// Remote client IDs expired during this tick.
    pub expired_clients: Vec<u64>,
    /// Whether the local client's state was renewed during this tick.
    pub renewed_local: bool,
}

/// Deterministic-clock wrapper around `y_octo::Awareness` for BlockSuite room presence.
pub struct RoomAwareness {
    inner: Awareness,
    last_local_broadcast_ms: Option<u64>,
    remote_last_seen_ms: BTreeMap<u64, u64>,
    decoded_payloads: BTreeMap<u64, AwarenessPayload>,
}

impl RoomAwareness {
    pub fn new(local_client_id: u64) -> DocResult<Self> {
        let local_client_id = validate_client_id(local_client_id)?;
        Ok(Self {
            inner: Awareness::new(local_client_id),
            last_local_broadcast_ms: None,
            remote_last_seen_ms: BTreeMap::new(),
            decoded_payloads: BTreeMap::new(),
        })
    }

    fn refresh_decoded_client(&mut self, client_id: u64) {
        let parsed = self
            .inner
            .get_states()
            .get(&client_id)
            .filter(|st| !st.is_deleted())
            .and_then(|st| serde_json::from_str::<AwarenessPayload>(st.content()).ok());
        match parsed {
            Some(payload) => {
                self.decoded_payloads.insert(client_id, payload);
            }
            None => {
                self.decoded_payloads.remove(&client_id);
            }
        }
    }

    pub fn local_client_id(&self) -> u64 {
        self.inner.local_id()
    }

    pub fn states(&self) -> &AwarenessStates {
        self.inner.get_states()
    }

    /// Set the local BlockSuite awareness payload at `now_ms`, returning encoded binary bytes.
    pub fn set_local_payload(
        &mut self,
        payload: &AwarenessPayload,
        now_ms: u64,
    ) -> DocResult<Vec<u8>> {
        payload.validate()?;
        let json = serde_json::to_string(payload)?;
        self.inner.set_local_state(json);
        self.decoded_payloads
            .insert(self.inner.local_id(), payload.clone());
        self.last_local_broadcast_ms = Some(now_ms);
        Ok(self.inner.encode_update(Some(&[self.inner.local_id()]))?)
    }

    /// Set the local payload again after the connection that carried it was lost. The relay
    /// tombstoned this client one clock above its last state when that connection dropped,
    /// so the local clock advances twice to land above the tombstone.
    pub fn reannounce_local_payload(
        &mut self,
        payload: &AwarenessPayload,
        now_ms: u64,
    ) -> DocResult<Vec<u8>> {
        payload.validate()?;
        self.inner.set_local_state(serde_json::to_string(payload)?);
        self.set_local_payload(payload, now_ms)
    }

    /// Mark the local client offline (`null`) and return the encoded removal update.
    pub fn clear_local_state(&mut self) -> DocResult<Vec<u8>> {
        self.inner.clear_local_state();
        self.decoded_payloads.remove(&self.inner.local_id());
        self.last_local_broadcast_ms = None;
        Ok(self.inner.encode_update(Some(&[self.inner.local_id()]))?)
    }

    /// Decode and apply a `y-protocols/awareness` binary update at `now_ms`.
    pub fn apply_update(&mut self, bytes: &[u8], now_ms: u64) -> DocResult<AwarenessEvent> {
        let event = self.inner.apply_update_v1(bytes)?;
        let local_id = self.inner.local_id();
        for &cid in event.added().iter().chain(event.updated().iter()) {
            if cid != local_id {
                self.remote_last_seen_ms.insert(cid, now_ms);
            }
            self.refresh_decoded_client(cid);
        }
        for &cid in event.removed() {
            self.remote_last_seen_ms.remove(&cid);
            self.decoded_payloads.remove(&cid);
        }
        Ok(event)
    }

    /// Encode all known states (or a specific subset) as `y-protocols/awareness` binary bytes.
    pub fn encode_update(&self, clients: Option<&[u64]>) -> DocResult<Vec<u8>> {
        Ok(self.inner.encode_update(clients)?)
    }

    /// Borrow a client's pre-decoded active BlockSuite payload without reparsing JSON.
    pub fn get_payload_ref(&self, client_id: u64) -> Option<&AwarenessPayload> {
        self.decoded_payloads.get(&client_id)
    }

    /// Return a cloned copy of a client's pre-decoded active BlockSuite payload.
    pub fn get_payload(&self, client_id: u64) -> Option<AwarenessPayload> {
        self.decoded_payloads.get(&client_id).cloned()
    }

    /// True if any non-local client currently has an active awareness payload.
    pub fn has_remote_clients(&self) -> bool {
        let local_id = self.inner.local_id();
        self.decoded_payloads.keys().any(|&cid| cid != local_id)
    }

    /// List all currently active (non-deleted) remote client IDs.
    pub fn active_remote_clients(&self) -> Vec<u64> {
        let local_id = self.inner.local_id();
        let mut ids: Vec<u64> = self
            .inner
            .get_states()
            .iter()
            .filter(|&(&cid, st)| cid != local_id && !st.is_deleted())
            .map(|(&cid, _)| cid)
            .collect();
        crate::wasm_sort::sort_unstable(&mut ids);
        ids
    }

    pub fn remote_payloads(&self) -> impl Iterator<Item = (u64, &AwarenessPayload)> + Clone {
        let local = self.local_client_id();
        self.decoded_payloads
            .iter()
            .filter(move |(id, _)| **id != local)
            .map(|(id, payload)| (*id, payload))
    }

    /// Forget states from a closed subscription while keeping the local clock for rejoining.
    pub fn reset_subscription(&mut self) {
        let local_id = self.inner.local_id();
        let mut inner = Awareness::new(local_id);
        if let Some(local) = self.inner.get_states().get(&local_id) {
            inner.apply_update(AwarenessStates::from([(local_id, local.clone())]));
        }
        self.inner = inner;
        self.last_local_broadcast_ms = None;
        self.remote_last_seen_ms.clear();
        self.decoded_payloads.clear();
    }

    /// Advance the deterministic awareness clock to `now_ms`:
    /// - Renews local presence if active and >= 15s since last broadcast.
    /// - Expires remote peers unseen for >= 30s.
    pub fn tick(&mut self, now_ms: u64) -> DocResult<AwarenessTick> {
        let mut changed_clients = Vec::new();
        let mut renewed_local = false;

        let local_id = self.inner.local_id();
        if let Some(last_ms) = self.last_local_broadcast_ms
            && now_ms.saturating_sub(last_ms) >= AWARENESS_RENEW_INTERVAL_MS
            && let Some(local_content) = self.inner.get_local_state()
            && local_content != "null"
        {
            self.inner.set_local_state(local_content);
            self.last_local_broadcast_ms = Some(now_ms);
            changed_clients.push(local_id);
            renewed_local = true;
        }

        let expired_clients: Vec<u64> = self
            .remote_last_seen_ms
            .iter()
            .filter_map(|(&cid, &seen_ms)| {
                if now_ms.saturating_sub(seen_ms) >= AWARENESS_EXPIRE_TIMEOUT_MS {
                    Some(cid)
                } else {
                    None
                }
            })
            .collect();

        if !expired_clients.is_empty() {
            let mut removals = AwarenessStates::new();
            for &cid in &expired_clients {
                self.remote_last_seen_ms.remove(&cid);
                self.decoded_payloads.remove(&cid);
                let next_clock = self
                    .inner
                    .get_states()
                    .get(&cid)
                    .map_or(0, |state| state.clock());
                removals.insert(cid, AwarenessState::new(next_clock, "null".to_string()));
                changed_clients.push(cid);
            }
            self.inner.apply_update(removals);
        }

        let outbound_update = if changed_clients.is_empty() {
            None
        } else {
            Some(self.inner.encode_update(Some(&changed_clients))?)
        };

        Ok(AwarenessTick {
            outbound_update,
            expired_clients,
            renewed_local,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn js_presence_decodes_partial_identity_without_losing_selections() {
        let selection = json!({ "type": "block", "blockId": "paragraph" });
        for (metadata, name, color) in [
            (json!({}), "", ""),
            (json!({ "user": { "id": "js" }, "color": null }), "", ""),
            (json!({ "user": { "name": "Lin" } }), "Lin", ""),
            (
                json!({ "color": "var(--affine-multi-players-green)" }),
                "",
                "var(--affine-multi-players-green)",
            ),
        ] {
            let mut raw = metadata;
            raw["selectionV2"] = json!({ "page:js": [selection] });
            let mut js = Awareness::new(22);
            js.set_local_state(raw.to_string());
            let mut room = RoomAwareness::new(11).unwrap();
            room.apply_update(&js.encode_update(None).unwrap(), 0)
                .unwrap();
            let visible = room.get_payload_ref(22).unwrap();
            assert_eq!(visible.user.name, name);
            assert_eq!(visible.color, color);
            assert_eq!(
                visible.page_selections("page").collect::<Vec<_>>(),
                [&selection]
            );
        }
    }

    #[test]
    fn js_peer_can_reappear_at_the_next_clock_after_expiry() {
        let mut room = RoomAwareness::new(11).unwrap();
        let mut js = RoomAwareness::new(22).unwrap();
        let payload = AwarenessPayload::new("Lin", "#18A0FB");
        let first = js.set_local_payload(&payload, 0).unwrap();
        room.apply_update(&first, 0).unwrap();
        room.tick(AWARENESS_EXPIRE_TIMEOUT_MS).unwrap();
        assert!(room.get_payload_ref(22).is_none());
        let second = js
            .set_local_payload(&payload, AWARENESS_EXPIRE_TIMEOUT_MS)
            .unwrap();
        room.apply_update(&second, AWARENESS_EXPIRE_TIMEOUT_MS)
            .unwrap();
        assert_eq!(room.get_payload_ref(22), Some(&payload));
    }
}
