//! Extract page-scoped Edgeless remote collaborator cursors and element selections
//! from pre-decoded `RoomAwareness` payloads (zero JSON parsing per paint frame).

use std::collections::HashSet;

use crate::{PlaygroundView, theme::Palette};

use super::EdgelessRemotePeer;

impl PlaygroundView {
    /// Build deterministic Edgeless remote presence snapshots from the current room awareness.
    /// Reads BlockSuite `selectionV2` entries of type `"cursor"` (`{ x, y }`) and `"surface"`
    /// (`{ elements: [...] }`) strictly scoped to `self.page_id`, so peers on another page
    /// never leak onto the active canvas.
    pub(crate) fn edgeless_remote_peers(&self, palette: &Palette) -> Vec<EdgelessRemotePeer> {
        let Some(page_id) = self.page_id.as_deref() else {
            return Vec::new();
        };
        self.remote_awareness()
            .filter_map(|(client_id, payload)| {
                let color = self.remote_awareness_color(client_id, &payload.color, palette);
                let mut cursor_world = None;
                let mut selected_ids = Vec::new();
                let mut seen = HashSet::new();
                let mut has_block = false;
                for value in payload.page_selections(page_id) {
                    match value.get("type").and_then(serde_json::Value::as_str) {
                        Some("text") => return None,
                        Some("block") => has_block = true,
                        Some("cursor") => {
                            if let (Some(x), Some(y)) = (
                                value.get("x").and_then(serde_json::Value::as_f64),
                                value.get("y").and_then(serde_json::Value::as_f64),
                            ) && (x as f32).is_finite()
                                && (y as f32).is_finite()
                            {
                                cursor_world = Some((x as f32, y as f32));
                            }
                        }
                        Some("surface") => {
                            if let Some(elements) =
                                value.get("elements").and_then(serde_json::Value::as_array)
                            {
                                selected_ids.extend(
                                    elements
                                        .iter()
                                        .filter_map(serde_json::Value::as_str)
                                        .filter(|id| seen.insert(*id))
                                        .map(str::to_owned),
                                );
                            }
                        }
                        _ => {}
                    }
                }
                if has_block {
                    selected_ids.clear();
                }
                if cursor_world.is_none() && selected_ids.is_empty() {
                    return None;
                }
                Some(EdgelessRemotePeer {
                    client_id,
                    name: payload.user.name.clone(),
                    color,
                    cursor_world,
                    selected_ids,
                })
            })
            .collect()
    }
}
